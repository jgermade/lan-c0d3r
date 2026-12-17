#!/bin/sh
# Tests setup.sh for real: as root, under systemd, on a system without
# lan-coders. It installs, updates, reinstalls and uninstalls the service,
# and leaves the system as it found it. CI runs it (build.yml); elsewhere,
# run it only on a machine you can throw away.
#
# Usage: sudo scripts/test-setup.sh DIR
#   DIR holds the releases scripts/test-releases.sh builds: old/ and new/.
set -eu

[ $# -eq 1 ] || {
	echo "usage: sudo $0 DIR (see scripts/test-releases.sh)" >&2
	exit 2
}
cd "$(dirname "$0")/.."
SETUP="$(pwd)/setup.sh"
RELEASES=$(cd "$1" && pwd)
OLD=$(cat "$RELEASES/old/VERSION")
NEW=$(cat "$RELEASES/new/VERSION")
PORT=18443
DATA=/var/lib/lan-coders
UNIT=/etc/systemd/system/lan-coders.service
OPTIONS=/etc/default/lan-coders
WORK=$(mktemp -d "${TMPDIR:-/tmp}/lan-coders-setup-test.XXXXXX")
LOG="$WORK/setup.log"

say() { printf '%s\n' "$*"; }

fail() {
	say "FAIL: $*" >&2
	if [ -f "$LOG" ]; then
		say "--- setup.sh said:" >&2
		cat "$LOG" >&2
	fi
	journalctl -u lan-coders -n 30 --no-pager -o cat >&2 2>/dev/null || true
	exit 1
}

ok() { say "ok: $*"; }

[ "$(id -u)" = 0 ] || fail "run it as root"
[ -d /run/systemd/system ] || fail "systemd is not running"
if [ -e "$UNIT" ] || [ -e "$DATA" ] || [ -e "$OPTIONS" ] || id -u lan-coders >/dev/null 2>&1; then
	fail "lan-coders is installed here already: this test runs only where it is not"
fi

# Whatever happens, nothing stays installed.
cleanup() {
	status=$?
	if [ -e "$UNIT" ] || [ -e "$DATA" ] || id -u lan-coders >/dev/null 2>&1; then
		sh "$SETUP" uninstall --purge -y </dev/null >/dev/null 2>&1 || true
	fi
	rm -rf "$WORK"
	exit "$status"
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

# setup FROM ARGS...: runs setup.sh with the release in FROM; its output in
# $LOG. Nothing on stdin, as with `curl … | sh` once the script is read.
setup() {
	from=$1
	shift
	LAN_CODERS_DOWNLOAD_URL="file://$from" sh "$SETUP" "$@" </dev/null >"$LOG" 2>&1
}

said() { grep -qF -- "$1" "$LOG" || fail "setup.sh did not say: $1"; }

# HTTPS to the service, trusting only its own certificate.
https() {
	path=$1
	shift
	curl -fsS --noproxy '*' --cacert "$DATA/tls-cert.pem" "$@" "https://localhost:$PORT$path"
}

healthy() {
	systemctl is-active --quiet lan-coders || fail "the service is not active"
	https /api/health >/dev/null || fail "no answer from https://localhost:$PORT/api/health"
}

version_is() {
	got=$(/usr/local/bin/lan-coders --version | awk '{ print $2 }')
	[ "$got" = "$1" ] || fail "the installed version is $got, not $1"
}

# --- A first install, with options.
setup "$RELEASES/old" install -y --port "$PORT" --name gate.test || fail "install"
said "Installed lan-coders $OLD as the service lan-coders, and it is running."
said "/#/setup/"
said "sudo -u lan-coders lan-coders setup-url"
version_is "$OLD"
healthy
token=$(grep -o '/#/setup/[A-Za-z0-9_-]*' "$LOG" | head -n 1 | sed 's|.*/||')
[ -n "$token" ] || fail "no setup token in the output"
fingerprint=$(sed -n 's/^  \([0-9A-F][0-9A-F]:[0-9A-F:]*\)$/\1/p' "$LOG" | head -n 1)
[ -n "$fingerprint" ] || fail "no fingerprint in the output"
ok "install: $OLD runs, and printed the setup link and the fingerprint"

[ "$(stat -c '%U %a' "$DATA")" = "lan-coders 700" ] || fail "$DATA is $(stat -c '%U %a' "$DATA")"
[ "$(stat -c '%U %a' "$DATA/lan-coders.db")" = "lan-coders 600" ] || fail "the database's owner or mode"
grep -q "^LAN_CODERS_OPTIONS=\"--listen 0.0.0.0:$PORT --name gate.test\"$" "$OPTIONS" ||
	fail "$OPTIONS: $(cat "$OPTIONS")"
[ "$(systemctl show -p User --value lan-coders)" = lan-coders ] || fail "the service's user"
[ "$(systemctl show -p Type --value lan-coders)" = notify ] || fail "the service's type"
systemctl is-enabled --quiet lan-coders || fail "the service is not enabled"
# The certificate the service uses is the one whose fingerprint was printed.
served=$(openssl x509 -in "$DATA/tls-cert.pem" -noout -fingerprint -sha256 | sed 's/.*=//')
[ "$served" = "$fingerprint" ] || fail "printed $fingerprint, the service has $served"
ok "the data belongs to lan-coders (0700, 0600), and the options and the unit are in place"

# A command typed as root is refused, with the one to type instead.
if /usr/local/bin/lan-coders setup-url >"$LOG" 2>&1; then fail "setup-url ran as root"; fi
said "sudo -u lan-coders lan-coders setup-url"
ok "a command run as root is refused, naming the user to run it as"

# --- An update keeps the data and the options.
cp "$OPTIONS" "$WORK/options"
setup "$RELEASES/new" update -y || fail "update"
said "Updated lan-coders from $OLD to $NEW, and it is running."
version_is "$NEW"
healthy
cmp -s "$OPTIONS" "$WORK/options" || fail "the update changed $OPTIONS"
[ -f "$DATA/before-update/lan-coders.db" ] || fail "no copy of the database from before the update"
# The setup link printed at install still works: the database is the same.
https /api/auth/setup/claim -X POST -H "Origin: https://localhost:$PORT" \
	-H 'Content-Type: application/json' -d "{\"token\":\"$token\"}" -o /dev/null ||
	fail "the setup link from before the update was refused"
ok "update: $NEW runs, with the same data and options"

setup "$RELEASES/new" install -y || fail "install of the installed version"
said "lan-coders $NEW is installed, and it is that version."
setup "$RELEASES/new" reinstall -y || fail "reinstall"
said "Reinstalled lan-coders $NEW, and it is running."
healthy
ok "install of the same version does nothing; reinstall replaces it"

# --- A release that does not start: the one before comes back, with its data.
mkdir -p "$WORK/broken"
cat >"$WORK/lan-coders" <<'EOF'
#!/bin/sh
if [ "${1:-}" = --version ]; then echo "lan-coders 9.9.9"; exit 0; fi
echo "this build is broken" >&2
exit 1
EOF
chmod 755 "$WORK/lan-coders"
for archive in "$RELEASES/new"/lan-coders-linux-*.tar.gz; do
	arch=${archive##*/lan-coders-}
	arch=${arch%.tar.gz}
done
tar -C "$WORK" -czf "$WORK/broken/lan-coders-$arch.tar.gz" lan-coders
(cd "$WORK/broken" && sha256sum lan-coders-*.tar.gz >SHA256SUMS)
if setup "$WORK/broken" update -y; then fail "the broken update succeeded"; fi
said "lan-coders 9.9.9 did not start: putting $NEW back, with its data"
said "the update to 9.9.9 failed, and lan-coders $NEW runs again"
said "this build is broken"
version_is "$NEW"
healthy
ok "a release that does not start is rolled back"

# --- Downloads that do not check out change nothing.
mkdir -p "$WORK/tampered"
cp "$RELEASES/new"/lan-coders-*.tar.gz "$WORK/tampered/"
awk '{ print "0000000000000000000000000000000000000000000000000000000000000000  " $2 }' \
	"$RELEASES/new/SHA256SUMS" >"$WORK/tampered/SHA256SUMS"
if setup "$WORK/tampered" reinstall -y; then fail "a bad checksum was accepted"; fi
said "does not match its checksum"
if setup "$RELEASES/new" reinstall -y --version 0.0.7; then fail "the wrong version was accepted"; fi
said "the archive of v0.0.7 holds lan-coders $NEW"
version_is "$NEW"
healthy
ok "a bad checksum, or an archive of another version, is refused"

# --- Uninstall keeps the data; installing again picks it up.
setup "$RELEASES/new" uninstall -y || fail "uninstall"
said "Uninstalled lan-coders. Its data stays in $DATA"
if [ -e "$UNIT" ] || [ -e /usr/local/bin/lan-coders ]; then fail "the unit or the binary is still there"; fi
if [ ! -f "$DATA/lan-coders.db" ] || [ ! -f "$OPTIONS" ]; then fail "the data or the options are gone"; fi
id -u lan-coders >/dev/null || fail "the user is gone"
if systemctl is-active --quiet lan-coders; then fail "the service still runs"; fi
ok "uninstall: the service and the binary are gone, the data and the options stay"

setup "$RELEASES/new" install -y || fail "install over the kept data"
said "Installed lan-coders $NEW"
healthy
grep -q -- "--name gate.test" "$OPTIONS" || fail "the kept options were replaced"
ok "installing again uses the kept data and options"

# --- Purge: machines first (none here), then everything.
setup "$RELEASES/new" uninstall --purge -y || fail "uninstall --purge"
said "No machines to remove."
said "Uninstalled lan-coders, and deleted its data, its options and its user."
for path in "$UNIT" /usr/local/bin/lan-coders "$DATA" "$OPTIONS"; do
	[ ! -e "$path" ] || fail "$path is still there"
done
if id -u lan-coders >/dev/null 2>&1; then fail "the user lan-coders is still there"; fi
setup "$RELEASES/new" uninstall -y || fail "uninstall of nothing"
said "lan-coders is not installed here."
ok "uninstall --purge leaves nothing behind"

say "setup.sh: all good"

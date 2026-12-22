#!/bin/sh
# Tests setup.sh for real: as root, under systemd, on a system without
# lan-c0d3r. It installs, updates, reinstalls and uninstalls the service,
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
DATA=/var/lib/lan-c0d3r
UNIT=/etc/systemd/system/lan-c0d3r.service
OPTIONS=/etc/default/lan-c0d3r
WORK=$(mktemp -d "${TMPDIR:-/tmp}/lan-c0d3r-setup-test.XXXXXX")
LOG="$WORK/setup.log"

say() { printf '%s\n' "$*"; }

fail() {
	say "FAIL: $*" >&2
	if [ -f "$LOG" ]; then
		say "--- setup.sh said:" >&2
		cat "$LOG" >&2
	fi
	journalctl -u lan-c0d3r -u "lan-c0d3r-update@*" -n 30 --no-pager -o cat >&2 2>/dev/null || true
	exit 1
}

ok() { say "ok: $*"; }

[ "$(id -u)" = 0 ] || fail "run it as root"
[ -d /run/systemd/system ] || fail "systemd is not running"
if [ -e "$UNIT" ] || [ -e "$DATA" ] || [ -e "$OPTIONS" ] || id -u lan-c0d3r >/dev/null 2>&1; then
	fail "lan-c0d3r is installed here already: this test runs only where it is not"
fi

# Whatever happens, nothing stays installed.
cleanup() {
	status=$?
	if [ -e "$UNIT" ] || [ -e "$DATA" ] || id -u lan-c0d3r >/dev/null 2>&1; then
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
	LAN_C0D3R_DOWNLOAD_URL="file://$from" sh "$SETUP" "$@" </dev/null >"$LOG" 2>&1
}

said() { grep -qF -- "$1" "$LOG" || fail "setup.sh did not say: $1"; }

# HTTPS to the service, trusting only its own certificate.
https() {
	path=$1
	shift
	curl -fsS --noproxy '*' --cacert "$DATA/tls-cert.pem" "$@" "https://localhost:$PORT$path"
}

healthy() {
	systemctl is-active --quiet lan-c0d3r || fail "the service is not active"
	https /api/health >/dev/null || fail "no answer from https://localhost:$PORT/api/health"
}

version_is() {
	got=$(/usr/local/bin/lan-c0d3r --version | awk '{ print $2 }')
	[ "$got" = "$1" ] || fail "the installed version is $got, not $1"
}

# --- A first install, with options.
setup "$RELEASES/old" install -y --port "$PORT" --name gate.test || fail "install"
said "Installed lan-c0d3r $OLD as the service lan-c0d3r, and it is running."
said "/#/setup/"
said "sudo -u lan-c0d3r lan-c0d3r setup-url"
version_is "$OLD"
healthy
token=$(grep -o '/#/setup/[A-Za-z0-9_-]*' "$LOG" | head -n 1 | sed 's|.*/||')
[ -n "$token" ] || fail "no setup token in the output"
fingerprint=$(sed -n 's/^  \([0-9A-F][0-9A-F]:[0-9A-F:]*\)$/\1/p' "$LOG" | head -n 1)
[ -n "$fingerprint" ] || fail "no fingerprint in the output"
ok "install: $OLD runs, and printed the setup link and the fingerprint"

[ "$(stat -c '%U %a' "$DATA")" = "lan-c0d3r 700" ] || fail "$DATA is $(stat -c '%U %a' "$DATA")"
[ "$(stat -c '%U %a' "$DATA/lan-c0d3r.db")" = "lan-c0d3r 600" ] || fail "the database's owner or mode"
grep -q "^LAN_C0D3R_OPTIONS=\"--listen 0.0.0.0:$PORT --name gate.test\"$" "$OPTIONS" ||
	fail "$OPTIONS: $(cat "$OPTIONS")"
[ "$(systemctl show -p User --value lan-c0d3r)" = lan-c0d3r ] || fail "the service's user"
[ "$(systemctl show -p Type --value lan-c0d3r)" = notify ] || fail "the service's type"
systemctl is-enabled --quiet lan-c0d3r || fail "the service is not enabled"
# The certificate the service uses is the one whose fingerprint was printed.
served=$(openssl x509 -in "$DATA/tls-cert.pem" -noout -fingerprint -sha256 | sed 's/.*=//')
[ "$served" = "$fingerprint" ] || fail "printed $fingerprint, the service has $served"
ok "the data belongs to lan-c0d3r (0700, 0600), and the options and the unit are in place"

# Native gateway PTY: no registered machines or SSH server. Validate the
# actual unit identity, isolation, terminal sizes and clean disconnect.
systemctl is-active --quiet lan-c0d3r-host.socket || fail "local terminal socket inactive"
[ "$(stat -c '%U %G %a' /run/lan-c0d3r-host.sock)" = "root lan-c0d3r 660" ] || fail "local terminal socket ownership"
runuser -u nobody -- python3 - <<'PYTHON'
import socket
with socket.socket(socket.AF_UNIX) as s:
    try:
        s.connect("/run/lan-c0d3r-host.sock")
    except PermissionError:
        pass
    else:
        raise AssertionError("unrelated account connected to local terminal")
PYTHON
runuser -u lan-c0d3r -- python3 - <<'PYTHON'
import os, socket, struct

def read_until(s, marker):
    data = b""
    while marker not in data:
        chunk = s.recv(16384)
        assert chunk, data
        data += chunk
    return data

with socket.socket(socket.AF_UNIX) as s:
    s.settimeout(15)
    s.connect("/run/lan-c0d3r-host.sock")
    s.sendall(struct.pack("<IHH", 0, 99, 31))
    assert s.recv(1) == b"\x01"
    def command(cmd):
        s.sendall(struct.pack("<I", len(cmd)) + cmd)
    # The marker is assembled by printf so the echoed input cannot satisfy it.
    command(b'printf "UID=%s SIZE=%s\\n" "$(id -u)" "$(stty size)"; if [ -r /var/lib/lan-c0d3r/lan-c0d3r.db ] || [ -w /run/lan-c0d3r-update.sock ]; then echo BAD; else printf "ISOLATED_%s\\n" OK; fi\n')
    data = read_until(s, b"ISOLATED_OK")
    import re
    match = re.search(rb"UID=(\d+) SIZE=31 99", data)
    assert match and int(match.group(1)) not in (0, os.getuid()), data
    s.sendall(struct.pack("<IHH", 0, 120, 45))
    command(b'printf "RESIZED=%s\\n" "$(stty size)"\n')
    read_until(s, b"RESIZED=45 120")
PYTHON
ok "local PTY uses an isolated identity, handles resize, and rejects unrelated users"

# A command typed as root is refused, with the one to type instead.
if /usr/local/bin/lan-c0d3r setup-url >"$LOG" 2>&1; then fail "setup-url ran as root"; fi
said "sudo -u lan-c0d3r lan-c0d3r setup-url"
ok "a command run as root is refused, naming the user to run it as"

# --- An update keeps the data and the options.
cp "$OPTIONS" "$WORK/options"
setup "$RELEASES/new" update -y || fail "update"
said "Updated lan-c0d3r from $OLD to $NEW, and it is running."
version_is "$NEW"
healthy
cmp -s "$OPTIONS" "$WORK/options" || fail "the update changed $OPTIONS"
[ -f "$DATA/before-update/lan-c0d3r.db" ] || fail "no copy of the database from before the update"
# The setup link printed at install still works: the database is the same.
https /api/auth/setup/claim -X POST -H "Origin: https://localhost:$PORT" \
	-H 'Content-Type: application/json' -d "{\"token\":\"$token\"}" -o /dev/null ||
	fail "the setup link from before the update was refused"
ok "update: $NEW runs, with the same data and options"

setup "$RELEASES/new" install -y || fail "install of the installed version"
said "lan-c0d3r $NEW is installed, and it is that version."
setup "$RELEASES/new" reinstall -y || fail "reinstall"
said "Reinstalled lan-c0d3r $NEW, and it is running."
healthy
ok "install of the same version does nothing; reinstall replaces it"

# --- A release that does not start: the one before comes back, with its data.
mkdir -p "$WORK/broken"
cat >"$WORK/lan-c0d3r" <<'EOF'
#!/bin/sh
if [ "${1:-}" = --version ]; then echo "lan-c0d3r 9.9.9"; exit 0; fi
echo "this build is broken" >&2
exit 1
EOF
chmod 755 "$WORK/lan-c0d3r"
for archive in "$RELEASES/new"/lan-c0d3r-linux-*.tar.gz; do
	arch=${archive##*/lan-c0d3r-}
	arch=${arch%.tar.gz}
done
tar -C "$WORK" -czf "$WORK/broken/lan-c0d3r-$arch.tar.gz" lan-c0d3r
(cd "$WORK/broken" && sha256sum lan-c0d3r-*.tar.gz >SHA256SUMS)
if setup "$WORK/broken" update -y; then fail "the broken update succeeded"; fi
said "lan-c0d3r 9.9.9 did not start: putting $NEW back, with its data"
said "the update to 9.9.9 failed, and lan-c0d3r $NEW runs again"
said "this build is broken"
version_is "$NEW"
healthy
ok "a release that does not start is rolled back"

# --- Downloads that do not check out change nothing.
mkdir -p "$WORK/tampered"
cp "$RELEASES/new"/lan-c0d3r-*.tar.gz "$WORK/tampered/"
awk '{ print "0000000000000000000000000000000000000000000000000000000000000000  " $2 }' \
	"$RELEASES/new/SHA256SUMS" >"$WORK/tampered/SHA256SUMS"
if setup "$WORK/tampered" reinstall -y; then fail "a bad checksum was accepted"; fi
said "does not match its checksum"
if setup "$RELEASES/new" reinstall -y --version "$OLD"; then fail "the wrong version was accepted"; fi
said "the archive of v$OLD holds lan-c0d3r $NEW"
version_is "$NEW"
healthy
ok "a bad checksum, or an archive of another version, is refused"

# --- Uninstall keeps the data; installing again picks it up.
setup "$RELEASES/new" uninstall -y || fail "uninstall"
said "Uninstalled lan-c0d3r. Its data stays in $DATA"
if [ -e "$UNIT" ] || [ -e /usr/local/bin/lan-c0d3r ]; then fail "the unit or the binary is still there"; fi
if [ ! -f "$DATA/lan-c0d3r.db" ] || [ ! -f "$OPTIONS" ]; then fail "the data or the options are gone"; fi
id -u lan-c0d3r >/dev/null || fail "the user is gone"
if systemctl is-active --quiet lan-c0d3r; then fail "the service still runs"; fi
[ ! -e /run/lan-c0d3r-host.sock ] || fail "local socket still present"
ok "uninstall: the service and the binary are gone, the data and the options stay"

setup "$RELEASES/new" install -y || fail "install over the kept data"
said "Installed lan-c0d3r $NEW"
healthy
grep -q -- "--name gate.test" "$OPTIONS" || fail "the kept options were replaced"
ok "installing again uses the kept data and options"

# Exercise the packaged updater across a real service restart. The runner
# cannot sign as the release workflow, so pin the local fixture manifest.
src=$(pwd)
mkdir "$WORK/release"
cp "$RELEASES/new"/lan-c0d3r-*.tar.gz "$WORK/release/"
(
	cd "$WORK/release"
	VERSION="$NEW" sh "$src/scripts/package-release.sh" "$src"
	cp "$src/crates/lan-c0d3r/tests/fixtures/v0.0.8.sigstore.json" SHA256SUMS.sigstore.json
	if /usr/local/bin/lan-c0d3r verify-release "$NEW"; then fail "accepted an unrelated bundle"; fi
)
SETUP="$WORK/release/setup.sh"
# PrivateTmp hides $WORK, so keep the fixture inside the root-only backup.
# shellcheck disable=SC2016
sed -i '/curl -qfsSL --proto /c\	cp "$backup/release/$1" .' "$SETUP"
# shellcheck disable=SC2016
sed -i 's|^"$bin" verify-release "$version"$|cmp "$backup/release/SHA256SUMS" SHA256SUMS|' "$SETUP"
setup "$RELEASES/old" reinstall -y || fail "install with updater"
version_is "$OLD"
install -d -m 700 /var/lib/lan-c0d3r-update
cp -R "$WORK/release" /var/lib/lan-c0d3r-update/
runuser -u lan-c0d3r -- python3 - "$NEW" <<'PY'
import socket, sys
with socket.socket(socket.AF_UNIX) as s:
    s.settimeout(10)
    s.connect("/run/lan-c0d3r-update.sock")
    s.sendall(sys.argv[1].encode("ascii"))
    s.shutdown(socket.SHUT_WR)
    assert s.makefile().readline() == "OK\n"
PY
for _ in $(seq 1 90); do
	if grep -qx "$NEW success" /run/lan-c0d3r-update.status; then break; fi
	sleep 1
done
grep -qx "$NEW success" /run/lan-c0d3r-update.status || fail "fixture update"
version_is "$NEW"
healthy
ok "the fixture update runs on the private socket and restarts the gateway"

# --- Purge: machines first (none here), then everything.
setup "$RELEASES/new" uninstall --purge -y || fail "uninstall --purge"
said "No machines to remove."
said "Uninstalled lan-c0d3r, and deleted its data, its options and its user."
for path in "$UNIT" /usr/local/bin/lan-c0d3r /run/lan-c0d3r-update.sock /run/lan-c0d3r-host.sock /var/lib/lan-c0d3r-host /var/lib/private/lan-c0d3r-host /var/lib/lan-c0d3r-update /usr/local/lib/lan-c0d3r-update "$DATA" "$OPTIONS"; do
	[ ! -e "$path" ] || fail "$path is still there"
done
if id -u lan-c0d3r >/dev/null 2>&1; then fail "the user lan-c0d3r is still there"; fi
setup "$RELEASES/new" uninstall -y || fail "uninstall of nothing"
said "lan-c0d3r is not installed here."
ok "uninstall --purge leaves nothing behind"

say "setup.sh: all good"

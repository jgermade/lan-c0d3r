#!/bin/sh
# Invoked by systemd on a private Unix socket. No caller-supplied paths,
# commands, URLs or environment. The only request is a release number.
set -eu
umask 077
export PATH=/usr/sbin:/usr/bin:/sbin:/bin LC_ALL=C
bin=/usr/local/bin/lan-c0d3r
backup=/var/lib/lan-c0d3r-update
db=/var/lib/lan-c0d3r/lan-c0d3r.db
status=/run/lan-c0d3r-update.status

version=$(timeout 5 head -c 36)
case "$version" in ''|*[!0-9.]*) exit 1 ;; esac
printf '%s\n' "$version" | grep -Eq '^(0|[1-9][0-9]{0,9})(\.(0|[1-9][0-9]{0,9})){2}$' || exit 1
current=$("$bin" --version </dev/null | awk '$1=="lan-c0d3r" {print $2}')
[ -n "$current" ] && [ "$current" != "$version" ] || exit 1
printf '%s\n' "$current" "$version" | sort -VC || exit 1

case "$(uname -m)" in
aarch64|arm64) arch=arm64 ;;
x86_64|amd64) arch=amd64 ;;
armv6l|armv7l|armv8l|armhf|arm32) arch=arm32 ;;
*) exit 1 ;;
esac
work=$(mktemp -d)
cd "$work"
report() {
	printf '%s %s\n' "$version" "$1" > "$status.tmp"
	chmod 644 "$status.tmp"
	mv -f "$status.tmp" "$status"
}
as_service() { runuser -u lan-c0d3r -- "$@"; }
rollback() {
	systemctl stop lan-c0d3r || return 1
	install -m 755 "$backup/previous" "$bin.next" || return 1
	mv -f "$bin.next" "$bin" || return 1
	for suffix in '' -wal -shm; do
		as_service rm -f "$db$suffix" || return 1
		if [ -f "$backup/db$suffix" ]; then
			# shellcheck disable=SC2016
			as_service sh -c 'cat > "$1"' sh "$db$suffix" < "$backup/db$suffix" || return 1
		fi
	done
	systemctl reset-failed lan-c0d3r || :
	systemctl start lan-c0d3r
}
phase=preparing
finish() {
	trap - EXIT HUP INT TERM
	case "$phase" in
	swapped)
		if rollback; then report rolled_back; else report rollback_failed; fi ;;
	stopped) systemctl start lan-c0d3r || :
		report failed ;;
	preparing) report failed ;;
	esac
	rm -f "$bin.next"
	rm -rf "$work"
}
trap finish EXIT
trap 'exit 1' HUP INT TERM
report downloading
printf 'OK\n'
exec </dev/null >&2

base="https://github.com/jgermade/lan-c0d3r/releases/download/v$version"
archive="lan-c0d3r-linux-$arch.tar.gz"
download() {
	curl -qfsSL --proto '=https' --connect-timeout 10 --max-time 90 --max-filesize "$2" -o "$1" "$base/$1"
}
download SHA256SUMS 65536
download SHA256SUMS.sigstore.json 262144
# Verify with the already-installed binary and its embedded trust roots.
# No files from the candidate are executed before both checks pass.
"$bin" verify-release "$version"
download "$archive" 134217728
report verifying
expected=$(awk -v file="$archive" '$2==file {print $1}' SHA256SUMS)
[ "$(sha256sum "$archive" | cut -d ' ' -f1)" = "$expected" ] || exit 1
tar -xzf "$archive" -O lan-c0d3r > new
install -m 755 new "$bin.next"
[ "$(as_service "$bin.next" --version)" = "lan-c0d3r $version" ] || exit 1

report installing
install -m 700 -d "$backup"
cp -p "$bin" "$backup/previous"
phase=stopped
systemctl stop lan-c0d3r
# Only the service account reads or writes its own directory, even on restore.
as_service test -f "$db"
for suffix in '' -wal -shm; do
	rm -f "$backup/db$suffix"
	if as_service test -f "$db$suffix"; then
		as_service cat "$db$suffix" > "$backup/db$suffix"
	fi
done
phase=swapped
mv -f "$bin.next" "$bin"
report restarting
# Type=notify completes only once the gateway listener is ready.
systemctl start lan-c0d3r
phase=complete
report success

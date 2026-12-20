#!/bin/sh
# Exercise the release package and updater in a temporary filesystem.
set -eu
src=$(pwd)
root=$(mktemp -d)
trap 'rm -rf "$root"' EXIT
cd "$root"
export root
# Stand in for the installed verifier. The Rust tests use a real public bundle.
cat > installed <<'BIN'
#!/bin/sh
case "$1" in
--version) echo lan-c0d3r 1.0.0 ;;
verify-release)
	cmp SHA256SUMS SHA256SUMS.sigstore.json && [ "$2" = 1.1.0 ] ;;
*) exit 1 ;;
esac
BIN
chmod +x installed
printf '#!/bin/sh\necho lan-c0d3r 1.1.0\n' > lan-c0d3r
tar -czf lan-c0d3r-linux-amd64.tar.gz lan-c0d3r
VERSION=1.1.0 sh "$src/scripts/package-release.sh" "$src"
cp SHA256SUMS SHA256SUMS.sigstore.json
sh -n setup.sh
sed -n '/^# UPDATE_HELPER$/,/^UPDATER$/p' setup.sh | sed '1d;$d' > embedded
cmp embedded "$src/scripts/update.sh"
# Route every external side effect to the fixture.
cat >mocks <<'MOCK'
uname() { echo x86_64; }
runuser() { shift 3; "$@"; }
curl() {
	for url do :; done
	cp "$root/${url##*/}" .
}
systemctl() {
	if [ "$1" = start ] && [ -f "$root/break" ]; then
		echo migrated > "$db"
		rm "$root/break"
		return 1
	fi
}
MOCK
# shellcheck disable=SC2016
sed -e 's|^bin=.*|bin=$root/installed|' -e 's|^backup=.*|backup=$root/backup|' \
	-e 's|^db=.*|db=$root/database|' -e 's|^status=.*|status=$root/status|' \
	-e '/^export PATH=/r mocks' embedded > helper
echo original > database
try_update() { printf '%s' "$1" | sh helper; }
for bad in 0.9.9 1.0.0 1.1.0/../ 1.01.0 1.1.1; do
	if try_update "$bad"; then exit 1; fi
done
echo tampered >> SHA256SUMS
if try_update 1.1.0; then exit 1; fi
cp SHA256SUMS.sigstore.json SHA256SUMS
cp lan-c0d3r-linux-amd64.tar.gz original
echo tampered >> lan-c0d3r-linux-amd64.tar.gz
if try_update 1.1.0; then exit 1; fi
mv original lan-c0d3r-linux-amd64.tar.gz
[ "$(./installed --version)" = "lan-c0d3r 1.0.0" ]
touch break
if try_update 1.1.0; then exit 1; fi
grep -qx '1.1.0 rolled_back' status
grep -qx original database
[ "$(./installed --version)" = "lan-c0d3r 1.0.0" ]
try_update 1.1.0
grep -qx '1.1.0 success' status
[ "$(./installed --version)" = "lan-c0d3r 1.1.0" ]

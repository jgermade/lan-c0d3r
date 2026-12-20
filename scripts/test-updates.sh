#!/bin/sh
# Exercise the release package and updater in a temporary filesystem.
set -eu
src=$(pwd)
root=$(mktemp -d)
trap 'rm -rf "$root"' EXIT
cd "$root"
export root
ssh-keygen -q -t ed25519 -N '' -f key
printf '#!/bin/sh\necho lan-c0d3r 1.0.0\n' > installed
chmod +x installed
printf '#!/bin/sh\necho lan-c0d3r 1.1.0\n' > lan-c0d3r
tar -czf lan-c0d3r-linux-amd64.tar.gz lan-c0d3r
SIGNING_KEY=$(cat key) VERSION=1.1.0 sh "$src/scripts/sign-release.sh" "$src"
sh -n setup.sh
sed -n "s/^RELEASE_KEY='\(.*\)'/lan-c0d3r \1/p" setup.sh > signers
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
	-e 's|^signers=.*|signers=$root/signers|' -e '/^export PATH=/r mocks' embedded > helper
echo original > database
try_update() { printf '%s' "$1" | sh helper; }
for bad in 0.9.9 1.0.0 1.1.0/../ 1.01.0 1.1.1; do
	if try_update "$bad"; then exit 1; fi
done
cp lan-c0d3r-linux-amd64.tar.gz original
echo tampered >> lan-c0d3r-linux-amd64.tar.gz
if try_update 1.1.0; then exit 1; fi
mv original lan-c0d3r-linux-amd64.tar.gz
[ "$(./installed)" = "lan-c0d3r 1.0.0" ]
touch break
if try_update 1.1.0; then exit 1; fi
grep -qx '1.1.0 rolled_back' status
grep -qx original database
[ "$(./installed)" = "lan-c0d3r 1.0.0" ]
try_update 1.1.0
grep -qx '1.1.0 success' status
[ "$(./installed)" = "lan-c0d3r 1.1.0" ]

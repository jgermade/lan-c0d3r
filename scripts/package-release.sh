#!/bin/sh
# Run in the release directory. GitHub Actions attests this exact manifest.
set -eu
src=$1
sed -e 's/^PACKAGED_UPDATER=0$/PACKAGED_UPDATER=1/' \
	-e "/^# UPDATE_HELPER$/r $src/scripts/update.sh" "$src/setup.sh" > setup.sh
printf '%s\n' "${VERSION:?}" > VERSION
set -- lan-c0d3r-*.tar.gz
# Installer-only test fixtures build Linux archives; a real Release workflow
# explicitly requires both Windows binaries before reaching this script.
for helper in lan-c0d3r-session-windows-amd64.exe lan-c0d3r-session-windows-arm64.exe; do
    if [ -f "$helper" ]; then set -- "$@" "$helper"; fi
done
sha256sum "$@" setup.sh VERSION > SHA256SUMS

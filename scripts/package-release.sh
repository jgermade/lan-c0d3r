#!/bin/sh
# Run in the release directory. GitHub Actions attests this exact manifest.
set -eu
src=$1
sed -e 's/^PACKAGED_UPDATER=0$/PACKAGED_UPDATER=1/' \
	-e "/^# UPDATE_HELPER$/r $src/scripts/update.sh" "$src/setup.sh" > setup.sh
printf '%s\n' "${VERSION:?}" > VERSION
sha256sum lan-c0d3r-*.tar.gz setup.sh VERSION > SHA256SUMS

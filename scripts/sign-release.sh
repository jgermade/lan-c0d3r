#!/bin/sh
# Run in the release directory, with the source tree as the first argument.
set -eu
src=$1
cp "$src/setup.sh" .
if [ -n "${SIGNING_KEY:-}" ]; then
	key=$(mktemp)
	trap 'rm -f "$key" "$key.pub"' EXIT
	printf '%s\n' "$SIGNING_KEY" > "$key"
	unset SIGNING_KEY
	pub=$(ssh-keygen -y -P '' -f "$key")
	pub=$(printf '%s\n' "$pub" | awk '$1=="ssh-ed25519" {print $1" "$2}')
	[ -n "$pub" ] || exit 1
	sed -i -e "s|^RELEASE_KEY=.*|RELEASE_KEY='$pub'|" -e "/^# UPDATE_HELPER$/r $src/scripts/update.sh" setup.sh
else
	echo '::warning::No release key configured. Only manual updates will be available.'
fi
sha256sum lan-c0d3r-*.tar.gz setup.sh > SHA256SUMS
if [ -n "${key:-}" ]; then
	ssh-keygen -Y sign -f "$key" -n "lan-c0d3r-v$VERSION" SHA256SUMS
fi

#!/bin/sh
# Builds two releases of lan-coders for scripts/test-setup.sh: the version in
# Cargo.toml ("old") and the next patch ("new"), each a directory holding
# lan-coders-linux-<arch>.tar.gz and SHA256SUMS, as a GitHub release has them.
# Debug builds for this machine: the installer is what they test.
#
# Usage: scripts/test-releases.sh DIR
#
# Each version builds from its own copy of the sources, so the checkout's
# version never changes. They share one target directory, target/setup-test.
set -eu

[ $# -eq 1 ] || {
	echo "usage: $0 DIR" >&2
	exit 2
}
cd "$(dirname "$0")/.."
root=$(pwd)
mkdir -p "$1"
out=$(cd "$1" && pwd)
case "$(uname -m)" in
x86_64 | amd64) arch=amd64 ;;
aarch64 | arm64) arch=arm64 ;;
*)
	echo "no release name for $(uname -m)" >&2
	exit 1
	;;
esac
target_dir="$root/target/setup-test"
# The UI build, when there is one; otherwise build.rs embeds a placeholder.
if [ -f ui/dist/index.html ]; then
	LAN_CODERS_UI_DIST="$root/ui/dist"
	export LAN_CODERS_UI_DIST
fi

for which in old new; do
	src="$out/src-$which"
	rm -rf "$src" "${out:?}/$which"
	mkdir -p "$src" "$out/$which"
	cp -R Cargo.toml Cargo.lock crates scripts "$src/"
	if [ "$which" = new ]; then
		version=$("$src/scripts/bump-version.sh" patch)
	else
		version=$(sed -n 's/^version = "\([0-9.]*\)"$/\1/p' crates/lan-coders/Cargo.toml | head -n 1)
	fi
	echo "Building lan-coders $version ($which)..."
	(cd "$src" && CARGO_TARGET_DIR="$target_dir" cargo build --locked --quiet --bin lan-coders)
	tar -C "$target_dir/debug" -czf "$out/$which/lan-coders-linux-$arch.tar.gz" lan-coders
	(cd "$out/$which" && sha256sum lan-coders-*.tar.gz >SHA256SUMS)
	echo "$version" >"$out/$which/VERSION"
	rm -rf "$src"
done
echo "Releases in $out/old and $out/new."

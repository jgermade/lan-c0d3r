#!/bin/sh
# Exercise setup.sh with simulated kernels without invoking the installer.
set -eu
cd "$(dirname "$0")/.."
check() {
	{
		sed -n '/^detect_target() {/,/^}/p' setup.sh
		cat <<'SH'
kernel=$1
uname() {
	case "$1" in
	-s) echo Linux ;;
	-m) echo "$kernel" ;;
	esac
}
detect_target
test "$TARGET" = "$2"
SH
	} | sh -s "$1" "$2"
}

for arch in armv6l armv7l armv8l armhf arm32; do check "$arch" linux-arm32; done
for arch in aarch64 arm64; do check "$arch" linux-arm64; done
for arch in x86_64 amd64; do check "$arch" linux-amd64; done

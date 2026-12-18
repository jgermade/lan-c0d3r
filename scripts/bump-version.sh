#!/bin/sh
# Sets lan-coders' version, in crates/lan-coders/Cargo.toml and Cargo.lock (the
# only places it is written; the binary reads it at build time), and prints it.
#
# Usage: scripts/bump-version.sh major|minor|patch|<x.y.z>
#   major, minor, patch: one more than the current version in that part.
#   x.y.z: exactly that version (the release workflow repeats a computed one).
set -eu

cd "$(dirname "$0")/.."
manifest=crates/lan-coders/Cargo.toml
lock=Cargo.lock

# The package's own version: the first `version = "x.y.z"` line of its manifest.
current=$(sed -n 's/^version = "\([0-9][0-9]*\.[0-9][0-9]*\.[0-9][0-9]*\)"$/\1/p' "$manifest" | head -n 1)
if [ -z "$current" ]; then
	echo "no version = \"x.y.z\" line in $manifest" >&2
	exit 1
fi

major=${current%%.*}
rest=${current#*.}
minor=${rest%%.*}
patch=${rest#*.}

case ${1:-} in
major) new="$((major + 1)).0.0" ;;
minor) new="$major.$((minor + 1)).0" ;;
patch) new="$major.$minor.$((patch + 1))" ;;
*)
	if printf '%s\n' "${1:-}" | grep -Eq '^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)$'; then
		new=$1
	else
		echo "usage: $0 major|minor|patch|<x.y.z>" >&2
		exit 2
	fi
	;;
esac

# Writes a file through a temporary copy, so a failure leaves it as it was.
replace() {
	file=$1
	shift
	awk "$@" "$file" >"$file.tmp" && mv "$file.tmp" "$file"
}

# shellcheck disable=SC2016 # an awk program: $0 is awk's, not the shell's
replace "$manifest" -v old="$current" -v new="$new" '
	!done && $0 == "version = \"" old "\"" { print "version = \"" new "\""; done = 1; next }
	{ print }'

# The lock file's entry for the package: its `version` line follows `name = "lan-coders"`.
# shellcheck disable=SC2016 # an awk program
replace "$lock" -v new="$new" '
	$0 == "name = \"lan-coders\"" { print; found = 1; next }
	found && /^version = / { print "version = \"" new "\""; found = 0; next }
	{ found = 0; print }'

grep -qx "version = \"$new\"" "$manifest" || { echo "$manifest was not updated" >&2; exit 1; }
printf '%s\n' "$new"

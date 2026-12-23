#!/bin/sh
# Stage the version-matched landing page next to the release's setup.sh.
set -eu

version=${1:?release version required}
out=${2:?output directory required}
if ! printf '%s\n' "$version" | grep -Eq '^[0-9]+\.[0-9]+\.[0-9]+$'; then
    echo "Expected a numeric release version (e.g. 0.1.0)" >&2
    exit 1
fi

root=$(dirname "$0")/..
mkdir -p "$out"
sed "s/__RELEASE_VERSION__/$version/g" "$root/site/index.html" > "$out/index.html"
cp "$root/ui/public/favicon.svg" "$out/favicon.svg"
cp "$root/site/logo.png" "$out/logo.png"

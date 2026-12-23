#!/bin/sh
# The Pages job must publish the release's own installer untouched.
set -eu

root=$(dirname "$0")/..
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT HUP INT TERM
printf '%s\n' 'fixture installer' > "$tmp/setup.sh"
cp "$tmp/setup.sh" "$tmp/expected"
sh "$root/scripts/render-landing.sh" 0.0.14 "$tmp"
cmp "$tmp/setup.sh" "$tmp/expected"
cmp "$tmp/favicon.svg" "$root/ui/public/favicon.svg"
# The TOTP URI uses the same fixed public PNG staged with the landing page.
cmp "$tmp/logo.png" "$root/site/logo.png"
grep -Fq 'src="logo.png"' "$tmp/index.html"
grep -Fq 'https://jgermade.github.io/lan-c0d3r/logo.png' "$tmp/index.html"
grep -Fq 'https://jgermade.github.io/lan-c0d3r/logo.png' "$root/crates/lan-c0d3r/src/totp.rs"
grep -Fq 'v0.0.14' "$tmp/index.html"
grep -Fq 'releases/tag/v0.0.14' "$tmp/index.html"
grep -Fq 'https://jgermade.github.io/lan-c0d3r/setup.sh | sh' "$tmp/index.html"
# Documentation entry points must include a native Windows setup path.
grep -Fq 'https://github.com/jgermade/lan-c0d3r/blob/main/docs/machine-setup.md"' "$tmp/index.html"
grep -Fq 'https://github.com/jgermade/lan-c0d3r/blob/main/docs/machine-setup.md#windows-11-experimental' "$tmp/index.html"
grep -Fq '## Windows 11 (experimental)' "$root/docs/machine-setup.md"
grep -Fq '(machine-setup.md#windows-11-experimental)' "$root/docs/windows.md"
if grep -Fq '__RELEASE_VERSION__' "$tmp/index.html"; then
    echo "Unresolved release version" >&2
    exit 1
fi
if sh "$root/scripts/render-landing.sh" 'invalid/version' "$tmp/bad"; then
    echo "Accepted an invalid version" >&2
    exit 1
fi
printf '%s\n' 'Landing release packaging passed.'

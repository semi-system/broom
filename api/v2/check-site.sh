#!/usr/bin/env bash
# Run against a Jekyll output directory (file://) or a running preview (HTTP).
set -euo pipefail
origin=${1:?Pass the site origin, including any base path}
base="${origin%/}/docs/api/v2"
cd "$(dirname "$0")"
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT

fetch() {
    curl --fail --silent --show-error --location "$base/$1" --output "$tmp/$2" || {
        echo "Cannot load $base/$1" >&2
        exit 1
    }
}

fetch reference/index.html reference.html
fetch index.html index.html
# Scalar needs the URL as its base for resolving relative references.
grep -Eq "url: ['\"][^'\"]*/docs/api/v2/openapi.yaml['\"]" "$tmp/reference.html"
for page in reference.html index.html; do
    grep -Eq 'href="[^"]*/docs/api/v2/openapi.zip"' "$tmp/$page"
done
grep -Eq 'href="[^"]*/docs/api/v2/openapi.yaml"' "$tmp/index.html"

fetch openapi.zip openapi.zip
unzip -tq "$tmp/openapi.zip"
shopt -s globstar
for file in openapi.yaml spec/**/*.yaml; do
    fetch "$file" source
    cmp "$file" "$tmp/source"
    unzip -p "$tmp/openapi.zip" "$file" > "$tmp/archived"
    cmp "$file" "$tmp/archived"
    echo "Verified $file on site and in ZIP"
done

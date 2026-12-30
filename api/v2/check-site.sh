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
grep -Fq '/docs/api/v2/openapi.json' "$tmp/reference.html"
# Compare each standalone download with a fresh export, outside the source tree.
mkdir "$tmp/expected"
cargo run --quiet --locked --manifest-path rust/Cargo.toml --example standalone -- "$tmp/expected"
for file in openapi.json openapi.yaml; do
    grep -Fq "/docs/api/v2/$file" "$tmp/index.html"
    fetch "$file" "$file"
    cmp "$tmp/expected/$file" "$tmp/$file"
    echo "Verified standalone $file"
done

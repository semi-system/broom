#!/usr/bin/env bash
# Run after the normal dev build, with the same Cargo target directory.
set -euo pipefail
cd "$(dirname "$0")/../../mgmt"
rounds=${1:-3}
[[ $rounds =~ ^[1-9][0-9]*$ ]] || { echo 'Expected a positive round count' >&2; exit 2; }
unset BROOM_IT_INNER
for ((i=1; i<=rounds; i++)); do
    echo "Health regression round $i/$rounds"
    cargo test --locked --bin bootrom-mgmt health
    cargo test --locked --test api --test cluster health_
done

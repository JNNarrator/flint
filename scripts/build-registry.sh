#!/usr/bin/env bash
# Turn registry/plugins/*.toml into registry/index.json.
#
# Uses the launcher itself rather than a separate generator, so the index is
# produced by the same parser that reads it. A generator written twice would
# drift, and the drift would be discovered by users.
#
# CI runs this and fails the pull request when the committed index.json is
# stale, which keeps the two in step without anyone remembering to.
set -euo pipefail

cd "$(dirname "$0")/.."

BIN="${FLINT_BIN:-target/release/flint}"
if [ ! -x "$BIN" ]; then
    echo "building $BIN" >&2
    cargo build --release --features flint-app/gui >/dev/null
fi

"$BIN" plugin registry registry

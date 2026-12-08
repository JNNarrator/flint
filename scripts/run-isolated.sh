#!/usr/bin/env bash
# Run the app against a throwaway data directory.
#
# The real one holds the index, permissions and installed plugins. A test that
# deletes it - mine did, twice - costs a full rescan and every installed plugin.
# This points FLINT_DATA_DIR at a temporary directory so a destructive test is
# harmless.
#
#   scripts/run-isolated.sh gui          # a clean sandbox every time
#   scripts/run-isolated.sh plugin list
set -euo pipefail

SANDBOX="${FLINT_SANDBOX_DIR:-/tmp/flint-sandbox}"

# A fresh sandbox each run, unless the caller wants to reuse one (useful when
# seeding plugins before starting).
if [ "${FLINT_KEEP_SANDBOX:-0}" != "1" ]; then
    rm -rf "$SANDBOX"
fi
mkdir -p "$SANDBOX"

export FLINT_DATA_DIR="$SANDBOX"

BIN="${FLINT_BIN:-target/release/flint}"
echo "sandbox: $SANDBOX" >&2
exec "$BIN" "$@"

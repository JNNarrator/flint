#!/usr/bin/env bash
# Pre-release doc sanity check.
#
# The docs drifted from the code once (v1.0.0 era vs v1.3.5+); this is the cheap
# mechanical part of keeping them honest. It does NOT judge content - it only
# checks the version numbers and required sections line up, so a release cannot
# ship with a CHANGELOG heading that names the wrong version.
#
# Usage: scripts/check-docs.sh   (run from the repo root, or anywhere: it cd's)
set -euo pipefail

cd "$(dirname "$0")/.."

version=$(awk -F'"' '/^\[workspace.package\]/{f=1} f && /^version/{print $2; exit}' Cargo.toml)
if [ -z "${version:-}" ]; then
    echo "FAIL: could not read workspace version from Cargo.toml" >&2
    exit 1
fi
echo "workspace version: $version"

fail=0

# CHANGELOG must have either an unreleased section or a heading for this version.
if grep -qE "^## 未发布" CHANGELOG.md || grep -qE "^## ${version}([ ·]|$)" CHANGELOG.md; then
    echo "OK  CHANGELOG has a section for ${version} (or 未发布)"
else
    echo "FAIL: CHANGELOG.md has no '## 未发布' and no '## ${version}' heading" >&2
    fail=1
fi

# 进度与问题 must name the current version somewhere near the top.
if grep -qE "当前版本：\`?v?${version}" docs/进度与问题.md; then
    echo "OK  进度与问题 names 当前版本 ${version}"
else
    echo "WARN: docs/进度与问题.md does not mention 当前版本 ${version} near the top"
fi

# A hand-test checklist should exist for the version being released.
if ls "docs/手测清单-${version}.md" >/dev/null 2>&1; then
    echo "OK  docs/手测清单-${version}.md exists"
else
    echo "WARN: docs/手测清单-${version}.md not found (fine for an unreleased build)"
fi

# The release signing seq file must be present and numeric.
if [ -f packaging/update-seq.txt ] && grep -qE '^[0-9]+$' packaging/update-seq.txt; then
    echo "OK  packaging/update-seq.txt = $(tr -d '[:space:]' < packaging/update-seq.txt)"
else
    echo "FAIL: packaging/update-seq.txt missing or not a number (bump it every release)" >&2
    fail=1
fi

if [ "$fail" -ne 0 ]; then
    echo "doc check: FAILED" >&2
    exit 1
fi
echo "doc check: ok"

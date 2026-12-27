#!/usr/bin/env bash
# Local gate before every push (CI is manual; see .github/workflows/ci.yml).
# Usage: scripts/check.sh           fmt + clippy + tests (whole workspace)
#        scripts/check.sh --quick   skip the UI crate (faster, core crates only)
set -euo pipefail
cd "$(dirname "$0")/.."

scope=(--workspace)
[[ "${1:-}" == "--quick" ]] && scope=(--workspace --exclude verdigris-ui)

step() { printf '\n== %s\n' "$*"; }
step "cargo fmt --check";  cargo fmt --all --check
step "cargo clippy";       cargo clippy "${scope[@]}" --all-targets -- -D warnings
step "cargo test";         cargo test "${scope[@]}"
printf '\nall checks passed\n'

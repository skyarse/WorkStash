#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
export PYTHONDONTWRITEBYTECODE=1

# actionlint 1.7.12 predates the ubuntu-26.04 runner.
SHELLCHECK_OPTS='--severity=warning' actionlint -ignore '^label "ubuntu-26\.04" is unknown\.'

# Resolve the toolchain and native libraries even when Git starts in a plain shell.
runner=()
if command -v utaru-dev >/dev/null; then
    runner=(utaru-dev)
fi

export CARGO_PROFILE_DEV_DEBUG=${CARGO_PROFILE_DEV_DEBUG:-0}
"${runner[@]}" cargo fmt --all -- --check
"${runner[@]}" cargo clippy --locked --all-targets -- -D warnings
"${runner[@]}" cargo test --locked
"${runner[@]}" cargo build --locked

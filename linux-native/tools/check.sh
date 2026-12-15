#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
cargo fmt --all --check
cargo clippy --locked --all-targets --all-features -j 2 -- -D warnings
cargo test --locked -j 2
LIBREPODS_PRIVATE_BUS_TEST=1 dbus-run-session -- cargo test --locked --test control --test media --test battery -- --ignored
tools/test-playback-recovery.sh
TEST_RECOVERY=1 tools/test-pipewire.sh
TEST_RATE=48000 SKIP_BUILD=1 tools/test-pipewire.sh
TEST_RATE=44100 SKIP_BUILD=1 tools/test-pipewire.sh
cargo build --locked --features iced -j 2

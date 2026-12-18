#!/usr/bin/env bash
#
# Dual-target compile gate for Vox.
#
# A change is NOT done until BOTH of these are 0 warnings / 0 errors:
#   1. cargo clippy --all-targets --release --no-default-features      (desktop)
#   2. cargo clippy --target aarch64-linux-android --lib --release     (Android)
#
# Usage:
#   scripts/verify-targets.sh                 # desktop + Android clippy
#   scripts/verify-targets.sh desktop         # desktop only (no NDK needed)
#   scripts/verify-targets.sh link            # + Android RELEASE LINK (slow, ~20min cold)
#
# The toolchain env lives in `app/src-tauri/scripts/android-env.sh` — this script sources it.
# Source that file directly before running `pnpm tauri android build`, which does
# NOT set BINDGEN_EXTRA_CLANG_ARGS on its own.
#
# See .agents/rules/android-style-guide.md.

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_DIR="$(cd "${SCRIPT_DIR}/.." && pwd)"
cd "${REPO_DIR}"

MODE="${1:-both}"

# First gate: Static architectural invariants
echo "==> backend architectural invariant lint: ${REPO_DIR}/scripts/lint-arch.sh"
"${REPO_DIR}/scripts/lint-arch.sh"

# `-D warnings` is essential: plain `cargo clippy` exits 0 even when it prints
# warnings, so without it the success message could lie. It applies to workspace
# members only, not third-party dependencies.
# Disallowed methods (RULE-CONC-01 etc.) are denied for all targets. Tests and
# benches currently pass this lint, so one all-targets pass uses the same
# clippy flags/fingerprint instead of recompiling Vox twice.
#
# Keep `--no-default-features` consistent across all desktop steps so Cargo
# reuses the same fingerprint/cache instead of recompiling Vox on every flag
# change. clippy and cargo build use different rustc wrappers, so one rebuild
# between the clippy pass and the build pass is possible.
echo "==> desktop clippy (all targets): cargo clippy -p vox-core -p Vox --all-targets --release --no-default-features -D warnings -D clippy::disallowed_methods"
cargo clippy -p vox-core -p Vox --all-targets --release --no-default-features -- -D warnings -D clippy::disallowed_methods

echo "==> desktop build (Vox binary + sidecars)"
cargo build -p Vox --bin Vox --release --no-default-features
cargo build --release --no-default-features -p vox-llm -p vox-tts-clone -p vox-tts-cloud

echo "==> desktop build (CLI binaries)"
cargo build --release --no-default-features -p vox-cli -p vox-trigger

# Pre-warm the test graph with the exact package selection scripts/test.sh
# uses, so a test.sh run right after this gate reuses the cached test
# artifacts instead of recompiling several hundred units under a different
# feature-unification fingerprint. Builds test binaries only; runs nothing.
echo "==> desktop test-graph pre-warm (nextest --no-run, same selection as scripts/test.sh)"
cargo nextest run -p vox-core -p Vox -p vox-cli --release --no-run

if [[ "$MODE" == "desktop" ]]; then
    echo
    echo "OK: desktop compiles with 0 warnings / 0 errors."
    exit 0
fi

# shellcheck source=app/src-tauri/scripts/android-env.sh
source "${REPO_DIR}/app/src-tauri/scripts/android-env.sh"

echo "==> android: cargo clippy -p vox-core -p Vox --target aarch64-linux-android --lib --release -D warnings -D clippy::disallowed_methods"
cargo clippy -p vox-core -p Vox --target "$ANDROID_TARGET" --lib --release -- -D warnings -D clippy::disallowed_methods

echo
echo "OK: both targets compile with 0 warnings / 0 errors."

if [[ "$MODE" == "link" ]]; then
    # `crate-type = ["lib"]` yields an rlib, so `cargo build --lib` never links.
    # The bin target is what proves the native stack actually resolves symbols.
    # This is the gate that caught duplicate ggml symbols between llama-cpp-sys-4
    # and chatterbox-rs, which `cargo check` structurally cannot see.
    echo
    echo "==> android release LINK: cargo build -p Vox --target aarch64-linux-android --release --bin Vox"
    cargo build -p Vox --target "$ANDROID_TARGET" --release --bin Vox
    echo
    echo "OK: arm64-v8a binary linked."
    file "${REPO_DIR}/app/src-tauri/target/$ANDROID_TARGET/release/Vox"
fi

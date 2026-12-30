#!/usr/bin/env bash
# Local test entry point. Vox does not run tests in CI by design.
# CI is compile-only (see .agents/rules/testing-style-guide.md §7.1).
#
# Usage:
#   ./scripts/test.sh default          # unit + structural seams, no models, no network
#   ./scripts/test.sh models           # seams that load ONNX/GGUF weights
#   ./scripts/test.sh all              # every binary, sequential, non-ignored (default tier)
#   ./scripts/test.sh remote           # only the remote control binaries
#   ./scripts/test.sh live [args...]   # live-drive smoke test against vox.sock (scripts/live_drive.sh)
#   ./scripts/test.sh seam <binary>    # one seam binary, e.g. seam vad_segmentation_test
#
# Environment:
#   VOX_MODELS_DIR   model root (default: $HOME/.vox/models)

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_DIR="$(cd "${SCRIPT_DIR}/.." && pwd)"
cd "${REPO_DIR}"

SHELL_TESTS="${REPO_DIR}/app/src-tauri/tests"
CORE_TESTS="${REPO_DIR}/crates/vox-core/tests"
CLI_TESTS="${REPO_DIR}/cli/vox-cli/tests"

TIER="${1:-all}"
SEAM="${2:-}"

export VOX_MODELS_DIR="${VOX_MODELS_DIR:-$HOME/.vox/models}"
export RAYON_NUM_THREADS="${RAYON_NUM_THREADS:-$(nproc)}"
export OMP_NUM_THREADS="${OMP_NUM_THREADS:-$(nproc)}"

if [ "$TIER" != "live" ] && [ -z "${VOX_HOME:-}" ]; then
  TEST_SANDBOX_DIR=$(mktemp -d -t vox-test-sandbox-XXXXXX)
  export VOX_HOME="$TEST_SANDBOX_DIR"
  cleanup_test_sandbox() {
    rm -rf "$TEST_SANDBOX_DIR"
  }
  trap cleanup_test_sandbox EXIT
fi

# Canonical package selection: identical to the pre-warm step in
# scripts/verify-targets.sh, so feature unification (and therefore dep
# fingerprints) match. A bare workspace-wide run would unify sidecar/CLI
# dependency features into shared crates and rebuild several hundred units
# that the verify gate already built under a different fingerprint.
run() {
  cargo nextest run -p vox-core -p Vox -p vox-cli "$@" --release --test-threads=1 --no-fail-fast
}

build_trigger() {
  # cli_e2e_test spawns the real vox-trigger binary located in the target
  # dir; CARGO_BIN_EXE_vox only builds vox-cli's own bins, so the trigger
  # must be built explicitly. Cheap no-op when fresh.
  cargo build -p vox-trigger --release --no-default-features
}

binaries() {
  # Seam binaries live in three trees since the B3 migration (shell-bound
  # seams stay in app/src-tauri/tests; pure seams moved to vox-core;
  # cli_e2e_test lives with vox-cli).
  { find "${SHELL_TESTS}" -maxdepth 1 -name '*_test.rs' -printf '%f\n';
    find "${CORE_TESTS}" -maxdepth 1 -name '*_test.rs' -printf '%f\n';
    find "${CLI_TESTS}" -maxdepth 1 -name '*_test.rs' -printf '%f\n'; } \
    | sed 's/\.rs$//' | sort -u
}

is_remote() {
  case "$1" in
    remote_*) return 0 ;;
    *) return 1 ;;
  esac
}

in_default_tier() {
  grep -qxF "$1" "${SHELL_TESTS}/tier-default.txt" 2>/dev/null
}

echo "VOX_MODELS_DIR=$VOX_MODELS_DIR"
echo "tier=$TIER"

case "$TIER" in
  seam)
    if [ -z "$SEAM" ]; then
      echo "usage: $0 seam <binary>" >&2
      exit 2
    fi
    [ "$SEAM" = cli_e2e_test ] && build_trigger
    run --test "$SEAM"
    ;;
  default)
    build_trigger
    run --lib
    while IFS= read -r t; do
      [ -z "$t" ] && continue
      case "$t" in \#*) continue ;; esac
      run --test "$t"
    done < "${SHELL_TESTS}/tier-default.txt"
    ;;
  models)
    # Every non-remote binary, with model weights reachable. Default-tier binaries are
    # included on purpose: some of them have a model-dependent branch (for example the
    # transliteration fallback) that only runs when the weights are present.
    build_trigger
    run --lib
    while IFS= read -r t; do
      is_remote "$t" && continue
      run --test "$t"
    done < <(binaries)
    ;;
  all)
    # Every binary, including the remote control seams. `all` means all.
    build_trigger
    run --lib
    while IFS= read -r t; do
      run --test "$t"
    done < <(binaries)
    ;;
  remote)
    # The remote control binaries, gated because the feature is work in progress.
    while IFS= read -r t; do
      is_remote "$t" || continue
      run --test "$t"
    done < <(binaries)
    ;;
  live)
    shift || true
    exec "${SCRIPT_DIR}/live_drive.sh" "$@"
    ;;
  *)
    echo "unknown tier: $TIER (expected default | models | all | remote | live | seam)" >&2
    exit 2
    ;;
esac

#!/usr/bin/env bash
# Live-drive smoke driver for the T1 CLI verbs over vox.sock:
#   vox send, vox session pause|resume|end|stop-turn, vox answer, vox dump
#
# Usage:
#   ./scripts/live_drive.sh                  # self-contained: sandbox VOX_HOME,
#                                            # starts `vox service`, drives verbs, stops it
#   ./scripts/live_drive.sh --external --with-end
#                                            # drive an ALREADY-RUNNING host (GUI or
#                                            # `vox serve`); never starts/stops it.
#                                            # Set VOX_HOME to that host's home first.
#
# Environment:
#   VOX_BIN        vox binary (default: <repo>/target/release/vox, else `vox` on PATH)
#   VOX_HOME       host home (sandboxed automatically unless --external)
#   VOX_LIVE_TEXT  text for `vox send` (default: "live_drive smoke ping")
#   KEEP_SANDBOX=1 keep the sandbox dir instead of deleting it on exit
#
# Exit code: 0 when the host answers over vox.sock (host-side rejections such
# as "no pending question" or "session not engaged" are reported per-step and
# are NOT failures — they prove the verb reached the live host). 1 only when
# the host never comes up or a verb cannot connect to vox.sock at all.

set -uo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_DIR="$(cd "${SCRIPT_DIR}/.." && pwd)"
cd "${REPO_DIR}"

EXTERNAL=0
WITH_END=""
for arg in "$@"; do
    case "$arg" in
        --external) EXTERNAL=1 ;;
        --with-end) WITH_END=1 ;;
        *) echo "live_drive: unknown argument: $arg" >&2; exit 2 ;;
    esac
done
if [ -z "$WITH_END" ]; then
    # Ending the session is safe by default only against a disposable sandbox host.
    if [ "$EXTERNAL" -eq 0 ]; then WITH_END=1; else WITH_END=0; fi
fi

# --- binary resolution -------------------------------------------------------
if [ -n "${VOX_BIN:-}" ]; then
    :
elif [ -x "${REPO_DIR}/target/release/vox" ]; then
    VOX_BIN="${REPO_DIR}/target/release/vox"
else
    VOX_BIN="vox"
fi
if ! command -v "${VOX_BIN}" >/dev/null 2>&1 && [ ! -x "${VOX_BIN}" ]; then
    echo "live_drive: vox binary not found (VOX_BIN=${VOX_BIN}); build release first" >&2
    exit 1
fi

LIVE_TEXT="${VOX_LIVE_TEXT:-live_drive smoke ping}"
FAILURES=0

step() {
    # step <label> <command...> — run, echo verbatim exit/output, flag transport failures.
    local label="$1"; shift
    echo "—— step: ${label} (\$ $*)"
    local out rc
    out="$("$@" 2>&1)" && rc=0 || rc=$?
    [ -n "$out" ] && echo "$out"
    case "$out" in
        *"connect to "*" failed"*)
            echo "RESULT ${label}: TRANSPORT-FAILURE exit=${rc}"
            FAILURES=$((FAILURES + 1))
            ;;
        *)
            echo "RESULT ${label}: exit=${rc}"
            ;;
    esac
}

# --- host bring-up -----------------------------------------------------------
SANDBOX_DIR=""
cleanup() {
    if [ "$EXTERNAL" -eq 0 ]; then
        "${VOX_BIN}" service stop >/dev/null 2>&1 || true
        if [ -z "${KEEP_SANDBOX:-}" ] && [ -n "$SANDBOX_DIR" ]; then
            rm -rf "$SANDBOX_DIR"
        else
            echo "live_drive: sandbox kept at ${SANDBOX_DIR}"
        fi
    fi
}
trap cleanup EXIT

if [ "$EXTERNAL" -eq 0 ]; then
    SANDBOX_DIR="$(mktemp -d -t vox-live-drive-XXXXXX)"
    export VOX_HOME="$SANDBOX_DIR"
    echo "—— starting sandbox host (VOX_HOME=${VOX_HOME})"
    if ! "${VOX_BIN}" service start --auto-setup; then
        echo "live_drive: sandbox host failed to start" >&2
        exit 1
    fi
fi

step "status" "${VOX_BIN}" status
# The host must answer before any verb means anything.
STATUS_OUT="$("${VOX_BIN}" status 2>&1 || true)"
case "$STATUS_OUT" in
    *"status: running"*) ;;
    *)
        echo "live_drive: host is not running; verb steps would only prove connect failure" >&2
        echo "$STATUS_OUT" >&2
        exit 1
        ;;
esac

# --- T1 verbs ----------------------------------------------------------------
step "send" "${VOX_BIN}" send "${LIVE_TEXT}"
step "session-pause" "${VOX_BIN}" session pause
step "session-resume" "${VOX_BIN}" session resume
step "session-stop-turn" "${VOX_BIN}" session stop-turn

# answer: a bare invocation is a usage error by contract (exit 2, no socket I/O).
step "answer-usage-error" "${VOX_BIN}" answer --session-id 0 --turn-id 0 --call-id live-drive-none
# answer --skip against a (probably) nonexistent pending question: the host
# rejects it, which still proves the verb reached submit_user_answer.
step "answer-skip" "${VOX_BIN}" answer --session-id 0 --turn-id 0 --call-id live-drive-none --skip

# dump: needs a persisted session id; reuse the first from `session list`.
SESSION_ID=""
LIST_ERR_FILE="$(mktemp -t vox-live-drive-err-XXXXXX)"
LIST_JSON="$("${VOX_BIN}" session list --format json 2>"${LIST_ERR_FILE}")" || {
    echo "live_drive: session list failed: $(cat "${LIST_ERR_FILE}") ${LIST_JSON}" >&2
    LIST_JSON=""
}
if [ -s "${LIST_ERR_FILE}" ] && [ -n "${LIST_JSON}" ]; then
    echo "live_drive: session list stderr: $(cat "${LIST_ERR_FILE}")" >&2
fi
rm -f "${LIST_ERR_FILE}"
if [ -n "$LIST_JSON" ] && command -v python3 >/dev/null 2>&1; then
    SESSION_ID="$(printf '%s' "$LIST_JSON" | python3 -c \
        'import json,sys; d=json.load(sys.stdin); s=d.get("sessions") or []; print(s[0].get("id","") if s else "")' \
        )" || {
        echo "live_drive: failed to parse session list JSON" >&2
        SESSION_ID=""
    }
fi
if [ -n "$SESSION_ID" ]; then
    step "dump" "${VOX_BIN}" dump "$SESSION_ID" --format json
else
    echo "RESULT dump: SKIPPED (no persisted session in this host yet)"
fi

if [ "$WITH_END" -eq 1 ]; then
    step "session-end" "${VOX_BIN}" session end
else
    echo "RESULT session-end: SKIPPED (pass --with-end to exercise it)"
fi

# --- verdict -----------------------------------------------------------------
if [ "$FAILURES" -ne 0 ]; then
    echo "live_drive: FAIL (${FAILURES} transport failure(s))"
    exit 1
fi
echo "live_drive: OK (host reachable over vox.sock; see per-step RESULT lines)"

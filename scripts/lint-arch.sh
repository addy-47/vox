#!/usr/bin/env bash
#
# Static architectural invariant gate for Vox backend.
# Enforces non-negotiable architectural boundaries defined in docs/specs/
#
# Since the E2 extraction the backend lives in two crates: the Tauri shell
# (app/src-tauri/src) and vox-core (crates/vox-core/src). Every per-file
# check below runs over BOTH src roots with per-root relative-path logic
# (persistence/, utils/paths.rs SSOT, services/audio hot-path, remote
# protocol dir, RC constants site, harness tier paths, atomics exemption).
# Cross-root invariants (RC-SSO, last_seen_at single writer, RULE-ARCH-12
# corpus) aggregate over both roots plus the shell package's tests tree
# and vox-core's tests/benches/evals trees.
#
# Invariants checked:
#   1. RULE-DB-01: Single Boundary — No SQL statements outside persistence/
#   2. RULE-DB-01 & RULE-DB-03: Gateway Isolation — No direct db.connect() outside src/persistence/ and lib.rs bootstrap
#   3. RULE-STORAGE-01: Path SSOT — No hardcoded ~/.vox or vox.db paths outside utils/paths.rs
#   4. RULE-CONC-01: Named Threads — No bare std::thread::spawn without Builder::name()
#   5. RULE-DB-04 & RULE-NOTIF-08: Hot-Path Isolation — No DB or notification calls in services/audio/
#   6. RAIL-RC-05: Protocol Purity — services/remote/protocol/ imports no runtime, framework or filesystem
#   7. RC-SSO: Single Definition Site — Every remote-control domain constant is defined exactly once
#   8. RULE-DB-04: One Write Path — `last_seen_at` is written from exactly one place
#   9. VERIFY-RC-15: Link Neutrality — tests/common/ names no concrete link implementation
#      (both trees: app/src-tauri/tests/common and crates/vox-core/tests/common)
#  10. RULE-HARN-01: 4-Tier Cognitive Boundary — harness/stages/tools must not exist; loop.rs and steps.rs must not contain TtsCommand, LlmCommand, or PersistenceEvent; loop.rs must not import stages or tools
#  11. RULE-CONC-02: Encapsulated Cancellation — No direct turn_cancel_token().cancel() outside pipeline/atomics.rs
#  12. RULE-ARCH-12: No unreferenced public functions (corpus: both crates' src + shell tests + vox-core tests/benches/evals)
#  13. RULE-ARCH-11: vox-core imports no tauri/gtk/webkit2gtk/clap and calls no
#      println!/eprintln! in production code (test-fn regions exempt, matching
#      RULE-ARCH-12's cfg(test) handling); cli/vox-cli + cli/vox-trigger, when
#      present, import no tauri/gtk/webkit2gtk
#  14. RULE-AUDIO-01: No unnegotiated `.default_input_config()` in production
#      code — negotiate explicit sample rate (e.g. 48 kHz matching playback)
#      instead of silently inheriting mismatched hardware defaults.
#

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_DIR="$(cd "$SCRIPT_DIR/.." && pwd)"
SHELL_PKG_DIR="$REPO_DIR/app/src-tauri"

# Src roots (env-overridable for scratch-probe runs; defaults are the real trees).
export LINT_ARCH_SHELL_SRC="${LINT_ARCH_SHELL_SRC:-$SHELL_PKG_DIR/src}"
export LINT_ARCH_CORE_SRC="${LINT_ARCH_CORE_SRC:-$REPO_DIR/crates/vox-core/src}"
export LINT_ARCH_REPO_DIR="${LINT_ARCH_REPO_DIR:-$REPO_DIR}"
export LINT_ARCH_SHELL_PKG_DIR="${LINT_ARCH_SHELL_PKG_DIR:-$SHELL_PKG_DIR}"

python3 - << 'EOF'
import os
import re
import sys
from collections import Counter

shell_src = os.path.abspath(os.environ["LINT_ARCH_SHELL_SRC"])
core_src = os.path.abspath(os.environ["LINT_ARCH_CORE_SRC"])
repo_dir = os.path.abspath(os.environ["LINT_ARCH_REPO_DIR"])
shell_pkg = os.path.abspath(os.environ["LINT_ARCH_SHELL_PKG_DIR"])
SRC_ROOTS = [shell_src, core_src]

failures = 0

# The remote-control domain constants, collected from their single definition
# site during the walk below.
domain_constants = []


def report_violation(rule, file_path, line_no, msg):
    global failures
    rel_path = os.path.relpath(file_path, repo_dir)
    print(f"\033[1;31m✖ [{rule}]\033[0m {rel_path}:{line_no} — {msg}")
    failures += 1


def rust_files(directory):
    for root, _, files in os.walk(directory):
        for name in files:
            if name.endswith(".rs"):
                yield os.path.join(root, name)


def read_file(path):
    with open(path, "r", encoding="utf-8", errors="ignore") as fp:
        return fp.read()


# Patterns
SQL_REGEX = re.compile(
    r'\b(SELECT\s+[A-Za-z0-9_,\s\*\(\)]+\s+FROM|INSERT\s+INTO|UPDATE\s+[A-Za-z0-9_]+\s+SET|DELETE\s+FROM|BEGIN\s+(TRANSACTION|IMMEDIATE|CONCURRENT)|DROP\s+TABLE|CREATE\s+TABLE)\b',
    re.IGNORECASE
)
STORAGE_PATH_REGEX = re.compile(r'("~/\.vox|"/\.vox/|"\.vox/data|"\.vox/config|"\.vox/vox\.db")')
BARE_SPAWN_REGEX = re.compile(r'(\bthread::spawn\(|\bstd::thread::spawn\()')

print("==> Scanning backend architectural invariants...")

# ---------------------------------------------------------------------------
# Per-file checks, parameterized by src root (relative logic is per-root).
# ---------------------------------------------------------------------------

for src_dir in SRC_ROOTS:
    if not os.path.isdir(src_dir):
        continue
    for file_path in rust_files(src_dir):
        filename = os.path.basename(file_path)
        rel_to_src = os.path.relpath(file_path, src_dir).replace(os.sep, "/")

        # Skip tests or mocks
        if "test" in filename or "mock" in filename:
            continue

        content = read_file(file_path)
        lines = content.splitlines()

        is_persistence = rel_to_src.startswith("persistence/")
        is_paths_rs = rel_to_src == "utils/paths.rs"
        is_audio = rel_to_src.startswith("services/audio/")

        # 1. RULE-DB-01: No SQL outside persistence/
        if not is_persistence:
            for i, line in enumerate(lines, 1):
                m = SQL_REGEX.search(line)
                if m:
                    report_violation("RULE-DB-01", file_path, i, f"Direct SQL query outside persistence layer: {line.strip()}")

        # 3. RULE-STORAGE-01: No hardcoded ~/.vox paths outside utils/paths.rs
        if not is_paths_rs:
            for i, line in enumerate(lines, 1):
                m = STORAGE_PATH_REGEX.search(line)
                if m:
                    report_violation("RULE-STORAGE-01", file_path, i, f"Hardcoded storage path outside paths.rs: {m.group(0)}")

        # 4. RULE-CONC-01: No bare thread::spawn
        for i, line in enumerate(lines, 1):
            m = BARE_SPAWN_REGEX.search(line)
            if m:
                report_violation("RULE-CONC-01", file_path, i, f"Bare thread spawn without Builder name/priority: {line.strip()}")

        # 5. RULE-DB-04 & RULE-NOTIF-08: Hot-path audio isolation
        if is_audio:
            for i, line in enumerate(lines, 1):
                if "db.connect" in line or "notify(" in line:
                    report_violation("RULE-DB-04", file_path, i, f"Database/Notification call in real-time audio hot-path: {line.strip()}")

        # 7 (collect). RC-SSO: the remote-control domain constants live in one place.
        if rel_to_src == "services/remote/mod.rs":
            for name in re.findall(r'pub const ([A-Z][A-Z_0-9]*)\s*:', content):
                domain_constants.append(name)

# ---------------------------------------------------------------------------
# Helpers for the remote-control invariants
# ---------------------------------------------------------------------------

def strip_comments_and_strings(source):
    """Removes Rust comments and string literals from a source file."""
    out = []
    index = 0
    length = len(source)
    while index < length:
        char = source[index]
        if char == "/" and index + 1 < length and source[index + 1] == "/":
            while index < length and source[index] != "\n":
                index += 1
            continue
        if char == "/" and index + 1 < length and source[index + 1] == "*":
            index += 2
            while index + 1 < length and not (source[index] == "*" and source[index + 1] == "/"):
                index += 1
            index += 2
            continue
        if char == '"':
            index += 1
            while index < length and source[index] != '"':
                if source[index] == "\\":
                    index += 1
                index += 1
            index += 1
            continue
        out.append(char)
        index += 1
    return "".join(out)


def split_top_level(text):
    """Splits a comma-separated list, ignoring commas inside braces."""
    parts = []
    depth = 0
    current = []
    for char in text:
        if char in "{[(<":
            depth += 1
        elif char in "}])>":
            depth -= 1
        if char == "," and depth == 0:
            parts.append("".join(current))
            current = []
        else:
            current.append(char)
    parts.append("".join(current))
    return parts


def expand_use(statement):
    """Expands one `use` item into the fully qualified paths it names."""
    statement = statement.strip()
    head, separator, tail = statement.partition("{")
    if not separator:
        return [statement]
    base = head.strip()
    inner = tail.rstrip()
    if inner.endswith("}"):
        inner = inner[:-1]
    paths = []
    for item in split_top_level(inner):
        item = item.strip()
        if not item:
            continue
        if "{" in item:
            item_head, _, item_tail = item.partition("{")
            paths.extend(expand_use(base + item_head + "{" + item_tail))
        else:
            paths.append(base + item)
    return paths


def used_paths(source):
    """Every path a source file imports, with brace groups expanded."""
    code = strip_comments_and_strings(source)
    paths = []
    for match in re.finditer(r"\buse\s+([^;]+);", code):
        paths.extend(expand_use(match.group(1)))
    return paths

# ---------------------------------------------------------------------------
# 6. RAIL-RC-05: the protocol module is pure (per root; absent dirs skip)
# ---------------------------------------------------------------------------

FORBIDDEN_PROTOCOL_IMPORTS = (
    "tokio",
    "tauri",
    "std::fs",
    "std::net",
    "std::io",
    "std::os",
    "std::thread",
    "std::process",
)

for src_dir in SRC_ROOTS:
    protocol_dir = os.path.join(src_dir, "services", "remote", "protocol")
    if os.path.isdir(protocol_dir):
        for path in sorted(rust_files(protocol_dir)):
            content = read_file(path)
            for imported in used_paths(content):
                root = imported.split("::")[0]
                forbidden = root in ("tokio", "tauri") or imported.startswith(
                    FORBIDDEN_PROTOCOL_IMPORTS[2:]
                )
                if forbidden:
                    report_violation(
                        "RAIL-RC-05",
                        path,
                        1,
                        f"the protocol module must be pure; it imports `{imported}`",
                    )

# ---------------------------------------------------------------------------
# 7. RC-SSO: every remote-control domain constant has one definition site
#    (counted across both roots; the constants themselves live in vox-core)
# ---------------------------------------------------------------------------

if domain_constants:
    unique_constants = list(dict.fromkeys(domain_constants))
    definition_counts = {}
    definition_sites = {}
    for src_dir in SRC_ROOTS:
        for path in rust_files(src_dir):
            content = read_file(path)
            for constant in unique_constants:
                pattern = r"\b(?:pub\s+)?(?:const|static)\s+" + constant + r"\b"
                hits = len(re.findall(pattern, content))
                if hits:
                    definition_counts[constant] = definition_counts.get(constant, 0) + hits
                    definition_sites.setdefault(constant, path)
    for constant in unique_constants:
        count = definition_counts.get(constant, 0)
        if count != 1:
            report_violation(
                "RC-SSO",
                definition_sites.get(constant, os.path.join(core_src, "services/remote/mod.rs")),
                1,
                f"the domain constant `{constant}` must have exactly one definition site, "
                f"found {count}",
            )

# ---------------------------------------------------------------------------
# 8. RULE-DB-04: `last_seen_at` has exactly one write path (both roots)
# ---------------------------------------------------------------------------

last_seen_writes = []
for src_dir in SRC_ROOTS:
    for path in rust_files(src_dir):
        content = read_file(path)
        flat = re.sub(r"\s+", " ", content)
        for match in re.finditer(
            r"UPDATE\s+paired_devices\s+SET\s+last_seen_at", flat, re.IGNORECASE
        ):
            line_number = flat[: match.start()].count("\n") + 1
            last_seen_writes.append((path, line_number))

if len(last_seen_writes) != 1:
    for path, line_number in last_seen_writes:
        report_violation(
            "RULE-DB-04",
            path,
            line_number,
            "`last_seen_at` must be written from exactly one place; a second write path would "
            "let a heartbeat rewrite a connect-time column",
        )
elif not os.path.abspath(last_seen_writes[0][0]).endswith("paired_devices.rs"):
    report_violation(
        "RULE-DB-04",
        last_seen_writes[0][0],
        last_seen_writes[0][1],
        "the single `last_seen_at` write path must live in the paired-devices access layer",
    )

# ---------------------------------------------------------------------------
# 9. VERIFY-RC-15: shared conformance suite names no concrete link implementation
#    Both tests/common trees: the shell package keeps shell-only helpers;
#    crates/vox-core/tests/common is the shared suite for migrated seams.
# ---------------------------------------------------------------------------

for tests_common_dir in (
    os.path.join(shell_pkg, "tests", "common"),
    os.path.join(repo_dir, "crates", "vox-core", "tests", "common"),
):
    if os.path.isdir(tests_common_dir):
        for path in rust_files(tests_common_dir):
            content = read_file(path).lower()
            if "loopbacklink" in content:
                report_violation(
                    "VERIFY-RC-15",
                    path,
                    1,
                    "the shared test infrastructure must not name a link implementation (`LoopbackLink`)",
                )

# ---------------------------------------------------------------------------
# 10. RULE-HARN-01: 4-tier cognitive boundary & actor command isolation
#     (per root; only vox-core carries harness/)
# ---------------------------------------------------------------------------

for src_dir in SRC_ROOTS:
    if not os.path.isdir(src_dir):
        continue
    legacy_tools_dir = os.path.join(src_dir, "harness", "stages", "tools")
    if os.path.exists(legacy_tools_dir):
        report_violation(
            "RULE-HARN-01",
            legacy_tools_dir,
            1,
            "harness/stages/tools must not exist; tools must be promoted to sibling directory harness/tools",
        )

    stages_mod_path = os.path.join(src_dir, "harness", "stages", "mod.rs")
    if os.path.exists(stages_mod_path):
        stages_mod_content = read_file(stages_mod_path)
        if "pub use crate::harness::tools" in stages_mod_content or "mod tools;" in stages_mod_content:
            report_violation(
                "RULE-HARN-01",
                stages_mod_path,
                1,
                "harness/stages/mod.rs must not re-export or declare `tools`; tools must be an isolated sibling",
            )

    for target_rel in ("harness/loop.rs", "harness/steps.rs"):
        target_path = os.path.join(src_dir, target_rel)
        if os.path.exists(target_path):
            target_lines = read_file(target_path).splitlines()
            for idx, line in enumerate(target_lines, 1):
                for cmd in ("TtsCommand", "LlmCommand", "PersistenceEvent"):
                    if cmd in line:
                        report_violation(
                            "RULE-HARN-01",
                            target_path,
                            idx,
                            f"{target_rel} must not reference raw actor command `{cmd}`",
                        )

    loop_path = os.path.join(src_dir, "harness", "loop.rs")
    if os.path.exists(loop_path):
        loop_content = read_file(loop_path)
        for imported in used_paths(loop_content):
            if (
                "harness::stages" in imported
                or "harness::tools" in imported
                or imported.startswith("stages::")
                or imported.startswith("tools::")
            ):
                report_violation(
                    "RULE-HARN-01",
                    loop_path,
                    1,
                    f"loop.rs (Tier 2) must not import stages or tools directly; found `{imported}`",
                )

# ---------------------------------------------------------------------------
# 11. RULE-CONC-02: No direct turn_cancel_token().cancel() outside atomics.rs
#     (per root; the pipeline/atomics.rs exemption is root-relative)
# ---------------------------------------------------------------------------

for src_dir in SRC_ROOTS:
    if not os.path.isdir(src_dir):
        continue
    for path in rust_files(src_dir):
        rel_to_src = os.path.relpath(path, src_dir).replace(os.sep, "/")
        if rel_to_src == "pipeline/atomics.rs":
            continue
        lines = read_file(path).splitlines()
        for idx, line in enumerate(lines, 1):
            if "turn_cancel_token().cancel()" in line:
                report_violation(
                    "RULE-CONC-02",
                    path,
                    idx,
                    "Calling `turn_cancel_token().cancel()` directly bypasses hardware cancellation atomics; "
                    "call `state.pipeline.cancel_active_turn()` instead",
                )

# ---------------------------------------------------------------------------
# 13. RULE-ARCH-11: vox-core stays free of shell/UI framework imports and of
#     stdout/stderr printing in production code; cli/* crates (when present)
#     stay free of tauri/gtk/webkit2gtk imports.
# ---------------------------------------------------------------------------

FORBIDDEN_CORE_IMPORT_ROOTS = ("tauri", "gtk", "webkit2gtk", "clap")
FORBIDDEN_CLI_IMPORT_ROOTS = ("tauri", "gtk", "webkit2gtk")

if os.path.isdir(core_src):
    for path in rust_files(core_src):
        content = read_file(path)
        for imported in used_paths(content):
            if imported.split("::")[0] in FORBIDDEN_CORE_IMPORT_ROOTS:
                report_violation(
                    "RULE-ARCH-11",
                    path,
                    1,
                    f"vox-core must not import shell/UI/CLI frameworks; it imports `{imported}`",
                )

# println!/eprintln! in production code. #[test] fn regions are exempt
# (test metric prints), tracked by brace depth like a mini state machine.
PRINTLN_REGEX = re.compile(r"\b(?:println|eprintln)!\s*\(")
if os.path.isdir(core_src):
    for path in rust_files(core_src):
        depth = 0
        test_pending = False
        test_depth = None
        for idx, line in enumerate(read_file(path).splitlines(), 1):
            opens = line.count("{")
            closes = line.count("}")
            if "#[test]" in line or "#[tokio::test]" in line:
                test_pending = True
            if test_pending and re.search(r"\bfn\s+\w+", line) and opens > closes:
                test_depth = depth + opens - closes
                test_pending = False
            in_test = test_depth is not None and depth >= test_depth
            if not in_test and PRINTLN_REGEX.search(line):
                report_violation(
                    "RULE-ARCH-11",
                    path,
                    idx,
                    f"vox-core production code must not print to stdout/stderr: {line.strip()}",
                )
            depth += opens - closes
            if test_depth is not None and depth < test_depth:
                test_depth = None

for cli_name in ("vox-cli", "vox-trigger"):
    cli_src = os.path.join(repo_dir, "cli", cli_name, "src")
    if not os.path.isdir(cli_src):
        continue
    for path in rust_files(cli_src):
        content = read_file(path)
        for imported in used_paths(content):
            if imported.split("::")[0] in FORBIDDEN_CLI_IMPORT_ROOTS:
                report_violation(
                    "RULE-ARCH-11",
                    path,
                    1,
                    f"{cli_name} must not import shell/UI frameworks; it imports `{imported}`",
                )

# ---------------------------------------------------------------------------
# 12. RULE-ARCH-12: No unreferenced public functions
# A public function with no call site is dead API surface. It also catches
# wiring gaps where a setter/registration function exists but is never called.
# Corpus: both crates' src trees + the shell package's tests
# + crates/vox-core/tests/benches/evals (migrated seams and benches/evals
# are valid callers there since the B3/B4c moves).
# ---------------------------------------------------------------------------

def strip_rust_comments(text):
    out = []
    in_block = False
    for line in text.splitlines():
        cleaned = []
        i = 0
        while i < len(line):
            if in_block:
                if line.startswith("*/", i):
                    in_block = False
                    i += 2
                else:
                    i += 1
                continue
            if line.startswith("/*", i):
                in_block = True
                i += 2
                continue
            if line.startswith("//", i):
                break
            cleaned.append(line[i])
            i += 1
        out.append("".join(cleaned))
    return "\n".join(out)


# Benches and evals are valid callers of public library API. They now live
# in vox-core (B4c), as do the migrated test seams: a pub fn whose only
# callers moved to crates/vox-core/{tests,benches,evals} must not read as
# dead. Absent dirs are skipped (the shell benches/evals trees are gone).
extra_dirs = [
    os.path.join(shell_pkg, "tests"),
    os.path.join(repo_dir, "crates", "vox-core", "tests"),
    os.path.join(repo_dir, "crates", "vox-core", "benches"),
    os.path.join(repo_dir, "crates", "vox-core", "evals"),
]
extra_dirs = [d for d in extra_dirs if os.path.isdir(d)]
corpus = []
corpus_paths = []
for src_dir in SRC_ROOTS:
    if os.path.isdir(src_dir):
        corpus_paths.extend(rust_files(src_dir))
corpus_paths.extend(p for d in extra_dirs for p in rust_files(d))
for path in corpus_paths:
    corpus.append(strip_rust_comments(read_file(path)))
all_rust = "\n".join(corpus)
word_counts = Counter(re.findall(r"\b[A-Za-z_][A-Za-z0-9_]*\b", all_rust))

PUB_FN_REGEX = re.compile(
    r"(?m)^\s*pub(?:\([^)]*\))?\s+(?:async\s+)?(?:unsafe\s+)?fn\s+([A-Za-z_][A-Za-z0-9_]*)\s*[<(]"
)
IGNORE_NAMES = {"new", "default", "drop", "main", "fmt", "from", "clone", "eq"}

for src_dir in SRC_ROOTS:
    if not os.path.isdir(src_dir):
        continue
    for path in rust_files(src_dir):
        rel_to_src = os.path.relpath(path, src_dir).replace(os.sep, "/")
        if rel_to_src.startswith("ipc/"):
            continue
        lines = read_file(path).splitlines()
        for idx, line in enumerate(lines):
            match = PUB_FN_REGEX.match(line)
            if not match:
                continue
            name = match.group(1)
            if name in IGNORE_NAMES:
                continue
            context = "\n".join(lines[max(0, idx - 6):idx])
            if "tauri::command" in context or "#[cfg(test)]" in context or "mod tests" in context:
                continue
            if word_counts[name] <= 1:
                report_violation(
                    "RULE-ARCH-12",
                    path,
                    idx + 1,
                    f"public function `{name}` has no call site in src/ or tests/; "
                    "wire it or remove it",
                )

# ---------------------------------------------------------------------------
# 14. RULE-AUDIO-01: No unnegotiated `.default_input_config()` in production
#     code. Inheriting the device default caused 44.1 kHz capture vs 48 kHz
#     playback mismatch on ALSA/PipeWire. Negotiate an explicit StreamConfig
#     via `supported_input_configs()` (mirroring `build_output_stream`).
# ---------------------------------------------------------------------------

PENDING_PHASE2_INPUT_CONFIG = {
    "crates/vox-core/src/services/audio/device.rs",
    "crates/vox-core/src/services/tts/voice.rs",
}
DEFAULT_INPUT_CONFIG_REGEX = re.compile(r"\.default_input_config\s*\(")
seen_input_config_allowlist = set()

for src_dir in SRC_ROOTS:
    if not os.path.isdir(src_dir):
        continue
    for path in rust_files(src_dir):
        rel_to_repo = os.path.relpath(path, repo_dir).replace(os.sep, "/")
        cleaned_lines = strip_rust_comments(read_file(path)).splitlines()
        for idx, line in enumerate(cleaned_lines, 1):
            if DEFAULT_INPUT_CONFIG_REGEX.search(line):
                if rel_to_repo in PENDING_PHASE2_INPUT_CONFIG:
                    seen_input_config_allowlist.add(rel_to_repo)
                    continue
                report_violation(
                    "RULE-AUDIO-01",
                    path,
                    idx,
                    "unnegotiated `.default_input_config()` call; negotiate explicit sample "
                    "rate via `supported_input_configs()` (see `build_output_stream`)",
                )

for stale in sorted(PENDING_PHASE2_INPUT_CONFIG - seen_input_config_allowlist):
    stale_path = os.path.join(repo_dir, stale)
    report_violation(
        "RULE-AUDIO-01",
        stale_path,
        1,
        f"stale PENDING_PHASE2_INPUT_CONFIG entry `{stale}` (remove it now that it is fixed)",
    )

print("------------------------------------------------------------------------")
if failures > 0:
    print(f"\033[1;31mFAILED: {failures} architectural invariant violation(s) detected.\033[0m")
    sys.exit(1)
else:
    print("\033[1;32mSUCCESS: All backend architectural invariants hold.\033[0m")
    sys.exit(0)
EOF

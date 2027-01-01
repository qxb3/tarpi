#!/usr/bin/env python3
"""Async audit gate: no blocking primitives in production
code outside an explicit, reviewed allowlist.

Scans src/**/*.rs (excluding #[cfg(test)] regions) for:
  std::fs, std::thread, std::sync::Mutex, std::sync::mpsc,
  process::Command, UnboundedSender, unbounded_channel, tokio::spawn

Every hit must match an allowlist entry (file + pattern + reason).
Adding an entry is a reviewed claim that the site is bounded (lane /
worker / writer blocking section, supervised owned handle, or a
measured-tiny startup read). Exits non-zero on any unlisted hit.

The token Counter's internal state mutex and similar actor-owned
state use the imported name (`Mutex<State>`) rather than the literal
`std::sync::Mutex` path and are held only for short synchronous
sections inside the actor — listed in the audit table in the plan PR
that introduces them, not here.
"""

from __future__ import annotations

import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SRC = ROOT / "src"

PATTERNS = [
    "std::fs",
    "std::thread",
    "std::sync::Mutex",
    "std::sync::mpsc",
    "process::Command",
    "UnboundedSender",
    "unbounded_channel",
    "tokio::spawn",
]

# (file suffix, pattern, reason) — reviewed claims, one per bounded site class.
ALLOW: list[tuple[str, str, str]] = [
    # std::fs: sync store bodies that run on lanes/workers/writer blocking
    # sections behind the async facades (never on the UI task).
    ("src/services.rs", "std::fs", "writer-actor blocking sections + stat guards"),
    ("src/services/writer.rs", "std::fs", "writer-actor blocking sections + stat guards"),
    ("src/chatstore.rs", "std::fs", "sync bodies via writer/lane facades"),
    ("src/charstore.rs", "std::fs", "sync bodies on the charstore store worker"),
    ("src/config.rs", "std::fs", "sync bodies via writer facades + startup reads"),
    ("src/conn/mod.rs", "std::fs", "sync save/load bodies via writer facades"),
    ("src/formatting.rs", "std::fs", "sync save body on the Save lane job"),
    ("src/history.rs", "std::fs", "tiny history file; add() failures ignored by design"),
    ("src/lorestore.rs", "std::fs", "sync bodies on the lore store worker"),
    ("src/mirror.rs", "std::fs", "scanner walk/hash in blocking sections; write_atomic primitive"),
    ("src/persona.rs", "std::fs", "sync bodies on the persona store worker"),
    ("src/store.rs", "std::fs", "shared atomic write + directory store primitives, called from the sync store bodies"),
    ("src/cache.rs", "std::fs", "metadata-only fingerprint walks in sync store bodies"),
    ("src/store.rs", "std::sync::Mutex", "write_atomic path lock (one short blocking section, never across await)"),
    ("src/store.rs", "std::thread", "bounded Windows rename-retry sleep inside the sync write_atomic blocking section"),
    ("src/cache.rs", "std::sync::Mutex", "short-held cache slots in store sync bodies (never across await)"),
    ("src/preset.rs", "std::fs", "sync bodies via writer/lane facades"),
    ("src/sysprompt.rs", "std::fs", "sync bodies on the sysprompt store worker"),
    ("src/connect.rs", "std::fs", "small state/token/log files; bulk apply IO in spawn_blocking"),
    ("src/plugins/sync.rs", "std::fs", "sync driver blocking round bodies run under spawn_blocking or the CLI before the chat loop; bounded metadata/atomic writes"),
    ("src/plugins/operations.rs", "std::fs", "plugin UI operation handlers touch bounded app-local files under the session mutex"),
    ("src/plugins/settings.rs", "std::fs", "small plugin settings JSON reads/writes under a short lock"),
    ("src/plugins/embedding.rs", "std::fs", "canonicalize of a configured local model path in worker validation"),
    ("src/plugins/keybindings.rs", "std::fs", "tiny keybinding override file read during UI hook dispatch"),
    ("src/gitsync.rs", "std::fs", "Git sync blocking round bodies run in spawn_blocking; tiny CLI/status/log/state files"),
    ("src/serve.rs", "std::fs", "route bodies on supervised service tasks (hash reads)"),
    ("src/import.rs", "std::fs", "import job blocking body (owned JoinHandle)"),
    ("src/spell.rs", "std::fs", "dictionary loaded once at construction (startup)"),
    ("src/inlineimg.rs", "std::fs", "local image file read inside spawn_blocking (sync test path only)"),
    ("src/pathcomp.rs", "std::fs", "completion directory probes (stat-sized, measured cheap)"),
    ("src/main.rs", "std::fs", "formatting-save job backup copy (spawn_blocking section)"),
    ("src/embeddings.rs", "std::fs", "tiny embeddings.yaml config read for /embedding settings"),
    ("src/media.rs", "std::fs", "local image path/header probe in UI paste check and bounded read in prompt media inlining (path/stat/12-byte header checks, size-capped file read on the generation path)"),
    ("src/localm2v.rs", "std::fs", "local .m2v header/stat checks for UI status + blocking-worker model load (small bounded files)"),
    ("src/onnxembed.rs", "std::fs", "onnx metadata/config/stat checks for UI status + blocking-worker model/tokenizer load (small bounded files)"),
    ("src/m2vpack.rs", "std::fs", "m2v convert CLI subcommand runs synchronously before any chat loop"),
    # std::thread: the bounded worker pools themselves.
    ("src/services.rs", "std::thread", "StoreWorker threads (one per store)"),
    ("src/services/worker.rs", "std::thread", "StoreWorker threads (one per store)"),
    ("src/regexscript.rs", "std::thread", "fancy-regex pool threads (2)"),
    ("src/onnxembed.rs", "std::thread", "available_parallelism CPU count probe only (tract/rayon builds its own bounded pool)"),
    # std::sync::Mutex: short-held shared state, never across .await.
    ("src/connect.rs", "std::sync::Mutex", "pending-request map (D10, insert/remove only) + JoinSet registry"),
    ("src/chatstore.rs", "std::sync::Mutex", "SEEN hash map (short sections)"),
    ("src/mirror.rs", "std::sync::Mutex", "Scanner shared with the actor (lock held only in scan)"),
    ("src/plugins/sync.rs", "std::sync::Mutex", "PluginSession handle and Scanner shared with ScannerActor; short lock sections"),
    ("src/plugins/settings.rs", "std::sync::Mutex", "short-held plugin settings file cache lock"),
    ("src/services/runtime.rs", "std::sync::Mutex", "PluginSession Arc handle stored once per Services; short lock sections"),
    ("src/main.rs", "std::sync::Mutex", "PluginSession Arc handles created at startup; short lock sections"),
    ("src/gitsync.rs", "std::sync::Mutex", "Git scanner shared with ScannerActor; round mutex held in blocking task, never across async work"),
    ("src/serve.rs", "std::sync::Mutex", "Scanner shared with the actor (lock held only in scan)"),
    ("src/pathcomp.rs", "std::sync::Mutex", "completion cache"),
    ("src/regexscript.rs", "std::sync::Mutex", "fancy pool receiver stand-in"),
    ("src/lorebook.rs", "std::sync::Mutex", "compiled regex-key cache (short section, never across await)"),
    ("src/persona.rs", "std::sync::Mutex", "load_all metadata-fingerprint cache (lock dropped before reload)"),
    ("src/preset.rs", "std::sync::Mutex", "preset list metadata-fingerprint cache (lock dropped before reload)"),
    ("src/sysprompt.rs", "std::sync::Mutex", "load_all (size, mtime) cache (lock dropped before reload)"),
    ("src/embeddings.rs", "std::sync::Mutex", "embedding vector cache (short sections, never across await)"),
    ("src/localm2v.rs", "std::sync::Mutex", "local model/validation metadata caches (short sections, lock dropped before model open/IO)"),
    ("src/onnxembed.rs", "std::sync::Mutex", "onnx model metadata cache (short sections, lock dropped before model/tokenizer IO)"),
    # std::sync::mpsc: the two bounded worker pools' queues, plus the
    # bounded pipe drains of the blocking git exec.
    ("src/services.rs", "std::sync::mpsc", "StoreWorker job queues"),
    ("src/services/worker.rs", "std::sync::mpsc", "StoreWorker job queues"),
    ("src/regexscript.rs", "std::sync::mpsc", "fancy pool job/reply channels"),
    ("src/gitsync.rs", "std::sync::mpsc", "stdout/stderr drain channels from reader threads, joined with recv_timeout inside blocking git exec (spawn_blocking)"),
    # External commands: only as External-lane blocking jobs.
    ("src/clipboard.rs", "process::Command", "clipboard tools, External lane with timeout"),
    ("src/gitsync.rs", "process::Command", "system git plumbing runs only inside blocking Git sync bodies / CLI before the loop"),
    ("src/onnxembed.rs", "process::Command", "Android/Termux Vulkan loader re-exec runs once in main before the Tokio runtime is built"),
    ("src/gitsync.rs", "std::thread", "scoped stdin writer in blocking git exec prevents pipe deadlocks; joined before return"),
    # tokio::spawn: no production entries remain — generation/import run
    # as session jobs, connect's loops as supervised service tasks
    # (AbortHandles kept by their owners). Test-only spawns are excluded
    # by the audit's cfg(test) handling.
]


def _depth_delta(line: str) -> int:
    """Brace delta with strings, char literals and // comments stripped
    (format strings full of `{}` used to skew the naive count)."""
    out: list[str] = []
    i = 0
    while i < len(line):
        c = line[i]
        if c == "/" and i + 1 < len(line) and line[i + 1] == "/":
            break
        if c == '"':
            i += 1
            while i < len(line) and line[i] != '"':
                i += 2 if line[i] == "\\" else 1
            i += 1
            continue
        if c == "'" and i + 2 < len(line) and line[i + 2] == "'":
            i += 3
            continue
        if c == "'" and i + 1 < len(line) and line[i + 1] == "\\":
            # escaped char literal: skip to its closing quote
            j = line.find("'", i + 2)
            i = (j + 1) if j != -1 else len(line)
            continue
        out.append(c)
        i += 1
    s = "".join(out)
    return s.count("{") - s.count("}")


def prod_lines(path: Path) -> list[tuple[int, str]]:
    """Lines outside test regions: `#[cfg(test)]` mods and `#[test]` /
    `#[tokio::test]` fns (brace-depth tracked)."""
    out: list[tuple[int, str]] = []
    depth = 0
    test_depth: int | None = None
    pending = False  # saw a test attribute; region starts at its opening brace
    for lineno, line in enumerate(path.read_text().splitlines(), 1):
        if test_depth is None and (
            "#[cfg(test)]" in line or "#[test]" in line or "#[tokio::test]" in line
        ):
            pending = True
        if test_depth is None and not pending:
            out.append((lineno, line))
        before = depth
        depth += _depth_delta(line)
        if pending and depth > before:
            test_depth = before
            pending = False
        elif test_depth is not None and depth <= test_depth:
            test_depth = None
    return out


def main() -> int:
    violations: list[str] = []
    allowed_hits: dict[tuple[str, str], int] = {}
    for path in sorted(SRC.rglob("*.rs")):
        rel = path.relative_to(ROOT).as_posix()
        for lineno, line in prod_lines(path):
            for pat in PATTERNS:
                if pat not in line:
                    continue
                entry = next(
                    (r for (f, p, r) in ALLOW if rel.endswith(f) and p == pat), None
                )
                if entry is None:
                    violations.append(f"{rel}:{lineno}: [{pat}] {line.strip()}")
                else:
                    allowed_hits[(rel, pat)] = allowed_hits.get((rel, pat), 0) + 1
    print("allowlisted (reviewed) blocking sites:")
    for (rel, pat), n in sorted(allowed_hits.items()):
        reason = next(r for (f, p, r) in ALLOW if rel.endswith(f) and p == pat)
        print(f"  {rel} [{pat}] x{n} — {reason}")
    if violations:
        print(f"\n{len(violations)} violation(s) — add a reviewed allowlist entry or fix the site:")
        for v in violations:
            print(f"  {v}")
        return 1
    print("\n0 violations")
    return 0


if __name__ == "__main__":
    sys.exit(main())

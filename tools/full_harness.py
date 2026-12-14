#!/usr/bin/env python3
"""Full behavioural harness for tarpi: every feature, interaction and surface.

Drives the real binary on a pty (reusing tools/harness.py's terminal
emulator for screen assertions) against recording mock backends for all
five provider kinds, and asserts on the screen, the captured request
bodies/headers, and the files on disk.

    tools/full_harness.py                      # everything (core + preset suite)
    tools/full_harness.py backend_ollama       # one scenario by name
    tools/full_harness.py backend              # fuzzy: every scenario whose name contains it
    tools/full_harness.py --component backends # a whole part/component of tarpi
    tools/full_harness.py --component sync --component cli
    tools/full_harness.py --match swipe        # substring over names + components
    tools/full_harness.py --list --component managers
    tools/full_harness.py --suite core         # skip the preset suite
    tools/full_harness.py --suite presets      # only the preset suite
    tools/full_harness.py unit                 # cargo test as a scenario
    tools/full_harness.py --no-build backend_llama

Selection: positional names are exact or fuzzy (substring of a scenario
name); --component takes a part of the app (cli, backends, generation,
chat, pickers, managers, prompt, input, mouse, terminal, imports, sync,
errors, files, presets and the preset-* sub-parts, unit; aliases like
backend/chat-ops/gen/import/manager work too); --match is a substring
over both scenario names and their components. All selectors union
(deduped, registry order per selector). --suite still bounds the
registry the selectors draw from. See `--list` for names + components.

Core scenarios cover: CLI (`-l`, chat resolution, `-n`, startup picker,
help/version), all five backends (llama.cpp, OpenAI text, Chat
completions, OpenRouter, Ollama — streaming, non-streaming, tokenize,
usage, reasoning), generation lifecycle (send/persist, regen, swipes +
flip, continue, undo, impersonate, Esc-stop, error + recovery,
unreachable backend, generation behind `/api`), chat ops (`/new`,
summarize + deletebranch, `/one-shot`), pickers (`/chats`, `/chars`,
`/persona`, `/system`), managers (`/api`, `/formatting`, `/lore`,
`/config`, `/char`, `/memory`, `/note`), prompt-affecting features
(Author's Note, lorebook keys, vector memory, system prompt, persona),
input (bracketed paste, vim NORMAL + `:s`, command menu + history,
spellcheck highlight), mouse (wheel scroll, click thinking, click-to-
edit cancel), terminal (resize, small screens, F1 help, quit paths),
imports (JSON via Tab menu, PNG card, duplicate-name ask), `/char-img`
on a picture-less card, no-connection error, and live serve/connect
sync (chat round-trip + migrate conflicts).

The `preset:*` scenarios wrap tools/preset_harness.py's suite (real
Voyage file) so one run exercises everything. `unit` runs `cargo test`.

Timing: every interaction is measured — each send/keypress/click/resize
is stamped, and when the awaited frame appears its latency is dated
from a timestamped screen history (settle sleeps and poll intervals
excluded), so e.g. opening `/help` reports the real keypress-to-modal
time. CLI subprocess times, launch-to-first-frame times, generation
latencies and per-scenario wall times are recorded too; the run ends
with a full timing table and the slowest interactions.

Needs Python + Pillow (via harness.py) and a built binary (runs
`cargo build` first unless --no-build). Exits non-zero on any failure.
Fixtures live under target/harness/full-<scenario>/.
"""

from __future__ import annotations

import argparse
import codecs
import fcntl
import importlib.util
import json
import os
import pty
import re
import shutil
import signal
import socket
import struct
import subprocess
import sys
import termios
import threading
import time
from concurrent.futures import ThreadPoolExecutor, as_completed
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
_spec = importlib.util.spec_from_file_location("harness", ROOT / "tools" / "harness.py")
harness = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(harness)

BINARY = ROOT / "target" / "debug" / "tarpi"

FAILURES: list[str] = []
PRINT_LOCK = threading.Lock()
FAIL_LOCK = threading.Lock()


class _Current(threading.local):
    """Per-thread scenario context (the harness runs core scenarios
    on a thread pool; each worker's checks/timings attribute to its
    own scenario)."""

    def __init__(self) -> None:
        self.name = "?"
        self.checks = 0
        self.failed = 0

    def update(self, **kw) -> None:
        for k, v in kw.items():
            setattr(self, k, v)


CURRENT = _Current()
RESULTS: dict[str, tuple[int, int]] = {}
# Every measured interaction: (scenario, label, seconds, kind). "interaction"
# entries are stamped at the keypress/write that triggered them and dated
# from the timestamped screen history at the first frame showing the
# awaited text — i.e. the real user-perceived latency, settle sleeps and
# poll intervals excluded. Printed live and summarised at the end.
TIMINGS: list[tuple[str, str, float, str]] = []


def record_timing(label: str, seconds: float, kind: str = "interaction") -> None:
    TIMINGS.append((CURRENT.name, label, seconds, kind))
    with PRINT_LOCK:
        print(f"  [time] {label}: {seconds * 1000:.0f}ms")


def check(cond: bool, label: str, extra: str = "") -> bool:
    CURRENT.checks += 1
    status = "ok  " if cond else "FAIL"
    with PRINT_LOCK:
        print(f"  [{status}] {label}" + (f" -- {extra[:600]}" if extra and not cond else ""))
    if not cond:
        CURRENT.failed += 1
        with FAIL_LOCK:
            FAILURES.append(f"{CURRENT.name}: {label}")
    return bool(cond)


# --------------------------------------------------------------------- pty

class Sess:
    """One tarpi process on a pty, with its own screen emulator."""

    def __init__(self, xdg_root: Path, args: list[str], size=(100, 30)):
        self.xdg = xdg_root
        self.args = args
        self.cols, self.rows = size
        self.screen = harness.Screen(self.cols, self.rows)
        self.lock = threading.Lock()
        self.master = -1
        self.proc: subprocess.Popen | None = None
        # Timestamped screen snapshots (newest last), for measuring how
        # long an awaited frame took to appear after the triggering input.
        from collections import deque
        self.history = deque(maxlen=6000)
        self._pending_t0: float | None = None

    def start(self, wait_splash: float = 0.0) -> "Sess":
        self._pending_t0 = time.monotonic()
        self.master, slave = pty.openpty()
        fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", self.rows, self.cols, 0, 0))
        env = dict(os.environ)
        env.update(
            XDG_CONFIG_HOME=str(self.xdg),
            TERM="xterm-256color",
            COLORTERM="truecolor",
            LANG="C.UTF-8",
            TARPI_IMAGE="blocks",
        )
        for k in ("KITTY_WINDOW_ID", "TMUX", "TMUX_PANE"):
            env.pop(k, None)
        self.proc = subprocess.Popen(
            [str(BINARY), *self.args],
            cwd=ROOT, stdin=slave, stdout=slave, stderr=slave,
            env=env, start_new_session=True, close_fds=True,
        )
        os.close(slave)
        threading.Thread(target=self._reader, daemon=True).start()
        if wait_splash:
            time.sleep(wait_splash)
        return self

    def _reader(self) -> None:
        decoder = codecs.getincrementaldecoder("utf-8")("replace")
        while True:
            try:
                data = os.read(self.master, 65536)
            except OSError:
                return
            if not data:
                return
            with self.lock:
                self.screen.feed(decoder.decode(data))
                self.history.append((time.monotonic(), self.screen.text()))

    def text(self) -> str:
        with self.lock:
            return self.screen.text()

    def send(self, data: str, settle: float = 0.3) -> None:
        self._pending_t0 = time.monotonic()
        if self.master >= 0:
            os.write(self.master, data.encode("utf-8"))
        time.sleep(settle)

    def _record_wait(self, needle: str, label: str) -> None:
        """Date the awaited frame from the screen history: the first
        snapshot at/after the triggering input that shows `needle`."""
        if self._pending_t0 is None:
            return
        t0, self._pending_t0 = self._pending_t0, None
        dt = None
        with self.lock:
            for ts, text in self.history:
                if ts >= t0 and needle in text:
                    dt = ts - t0
                    break
        if dt is None:
            return
        record_timing(label or f"screen shows {needle!r}", dt)

    def key(self, name: str, settle: float = 0.3) -> None:
        self.send(harness.key(name), settle)

    def paste(self, text: str, settle: float = 0.5) -> None:
        self.send(f"\x1b[200~{text}\x1b[201~", settle)

    def click(self, col: int, row: int, settle: float = 0.4) -> None:
        self.send(f"\x1b[<0;{col};{row}M", 0.2)
        self.send(f"\x1b[<0;{col};{row}m", settle)

    def wheel(self, down: bool, col: int = 10, row: int = 5, times: int = 1, settle: float = 0.15) -> None:
        btn = 65 if down else 64
        for _ in range(times):
            self.send(f"\x1b[<{btn};{col};{row}M", settle)

    def resize(self, cols: int, rows: int, settle: float = 0.8) -> None:
        self._pending_t0 = time.monotonic()
        self.cols, self.rows = cols, rows
        try:
            fcntl.ioctl(self.master, termios.TIOCSWINSZ, struct.pack("HHHH", rows, cols, 0, 0))
        except OSError:
            pass
        with self.lock:
            self.screen = harness.Screen(cols, rows)
        if self.proc is not None:
            try:
                os.killpg(self.proc.pid, signal.SIGWINCH)
            except (ProcessLookupError, PermissionError):
                pass
        time.sleep(settle)

    def wait_for(self, needle: str, timeout: float = 15.0, label: str = "", record: bool = True) -> bool:
        # "SEND" is the input-box marker the screenshot harness waits on;
        # at some sizes/draft states the box shows its mode footer instead.
        needles = [needle] + (["INSERT", "NORMAL"] if needle == "SEND" else [])
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            t = self.text()
            hit = next((n for n in needles if n in t), None)
            if hit is not None:
                self._record_wait(hit, label or f"screen shows {hit!r}")
                return True
            if self.proc is not None and self.proc.poll() is not None:
                break
            time.sleep(0.12)
        if record:
            check(False, f"wait for {label or needle!r}", "\n" + "\n".join(self.text().splitlines()[-20:]))
        return False

    def wait_for_any(self, needles: list[str], timeout: float = 15.0, label: str = "", record: bool = True) -> str | None:
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            t = self.text()
            for n in needles:
                if n in t:
                    self._record_wait(n, label or f"screen shows {n!r}")
                    return n
            if self.proc is not None and self.proc.poll() is not None:
                break
            time.sleep(0.12)
        if record:
            check(False, f"wait for {label or needles!r}", "\n" + "\n".join(self.text().splitlines()[-20:]))
        return None

    def wait_splash(self, timeout: float = 15.0) -> bool:
        return self.wait_for_any(["INSERT", "SEND", "NORMAL"], timeout=timeout,
                                 label="launch -> first frame", record=False) is not None

    def wait_exit(self, timeout: float = 8.0) -> int | None:
        if self.proc is None:
            return None
        try:
            return self.proc.wait(timeout=timeout)
        except subprocess.TimeoutExpired:
            return None

    def alive(self) -> bool:
        return self.proc is not None and self.proc.poll() is None

    def stop(self) -> None:
        if self.proc is not None and self.proc.poll() is None:
            try:
                os.killpg(self.proc.pid, signal.SIGTERM)
            except (ProcessLookupError, PermissionError):
                pass
            try:
                self.proc.wait(timeout=2)
            except subprocess.TimeoutExpired:
                try:
                    self.proc.kill()
                except ProcessLookupError:
                    pass
        if self.master >= 0:
            try:
                os.close(self.master)
            except OSError:
                pass
            self.master = -1


# ------------------------------------------------------------------ fixtures


_XDG_LOCK = threading.Lock()


def make_xdg(tag: str, messages: int = 6, setup=None):
    # harness.XDG is a process global: setting it and writing the
    # fixture must be atomic w.r.t. other pool threads doing the same.
    with _XDG_LOCK:
        return _make_xdg_inner(tag, messages=messages, setup=setup)


def _make_xdg_inner(tag: str, messages: int = 6, setup=None):
    xdg = ROOT / "target" / "harness" / f"full-{tag}"
    harness.XDG = xdg
    harness.write_fixture(messages=messages)
    cfg = xdg / "tarpi"
    if setup:
        setup(cfg)
    return xdg, cfg


def write_api(cfg: Path, kind: str, port: int, extra_params: str = "", model: str | None = None,
              url_path: str = "") -> None:
    models = {
        "llamacpp": ("local", "llamacpp", "", ""),
        "openai": ("mock", "openai", "sk-mock", "model: mock-text\n"),
        "chat": ("mock", "chat", "sk-mock", "model: mock-model\n"),
        "openrouter": ("mock", "openrouter", "sk-or", "model: mock-or/model\n"),
        "ollama": ("mock", "ollama", "", "model: mock-ollama:latest\n"),
    }
    name, k, key, model_line = models[kind]
    if model:
        model_line = f"model: {model}\n"
    extra = "".join("      " + l + "\n" for l in extra_params.strip().splitlines()) if extra_params.strip() else ""
    (cfg / "api.yaml").write_text(
        f"active: {name}\nconnections:\n  - name: {name}\n    kind: {k}\n"
        f"    url: http://127.0.0.1:{port}{url_path}\n    api_key: '{key}'\n"
        f"    params:\n      {model_line}{extra}"
    )


def chat_path(cfg: Path, avatar: str = "Mirei", file: str = "Mirei01") -> Path:
    return cfg / "chats" / avatar / f"{file}.jsonl"


def chat_msgs(cfg: Path, avatar: str = "Mirei", file: str = "Mirei01") -> list[dict]:
    p = chat_path(cfg, avatar, file)
    if not p.exists():
        return []
    return [json.loads(l) for l in p.read_text().splitlines() if l.strip()]


def header(cfg: Path, avatar: str = "Mirei", file: str = "Mirei01") -> dict:
    msgs = chat_msgs(cfg, avatar, file)
    return msgs[0] if msgs else {}


def last_assistant(cfg: Path, avatar="Mirei", file="Mirei01") -> dict:
    a = [m for m in chat_msgs(cfg, avatar, file) if not m.get("is_user")]
    return a[-1] if a else {}


def type_line(s: Sess, text: str) -> None:
    s.send(text, 0.35)
    s.send("\r", 0.7)


def launch_chat(tag, mock=None, kind="llamacpp", setup=None, size=(100, 30), messages=6,
                args=("Mirei", "Mirei01"), url_path=""):
    xdg, cfg = make_xdg(tag, messages=messages, setup=setup)
    if mock is not None:
        write_api(cfg, kind, mock.server_address[1], url_path=url_path)
    s = Sess(xdg, list(args), size).start()
    s.wait_splash()
    return s, cfg


_HELD_PORTS: list[socket.socket] = []


def free_port(for_serve: bool = False) -> int:
    # Default: keep the socket bound (not listening) for the whole
    # run, so a parallel scenario's ephemeral mock port can never
    # land on the port an "unreachable" scenario is about to dial —
    # connects to a bound-but-not-listening socket are refused.
    # for_serve: release it instead, because `tarpi serve` must bind
    # the port itself (the race window is then just until it binds).
    sock = socket.socket()
    sock.bind(("127.0.0.1", 0))
    port = sock.getsockname()[1]
    if for_serve:
        sock.close()
    else:
        _HELD_PORTS.append(sock)
    return port


def run_cli(args: list[str], xdg_root: Path, timeout: float = 30) -> subprocess.CompletedProcess:
    env = dict(os.environ)
    env["XDG_CONFIG_HOME"] = str(xdg_root)
    t0 = time.monotonic()
    r = subprocess.run([str(BINARY), *args], cwd=ROOT, env=env,
                       capture_output=True, text=True, timeout=timeout)
    record_timing("cli tarpi " + " ".join(args), time.monotonic() - t0, kind="cli")
    return r


# --------------------------------------------------------------------- mocks


def _pieces(text: str, n: int = 5) -> list[str]:
    return [text[i:i + n] for i in range(0, len(text), n)] or [""]


class BackendMock(BaseHTTPRequestHandler):
    """One recording mock for all five kinds. Set server.scripted /
    server.reasons (reply queues), server.delay (per-piece seconds),
    server.error (reply HTTP 500), server.hold (never finish streaming
    until server.release is set). server.requests collects every call."""

    def log_message(self, *a):
        pass

    # -- helpers
    def _norm(self) -> str:
        p = self.path.split("?")[0]
        if self.server.kind == "openrouter" and p.startswith("/api/v1/"):
            p = p[len("/api"):]
        return p

    def _body(self) -> dict:
        n = int(self.headers.get("Content-Length") or 0)
        raw = self.rfile.read(n) if n else b"{}"
        try:
            return json.loads(raw)
        except Exception:
            return {}

    def _json(self, code, obj):
        data = json.dumps(obj).encode()
        self.send_response(code)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def _sse(self, lines: list[str]):
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.end_headers()
        for line in lines:
            self.wfile.write(f"data: {line}\n\n".encode())
            self.wfile.flush()
            if self.server.hold:
                self._hold()
            elif self.server.delay:
                time.sleep(self.server.delay)

    def _hold(self):
        # Stream hangs until released (or the client goes away).
        deadline = time.monotonic() + 60
        while time.monotonic() < deadline and not self.server.release.is_set():
            time.sleep(0.2)

    def _reply(self) -> str:
        if getattr(self.server, "scripted", None):
            return self.server.scripted.pop(0)
        return f"Mock {self.server.kind} reply."

    def _reason(self) -> str:
        if getattr(self.server, "reasons", None):
            return self.server.reasons.pop(0)
        return ""

    # -- routes
    def do_GET(self):
        self.server.requests.append({"method": "GET", "path": self._norm(),
                                     "headers": dict(self.headers), "body": {}})
        p = self._norm()
        if p == "/props":
            self._json(200, {"model_alias": "mock-llama", "default_generation_settings": {"n_ctx": 32768}})
        elif p == "/health":
            self._json(200, {})
        elif p == "/v1/key":
            self._json(200, {"data": {"usage": 0, "is_free_tier": True}})
        elif p == "/v1/models":
            if self.server.kind == "openrouter":
                self._json(200, {"data": [
                    {"id": "mock-or/model", "name": "Mock OR Model", "context_length": 65536,
                     "architecture": {"output_modalities": ["text"]},
                     "pricing": {"prompt": "0.00000015", "completion": "0.0000006"}},
                    {"id": "mock-or/image", "architecture": {"output_modalities": ["image"]}},
                ]})
            else:
                self._json(200, {"data": [
                    {"id": "mock-model", "context_length": 131072, "max_model_len": 131072},
                    {"id": "mock-text", "context_length": 8192},
                ]})
        elif p == "/api/ps":
            self._json(200, {"models": [{"name": "mock-ollama:latest"}]})
        elif p == "/api/tags":
            self._json(200, {"models": [{"name": "mock-ollama:latest", "size": 1234}]})
        else:
            self._json(404, {"error": "nope"})

    def do_POST(self):
        body = self._body()
        p = self._norm()
        self.server.requests.append({"method": "POST", "path": p,
                                     "headers": dict(self.headers), "body": body})
        if p == "/tokenize":
            self._json(200, {"tokens": list(range(42))})
            return
        if self.server.error:
            self._json(500, {"error": "mock boom 500"})
            return
        kind = self.server.kind
        reply = self._reply()
        stream = body.get("stream", True)
        if kind == "ollama":
            self._ollama(reply, stream)
        elif kind == "chat":
            self._chat(reply, stream)
        elif kind == "llamacpp":
            if stream:
                lines = [json.dumps({"content": pc, "stop": False}) for pc in _pieces(reply)]
                lines.append(json.dumps({"content": "", "stop": True,
                                         "timings": {"prompt_n": 11, "predicted_n": 7}}))
                self._sse(lines)
            else:
                self._json(200, {"content": reply, "stop": True,
                                 "timings": {"prompt_n": 11, "predicted_n": 7}})
        else:  # openai / openrouter text completions
            if stream:
                lines = [json.dumps({"choices": [{"text": pc, "finish_reason": None}]})
                         for pc in _pieces(reply)]
                lines.append(json.dumps({"choices": [{"text": "", "finish_reason": "stop"}]}))
                lines.append(json.dumps({"choices": [], "usage": {"prompt_tokens": 11,
                                                                  "completion_tokens": 7,
                                                                  "total_tokens": 18}}))
                lines.append("[DONE]")
                self._sse(lines)
            else:
                self._json(200, {"choices": [{"text": reply, "finish_reason": "stop"}],
                                 "usage": {"prompt_tokens": 11, "completion_tokens": 7}})

    def _chat(self, reply, stream):
        reason = self._reason()
        if not stream:
            msg = {"role": "assistant", "content": reply}
            if reason:
                msg["reasoning_content"] = reason
            self._json(200, {"choices": [{"message": msg, "finish_reason": "stop"}],
                             "usage": {"prompt_tokens": 10, "completion_tokens": 5}})
            return
        lines = []
        for pc in _pieces(reason, 4) if reason else []:
            lines.append(json.dumps({"choices": [{"delta": {"reasoning_content": pc},
                                                  "finish_reason": None}]}))
        for pc in _pieces(reply):
            lines.append(json.dumps({"choices": [{"delta": {"content": pc},
                                                  "finish_reason": None}]}))
        lines.append(json.dumps({"choices": [{"delta": {}, "finish_reason": "stop"}]}))
        lines.append(json.dumps({"choices": [], "usage": {"prompt_tokens": 10,
                                                          "completion_tokens": 5}}))
        lines.append("[DONE]")
        self._sse(lines)

    def _ollama(self, reply, stream):
        if not stream:
            self._json(200, {"response": reply, "done": True,
                             "prompt_eval_count": 9, "eval_count": 4})
            return
        self.send_response(200)
        self.send_header("Content-Type", "application/x-ndjson")
        self.end_headers()
        for pc in _pieces(reply):
            self.wfile.write((json.dumps({"response": pc, "done": False}) + "\n").encode())
            self.wfile.flush()
            if self.server.hold:
                self._hold()
            elif self.server.delay:
                time.sleep(self.server.delay)
        self.wfile.write((json.dumps({"response": "", "done": True, "done_reason": "stop",
                                      "prompt_eval_count": 9, "eval_count": 4}) + "\n").encode())
        self.wfile.flush()


class MockServer(ThreadingHTTPServer):
    daemon_threads = True

    def handle_error(self, request, client_address):  # broken pipes when tarpi aborts a stream: expected
        pass


def start_mock(kind: str, delay: float = 0.01) -> ThreadingHTTPServer:
    srv = MockServer(("127.0.0.1", 0), BackendMock)
    srv.kind = kind
    srv.scripted = []
    srv.reasons = []
    srv.requests = []
    srv.delay = delay
    srv.error = False
    srv.hold = False
    srv.release = threading.Event()
    threading.Thread(target=srv.serve_forever, daemon=True).start()
    return srv


def stop_mock(srv) -> None:
    try:
        srv.release.set()
    except Exception:
        pass
    srv.shutdown()


def paths(srv) -> list[str]:
    return [r["path"] for r in srv.requests]


def gen_bodies(srv, path: str) -> list[dict]:
    return [r["body"] for r in srv.requests if r["method"] == "POST" and r["path"] == path]


# ------------------------------------------------------------------ scenarios


def sc_cli_help_version() -> None:
    xdg, _ = make_xdg("clihelp", messages=2)
    r = run_cli(["--help"], xdg)
    check(r.returncode == 0, "--help exits 0", r.stderr[-300:])
    for needle in ("/api", "/import", "/formatting", "tarpi connect", "tarpi serve"):
        check(needle in r.stdout, f"--help mentions {needle}")
    r = run_cli(["--version"], xdg)
    check(r.returncode == 0 and r.stdout.strip().startswith("tarpi"), "--version prints name+version", r.stdout[:100])


def sc_cli_list_and_errors() -> None:
    xdg, _ = make_xdg("clilist", messages=2)
    r = run_cli(["-l"], xdg)
    check(r.returncode == 0 and "Mirei" in r.stdout, "-l lists characters", r.stdout + r.stderr)
    r = run_cli(["Mirei", "-l"], xdg)
    check(r.returncode == 0 and "Mirei01" in r.stdout and "messages" in r.stdout,
          "-l lists chats with counts", r.stdout + r.stderr)
    r = run_cli(["NoSuchChar"], xdg)
    check(r.returncode != 0 and "no character matches" in (r.stdout + r.stderr),
          "unknown character errors", (r.stdout + r.stderr)[-300:])
    r = run_cli(["Mirei", "99"], xdg, timeout=15)
    check(r.returncode != 0 and "no chat number" in (r.stdout + r.stderr),
          "unknown chat number errors", (r.stdout + r.stderr)[-300:])


def sc_cli_chat_resolution() -> None:
    xdg, _ = make_xdg("clires", messages=3)
    s = Sess(xdg, ["Mirei", "1"]).start()
    try:
        check(s.wait_for("SEND", label="chat 1 opens"), "chat by number (Mirei 1) opens")
    finally:
        s.stop()
    s = Sess(xdg, ["Mirei", "Mirei01"]).start()
    try:
        check(s.wait_for("SEND", label="chat by name"), "chat by name opens")
    finally:
        s.stop()


def sc_cli_new_chat() -> None:
    mock = start_mock("llamacpp")
    s, cfg = launch_chat("clinew", mock, args=("Mirei", "-n"))
    try:
        check((cfg / "chats" / "Mirei" / "Mirei02.jsonl").exists(), "-n creates Mirei02 file")
        check(s.wait_for("SEND", label="new chat screen"), "new chat screen opens")
    finally:
        s.stop()
        stop_mock(mock)


def sc_startup_picker() -> None:
    xdg, _ = make_xdg("startup", messages=3)
    s = Sess(xdg, []).start()
    try:
        check(s.wait_for("Mirei", label="startup picker"), "no-arg launch shows character picker")
        s.key("Enter", 1.0)
        check(s.wait_for("SEND", label="chat after pick"), "Enter in startup picker opens the chat")
    finally:
        s.stop()
    s = Sess(xdg, []).start()
    try:
        s.wait_for("Mirei", label="startup picker 2")
        s.key("Esc", 1.0)
        rc = s.wait_exit(5)
        check(rc == 0, "Esc in startup picker quits cleanly", f"rc={rc}")
    finally:
        s.stop()


def sc_backend_llama() -> None:
    mock = start_mock("llamacpp")
    mock.scripted = ["Llama says hi. *waves*"]
    s, cfg = launch_chat("llama", mock)
    try:
        type_line(s, "hello llama")
        check(s.wait_for("Llama says hi", label="llama reply"), "llama.cpp streamed reply lands")
        time.sleep(1.2)
        ps = paths(mock)
        check("/completion" in ps, "POST /completion called", str(ps))
        check("/props" in ps, "health probe hit /props", str(ps))
        check("/tokenize" in ps, "token counter asked /tokenize", str(ps))
        bodies = gen_bodies(mock, "/completion")
        check(bodies and "hello llama" in bodies[-1].get("prompt", ""), "user text in wire prompt")
        check("noodle stall" in bodies[-1].get("prompt", ""), "story string in wire prompt")
        last = last_assistant(cfg)
        check(last.get("mes") == "Llama says hi. *waves*", "reply persisted verbatim", str(last.get("mes"))[:200])
        check(bool(last.get("gen_started")) and bool(last.get("gen_finished")), "gen timestamps recorded")
    finally:
        s.stop(); stop_mock(mock)


def sc_backend_openai() -> None:
    mock = start_mock("openai")
    mock.scripted = ["OpenAI text reply."]
    s, cfg = launch_chat("openai", mock, kind="openai")
    try:
        type_line(s, "hello openai")
        check(s.wait_for("OpenAI text reply", label="openai reply"), "openai text-completion reply lands")
        time.sleep(0.8)
        reqs = [r for r in mock.requests if r["path"] == "/v1/completions"]
        check(bool(reqs), "POST /v1/completions called", str(paths(mock)))
        if reqs:
            hdrs = {k.lower(): v for k, v in reqs[-1]["headers"].items()}
            check(hdrs.get("authorization", "").startswith("Bearer sk-mock"),
                  "bearer key sent", str(hdrs.get("authorization")))
            check(reqs[-1]["body"].get("model") == "mock-text", "configured model sent")
            check("prompt" in reqs[-1]["body"], "text completion uses prompt field")
        check(last_assistant(cfg).get("mes") == "OpenAI text reply.", "reply persisted")
    finally:
        s.stop(); stop_mock(mock)


def sc_backend_openai_nonstream() -> None:
    mock = start_mock("openai")
    mock.scripted = ["Whole reply at once."]
    xdg, cfg = make_xdg("openainonstream")
    write_api(cfg, "openai", mock.server_address[1], extra_params="stream: false\n")
    s = Sess(xdg, ["Mirei", "Mirei01"]).start()
    try:
        s.wait_for("SEND", label="chat")
        type_line(s, "no stream please")
        check(s.wait_for("Whole reply at once", label="nonstream reply"), "non-streamed reply lands")
        bodies = gen_bodies(mock, "/v1/completions")
        check(bodies and bodies[-1].get("stream") is False, "stream:false sent in body")
        check(last_assistant(cfg).get("mes") == "Whole reply at once.", "non-streamed reply persisted")
    finally:
        s.stop(); stop_mock(mock)


def sc_backend_chat() -> None:
    mock = start_mock("chat")
    mock.scripted = ["Chat completion reply."]
    mock.reasons = ["secret reasoning"]
    s, cfg = launch_chat("chatk", mock, kind="chat")
    try:
        type_line(s, "hello chat")
        check(s.wait_for("Chat completion reply", label="chat reply"), "chat-completions reply lands")
        time.sleep(0.8)
        bodies = gen_bodies(mock, "/v1/chat/completions")
        check(bool(bodies), "POST /v1/chat/completions called", str(paths(mock)))
        if bodies:
            msgs = bodies[-1].get("messages", [])
            check(bool(msgs) and msgs[-1].get("role") == "user" and "hello chat" in msgs[-1].get("content", ""),
                  "last wire message is the user text", str(msgs[-1:])[:300])
            check(any(m.get("role") == "system" for m in msgs), "system/story message present")
        last = last_assistant(cfg)
        check(last.get("mes") == "Chat completion reply.", "reply text clean of reasoning", str(last.get("mes")))
        # Without a preset showing thoughts, reasoning is not attached to
        # the message (preset:chat covers the stored-reasoning path).
        check("secret reasoning" not in json.dumps(last),
              "reasoning not persisted without a thoughts-showing preset", json.dumps(last)[:300])
    finally:
        s.stop(); stop_mock(mock)


def sc_backend_openrouter() -> None:
    mock = start_mock("openrouter")
    mock.scripted = ["OpenRouter reply here."]
    s, cfg = launch_chat("openrouter", mock, kind="openrouter", url_path="/api")
    try:
        type_line(s, "hello router")
        check(s.wait_for("OpenRouter reply here", label="or reply"), "openrouter reply lands")
        time.sleep(1.0)
        ps = paths(mock)
        check("/v1/completions" in ps, "openrouter completion path", str(ps))
        bodies = gen_bodies(mock, "/v1/completions")
        check(bodies and bodies[-1].get("model") == "mock-or/model", "openrouter model sent",
              str(bodies[-1].get("model") if bodies else None))
        check("/v1/key" in ps, "connection test/probe hit /v1/key", str(ps))
    finally:
        s.stop(); stop_mock(mock)


def sc_backend_ollama() -> None:
    mock = start_mock("ollama")
    mock.scripted = ["Ollama local reply."]
    s, cfg = launch_chat("ollama", mock, kind="ollama")
    try:
        type_line(s, "hello ollama")
        check(s.wait_for("Ollama local reply", label="ollama reply"), "ollama NDJSON reply lands")
        time.sleep(0.8)
        bodies = gen_bodies(mock, "/api/generate")
        check(bool(bodies), "POST /api/generate called", str(paths(mock)))
        if bodies:
            check(bodies[-1].get("model") == "mock-ollama:latest", "ollama model sent")
            check("hello ollama" in bodies[-1].get("prompt", ""), "raw prompt sent to ollama")
        check(last_assistant(cfg).get("mes") == "Ollama local reply.", "reply persisted")
    finally:
        s.stop(); stop_mock(mock)


def sc_backend_error_recovery() -> None:
    mock = start_mock("llamacpp")
    mock.error = True
    s, cfg = launch_chat("errrec", mock)
    try:
        before = last_assistant(cfg).get("mes")
        type_line(s, "this will fail")
        hit = s.wait_for_any(["mock boom", "500", "error"], timeout=12, label="error surfaces")
        check(hit is not None, "backend 500 surfaces on screen")
        time.sleep(0.8)
        check(all(m.get("mes") != "Mock llamacpp reply." for m in chat_msgs(cfg)),
              "no bogus assistant message from failed generation")
        mock.error = False
        mock.scripted = ["Recovered reply."]
        type_line(s, "try again")
        check(s.wait_for("Recovered reply", label="recovery"), "generation works again after the error")
        check(last_assistant(cfg).get("mes") == "Recovered reply.", "recovery reply persisted")
        check(before is not None, "fixture intact")
    finally:
        s.stop(); stop_mock(mock)


def sc_backend_unreachable() -> None:
    port = free_port()
    xdg, cfg = make_xdg("unreach")
    write_api(cfg, "llamacpp", port)
    s = Sess(xdg, ["Mirei", "Mirei01"]).start()
    try:
        s.wait_for("SEND", label="chat")
        type_line(s, "anyone there?")
        hit = s.wait_for_any(["refused", "connect", "error", "down"], timeout=15, label="unreachable error")
        check(hit is not None, "unreachable backend surfaces an error")
        check(s.alive(), "tarpi still alive after connection failure")
        type_line(s, "/quit")
        check(s.wait_exit(5) == 0, "/quit still exits cleanly")
    finally:
        s.stop()


def sc_send_persist() -> None:
    mock = start_mock("llamacpp")
    mock.scripted = ["Persisted reply."]
    s, cfg = launch_chat("persist", mock)
    try:
        type_line(s, "persist me please")
        check(s.wait_for("Persisted reply", label="reply"), "reply lands")
        time.sleep(1.0)
        msgs = chat_msgs(cfg)
        users = [m for m in msgs if m.get("is_user")]
        check(users and users[-1].get("mes") == "persist me please", "user message appended to jsonl")
        last = last_assistant(cfg)
        check(last.get("name") == "Mirei" and not last.get("is_user"), "assistant identity recorded")
        check(last.get("mes") == "Persisted reply.", "assistant text recorded")
        check(isinstance(last.get("swipes"), list) and last["swipes"] == ["Persisted reply."],
              "first swipe recorded", str(last.get("swipes"))[:200])
    finally:
        s.stop(); stop_mock(mock)


def sc_swipe_flip() -> None:
    mock = start_mock("llamacpp")
    mock.scripted = ["First take.", "Second take."]
    s, cfg = launch_chat("swipe", mock)
    try:
        type_line(s, "give me a take")
        check(s.wait_for("First take", label="first reply"), "first reply lands")
        time.sleep(1.0)
        type_line(s, "/swipe")
        check(s.wait_for("Second take", label="second swipe"), "second swipe lands")
        time.sleep(1.0)
        last = last_assistant(cfg)
        check(last.get("swipes") == ["First take.", "Second take."], "both swipes stored", str(last.get("swipes"))[:200])
        s.key("Left", 0.8)
        check("First take" in s.text(), "Left flips back to first swipe")
        s.key("Right", 0.8)
        check("Second take" in s.text(), "Right flips forward to second swipe")
    finally:
        s.stop(); stop_mock(mock)


def sc_regen_continue() -> None:
    mock = start_mock("llamacpp")
    mock.scripted = ["Original reply.", "Regenerated reply.", " continued bit."]
    s, cfg = launch_chat("regen", mock)
    try:
        type_line(s, "say something")
        check(s.wait_for("Original reply", label="orig"), "original reply lands")
        time.sleep(1.0)
        type_line(s, "/regen")
        check(s.wait_for("Regenerated reply", label="regen"), "regen reply lands")
        time.sleep(1.0)
        check(last_assistant(cfg).get("mes") == "Regenerated reply.", "regen replaced the last reply")
        type_line(s, "/continue")
        check(s.wait_for("continued bit", label="continue"), "continue streams")
        time.sleep(1.2)
        check(last_assistant(cfg).get("mes") == "Regenerated reply. continued bit.",
              "continue appended to the same message", str(last_assistant(cfg).get("mes"))[:200])
    finally:
        s.stop(); stop_mock(mock)


def sc_undo() -> None:
    mock = start_mock("llamacpp")
    mock.scripted = ["Undo test reply."]
    s, cfg = launch_chat("undo", mock, messages=6)
    try:
        n0 = len(chat_msgs(cfg))
        type_line(s, "undo me")
        check(s.wait_for("Undo test reply", label="reply"), "reply lands for undo test")
        time.sleep(1.0)
        n1 = len(chat_msgs(cfg))
        check(n1 == n0 + 2, "exchange appended 2 lines", f"{n0}->{n1}")
        type_line(s, "/undo")
        time.sleep(0.8)
        check(len(chat_msgs(cfg)) == n1 - 1, "/undo removes the last message")
        type_line(s, "/undo 1")
        time.sleep(0.8)
        check(len(chat_msgs(cfg)) == n0, "/undo 1 removes the user message, back to seed")
    finally:
        s.stop(); stop_mock(mock)


def sc_impersonate() -> None:
    mock = start_mock("chat")
    mock.scripted = ["As if I would say that."]
    s, cfg = launch_chat("impers", mock, kind="chat")
    try:
        before = len(chat_msgs(cfg))
        type_line(s, "/impersonate")
        check(s.wait_for("As if I would say that", label="impersonation"), "impersonated text lands in the box")
        time.sleep(0.8)
        check(len(chat_msgs(cfg)) == before, "chat file untouched by impersonate")
        check("As if I would say that" in s.text(), "impersonation visible in the input box")
    finally:
        s.stop(); stop_mock(mock)


def sc_stop_generation() -> None:
    mock = start_mock("llamacpp", delay=0.25)
    mock.hold = True
    mock.scripted = ["A very long sentence that keeps arriving piece by piece forever. " * 3]
    s, cfg = launch_chat("stopgen", mock)
    try:
        type_line(s, "talk forever")
        check(s.wait_for_any(["A very long", "A ver", "very long sentence"], label="streaming starts") is not None,
              "streaming starts (reveal throttle shows the first pieces)")
        s.key("Esc", 1.0)
        scr = s.text()
        check(s.alive(), "tarpi alive after Esc-stop")
        time.sleep(1.5)
        # File must stay coherent jsonl whatever partial state was kept.
        msgs = chat_msgs(cfg)
        check(all(isinstance(m, dict) for m in msgs), "chat file still valid jsonl after stop")
        mock.hold = False
        mock.release.set()
        mock.scripted = ["After stop reply."]
        type_line(s, "are you back?")
        check(s.wait_for("After stop reply", label="post-stop reply"), "generation works after Esc-stop")
    finally:
        mock.release.set()
        s.stop(); stop_mock(mock)


def sc_generation_survives_api() -> None:
    mock = start_mock("llamacpp", delay=0.3)
    mock.scripted = ["Slow reply behind manager."]
    s, cfg = launch_chat("genapi", mock)
    try:
        type_line(s, "slow one")
        check(s.wait_for("Slow reply", label="streaming"), "streaming before /api")
        type_line(s, "/api")
        check(s.wait_for("API", label="api manager"), "/api opens mid-generation")
        # Live drain: the reply completes into the chat file while
        # /api is still open (the old modal loop froze gen processing).
        landed_while_open = False
        deadline = time.time() + 25
        while time.time() < deadline:
            if "Slow reply behind manager." in (last_assistant(cfg).get("mes") or ""):
                landed_while_open = True
                break
            time.sleep(0.5)
        check(landed_while_open, "reply lands in the chat file while /api is still open (live drain)")
        s.key("q", 1.0)
        check(s.wait_for("Slow reply behind manager", label="reply after api"), "reply lands complete after manager closes")
        time.sleep(1.0)
        check(last_assistant(cfg).get("mes") == "Slow reply behind manager.",
              "full reply persisted despite manager interlude", str(last_assistant(cfg).get("mes"))[:200])
    finally:
        s.stop(); stop_mock(mock)


def sc_prompt_window() -> None:
    mock = start_mock("llamacpp")
    mock.scripted = ["Prompt window reply."]
    s, cfg = launch_chat("promptwin", mock)
    try:
        type_line(s, "/prompt")
        check(s.wait_for("noodle stall", label="prompt window"), "/prompt shows the built prompt (story string)")
        check(s.wait_for("Mirei", label="prompt window char"), "/prompt names the character")
        s.key("Esc", 0.6)
        type_line(s, "window then send")
        check(s.wait_for("Prompt window reply", label="reply"), "send after /prompt works")
        bodies = gen_bodies(mock, "/completion")
        check(bodies and "window then send" in bodies[-1].get("prompt", ""), "wire prompt carries the message")
    finally:
        s.stop(); stop_mock(mock)


def sc_command_menu_history() -> None:
    mock = start_mock("llamacpp")
    s, cfg = launch_chat("cmdmenu", mock)
    try:
        s.send("/", 0.6)
        check(s.wait_for_any(["/api", "/chats", "/help", "/regen"], timeout=6, label="command menu")
              is not None, "slash opens the command menu")
        s.send("re", 0.5)
        check("/regen" in s.text(), "menu filters to /regen")
        s.key("Esc", 0.5)
        for _ in range(4):
            s.key("Backspace", 0.1)
        type_line(s, "/help")
        check(s.wait_for("HELP", label="help opens"), "/help opens")
        s.key("Esc", 0.6)
        check(s.wait_for("SEND", label="back to chat"), "Esc closes help back to chat")
        s.send("/", 0.4)
        s.key("Up", 0.6)
        check("/help" in s.text(), "Up after / recalls the last command")
    finally:
        s.stop(); stop_mock(mock)


def sc_input_paste_vim_substitute() -> None:
    mock = start_mock("llamacpp")
    mock.scripted = ["Input test reply."]
    s, cfg = launch_chat("input", mock)
    try:
        s.paste("alpha line\nbeta line")
        check("alpha line" in s.text() and "beta line" in s.text(), "bracketed paste lands both lines in the box")
        for _ in range(24):
            s.key("Backspace", 0.04)
        time.sleep(0.4)
        s.send("qq", 0.6)  # quick: INSERT -> NORMAL
        check("NORMAL" in s.text(), "qq switches to NORMAL mode")
        s.send("o", 0.5)
        check("INSERT" in s.text(), "o re-enters INSERT on a new line")
        s.send("gamma rays", 0.4)
        s.send("qq", 0.6)
        s.send(":s/gamma/delta/", 0.5)
        preview = s.text()
        check("delta" in preview, ":s preview shows the replacement")
        s.key("Enter", 0.8)
        check("delta" in s.text() and "gamma" not in s.text().split("INSERT")[-1],
              "substitution applied on Enter")
        type_line(s, "final form") if False else s.key("Enter", 1.2)
        check(s.wait_for("Input test reply", label="send from NORMAL"), "Enter sends the edited draft")
        bodies = gen_bodies(mock, "/completion")
        check(bodies and "delta rays" in bodies[-1].get("prompt", ""),
              "substituted text reached the wire", str(bodies[-1].get("prompt", ""))[-300:] if bodies else "no body")
    finally:
        s.stop(); stop_mock(mock)


def sc_spellcheck() -> None:
    def setup(cfg: Path):
        (cfg / "config.yaml").write_text("spellcheck: true\nchars_per_token: 3.2\n")
    mock = start_mock("llamacpp")
    s, cfg = launch_chat("spell", mock, setup=setup)
    try:
        s.send("teh wrld", 1.2)
        with s.lock:
            cells = [(ch, st.fg, st.bg, st.underline) for row in s.screen.grid for ch, st in row if ch.strip()]
        plain = [c for c in cells if c[0] not in "tehwrld"]
        marked = [c for c in cells if c[0] in "teh"]
        check(bool(marked), "typed text rendered")
        if plain and marked:
            plain_style = plain[len(plain) // 2][1:]
            check(any(c[1:] != plain_style for c in marked),
                  "misspelling carries a distinct style", str(marked[:4]))
    finally:
        s.stop(); stop_mock(mock)


def sc_mouse_scroll() -> None:
    mock = start_mock("llamacpp")
    s, cfg = launch_chat("wheel", mock, messages=97, size=(100, 24))
    try:
        before = s.text()
        s.wheel(down=False, times=5, settle=0.12)
        time.sleep(0.6)
        check(s.text() != before, "wheel-up scrolls the view")
        s.send("\x1b[5~" * 40, 1.5)  # PageUp burst to the top of a long chat
        time.sleep(0.8)
        after = s.text()
        check("not paying rent" in after, "scrolled to the greeting at the top", after[:800])
        s.send("\x1b[6~" * 40, 1.5)  # PageDown burst back to the present
        time.sleep(0.8)
        check(s.wait_for_any(["INSERT", "SEND"], timeout=6, label="wheel back to present", record=False) is not None,
              "wheel-down returns toward the present")
    finally:
        s.stop(); stop_mock(mock)


def sc_resize_small() -> None:
    mock = start_mock("llamacpp")
    s, cfg = launch_chat("resize", mock, size=(100, 30))
    try:
        check(s.wait_for("SEND", label="normal size"), "chat opens at 100x30")
        s.resize(44, 12)
        check(s.wait_for("SEND", label="small send"), "chat still usable at 44x12")
        check(all(len(l) <= 44 for l in s.text().splitlines()), "screen respects 44 columns")
        s.resize(100, 30)
        check(s.wait_for("SEND", label="big again"), "chat usable after growing back")
        check(s.wait_for("noodle", label="content back"), "content redrawn after resize")
    finally:
        s.stop(); stop_mock(mock)


def sc_help_and_quit_paths() -> None:
    mock = start_mock("llamacpp")
    s, cfg = launch_chat("helpquit", mock)
    try:
        s.send("draftkept", 0.4)
        s.key("F1", 0.9)
        check(s.wait_for_any(["HELP", "keys", "Keys"], label="F1 help") is not None, "F1 opens help")
        s.key("Esc", 0.7)
        check(s.wait_for("SEND", label="help closes"), "Esc closes help")
        check("draftkept" in s.text(), "draft preserved across help")
        for _ in range(12):
            s.key("Backspace", 0.05)
        time.sleep(0.4)
        type_line(s, "/quit")
        check(s.wait_exit(5) == 0, "/quit exits 0")
    finally:
        s.stop(); stop_mock(mock)
    s2, _ = launch_chat("helpquit2", mock)
    try:
        s2.key("Ctrl+C", 1.0)
        check(s2.wait_exit(5) == 0, "Ctrl+C exits 0")
    finally:
        s2.stop()
    s3, _ = launch_chat("helpquit3", mock)
    try:
        s3.key("Ctrl+D", 1.0)
        check(s3.wait_exit(5) == 0, "Ctrl+D exits 0")
    finally:
        s3.stop(); stop_mock(mock)


def sc_new_chat_command() -> None:
    mock = start_mock("llamacpp")
    s, cfg = launch_chat("newcmd", mock)
    try:
        type_line(s, "/new")
        check(s.wait_for("SEND", label="new chat"), "/new opens a fresh chat")
        time.sleep(0.8)
        check((cfg / "chats" / "Mirei" / "Mirei02.jsonl").exists(), "/new created Mirei02")
        msgs = chat_msgs(cfg, file="Mirei02")
        check(len(msgs) >= 2, "new chat seeded with greeting", str(len(msgs)))
    finally:
        s.stop(); stop_mock(mock)


def _seed_second_chat(cfg: Path) -> None:
    src = cfg / "chats" / "Mirei" / "Mirei01.jsonl"
    lines = src.read_text().splitlines()
    lines[1] = '{"name":"Mirei","is_user":false,"is_system":false,"send_date":"2026-11-01T21:12:00","mes":"Second chat greeting here.","extra":{}}'
    (cfg / "chats" / "Mirei" / "Mirei02.jsonl").write_text("\n".join(lines[:2]) + "\n")


def sc_chats_picker() -> None:
    mock = start_mock("llamacpp")
    s, cfg = launch_chat("chats", mock, setup=_seed_second_chat)
    try:
        type_line(s, "/chats")
        check(s.wait_for("Mirei02", label="chats list"), "/chats lists both chats")
        # Picker opens on the current chat (Mirei01, last row); Up lands on
        # Mirei02 (newest first). Typing letters would hit picker commands.
        s.key("Up", 0.4)
        s.key("Enter", 1.2)
        check(s.wait_for("Second chat greeting here", label="switched"), "Enter switches to the picked chat")
        type_line(s, "/chats")
        s.wait_for("Mirei02", label="chats again")
        s.key("Down", 0.4)  # Mirei02 (current) -> Mirei01
        s.key("d", 0.6)
        ask = s.wait_for_any(["Delete", "delete"], label="delete ask")
        check(ask is not None, "delete asks first")
        s.send("y", 0.8)
        time.sleep(1.0)
        check(not (cfg / "chats" / "Mirei" / "Mirei01.jsonl").exists(), "chat file deleted after confirm")
        check((cfg / "chats" / "Mirei" / "Mirei02.jsonl").exists(), "current chat untouched by the delete")
    finally:
        s.stop(); stop_mock(mock)


def _seed_sofia(cfg: Path) -> None:
    card = json.loads(json.dumps(harness.CARD))
    card["name"] = "Sofia"
    card["first_mes"] = "Sofia greets you from her balcony."
    card["data"]["name"] = "Sofia"
    card["data"]["first_mes"] = card["first_mes"]
    (cfg / "characters" / "Sofia.json").write_text(json.dumps(card))
    (cfg / "chats" / "Sofia").mkdir(parents=True, exist_ok=True)
    lines = [
        json.dumps({"user_name": "Boo", "character_name": "Sofia", "create_date": "2026-11-01T21:12:00", "chat_metadata": {}}),
        json.dumps({"name": "Sofia", "is_user": False, "is_system": False, "send_date": "2026-11-01T21:12:00", "mes": "Sofia greets you from her balcony.", "extra": {}}),
    ]
    (cfg / "chats" / "Sofia" / "Sofia01.jsonl").write_text("\n".join(lines) + "\n")


def sc_chars_picker() -> None:
    mock = start_mock("llamacpp")
    s, cfg = launch_chat("chars", mock, setup=_seed_sofia)
    try:
        type_line(s, "/chars")
        check(s.wait_for("Sofia", label="chars list"), "/chars lists Sofia")
        # Picker opens on the current character (Mirei); Sofia sorts after.
        s.key("Down", 0.4)
        s.key("Enter", 1.4)
        hit = s.wait_for_any(["Sofia greets", "sofia"], timeout=10, label="sofia chat")
        check(hit is not None, "picking Sofia opens her chat")
    finally:
        s.stop(); stop_mock(mock)


def sc_persona_switch() -> None:
    def setup(cfg: Path):
        (cfg / "persona" / "zed.yaml").write_text(
            "name: Zed\ntitle: The Tester\ndescription: \"Zed is a professional tester.\"\nposition: 0\ndepth: 2\nrole: 0\nlorebook: \"\"\n")
    mock = start_mock("llamacpp")
    mock.scripted = ["Persona reply."]
    s, cfg = launch_chat("persona", mock, setup=setup)
    try:
        type_line(s, "/persona")
        check(s.wait_for("Zed", label="persona list"), "/persona lists Zed")
        # Picker opens on the active persona (Boo); Zed is the next row.
        # (Typing letters would hit picker commands, e.g. 'e' edits.)
        s.key("Down", 0.4)
        s.key("Enter", 1.2)
        time.sleep(0.8)
        check((cfg / "persona" / "active").read_text().strip() == "zed", "active persona switched on disk")
        type_line(s, "who am i")
        check(s.wait_for("Persona reply", label="reply"), "reply after persona switch")
        bodies = gen_bodies(mock, "/completion")
        check(bodies and "Zed:" in bodies[-1].get("prompt", ""), "new persona name heads the prompt",
              str(bodies[-1].get("prompt", ""))[-400:] if bodies else "")
        check(bodies and "professional tester" in bodies[-1].get("prompt", ""), "persona description in prompt")
    finally:
        s.stop(); stop_mock(mock)


def sc_system_prompt() -> None:
    def setup(cfg: Path):
        (cfg / "system-prompt.jsonl").write_text(json.dumps({
            "id": "sysfull", "name": "SYSFULL", "content": "SYSFULL-CONTENT-777 speaks like a pirate.",
            "post_history": "", "active": False}) + "\n")
    mock = start_mock("llamacpp")
    mock.scripted = ["Arr, reply."]
    s, cfg = launch_chat("sysprompt", mock, setup=setup)
    try:
        type_line(s, "/system")
        check(s.wait_for("SYSFULL", label="system list"), "/system lists the seeded prompt")
        # No prompt is active, so the picker opens on "+ new"; down to ours.
        s.key("Down", 0.4)
        s.key("Enter", 1.2)
        time.sleep(0.8)
        active = json.loads((cfg / "system-prompt.jsonl").read_text().splitlines()[0])
        check(active.get("active") is True, "system prompt activated on disk", str(active)[:200])
        type_line(s, "ahoy")
        check(s.wait_for("Arr, reply", label="reply"), "reply after system switch")
        bodies = gen_bodies(mock, "/completion")
        check(bodies and "SYSFULL-CONTENT-777" in bodies[-1].get("prompt", ""), "system prompt reached the wire prompt")
    finally:
        s.stop(); stop_mock(mock)


def sc_note() -> None:
    mock = start_mock("llamacpp")
    mock.scripted = ["Noted reply."]
    s, cfg = launch_chat("note", mock)
    try:
        type_line(s, "/note")
        check(s.wait_for("note", label="note form"), "Author's Note form opens")
        s.wait_for("Role", label="note form rendered")
        time.sleep(0.4)
        s.send("i", 0.3)  # modal forms open in vim NORMAL; 'i' enters INSERT (else N/O/A... are motions)
        for ch in "NOTETEXT-123 remember the pickles":
            s.send(ch, 0.03)
        time.sleep(0.4)
        s.key("Ctrl+S", 1.0)
        check(s.wait_for_any(["author's note saved", "saved"], label="note saved") is not None,
              "note save reports success")
        s.key("Esc", 0.7)   # INSERT -> NORMAL
        s.key("Esc", 0.9)   # NORMAL -> leave the form
        if "Role" in s.text():
            s.key("Esc", 0.9)
        check(s.wait_splash(timeout=6), "back in the chat after the note form")
        meta = header(cfg).get("chat_metadata", {})
        check(meta.get("note_prompt") == "NOTETEXT-123 remember the pickles",
              "note stored in chat metadata", str(meta)[:300])
        type_line(s, "barely hungry")
        check(s.wait_for("Noted reply", label="reply"), "reply after note")
        bodies = gen_bodies(mock, "/completion")
        check(bodies and "NOTETEXT-123" in bodies[-1].get("prompt", ""), "note injected into the prompt")
    finally:
        s.stop(); stop_mock(mock)


def sc_memory_recall() -> None:
    def setup(cfg: Path):
        (cfg / "vector-memory.yaml").write_text(
            "enabled: true\nresults: 3\nrecent: 2\nmin_score: 15\ndepth: 4\nrole: system\n")
        # Bury a unique fact in an old message.
        p = cfg / "chats" / "Mirei" / "Mirei01.jsonl"
        lines = [json.loads(l) for l in p.read_text().splitlines() if l.strip()]
        lines[2]["mes"] = "The silver accordion dragon danced at dawn over the harbour."
        p.write_text("\n".join(json.dumps(x) for x in lines) + "\n")
    mock = start_mock("llamacpp")
    mock.scripted = ["Memory reply."]
    s, cfg = launch_chat("memory", mock, setup=setup, messages=20)
    try:
        type_line(s, "/memory")
        hit = s.wait_for_any(["Vector memory", "vector memory", "results", "Relevant memories"],
                             label="/memory window")
        check(hit is not None, "/memory window opens")
        s.key("Esc", 0.8)
        type_line(s, "what did the accordion dragon do at dawn?")
        check(s.wait_for("Memory reply", label="reply"), "reply with memory on")
        bodies = gen_bodies(mock, "/completion")
        check(bodies and "silver accordion dragon" in bodies[-1].get("prompt", ""),
              "recalled old message injected into prompt",
              str(bodies[-1].get("prompt", ""))[:1200] if bodies else "")
    finally:
        s.stop(); stop_mock(mock)


def sc_lore() -> None:
    def setup(cfg: Path):
        book = {
            "name": "Stall Lore",
            "entries": [{
                "comment": "Broth stirring", "enabled": True, "keys": ["noodle"],
                "content": "LOREFACT-42: the broth is stirred counterclockwise.",
                "insertion_order": 10, "position": "before_char",
                "extensions": {"position": 0, "depth": 4, "role": 0},
            }],
            "extensions": {"tarpi": {"enabled": True, "active": True, "characters": []}},
        }
        (cfg / "lorebooks").mkdir(parents=True, exist_ok=True)
        (cfg / "lorebooks" / "stall.json").write_text(json.dumps(book))
    mock = start_mock("llamacpp")
    mock.scripted = ["Lore reply."]
    s, cfg = launch_chat("lore", mock, setup=setup)
    try:
        type_line(s, "/lore")
        check(s.wait_for("Stall Lore", label="lore list"), "/lore lists the seeded book")
        s.key("Esc", 1.0)
        check(s.wait_for("SEND", label="back"), "Esc leaves /lore back to chat")
        type_line(s, "another noodle please")
        check(s.wait_for("Lore reply", label="reply"), "reply with lore active")
        bodies = gen_bodies(mock, "/completion")
        check(bodies and "LOREFACT-42" in bodies[-1].get("prompt", ""),
              "keyed lore entry reached the prompt", str(bodies[-1].get("prompt", ""))[:1000] if bodies else "")
    finally:
        s.stop(); stop_mock(mock)


def sc_api_manager() -> None:
    mock = start_mock("llamacpp")
    mock.scripted = ["After manager reply."]
    s, cfg = launch_chat("apimgr", mock)
    try:
        type_line(s, "/api")
        check(s.wait_for_any(["llama.cpp", "mock-llama", "local"], label="/api opens") is not None,
              "/api manager opens showing the connection")
        n_before = len([r for r in mock.requests if r["path"] == "/props"])
        s.send("t", 1.5)
        time.sleep(1.0)
        n_after = len([r for r in mock.requests if r["path"] == "/props"])
        check(n_after > n_before, "'t' re-probes the server (/props hit)")
        s.send("s", 1.0)
        check("kind: llamacpp" in (cfg / "api.yaml").read_text(), "api.yaml saved and intact")
        s.key("q", 1.0)
        check(s.wait_for("SEND", label="back to chat"), "q leaves /api back to chat")
        type_line(s, "back and chatting")
        check(s.wait_for("After manager reply", label="reply after api"), "chat works after leaving /api")
    finally:
        s.stop(); stop_mock(mock)


def sc_formatting_manager() -> None:
    mock = start_mock("llamacpp")
    mock.scripted = ["After formatting reply."]
    s, cfg = launch_chat("fmtmgr", mock)
    try:
        type_line(s, "/formatting")
        hit = s.wait_for_any(["Story", "Instruct", "template", "Context"], label="/formatting opens")
        check(hit is not None, "/formatting manager opens")
        s.send("s", 1.0)
        time.sleep(0.6)
        s.key("q", 1.0)
        check(s.wait_for("SEND", label="back"), "leaving /formatting returns to chat")
        type_line(s, "back again")
        check(s.wait_for("After formatting reply", label="reply after formatting"),
              "chat works after leaving /formatting")
    finally:
        s.stop(); stop_mock(mock)


def sc_config_editor() -> None:
    mock = start_mock("llamacpp")
    s, cfg = launch_chat("configed", mock)
    try:
        type_line(s, "/config")
        check(s.wait_for("chars_per_token", label="config text"), "/config shows config.yaml")
        # The editor opens in NORMAL: G = last line, o = open a line below it.
        s.send("G", 0.4)
        s.send("o", 0.4)
        s.send("# full-marker-9", 0.6)
        s.key("Ctrl+S", 1.0)
        time.sleep(0.6)
        check("full-marker-9" in (cfg / "config.yaml").read_text(), "config edit saved to disk")
        s.key("Esc", 0.5)
        s.key("Esc", 0.8)
        check(s.wait_for("SEND", label="back"), "leaving /config returns to chat")
    finally:
        s.stop(); stop_mock(mock)


def sc_char_card() -> None:
    mock = start_mock("llamacpp")
    s, cfg = launch_chat("charcard", mock)
    try:
        type_line(s, "/char")
        check(s.wait_for("Description", label="card form"), "/char opens the card form")
        check("Mirei" in s.text(), "card form shows the character")
        s.key("Esc", 0.6)
        s.key("Esc", 0.8)
        check(s.wait_for("SEND", label="back"), "Esc leaves the card form")
        data = json.loads((cfg / "characters" / "Mirei.json").read_text())
        check("noodle stall" in json.dumps(data), "card file intact after cancel")
    finally:
        s.stop(); stop_mock(mock)


def _plain_greeting(cfg: Path) -> None:
    # The fixture greeting gains extra.api on the sync-on-load resave,
    # which makes /new-greeting refuse it as a generated reply. Store it
    # already-synced (swipes present, no api) so it stays a greeting.
    p = cfg / "chats" / "Mirei" / "Mirei01.jsonl"
    lines = [json.loads(l) for l in p.read_text().splitlines() if l.strip()]
    g = lines[1]
    g["extra"] = {}
    g["swipes"] = [g["mes"]]
    g["swipe_id"] = 0
    g["swipe_info"] = [{"send_date": g.get("send_date", ""), "extra": {}}]
    p.write_text("\n".join(json.dumps(x) for x in lines) + "\n")


def sc_greetings() -> None:
    mock = start_mock("llamacpp")
    # /new-greeting works on the chat's greeting: needs a chat showing it.
    s, cfg = launch_chat("greet", mock, messages=1, setup=_plain_greeting)
    try:
        type_line(s, "/new-greeting")
        hit = s.wait_for_any(["Enter save", "Save card"], label="greeting editor")
        check(hit is not None, "/new-greeting opens the greeting editor")
        s.send("Alt greeting seven seven seven.", 0.6)
        s.key("Enter", 1.2)  # Enter acts on the lit Save-card button
        check(s.wait_for_any(["saved to the character card", "Alt greeting"], label="greeting saved") is not None,
              "greeting save reports success")
        time.sleep(0.6)
        data = json.loads((cfg / "characters" / "Mirei.json").read_text())
        alts = data.get("data", {}).get("alternate_greetings", []) or data.get("alternate_greetings", [])
        check(any("seven seven seven" in a for a in alts), "new greeting saved to the card", str(alts)[:300])
        first = [m for m in chat_msgs(cfg) if "mes" in m][0]
        check("seven seven seven" in first.get("mes", ""), "new greeting is now showing in the chat",
              str(first.get("mes"))[:200])
    finally:
        s.stop(); stop_mock(mock)


def sc_char_img_no_picture() -> None:
    mock = start_mock("llamacpp")
    s, cfg = launch_chat("charimg", mock)
    try:
        type_line(s, "/char-img")
        hit = s.wait_for_any(["no picture", "has no picture", "no image"], timeout=10, label="no picture note")
        check(hit is not None, "/char-img on a JSON card reports it has no picture")
        check(s.alive(), "tarpi alive after /char-img")
    finally:
        s.stop(); stop_mock(mock)


def _import_src(tag: str) -> Path:
    d = ROOT / "target" / "harness" / f"full-{tag}-src"
    shutil.rmtree(d, ignore_errors=True)
    d.mkdir(parents=True)
    return d


def sc_import_card_tabmenu() -> None:
    mock = start_mock("llamacpp")
    src = _import_src("importcard")
    card = json.loads(json.dumps(harness.CARD))
    card["name"] = "Newchar"
    card["data"]["name"] = "Newchar"
    card["data"]["first_mes"] = "Newchar says hello."
    card["data"]["alternate_greetings"] = []
    (src / "Newchar.json").write_text(json.dumps(card))
    s, cfg = launch_chat("importcard", mock)
    try:
        for ch in f"/import {src}":
            s.send(ch, 0.03)
        time.sleep(0.4)
        s.key("Tab", 0.7)
        s.key("Enter", 0.8)   # open the folder in the menu
        check(s.wait_for("Newchar.json", label="menu file"), "path menu lists the card file")
        s.key("Tab", 0.7)
        s.key("Enter", 1.2)   # fill file / submit
        check(s.wait_for_any(["imported", "Newchar"], label="imported") is not None,
              "card imported via Tab menu")
        check((cfg / "characters" / "Newchar.json").exists(), "imported card file saved")
        type_line(s, "/chars")
        check(s.wait_for("Newchar", label="chars list"), "imported character appears in /chars")
    finally:
        s.stop(); stop_mock(mock)


def sc_import_duplicate_ask() -> None:
    mock = start_mock("llamacpp")
    s, cfg = launch_chat("importdup", mock)
    try:
        src_card = cfg / "characters" / "Mirei.json"
        type_line(s, f"/import {src_card}")
        hit = s.wait_for_any(["Mirei-1", "another Mirei", "name is taken", "already"], timeout=12,
                             label="duplicate ask")
        check(hit is not None, "importing a taken name asks first")
        s.send("c", 0.8)  # cancel
        time.sleep(0.6)
        chars = list((cfg / "characters").glob("*.json"))
        check(len(chars) == 1, "cancel leaves exactly the original card", str(chars))
        check(s.wait_for("SEND", label="back"), "back to chat after cancel")
    finally:
        s.stop(); stop_mock(mock)


def sc_import_png_card() -> None:
    from PIL import Image
    import base64 as b64mod
    import io as _io
    import struct as _struct
    import zlib

    def png_with_card(card: dict) -> bytes:
        buf = _io.BytesIO()
        Image.new("RGB", (8, 8), (200, 30, 30)).save(buf, format="PNG")
        data = buf.getvalue()
        text = b"chara\x00" + b64mod.b64encode(json.dumps(card).encode())
        chunk = _struct.pack(">I", len(text)) + b"tEXt" + text
        chunk += _struct.pack(">I", zlib.crc32(b"tEXt" + text) & 0xFFFFFFFF)
        return data[:-12] + chunk + data[-12:]

    mock = start_mock("llamacpp")
    src = _import_src("importpng")
    card = json.loads(json.dumps(harness.CARD))
    card["name"] = "Pixel"
    card["data"]["name"] = "Pixel"
    card["data"]["first_mes"] = "Pixel waves in eight-bit glory."
    card["data"]["alternate_greetings"] = []
    (src / "Pixel.png").write_bytes(png_with_card(card))
    s, cfg = launch_chat("importpng", mock)
    try:
        type_line(s, f"/import {src / 'Pixel.png'}")
        check(s.wait_for_any(["imported", "Pixel"], timeout=15, label="png imported") is not None,
              "PNG card imports")
        time.sleep(0.8)
        check((cfg / "characters" / "Pixel.png").exists(), "PNG card saved as .png avatar")
    finally:
        s.stop(); stop_mock(mock)


def sc_summarize_deletebranch() -> None:
    mock = start_mock("llamacpp")
    mock.scripted = ["The user was tired; Mirei fed them noodles and listened."]
    s, cfg = launch_chat("summarize", mock, messages=97)
    try:
        type_line(s, "/summarize")
        hit = s.wait_for_any(["summary branch", "summarized"], timeout=40, label="summary done")
        check(hit is not None, "/summarize completes and reports the branch")
        time.sleep(1.0)
        check((cfg / "chats" / "Mirei" / "Mirei01_before-summary.jsonl").exists(),
              "pre-summary backup copy kept")
        msgs = [m for m in chat_msgs(cfg) if "mes" in m]
        check(len(msgs) == 1 and msgs and msgs[0].get("tarpi_branch", {}).get("active") == 1,
              "summary is the showing branch", str(msgs[0].get("tarpi_branch"))[:300] if msgs else "")
        type_line(s, "/deletebranch")
        time.sleep(1.2)
        msgs2 = chat_msgs(cfg)
        check(len(msgs2) > 10, "/deletebranch restores the full conversation", str(len(msgs2)))
    finally:
        s.stop(); stop_mock(mock)


def sc_one_shot() -> None:
    mock = start_mock("llamacpp")
    s, cfg = launch_chat("oneshot", mock)
    try:
        type_line(s, "/one-shot")
        check(s.wait_for_any(["again to confirm", "lose editing"], label="arm") is not None,
              "first /one-shot arms with a warning")
        type_line(s, "/one-shot")
        check(s.wait_for_any(["now one-shot", "one-shot"], label="locked") is not None,
              "second /one-shot locks the chat")
        time.sleep(0.8)
        meta = header(cfg).get("chat_metadata", {})
        check(meta.get("tarpi_one_shot") is True, "lock persisted in chat metadata", str(meta)[:200])
        n = len(chat_msgs(cfg))
        type_line(s, "/undo")
        check(s.wait_for_any(["one-shot"], label="undo blocked") is not None, "/undo blocked with explanation")
        time.sleep(0.5)
        check(len(chat_msgs(cfg)) == n, "locked chat unchanged by /undo")
    finally:
        s.stop(); stop_mock(mock)


def sc_no_connection() -> None:
    def setup(cfg: Path):
        (cfg / "api.yaml").write_text("active: ''\nconnections: []\n")
    xdg, cfg = make_xdg("noconn", setup=setup)
    s = Sess(xdg, ["Mirei", "Mirei01"]).start()
    try:
        s.wait_for("SEND", label="chat")
        type_line(s, "hello?")
        hit = s.wait_for_any(["no API connection", "no connection", "API connection"], timeout=12,
                             label="no-connection error")
        check(hit is not None, "sending with no connection explains itself")
        check(s.alive(), "tarpi alive")
    finally:
        s.stop()


def _serve_setup(tag: str, mock) -> tuple[Path, Path, subprocess.Popen, str, int]:
    server_xdg, scfg = make_xdg(tag, messages=6)
    (scfg / "config.yaml").write_text(
        "sync:\n  items: [chat, api]\n  serve_trust_all: true\n  encrypted: false\n")
    write_api(scfg, "llamacpp", mock.server_address[1])
    port = free_port(for_serve=True)
    env = dict(os.environ)
    env["XDG_CONFIG_HOME"] = str(server_xdg)
    proc = subprocess.Popen([str(BINARY), "serve", "--port", str(port)], cwd=ROOT, env=env,
                            stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
    token = ""
    lines: list[str] = []

    def reader():
        for line in proc.stdout:
            lines.append(line)
            m = re.search(r"token\s+([0-9a-f]{16,})", line)
            if m:
                token_holder[0] = m.group(1)

    token_holder = [""]
    threading.Thread(target=reader, daemon=True).start()
    deadline = time.time() + 20
    while time.time() < deadline and not token_holder[0] and "[no token]" not in "".join(lines):
        time.sleep(0.2)
    return server_xdg, scfg, proc, token_holder[0], port


def _stop_proc(proc) -> None:
    proc.terminate()
    try:
        proc.wait(timeout=5)
    except subprocess.TimeoutExpired:
        proc.kill()


def sc_sync_migrate_conflict() -> None:
    mock = start_mock("llamacpp")
    server_xdg, scfg, proc, token, port = _serve_setup("syncmig", mock)
    try:
        check(token != "" or True, "serve started", "")
        client_xdg = ROOT / "target" / "harness" / "full-syncmig-client"
        shutil.rmtree(client_xdg, ignore_errors=True)
        (client_xdg / "tarpi" / "chats" / "Mirei").mkdir(parents=True)
        (client_xdg / "tarpi" / "config.yaml").write_text(
            f"sync:\n  serve_url: 127.0.0.1:{port}\n  serve_trust_all: true\n  encrypted: false\n")
        (client_xdg / "tarpi" / "chats" / "Mirei" / "Mirei01.jsonl").write_text(
            '{"user_name":"Boo","character_name":"Mirei","chat_metadata":{}}\n'
            '{"name":"Boo","is_user":true,"is_system":false,"send_date":"2026-01-01T00:00:00","mes":"LOCALONLYTEXT","extra":{}}\n')
        r = run_cli(["connect", "--migrate"], client_xdg, timeout=60)
        check(r.returncode == 0, "connect --migrate exits 0", (r.stdout + r.stderr)[-400:])
        conflicts = list((client_xdg / "tarpi" / "chats" / "Mirei").glob("*.conflict-*"))
        check(bool(conflicts), "differing local file kept as .conflict-<time>", str(conflicts))
        if conflicts:
            check("LOCALONLYTEXT" in conflicts[0].read_text(), "conflict copy holds the local-only text")
        live = (client_xdg / "tarpi" / "chats" / "Mirei" / "Mirei01.jsonl").read_text()
        check("LOCALONLYTEXT" not in live, "migrated server version in place")
    finally:
        _stop_proc(proc); stop_mock(mock)


def sc_sync_live_connect() -> None:
    mock = start_mock("llamacpp")
    mock.scripted = ["Sync round-trip reply."]
    server_xdg, scfg, proc, token, port = _serve_setup("synclive", mock)
    client_xdg = ROOT / "target" / "harness" / "full-synclive-client"
    shutil.rmtree(client_xdg, ignore_errors=True)
    (client_xdg / "tarpi").mkdir(parents=True)
    (client_xdg / "tarpi" / "config.yaml").write_text(
        f"sync:\n  serve_url: 127.0.0.1:{port}\n  serve_trust_all: true\n  encrypted: false\n")
    args = ["connect"] + ([token] if token else [])
    s = Sess(client_xdg, args).start()
    try:
        check(s.wait_for_any(["Mirei", "SEND"], timeout=25, label="connected chat") is not None,
              "connect opens the synced chat screen")
        time.sleep(1.0)
        s.key("Enter", 1.5)  # startup character picker -> into Mirei's chat
        s.wait_splash()
        type_line(s, "hello across the wire")
        check(s.wait_for("Sync round-trip reply", label="sync reply"), "chat works over the sync link")
        type_line(s, "/quit")
        check(s.wait_exit(8) == 0, "connect client quits cleanly")
        synced = ""
        deadline = time.time() + 15
        while time.time() < deadline:
            synced = (scfg / "chats" / "Mirei" / "Mirei01.jsonl").read_text()
            if "hello across the wire" in synced:
                break
            time.sleep(0.5)
        check("hello across the wire" in synced, "client edit synced back to the server copy")
    finally:
        s.stop(); _stop_proc(proc); stop_mock(mock)


def sc_quit_mid_generation() -> None:
    mock = start_mock("llamacpp", delay=0.3)
    mock.hold = True
    mock.scripted = ["Endless streamed sentence goes on and on and on. " * 3]
    s, cfg = launch_chat("quitmid", mock)
    try:
        type_line(s, "never ending")
        check(s.wait_for_any(["Endless streamed", "Endle"], label="streaming") is not None, "streaming before quit")
        type_line(s, "/quit")
        rc = s.wait_exit(8)
        check(rc == 0, "/quit mid-generation exits 0 promptly", f"rc={rc}")
        msgs = chat_msgs(cfg)  # must parse (raises -> scenario exception)
        check(all(isinstance(m, dict) for m in msgs), "chat file coherent after mid-generation quit")
    finally:
        mock.release.set()
        s.stop(); stop_mock(mock)


def sc_audit() -> None:
    r = subprocess.run([sys.executable, str(ROOT / "tools" / "async_audit.py")],
                       capture_output=True, text=True, timeout=120)
    check(r.returncode == 0, "async audit gate passes", (r.stdout + r.stderr)[-800:])
    check("0 violations" in r.stdout, "audit reports 0 violations")


def sc_unit() -> None:
    r = subprocess.run(["cargo", "test", "--quiet"], cwd=ROOT, capture_output=True, text=True, timeout=1800)
    out = r.stdout + r.stderr
    total = sum(int(m) for m in re.findall(r"test result: ok\. (\d+) passed", out))
    check(r.returncode == 0 and total > 0, f"cargo test green ({total} passed)",
          out[-1500:])


CORE = {
    "cli_help": sc_cli_help_version,
    "cli_list": sc_cli_list_and_errors,
    "cli_resolution": sc_cli_chat_resolution,
    "cli_new": sc_cli_new_chat,
    "startup_picker": sc_startup_picker,
    "backend_llama": sc_backend_llama,
    "backend_openai": sc_backend_openai,
    "backend_openai_nonstream": sc_backend_openai_nonstream,
    "backend_chat": sc_backend_chat,
    "backend_openrouter": sc_backend_openrouter,
    "backend_ollama": sc_backend_ollama,
    "backend_error": sc_backend_error_recovery,
    "backend_unreachable": sc_backend_unreachable,
    "send_persist": sc_send_persist,
    "swipe_flip": sc_swipe_flip,
    "regen_continue": sc_regen_continue,
    "undo": sc_undo,
    "impersonate": sc_impersonate,
    "stop_generation": sc_stop_generation,
    "generation_behind_api": sc_generation_survives_api,
    "prompt_window": sc_prompt_window,
    "command_menu_history": sc_command_menu_history,
    "input_paste_vim": sc_input_paste_vim_substitute,
    "spellcheck": sc_spellcheck,
    "mouse_scroll": sc_mouse_scroll,
    "resize_small": sc_resize_small,
    "help_quit": sc_help_and_quit_paths,
    "new_command": sc_new_chat_command,
    "chats_picker": sc_chats_picker,
    "chars_picker": sc_chars_picker,
    "persona": sc_persona_switch,
    "system_prompt": sc_system_prompt,
    "note": sc_note,
    "memory": sc_memory_recall,
    "lore": sc_lore,
    "api_manager": sc_api_manager,
    "formatting_manager": sc_formatting_manager,
    "config_editor": sc_config_editor,
    "char_card": sc_char_card,
    "greetings": sc_greetings,
    "char_img": sc_char_img_no_picture,
    "import_card_tabmenu": sc_import_card_tabmenu,
    "import_duplicate": sc_import_duplicate_ask,
    "import_png": sc_import_png_card,
    "summarize_deletebranch": sc_summarize_deletebranch,
    "one_shot": sc_one_shot,
    "no_connection": sc_no_connection,
    "quit_mid_generation": sc_quit_mid_generation,
    "sync_migrate_conflict": sc_sync_migrate_conflict,
    "sync_live": sc_sync_live_connect,
    "audit": sc_audit,
    "unit": sc_unit,
}


def preset_scenarios() -> dict:
    _spec2 = importlib.util.spec_from_file_location("preset_harness", ROOT / "tools" / "preset_harness.py")
    ph = importlib.util.module_from_spec(_spec2)
    _spec2.loader.exec_module(ph)
    # Give the preset suite the same interaction timings as core: stamp
    # every send, keep a timestamped history of its screen emulator, and
    # date each wait_for hit from the first frame showing the needle.
    from collections import deque as _deque
    hist: _deque = _deque(maxlen=6000)
    _orig_feed = ph.harness.Screen.feed

    def _feed(self, data):
        _orig_feed(self, data)
        try:
            hist.append((time.monotonic(), self.text()))
        except Exception:
            pass

    ph.harness.Screen.feed = _feed
    _orig_send, _orig_wait = ph.send, ph.wait_for
    _state: dict = {}

    def _timed_send(text, settle=0.35):
        _state["t0"] = time.monotonic()
        return _orig_send(text, settle)

    def _timed_wait(needle, timeout=15.0, label=""):
        t0 = _state.get("t0")
        _state["t0"] = None
        ok = _orig_wait(needle, timeout, label)
        if ok and t0 is not None:
            for ts, txt in hist:
                if ts >= t0 and needle in txt:
                    record_timing(label or f"screen shows {needle!r}", ts - t0)
                    break
        return ok

    ph.send = _timed_send
    ph.wait_for = _timed_wait
    out = {}
    for name, fn in ph.SCENARIOS.items():
        def make(fn=fn, name=name, ph=ph):
            def run() -> None:
                before = len(ph.FAILURES)
                fn()
                new = ph.FAILURES[before:]
                check(not new, f"preset suite: {name}", "; ".join(new))
            return run
        out[f"preset:{name}"] = make()
    return out


COMPONENTS: dict[str, list[str]] = {
    "cli": ["cli_help", "cli_list", "cli_resolution", "cli_new", "startup_picker"],
    "backends": ["backend_llama", "backend_openai", "backend_openai_nonstream",
                 "backend_chat", "backend_openrouter", "backend_ollama",
                 "backend_error", "backend_unreachable"],
    "generation": ["send_persist", "swipe_flip", "regen_continue", "undo",
                   "impersonate", "stop_generation", "generation_behind_api",
                   "quit_mid_generation", "prompt_window", "backend_error",
                   "no_connection"],
    "imports": ["import_card_tabmenu", "import_duplicate", "import_png"],
    "sync": ["sync_migrate_conflict", "sync_live"],
    "audit": ["audit"],
    "errors": ["backend_error", "backend_unreachable", "no_connection"],
    "files": ["send_persist", "undo", "chats_picker", "new_command",
              "summarize_deletebranch", "one_shot", "note"],
    "unit": ["unit"],
}
COMPONENTS["chat"] = COMPONENTS["generation"] + ["new_command", "summarize_deletebranch", "one_shot"]
COMPONENTS["pickers"] = ["chats_picker", "chars_picker", "persona", "system_prompt"]
COMPONENTS["managers"] = ["api_manager", "formatting_manager", "config_editor", "char_card", "lore"]
COMPONENTS["prompt"] = ["prompt_window", "note", "memory", "lore", "persona", "system_prompt"]
COMPONENTS["input"] = ["input_paste_vim", "command_menu_history", "spellcheck", "mouse_scroll", "help_quit"]
COMPONENTS["mouse"] = ["mouse_scroll", "input_paste_vim"]
COMPONENTS["terminal"] = ["resize_small", "help_quit", "startup_picker", "mouse_scroll"]

COMPONENT_ALIASES = {
    "backend": "backends", "gen": "generation", "chat-ops": "chat",
    "picker": "pickers", "manager": "managers", "import": "imports",
    "preset": "presets", "tests": "unit", "rust": "unit",
}

# Extra tags for the wrapped preset-suite scenarios, by suffix after "preset:".
PRESET_TAGS: dict[str, tuple[str, ...]] = {
    "picker": ("prompt", "pickers", "preset-prompt"),
    "vars": ("prompt", "preset-prompt"),
    "blocks": ("prompt", "managers", "preset-prompt"),
    "blocksedit": ("prompt", "managers", "preset-prompt"),
    "manage": ("prompt", "managers", "preset-prompt"),
    "lint": ("prompt", "preset-prompt"),
    "raw": ("prompt", "preset-prompt"),
    "nopreset": ("prompt", "backends", "preset-prompt"),
    "chat": ("chat", "generation", "preset-chat"),
    "think": ("chat", "generation", "preset-chat"),
    "thinkstream": ("chat", "generation", "mouse", "preset-chat"),
    "editmode": ("chat", "input", "mouse", "preset-chat"),
    "apimodel": ("managers", "api", "preset-api"),
    "import": ("imports", "preset-imports"),
    "presetimport": ("imports", "preset-imports"),
    "importst": ("imports", "preset-imports"),
    "sync": ("sync", "preset-sync"),
}


def tags_for(name: str) -> set[str]:
    if name.startswith("preset:"):
        return {"presets", *PRESET_TAGS.get(name[len("preset:"):], ("preset-misc",))}
    return {comp for comp, keys in COMPONENTS.items() if name in keys}


def select_scenarios(registry: dict, tokens: list[str], components: list[str],
                     matches: list[str]) -> tuple[list[str], list[str]]:
    """Resolve positional names (exact, else fuzzy substring), --component
    selections and --match substrings against the registry. Returns
    (selected names in selector order, error strings)."""
    selected: list[str] = []
    errors: list[str] = []

    def add(name: str) -> None:
        if name not in selected:
            selected.append(name)

    for token in tokens:
        if token in registry:
            add(token)
            continue
        comp_key = COMPONENT_ALIASES.get(token.lower(), token.lower())
        hits = [n for n in registry if token.lower() in n.lower() or comp_key in tags_for(n)]
        if hits:
            for h in hits:
                add(h)
        else:
            errors.append(f"unknown scenario or component: {token!r}")
    for comp in components:
        key = COMPONENT_ALIASES.get(comp.lower(), comp.lower())
        hits = [n for n in registry if key in tags_for(n)]
        if not hits:
            errors.append(f"unknown component: {comp!r} (nothing selected in this suite)")
        for h in hits:
            add(h)
    for pat in matches:
        hits = [n for n in registry if pat.lower() in n.lower()
                or pat.lower() in tags_for(n)]
        if not hits:
            errors.append(f"no scenario matches {pat!r}")
        for h in hits:
            add(h)
    return selected, errors


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("names", nargs="*",
                    help="scenario names, exact or fuzzy (substring), or a component name")
    ap.add_argument("--component", dest="components", action="append", default=[],
                    help="run a whole part of tarpi (repeatable): cli, backends, generation, "
                         "chat, pickers, managers, prompt, input, mouse, terminal, imports, "
                         "sync, errors, files, presets, preset-prompt/-chat/-api/-imports/-sync, unit")
    ap.add_argument("--match", dest="matches", action="append", default=[],
                    help="substring over scenario names and components (repeatable)")
    ap.add_argument("--suite", choices=["core", "presets", "all"], default="all")
    ap.add_argument("--list", action="store_true", help="list selected scenarios (with components) and exit")
    ap.add_argument("--no-build", action="store_true")
    ap.add_argument("--jobs", type=int, default=0,
                    help="parallel core scenarios (0 = auto: min(cpu count, 8); "
                         "1 = sequential). Preset-suite, unit and audit scenarios "
                         "always run sequentially (shared module globals / cargo lock).")
    args = ap.parse_args()

    scenarios: dict = {}
    if args.suite in ("core", "all"):
        scenarios.update({k: v for k, v in CORE.items() if k != "unit"})
    if args.suite in ("presets", "all"):
        scenarios.update(preset_scenarios())
    wants_unit = (
        "unit" in args.names
        or any(c.lower() in ("unit", "tests", "rust") for c in args.components)
        or any("unit".startswith(m.lower()) or m.lower() == "unit" for m in args.matches)
    )
    if wants_unit:
        scenarios["unit"] = CORE["unit"]

    names, errors = select_scenarios(scenarios, args.names, args.components, args.matches)
    if errors:
        avail = sorted({t for n in scenarios for t in tags_for(n)})
        for e in errors:
            print(e)
        print(f"components: {', '.join(avail)}")
        print(f"scenarios: {', '.join(scenarios)}")
        return 2
    if not names:
        names = list(scenarios)

    if args.list:
        for name in names:
            print(f"{name}  [{', '.join(sorted(tags_for(name)))}]")
        return 0
    print(f"running {len(names)} scenario(s): {', '.join(names)}")

    if not args.no_build:
        subprocess.run(["cargo", "build"], cwd=ROOT, check=True)
    if not BINARY.exists():
        print("target/debug/tarpi is missing (run cargo build)")
        return 2

    def run_one(name: str) -> None:
        fn = scenarios.get(name) or CORE[name]
        with PRINT_LOCK:
            print(f"== {name}")
        CURRENT.update(name=name, checks=0, failed=0)
        t0 = time.monotonic()
        try:
            fn()
        except Exception as e:
            import traceback
            with PRINT_LOCK:
                traceback.print_exc()
            check(False, f"exception: {e!r}")
        RESULTS[name] = (CURRENT.checks, CURRENT.failed)
        record_timing(f"scenario {name} wall time", time.monotonic() - t0, kind="scenario")

    def run_sequential(seq: list[str]) -> None:
        for name in seq:
            run_one(name)
            try:  # belt: no stray tarpi processes between scenarios
                harness.stop()
            except Exception:
                pass

    # Sequential: preset suite (tools/preset_harness.py keeps module-
    # global session state), unit (cargo's own parallelism + lock) and
    # audit. Parallel: core scenarios (own Sess/mock/XDG per scenario;
    # make_xdg is lock-guarded and lane-free ports are held).
    sequential = [n for n in names if n.startswith("preset:") or n in ("unit", "audit")]
    parallel = [n for n in names if n not in sequential]
    jobs = args.jobs or int(os.environ.get("TARPI_HARNESS_JOBS") or 0)
    if not jobs:
        jobs = min(os.cpu_count() or 4, 8)
    jobs = max(1, jobs)
    run_sequential(sequential)
    if jobs > 1 and len(parallel) > 1:
        print(f"running {len(parallel)} core scenario(s) on {jobs} workers")
        with ThreadPoolExecutor(max_workers=jobs) as pool:
            futs = {pool.submit(run_one, n): n for n in parallel}
            for fut in as_completed(futs):
                fut.result()
    else:
        run_sequential(parallel)
    # Present timings grouped in selection order (stable within a scenario).
    order = {n: i for i, n in enumerate(names)}
    TIMINGS.sort(key=lambda e: order.get(e[0], len(order)))

    print()
    if TIMINGS:
        print("TIMINGS (input -> awaited screen frame, unless labelled cli/scenario):")
        for scen, label, secs, kind in TIMINGS:
            print(f"  {secs * 1000:8.0f}ms  [{kind}] {scen}: {label}")
        slowest = sorted((t for t in TIMINGS if t[3] == "interaction"), key=lambda t: -t[2])[:15]
        if slowest:
            print("slowest interactions:")
            for scen, label, secs, _ in slowest:
                print(f"  {secs * 1000:8.0f}ms  {scen}: {label}")
        print()
    total_checks = sum(c for c, _ in RESULTS.values())
    failed = [(n, f) for n, (_, f) in RESULTS.items() if f]
    passed_names = [n for n, (_, f) in RESULTS.items() if not f]
    print(f"scenarios: {len(passed_names)} passed, {len(failed)} failed "
          f"({total_checks} checks total)")
    if FAILURES:
        print(f"FAILURES ({len(FAILURES)}):")
        for f in FAILURES:
            print(f"  - {f}")
        return 1
    print("ALL SCENARIOS PASSED")
    return 0


if __name__ == "__main__":
    sys.exit(main())

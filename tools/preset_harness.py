#!/usr/bin/env python3
"""Live harness for RP presets: drives the real tarpi binary on a pty
(reusing tools/harness.py's terminal emulator) against mock backends, and
asserts on the screen, the captured request bodies and the files.

    tools/preset_harness.py            # all scenarios
    tools/preset_harness.py vars       # one scenario by name

Scenarios: import, picker (activate + prompt + samplers + display),
vars (variable toggle reaches the prompt), blocks (manager + filter +
toggle persists), chat (reasoning store + impersonate), think (text
<think> extraction), importst, sync, nopreset, lint.

Exits non-zero if any scenario fails. Needs Python + Pillow (via
harness.py) and a built binary (it runs `cargo build` first).
"""

from __future__ import annotations

import importlib.util
import json
import os
import re
import shutil
import subprocess
import sys
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
_spec = importlib.util.spec_from_file_location("harness", ROOT / "tools" / "harness.py")
harness = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(harness)

BINARY = ROOT / "target" / "debug" / "tarpi"
VOYAGE_FILE = Path.home() / "Downloads" / "Voyage-Universal-v6.0.2.json"

FAILURES: list[str] = []


def check(cond: bool, label: str, extra: str = "") -> None:
    status = "ok  " if cond else "FAIL"
    print(f"  [{status}] {label}" + (f" -- {extra}" if extra and not cond else ""))
    if not cond:
        FAILURES.append(label)


def screen_text() -> str:
    with harness.LOCK:
        return harness.SCREEN.text()


def wait_for(needle: str, timeout: float = 15.0, label: str = "") -> bool:
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if needle in screen_text():
            return True
        time.sleep(0.15)
    print(f"  [FAIL] timed out waiting for {label or needle!r}")
    print("  screen:\n" + "\n".join("    " + l for l in screen_text().splitlines()[-25:]))
    FAILURES.append(f"timeout: {label or needle}")
    return False


def send(text: str, settle: float = 0.35) -> None:
    harness.send(text)
    time.sleep(settle)


def type_line(text: str) -> None:
    send(text)
    send("\r", 0.6)


def fresh_xdg(tag: str) -> Path:
    xdg = ROOT / "target" / "harness" / f"preset-{tag}"
    harness.XDG = xdg
    harness.write_fixture()
    return xdg / "tarpi"


def env_for(xdg_root: Path) -> dict:
    env = dict(os.environ)
    env["XDG_CONFIG_HOME"] = str(xdg_root)
    return env


def run_tarpi(args: list[str], xdg_root: Path, timeout: float = 30) -> subprocess.CompletedProcess:
    return subprocess.run(
        [str(BINARY), *args],
        cwd=ROOT,
        env=env_for(xdg_root),
        capture_output=True,
        text=True,
        timeout=timeout,
    )


# --------------------------------------------------------------------- mocks


def chunked(text: str, n: int = 7) -> list[str]:
    return [text[i : i + n] for i in range(0, len(text), n)] or [""]


class LlamaMock(BaseHTTPRequestHandler):
    def log_message(self, *a):  # quiet
        pass

    def do_GET(self):
        self._send_json(200, {"model_alias": "mock-llama", "default_generation_settings": {"n_ctx": 32768}})

    def do_POST(self):
        body = self._read_json()
        if self.path == "/tokenize":
            self._send_json(200, {"tokens": [1, 2, 3, 4, 5, 6, 7, 8, 9, 10]})
            return
        if self.path != "/completion":
            self._send_json(404, {"error": "nope"})
            return
        self.server.last_body = body
        reply = self.server.scripted.pop(0) if self.server.scripted else "Mock reply."
        if body.get("stream"):
            self.send_response(200)
            self.send_header("Content-Type", "text/event-stream")
            self.end_headers()
            for piece in chunked(reply):
                line = json.dumps({"content": piece, "stop": False})
                self.wfile.write(f"data: {line}\n\n".encode())
                self.wfile.flush()
                time.sleep(0.01)
            self.wfile.write(b'data: {"content":"","stop":true}\n\n')
            self.wfile.flush()
        else:
            self._send_json(200, {"content": reply, "stop": True})

    def _read_json(self):
        n = int(self.headers.get("Content-Length") or 0)
        raw = self.rfile.read(n) if n else b"{}"
        try:
            return json.loads(raw)
        except Exception:
            return {}

    def _send_json(self, code, obj):
        data = json.dumps(obj).encode()
        self.send_response(code)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)


class ChatMock(BaseHTTPRequestHandler):
    def log_message(self, *a):
        pass

    def do_GET(self):
        self._send_json(200, {"data": [
            {"id": "mock-model", "max_model_len": 131072},
            {"id": "alpha-7b", "context_length": 8192},
            {"id": "beta-chat", "max_model_len": 32768, "reasoning_efforts": ["low", "medium", "high"]},
            {"id": "gamma"},
        ]})

    def do_POST(self):
        n = int(self.headers.get("Content-Length") or 0)
        try:
            body = json.loads(self.rfile.read(n) if n else b"{}")
        except Exception:
            body = {}
        if self.path != "/v1/chat/completions":
            self._send_json(404, {"error": "nope"})
            return
        self.server.last_body = body
        reply = self.server.scripted.pop(0) if self.server.scripted else "Mock chat reply."
        reason = self.server.scripted_reason.pop(0) if self.server.scripted_reason else ""
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.end_headers()
        delay = getattr(self.server, "delay", 0.01)
        for piece in chunked(reason, 5):
            line = json.dumps({"choices": [{"delta": {"reasoning_content": piece}, "finish_reason": None}]})
            self.wfile.write(f"data: {line}\n\n".encode())
            self.wfile.flush()
            time.sleep(delay)
        for piece in chunked(reply):
            line = json.dumps({"choices": [{"delta": {"content": piece}, "finish_reason": None}]})
            self.wfile.write(f"data: {line}\n\n".encode())
            self.wfile.flush()
            time.sleep(delay)
        self.wfile.write(b'data: {"choices":[{"delta":{},"finish_reason":"stop"}]}\n\n')
        self.wfile.write(b'data: {"choices":[],"usage":{"prompt_tokens":10,"completion_tokens":5}}\n\n')
        self.wfile.write(b"data: [DONE]\n\n")
        self.wfile.flush()

    def _send_json(self, code, obj):
        data = json.dumps(obj).encode()
        self.send_response(code)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)


def start_mock(cls) -> ThreadingHTTPServer:
    srv = ThreadingHTTPServer(("127.0.0.1", 0), cls)
    srv.scripted = []
    srv.last_body = {}
    threading.Thread(target=srv.serve_forever, daemon=True).start()
    return srv


MINI_PRESET = {
    "name": "MiniVoyage",
    "impersonation_prompt": "[Write your next reply from the point of view of {{user}}.]",
    "show_thoughts": True,
    "prompts": [
        {"identifier": "vars", "name": "Variables", "role": "system",
         "content": "{{ .setting_scene = 0 }}", "marker": False},
        {"identifier": "main", "name": "Main Prompt", "role": "system", "content": "", "system_prompt": True, "marker": True},
        {"identifier": "charDescription", "name": "Char Description", "marker": True},
        {"identifier": "chatHistory", "name": "Chat History", "marker": True},
        {"identifier": "jailbreak", "name": "Post-History Instructions", "role": "system", "content": "", "marker": True},
    ],
    "prompt_order": [
        {"character_id": 100001, "order": [
            {"identifier": "vars", "enabled": True},
            {"identifier": "main", "enabled": True},
            {"identifier": "charDescription", "enabled": True},
            {"identifier": "chatHistory", "enabled": True},
            {"identifier": "jailbreak", "enabled": True},
        ]}
    ],
    "extensions": {"regex_scripts": []},
}


def write_api_yaml(cfg: Path, kind: str, port: int) -> None:
    if kind == "llamacpp":
        body = (
            "active: local\nconnections:\n  - name: local\n    kind: llamacpp\n"
            f"    url: http://127.0.0.1:{port}\n    api_key: ''\n    params: {{}}\n"
        )
    else:
        body = (
            "active: chatmock\nconnections:\n  - name: chatmock\n    kind: chat\n"
            f"    url: http://127.0.0.1:{port}\n    api_key: sk-mock\n"
            "    params:\n      model: mock-model\n"
        )
    (cfg / "api.yaml").write_text(body)


def seed_voyage(cfg: Path) -> None:
    # The CLI import is gone: seed the imported file directly (its slug
    # id, as /preset-import would save it). The Voyage file carries no
    # `name` of its own: import takes it from the file stem, so do the same.
    (cfg / "presets").mkdir(parents=True, exist_ok=True)
    data = json.loads(VOYAGE_FILE.read_text())
    if not data.get("name"):
        data["name"] = VOYAGE_FILE.stem
    (cfg / "presets" / "voyage-universal-v6-0-2.json").write_text(json.dumps(data))


def write_mini_preset(cfg: Path, active: bool) -> None:
    (cfg / "presets").mkdir(parents=True, exist_ok=True)
    (cfg / "presets" / "mini.json").write_text(json.dumps(MINI_PRESET, indent=1))
    if active:
        (cfg / "presets" / "active").write_text("mini\n")


def launch(tag: str, kind: str, port: int, preset_setup, size=(100, 30)):
    cfg = fresh_xdg(tag)
    write_api_yaml(cfg, kind, port)
    if preset_setup:
        preset_setup(cfg)
    harness.launch(BINARY, size, "Mirei01", 1.2)
    return cfg


def stop() -> None:
    harness.stop()
    time.sleep(0.3)


def chat_lines(cfg: Path) -> list[dict]:
    path = cfg / "chats" / "Mirei" / "Mirei01.jsonl"
    return [json.loads(l) for l in path.read_text().splitlines() if l.strip()]


# ------------------------------------------------------------------ scenarios


def sc_import() -> None:
    print("== import (real Voyage file, /preset-import)")
    if not VOYAGE_FILE.exists():
        check(False, "voyage file exists", str(VOYAGE_FILE))
        return
    mock = start_mock(LlamaMock)

    def setup(cfg: Path) -> None:
        pass

    cfg = launch("import", "llamacpp", mock.server_address[1], setup)
    try:
        type_line(f"/preset-import {VOYAGE_FILE}")
        check(wait_for("preset added:", label="import added"), "added with stem name")
        saved = cfg / "presets" / "voyage-universal-v6-0-2.json"
        check(saved.exists(), "preset file saved")
        if saved.exists():
            data = json.loads(saved.read_text())
            check(len(data["prompts"]) == 87, "87 blocks preserved", str(len(data.get("prompts", []))))
            check(data["temperature"] == 1 and data["openai_max_tokens"] == 16384, "samplers preserved")
            check(len(data["extensions"]["regex_scripts"]) == 7, "7 regex scripts preserved")
        type_line(f"/preset-import {VOYAGE_FILE}")
        check(wait_for("skipped", label="import skipped"), "second import skipped (dedup)")
        check(not (cfg / "presets" / "active").exists(), "import does not activate")
    finally:
        stop()
        mock.shutdown()


TRACKER_REPLY = (
    "<!--\n**scene**:\n* region: Vale\n* location: The Inn\n* date: Day 1\n"
    "* time: Night\n* weather: Rain\n* npcs: Mirei\n-->\n"
    "*She nods toward the door.* #7E8C54 \"Evening, traveler. Mind the rain.\""
)


def sc_picker() -> None:
    print("== picker (activate real Voyage, samplers, prompt, tracker display)")
    mock = start_mock(LlamaMock)

    def setup(cfg: Path) -> None:
        seed_voyage(cfg)
        # Shorten the seeded chat so the tracker card fits the screen.
        chat = cfg / "chats" / "Mirei" / "Mirei01.jsonl"
        lines = chat.read_text().splitlines()
        chat.write_text("\n".join(lines[:3]) + "\n")

    launch("picker", "llamacpp", mock.server_address[1], setup, size=(110, 48))
    try:
        type_line("/preset")
        check(wait_for("PRESETS", label="preset picker"), "picker opens")
        check(wait_for("Voyage-Universal", label="voyage row"), "voyage row listed")
        send("\x1b[B")  # down to the Voyage row
        send("\r", 0.8)
        check(wait_for("preset Voyage-Universal-v6.0.2 on", label="activation status"), "activation status")
        # Samplers landed on the connection.
        api_text = (fresh_xdg_probe("picker") / "api.yaml").read_text()
        check("preset_stamp: Voyage-Universal-v6.0.2" in api_text, "api.yaml stamped", api_text[:300])
        check("temperature: 1" in api_text, "temperature applied", "")
        check("n_predict: 16384" in api_text, "max tokens applied (cap raised)", "")
        # /prompt shows the preset suffix and evaluated rules, no residue.
        type_line("/prompt")
        check(wait_for("preset Voyage-Universal", label="prompt title"), "/prompt names the preset")
        send("\x1b", 0.5)
        # Send a message; mock answers with a tracker block + coloured dialogue.
        mock.scripted.append(TRACKER_REPLY)
        type_line("hello there")
        check(wait_for("Evening, traveler", label="reply lands"), "reply lands")
        time.sleep(0.8)
        prompt = mock.last_body.get("prompt", "")
        check("Rule: reply structure" in prompt, "voyage rules in wire prompt")
        check("{{" not in prompt, "no macro residue in wire prompt")
        i_rule = prompt.find("reply structure")
        i_msg = prompt.find("Boo: hello there")
        check(0 <= i_rule < i_msg, "rules precede the user message in the prompt")
        i_hist = prompt.find("Boo: hello there")
        check(prompt.find("internally recall") > i_hist, "recall block after history")
        # The tracker card is tall; scroll up line by line until it shows.
        for _ in range(80):
            if "Vale" in screen_text():
                break
            send("\x1b[A", 0.12)  # Up
        scr = screen_text()
        check("Vale" in scr, "tracker region rendered on screen", scr[:2000])
        check("ValeDay" not in scr and "Vale Day" in scr, "inline tracker fields are spaced, not glued")
        check("**scene**" not in scr and "<!--" not in scr, "raw tracker syntax hidden natively")
        check("#7E8C54" not in scr, "dialogue hex consumed by font transform")
        # Display transforms never rewrite the stored chat.
        msgs = chat_lines(fresh_xdg_probe("picker"))
        last = [m for m in msgs if not m.get("is_user")][-1]
        check("**scene**" in last.get("mes", "") and "#7E8C54" in last.get("mes", ""),
              "stored chat keeps the raw tracker text")
    finally:
        stop()
        mock.shutdown()


def fresh_xdg_probe(tag: str) -> Path:
    return ROOT / "target" / "harness" / f"preset-{tag}" / "tarpi"


def sc_vars() -> None:
    print("== vars (toggle reaches the prompt)")
    mock = start_mock(LlamaMock)

    def setup(cfg: Path) -> None:
        seed_voyage(cfg)
        (cfg / "presets" / "active").write_text("voyage-universal-v6-0-2\n")

    launch("vars", "llamacpp", mock.server_address[1], setup)
    try:
        type_line("/preset")
        wait_for("PRESETS", label="picker")
        send("e", 0.5)  # edit session, form page
        send("\t", 0.4)  # Tab: blocks page
        send("\t", 0.4)  # Tab: variables page
        check(wait_for("setting_tracker_scene = 1", label="scene var on"), "scene tracker starts on")
        send("\x1b[B", 0.3)  # Down: setting_tracker_scene is the second variable
        send("\r", 0.6)  # flip it
        check(wait_for("setting_tracker_scene = 0", label="scene var off"), "scene tracker flipped off")
        send("q", 0.4)  # back to the form page
        send("\x1b", 0.35)  # Esc: INSERT -> NORMAL
        send("3", 0.4)  # digit in NORMAL switches to the variables page
        check(wait_for("setting_tracker_scene = 0", label="vars via digit"), "digit 3 in NORMAL switches pages")
        send("\x1b", 0.4)  # Esc: back to the form page
        send("\x1b", 0.5)  # Esc in NORMAL: cancel the form, back to the picker
        send("\x1b", 0.4)  # close the picker, back to the chat
        mock.scripted.append("A plain reply.")
        type_line("still there?")
        wait_for("A plain reply", label="reply after toggle")
        time.sleep(0.5)
        prompt = mock.last_body.get("prompt", "")
        check("Rule: output scene sheet" not in prompt, "scene-sheet rule gone from prompt")
        check("Rule: reply structure" in prompt, "other rules still present")
        data = json.loads((fresh_xdg_probe("vars") / "presets" / "voyage-universal-v6-0-2.json").read_text())
        opt = next(b for b in data["prompts"] if b["name"] == "⚙️ Option: Scene tracker")
        check("= 0" in opt["content"], "toggle persisted to the preset file", opt["content"])
    finally:
        stop()
        mock.shutdown()


def sc_blocks() -> None:
    print("== blocks (manager, filter, toggle persists)")
    mock = start_mock(LlamaMock)

    def setup(cfg: Path) -> None:
        seed_voyage(cfg)
        (cfg / "presets" / "active").write_text("voyage-universal-v6-0-2\n")

    launch("blocks", "llamacpp", mock.server_address[1], setup)
    try:
        type_line("/preset")
        wait_for("PRESETS", label="picker")
        send("e", 0.5)  # edit session, form page
        send("\t", 0.5)  # Tab: blocks page
        check(wait_for("2 BLOCKS", label="blocks screen"), "blocks screen opens")
        check(wait_for("Point of View", label="top blocks"), "top blocks listed")
        send("/", 0.3)
        send("reply structure", 0.4)
        check(wait_for("🌿Rule: reply structure", label="reply structure block"), "reply structure block reachable by filter")
        send("\r", 0.3)  # Enter leaves filter mode (text kept)
        send("/", 0.3)  # filter again...
        for _ in range(15):
            send("\x7f", 0.05)  # ...clear the old text...
        send("scene sheet", 0.4)  # ...and type the new filter
        scr = screen_text()
        check("output scene sheet" in scr, "filter narrows to scene blocks")
        check("adult content" not in scr.lower(), "filter hides unrelated blocks")
        send("\x1b", 0.3)  # leave filter mode
        send("k", 0.2)  # previous row (keeps within list)
        send(" ", 0.5)  # toggle selected block off/on
        send("q", 0.4)  # back to the form page
        send("\x1b", 0.35)
        send("\x1b", 0.5)  # cancel the form, back to the picker
        data = json.loads((fresh_xdg_probe("blocks") / "presets" / "voyage-universal-v6-0-2.json").read_text())
        group = next(g for g in data["prompt_order"] if g["character_id"] == 100001)
        by_id = {b["identifier"]: b["name"] for b in data["prompts"]}
        # Some single entry differs from the shipped all-enabled defaults:
        # at minimum the file is valid JSON with the group intact.
        check(len(group["order"]) == 83, "order intact after toggle", str(len(group["order"])))
        check("reply structure" in by_id.values().__str__(), "blocks still named")
        scene_id = next(b["identifier"] for b in data["prompts"] if b["name"] == "🌿Rule: output scene sheet")
        entry = next(e for e in group["order"] if e["identifier"] == scene_id)
        check(entry["enabled"] is False, "space toggled the selected block off and persisted", str(entry))
    finally:
        stop()
        mock.shutdown()


def sc_chat() -> None:
    print("== chat (reasoning store + impersonate)")
    mock = start_mock(ChatMock)
    mock.scripted = ["Hello from the chat mock."]
    mock.scripted_reason = ["pondering the rain"]

    def setup(cfg: Path) -> None:
        write_mini_preset(cfg, active=True)

    cfg = launch("chat", "chat", mock.server_address[1], setup)
    try:
        type_line("hi there")
        check(wait_for("Hello from the chat mock", label="chat reply"), "chat reply lands")
        check(wait_for("thinking", label="reasoning shown"), "reasoning shown dimmed")
        check("pondering the rain" not in screen_text(), "thinking starts collapsed (default)")
        # Click the thinking header to drop it open.
        for row_i, line in enumerate(screen_text().splitlines()):
            if "thinking" in line:
                send(f"\x1b[<0;3;{row_i + 1}M", 0.3)
                send(f"\x1b[<0;3;{row_i + 1}m", 0.5)
                break
        check(wait_for("pondering the rain", label="thinking expanded"), "clicking the header expands it")
        time.sleep(0.5)
        msgs = chat_lines(cfg)
        last_assistant = [m for m in msgs if not m.get("is_user")][-1]
        check("pondering the rain" in str(last_assistant.get("extra", {}).get("reasoning", "")),
              "reasoning stored on the message", str(last_assistant.get("extra")))
        check(last_assistant.get("mes") == "Hello from the chat mock.", "reply text clean", last_assistant.get("mes", ""))
        # Impersonate: reply goes to the input box, chat unchanged.
        before = len(chat_lines(cfg))
        mock.scripted.append("I should definitely answer that.")
        mock.scripted_reason.append("")
        type_line("/impersonate")
        check(wait_for("I should definitely answer that", label="impersonation arrives"), "impersonation arrives in the box")
        time.sleep(0.6)
        check(len(chat_lines(cfg)) == before, "chat file untouched by impersonate")
        check("I should definitely answer that" in screen_text(), "impersonation visible on screen")
        # The wire prompt ended with the user-role impersonation message.
        sent = mock.last_body.get("messages", [])
        check(sent and sent[-1]["role"] == "user" and "point of view of Boo" in sent[-1]["content"],
              "impersonation prompt sent as final user message", str(sent[-1:] )[:300])
    finally:
        stop()
        mock.shutdown()


def sc_think() -> None:
    print("== think (text <think> extraction)")
    mock = start_mock(LlamaMock)
    mock.scripted = ["<think>secret plan</think>Visible answer here."]

    def setup(cfg: Path) -> None:
        write_mini_preset(cfg, active=True)

    cfg = launch("think", "llamacpp", mock.server_address[1], setup)
    try:
        type_line("hi")
        check(wait_for("Visible answer here", label="visible reply"), "visible reply shown")
        time.sleep(0.6)
        msgs = chat_lines(cfg)
        last = [m for m in msgs if not m.get("is_user")][-1]
        check(last.get("mes") == "Visible answer here.", "think stripped from saved text", last.get("mes", ""))
        check("secret plan" in str(last.get("extra", {}).get("reasoning", "")), "reasoning stored", str(last.get("extra")))
    finally:
        stop()
        mock.shutdown()


class StMock(BaseHTTPRequestHandler):
    preset = None

    def log_message(self, *a):
        pass

    def do_GET(self):
        if self.path == "/csrf-token":
            self._json(200, {"token": "test-token"})
        elif self.path == "/api/presets/openai":
            self._json(200, ["VoyageMini"])
        elif self.path == "/api/presets/openai/VoyageMini":
            self._json(200, self.preset)
        else:
            self._json(404, {})

    def do_POST(self):
        n = int(self.headers.get("Content-Length") or 0)
        if n:
            self.rfile.read(n)
        if self.path == "/api/settings/get":
            settings = {
                "oai_settings": self.preset,
                "preset_settings_openai": "VoyageMini",
                "power_user": {},
            }
            self._json(200, {"settings": json.dumps(settings), "sysprompt": []})
        elif self.path == "/api/characters/all":
            self._json(200, [])
        elif self.path == "/api/characters/chats":
            self._json(200, {})
        else:
            self._json(404, {})

    def _json(self, code, obj):
        data = json.dumps(obj).encode()
        self.send_response(code)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)


def sc_importst() -> None:
    print("== importst (live mock ST server)")
    StMock.preset = json.loads(json.dumps(MINI_PRESET))
    srv = ThreadingHTTPServer(("127.0.0.1", 0), StMock)
    threading.Thread(target=srv.serve_forever, daemon=True).start()
    try:
        port = srv.server_address[1]
        xdg = ROOT / "target" / "harness" / "preset-importst"
        shutil.rmtree(xdg, ignore_errors=True)
        xdg.mkdir(parents=True)
        r = run_tarpi(["import-st", f"http://127.0.0.1:{port}"], xdg, timeout=60)
        check(r.returncode == 0, "import-st exits 0", (r.stderr or "")[-400:] + r.stdout[-400:])
        check("RP presets: 1 added" in r.stdout, "preset counted as added", r.stdout[-500:])
        check((xdg / "tarpi" / "presets" / "voyagemini.json").exists(), "preset file written")
    finally:
        srv.shutdown()


def sc_sync() -> None:
    print("== sync (serve -> connect --migrate)")
    # Server fixture in its own XDG.
    server_xdg = ROOT / "target" / "harness" / "preset-sync-server"
    harness.XDG = server_xdg
    shutil.rmtree(server_xdg, ignore_errors=True)
    harness.write_fixture()
    scfg = server_xdg / "tarpi"
    (scfg / "config.yaml").write_text(
        "sync:\n  items: [chat, api, system, config, preset]\n  serve_trust_all: true\n"
    )
    write_mini_preset(scfg, active=True)
    port = 17878
    env = env_for(server_xdg)
    proc = subprocess.Popen(
        [str(BINARY), "serve", "--port", str(port)],
        cwd=ROOT, env=env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True,
    )
    try:
        token = None
        deadline = time.time() + 20
        while time.time() < deadline and token is None:
            line = proc.stdout.readline()
            if not line:
                break
            m = re.search(r"token\s+([0-9a-f]{16,})", line.strip())
            if m:
                token = m.group(1)
            elif "[no token]" in line:
                token = ""
        check(token is not None, "serve printed its token", token or "none")
        client_xdg = ROOT / "target" / "harness" / "preset-sync-client"
        shutil.rmtree(client_xdg, ignore_errors=True)
        (client_xdg / "tarpi").mkdir(parents=True)
        (client_xdg / "tarpi" / "config.yaml").write_text(
            f"sync:\n  serve_url: 127.0.0.1:{port}\n  serve_trust_all: true\n"
        )
        r = run_tarpi(["connect", "--migrate"], client_xdg, timeout=60)
        check(r.returncode == 0, "connect --migrate exits 0", (r.stdout + r.stderr)[-400:])
        check((client_xdg / "tarpi" / "presets" / "mini.json").exists(), "preset file migrated")
        check(not (client_xdg / "tarpi" / "presets" / "active").exists(), "active pointer NOT synced")
    finally:
        proc.terminate()
        try:
            proc.wait(timeout=5)
        except subprocess.TimeoutExpired:
            proc.kill()


def sc_nopreset() -> None:
    print("== nopreset (classic prompt regression)")
    mock = start_mock(LlamaMock)
    mock.scripted = ["Classic reply."]
    launch("nopreset", "llamacpp", mock.server_address[1], None)
    try:
        type_line("hello there")
        check(wait_for("Classic reply", label="classic reply"), "classic reply lands")
        prompt = mock.last_body.get("prompt", "")
        check("late-night noodle stall" in prompt, "story string used")
        check("Voyage" not in prompt and "reply structure" not in prompt, "no preset leakage")
    finally:
        stop()
        mock.shutdown()


def sc_lint() -> None:
    print("== lint (screen shows notes)")
    mock = start_mock(LlamaMock)

    def setup(cfg: Path) -> None:
        seed_voyage(cfg)
        (cfg / "presets" / "active").write_text("voyage-universal-v6-0-2\n")

    launch("lint", "llamacpp", mock.server_address[1], setup)
    try:
        type_line("/preset")
        wait_for("PRESETS", label="picker")
        send("e", 0.5)  # edit session, form page
        send("\t\t\t", 0.8)  # Tab x3: lint page
        check(wait_for("4 LINT", label="lint screen"), "lint screen opens")
        check(wait_for("media inlining", label="media note"), "deferred-feature lint note shown")
    finally:
        stop()
        mock.shutdown()



def sc_manage() -> None:
    print("== manage (picker delete-refusal, form save/validate, none preset, import command, delete)")
    mock = start_mock(LlamaMock)

    def setup(cfg: Path) -> None:
        write_mini_preset(cfg, active=True)

    cfg = launch("manage", "llamacpp", mock.server_address[1], setup)
    try:
        type_line("/preset")
        wait_for("PRESETS", label="picker")
        # Deleting the active preset is refused (after the y confirmation).
        send("d", 0.5)
        check(wait_for("Delete 'MiniVoyage'? y = yes", label="delete confirm"), "delete asks first")
        send("y", 0.5)
        check(wait_for("in use", label="delete refused"), "deleting active preset refused with note")
        # Form: clear the name, save is refused and the editor stays open.
        send("e", 0.6)
        check(wait_for("Apply samplers on activation", label="preset form"), "preset form opens")
        send(harness.key("Ctrl+E"), 0.3)  # cursor opens at 0; go to the end first
        for _ in range(12):
            send("\x7f", 0.08)
        send(harness.key("Ctrl+S"), 0.6)
        check(wait_for("give the preset a name", label="name validation"), "empty name refused, editor stays open")
        send("MiniVoyage", 0.4)
        for _ in range(8):  # name -> ... -> continue_postfix
            send("\x1b[B", 0.12)
        send(">>>", 0.3)
        send(harness.key("Ctrl+S"), 0.7)
        data = json.loads((cfg / "presets" / "mini.json").read_text())
        check(data.get("continue_postfix") == ">>>", "form save persisted continue_postfix", str(data.get("continue_postfix")))
        send("\x1b", 0.4)  # Esc: INSERT -> NORMAL
        send("\x1b", 0.6)  # Esc again: cancel to the picker
        check(wait_for("PRESETS", label="back to picker"), "form closes back to picker")
        # Activate "none".
        send("\x1b[A", 0.3)  # up to the none row
        send("\r", 0.7)
        check(wait_for("preset none on", label="none activated"), "none row activates the built-in preset")
        check((cfg / "presets" / "active").read_text().strip() == "none", "active pointer is the built-in none")
        # Re-import the same file with /preset-import -> skipped as identical.
        type_line("/preset")
        wait_for("PRESETS", label="picker for import")
        send("\x1b", 0.4)  # close the picker before typing the command
        type_line(f"/preset-import {cfg / 'presets' / 'mini.json'}")
        check(wait_for("skipped", label="import skipped"), "import command dedups")
        # Delete the (now inactive) preset for good.
        type_line("/preset")
        wait_for("PRESETS", label="picker again")
        send("\x1b[B", 0.3)  # down to the MiniVoyage row
        send("d", 0.4)
        send("y", 0.7)
        # The row is gone at once; the name may linger in the status line
        # (10s lifetime), so poll for it to clear.
        deadline = time.time() + 15
        while time.time() < deadline and "MiniVoyage" in screen_text():
            time.sleep(0.5)
        check("MiniVoyage" not in screen_text(), "deleted preset leaves the picker")
        check(not (cfg / "presets" / "mini.json").exists(), "preset file deleted")
    finally:
        stop()
        mock.shutdown()


def sc_blocksedit() -> None:
    print("== blocksedit (edit, add, reorder, delete a block)")
    mock = start_mock(LlamaMock)

    def setup(cfg: Path) -> None:
        write_mini_preset(cfg, active=True)

    cfg = launch("blocksedit", "llamacpp", mock.server_address[1], setup)
    try:
        type_line("/preset")
        wait_for("PRESETS", label="picker")
        send("e", 0.5)  # edit session, form page
        send("\t", 0.5)  # Tab: blocks page
        check(wait_for("2 BLOCKS", label="blocks screen"), "blocks screen opens")
        # Edit the first (non-marker) block, then cancel back.
        send("\r", 0.6)
        check(wait_for("PRESET BLOCK", label="block form"), "block form opens")
        send("\x1b", 0.35)
        send("\x1b", 0.5)
        check(wait_for("2 BLOCKS", label="back to blocks"), "cancel returns to blocks")
        # Add a block and type its content.
        send("a", 0.6)
        check(wait_for("PRESET BLOCK", label="new block form"), "add opens the block form")
        send("\x1b[B", 0.3)  # name -> content
        send("BE CALM NOW", 0.4)
        send(harness.key("Ctrl+S"), 0.7)
        send("\x1b", 0.35)
        send("\x1b", 0.5)
        check(wait_for("2 BLOCKS", label="blocks after add"), "back to blocks after save")
        # Filter to the new block.
        send("/", 0.3)
        send("New rule", 0.4)
        check(wait_for("New rule", label="new block listed"), "new block listed")
        send("\r", 0.3)  # leave filter mode
        send("\x1b[1;5A", 0.4)  # Ctrl+Up: reorder (must not crash)
        check("2 BLOCKS" in screen_text(), "reorder keeps the screen sane")
        # Delete it (confirm with y).
        send("d", 0.5)
        check(wait_for("delete block", label="delete confirm"), "delete asks first")
        send("y", 0.6)
        check(wait_for("no blocks match", label="block gone"), "block deleted under the filter")
        data = json.loads((cfg / "presets" / "mini.json").read_text())
        check(not any(b["name"] == "New rule" for b in data["prompts"]), "deletion persisted to disk")
        send("q", 0.4)  # back to the form page
        send("\x1b", 0.35)
        send("\x1b", 0.5)  # cancel the form, back to the picker
    finally:
        stop()
        mock.shutdown()


def sc_raw() -> None:
    print("== raw (preset_display: raw shows the model's text as-is)")
    mock = start_mock(LlamaMock)
    mock.scripted = [TRACKER_REPLY]

    def setup(cfg: Path) -> None:
        preset = json.loads(json.dumps(MINI_PRESET))
        if VOYAGE_FILE.exists():
            real = json.loads(VOYAGE_FILE.read_text())
            keep = {"Voyage - Header", "Voyage - Dialogue Colour", "Voyage - Stylesheet"}
            preset["extensions"]["regex_scripts"] = [
                s for s in real["extensions"]["regex_scripts"] if s["scriptName"] in keep
            ]
        (cfg / "presets").mkdir(parents=True, exist_ok=True)
        (cfg / "presets" / "mini.json").write_text(json.dumps(preset))
        (cfg / "presets" / "active").write_text("mini\n")
        (cfg / "formatting.yaml").write_text("display:\n  preset_display: raw\n")
        chat = cfg / "chats" / "Mirei" / "Mirei01.jsonl"
        lines = chat.read_text().splitlines()
        chat.write_text("\n".join(lines[:3]) + "\n")

    launch("raw", "llamacpp", mock.server_address[1], setup, size=(110, 48))
    try:
        type_line("hello there")
        check(wait_for("Evening, traveler", label="reply lands"), "reply lands")
        time.sleep(0.5)
        scr = screen_text()
        # (prose styling consumes the ** markers themselves; the raw HTML
        # comment and field lines are the telltales.)
        check("<!--" in scr and "region: Vale" in scr, "raw mode shows the tracker syntax", scr[:1200])
        check("#7E8C54" in scr, "raw mode shows the dialogue hex", scr[:1200])
    finally:
        stop()
        mock.shutdown()



def sc_presetimport() -> None:
    print("== presetimport (/preset-import Tab menu + ~/ path, like /import)")
    mock = start_mock(LlamaMock)
    home_dir = Path.home() / "tarpi-preset-live-test"
    shutil.rmtree(home_dir, ignore_errors=True)
    home_dir.mkdir(parents=True)
    (home_dir / "MyPreset.json").write_text(json.dumps(MINI_PRESET))
    try:
        cfg = launch("presetimport", "llamacpp", mock.server_address[1], None)
        # Type the command and a ~/ path prefix (like a human: one key at
        # a time), Tab opens the menu.
        for ch in "/preset-import ~/tarpi-preset-live-test":
            send(ch, 0.03)
        time.sleep(0.5)
        send("\t", 0.7)  # Tab: fill the folder
        check(wait_for("/preset-import ~/tarpi-preset-live-test/", label="folder filled"),
              "Tab fills the ~/ folder into the box")
        send("\r", 0.7)  # Enter: open the folder in the menu
        check(wait_for("MyPreset.json", label="file listed"), "menu lists the preset file inside")
        send("\t", 0.7)  # Tab: fill the file
        scr = screen_text()
        check("/preset-import ~/tarpi-preset-live-test/MyPreset.json" in scr,
              "filled path keeps ~/ and the /preset-import command", scr[:800])
        # Enter submits the import.
        send("\r", 1.0)
        check(wait_for("preset added: MiniVoyage", label="imported via menu"), "Enter imports the filled path")
        check((cfg / "presets" / "minivoyage.json").exists(), "preset landed in ~/.config/tarpi/presets")
    finally:
        stop()
        mock.shutdown()
        shutil.rmtree(home_dir, ignore_errors=True)



def click_screen_row(substr: str, col: int = 5) -> bool:
    """SGR mouse press+release on the first screen line containing substr."""
    for row_i, line in enumerate(screen_text().splitlines()):
        if substr in line:
            send(f"\x1b[<0;{col};{row_i + 1}M", 0.25)
            send(f"\x1b[<0;{col};{row_i + 1}m", 0.5)
            return True
    return False


def input_box_text(scr: str) -> str:
    """The text inside the (first) input-box line, borders stripped."""
    lines = scr.splitlines()
    for i, l in enumerate(lines):
        if "INSERT" in l:
            rows = []
            j = i - 1
            while j >= 0 and "│" in lines[j] and "╌" not in lines[j]:
                rows.append(lines[j].strip().strip("│").strip())
                j -= 1
            return " ".join(reversed(rows))
    return ""


def sc_editmode() -> None:
    print("== editmode (click alone never edits; Ctrl+E latch, /edit, save/cancel unlatch)")
    mock = start_mock(LlamaMock)
    cfg = launch("editmode", "llamacpp", mock.server_address[1], None)
    try:
        # A click on the last message with edit mode OFF: no edit opens.
        check(click_screen_row("i did forget to eat"), "clicked the last message")
        time.sleep(0.6)
        scr = screen_text()
        check("edit mode" not in scr, "click alone does not enter edit mode")
        check("i did forget to eat" not in input_box_text(scr), "click alone loads no edit", input_box_text(scr))
        # Ctrl+E turns edit mode on.
        send("\x05", 0.6)  # Ctrl+E
        check(wait_for("edit mode", label="edit mode on"), "Ctrl+E turns edit mode on")
        # Now the same click edits.
        check(click_screen_row("i did forget to eat"), "clicked again in edit mode")
        time.sleep(0.6)
        scr = screen_text()
        check("i did forget to eat" in input_box_text(scr), "message loaded into the box for editing", input_box_text(scr))
        # Append and save with Enter: saved, and edit mode turns off.
        send("!", 0.3)
        send("\r", 0.8)
        msgs = chat_lines(cfg)
        user_msgs = [m for m in msgs if m.get("is_user")]
        check(user_msgs[-1].get("mes", "").endswith("!"), "edit saved to the chat", user_msgs[-1].get("mes", "")[-40:])
        check("edit mode: click" not in screen_text(), "saving turns edit mode off")
        # /edit also enters edit mode.
        type_line("/edit")
        check(wait_for("edit mode: click", label="/edit on"), "/edit turns edit mode on")
        send("\x05", 0.6)
        check("edit mode: click" not in screen_text(), "Ctrl+E turns it off again")
    finally:
        stop()
        mock.shutdown()



def sc_thinkstream() -> None:
    print("== thinkstream (thinking collapses/expands while streaming)")
    mock = start_mock(ChatMock)
    mock.delay = 0.25
    mock.scripted = ["Slow hello."]
    mock.scripted_reason = ["pondering slowly"]

    def setup(cfg: Path) -> None:
        write_mini_preset(cfg, active=True)

    cfg = launch("thinkstream", "chat", mock.server_address[1], setup)
    try:
        type_line("hi there")
        check(wait_for("thinking", label="thinking header mid-stream"), "thinking header appears while streaming")
        check("pondering slowly" not in screen_text(), "collapsed by default mid-stream")
        # Click the header while the reply is still streaming.
        for row_i, line in enumerate(screen_text().splitlines()):
            if "thinking" in line:
                send(f"\x1b[<0;3;{row_i + 1}M", 0.25)
                send(f"\x1b[<0;3;{row_i + 1}m", 0.5)
                break
        check(wait_for("pondering slowly", label="expanded mid-stream", timeout=10), "click expands it mid-stream")
        check(wait_for("Slow hello", label="reply completes"), "reply completes")
        time.sleep(0.8)
        check("pondering slowly" in screen_text(), "expanded state sticks after landing")
        msgs = chat_lines(cfg)
        last = [m for m in msgs if not m.get("is_user")][-1]
        check("pondering slowly" in str(last.get("extra", {}).get("reasoning", "")), "reasoning stored")
    finally:
        stop()
        mock.shutdown()


def sc_apimodel() -> None:
    print("== apimodel (/api Chat Model picker + typed fallback)")
    mock = start_mock(ChatMock)
    mock.scripted = []

    def goto_model_row() -> None:
        # The Model row sits near the end: PageDown to the last rows,
        # then up three (use_tokenizer, extra_body, Reasoning effort, Model).
        send("\x1b[6~\x1b[6~\x1b[6~", 0.5)
        send("\x1b[A\x1b[A\x1b[A", 0.4)

    cfg = launch("apimodel", "chat", mock.server_address[1], None)
    try:
        type_line("/api")
        check(wait_for("Model", label="api screen"), "api screen opens, Model row listed")
        goto_model_row()
        send("\r", 0.8)  # Enter on Model: the server's list picker
        check(wait_for("alpha-7b", label="model list"), "server model list loads")
        send("beta", 0.4)  # type to filter
        check(wait_for("beta-chat", label="beta match"), "filter narrows to beta-chat")
        send("\r", 0.8)  # pick it
        check(wait_for("model set to beta-chat", label="beta picked"), "beta-chat picked")
        send("s", 0.8)  # save the connection
        check("beta-chat" in (cfg / "api.yaml").read_text(), "picked model saved to api.yaml")
        # Reasoning effort: a ‹ › selector right below Model. Off is
        # the default level; arrows step the levels beta-chat's list
        # entry declares; Enter opens manual typing for a custom level.
        send("\x1b[B", 0.4)  # down to Reasoning effort
        check(wait_for("\u2039 off \u203a", label="effort off"), "effort defaults to off")
        send("\x1b[C", 0.4)  # Right: off -> low
        check(wait_for("\u2039 low \u203a", label="effort low"), "effort steps to low")
        send("\x1b[C", 0.4)  # Right: low -> medium
        check(wait_for("\u2039 medium \u203a", label="effort medium"), "effort steps to medium")
        send("\r", 0.5)  # Enter: manual level editor (prefilled "medium")
        send("\x15", 0.3)  # Ctrl-U clears the buffer
        send("turbo", 0.4)
        send("\r", 0.8)  # commit the typed level
        check(wait_for("\u2039 turbo \u203a", label="effort typed"), "typed custom effort shown")
        send("\x1b[D", 0.3)  # Left: turbo -> high (last declared level)
        check(wait_for("\u2039 high \u203a", label="effort high"), "effort steps back to high")
        send("\x1b[D\x1b[D", 0.3)  # Left twice: high -> medium -> low
        send("s", 0.8)
        saved_yaml = (cfg / "api.yaml").read_text()
        check("reasoning_effort" in saved_yaml and "low" in saved_yaml, "effort saved to api.yaml")
        # Typed fallback: a name matching nothing in the list still works.
        goto_model_row()
        send("\r", 0.8)
        check(wait_for("alpha-7b", label="model list again"), "list loads again")
        send("typed-9", 0.4)
        send("\r", 0.8)
        check(wait_for("model set to typed-9", label="typed picked"), "typed model picked")
        send("s", 0.8)
        check("typed-9" in (cfg / "api.yaml").read_text(), "typed model saved to api.yaml")
        send("q", 0.5)
    finally:
        stop()
        mock.shutdown()


SCENARIOS = {
    "apimodel": sc_apimodel,
    "import": sc_import,
    "picker": sc_picker,
    "vars": sc_vars,
    "blocks": sc_blocks,
    "chat": sc_chat,
    "think": sc_think,
    "importst": sc_importst,
    "sync": sc_sync,
    "nopreset": sc_nopreset,
    "lint": sc_lint,
    "manage": sc_manage,
    "blocksedit": sc_blocksedit,
    "raw": sc_raw,
    "presetimport": sc_presetimport,
    "editmode": sc_editmode,
    "thinkstream": sc_thinkstream,
}


def main() -> int:
    # Always build (incremental): a stale binary would test old behaviour.
    subprocess.run(["cargo", "build"], cwd=ROOT, check=True)
    names = sys.argv[1:] or list(SCENARIOS)
    for name in names:
        if name not in SCENARIOS:
            print(f"unknown scenario {name} (have: {', '.join(SCENARIOS)})")
            return 2
        try:
            SCENARIOS[name]()
        except Exception as e:  # keep going so every failure is visible
            import traceback

            traceback.print_exc()
            FAILURES.append(f"{name}: exception {e!r}")
            try:
                stop()
            except Exception:
                pass
    print()
    if FAILURES:
        print(f"FAILURES ({len(FAILURES)}):")
        for f in FAILURES:
            print(f"  - {f}")
        return 1
    print("ALL SCENARIOS PASSED")
    return 0


if __name__ == "__main__":
    sys.exit(main())

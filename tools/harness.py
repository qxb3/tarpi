#!/usr/bin/env python3
"""Screenshot harness for the tarpi TUI.

Runs the real binary on a pty with a seeded config, a character and a chat,
keeps the screen in a small terminal emulator (so every cell's colour is
known, blank ones included) and renders it to a PNG.

    tools/harness.py                       # Modern theme, 100x30
    tools/harness.py --size 80x24          # any terminal size
    tools/harness.py --theme default       # the other theme
    tools/harness.py --paste $'one\\ntwo'   # a multi-line draft in the box
    tools/harness.py --draft 'one|two'     # a draft typed line by line (vim)
    tools/harness.py --keys Escape,q       # key names sent afterwards

The fixtures are written fresh to `target/harness/xdg` and the screenshot to
`target/harness/shot.png` (plus `shot.txt` with the plain text). Palette colours
are drawn with your kitty theme (`~/.config/kitty/kitty.conf`, includes and
all; `--kitty-conf` to point elsewhere), the way the terminal would show them.
Only needs Python and Pillow.
"""

from __future__ import annotations

import argparse
import codecs
import fcntl
import json
import os
import pty
import shutil
import signal
import struct
import subprocess
import sys
import termios
import threading
import time
import unicodedata
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
BASE = ROOT / "target" / "harness"
XDG = BASE / "xdg"

FONT_CANDIDATES = [
    Path.home() / ".local/share/fonts/JetBrains/JetBrainsMonoNerdFont-Regular.ttf",
    Path("/usr/share/fonts/truetype/jetbrains-mono/JetBrainsMono-Regular.ttf"),
    Path("/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf"),
    Path("/usr/share/fonts/noto/NotoSansMono-Regular.ttf"),
]

# ---------------------------------------------------------------- fixtures


def write(path: Path, text: str) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text, encoding="utf-8")


CARD = {
    "spec": "chara_card_v2",
    "spec_version": "2.0",
    "name": "Mirei",
    "description": "Mirei runs a late-night noodle stall in the rain. Dry humour, "
    "warm food, a past she does not talk about.",
    "personality": "dry, observant, quietly kind",
    "scenario": "A back-alley noodle stall at 2am, rain on the awning.",
    "first_mes": "*She ladles broth without looking up.* You're early or I'm late. "
    "Sit. The rain is not paying rent.",
    "mes_example": "",
    "creator_notes": "harness fixture",
    "data": {
        "name": "Mirei",
        "description": "Mirei runs a late-night noodle stall in the rain. Dry humour, "
        "warm food, a past she does not talk about.",
        "personality": "dry, observant, quietly kind",
        "scenario": "A back-alley noodle stall at 2am, rain on the awning.",
        "first_mes": "*She ladles broth without looking up.* You're early or I'm late. "
        "Sit. The rain is not paying rent.",
        "mes_example": "",
        "creator_notes": "harness fixture",
        "system_prompt": "",
        "post_history_instructions": "",
        "alternate_greetings": [],
        "tags": [],
        "creator": "harness",
        "character_version": "1",
        "extensions": {},
    },
}

ASSISTANT = [
    "*She sets the bowl down, steam curling around her wrist.* Eat first. You can "
    "tell me the bad part after the noodles stop being interesting.\n\n"
    "\"Or don't tell me at all,\" *she adds, quieter, wiping the counter in slow "
    "circles.* \"I have been told I am an excellent listener and a terrible "
    "advice-giver. Choose your poison.\"",
    "*The rain picks up. She tilts her head toward the awning as if it had said "
    "something rude.*\n\n\"That one is going to stay a while.\" *She taps the "
    "counter twice, a small habit.* \"So. The job. You said they moved the "
    "deadline up two weeks and nobody told you until the stand-up meeting.\"",
    "*She laughs, short and surprised, then hides it behind her hand.* You know what "
    "the worst part of the city is? Everyone is in a hurry to be somewhere they "
    "don't want to be.\n\n*She points the ladle at you.* \"You are doing it right "
    "now. Sitting still on purpose. It's almost rebellious.\"",
    "*She leans on the counter, chin in her palm, and watches the street.* I had a "
    "customer once who ordered the same thing every night for four years. Never "
    "said a word. Then one night he ordered something else and I knew his life had "
    "changed shape.\n\n\"People are like that. You notice the pattern breaking "
    "before you notice the person.\"",
    "*She slides a small dish of pickles over without being asked.* On the house. "
    "You look like someone who forgot to eat today.\n\n\"And before you say you "
    "are fine: the correct answer is 'yes, thank you, Mirei, you are very wise.'\"",
]

USER = [
    "i did forget to eat, actually. i've been staring at the same config file for "
    "three hours.",
    "The deadline moved because the client \"wants to see momentum.\" I would like "
    "to see a nap.",
    "Okay but if I quit my job and open a noodle stall, who is going to pay for the "
    "noodles?",
    "You're right. I hate that you're right. Fine, I'll eat and then look at it "
    "tomorrow with fresh eyes.",
    "Everything breaks at once and then it's quiet for a month. I don't know which "
    "one is worse.",
    "Tell me the story about the man who ordered the same thing for four years "
    "again. It's my favourite.",
]


def write_fixture(theme: str, messages: int = 97) -> None:
    shutil.rmtree(XDG, ignore_errors=True)
    cfg = (
        f"theme: {theme}\n"
        "chars_per_token: 3.2\n"
        "msg_seperator:\n"
        "  enabled: true\n"
        '  char: "\u254c"\n'
    )
    write(XDG / "tarpi" / "config.yaml", cfg)
    write(XDG / "tarpi" / "characters" / "Mirei.json", json.dumps(CARD, indent=2))
    # An API connection keeps the "no connection" hint off the status row.
    write(
        XDG / "tarpi" / "api.yaml",
        "active: openai\n"
        "connections:\n"
        "  - name: openai\n"
        "    kind: openai\n"
        "    url: http://127.0.0.1:8080/v1\n"
        "    api_key: sk-harness\n"
        "    params:\n"
        "      model: gpt-4o-mini\n",
    )
    write(
        XDG / "tarpi" / "persona" / "boo.yaml",
        "name: Boo\n"
        "title: The cool one\n"
        'description: ""\n'
        "position: 0\n"
        "depth: 2\n"
        "role: 0\n"
        'lorebook: ""\n',
    )
    write(XDG / "tarpi" / "persona" / "active", "boo\n")

    # The chat: a greeting and then alternating messages, oldest first.
    lines = [
        json.dumps(
            {
                "user_name": "Boo",
                "character_name": "Mirei",
                "create_date": "2026-11-01T21:12:00",
                "chat_metadata": {
                    "integrity": "00000000-0000-4000-8000-000000000000"
                },
            }
        )
    ]
    texts = [CARD["first_mes"]]
    for i in range(1, messages):
        pool = ASSISTANT if i % 2 else USER
        texts.append(pool[(i // 2) % len(pool)])
    for i, text in enumerate(texts):
        user = i % 2 == 0 and i > 0
        msg = {
            "name": "Boo" if user else "Mirei",
            "is_user": user,
            "is_system": False,
            "send_date": "2026-11-01T21:12:00",
            "mes": text,
            "extra": {} if user else {"api": "openai", "model": "gpt-4o-mini"},
        }
        if not user and i > 0:
            msg["gen_started"] = "2026-11-01T21:12:00"
            msg["gen_finished"] = "2026-11-01T21:12:04"
            msg["swipe_id"] = 0
            msg["swipes"] = [text]
            msg["swipe_info"] = [
                {
                    "send_date": "2026-11-01T21:12:00",
                    "gen_started": "2026-11-01T21:12:00",
                    "gen_finished": "2026-11-01T21:12:04",
                    "extra": {"api": "openai", "model": "gpt-4o-mini"},
                }
            ]
        lines.append(json.dumps(msg))
    write(XDG / "tarpi" / "chats" / "Mirei" / "Mirei01.jsonl", "\n".join(lines) + "\n")


# ------------------------------------------------------------------ render

# xterm's 256-colour palette: the base for the generated colours, replaced by
# the user's own entries where their kitty config names them.
PALETTE = [
    (0, 0, 0),
    (205, 0, 0),
    (0, 205, 0),
    (205, 205, 0),
    (0, 0, 238),
    (205, 0, 205),
    (0, 205, 205),
    (229, 229, 229),
    (127, 127, 127),
    (255, 0, 0),
    (0, 255, 0),
    (255, 255, 0),
    (92, 92, 255),
    (255, 0, 255),
    (0, 255, 255),
    (255, 255, 255),
]


# Colours beyond the first 16 that the user's config names explicitly.
EXTENDED: dict[int, tuple[int, int, int]] = {}
DEFAULT_FG = (221, 221, 221)
DEFAULT_BG = (0, 0, 0)


def _hex(v: str) -> tuple[int, int, int] | None:
    v = v.strip().strip('"').lstrip("#")
    if len(v) == 3:
        v = "".join(c * 2 for c in v)
    if len(v) != 6:
        return None
    try:
        return (int(v[0:2], 16), int(v[2:4], 16), int(v[4:6], 16))
    except ValueError:
        return None


def read_kitty_palette(
    path: Path,
) -> tuple[dict[int, tuple[int, int, int]], tuple[int, int, int] | None, tuple[int, int, int] | None]:
    """The palette, foreground and background from a kitty config, following
    its `include` lines (a theme is usually included from kitty.conf)."""
    colors: dict[int, tuple[int, int, int]] = {}
    fg: tuple[int, int, int] | None = None
    bg: tuple[int, int, int] | None = None
    seen: set[Path] = set()

    def load(p: Path) -> None:
        nonlocal fg, bg
        try:
            p = p.resolve()
        except OSError:
            return
        if p in seen or not p.is_file():
            return
        seen.add(p)
        for raw in p.read_text(errors="replace").splitlines():
            line = raw.strip()
            if not line or line.startswith("#"):
                continue
            key, _, rest = line.partition(" ")
            rest = rest.strip()
            if key == "include":
                inc = (p.parent / rest.strip("'\"")).parent
                pat = Path(rest.strip("'\"")).name
                for q in sorted(inc.glob(pat)):
                    load(q)
            elif key == "foreground":
                fg = _hex(rest) or fg
            elif key == "background":
                bg = _hex(rest) or bg
            elif key.startswith("color") and key[5:].isdigit():
                c = _hex(rest)
                if c and 0 <= int(key[5:]) < 256:
                    colors[int(key[5:])] = c

    load(path)
    return colors, fg, bg


def use_palette(
    colors: dict[int, tuple[int, int, int]],
    fg: tuple[int, int, int] | None,
    bg: tuple[int, int, int] | None,
) -> None:
    global DEFAULT_FG, DEFAULT_BG
    for n, c in colors.items():
        if n < 16:
            PALETTE[n] = c
        else:
            EXTENDED[n] = c
    DEFAULT_FG = fg or DEFAULT_FG
    DEFAULT_BG = bg or DEFAULT_BG


def indexed(n: int) -> tuple[int, int, int]:
    if n in EXTENDED:
        return EXTENDED[n]
    if n < 16:
        return PALETTE[n]
    if n < 232:
        n -= 16
        r, g, b = n // 36, (n // 6) % 6, n % 6
        step = [0, 95, 135, 175, 215, 255]
        return step[r], step[g], step[b]
    v = 8 + (n - 232) * 10
    return v, v, v


def cell_width(ch: str) -> int:
    if unicodedata.combining(ch):
        return 0
    if unicodedata.east_asian_width(ch) in ("W", "F"):
        return 2
    return 1


class Style:
    __slots__ = ("fg", "bg", "bold", "dim", "italic", "underline", "reverse")

    def __init__(self) -> None:
        self.fg: tuple[int, int, int] | None = None
        self.bg: tuple[int, int, int] | None = None
        self.bold = False
        self.dim = False
        self.italic = False
        self.underline = False
        self.reverse = False

    def copy(self) -> "Style":
        s = Style()
        for k in self.__slots__:
            setattr(s, k, getattr(self, k))
        return s


def parse_sgr(params: list[int], style: Style) -> None:
    i = 0
    while i < len(params):
        p = params[i]
        if p == 0:
            style.__init__()
        elif p == 1:
            style.bold = True
        elif p == 2:
            style.dim = True
        elif p == 3:
            style.italic = True
        elif p == 4:
            style.underline = True
        elif p == 7:
            style.reverse = True
        elif p == 22:
            style.bold = style.dim = False
        elif p == 23:
            style.italic = False
        elif p == 24:
            style.underline = False
        elif p == 27:
            style.reverse = False
        elif 30 <= p <= 37:
            style.fg = PALETTE[p - 30]
        elif 90 <= p <= 97:
            style.fg = PALETTE[p - 90 + 8]
        elif p == 39:
            style.fg = None
        elif 40 <= p <= 47:
            style.bg = PALETTE[p - 40]
        elif 100 <= p <= 107:
            style.bg = PALETTE[p - 100 + 8]
        elif p == 49:
            style.bg = None
        elif p in (38, 48):
            target = "fg" if p == 38 else "bg"
            if i + 2 < len(params) and params[i + 1] == 5:
                setattr(style, target, indexed(params[i + 2]))
                i += 2
            elif i + 4 < len(params) and params[i + 1] == 2:
                setattr(style, target, tuple(params[i + 2 : i + 5]))
                i += 4
        i += 1


def mix(a: tuple[int, int, int], b: tuple[int, int, int], t: float) -> tuple[int, int, int]:
    return tuple(round(x + (y - x) * t) for x, y in zip(a, b))


# ----------------------------------------------------------------- terminal


class Screen:
    """The cells of a terminal, as an app draws them on a pty: text, colours
    and the backgrounds of blank cells included (which no capture tool keeps)."""

    def __init__(self, cols: int, rows: int) -> None:
        self.cols = cols
        self.rows = rows
        self.grid = [[(" ", Style()) for _ in range(cols)] for _ in range(rows)]
        self.x = 0
        self.y = 0
        self.pen = Style()
        self.pending_wrap = False
        self.esc = ""

    def text(self) -> str:
        return "\n".join("".join(c for c, _ in row).rstrip() for row in self.grid)

    def _blank_row(self) -> list[tuple[str, Style]]:
        return [(" ", Style()) for _ in range(self.cols)]

    def _scroll(self) -> None:
        self.grid.pop(0)
        self.grid.append(self._blank_row())

    def _newline(self) -> None:
        self.y += 1
        if self.y >= self.rows:
            self._scroll()
            self.y = self.rows - 1

    def _put(self, ch: str) -> None:
        w = cell_width(ch)
        if w == 0:
            if self.x > 0:
                px = self.x - 1
                c, st = self.grid[self.y][px]
                self.grid[self.y][px] = (c + ch, st)
            return
        if self.pending_wrap or self.x + w > self.cols:
            self.x = 0
            self._newline()
            self.pending_wrap = False
        if self.y >= self.rows:
            self.y = self.rows - 1
        self.grid[self.y][self.x] = (ch, self.pen.copy())
        for k in range(1, w):
            if self.x + k < self.cols:
                self.grid[self.y][self.x + k] = ("", self.pen.copy())
        self.x += w
        if self.x >= self.cols:
            self.x = self.cols - 1
            self.pending_wrap = True

    def _erase(self, y: int, x0: int, x1: int) -> None:
        for x in range(max(0, x0), min(self.cols, x1)):
            self.grid[y][x] = (" ", Style())

    def _csi(self, body: str, final: str) -> None:
        body = body.lstrip("?><=")
        params = [int(p) if p.isdigit() else 0 for p in body.split(";")] if body else []
        p = params[0] if params else 0
        if final in "Hf":
            self.y = max(0, min(self.rows - 1, (params[0] or 1) - 1))
            self.x = max(
                0, min(self.cols - 1, (params[1] if len(params) > 1 else 1) - 1)
            )
            self.pending_wrap = False
        elif final == "A":
            self.y = max(0, self.y - (p or 1))
        elif final == "B":
            self.y = min(self.rows - 1, self.y + (p or 1))
        elif final == "C":
            self.x = min(self.cols - 1, self.x + (p or 1))
        elif final == "D":
            self.x = max(0, self.x - (p or 1))
        elif final == "G":
            self.x = max(0, min(self.cols - 1, (p or 1) - 1))
        elif final == "d":
            self.y = max(0, min(self.rows - 1, (p or 1) - 1))
        elif final == "J":
            if p == 2:
                self.grid = [self._blank_row() for _ in range(self.rows)]
            elif p == 0:
                self._erase(self.y, self.x, self.cols)
                for y in range(self.y + 1, self.rows):
                    self.grid[y] = self._blank_row()
            elif p == 1:
                for y in range(0, self.y):
                    self.grid[y] = self._blank_row()
                self._erase(self.y, 0, self.x + 1)
        elif final == "K":
            if p == 0:
                self._erase(self.y, self.x, self.cols)
            elif p == 1:
                self._erase(self.y, 0, self.x + 1)
            elif p == 2:
                self.grid[self.y] = self._blank_row()
        elif final == "m":
            parse_sgr(params, self.pen)

    def _feed_esc(self, ch: str) -> None:
        self.esc += ch
        s = self.esc
        if s.startswith("\x1b]"):
            if ch == "\x07" or s.endswith("\x1b\\"):
                self.esc = ""
            return
        if s.startswith("\x1b["):
            if len(s) > 2 and "\x40" <= ch <= "\x7e":
                self._csi(s[2:-1], ch)
                self.esc = ""
            return
        # ESC ( B, ESC =, ESC 7 and the like: two characters and done.
        self.esc = ""

    def feed(self, data: str) -> None:
        for ch in data:
            if self.esc:
                self._feed_esc(ch)
                continue
            if ch == "\x1b":
                self.esc = "\x1b"
            elif ch == "\r":
                self.x = 0
                self.pending_wrap = False
            elif ch == "\n":
                self.pending_wrap = False
                self._newline()
            elif ch == "\b":
                self.x = max(0, self.x - 1)
                self.pending_wrap = False
            elif ch == "\t":
                self.x = min(self.cols - 1, (self.x // 8 + 1) * 8)
            elif ch < " ":
                continue
            else:
                self._put(ch)


MASTER = -1
PROC: subprocess.Popen | None = None
SCREEN = Screen(80, 24)
LOCK = threading.Lock()


def _reader() -> None:
    decoder = codecs.getincrementaldecoder("utf-8")("replace")
    while True:
        try:
            data = os.read(MASTER, 65536)
        except OSError:
            return
        if not data:
            return
        with LOCK:
            SCREEN.feed(decoder.decode(data))


def launch(binary: Path, size: tuple[int, int], chat: str, wait: float) -> None:
    global MASTER, PROC, SCREEN
    cols, rows = size
    MASTER, slave = pty.openpty()
    fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", rows, cols, 0, 0))
    env = dict(os.environ)
    env.update(
        XDG_CONFIG_HOME=str(XDG),
        TERM="xterm-256color",
        COLORTERM="truecolor",
        LANG="C.UTF-8",
    )
    for key in ("KITTY_WINDOW_ID", "TMUX", "TMUX_PANE"):
        env.pop(key, None)
    PROC = subprocess.Popen(
        [str(binary), "Mirei", chat],
        cwd=ROOT,
        stdin=slave,
        stdout=slave,
        stderr=slave,
        env=env,
        start_new_session=True,
        close_fds=True,
    )
    os.close(slave)
    with LOCK:
        SCREEN = Screen(cols, rows)
    threading.Thread(target=_reader, daemon=True).start()
    # Wait for the chat screen: the send label is drawn in both themes.
    deadline = time.monotonic() + 15
    while time.monotonic() < deadline:
        with LOCK:
            text = SCREEN.text()
        if "SEND" in text or "Mirei" in text:
            break
        time.sleep(0.1)
    time.sleep(wait)


def send(text: str) -> None:
    os.write(MASTER, text.encode("utf-8"))


def stop() -> None:
    if PROC is not None and PROC.poll() is None:
        try:
            os.killpg(PROC.pid, signal.SIGTERM)
        except ProcessLookupError:
            pass
        try:
            PROC.wait(timeout=2)
        except subprocess.TimeoutExpired:
            PROC.kill()
    if MASTER >= 0:
        try:
            os.close(MASTER)
        except OSError:
            pass


KEYS = {
    "Enter": "\r",
    "Esc": "\x1b",
    "Escape": "\x1b",
    "Tab": "\t",
    "Backspace": "\x7f",
    "Space": " ",
    "Up": "\x1b[A",
    "Down": "\x1b[B",
    "Right": "\x1b[C",
    "Left": "\x1b[D",
    "Home": "\x1b[H",
    "End": "\x1b[F",
    "PageUp": "\x1b[5~",
    "PageDown": "\x1b[6~",
    "F1": "\x1bOP",
    "F2": "\x1bOQ",
    "F3": "\x1bOR",
    "F4": "\x1bOS",
    "F5": "\x1b[15~",
    "F6": "\x1b[17~",
    "F7": "\x1b[18~",
    "F8": "\x1b[19~",
    "F9": "\x1b[20~",
    "F10": "\x1b[21~",
}


def key(name: str) -> str:
    if name.startswith("Ctrl+") and len(name) == 6:
        return chr(ord(name[5].upper()) & 0x1F)
    return KEYS.get(name, name)


def render(width: int, height: int, out: Path, font_size: int) -> None:
    from PIL import Image, ImageDraw, ImageFont

    font_path = next((p for p in FONT_CANDIDATES if p.exists()), None)
    if font_path is None:
        sys.exit("no monospace font found for rendering")
    font = ImageFont.truetype(str(font_path), font_size)
    bold_path = font_path.with_name(font_path.name.replace("Regular", "Bold"))
    bold = ImageFont.truetype(str(bold_path), font_size) if bold_path.exists() else font
    cell_w = max(1, round(font.getlength("M")))
    ascent, descent = font.getmetrics()
    cell_h = ascent + descent + 2

    # The terminal's own foreground and background (kitty's, when its config
    # was read): the app shades its panels from the same pair.
    default_fg = DEFAULT_FG
    default_bg = DEFAULT_BG

    img = Image.new("RGB", (width * cell_w, height * cell_h), default_bg)
    draw = ImageDraw.Draw(img)
    with LOCK:
        grid = [row[:] for row in SCREEN.grid]
    for y in range(min(height, len(grid))):
        x = 0
        for ch, st in grid[y]:
            w = cell_width(ch[0]) if ch else 1
            if x >= width:
                break
            if ch:
                fg = st.fg or default_fg
                bg = st.bg or default_bg
                if st.reverse:
                    fg, bg = bg, fg
                if st.dim:
                    fg = mix(fg, bg, 0.45)
                px, py = x * cell_w, y * cell_h
                draw.rectangle(
                    [px, py, px + w * cell_w - 1, py + cell_h - 1], fill=bg
                )
                font_obj = bold if st.bold else font
                draw.text(
                    (px, py + (cell_h - ascent - descent) // 2),
                    ch,
                    font=font_obj,
                    fill=fg,
                )
                if st.underline:
                    draw.rectangle(
                        [px, py + cell_h - 2, px + w * cell_w - 1, py + cell_h - 1],
                        fill=fg,
                    )
            else:
                bg = st.bg or default_bg
                px, py = x * cell_w, y * cell_h
                draw.rectangle(
                    [px, py, px + w * cell_w - 1, py + cell_h - 1], fill=bg
                )
            x += w
    img.save(out)


# -------------------------------------------------------------------- main


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("--size", default="100x30", help="terminal WxH (default 100x30)")
    ap.add_argument("--theme", default="modern", help="theme: modern or default")
    ap.add_argument("--chat", default="Mirei01")
    ap.add_argument("--paste", default=None, help="paste this text (\\n for newlines)")
    ap.add_argument(
        "--draft",
        default=None,
        help="make a multi-line draft: | separated lines (vim's o opens each one)",
    )
    ap.add_argument("--type", dest="typed", default=None, help="type this text")
    ap.add_argument(
        "--keys",
        default=None,
        help="key names, comma separated (Enter, Esc, F1, Ctrl+S, a char, ...)",
    )
    ap.add_argument("--wait", type=float, default=0.8, help="settle time after launch")
    ap.add_argument("--font-size", type=int, default=16)
    ap.add_argument(
        "--kitty-conf",
        default=None,
        help="kitty config whose palette to render (default: ~/.config/kitty/kitty.conf)",
    )
    ap.add_argument("--out", default="shot", help="output file stem")
    ap.add_argument("--no-build", action="store_true")
    args = ap.parse_args()

    try:
        width, height = (int(v) for v in args.size.lower().split("x"))
    except ValueError:
        return ap.error("--size must be WxH, e.g. 100x30")

    conf = Path(args.kitty_conf or "~/.config/kitty/kitty.conf").expanduser()
    if conf.is_file():
        use_palette(*read_kitty_palette(conf))

    BASE.mkdir(parents=True, exist_ok=True)
    if not args.no_build:
        subprocess.run(["cargo", "build"], cwd=ROOT, check=True)
    binary = ROOT / "target" / "debug" / "tarpi"
    if not binary.exists():
        return ap.error("target/debug/tarpi is missing (run cargo build)")

    write_fixture(args.theme)
    launch(binary, (width, height), args.chat, args.wait)

    try:
        if args.paste is not None:
            text = args.paste.replace("\\n", "\n")
            # What a terminal sends for a bracketed paste.
            send(f"\x1b[200~{text}\x1b[201~")
            time.sleep(0.4)
        if args.typed is not None:
            send(args.typed)
            time.sleep(0.2)
        if args.draft is not None:
            # Vim makes a multi-line draft without Shift+Enter: `qq` leaves
            # INSERT, `o` opens a line below and goes back into INSERT.
            lines = args.draft.split("|")
            send("qq")
            time.sleep(0.9)
            for n, line in enumerate(lines):
                send("o")
                time.sleep(0.15)
                send(line)
                time.sleep(0.15)
                if n + 1 < len(lines):
                    send("qq")
                    time.sleep(0.85)
            time.sleep(0.3)
        for name in args.keys.split(",") if args.keys else []:
            name = name.strip()
            if name:
                send(key(name))
                time.sleep(0.25)
        time.sleep(0.4)

        with LOCK:
            plain = SCREEN.text()
        (BASE / f"{args.out}.txt").write_text(plain, encoding="utf-8")
        png = BASE / f"{args.out}.png"
        render(width, height, png, args.font_size)
        print(plain, end="")
        print(f"\n{BASE / (args.out + '.txt')}\n{png}")
    finally:
        stop()
    return 0


if __name__ == "__main__":
    sys.exit(main())

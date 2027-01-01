#!/usr/bin/env bash
# End-to-end plugin checks with an isolated XDG_CONFIG_HOME and local file:// repos.
set -euo pipefail
cd "$(dirname "$0")/.."
ROOT="$(pwd)"
TMP="$(mktemp -d "${TMPDIR:-/tmp}/tarpi-plugin-e2e.XXXXXX")"
trap 'kill "${PREBUILT_HTTP_PID:-}" 2>/dev/null || true; rm -rf "$TMP"' EXIT

if [[ -n "${TARPI_BIN:-}" ]]; then BIN="$TARPI_BIN"; else
  cargo build -q
  BIN="$ROOT/target/debug/tarpi"
fi
fail() { echo "E2E FAIL: $*" >&2; exit 1; }
pass() { echo "ok - $*"; }

# --- local fixture plugin repo ---
cp -r tests/fixtures/fixture-plugin "$TMP/fixture-src"
rm -rf "$TMP/fixture-src/target" "$TMP/fixture-src/.git"
sed -i "s#path = \"../../../crates/tarpi-plugin\"#path = \"$ROOT/crates/tarpi-plugin\"#" "$TMP/fixture-src/Cargo.toml"
git -C "$TMP/fixture-src" init -q -b main
git -C "$TMP/fixture-src" -c user.email=t@e -c user.name=T add -A
git -C "$TMP/fixture-src" -c user.email=t@e -c user.name=T commit -qm init

export XDG_CONFIG_HOME="$TMP/xdg"
mkdir -p "$XDG_CONFIG_HOME/tarpi"
"$BIN" plugin add "file://$TMP/fixture-src" >/dev/null 2>"$TMP/fixture-add.err"
grep -qE "Compiling|Finished" "$TMP/fixture-add.err" || fail "cargo build logs not streamed by default"
"$BIN" plugin list | grep -q "$TMP/fixture-src" || fail "fixture not listed"
pass "fixture install/list"

# --- grouped plugin repository: --all, source selectors, interactive checklist ---
mkdir -p "$TMP/group-src"
for n in 1 2; do
  cp -r tests/fixtures/malformed-plugin "$TMP/group-src/plugin$n"
  rm -rf "$TMP/group-src/plugin$n/target" "$TMP/group-src/plugin$n/.git"
  sed -i "s#path = \"../../../crates/tarpi-plugin-protocol\"#path = \"$ROOT/crates/tarpi-plugin-protocol\"#" "$TMP/group-src/plugin$n/Cargo.toml"
  sed -i "s/name = \"malformed-plugin\"/name = \"group-plugin$n\"/" "$TMP/group-src/plugin$n/Cargo.toml"
  sed -i "s/org\.example\.malformed/org.example.group$n/g" "$TMP/group-src/plugin$n/tarpi-plugin.toml" "$TMP/group-src/plugin$n/src/lib.rs"
done
cat > "$TMP/group-src/tarpi-plugin.toml" <<'TOML'
[group]
name = "Group Test"
paths = ["plugin1", "plugin2"]
TOML
git -C "$TMP/group-src" init -q -b main
git -C "$TMP/group-src" -c user.email=t@e -c user.name=T add -A
git -C "$TMP/group-src" -c user.email=t@e -c user.name=T commit -qm init
GROUP_XDG="$TMP/group-xdg"
mkdir -p "$GROUP_XDG/tarpi"
XDG_CONFIG_HOME="$GROUP_XDG" "$BIN" plugin add "file://$TMP/group-src" --all >/dev/null
XDG_CONFIG_HOME="$GROUP_XDG" "$BIN" plugin list | grep -q "group-src#plugin1" || fail "group member 1 missing"
XDG_CONFIG_HOME="$GROUP_XDG" "$BIN" plugin list | grep -q "group-src#plugin2" || fail "group member 2 missing"
XDG_CONFIG_HOME="$GROUP_XDG" "$BIN" plugin remove "file://$TMP/group-src#plugin1" >/dev/null
XDG_CONFIG_HOME="$GROUP_XDG" "$BIN" plugin list | grep -q "group-src#plugin1" && fail "group member 1 not removed"
XDG_CONFIG_HOME="$GROUP_XDG" "$BIN" plugin list | grep -q "group-src#plugin2" || fail "group member 2 removed unexpectedly"
XDG_CONFIG_HOME="$GROUP_XDG" "$BIN" plugin remove "file://$TMP/group-src" >/dev/null
XDG_CONFIG_HOME="$GROUP_XDG" "$BIN" plugin list | grep -q "group-src" && fail "group members not removed by repo selector"
# Direct colon member selector installs one group member without prompting.
MEMBER_XDG="$TMP/group-member-xdg"
mkdir -p "$MEMBER_XDG/tarpi"
XDG_CONFIG_HOME="$MEMBER_XDG" "$BIN" plugin add "file://$TMP/group-src:plugin1" --quiet >/dev/null
XDG_CONFIG_HOME="$MEMBER_XDG" "$BIN" plugin list | grep -q "group-src#plugin1" || fail "colon member selection did not install plugin1"
XDG_CONFIG_HOME="$MEMBER_XDG" "$BIN" plugin list | grep -q "group-src#plugin2" && fail "colon member selection installed plugin2"
python3 - "$BIN" "$GROUP_XDG" "$TMP/group-src" <<'PYGT'
import os, pty, select, sys, time
binp, xdg, repo = sys.argv[1], sys.argv[2], sys.argv[3]
env = {**os.environ, "XDG_CONFIG_HOME": xdg, "TERM": "xterm-256color"}

def wait_exit(pid, fd, out, timeout):
    deadline = time.time() + timeout
    while time.time() < deadline:
        r, _, _ = select.select([fd], [], [], 0.1)
        if r:
            try:
                out += os.read(fd, 65536)
            except OSError:
                pass
        p, st = os.waitpid(pid, os.WNOHANG)
        if p:
            return os.waitstatus_to_exitcode(st), out
    os.kill(pid, 9)
    raise SystemExit("interactive add did not exit")

# Ctrl+C cancels without installing anything.
pid, fd = pty.fork()
if pid == 0:
    os.execve(binp, [binp, "plugin", "add", "file://" + repo], env)
out = b""
seen = False
deadline = time.time() + 30.0
while time.time() < deadline:
    r, _, _ = select.select([fd], [], [], 0.1)
    if r:
        try:
            data = os.read(fd, 65536)
        except OSError:
            break
        if not data:
            break
        out += data
        if b"\r> [ ] plugin1" in out and b"\r  [ ] plugin2" in out:
            seen = True
            break
if not seen:
    os.kill(pid, 9); raise SystemExit(f"checklist did not render rows at column zero: {out!r}")
os.write(fd, b"\x03")
status, out = wait_exit(pid, fd, out, 10.0)
if status != 1:
    raise SystemExit(f"Ctrl+C cancel exit {status}: {out!r}")

# All members start off; move to plugin2, toggle it on, submit with Enter.
pid, fd = pty.fork()
if pid == 0:
    os.execve(binp, [binp, "plugin", "add", "file://" + repo], env)
out = b""
seen = False
deadline = time.time() + 30.0
while time.time() < deadline:
    r, _, _ = select.select([fd], [], [], 0.1)
    if r:
        try:
            data = os.read(fd, 65536)
        except OSError:
            break
        if not data:
            break
        out += data
        if b"\r> [ ] plugin1" in out and b"\r  [ ] plugin2" in out:
            seen = True
            break
if not seen:
    os.kill(pid, 9); raise SystemExit(f"checklist did not render: {out!r}")
os.write(fd, b"j")
time.sleep(0.1)
os.write(fd, b" ")
time.sleep(0.1)
os.write(fd, b"\r")
status, out = wait_exit(pid, fd, out, 120.0)
if status != 0:
    raise SystemExit(f"group add exit {status}: {out!r}")
PYGT
XDG_CONFIG_HOME="$GROUP_XDG" "$BIN" plugin list | grep -q "group-src#plugin2" || fail "interactive group selection did not install plugin2"
XDG_CONFIG_HOME="$GROUP_XDG" "$BIN" plugin list | grep -q "group-src#plugin1" && fail "interactive group selection installed toggled-off plugin1"
pass "grouped repository CLI selection/source selectors"

# --- prebuilt plugin distribution: local HTTP release, offline, no toolchain, grouped ---
TARGET=$(XDG_CONFIG_HOME="$XDG_CONFIG_HOME" "$BIN" plugin list --json | python3 -c 'import json,sys; print(json.load(sys.stdin)["plugins"][0]["target"])')
FIXTURE_SO=$(find "$XDG_CONFIG_HOME/tarpi/plugins/store/org.example.fixture" -name plugin.so | head -1)
GROUP1_SO=$(find "$MEMBER_XDG/tarpi/plugins/store/org.example.group1" -name plugin.so | head -1)
GROUP2_SO=$(find "$GROUP_XDG/tarpi/plugins/store/org.example.group2" -name plugin.so | head -1)
RELEASE_ROOT="$TMP/prebuilt-release"
mkdir -p "$RELEASE_ROOT"
cat > "$TMP/pack_prebuilt.py" <<'PYPACK'
import hashlib, io, json, os, sys, tarfile, tomllib, gzip
release_root, tag, prefix, manifest_toml, binary, target, commit = sys.argv[1:8]
with open(manifest_toml, "rb") as f:
    raw = tomllib.load(f)["plugin"]
manifest = {
    "id": raw["id"], "name": raw["name"], "version": raw["version"],
    "abi": raw["abi"], "description": raw.get("description", ""),
    "crate": raw.get("crate"), "requires": raw.get("requires", []),
    "assets": raw.get("assets", []),
}
manifest_bytes = (json.dumps(manifest, indent=2, sort_keys=True) + "\n").encode()
build = {
    "source_commit": commit, "target": target, "abi_minor": 2,
    "sdk_tag": "plugin-sdk-v1.1.0", "built_at": "1700000000",
}
build_bytes = (json.dumps(build, indent=2, sort_keys=True) + "\n").encode()
ext = "dll" if "windows" in target else ("dylib" if "darwin" in target else "so")
archive_name = f"{prefix}-{manifest['version']}-{target}.tar.gz"
outdir = os.path.join(release_root, tag)
os.makedirs(outdir, exist_ok=True)
buf = io.BytesIO()
with gzip.GzipFile(filename="", mode="wb", fileobj=buf, mtime=0) as gz:
    with tarfile.open(fileobj=gz, mode="w", format=tarfile.GNU_FORMAT) as tf:
        entries = [
            (f"plugin.{ext}", open(binary, "rb").read(), 0o755),
            ("manifest.json", manifest_bytes, 0o644),
            ("build.json", build_bytes, 0o644),
        ]
        for name, data, mode in entries:
            ti = tarfile.TarInfo(name)
            ti.size = len(data); ti.mtime = 0; ti.mode = mode
            ti.uid = 0; ti.gid = 0; ti.uname = ""; ti.gname = ""
            tf.addfile(ti, io.BytesIO(data))
archive = buf.getvalue()
with open(os.path.join(outdir, archive_name), "wb") as f:
    f.write(archive)
meta = {
    "schema": 1,
    "source_commit": commit,
    "plugins": {
        manifest["id"]: {
            "version": manifest["version"],
            "abi": manifest["abi"],
            "artifacts": {
                target: {
                    "file": archive_name,
                    "sha256": hashlib.sha256(archive).hexdigest(),
                    "size": len(archive),
                    "abi_minor": 2,
                    "sdk_tag": "plugin-sdk-v1.1.0",
                    "manifest_sha256": hashlib.sha256(manifest_bytes).hexdigest(),
                }
            },
        }
    },
}
with open(os.path.join(outdir, "prebuilt.json"), "w") as f:
    json.dump(meta, f, indent=2, sort_keys=True)
print(os.path.join(outdir, archive_name))
PYPACK
FIXTURE_COMMIT=$(git -C "$TMP/fixture-src" rev-parse HEAD)
GROUP_COMMIT=$(git -C "$TMP/group-src" rev-parse HEAD)
FIXTURE_ARCHIVE=$(python3 "$TMP/pack_prebuilt.py" "$RELEASE_ROOT" v0.1.0 fixture "$TMP/fixture-src/tarpi-plugin.toml" "$FIXTURE_SO" "$TARGET" "$FIXTURE_COMMIT")
python3 "$TMP/pack_prebuilt.py" "$RELEASE_ROOT" plugin1-v0.1.0 plugin1 "$TMP/group-src/plugin1/tarpi-plugin.toml" "$GROUP1_SO" "$TARGET" "$GROUP_COMMIT" >/dev/null
python3 "$TMP/pack_prebuilt.py" "$RELEASE_ROOT" plugin2-v0.1.0 plugin2 "$TMP/group-src/plugin2/tarpi-plugin.toml" "$GROUP2_SO" "$TARGET" "$GROUP_COMMIT" >/dev/null
PREBUILT_PORT=$(python3 - <<'PYPORT'
import socket
s=socket.socket(); s.bind(('127.0.0.1',0)); print(s.getsockname()[1]); s.close()
PYPORT
)
python3 -m http.server "$PREBUILT_PORT" --bind 127.0.0.1 --directory "$RELEASE_ROOT" >"$TMP/prebuilt-http.log" 2>&1 &
PREBUILT_HTTP_PID=$!
sleep 0.5
PREBUILT_BASE="http://127.0.0.1:$PREBUILT_PORT"
PREBUILT_XDG="$TMP/prebuilt-xdg"
mkdir -p "$PREBUILT_XDG/tarpi"
PATH="/usr/bin:/bin" XDG_CONFIG_HOME="$PREBUILT_XDG" TARPI_PREBUILT_RELEASE_BASE_URL="$PREBUILT_BASE" \
  "$BIN" plugin add "file://$TMP/fixture-src" --prebuilt --quiet >"$TMP/prebuilt-add.out" 2>"$TMP/prebuilt-add.err"
grep -q "prebuilt v0.1.0" "$TMP/prebuilt-add.out" || fail "remote prebuilt install output: $(cat "$TMP/prebuilt-add.out")"
XDG_CONFIG_HOME="$PREBUILT_XDG" "$BIN" plugin list --json | python3 -c '
import json,sys
p=json.load(sys.stdin)["plugins"][0]
assert p["origin"] == "prebuilt", p
assert p["prebuilt"]["release_tag"] == "v0.1.0", p
assert p["prebuilt"]["offline"] is False, p
assert p["target"] == p["prebuilt"]["target"], p
'
out=$(PATH="/usr/bin:/bin" XDG_CONFIG_HOME="$PREBUILT_XDG" "$BIN" fixture-cli echo --text hi)
[[ "$out" == "fixture-cli:echo:hi" ]] || fail "prebuilt plugin did not run: $out"
# Fault quarantine applies identically to prebuilt plugins and recovers on next run.
set +e
FIXTURE_PANIC_HOOK=cli.dispatch.before XDG_CONFIG_HOME="$PREBUILT_XDG" "$BIN" fixture-cli echo >/dev/null 2>"$TMP/prebuilt-fault.err"
pcode=$?
set -e
[[ $pcode -ne 0 ]] || fail "faulted prebuilt plugin returned success"
grep -qi "panic\|fault" "$TMP/prebuilt-fault.err" || fail "prebuilt fault not reported"
PATH="/usr/bin:/bin" XDG_CONFIG_HOME="$PREBUILT_XDG" "$BIN" fixture-cli echo >/dev/null || fail "prebuilt plugin did not recover on fresh process"
pass "prebuilt remote install without cargo/rustc + run/fault quarantine"

# Offline local archive install works with network server stopped/no toolchain.
PREBUILT_OFF_XDG="$TMP/prebuilt-off-xdg"
mkdir -p "$PREBUILT_OFF_XDG/tarpi"
env -u TARPI_PREBUILT_RELEASE_BASE_URL PATH="/usr/bin:/bin" XDG_CONFIG_HOME="$PREBUILT_OFF_XDG" \
  "$BIN" plugin add "$FIXTURE_ARCHIVE" --prebuilt --quiet >"$TMP/prebuilt-off.out" 2>"$TMP/prebuilt-off.err"
grep -q "prebuilt offline" "$TMP/prebuilt-off.out" || fail "offline prebuilt output: $(cat "$TMP/prebuilt-off.out")"
XDG_CONFIG_HOME="$PREBUILT_OFF_XDG" "$BIN" plugin list --json | python3 -c '
import json,sys
p=json.load(sys.stdin)["plugins"][0]
assert p["origin"] == "prebuilt" and p["prebuilt"]["offline"] is True, p
assert p["prebuilt"]["release_tag"] is None, p
assert p["commit"] == "'"$FIXTURE_COMMIT"'", p
'
out=$(PATH="/usr/bin:/bin" XDG_CONFIG_HOME="$PREBUILT_OFF_XDG" "$BIN" fixture-cli echo --text off)
[[ "$out" == "fixture-cli:echo:off" ]] || fail "offline prebuilt plugin did not run: $out"
pass "offline prebuilt archive install"

# Grouped repository member tags <member-dir>-v<version> with one combined metadata lookup per tag.
PREBUILT_GROUP_XDG="$TMP/prebuilt-group-xdg"
mkdir -p "$PREBUILT_GROUP_XDG/tarpi"
PATH="/usr/bin:/bin" XDG_CONFIG_HOME="$PREBUILT_GROUP_XDG" TARPI_PREBUILT_RELEASE_BASE_URL="$PREBUILT_BASE" \
  "$BIN" plugin add "file://$TMP/group-src" --all --prebuilt --quiet >"$TMP/prebuilt-group.out" 2>"$TMP/prebuilt-group.err"
XDG_CONFIG_HOME="$PREBUILT_GROUP_XDG" "$BIN" plugin list --json | python3 -c '
import json,sys
ps=json.load(sys.stdin)["plugins"]
assert len(ps)==2, ps
tags={p["plugin"]: p["prebuilt"]["release_tag"] for p in ps}
assert any("plugin1" in k and v=="plugin1-v0.1.0" for k,v in tags.items()), tags
assert any("plugin2" in k and v=="plugin2-v0.1.0" for k,v in tags.items()), tags
'
grep -q "GET /plugin1-v0.1.0/prebuilt.json" "$TMP/prebuilt-http.log" || fail "missing grouped plugin1 metadata request"
grep -q "GET /plugin2-v0.1.0/prebuilt.json" "$TMP/prebuilt-http.log" || fail "missing grouped plugin2 metadata request"
pass "grouped repository prebuilt member tags + combined metadata"

# Disabled gates never init/fetch prebuilt binaries; management stays available.
REQ_BEFORE=$(wc -l < "$TMP/prebuilt-http.log")
set +e
FIXTURE_MARKER="$TMP/prebuilt-disabled-marker" TARPI_DISABLE_PLUGINS=1 \
  XDG_CONFIG_HOME="$PREBUILT_XDG" "$BIN" fixture-cli echo >/dev/null 2>&1; dcode=$?
set -e
[[ $dcode -ne 0 ]] || fail "disabled prebuilt plugin command ran"
[[ ! -e "$TMP/prebuilt-disabled-marker" ]] || fail "disabled prebuilt plugin init ran"
FIXTURE_MARKER="$TMP/prebuilt-disabled-marker2" XDG_CONFIG_HOME="$PREBUILT_XDG" \
  "$BIN" --disable-plugins fixture-cli echo >/dev/null 2>&1 || true
[[ ! -e "$TMP/prebuilt-disabled-marker2" ]] || fail "flag-disabled prebuilt plugin init ran"
REQ_AFTER=$(wc -l < "$TMP/prebuilt-http.log")
[[ "$REQ_BEFORE" == "$REQ_AFTER" ]] || fail "disabled run fetched prebuilt assets ($REQ_BEFORE -> $REQ_AFTER)"
TARPI_DISABLE_PLUGINS=1 XDG_CONFIG_HOME="$PREBUILT_XDG" "$BIN" plugin list --json | grep -q '"origin": "prebuilt"' || fail "management under disable gate"
pass "prebuilt disable gates and management"

# --- malformed wire-protocol responses ---
cp -r tests/fixtures/malformed-plugin "$TMP/malformed-src"
rm -rf "$TMP/malformed-src/target" "$TMP/malformed-src/.git"
sed -i "s#path = \"../../../crates/tarpi-plugin-protocol\"#path = \"$ROOT/crates/tarpi-plugin-protocol\"#" "$TMP/malformed-src/Cargo.toml"
git -C "$TMP/malformed-src" init -q -b main
git -C "$TMP/malformed-src" -c user.email=t@e -c user.name=T add -A
git -C "$TMP/malformed-src" -c user.email=t@e -c user.name=T commit -qm init
"$BIN" plugin add "file://$TMP/malformed-src" >/dev/null
# A malformed hook response must fault/quarantine only that plugin, not crash the host.
"$BIN" fixture-cli echo >/dev/null || fail "malformed hook response broke host"
log="$XDG_CONFIG_HOME/tarpi/plugins/cache/logs/plugin-org.example.malformed.log"
[[ -f "$log" ]] && grep -Eqi "plugin faulted.*malformed JSON|malformed hook response" "$log" || fail "malformed hook response not logged/faulted"
# verify runtime log records the fault
# A malformed init response must fail that plugin's load while the host continues.
MALFORMED_INIT=1 "$BIN" fixture-cli echo >/dev/null || fail "malformed init response broke host"
grep -Eqi "load failed.*malformed JSON|malformed init response" "$log" || fail "malformed init response not logged"
"$BIN" plugin remove "file://$TMP/malformed-src" >/dev/null
pass "malformed hook/init wire-protocol responses contained"

# CLI command help/args/passthrough/exit code
"$BIN" fixture-cli --help | grep -q "fixture-cli" || fail "plugin CLI help"
out="$("$BIN" fixture-cli echo --text hi -- a b 2>"$TMP/err")"
[[ "$out" == "fixture-cli:echo:hi" ]] || fail "CLI stdout: $out"
grep -q "passthrough=2" "$TMP/err" || fail "CLI passthrough"
set +e
"$BIN" fixture-cli fail >"$TMP/out" 2>"$TMP/err"; code=$?
set -e
[[ $code -eq 3 ]] || fail "CLI exit code $code"
grep -q "fixture cli failure" "$TMP/err" || fail "CLI stderr"
pass "plugin CLI help/args/passthrough/exit"
# Interactive plugin CLI: launches the plugin screen in a host terminal session,
# routes Esc through the plugin surface, and restores the terminal. Also sends
# rapid key input and resize signals to exercise the plugin TUI loop.
python3 - "$BIN" "$XDG_CONFIG_HOME" "$TMP" <<'PYCT'
import fcntl, os, pty, select, struct, sys, termios, time
binp, xdg, tmp = sys.argv[1], sys.argv[2], sys.argv[3]
log = os.path.join(tmp, "surface.log")
env = {**os.environ, "XDG_CONFIG_HOME": xdg, "TERM": "xterm-256color", "FIXTURE_SURFACE_LOG": log}
pid, fd = pty.fork()
if pid == 0:
    os.execve(binp, [binp, "fixture-tui"], env)
out = b""
deadline = time.time() + 2.0
while time.time() < deadline:
    r, _, _ = select.select([fd], [], [], 0.1)
    if r:
        try: out += os.read(fd, 65536)
        except OSError: break
if not os.path.exists(log):
    os.kill(pid, 9); raise SystemExit("interactive plugin screen did not render")
# Rapid input + resize stress before closing.
for i in range(30):
    os.write(fd, b"x")
    winsz = struct.pack("HHHH", 12 + (i % 10), 40 + (i % 20), 0, 0)
    try:
        fcntl.ioctl(fd, termios.TIOCSWINSZ, winsz)
        os.kill(pid, 28)  # SIGWINCH
    except OSError:
        pass
    time.sleep(0.005)
os.write(fd, b"\x1b")
status = None
deadline = time.time() + 3.0
while time.time() < deadline:
    r, _, _ = select.select([fd], [], [], 0.1)
    if r:
        try: out += os.read(fd, 65536)
        except OSError: pass
    p, st = os.waitpid(pid, os.WNOHANG)
    if p:
        status = os.waitstatus_to_exitcode(st); break
if status is None:
    os.kill(pid, 9); raise SystemExit("interactive TUI did not exit on Esc")
if status != 0: raise SystemExit(f"interactive TUI exit {status}")
logtxt = open(log).read()
if "render:fixture_screen" not in logtxt or "event:fixture_screen" not in logtxt:
    raise SystemExit(f"plugin surface callbacks missing: {logtxt!r}")
PYCT
pass "interactive plugin CLI TUI launch/rapid input+resize/Esc/restore"

# Fault injection: worker panic is contained by the ABI boundary and reported.
set +e
FIXTURE_CLI_PANIC=1 "$BIN" fixture-cli echo >"$TMP/panic.out" 2>"$TMP/panic.err"; pcode=$?
set -e
[[ $pcode -ne 0 ]] || fail "worker panic returned success"
grep -qi "panic\|fault" "$TMP/panic.err" || fail "worker panic not reported: $(cat "$TMP/panic.err")"
# Hook panic quarantines the plugin's callbacks; the CLI call fails visibly, process survives.
set +e
FIXTURE_PANIC_HOOK=cli.dispatch.before "$BIN" fixture-cli echo >"$TMP/hook.out" 2>"$TMP/hook.err"; hcode=$?
set -e
[[ $hcode -ne 0 ]] || fail "hook panic returned success"
grep -qi "panic\|fault" "$TMP/hook.err" || fail "hook panic not reported: $(cat "$TMP/hook.err")"
# A quarantine on one process does not persist to the next run.
"$BIN" fixture-cli echo >/dev/null || fail "plugin did not recover on fresh process"
pass "fault injection: hook/worker panic containment"

# Worker deadline/timeout: a slow CLI worker times out without wedging the host.
set +e
TARPI_PLUGIN_CLI_TIMEOUT_MS=150 FIXTURE_CLI_SLEEP_MS=800 "$BIN" fixture-cli echo >"$TMP/timeout.out" 2>"$TMP/timeout.err"; tcode=$?
set -e
[[ $tcode -ne 0 ]] || fail "timeout returned success"
grep -qi "timed out\|timeout\|deadline" "$TMP/timeout.err" || fail "timeout not reported: $(cat "$TMP/timeout.err")"
"$BIN" fixture-cli echo >/dev/null || fail "plugin host wedged after timeout"
pass "worker deadline/timeout and recovery"

# Tampered artifact checksum is refused without crashing the host.
so_real="$(find "$XDG_CONFIG_HOME/tarpi/plugins/store/org.example.fixture" -name plugin.so | head -1)"
cp "$so_real" "$TMP/plugin.so.bak"
printf 'corrupt' >> "$so_real"
"$BIN" plugin list | grep -qi "checksum\|missing artifact\|bad" || fail "tampered artifact not reported"
set +e
"$BIN" fixture-cli echo >/dev/null 2>"$TMP/tamper.err"; tamcode=$?
set -e
[[ $tamcode -ne 0 ]] || fail "tampered artifact loaded"
cp "$TMP/plugin.so.bak" "$so_real"
pass "tampered artifact rejected and restored"


# Corrupt registry fails closed (loads nothing) and management remains available.
cp "$XDG_CONFIG_HOME/tarpi/plugins/registry.json" "$TMP/registry.bak"
printf '{ broken\n' > "$XDG_CONFIG_HOME/tarpi/plugins/registry.json"
set +e
"$BIN" fixture-cli echo >"$TMP/corrupt.out" 2>"$TMP/corrupt.err"; ccode=$?
set -e
[[ $ccode -ne 0 ]] || fail "corrupt registry still loaded plugin"
grep -qi "not loaded\|unknown\|character" "$TMP/corrupt.err" || fail "corrupt registry error unclear"
set +e
"$BIN" plugin list >"$TMP/list-corrupt.out" 2>"$TMP/list-corrupt.err"; lcode=$?
set -e
[[ $lcode -ne 0 ]] || fail "plugin list silently accepted corrupt registry"
mv "$TMP/registry.bak" "$XDG_CONFIG_HOME/tarpi/plugins/registry.json"
pass "corrupt registry fails closed and recovers"

# Missing artifact: health reports it and the plugin is skipped without crashing tarpi.
so="$(find "$XDG_CONFIG_HOME/tarpi/plugins/store/org.example.fixture" -name plugin.so | head -1)"
mv "$so" "$so.bak"
"$BIN" plugin list | grep -qi "missing artifact" || fail "missing artifact not reported"
set +e
"$BIN" fixture-cli echo >/dev/null 2>&1; mcode=$?
set -e
[[ $mcode -ne 0 ]] || fail "plugin with missing artifact ran"
mv "$so.bak" "$so"
pass "missing artifact handling"


# Disable gate: command hidden and marker never written
set +e
FIXTURE_MARKER="$TMP/disabled-marker" "$BIN" --disable-plugins fixture-cli echo >/dev/null 2>&1; code=$?
set -e
[[ $code -ne 0 ]] || fail "disabled plugin command still ran"
[[ ! -e "$TMP/disabled-marker" ]] || fail "disabled plugin init ran"
FIXTURE_MARKER="$TMP/marker" "$BIN" fixture-cli echo >/dev/null
[[ -e "$TMP/marker" ]] || fail "enabled plugin did not init"
TARPI_DISABLE_PLUGINS=1 "$BIN" plugin list | grep -q "$TMP/fixture-src" || fail "management under gate"
pass "disable gates and management"

# Persisted switch / per-plugin toggle
"$BIN" plugin disable "file://$TMP/fixture-src" >/dev/null
"$BIN" plugin list | grep -q "$TMP/fixture-src" || fail "disabled plugin still listed"
"$BIN" plugin enable "file://$TMP/fixture-src" >/dev/null
"$BIN" plugin disable --all >/dev/null
"$BIN" plugin list | grep -q "master switch: disabled" || fail "master switch"
"$BIN" plugin enable --all >/dev/null
pass "per-plugin and master switch"

# Fixture sync provider + category scope parse + fixture hook
cat > "$XDG_CONFIG_HOME/tarpi/config.yaml" <<YAML
sync:
  use: fixture-sync
  fixture-sync:
    root: test
YAML
"$BIN" sync --status | grep -q "fixture sync ok" || fail "fixture sync status"
"$BIN" fixture-sync --status | grep -q "fixture sync ok" || fail "provider-declared CLI alias status"
"$BIN" sync --set-items chat,x.org.example.fixture.data >/dev/null
"$BIN" sync --once | grep -q "fixture-sync" || fail "fixture sync once"
set +e
"$BIN" --disable-plugins sync --status >/dev/null 2>&1; code=$?
set -e
[[ $code -ne 0 ]] || fail "disabled provider should fail explicitly"
pass "fixture sync provider/category/disable guidance"

# --- server provider stays built-in and syncs core + plugin categories ---
SRV_XDG="$TMP/server-xdg"
CLI_XDG="$TMP/client-xdg"
mkdir -p "$SRV_XDG/tarpi/characters" "$CLI_XDG/tarpi"
XDG_CONFIG_HOME="$SRV_XDG" "$BIN" plugin add "file://$TMP/fixture-src" --quiet >/dev/null 2>"$TMP/quiet-add.err"
[[ ! -s "$TMP/quiet-add.err" ]] || fail "--quiet emitted output: $(cat "$TMP/quiet-add.err")"
XDG_CONFIG_HOME="$CLI_XDG" "$BIN" plugin add "file://$TMP/fixture-src" >/dev/null 2>/dev/null
PORT="$(python3 - <<'PYPORT'
import socket
s=socket.socket(); s.bind(('127.0.0.1',0)); print(s.getsockname()[1]); s.close()
PYPORT
)"
cat > "$SRV_XDG/tarpi/config.yaml" <<YAML
sync:
  server:
    serve_url: 127.0.0.1:$PORT
    serve_trust_all: true
    encrypted: false
    items: [chat, x.org.example.fixture.data]
YAML
cat > "$CLI_XDG/tarpi/config.yaml" <<YAML
sync:
  use: server
  server:
    serve_url: 127.0.0.1:$PORT
    serve_trust_all: true
    encrypted: false
YAML
mkdir -p "$SRV_XDG/tarpi/plugins/data/org.example.fixture/sync/data"
printf '{"name":"ServerAlice"}\n' > "$SRV_XDG/tarpi/characters/alice.json"
printf 'hello SECRET server\n' > "$SRV_XDG/tarpi/plugins/data/org.example.fixture/sync/data/a.txt"
XDG_CONFIG_HOME="$SRV_XDG" "$BIN" serve --local --port "$PORT" >"$TMP/serve.log" 2>&1 &
SERVE_PID=$!
sleep 1
set +e
XDG_CONFIG_HOME="$CLI_XDG" timeout 6 "$BIN" connect --use server </dev/null >"$TMP/connect.log" 2>&1
set -e
kill "$SERVE_PID" 2>/dev/null || true
wait "$SERVE_PID" 2>/dev/null || true
grep -q "hello REDACTED server" "$CLI_XDG/tarpi/plugins/data/org.example.fixture/sync/data/a.txt" || fail "server category sync"
grep -q '"ServerAlice"' "$CLI_XDG/tarpi/remote/127.0.0.1-$PORT/characters/alice.json" || fail "server core sync"
grep -q "x.org.example.fixture.data" "$TMP/serve.log" || fail "server advertised category"
if find "$CLI_XDG/tarpi/remote" \( -name registry.json -o -name '*.so' -o -name '*.dll' -o -name '*.dylib' \) | grep -q .; then
  fail "plugin binaries or registry synced into remote"
fi
pass "built-in server sync with core + plugin category"

# --- Git sync plugin (if sibling repo exists) ---
GITPLUGIN="${TARPI_GIT_SYNC_REPO:-$ROOT/../tarpi-plugins/tarpi-git-sync}"
if [[ ! -f "$GITPLUGIN/Cargo.toml" && -f "$ROOT/../tarpi-git-sync/Cargo.toml" ]]; then
  GITPLUGIN="$ROOT/../tarpi-git-sync"
fi
if [[ -d "$GITPLUGIN" && -f "$GITPLUGIN/Cargo.toml" ]]; then
  cp -r "$GITPLUGIN" "$TMP/gitsync-src"
  rm -rf "$TMP/gitsync-src/target" "$TMP/gitsync-src/.git"
  python3 - "$TMP/gitsync-src/Cargo.toml" "$ROOT/crates/tarpi-plugin" <<'PY'
import re,sys
p,sdk=sys.argv[1],sys.argv[2]
s=open(p).read()
s=re.sub(r'tarpi-plugin\s*=\s*\{[^}]*\}', f'tarpi-plugin = {{ path = "{sdk}" }}', s)
open(p,'w').write(s)
PY
  git -C "$TMP/gitsync-src" init -q -b main
  git -C "$TMP/gitsync-src" -c user.email=t@e -c user.name=T add -A
  git -C "$TMP/gitsync-src" -c user.email=t@e -c user.name=T commit -qm init
  git init -q --bare "$TMP/remote.git"

  for dev in A B; do
    x="$TMP/dev$dev/xdg"
    mkdir -p "$x/tarpi/characters"
    XDG_CONFIG_HOME="$x" "$BIN" plugin add "file://$TMP/gitsync-src" >/dev/null
    cat > "$x/tarpi/config.yaml" <<YAML
sync:
  use: git
  git:
    remote: file://$TMP/remote.git
    branch: main
YAML
  done
  printf '{"name":"Alice","description":"hello"}\n' > "$TMP/devA/xdg/tarpi/characters/alice.json"
  XDG_CONFIG_HOME="$TMP/devA/xdg" "$BIN" sync --set-items chat,config >/dev/null
  XDG_CONFIG_HOME="$TMP/devA/xdg" "$BIN" sync --once >/dev/null
  git --git-dir="$TMP/remote.git" ls-tree -r --name-only refs/heads/main | grep -q "characters/alice.json" || fail "git push remote tree"
  XDG_CONFIG_HOME="$TMP/devB/xdg" "$BIN" sync --once --provider git >/dev/null
  grep -q '"hello"' "$TMP/devB/xdg/tarpi/characters/alice.json" || fail "git pull B"
  printf '{"name":"Alice","description":"changed B"}\n' > "$TMP/devB/xdg/tarpi/characters/alice.json"
  XDG_CONFIG_HOME="$TMP/devB/xdg" "$BIN" sync --once >/dev/null
  XDG_CONFIG_HOME="$TMP/devA/xdg" "$BIN" sync --once >/dev/null
  grep -q 'changed B' "$TMP/devA/xdg/tarpi/characters/alice.json" || fail "git pull A"
  XDG_CONFIG_HOME="$TMP/devA/xdg" "$BIN" git-sync --status | grep -q "provider: git" || fail "git-sync compat status"
  # no-plugin explicit git request fails with guidance
  export XDG_CONFIG_HOME="$TMP/devC/xdg"
  mkdir -p "$XDG_CONFIG_HOME/tarpi"
  cat > "$XDG_CONFIG_HOME/tarpi/config.yaml" <<YAML
sync:
  use: git
  git:
    remote: file://$TMP/remote.git
YAML
  set +e
  "$BIN" sync --status >"$TMP/no-plugin" 2>&1; code=$?
  set -e
  [[ $code -ne 0 ]] || fail "git provider without plugin scored success"
  grep -q "registers sync provider \`git\`" "$TMP/no-plugin" || fail "missing provider guidance"
  ! grep -qE "tarpi-git-sync|qxb3/tarpi-plugins" "$TMP/no-plugin" || fail "guidance leaked plugin package detail"
  pass "git plugin sync/status/provider-independent guidance"
else
  echo "skip - git plugin repo not present at $GITPLUGIN"
fi

echo "all plugin E2E checks passed"

#!/usr/bin/env bash
# Repeatable plugin overhead benchmark and perf budget gate.
#   scripts/plugin_bench.sh                 print Markdown table
#   scripts/plugin_bench.sh --check         enforce zero/disabled/active budgets
#   TARPI_BASELINE_BIN=/path/to/pre-plugin scripts/plugin_bench.sh [--check]
set -euo pipefail
cd "$(dirname "$0")/.."
ROOT="$(pwd)"
CHECK=0
for arg in "$@"; do
  case "$arg" in
    --check) CHECK=1 ;;
    *) echo "usage: $0 [--check]" >&2; exit 2 ;;
  esac
done
BIN="${TARPI_BIN:-$ROOT/target/release/tarpi}"
[[ -x "$BIN" ]] || BIN="$ROOT/target/debug/tarpi"
[[ -x "$BIN" ]] || { cargo build -q; BIN="$ROOT/target/debug/tarpi"; }
TMP="$(mktemp -d "${TMPDIR:-/tmp}/tarpi-bench.XXXXXX")"
trap 'rm -rf "$TMP"' EXIT
python3 - "$BIN" "$TMP" "$CHECK" "$ROOT" "${TARPI_BASELINE_BIN:-}" <<'PY'
import os, shutil, statistics, subprocess, sys, time
binp, tmp, check, root, baseline = sys.argv[1], sys.argv[2], int(sys.argv[3]), sys.argv[4], sys.argv[5]
failures = []

def fail(msg):
    failures.append(msg)

def run_time(args, env, n=20):
    full = {**os.environ, **(env or {})}
    ts = []
    code = 0
    for _ in range(n):
        t = time.perf_counter()
        p = subprocess.run([binp, *args], env=full, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        ts.append((time.perf_counter() - t) * 1000.0)
        code = p.returncode
    if code != 0:
        raise RuntimeError(f"command failed ({code}): {args}")
    return statistics.median(ts)

def git(cwd, *args):
    subprocess.run(["git", *args], cwd=cwd, check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)

def setup_fixture_xdg():
    src = os.path.join(tmp, "fixture-src")
    shutil.copytree(os.path.join(root, "tests/fixtures/fixture-plugin"), src)
    for p in [os.path.join(src, "target"), os.path.join(src, ".git")]:
        shutil.rmtree(p, ignore_errors=True)
    cargo = os.path.join(src, "Cargo.toml")
    with open(cargo) as f:
        text = f.read()
    text = text.replace('path = "../../../crates/tarpi-plugin"', f'path = "{root}/crates/tarpi-plugin"')
    with open(cargo, "w") as f:
        f.write(text)
    git(src, "init", "-q", "-b", "main")
    git(src, "config", "user.email", "bench@example.invalid")
    git(src, "config", "user.name", "bench")
    git(src, "add", "-A")
    git(src, "commit", "-qm", "bench fixture")
    xdg = os.path.join(tmp, "xdg-fixture")
    os.makedirs(os.path.join(xdg, "tarpi"), exist_ok=True)
    env = {**os.environ, "XDG_CONFIG_HOME": xdg}
    subprocess.run([binp, "plugin", "add", f"file://{src}"], env=env, check=True,
                   stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    return src, xdg

def package_fixture_prebuilt(src, xdg_fx):
    import gzip, hashlib, io, json, tarfile, tomllib
    commit = subprocess.check_output(["git", "-C", src, "rev-parse", "HEAD"], text=True).strip()
    reg = json.load(open(os.path.join(xdg_fx, "tarpi", "plugins", "registry.json")))
    entry = reg["plugins"]["org.example.fixture"]
    target = entry["build"]["target"]
    binary = open(os.path.join(xdg_fx, "tarpi", "plugins", entry["artifact"]), "rb").read()
    with open(os.path.join(src, "tarpi-plugin.toml"), "rb") as f:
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
    buf = io.BytesIO()
    with gzip.GzipFile(filename="", mode="wb", fileobj=buf, mtime=0) as gz:
        with tarfile.open(fileobj=gz, mode="w", format=tarfile.GNU_FORMAT) as tf:
            for name, data, mode in [
                (f"plugin.{ext}", binary, 0o755),
                ("manifest.json", manifest_bytes, 0o644),
                ("build.json", build_bytes, 0o644),
            ]:
                ti = tarfile.TarInfo(name)
                ti.size = len(data); ti.mtime = 0; ti.mode = mode
                ti.uid = 0; ti.gid = 0; ti.uname = ""; ti.gname = ""
                tf.addfile(ti, io.BytesIO(data))
    path = os.path.join(tmp, f"fixture-prebuilt-{target}.tar.gz")
    with open(path, "wb") as f:
        f.write(buf.getvalue())
    return path

def time_source_install():
    xdg = os.path.join(tmp, "xdg-source-bench")
    os.makedirs(os.path.join(xdg, "tarpi"), exist_ok=True)
    env = {**os.environ, "XDG_CONFIG_HOME": xdg}
    t = time.perf_counter()
    subprocess.run([binp, "plugin", "add", f"file://{os.path.join(tmp, 'fixture-src')}"],
                   env=env, check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    return (time.perf_counter() - t) * 1000.0

def install_prebuilt_once(archive, idx):
    xdg = os.path.join(tmp, f"xdg-prebuilt-{idx}")
    os.makedirs(os.path.join(xdg, "tarpi"), exist_ok=True)
    # Prove prebuilt install does not need a Rust toolchain on PATH.
    env = {**os.environ, "XDG_CONFIG_HOME": xdg, "PATH": "/usr/bin:/bin"}
    t = time.perf_counter()
    subprocess.run([binp, "plugin", "add", archive, "--prebuilt", "--quiet"],
                   env=env, check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    return (time.perf_counter() - t) * 1000.0, xdg

xdg0 = os.path.join(tmp, "xdg0")
os.makedirs(os.path.join(xdg0, "tarpi"), exist_ok=True)
env0 = {"XDG_CONFIG_HOME": xdg0}
env_dis = {"XDG_CONFIG_HOME": xdg0, "TARPI_DISABLE_PLUGINS": "1"}

no_plugin = run_time(["--help"], env0)
no_plugin_list = run_time(["plugin", "list"], env0)
flag_disabled = run_time(["--disable-plugins", "--help"], env0)
env_disabled = run_time(["--help"], env_dis)
env_disabled_list = run_time(["plugin", "list"], env_dis)

fixture_src, xdg_fx = setup_fixture_xdg()
env_fx = {"XDG_CONFIG_HOME": xdg_fx}
active_help = run_time(["fixture-cli", "--help"], env_fx)
active_echo = run_time(["fixture-cli", "echo", "--text", "hi"], env_fx)
prebuilt_archive = package_fixture_prebuilt(fixture_src, xdg_fx)
source_install_ms = time_source_install()
prebuilt_times = []
prebuilt_xdg = None
for i in range(5):
    ms, xdg_i = install_prebuilt_once(prebuilt_archive, i)
    prebuilt_times.append(ms)
    if prebuilt_xdg is None:
        prebuilt_xdg = xdg_i
prebuilt_install_ms = statistics.median(prebuilt_times)
env_prebuilt = {"XDG_CONFIG_HOME": prebuilt_xdg}
prebuilt_active_help = run_time(["fixture-cli", "--help"], env_prebuilt)
subprocess.run([binp, "plugin", "disable", "--all"], env={**os.environ, **env_fx}, check=True,
               stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
registry_disabled = run_time(["--help"], env_fx)

rows = [
    ("No plugins", "`--help` startup", no_plugin),
    ("No plugins", "`plugin list`", no_plugin_list),
    ("`--disable-plugins`", "`--help` startup", flag_disabled),
    ("`TARPI_DISABLE_PLUGINS=1`", "`--help` startup", env_disabled),
    ("`TARPI_DISABLE_PLUGINS=1`", "`plugin list`", env_disabled_list),
    ("Registry present, master disabled", "`--help` startup", registry_disabled),
    ("Fixture plugin active", "`fixture-cli --help` (cdylib load+init)", active_help),
    ("Fixture plugin active", "`fixture-cli echo --text hi`", active_echo),
    ("Fixture source build", "`plugin add file:///fixture-src`", source_install_ms),
    ("Fixture prebuilt install", "`plugin add archive.tar.gz --prebuilt` (no cargo)", prebuilt_install_ms),
    ("Fixture prebuilt active", "`fixture-cli --help` (cdylib load+init)", prebuilt_active_help),
]
print("| Mode | Command | median ms |")
print("| --- | --- | ---: |")
for mode, cmd, ms in rows:
    print(f"| {mode} | {cmd} | {ms:.2f} |")
print()
print(f"- binary size: {os.path.getsize(binp)} bytes")
# Registry size and active fixture cdylib footprint.
reg = os.path.join(xdg_fx, "tarpi", "plugins", "registry.json")
if os.path.exists(reg):
    print(f"- fixture registry size: {os.path.getsize(reg)} bytes")
store = os.path.join(xdg_fx, "tarpi", "plugins", "store")
for dp, _, files in os.walk(store):
    for name in files:
        if name.endswith((".so", ".dll", ".dylib")):
            print(f"- fixture cdylib size: {os.path.getsize(os.path.join(dp, name))} bytes")

baseline_help = None
if baseline:
    if not os.path.isfile(baseline):
        raise SystemExit(f"baseline binary not found: {baseline}")
    benv = {**os.environ, "XDG_CONFIG_HOME": xdg0}
    ts = []
    for _ in range(20):
        t = time.perf_counter()
        p = subprocess.run([baseline, "--help"], env=benv, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        if p.returncode != 0:
            raise SystemExit("baseline --help failed")
        ts.append((time.perf_counter() - t) * 1000.0)
    baseline_help = statistics.median(ts)
    bsize = os.path.getsize(baseline)
    print()
    print("| Pre-plugin vs current | baseline (9809cf2) | current | delta |")
    print("| --- | ---: | ---: | ---: |")
    print(f"| `--help` startup (ms) | {baseline_help:.2f} | {no_plugin:.2f} | {(no_plugin - baseline_help):+.2f} ms ({(no_plugin / baseline_help - 1.0) * 100:+.1f}%) |")
    print(f"| release binary size (bytes) | {bsize} | {os.path.getsize(binp)} | {os.path.getsize(binp) - bsize:+d} |")

print()
if baseline_help is not None:
    zero_budget = min(50.0, baseline_help * 1.50 + 2.0)
else:
    zero_budget = 50.0
active_budget = max(300.0, no_plugin * 20.0)
# No-plugin/disabled overhead budgets.
for label, value in [
    ("no-plugin startup", no_plugin),
    ("--disable-plugins startup", flag_disabled),
    ("TARPI_DISABLE_PLUGINS startup", env_disabled),
    ("registry-present all-disabled startup", registry_disabled),
    ("no-plugin plugin-list", no_plugin_list),
]:
    if value > zero_budget:
        fail(f"{label} {value:.2f} ms exceeds zero/disabled budget {zero_budget:.2f} ms")
if (flag_disabled - no_plugin) > max(2.0, no_plugin * 0.25):
    fail(f"--disable-plugins adds {flag_disabled - no_plugin:.2f} ms over no-plugin startup")
if (registry_disabled - no_plugin) > max(2.5, no_plugin * 0.30):
    fail(f"registry-present disabled adds {registry_disabled - no_plugin:.2f} ms over no-plugin startup")
if active_help > active_budget:
    fail(f"active plugin startup {active_help:.2f} ms exceeds budget {active_budget:.2f} ms")
if active_help - no_plugin > 120.0:
    fail(f"active plugin overhead {active_help - no_plugin:.2f} ms exceeds 120 ms active budget")
if active_echo > active_help + 80.0 + 0.5 * active_help:
    fail(f"active plugin command {active_echo:.2f} ms regressed vs startup {active_help:.2f} ms")
if prebuilt_active_help > active_budget:
    fail(f"prebuilt active plugin startup {prebuilt_active_help:.2f} ms exceeds budget {active_budget:.2f} ms")
if prebuilt_active_help - no_plugin > 120.0:
    fail(f"prebuilt active plugin overhead {prebuilt_active_help - no_plugin:.2f} ms exceeds 120 ms")
if prebuilt_install_ms > max(2000.0, source_install_ms):
    fail(f"prebuilt install {prebuilt_install_ms:.2f} ms regressed vs source install {source_install_ms:.2f} ms / 2000 ms budget")
if os.path.getsize(binp) > 40 * 1024 * 1024:
    fail(f"release binary size {os.path.getsize(binp)} exceeds 40 MiB budget")

print(f"budget: zero/disabled <= {zero_budget:.2f} ms; active startup <= {active_budget:.2f} ms and <= no-plugin + 120 ms; prebuilt install <= max(2000 ms, source install); binary <= 40 MiB")
if failures:
    print("PERF CHECK FAILED:")
    for f in failures:
        print(f"  - {f}")
    if check:
        sys.exit(1)
else:
    print("PERF CHECK PASSED")
PY

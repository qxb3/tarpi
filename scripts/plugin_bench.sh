#!/usr/bin/env bash
# Repeatable plugin overhead baseline. Outputs Markdown table rows.
set -euo pipefail
cd "$(dirname "$0")/.."
ROOT="$(pwd)"
BIN="${TARPI_BIN:-$ROOT/target/release/tarpi}"
[[ -x "$BIN" ]] || BIN="$ROOT/target/debug/tarpi"
[[ -x "$BIN" ]] || { cargo build -q; BIN="$ROOT/target/debug/tarpi"; }
TMP="$(mktemp -d "${TMPDIR:-/tmp}/tarpi-bench.XXXXXX")"
trap 'rm -rf "$TMP"' EXIT
python3 - "$BIN" "$TMP" <<'PY'
import os,subprocess,time,statistics,sys,json
binp,tmp=sys.argv[1],sys.argv[2]
def run(args,env=None,n=20):
    full={**os.environ, **(env or {})}
    ts=[]
    for _ in range(n):
        t=time.perf_counter()
        p=subprocess.run([binp,*args],env=full,stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL)
        ts.append((time.perf_counter()-t)*1000)
        assert p.returncode==0 or args[:1]==["fixture-cli"], (args,p.returncode)
    return statistics.median(ts)
# no plugin registry
xdg0=os.path.join(tmp,'xdg0'); os.makedirs(os.path.join(xdg0,'tarpi'),exist_ok=True)
# disabled via flag uses same
print('| Mode | Command | median ms |')
print('| --- | --- | ---: |')
print(f'| no plugins | `--help` startup | {run(["--help"],{"XDG_CONFIG_HOME":xdg0}):.2f} |')
print(f'| no plugins | `plugin list` | {run(["plugin","list"],{"XDG_CONFIG_HOME":xdg0}):.2f} |')
print(f'| --disable-plugins | `--help` startup | {run(["--disable-plugins","--help"],{"XDG_CONFIG_HOME":xdg0}):.2f} |')
print(f'| env disabled | `plugin list` | {run(["plugin","list"],{"XDG_CONFIG_HOME":xdg0,"TARPI_DISABLE_PLUGINS":"1"}):.2f} |')
# binary/registry sizes
print()
print(f'- binary size: {os.path.getsize(binp)} bytes')
reg=os.path.join(tmp,'xdg-fixture','tarpi','plugins','registry.json')
# fixture installed externally? optional env benchmark fixture setup done by caller
for label,path in [('fixture registry', reg)]:
    if os.path.exists(path):
        print(f'- {label} size: {os.path.getsize(path)} bytes')
PY

#!/usr/bin/env bash
# End-to-end plugin checks with an isolated XDG_CONFIG_HOME and local file:// repos.
set -euo pipefail
cd "$(dirname "$0")/.."
ROOT="$(pwd)"
TMP="$(mktemp -d "${TMPDIR:-/tmp}/tarpi-plugin-e2e.XXXXXX")"
trap 'rm -rf "$TMP"' EXIT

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
"$BIN" plugin add "file://$TMP/fixture-src" >/dev/null
"$BIN" plugin list | grep -q org.example.fixture || fail "fixture not listed"
pass "fixture install/list"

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

# Disable gate: command hidden and marker never written
set +e
FIXTURE_MARKER="$TMP/disabled-marker" "$BIN" --disable-plugins fixture-cli echo >/dev/null 2>&1; code=$?
set -e
[[ $code -ne 0 ]] || fail "disabled plugin command still ran"
[[ ! -e "$TMP/disabled-marker" ]] || fail "disabled plugin init ran"
FIXTURE_MARKER="$TMP/marker" "$BIN" fixture-cli echo >/dev/null
[[ -e "$TMP/marker" ]] || fail "enabled plugin did not init"
TARPI_DISABLE_PLUGINS=1 "$BIN" plugin list | grep -q "org.example.fixture" || fail "management under gate"
pass "disable gates and management"

# Persisted switch / per-plugin toggle
"$BIN" plugin disable org.example.fixture >/dev/null
"$BIN" plugin list | grep -q "org.example.fixture" || fail "disabled plugin still listed"
"$BIN" plugin enable org.example.fixture >/dev/null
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
"$BIN" sync --set-items chat,x.org.example.fixture.data >/dev/null
"$BIN" sync --once | grep -q "fixture-sync" || fail "fixture sync once"
set +e
"$BIN" --disable-plugins sync --status >/dev/null 2>&1; code=$?
set -e
[[ $code -ne 0 ]] || fail "disabled provider should fail explicitly"
pass "fixture sync provider/category/disable guidance"

# --- Git sync plugin (if sibling repo exists) ---
GITPLUGIN="${TARPI_GIT_SYNC_REPO:-$ROOT/../tarpi-git-sync}"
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
  grep -q "tarpi-git-sync" "$TMP/no-plugin" || fail "missing provider guidance"
  pass "git plugin sync/status/connect-provider guidance"
else
  echo "skip - git plugin repo not present at $GITPLUGIN"
fi

echo "all plugin E2E checks passed"

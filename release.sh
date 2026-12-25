#!/usr/bin/env bash
# release.sh — bump the Cargo version, tag and push, wait for the GitHub
# Release workflow to finish, then update the AUR and AUR-BIN package files.
#
# Usage: ./release.sh <major|minor|patch>
set -euo pipefail

usage() {
    cat <<'USAGE'
Usage: ./release.sh <major|minor|patch>

Bumps the Cargo version, commits and tags vX.Y.Z, pushes main and the tag,
waits for the GitHub Actions Release workflow to succeed, then updates
AUR/PKGBUILD + AUR/.SRCINFO and AUR-BIN/PKGBUILD + AUR-BIN/.SRCINFO with the
new tarball/binary checksums and pushes that commit.
USAGE
}

if [[ $# -ne 1 ]]; then
    usage >&2
    exit 2
fi
case "$1" in
    -h|--help) usage; exit 0 ;;
    major|minor|patch) BUMP="$1" ;;
    *) echo "error: expected major, minor or patch (got '$1')" >&2; usage >&2; exit 2 ;;
esac

cd "$(dirname "$0")"
ROOT="$PWD"
REPO="${GITHUB_REPO:-$(gh repo view --json nameWithOwner -q .nameWithOwner 2>/dev/null || true)}"
WORKFLOW="release.yml"
BRANCH="main"
TAG=""
NEW_VERSION=""

log() { printf '==> %s\n' "$*"; }
die() { printf 'error: %s\n' "$*" >&2; exit 1; }

sha256_file() {
    if command -v sha256sum >/dev/null 2>&1; then
        sha256sum "$1" | awk '{print $1}'
    elif command -v shasum >/dev/null 2>&1; then
        shasum -a 256 "$1" | awk '{print $1}'
    else
        openssl dgst -sha256 "$1" | awk '{print $NF}'
    fi
}

valid_sha() {
    [[ "$1" =~ ^[0-9a-f]{64}$ ]]
}

command -v git >/dev/null 2>&1 || die "git is required"
command -v gh >/dev/null 2>&1 || die "GitHub CLI (gh) is required"
command -v curl >/dev/null 2>&1 || die "curl is required"
gh auth status >/dev/null 2>&1 || die "gh is not authenticated"
[ -n "$REPO" ] || die "could not determine GitHub repository (set GITHUB_REPO=owner/repo)"

# The release must start from a clean, up-to-date main branch.
if [ -n "$(git status --porcelain --untracked-files=no)" ]; then
    die "working tree has uncommitted tracked changes; commit or stash them first"
fi
CURRENT_BRANCH="$(git rev-parse --abbrev-ref HEAD)"
if [ "$CURRENT_BRANCH" != "$BRANCH" ]; then
    die "release from branch '$BRANCH' (currently on '$CURRENT_BRANCH')"
fi
log "fetching origin/$BRANCH"
git fetch origin "$BRANCH"
if ! git merge-base --is-ancestor "origin/$BRANCH" HEAD; then
    die "local $BRANCH is behind origin/$BRANCH; pull first"
fi

OLD_VERSION="$(awk -F'"' '
    /^\[package\]/ { in_pkg=1; next }
    /^\[/ { in_pkg=0 }
    in_pkg && /^version = / { print $2; exit }
' Cargo.toml)"
[[ "$OLD_VERSION" =~ ^([0-9]+)\.([0-9]+)\.([0-9]+)$ ]] || die "could not parse Cargo.toml package version '$OLD_VERSION'"
MAJOR="${BASH_REMATCH[1]}"
MINOR="${BASH_REMATCH[2]}"
PATCH="${BASH_REMATCH[3]}"
case "$BUMP" in
    major) MAJOR=$((MAJOR + 1)); MINOR=0; PATCH=0 ;;
    minor) MINOR=$((MINOR + 1)); PATCH=0 ;;
    patch) PATCH=$((PATCH + 1)) ;;
esac
NEW_VERSION="${MAJOR}.${MINOR}.${PATCH}"
TAG="v${NEW_VERSION}"

if git rev-parse -q --verify "refs/tags/$TAG" >/dev/null; then
    die "tag $TAG already exists locally"
fi
if [ -n "$(git ls-remote --tags origin "refs/tags/$TAG")" ]; then
    die "tag $TAG already exists on origin"
fi

log "bumping $OLD_VERSION -> $NEW_VERSION ($BUMP)"
sed -i -E "0,/^version = \"${OLD_VERSION}\"\$/s//version = \"${NEW_VERSION}\"/" Cargo.toml
awk -v v="$NEW_VERSION" '
    /^name = "tarpi"$/ { in_tarpi=1; print; next }
    in_tarpi && /^version = / { print "version = \"" v "\""; in_tarpi=0; next }
    { print }
' Cargo.lock > Cargo.lock.tmp
mv Cargo.lock.tmp Cargo.lock
grep -q "^version = \"${NEW_VERSION}\"$" Cargo.toml || die "failed to update Cargo.toml"
cargo metadata --locked --no-deps --format-version 1 >/dev/null || die "Cargo.lock does not match Cargo.toml"
git add Cargo.toml Cargo.lock
git commit -m "$TAG"
git tag -a "$TAG" -m "$TAG"
COMMIT="$(git rev-parse HEAD)"

log "pushing $BRANCH and $TAG to origin"
git push origin "$BRANCH"
git push origin "refs/tags/$TAG"

# Wait for the tag-triggered Release workflow to appear and finish.
log "waiting for GitHub Actions workflow $WORKFLOW for $COMMIT"
RUN_ID=""
for _ in $(seq 1 60); do
    RUN_ID="$(gh run list --workflow "$WORKFLOW" --event push --commit "$COMMIT" \
        --limit 5 --json databaseId --jq '.[0].databaseId // empty' 2>/dev/null || true)"
    [ -n "$RUN_ID" ] && break
    sleep 5
done
[ -n "$RUN_ID" ] || die "release workflow did not start for $COMMIT"

DEADLINE=$(( $(date +%s) + ${RELEASE_TIMEOUT_SECONDS:-2700} ))
while :; do
    read -r STATUS CONCLUSION <<<"$(gh run view "$RUN_ID" --json status,conclusion \
        --jq '[.status, (.conclusion // "")] | @tsv')"
    if [ "$STATUS" = "completed" ]; then
        if [ "$CONCLUSION" != "success" ]; then
            gh run view "$RUN_ID" || true
            die "release workflow concluded with '$CONCLUSION' (run $RUN_ID); AUR files were not updated"
        fi
        break
    fi
    if [ "$(date +%s)" -ge "$DEADLINE" ]; then
        die "timed out waiting for release workflow run $RUN_ID (still $STATUS)"
    fi
    printf '    workflow %s: %s\n' "$RUN_ID" "$STATUS"
    sleep 15
done
log "release workflow $RUN_ID succeeded"

TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT

log "downloading source tarball and LICENSE for $TAG"
curl -fsSL "https://github.com/${REPO}/archive/refs/tags/${TAG}.tar.gz" -o "$TMP/source.tar.gz"
curl -fsSL "https://raw.githubusercontent.com/${REPO}/${TAG}/LICENSE" -o "$TMP/LICENSE"
SOURCE_SHA="$(sha256_file "$TMP/source.tar.gz")"
LICENSE_SHA="$(sha256_file "$TMP/LICENSE")"
valid_sha "$SOURCE_SHA" || die "invalid source tarball checksum"
valid_sha "$LICENSE_SHA" || die "invalid LICENSE checksum"

log "downloading release asset checksums"
mkdir -p "$TMP/assets"
gh release download "$TAG" --dir "$TMP/assets" --clobber \
    -p "tarpi-x86_64-unknown-linux-gnu.sha256" \
    -p "tarpi-aarch64-unknown-linux-gnu.sha256" \
    -p "tarpi-armv7-unknown-linux-gnueabihf.sha256"
X86_SHA="$(awk 'NR==1 {print $1}' "$TMP/assets/tarpi-x86_64-unknown-linux-gnu.sha256")"
AARCH64_SHA="$(awk 'NR==1 {print $1}' "$TMP/assets/tarpi-aarch64-unknown-linux-gnu.sha256")"
ARMV7_SHA="$(awk 'NR==1 {print $1}' "$TMP/assets/tarpi-armv7-unknown-linux-gnueabihf.sha256")"
for sum in "$X86_SHA" "$AARCH64_SHA" "$ARMV7_SHA"; do
    valid_sha "$sum" || die "invalid release asset checksum '$sum'"
done

log "updating AUR and AUR-BIN package files"
sed -i -E "s|^pkgver=.*|pkgver=${NEW_VERSION}|" AUR/PKGBUILD
sed -i -E "s|^sha256sums=\(.*|sha256sums=('${SOURCE_SHA}')|" AUR/PKGBUILD
sed -i -E "s|^pkgver=.*|pkgver=${NEW_VERSION}|" AUR-BIN/PKGBUILD
sed -i -E "s|^sha256sums=\(.*|sha256sums=('${LICENSE_SHA}')|" AUR-BIN/PKGBUILD
sed -i -E "s|^sha256sums_x86_64=\(.*|sha256sums_x86_64=('${X86_SHA}')|" AUR-BIN/PKGBUILD
sed -i -E "s|^sha256sums_aarch64=\(.*|sha256sums_aarch64=('${AARCH64_SHA}')|" AUR-BIN/PKGBUILD
sed -i -E "s|^sha256sums_armv7h=\(.*|sha256sums_armv7h=('${ARMV7_SHA}')|" AUR-BIN/PKGBUILD

update_srcinfo_fallback() {
    local dir="$1"
    if [ "$dir" = "AUR" ]; then
        sed -i -E "s|^pkgver = .*|pkgver = ${NEW_VERSION}|" "$dir/.SRCINFO"
        sed -i -E "s|^source = .*|source = tarpi-${NEW_VERSION}.tar.gz::https://github.com/${REPO}/archive/refs/tags/${TAG}.tar.gz|" "$dir/.SRCINFO"
        sed -i -E "s|^sha256sums = .*|sha256sums = ${SOURCE_SHA}|" "$dir/.SRCINFO"
    else
        sed -i -E "s|^pkgver = .*|pkgver = ${NEW_VERSION}|" "$dir/.SRCINFO"
        sed -i -E "s|^source = .*|source = LICENSE::https://github.com/${REPO}/raw/${TAG}/LICENSE|" "$dir/.SRCINFO"
        sed -i -E "s|^sha256sums = .*|sha256sums = ${LICENSE_SHA}|" "$dir/.SRCINFO"
        sed -i -E "s|^source_x86_64 = .*|source_x86_64 = tarpi-${NEW_VERSION}-x86_64::https://github.com/${REPO}/releases/download/${TAG}/tarpi-x86_64-unknown-linux-gnu|" "$dir/.SRCINFO"
        sed -i -E "s|^sha256sums_x86_64 = .*|sha256sums_x86_64 = ${X86_SHA}|" "$dir/.SRCINFO"
        sed -i -E "s|^source_aarch64 = .*|source_aarch64 = tarpi-${NEW_VERSION}-aarch64::https://github.com/${REPO}/releases/download/${TAG}/tarpi-aarch64-unknown-linux-gnu|" "$dir/.SRCINFO"
        sed -i -E "s|^sha256sums_aarch64 = .*|sha256sums_aarch64 = ${AARCH64_SHA}|" "$dir/.SRCINFO"
        sed -i -E "s|^source_armv7h = .*|source_armv7h = tarpi-${NEW_VERSION}-armv7h::https://github.com/${REPO}/releases/download/${TAG}/tarpi-armv7-unknown-linux-gnueabihf|" "$dir/.SRCINFO"
        sed -i -E "s|^sha256sums_armv7h = .*|sha256sums_armv7h = ${ARMV7_SHA}|" "$dir/.SRCINFO"
    fi
}

for dir in AUR AUR-BIN; do
    if command -v makepkg >/dev/null 2>&1 &&
        (cd "$dir" && makepkg --printsrcinfo > .SRCINFO.tmp) &&
        [ -s "$dir/.SRCINFO.tmp" ]; then
        mv "$dir/.SRCINFO.tmp" "$dir/.SRCINFO"
    else
        rm -f "$dir/.SRCINFO.tmp"
        update_srcinfo_fallback "$dir"
    fi
done

grep -q "^pkgver=${NEW_VERSION}$" AUR/PKGBUILD AUR-BIN/PKGBUILD || die "failed to update pkgver"
grep -q "${SOURCE_SHA}" AUR/.SRCINFO || die "failed to update AUR/.SRCINFO"
grep -q "${X86_SHA}" AUR-BIN/.SRCINFO || die "failed to update AUR-BIN/.SRCINFO"

if git diff --quiet -- AUR/PKGBUILD AUR/.SRCINFO AUR-BIN/PKGBUILD AUR-BIN/.SRCINFO; then
    log "AUR files were already up to date"
    exit 0
fi
git add AUR/PKGBUILD AUR/.SRCINFO AUR-BIN/PKGBUILD AUR-BIN/.SRCINFO
git commit -m "chore(aur): update AUR packages for ${TAG}"
log "pushing AUR package update"
git push origin "$BRANCH"

log "released $TAG"
printf '    commit: %s\n' "$(git rev-parse --short HEAD)"
printf '    release: https://github.com/%s/releases/tag/%s\n' "$REPO" "$TAG"

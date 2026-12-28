#!/usr/bin/env bash
# release.sh — bump the Cargo version, tag and push, wait for the GitHub
# Release workflow to finish, then update and push the `aur/` packages.
#
# Usage: ./release.sh <major|minor|patch>
set -euo pipefail

usage() {
    cat <<'USAGE'
Usage: ./release.sh <major|minor|patch>

Bumps the Cargo version, commits and tags vX.Y.Z, pushes main and the tag,
waits for the GitHub Actions Release workflow to succeed, then updates all
PKGBUILD/.SRCINFO pairs under aur/ (source and binary packages for the
default, tract, onnx and tract-onnx builds) with the new versions, release
asset checksums, pushes that commit to GitHub, and pushes each package to
its AUR repository over SSH (set AUR_PUSH=0 to skip AUR).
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
AUR_PUSH="${AUR_PUSH:-1}"
if [ "$AUR_PUSH" != 0 ]; then
    ssh -o BatchMode=yes -o ConnectTimeout=10 aur@aur.archlinux.org help >/dev/null 2>&1 ||
        die "cannot reach aur@aur.archlinux.org over SSH (or set AUR_PUSH=0)"
fi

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

log "downloading release binaries and computing checksums"
mkdir -p "$TMP/assets"
gh release download "$TAG" --dir "$TMP/assets" --clobber \
    -p "tarpi-x86_64-unknown-linux-gnu*" \
    -p "tarpi-aarch64-unknown-linux-gnu*" \
    -p "tarpi-armv7-unknown-linux-gnueabihf*" \
    -p "libwebgpu_dawn.so"
LIB_SHA="$(sha256_file "$TMP/assets/libwebgpu_dawn.so")"
valid_sha "$LIB_SHA" || die "invalid libwebgpu_dawn.so checksum"

declare -A TARGET_FOR=(
    [x86_64]=x86_64-unknown-linux-gnu
    [aarch64]=aarch64-unknown-linux-gnu
    [armv7h]=armv7-unknown-linux-gnueabihf
)
declare -A SHA_X86=() SHA_AARCH64=() SHA_ARMV7=()
for suffix in "" "-tract" "-onnx" "-tract-onnx"; do
    case "$suffix" in
        "") key=default ;;
        -tract) key=tract ;;
        -onnx) key=onnx ;;
        -tract-onnx) key=tract_onnx ;;
    esac
    for arch in x86_64 aarch64 armv7h; do
        target="${TARGET_FOR[$arch]}"
        asset="$TMP/assets/tarpi-${target}${suffix}"
        [ -f "$asset" ] || die "missing release asset: tarpi-${target}${suffix}"
        hash="$(sha256_file "$asset")"
        valid_sha "$hash" || die "invalid checksum for $asset"
        case "$arch" in
            x86_64) SHA_X86["$key"]="$hash" ;;
            aarch64) SHA_AARCH64["$key"]="$hash" ;;
            armv7h) SHA_ARMV7["$key"]="$hash" ;;
        esac
    done
done

log "updating aur/ package files"

# --- source packages: tarpi, tarpi-tract, tarpi-onnx, tarpi-tract-onnx ---
for dir in aur/aur aur/aur-tract aur/aur-onnx aur/aur-tract-onnx; do
    [ -f "$dir/PKGBUILD" ] || die "missing $dir/PKGBUILD"
    sed -i -E "s|^pkgver=.*|pkgver=${NEW_VERSION}|" "$dir/PKGBUILD"
    sed -i -E "s|^sha256sums=\(.*|sha256sums=('${SOURCE_SHA}')|" "$dir/PKGBUILD"
done

# --- binary packages ---
update_bin_pkgbuild() {
    local dir="$1" key="$2" suffix="$3" onnx="$4"
    [ -f "$dir/PKGBUILD" ] || die "missing $dir/PKGBUILD"
    sed -i -E "s|^pkgver=.*|pkgver=${NEW_VERSION}|" "$dir/PKGBUILD"
    sed -i -E "s|^sha256sums=\(.*|sha256sums=('${LICENSE_SHA}')|" "$dir/PKGBUILD"
    if [ "$onnx" = 1 ]; then
        sed -i -E "s|^sha256sums_x86_64=\(.*|sha256sums_x86_64=('${SHA_X86[$key]}' '${LIB_SHA}')|" "$dir/PKGBUILD"
    else
        sed -i -E "s|^sha256sums_x86_64=\(.*|sha256sums_x86_64=('${SHA_X86[$key]}')|" "$dir/PKGBUILD"
    fi
    sed -i -E "s|^sha256sums_aarch64=\(.*|sha256sums_aarch64=('${SHA_AARCH64[$key]}')|" "$dir/PKGBUILD"
    sed -i -E "s|^sha256sums_armv7h=\(.*|sha256sums_armv7h=('${SHA_ARMV7[$key]}')|" "$dir/PKGBUILD"
}

update_bin_pkgbuild aur/aur-bin default "" 0
update_bin_pkgbuild aur/aur-bin-tract tract "-tract" 0
update_bin_pkgbuild aur/aur-bin-onnx onnx "-onnx" 1
update_bin_pkgbuild aur/aur-bin-tract-onnx tract_onnx "-tract-onnx" 1

replace_srcinfo_array() {
    local file="$1" key="$2"
    shift 2
    awk -v key="$key" -v vals="$*" '
        BEGIN { n = split(vals, a, " "); done = 0 }
        $1 == key && $2 == "=" {
            if (!done) {
                for (i = 1; i <= n; i++) print "\t" key " = " a[i]
                done = 1
            }
            next
        }
        { print }
    ' "$file" > "$file.tmp" && mv "$file.tmp" "$file"
}

update_srcinfo_fallback() {
    local dir="$1" pkgname="$2"
    local file="$dir/.SRCINFO"
    [ -f "$file" ] || return 0
    sed -i -E \
        -e "s|^pkgver = .*|pkgver = ${NEW_VERSION}|" \
        -e "s|tarpi-[0-9]+\.[0-9]+\.[0-9]+\.tar\.gz|tarpi-${NEW_VERSION}.tar.gz|g" \
        -e "s|tarpi-[0-9]+\.[0-9]+\.[0-9]+-|tarpi-${NEW_VERSION}-|g" \
        -e "s|/archive/refs/tags/v[0-9]+\.[0-9]+\.[0-9]+|/archive/refs/tags/${TAG}|g" \
        -e "s|/releases/download/v[0-9]+\.[0-9]+\.[0-9]+/|/releases/download/${TAG}/|g" \
        -e "s|/raw/v[0-9]+\.[0-9]+\.[0-9]+/LICENSE|/raw/${TAG}/LICENSE|g" \
        "$file"
    case "$pkgname" in
        tarpi|tarpi-tract|tarpi-onnx|tarpi-tract-onnx)
            replace_srcinfo_array "$file" sha256sums "$SOURCE_SHA"
            ;;
        *)
            local key=default suffix="" onnx=0
            case "$pkgname" in
                tarpi-bin) key=default ;;
                tarpi-bin-tract) key=tract; suffix="-tract" ;;
                tarpi-bin-onnx) key=onnx; suffix="-onnx"; onnx=1 ;;
                tarpi-bin-tract-onnx) key=tract_onnx; suffix="-tract-onnx"; onnx=1 ;;
            esac
            replace_srcinfo_array "$file" sha256sums "$LICENSE_SHA"
            if [ "$onnx" = 1 ]; then
                replace_srcinfo_array "$file" sha256sums_x86_64 "${SHA_X86[$key]} $LIB_SHA"
            else
                replace_srcinfo_array "$file" sha256sums_x86_64 "${SHA_X86[$key]}"
            fi
            replace_srcinfo_array "$file" sha256sums_aarch64 "${SHA_AARCH64[$key]}"
            replace_srcinfo_array "$file" sha256sums_armv7h "${SHA_ARMV7[$key]}"
            ;;
    esac
}

pkgname_of() {
    case "$1" in
        aur/aur) echo tarpi ;;
        aur/aur-tract) echo tarpi-tract ;;
        aur/aur-onnx) echo tarpi-onnx ;;
        aur/aur-tract-onnx) echo tarpi-tract-onnx ;;
        aur/aur-bin) echo tarpi-bin ;;
        aur/aur-bin-tract) echo tarpi-bin-tract ;;
        aur/aur-bin-onnx) echo tarpi-bin-onnx ;;
        aur/aur-bin-tract-onnx) echo tarpi-bin-tract-onnx ;;
    esac
}

AUR_DIRS=(aur/aur aur/aur-tract aur/aur-onnx aur/aur-tract-onnx \
          aur/aur-bin aur/aur-bin-tract aur/aur-bin-onnx aur/aur-bin-tract-onnx)

for dir in "${AUR_DIRS[@]}"; do
    pkg="$(pkgname_of "$dir")"
    if command -v makepkg >/dev/null 2>&1 &&
        (cd "$dir" && makepkg --printsrcinfo > .SRCINFO.tmp) &&
        [ -s "$dir/.SRCINFO.tmp" ]; then
        mv "$dir/.SRCINFO.tmp" "$dir/.SRCINFO"
    else
        rm -f "$dir/.SRCINFO.tmp"
        update_srcinfo_fallback "$dir" "$pkg"
    fi
done

for dir in "${AUR_DIRS[@]}"; do
    pkg="$(pkgname_of "$dir")"
    grep -q "^pkgver=${NEW_VERSION}$" "$dir/PKGBUILD" || die "failed to update $dir/PKGBUILD pkgver"
    grep -q "pkgver = ${NEW_VERSION}" "$dir/.SRCINFO" || die "failed to update $dir/.SRCINFO pkgver"
done
grep -q "${SOURCE_SHA}" aur/aur/.SRCINFO || die "failed to update aur/aur/.SRCINFO checksum"
grep -q "${SHA_X86[default]}" aur/aur-bin/.SRCINFO || die "failed to update aur/aur-bin/.SRCINFO checksum"
grep -q "${SHA_X86[onnx]}" aur/aur-bin-onnx/.SRCINFO || die "failed to update aur/aur-bin-onnx/.SRCINFO checksum"
grep -q "${LIB_SHA}" aur/aur-bin-onnx/.SRCINFO || die "failed to update aur/aur-bin-onnx/.SRCINFO lib checksum"

if git diff --quiet -- "${AUR_DIRS[@]}"; then
    log "AUR files were already up to date"
    exit 0
fi
for dir in "${AUR_DIRS[@]}"; do
    git add "$dir/PKGBUILD" "$dir/.SRCINFO"
done
git commit -m "chore(aur): update AUR packages for ${TAG}"
log "pushing AUR package update"
git push origin "$BRANCH"

push_aur_packages() {
    local work dir pkg
    work="$(mktemp -d)"
    for dir in "${AUR_DIRS[@]}"; do
        pkg="$(pkgname_of "$dir")"
        log "pushing AUR package $pkg"
        if ! git clone --quiet "ssh://aur@aur.archlinux.org/$pkg.git" "$work/$pkg"; then
            rm -rf "$work"
            die "could not clone AUR repository for $pkg"
        fi
        cp "$dir/PKGBUILD" "$dir/.SRCINFO" "$work/$pkg/"
        if ! (
            cd "$work/$pkg"
            git add PKGBUILD .SRCINFO
            if git diff --cached --quiet; then
                printf '    %s is already up to date on AUR\n' "$pkg"
                exit 0
            fi
            git commit --quiet -m "upgpkg: $pkg ${NEW_VERSION}-1"
            git push --quiet origin HEAD:master
        ); then
            rm -rf "$work"
            die "failed to push AUR package $pkg"
        fi
    done
    rm -rf "$work"
}

if [ "$AUR_PUSH" != 0 ]; then
    push_aur_packages
else
    log "skipping AUR push (AUR_PUSH=0)"
fi

log "released $TAG"
printf '    commit: %s\n' "$(git rev-parse --short HEAD)"
printf '    release: https://github.com/%s/releases/tag/%s\n' "$REPO" "$TAG"

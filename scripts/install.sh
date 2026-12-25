#!/bin/sh
# Wang installer for macOS / Linux.
# Installs into $WANG_PREFIX/versions/vX.Y.Z and switches a symlink, so older
# versions stay on disk and can be selected again for rollback.
set -eu

REPO="neko233-com/wang"
API="https://api.github.com/repos/$REPO/releases"
VERSION="latest"
MIRROR="auto"
PREFIX="${WANG_PREFIX:-$HOME/.local/share/wang}"
ACTION="install"
USE_VERSION=""

usage() {
  cat <<'EOF'
Usage: install.sh [options]

  --version vX.Y.Z   Install a specific version (default: latest)
  --mirror NAME      auto | github | ghfast | ghproxy (default: auto)
  --prefix DIR       Install root (default: ~/.local/share/wang)
  --list             List installed versions
  --use vX.Y.Z       Switch to an already installed version
  --rollback vX.Y.Z  Alias of --use for rolling back
  --update           Install/switch to the latest release (default)
  -h, --help         Show this help

Examples:
  curl -fsSL https://wang.neko233.com/install.sh | sh
  curl -fsSL https://wang.neko233.com/install.sh | sh -s -- --version v1.0.0
  curl -fsSL https://wang.neko233.com/install.sh | sh -s -- --rollback v1.0.0
EOF
}

while [ $# -gt 0 ]; do
  case "$1" in
    --version) VERSION="${2:-}"; shift 2 ;;
    --mirror) MIRROR="${2:-}"; shift 2 ;;
    --prefix) PREFIX="${2:-}"; shift 2 ;;
    --use|--rollback) ACTION="use"; USE_VERSION="${2:-}"; shift 2 ;;
    --update) VERSION="latest"; shift ;;
    --list) ACTION="list"; shift ;;
    -h|--help) usage; exit 0 ;;
    *) echo "unknown option: $1" >&2; usage; exit 2 ;;
  esac
done

need() { command -v "$1" >/dev/null 2>&1 || { echo "missing required command: $1" >&2; exit 1; }; }
need curl
need tar

normalize() { printf '%s' "$1" | sed 's/^[vV]//'; }
current_version() {
  if [ -L "$PREFIX/current" ]; then
    basename "$(readlink "$PREFIX/current")" | sed 's/^[vV]//'
  fi
}

list_versions() {
  if [ ! -d "$PREFIX/versions" ]; then
    echo "没有已安装的版本。运行 install.sh 安装最新版。"
    return
  fi
  cur="$(current_version || true)"
  for d in "$PREFIX"/versions/v*; do
    [ -d "$d" ] || continue
    v="$(basename "$d" | sed 's/^[vV]//')"
    if [ "$v" = "$cur" ]; then printf '* v%s\n' "$v"; else printf '  v%s\n' "$v"; fi
  done
  echo ""
  echo "使用 --use / --rollback vX.Y.Z 切换版本。"
}

switch_current() {
  v="$(normalize "$1")"
  dir="$PREFIX/versions/v$v"
  if [ ! -x "$dir/wang" ]; then
    echo "版本 v$v 未安装：$dir" >&2
    exit 1
  fi
  mkdir -p "$PREFIX"
  ln -sfn "$dir" "$PREFIX/current"
  mkdir -p "$HOME/.local/bin"
  ln -sfn "$PREFIX/current/wang" "$HOME/.local/bin/wang"
  echo "[wang] current -> v$v"
  case ":$PATH:" in
    *":$HOME/.local/bin:"*) ;;
    *) echo "[wang] add $HOME/.local/bin to PATH to run 'wang' directly" ;;
  esac
}

if [ "$ACTION" = "list" ]; then list_versions; exit 0; fi
if [ "$ACTION" = "use" ]; then
  [ -n "$USE_VERSION" ] || { echo "--use requires a version" >&2; exit 2; }
  switch_current "$USE_VERSION"
  "$PREFIX/current/wang" version
  exit 0
fi

detect_target() {
  os="$(uname -s)"
  arch="$(uname -m)"
  case "$os:$arch" in
    Darwin:x86_64) echo "x86_64-apple-darwin" ;;
    Darwin:arm64|Darwin:aarch64) echo "aarch64-apple-darwin" ;;
    Linux:x86_64|Linux:amd64) echo "x86_64-unknown-linux-musl" ;;
    Linux:aarch64|Linux:arm64) echo "aarch64-unknown-linux-musl" ;;
    *) echo "" ;;
  esac
}

TARGET="$(detect_target)"
if [ -z "$TARGET" ]; then
  echo "unsupported platform: $(uname -s) $(uname -m)" >&2
  exit 1
fi

api_get() {
  if [ -n "${GITHUB_TOKEN:-}" ]; then
    curl -fsSL --retry 3 --connect-timeout 15 -H "User-Agent: wang-installer" -H "Accept: application/vnd.github+json" -H "Authorization: Bearer $GITHUB_TOKEN" "$1"
  else
    curl -fsSL --retry 3 --connect-timeout 15 -H "User-Agent: wang-installer" -H "Accept: application/vnd.github+json" "$1"
  fi
}

TAG=""
if [ "$VERSION" = "latest" ]; then
  json="$(api_get "$API/latest")" || { echo "无法读取最新 Release；GitHub API 可能被限流，请用 --version 指定版本。" >&2; exit 1; }
  TAG="$(printf '%s' "$json" | sed -n 's/.*"tag_name": *"\([^"]*\)".*/\1/p' | head -n1)"
else
  TAG="v$(normalize "$VERSION")"
fi
[ -n "$TAG" ] || { echo "无法解析 Release 版本" >&2; exit 1; }
VER="$(normalize "$TAG")"
ASSET="wang-$VER-$TARGET.tar.gz"

json="$(api_get "$API/tags/$TAG")" || { echo "无法读取 Release $TAG" >&2; exit 1; }
URL="$(printf '%s' "$json" | grep -o '"browser_download_url": *"[^"]*"' | sed 's/.*"\(https[^"]*\)"/\1/' | grep "/$ASSET$" | head -n1)"
SUM_URL="$(printf '%s' "$json" | grep -o '"browser_download_url": *"[^"]*"' | sed 's/.*"\(https[^"]*\)"/\1/' | grep '/SHA256SUMS$' | head -n1)"
if [ -z "$URL" ]; then
  echo "Release $TAG 没有 $ASSET" >&2
  echo "可用文件：" >&2
  printf '%s' "$json" | grep -o '"name": *"[^"]*"' | sed 's/.*"name": *"\([^"]*\)".*/\1/' >&2
  exit 1
fi

TMP="$(mktemp -d "${TMPDIR:-/tmp}/wang-install.XXXXXX")"
trap 'rm -rf "$TMP"' EXIT INT TERM

try_download() {
  src="$1"; out="$2"
  case "$MIRROR" in
    github) candidates="$src" ;;
    ghfast) candidates="https://ghfast.top/$src" ;;
    ghproxy) candidates="https://gh-proxy.com/$src" ;;
    auto) candidates="$src https://ghfast.top/$src https://gh-proxy.com/$src" ;;
    *) echo "unknown mirror: $MIRROR" >&2; exit 2 ;;
  esac
  for candidate in $candidates; do
    echo "[wang] downloading $candidate"
    if curl -fL --retry 3 --connect-timeout 15 --max-time 300 -o "$out" "$candidate"; then
      [ -s "$out" ] && return 0
    fi
    rm -f "$out"
  done
  return 1
}

ARCHIVE="$TMP/$ASSET"
try_download "$URL" "$ARCHIVE" || { echo "下载失败：$ASSET" >&2; exit 1; }

if [ -n "$SUM_URL" ]; then
  SUMS="$TMP/SHA256SUMS"
  if try_download "$SUM_URL" "$SUMS"; then
    expected="$(grep "  $ASSET\$" "$SUMS" | awk '{print $1}' | head -n1)"
    if [ -n "$expected" ]; then
      if command -v sha256sum >/dev/null 2>&1; then actual="$(sha256sum "$ARCHIVE" | awk '{print $1}')"; else actual="$(shasum -a 256 "$ARCHIVE" | awk '{print $1}')"; fi
      if [ "$expected" != "$actual" ]; then
        echo "SHA256 校验失败：期望 $expected，实际 $actual" >&2
        exit 1
      fi
      echo "[wang] sha256 ok"
    fi
  fi
fi

mkdir -p "$TMP/extract" "$PREFIX/versions/v$VER"
tar -xzf "$ARCHIVE" -C "$TMP/extract"
BIN="$(find "$TMP/extract" -type f -name wang | head -n1)"
[ -n "$BIN" ] || { echo "归档中没有 wang" >&2; exit 1; }
cp "$BIN" "$PREFIX/versions/v$VER/wang"
chmod +x "$PREFIX/versions/v$VER/wang"
HOST_LIB="$(find "$TMP/extract" -type f \( -name 'libwang_host.so' -o -name 'libwang_host.dylib' \) | head -n1)"
if [ -n "$HOST_LIB" ]; then
  cp "$HOST_LIB" "$PREFIX/versions/v$VER/$(basename "$HOST_LIB")"
fi
switch_current "$VER"
echo "[wang] installed v$VER to $PREFIX/versions/v$VER"
"$PREFIX/current/wang" version
echo ""
list_versions

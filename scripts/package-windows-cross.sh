#!/usr/bin/env bash
# Package Windows target artifacts from a macOS/Linux host without a Windows SDK.
#
# Produces a self-contained consumer bundle for BlackEngine / host packaging:
#   bin/<Name>.exe + .obj + .whm + wang.pack.json   (in-tree Win64 PE)
#   wanglib/<Name>.wanglib + <Name>.pack.json       (wanglib/1 WBC, target-neutral LE)
#   windows-cross.json                              (pinned target + SHA-256s)
#   SHA256SUMS
#
# Usage: scripts/package-windows-cross.sh <project-dir-or-file> [out-dir] [target]
#   target defaults to WANG_CROSS_TARGET or x86_64-pc-windows-msvc
#   (also accepts windows-gnu / x86_64-pc-windows-gnu).
set -euo pipefail

repo_root=$(cd "$(dirname "$0")/.." && pwd)
input=${1:-}
if [ -z "$input" ]; then
    echo "usage: $0 <project-dir-or-file> [out-dir] [target]" >&2
    exit 2
fi
if [ ! -e "$input" ]; then
    echo "error: input not found: $input" >&2
    exit 1
fi
out=${2:-"$repo_root/build/windows-cross"}
target=${3:-${WANG_CROSS_TARGET:-x86_64-pc-windows-msvc}}

wang_bin=${WANG_BIN:-}
if [ -z "$wang_bin" ]; then
    debug_bin="$repo_root/target/debug/wang"
    release_bin="$repo_root/target/release/wang"
    if [ -x "$debug_bin" ] && [ -x "$release_bin" ]; then
        if [ "$release_bin" -nt "$debug_bin" ]; then
            wang_bin=$release_bin
        else
            wang_bin=$debug_bin
        fi
    elif [ -x "$release_bin" ]; then
        wang_bin=$release_bin
    elif [ -x "$debug_bin" ]; then
        wang_bin=$debug_bin
    fi
fi
if [ -z "$wang_bin" ]; then
    if command -v wang >/dev/null 2>&1; then
        wang_bin=$(command -v wang)
    else
        echo "error: set WANG_BIN or build target/debug/wang" >&2
        exit 1
    fi
fi

rm -rf "$out"
mkdir -p "$out/bin" "$out/wanglib"
log=$(mktemp "${TMPDIR:-/tmp}/wang-cross-pack.XXXXXX")
trap 'rm -f "$log"' EXIT

"$wang_bin" build-bin "$input" --target "$target" --mode server --no-plugins -o "$out/bin" >"$log" 2>&1 || {
    cat "$log" >&2
    exit 1
}
"$wang_bin" build "$input" --mode lib --target "$target" -o "$out/wanglib" >>"$log" 2>&1 || {
    cat "$log" >&2
    exit 1
}

exe=$(find "$out/bin" -maxdepth 1 -name '*.exe' -type f | sort | head -1)
obj=$(find "$out/bin" -maxdepth 1 -name '*.obj' -type f | sort | head -1)
whm=$(find "$out/bin" -maxdepth 1 -name '*.whm' -type f | sort | head -1)
lib=$(find "$out/wanglib" -maxdepth 1 -name '*.wanglib' -type f | sort | head -1)
if [ -z "$exe" ] || [ -z "$obj" ] || [ -z "$lib" ]; then
    echo "error: expected .exe/.obj/.wanglib artifacts were not produced" >&2
    cat "$log" >&2
    exit 1
fi

hash_file() {
    if command -v sha256sum >/dev/null 2>&1; then
        sha256sum "$1" | cut -d' ' -f1
    else
        shasum -a 256 "$1" | cut -d' ' -f1
    fi
}
rel() { printf '%s' "${1#"$out"/}"; }

name=$(perl -ne 'print $1 if /"package"\s*:\s*"([^"]+)"/' "$out/bin/wang.pack.json" | head -1)
[ -n "$name" ] || name=$(basename "$exe" .exe)
canonical_triple=$(perl -ne 'print $1 if /"triple"\s*:\s*"([^"]+)"/' "$out/bin/wang.pack.json" | head -1)
[ -n "$canonical_triple" ] || canonical_triple=$target
exe_sha=$(hash_file "$exe")
obj_sha=$(hash_file "$obj")
whm_sha=""
[ -z "$whm" ] || whm_sha=$(hash_file "$whm")
lib_sha=$(hash_file "$lib")
lib_sidecar=$(find "$out/wanglib" -maxdepth 1 -name '*.pack.json' -type f | sort | head -1)
lib_sidecar_sha=""
[ -z "$lib_sidecar" ] || lib_sidecar_sha=$(hash_file "$lib_sidecar")

{
    printf '{\n'
    printf '  "format": "wang-windows-cross-pack/1",\n'
    printf '  "package": "%s",\n' "$name"
    printf '  "host": "%s",\n' "$(uname -srm | sed 's/"/\\"/g')"
    printf '  "target": "%s",\n' "$canonical_triple"
    printf '  "wanglib_layout": "wanglib/1-little-endian-target-neutral",\n'
    printf '  "binary": {\n'
    printf '    "file": "%s",\n' "$(rel "$exe")"
    printf '    "sha256": "%s",\n' "$exe_sha"
    printf '    "object": "%s",\n' "$(rel "$obj")"
    printf '    "object_sha256": "%s",\n' "$obj_sha"
    printf '    "hybrid_meta": "%s",\n' "${whm:+$(rel "$whm")}"
    printf '    "hybrid_meta_sha256": "%s",\n' "$whm_sha"
    printf '    "manifest": "%s"\n' "$(rel "$out/bin/wang.pack.json")"
    printf '  },\n'
    printf '  "wanglib": {\n'
    printf '    "file": "%s",\n' "$(rel "$lib")"
    printf '    "sha256": "%s",\n' "$lib_sha"
    printf '    "sidecar": "%s",\n' "${lib_sidecar:+$(rel "$lib_sidecar")}"
    printf '    "sidecar_sha256": "%s"\n' "$lib_sidecar_sha"
    printf '  }\n'
    printf '}\n'
} > "$out/windows-cross.json"

# Stable sorted checksum list, paths relative to the bundle root.
abs_out=$(cd "$out" && pwd)
(
    cd "$out"
    find bin wanglib -type f -print | LC_ALL=C sort | while IFS= read -r path; do
        printf '%s  %s\n' "$(hash_file "$abs_out/$path")" "$path"
    done
    printf '%s  %s\n' "$(hash_file "$abs_out/windows-cross.json")" "windows-cross.json"
) > "$out/SHA256SUMS"

echo "windows cross bundle: $out"
echo "  target: $canonical_triple"
echo "  bin:    $(rel "$exe") ($exe_sha)"
echo "  lib:    $(rel "$lib") ($lib_sha)"
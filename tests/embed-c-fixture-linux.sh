#!/usr/bin/env bash
# Linux C host smoke: compile the portable embed C fixtures against the
# freshly built libwang_embed.so with the system cc and run them. The
# Windows MSVC equivalents stay in tests/embed-handle-abi.ps1 and siblings;
# this script is the Linux side of the same ABI/header verification.
set -euo pipefail

repo_root=$(cd "$(dirname "$0")/.." && pwd)
cd "$repo_root"

if ! command -v cc >/dev/null 2>&1; then
    echo "error: cc (C11 compiler) is required to build the Linux C fixtures" >&2
    exit 1
fi

cargo build -p wang-embed

out="$repo_root/target/embed-c-linux"
mkdir -p "$out"
lib_dir="$repo_root/target/debug"

fixtures=(embed-handle-abi embed-scalar-abi embed-string-abi)
for name in "${fixtures[@]}"; do
    src="tests/${name}.c"
    exe="$out/${name}"
    echo "cc ${src}"
    cc -std=c11 -Wall -Wextra -I examples/embed \
        -o "$exe" "$src" \
        -L "$lib_dir" -lwang_embed \
        -Wl,-rpath,"$lib_dir"
    echo "run ${name}"
    "$exe"
done

echo "linux embed C fixtures: all passed"

#!/usr/bin/env bash
# Reproducible cross-compilation of the four freestanding Win64 COFF runtime
# objects. Works on macOS and Linux hosts with clang; no Windows SDK, MSVC or
# linker is needed. The resulting objects are embedded in wang-cli so the
# in-tree PE linker can cross-build Windows targets from any host.
#
# Usage: scripts/build-aot-runtime-cross.sh
set -euo pipefail

repo_root=$(cd "$(dirname "$0")/.." && pwd)
src="$repo_root/crates/wang-aot/src"
assets="$repo_root/crates/wang-aot/assets"
list="$repo_root/crates/wang-aot/build_support/windows_types.inputs"

if ! command -v clang >/dev/null 2>&1; then
    echo "error: clang is required to cross-compile the Win64 runtime objects" >&2
    exit 1
fi
if ! command -v perl >/dev/null 2>&1; then
    echo "error: perl is required to compute the Windows types source marker" >&2
    exit 1
fi
if ! command -v python3 >/dev/null 2>&1; then
    echo "error: python3 is required by the existing COFF chkstk merger" >&2
    exit 1
fi

# Keep this wire format in sync with build_support/windows_types.rs:
# each listed filename and raw file bytes are separate u64 little-endian
# length-prefixed fields, hashed in order with SHA-256.
marker=$(perl -MDigest::SHA=sha256_hex - "$src" "$list" <<'PERL'
use strict;
my ($dir, $list) = @ARGV;
open my $fh, '<:raw', $list or die "cannot read $list: $!";
my $buf = '';
while (my $line = <$fh>) {
    chomp $line;
    next if $line eq '';
    open my $f, '<:raw', "$dir/$line" or die "cannot read $line: $!";
    local $/;
    my $data = <$f>;
    close $f;
    $buf .= pack('Q<', length($line)) . $line . pack('Q<', length($data)) . $data;
}
close $fh;
print 'wang_types_input_v1_', sha256_hex($buf);
PERL
)

tmp=$(mktemp -d "${TMPDIR:-/tmp}/wang-runtime-cross.XXXXXX")
trap 'rm -rf "$tmp"' EXIT

common=(
    --target=x86_64-pc-windows-msvc
    -O2
    -ffunction-sections
    -fdata-sections
    -ffreestanding
    -fno-stack-protector
    -DWANG_FREESTANDING
    -Wno-implicit-function-declaration
)

clang "${common[@]}" -c "$src/runtime.c" -o "$tmp/runtime-fs-x64-windows.obj"
clang "${common[@]}" -DWANG_TYPES_SOURCE_MARKER="$marker" \
    -c "$src/runtime_types.c" -o "$tmp/runtime-types-x64-windows.obj"
clang "${common[@]}" -std=c11 -c "$src/sync_runtime.c" -o "$tmp/runtime-sync-x64-windows.obj"
clang "${common[@]}" -c "$src/log_runtime.c" -o "$tmp/runtime-log-x64-windows.obj"
clang --target=x86_64-pc-windows-msvc -c "$src/chkstk.gnu.s" -o "$tmp/chkstk.obj"

# Apple clang does not honor SOURCE_DATE_EPOCH for the COFF TimeDateStamp.
# Zero bytes 4..8 (the full COFF timestamp) to make rebuilds byte-identical.
for object in "$tmp"/*.obj; do
    printf '\0\0\0\0' | dd of="$object" bs=1 seek=4 conv=notrunc 2>/dev/null
done

# The freestanding runtime object needs __chkstk/_chkstk locally; merge the
# assembled intrinsic into the FS object using the same COFF merger as the
# Windows PS1 build (no Windows SDK or MASM required here).
python3 "$repo_root/scripts/merge_chkstk.py" \
    "$tmp/runtime-fs-x64-windows.obj" "$tmp/chkstk.obj" "$tmp/runtime-fs-x64-windows.obj"

for object in "$tmp"/runtime-*.obj; do
    cp "$object" "$assets/"
done

if command -v sha256sum >/dev/null 2>&1; then
    sha256sum "$assets"/runtime-{fs,types,sync,log}-x64-windows.obj
else
    shasum -a 256 "$assets"/runtime-{fs,types,sync,log}-x64-windows.obj
fi
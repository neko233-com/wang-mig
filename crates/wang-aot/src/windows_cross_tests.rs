//! Cross-target AOT object contracts for Windows x64.
//!
//! These tests run on any supported host (including macOS arm64) and compile
//! Wang source for `x86_64-pc-windows-msvc`, then verify the emitted COFF
//! object keeps the expected runtime boundaries for the latest fixes.
#![cfg(test)]

use crate::tests::in_memory_build;
use crate::AotCompiler;
use cranelift_object::object::{self, Object, ObjectSection, ObjectSymbol, RelocationTarget};
use std::collections::BTreeSet;

fn win64_object(source: &str) -> Vec<u8> {
    let build = in_memory_build(source);
    let compiler = AotCompiler::new(
        &build,
        false,
        Some("x86_64-pc-windows-msvc"),
        Vec::new(),
        false,
    )
    .unwrap();
    // On a Windows x64 host this is the local self-link lane, but codegen still
    // returns a relocatable COFF object before the PE link phase.
    let (bytes, _, _) = compiler.compile().unwrap();
    let coff = object::File::parse(bytes.as_slice()).unwrap();
    assert_eq!(coff.format(), object::BinaryFormat::Coff);
    assert_eq!(coff.architecture(), object::Architecture::X86_64);
    bytes
}

fn undefined_symbols(bytes: &[u8]) -> BTreeSet<String> {
    let file = object::File::parse(bytes).unwrap();
    let mut names = BTreeSet::new();
    for section in file.sections() {
        for (_, relocation) in section.relocations() {
            let RelocationTarget::Symbol(index) = relocation.target() else {
                continue;
            };
            let symbol = file.symbol_by_index(index).unwrap();
            if symbol.is_undefined() {
                if let Ok(name) = symbol.name() {
                    names.insert(name.to_owned());
                }
            }
        }
    }
    names
}

#[test]
fn windows_x64_cross_json_wide_unicode_and_atomics_keep_runtime_boundaries() {
    let bytes = win64_object(
        r#"
import sync;

fn main() {
    let text = "0123456789abcd字";
    let doc = Json.Parse("[9223372036854775808,18446744073709551615]");
    let wide = Json.AsI64(Json.Get(doc, "[1]"));
    let rendered = Json.Stringify(doc);
    let atom = Json.AsI64(Json.Get(Sys.SyncAtomI64New(7), "value"));
    let stored = Sys.SyncAtomI64Store(atom, 9, "release");
    let loaded = Json.AsI64(Json.Get(Sys.SyncAtomI64Load(atom, "acquire"), "value"));
    let saved = Json.AsI64(Json.Get(stored, "ok"));
    Io.Println(ToString(wide) + ToString(text.Len()) + rendered + ToString(loaded + saved));
}
"#,
    );
    let symbols = undefined_symbols(&bytes);
    for required in [
        "wang_json_parse",
        "wang_json_get_path",
        "wang_json_checked_i64",
        "wang_json_sorted",
        "wang_str_len",
        "wang_win_atomic",
    ] {
        assert!(
            symbols.contains(required),
            "missing Windows runtime import {required}; got {symbols:?}"
        );
    }
    assert!(
        !symbols.contains("wang_posix_atomic"),
        "Windows x64 object must not route ordered atomics to POSIX: {symbols:?}"
    );
    assert!(
        !symbols.contains("wang_posix_sync"),
        "Windows x64 object must not import POSIX sync: {symbols:?}"
    );
}

#[test]
fn windows_x64_cross_runtime_info_and_string_trim_compile() {
    let bytes = win64_object(
        r#"
fn main() {
    let info = Runtime.Info();
    let platform = Runtime.Platform();
    let text = "\u{3000} 2024 September 字 🌱 \t";
    Io.Println(Json.Stringify(info) + Json.Stringify(platform) + text.Trim());
}
"#,
    );
    let symbols = undefined_symbols(&bytes);
    assert!(
        symbols.contains("wang_win_os"),
        "missing Windows OS/Runtime import: {symbols:?}"
    );
    assert!(
        symbols.contains("wang_str_trim"),
        "missing trim runtime import: {symbols:?}"
    );
}

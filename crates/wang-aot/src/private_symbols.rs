//! Optional ordinary native labels. This only names already-Local COFF
//! function declarations; it cannot alter ABI, source keys or machine code.

use super::{authored_function_linkage, CheckedProject, FnDef, Linkage, Res};
use object::{Object, ObjectSymbol, SymbolKind, SymbolScope};
use std::collections::{BTreeMap, BTreeSet, HashSet};

const PREFIX: &str = "__wang_local_v1_";
pub(super) const UNSUPPORTED: &str =
    "private COFF labels require an uncached ordinary Win64 standalone build";

#[derive(Clone, Copy)]
pub(super) enum Policy {
    Preserve,
    PrivateLabels,
}

impl Policy {
    pub(super) fn enabled(self) -> bool {
        matches!(self, Self::PrivateLabels)
    }
}

#[derive(Default)]
pub(super) struct Labels {
    by_key: BTreeMap<String, String>,
}

impl Labels {
    pub(super) fn plan(program: &CheckedProject, reachable: &[FnDef]) -> Result<Self, String> {
        // A source extern keeps its original spelling even when emitted later
        // at a call. Reserve the entire versioned namespace before declaring
        // any renamed function; never rely on a linker duplicate preference.
        if program.functions.values().any(|f| f.is_extern && f.name.starts_with(PREFIX)) {
            return Err("private COFF label namespace collides with a source extern".into());
        }

        let main = program.main_key();
        let named: HashSet<_> = program.resolutions.iter().filter_map(|resolution| match resolution {
            Res::FnRef { module, name } => Some((*module, name.as_str())),
            _ => None,
        }).collect();
        let mut keys = reachable.iter().filter(|f| {
            f.module == program.entry
                && !f.is_pub && !f.is_extern && !f.is_async && f.body.is_some()
                && f.annotations.is_empty() && f.type_params.is_empty()
                && f.generic_instance.is_none() && !f.is_specialization_template()
                && f.key == format!("m{}::{}", f.module, f.name)
                && main.as_deref() != Some(f.key.as_str())
                && !named.contains(&(f.module, f.name.as_str()))
                && authored_function_linkage(f) == Linkage::Local
        }).map(|f| f.key.as_str()).collect::<Vec<_>>();
        keys.sort_unstable();
        if keys.windows(2).any(|pair| pair[0] == pair[1]) {
            return Err("duplicate checked function in private COFF label plan".into());
        }
        let by_key = keys.into_iter().enumerate()
            .map(|(ordinal, key)| (key.to_owned(), format!("{PREFIX}{ordinal:08x}"))).collect();
        Ok(Self { by_key })
    }

    pub(super) fn label(&self, key: &str) -> Option<&str> {
        self.by_key.get(key).map(String::as_str)
    }

    // Verify the real generated symbol table. Imports can be declared lazily;
    // an unforeseen reserved-name use must still fail before publishing.
    pub(super) fn verify(&self, bytes: &[u8]) -> Result<(), String> {
        let file = object::File::parse(bytes).map_err(|e| format!("private COFF label audit: {e}"))?;
        if file.format() != object::BinaryFormat::Coff || file.kind() != object::ObjectKind::Relocatable
            || file.architecture() != object::Architecture::X86_64
        {
            return Err("private COFF label audit requires an AMD64 relocatable object".into());
        }
        let expected: BTreeSet<_> = self.by_key.values().map(String::as_str).collect();
        let mut seen = BTreeSet::new();
        for symbol in file.symbols() {
            let name = symbol.name().map_err(|e| format!("private COFF label audit: {e}"))?;
            if name.starts_with(PREFIX)
                && (!expected.contains(name) || !symbol.is_definition()
                    || symbol.kind() != SymbolKind::Text || symbol.scope() != SymbolScope::Compilation
                    || !seen.insert(name))
            {
                return Err("unexpected or non-local symbol in private COFF label namespace".into());
            }
        }
        if seen != expected {
            return Err("private COFF label audit is missing a checked local function".into());
        }
        Ok(())
    }
}

#[cfg(all(test, target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
mod tests {
    use super::*;
    use crate::{AotCompiler, Build};
    use object::{ObjectSection, RelocationTarget, SectionKind};

    const SOURCE: &str = r#"
        fn game_rule(seed: Option<int32>) -> int32 {
            return match (seed) { Option.Some(n) => n + 1, Option.None() => 0 };
        }
        pub fn public_inline(seed: Option<int32>) -> int32 {
            return match (seed) { Option.Some(n) => n, Option.None() => 0 };
        }
        fn ordinary_scalar(n: int32) -> int32 { return n + 2; }
        pub fn api(n: int32) -> int32 { return n * 3; }
        fn main() {
            let picked: Option<int32> = Option.Some(5);
            Io.Println(api(ordinary_scalar(game_rule(picked) + public_inline(picked))));
        }
    "#;
    const OLD: &str = "wang_m0__game_rule";
    const NEW: &str = "__wang_local_v1_00000000";

    fn emit(build: &Build, policy: Policy) -> Vec<u8> {
        let mut compiler = AotCompiler::with_source_symbols(
            build, false, None, Vec::new(), false, &BTreeSet::new(), None, policy,
        ).unwrap();
        assert!(compiler.self_link_win64);
        let labels = std::mem::take(&mut compiler.private_symbols);
        let (bytes, thunks, _, _) = compiler.compile().unwrap();
        assert!(thunks.is_empty());
        labels.verify(&bytes).unwrap();
        bytes
    }

    fn labels(file: &object::File<'_>, renamed: bool) -> Vec<(String, bool, bool)> {
        let mut all = file.symbols().map(|symbol| {
            let raw = symbol.name().unwrap();
            let normalized = if renamed && raw == NEW { OLD } else { raw };
            (normalized.to_owned(), symbol.is_undefined(), symbol.is_global())
        }).collect::<Vec<_>>();
        all.sort_unstable();
        all
    }

    fn text(file: &object::File<'_>, renamed: bool) -> Vec<(String, Vec<u8>, Vec<(u64, String, i64, String)>)> {
        file.sections().filter(|section| section.kind() == SectionKind::Text).map(|section| {
            let relocations = section.relocations().map(|(offset, relocation)| {
                let target = match relocation.target() {
                    RelocationTarget::Symbol(index) => {
                        let symbol = file.symbol_by_index(index).unwrap();
                        let name = symbol.name().unwrap();
                        if renamed && name == NEW { OLD.to_owned() } else { name.to_owned() }
                    }
                    other => format!("{other:?}"),
                };
                (offset, format!("{:?}/{:?}/{}", relocation.kind(), relocation.encoding(), relocation.size()),
                    relocation.addend(), target)
            }).collect();
            (section.name().unwrap().to_owned(), section.data().unwrap().to_vec(), relocations)
        }).collect()
    }

    #[test]
    fn standalone_private_labels_preserve_authored_native_symbols() {
        assert!(std::env::var_os("WANG_AOT_CC").is_none());
        let build = crate::tests::in_memory_build(SOURCE);
        let baseline = emit(&build, Policy::Preserve);
        let renamed = emit(&build, Policy::PrivateLabels);
        assert_eq!(renamed, emit(&build, Policy::PrivateLabels));
        let original = object::File::parse(baseline.as_slice()).unwrap();
        let private = object::File::parse(renamed.as_slice()).unwrap();
        assert!(original.symbols().any(|symbol| symbol.name().ok() == Some(OLD)
            && symbol.is_definition() && symbol.scope() == SymbolScope::Compilation));
        assert!(!private.symbols().any(|symbol| symbol.name().ok() == Some(OLD)));
        for (name, global) in [("main", true), ("wang_m0__api", true),
            ("wang_m0__ordinary_scalar", true), ("wang_m0__public_inline", false)]
        {
            assert!(private.symbols().any(|symbol| symbol.name().ok() == Some(name)
                && symbol.is_definition() && symbol.is_global() == global), "{name}");
        }
        assert!(private.symbols().any(|symbol| symbol.name().ok() == Some(NEW)
            && symbol.is_definition() && symbol.scope() == SymbolScope::Compilation));
        // Same generated code and relocation targets modulo exactly one local
        // label; no name-based changes to machine code or linkage.
        assert_eq!(labels(&original, false), labels(&private, true));
        assert_eq!(text(&original, false), text(&private, true));

        let collision = crate::tests::in_memory_build(&format!(
            "extern fn {NEW}() -> int32;\n{SOURCE}"));
        let bad = AotCompiler::with_source_symbols(
            &collision, false, None, Vec::new(), false, &BTreeSet::new(), None, Policy::PrivateLabels,
        );
        let Err(message) = bad else { panic!("accepted a reserved extern name") };
        assert!(message.contains("namespace collides"), "{message}");
        let hosted = AotCompiler::with_source_symbols(
            &build, true, None, Vec::new(), false, &BTreeSet::new(), None, Policy::PrivateLabels,
        );
        let Err(message) = hosted else { panic!("accepted plugin build") };
        assert_eq!(message, UNSUPPORTED);
    }
}

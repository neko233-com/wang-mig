//! Exact finite Float64 constants for already-checked pure text literals.
use cranelift_codegen::ir::immediates::Ieee64;
use wang_core::ast::{Expr, ExprKind, StrSeg};

pub(super) fn checked_finite_bits(expr: &Expr) -> Option<Ieee64> {
    let ExprKind::Str(segments) = &expr.kind else { return None };
    let [StrSeg::Text(text)] = segments.as_slice() else { return None };
    // Keep the same Unicode trim and binary64 parser as the VM. On a miss,
    // the caller retains the existing parse route and operand evaluation.
    let parsed = text.trim().parse::<f64>().ok()?;
    parsed.is_finite().then(|| Ieee64::with_bits(parsed.to_bits()))
}

#[cfg(all(test, target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
mod tests {
    use crate::{tests::in_memory_build, AotCompiler};
    use cranelift_object::object::{self, Object, ObjectSection, ObjectSymbol, RelocationTarget};

    #[test]
    fn native_checked_finite_text_literals_leave_one_dynamic_parse() {
        let build = in_memory_build(include_str!(
            "../../../tests/fixtures/CheckedFloat64TextLiterals.wang"
        ));
        let compiler = AotCompiler::new(
            &build, false, Some("x86_64-pc-windows-msvc"), Vec::new(), false,
        ).unwrap();
        assert!(compiler.self_link_win64);
        let (bytes, _, _, _) = compiler.compile().unwrap();
        let file = object::File::parse(bytes.as_slice()).unwrap();
        assert_eq!(file.format(), object::BinaryFormat::Coff);
        assert_eq!(file.architecture(), object::Architecture::X86_64);

        let mut parse_calls = 0;
        for section in file.sections() {
            for (_, relocation) in section.relocations() {
                if let RelocationTarget::Symbol(index) = relocation.target() {
                    let symbol = file.symbol_by_index(index).unwrap();
                    if symbol.is_undefined() && symbol.name().ok() == Some("wang_str_to_f64") {
                        parse_calls += 1;
                    }
                }
            }
        }
        assert_eq!(parse_calls, 1, "only the shared dynamic parse site uses the runtime parser");
    }
}

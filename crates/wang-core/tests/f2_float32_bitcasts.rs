use std::{collections::BTreeSet, path::PathBuf, sync::Arc};
use wang_core::{
    driver::{build_script, build_sources},
    manifest::{Manifest, Project},
    parser::ScriptInput,
    BufferHost, CheckedProject, Diagnostic, Value, Vm,
};

fn checked(text: &str) -> Result<Arc<CheckedProject>, Vec<Diagnostic>> {
    build_sources("main.wang", &[("main.wang".into(), text.into())])
}

#[test]
fn exact_signatures_reject_wrong_scalar_kinds_widths_and_arity() {
    for (source, message) in [
        (
            "fn main() { let d: float64 = 1.5; Math.Float32ToBits(d); }",
            "expected `float32`, found `float64`",
        ),
        (
            "fn main() { let wide: uint64 = 1; Math.Float32FromBits(wide); }",
            "expected `uint32`, found `uint64`",
        ),
        (
            "fn main() { Math.Float32FromBits(4294967296); }",
            "integer literal `4294967296` does not fit in `uint32`",
        ),
        (
            "fn main() { Math.Float32ToBits(1.5, 2.0); }",
            "expects 1 argument(s), found 2",
        ),
    ] {
        let errors = checked(source).expect_err(source);
        assert!(
            errors
                .iter()
                .any(|diag| diag.span.is_some() && diag.message.contains(message)),
            "{errors:?}"
        );
    }
}

#[test]
fn vm_carries_unsigned_bits_and_exact_float_values() {
    let source = r#"
let word = Math.Float32ToBits(-0.0);
let least = Math.Float32FromBits(1);
let max_bits = Math.Float32ToBits(Math.Float32FromBits(2139095039));
let nan_bits = Math.Float32ToBits(Math.Float32FromBits(4286578689));
fn main() {}
"#;
    let mut vm = Vm::new(BufferHost::new());
    vm.load(checked(source).unwrap(), false).unwrap();
    assert!(matches!(vm.globals()["m0::word"], Value::UInt(0x8000_0000)));
    assert!(matches!(
        vm.globals()["m0::max_bits"],
        Value::UInt(0x7f7f_ffff)
    ));
    assert!(matches!(
        vm.globals()["m0::nan_bits"],
        Value::UInt(0x7fc0_0000)
    ));
    let Value::Float(least) = vm.globals()["m0::least"] else {
        panic!("expected a float payload");
    };
    assert_eq!(least.to_bits(), (f32::from_bits(1) as f64).to_bits());
}

#[test]
fn bitcasts_obey_math_policy_and_raw_soa_remains_available_without_math() {
    let numeric = "fn main() { let word = Math.Float32ToBits(1.5); }";
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let mut manifest = Manifest::synthetic("f2-policy", "probe.wang");
    manifest.modules.allow = [
        "soa", "binary", "Bytes", "List", "Panic", "Simd", "AssertEq", "Math",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect();
    manifest.modules.deny = vec!["Math".to_string()];
    let project = Project {
        root: root.clone(),
        entry: root.join("probe.wang"),
        manifest,
        single_file: true,
    };
    let denied = build_script(&project, None, numeric.into(), ScriptInput::None)
        .err()
        .expect("Math bitcast must not bypass module policy");
    assert!(
        denied
            .iter()
            .any(|d| d.code.as_deref() == Some("E_MODULE_DENIED")),
        "{denied:?}"
    );
    let raw = r#"
import soa;
fn main() {
    let column = soa.float32_column(1);
    column.set_bits(0, 1069547520);
    AssertEq(column.get_bits(0), 1069547520 as uint32);
}
"#;
    build_script(&project, None, raw.into(), ScriptInput::None).unwrap();
    let mut vm = Vm::new(BufferHost::new());
    vm.set_allowed_modules(Some(&BTreeSet::new()));
    let errors = vm.load(checked(numeric).unwrap(), false).unwrap_err();
    assert!(
        errors
            .iter()
            .any(|d| d.code.as_deref() == Some("E_MODULE_DENIED")),
        "{errors:?}"
    );
}

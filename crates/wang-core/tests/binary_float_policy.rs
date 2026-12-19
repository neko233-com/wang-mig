use wang_core::{
    driver::{build_script, build_sources},
    manifest::{Manifest, Project},
    parser::ScriptInput,
    BufferHost, Value, Vm,
};

#[test]
fn importing_integer_binary_does_not_grant_or_require_math() {
    let root = std::env::current_dir().unwrap();
    let mut manifest = Manifest::synthetic("binary-float-policy", "main.wang");
    manifest.modules.allow = ["binary", "binary_float", "Bytes", "List", "Simd", "Panic", "Math"]
        .into_iter()
        .map(str::to_owned)
        .collect();
    manifest.modules.deny = vec!["Math".to_owned()];
    let mut project = Project {
        entry: root.join("main.wang"),
        root,
        manifest,
        single_file: true,
    };
    let raw = r#"
import binary;
fn main() {
    let data = Bytes.New(8);
    binary.write_uint64_le(data, 0, 42);
}
"#;
    let float = raw.replace("import binary;", "import binary; import binary_float;");
    assert!(build_script(&project, None, raw.into(), ScriptInput::None).is_ok());
    let issues = build_script(&project, None, float.clone(), ScriptInput::None)
        .err()
        .expect("the optional float import requires Math even before use");
    assert!(
        issues.iter().any(|d| {
            d.code.as_deref() == Some("E_MODULE_DENIED") && d.message.contains("Math")
        }),
        "{issues:?}"
    );
    project.manifest.modules.deny.clear();
    assert!(build_script(&project, None, float, ScriptInput::None).is_ok());
}

#[test]
fn invalid_numeric_writes_do_not_change_the_original_buffer() {
    for (float, width) in [("float32", 4), ("float64", 8)] {
        for order in ["le", "be"] {
            for offset in [-1, 9 - width + 1, i32::MAX] {
                let source = format!(
                    r#"
import binary_float;
let original = b"123456789";
fn main() {{ let value: {float} = -42.5; binary_float.write_{float}_{order}(original, {offset}, value); }}
"#
                );
                let project = build_sources("main.wang", &[("main.wang".into(), source)]).unwrap();
                let mut vm = Vm::new(BufferHost::new());
                vm.load(project, false).unwrap();
                let errors = vm.run().unwrap_err();
                assert!(errors
                    .iter()
                    .any(|d| d.message.contains("binary: invalid field")));
                let Value::Bytes(data) = &vm.globals()["m0::original"] else {
                    panic!("expected the real shared source buffer");
                };
                assert_eq!(&data.borrow()[..], b"123456789", "{float} {order} at {offset}");
            }
        }
    }
}

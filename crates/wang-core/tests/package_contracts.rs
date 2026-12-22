//! Use in-memory source and no dependency declarations. The public API must
//! work both directly and from an independently checked build.
use wang_core::{
    driver::build_script,
    manifest::{Manifest, Project},
    parser::ScriptInput,
    BufferHost, Build, Diagnostic, Vm,
};

fn compile(
    name: &str,
    expression: &str,
    alias: bool,
    deny: bool,
) -> Result<Build, Vec<Diagnostic>> {
    let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let mut project = Project {
        entry: root.join("probe.wang"),
        root,
        manifest: Manifest::synthetic("probe", "probe.wang"),
        single_file: true,
    };
    if deny {
        project.manifest.modules.deny.push(name.into());
    }
    let suffix = if alias { " as item" } else { "" };
    let qualifier = if alias { "item" } else { name };
    let body = expression.replace('$', qualifier);
    let text = format!("import {name}{suffix}; fn main() {{ Assert({body}); }}");
    build_script(&project, None, text, ScriptInput::None).map(|(build, _)| build)
}

fn execute(program: std::sync::Arc<wang_core::CheckedProject>) {
    let mut vm = Vm::new(BufferHost::new());
    vm.load(program, false).unwrap();
    assert_eq!(vm.run().unwrap(), 0);
}

macro_rules! package {
    ($name:ident,$expr:literal) => {
        mod $name {
            use super::*;
            const NAME: &str = stringify!($name);
            #[test]
            fn direct_import() {
                execute(compile(NAME, $expr, false, false).unwrap().program);
            }
            #[test]
            fn import_alias() {
                execute(compile(NAME, $expr, true, false).unwrap().program);
            }
            #[test]
            fn independently_checked_roundtrip() {
                let build = compile(NAME, $expr, false, false).unwrap();
                execute(build.program);
            }
            #[test]
            fn deny_cannot_be_bypassed_by_alias() {
                for alias in [false, true] {
                    let errors = compile(NAME, $expr, alias, true)
                        .err()
                        .expect("denied module accepted");
                    assert!(
                        errors
                            .iter()
                            .any(|d| d.code.as_deref() == Some("E_MODULE_DENIED")),
                        "{errors:?}"
                    );
                }
            }
            #[test]
            fn missing_member_rejected() {
                let errors = compile(NAME, "$.does_not_exist()", false, false)
                    .err()
                    .expect("missing member accepted");
                assert!(
                    errors.iter().any(|d| d.message.contains("does_not_exist")),
                    "{errors:?}"
                );
            }
        }
    };
}

package!(
    bigint,
    r#"$.add("18446744073709551615", "1") == "18446744073709551616""#
);
package!(binary, r#"$.read_be(b"AB", 0, 2) == 16706"#);
package!(datetime, "$.is_leap_year(2000)");
package!(decimal, r#"$.add("0.1", "0.2") == "0.3""#);
package!(
    cron,
    r#"$.parse("*/5 * * * *").matches_date(2024, 1, 1, 9, 5)"#
);
package!(cli, r#"$.visible_len($.red("ok")) == 2"#);
package!(stopwatch, "$.create().elapsed_ms() == 0");
package!(os, "$.platform().Len() > 0");
package!(fs, r#"$.is_absolute($.normalize("."))"#);
package!(sync, "$.once().enter()");
package!(
    io,
    r#"Json.AsBool(Json.Get($.watch_snapshot("."), "is_dir"))"#
);
package!(server, "$.unpack_i64($.pack_i64(-7, 1)) == -7");

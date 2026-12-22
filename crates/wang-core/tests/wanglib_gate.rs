use wang_core::manifest::ModulePolicy;
use wang_core::{BufferHost, Vm};

fn policy_build(
    source: &str,
    profile: Option<&str>,
) -> Result<wang_core::Build, Vec<wang_core::Diagnostic>> {
    use wang_core::driver::build_script;
    use wang_core::manifest::{Manifest, ModuleProfile, Project};
    use wang_core::parser::ScriptInput;

    let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let mut manifest = Manifest::synthetic("builtin-policy", "probe.wang");
    manifest.modules.allow = vec!["Io".into(), "ToString".into()];
    manifest.modules.profiles.insert(
        "display".into(),
        ModuleProfile {
            allow: manifest.modules.allow.clone(),
            deny: vec!["ToString".into()],
        },
    );
    let project = Project {
        entry: root.join("probe.wang"),
        root,
        manifest,
        single_file: true,
    };
    build_script(&project, profile, source.into(), ScriptInput::None).map(|(build, _)| build)
}

#[test]
fn free_builtin_policy_follows_resolution_and_points_at_the_callee() {
    let source = "fn main() { Io.Println(ToString(42)); }";
    let issues = policy_build(source, Some("display"))
        .err()
        .expect("restricted check must refuse a resolved ToString");
    let denied = issues
        .iter()
        .find(|d| d.code.as_deref() == Some("E_MODULE_DENIED"))
        .expect("module diagnostic");
    assert!(denied.message.contains("ToString"));
    let span = denied.span.unwrap();
    assert_eq!(&source[span.start as usize..span.end as usize], "ToString");

    let typo = policy_build("fn main() { NotABuiltin(); }", Some("display"))
        .err()
        .unwrap();
    assert!(typo.iter().any(|d| d.message.contains("unknown function")));
    assert!(typo
        .iter()
        .all(|d| d.code.as_deref() != Some("E_MODULE_DENIED")));
}

#[test]
fn permitted_and_shadowed_builtins_round_trip_without_new_wire_requirements() {
    let ordinary = "fn main() { Io.Println(ToString(42)); }";
    let shadow = r#"fn ToString(n: int) -> string { return "local"; }
fn Math(n: int) -> string { return ToString(n); }
fn main() { Io.Println(Math(42)); }"#;
    for (source, profile, expected) in [
        (ordinary, None, "42\n"),
        (shadow, Some("display"), "local\n"),
    ] {
        let build = policy_build(source, profile).unwrap();
        assert_eq!(build.program.imported_packages().count(), 0);
        let mut vm = Vm::new(BufferHost::new());
        vm.set_allowed_modules(build.allowed_modules.as_ref());
        vm.load(build.program, false).unwrap();
        assert_eq!(vm.run().unwrap(), 0);
        assert_eq!(vm.host().take_out(), expected);
    }
}

#[test]
fn policy_admission_requires_actual_names_even_with_no_package_imports() {
    use wang_core::manifest::ModuleProfile;

    let build = policy_build("fn main() { Io.Println(ToString(42)); }", None).unwrap();
    assert_eq!(build.program.imported_packages().count(), 0);

    let deny = ModulePolicy {
        deny: vec!["ToString".into()],
        ..ModulePolicy::default()
    };
    let mut vm = Vm::new(BufferHost::new());
    vm.set_allowed_modules(Some(&deny.effective_allow(None)));
    let errors = vm.load(build.program.clone(), false).unwrap_err();
    assert!(
        errors.iter().any(|d| d.message.contains("ToString")),
        "{errors:?}"
    );

    let mut host = ModulePolicy::default();
    host.profiles.insert(
        "headless".into(),
        ModuleProfile {
            allow: vec!["ToString".into()],
            ..ModuleProfile::default()
        },
    );
    let mut vm = Vm::new(BufferHost::new());
    vm.set_allowed_modules(Some(&host.effective_allow(Some("headless"))));
    let errors = vm.load(build.program.clone(), false).unwrap_err();
    assert!(
        errors.iter().any(|d| d.message.contains("Io")),
        "{errors:?}"
    );

    let mut vm = Vm::new(BufferHost::new());
    vm.load(build.program, false).unwrap();
    assert_eq!(vm.run().unwrap(), 0);
}

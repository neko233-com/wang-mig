//! Exercise the package name itself, not just a denial inside its implementation.
use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;
use wang_core::{
    checker::Res,
    driver::{build_script, build_sources, build_sources_with_links},
    manifest::{Manifest, ModulePolicy, ModuleProfile, Project},
    parser::ScriptInput,
    BufferHost, Build, CheckedProject, Diagnostic, Vm,
};

fn capabilities(program: &CheckedProject) -> Vec<&str> {
    let mut names: Vec<&str> = Vec::new();
    for name in program.imported_packages() {
        if !names.contains(&name) {
            names.push(name);
        }
    }
    if program
        .resolutions
        .iter()
        .any(|res| matches!(res, Res::Simd { .. }))
        && !names.contains(&"Simd")
    {
        names.push("Simd");
    }
    names
}

fn assert_runs(build: &Build) {
    let mut vm = Vm::new(BufferHost::new());
    vm.set_allowed_modules(build.allowed_modules.as_ref());
    vm.load(build.program.clone(), false).unwrap();
    assert_eq!(vm.run().unwrap(), 0);
}

fn script(src: &str, profile: Option<&str>) -> Result<Build, Vec<Diagnostic>> {
    let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let mut manifest = Manifest::synthetic("policy", "probe.wang");
    // Permit every namespace used by the package. A diagnostic from inside
    // the implementation would not prove that the import edge was checked.
    manifest.modules.allow = [
        "baseenc", "bigint", "binary", "checksum", "framing", "decimal", "flags", "heap", "timer",
        "csvstream", "uri", "utf8", "Bytes", "List", "Map", "Simd", "Panic", "ToString", "Assert",
    ]
        .into_iter().map(String::from).collect();
    manifest.modules.profiles.insert("limited".into(), ModuleProfile {
        allow: manifest.modules.allow.clone(),
        deny: vec!["bigint".into()],
    });
    manifest.modules.profiles.insert("closed".into(), ModuleProfile::default());
    manifest.modules.profiles.insert("no-heap".into(), ModuleProfile {
        allow: manifest.modules.allow.clone(),
        deny: vec!["heap".into()],
    });
    manifest.modules.profiles.insert("no-utf8".into(), ModuleProfile {
        allow: manifest.modules.allow.clone(),
        deny: vec!["utf8".into()],
    });
    manifest.modules.profiles.insert("no-binary".into(), ModuleProfile {
        allow: manifest.modules.allow.clone(),
        deny: vec!["binary".into()],
    });
    let project = Project {
        entry: root.join("probe.wang"),
        root,
        manifest,
        single_file: true,
    };
    build_script(&project, profile, src.into(), ScriptInput::None).map(|pair| pair.0)
}

#[test]
fn package_gate_uses_name_not_alias_and_preserves_span() {
    let src = "import bigint as wide; fn main() {}";
    script(src, None).expect("permitted package");
    for profile in ["limited", "closed"] {
        let errors = script(src, Some(profile)).err().expect("import must fail");
        let d = &errors[0];
        assert_eq!(d.code.as_deref(), Some("E_MODULE_DENIED"));
        assert!(d.message.contains("bigint") && d.message.contains(profile));
        assert!(d.file.as_ref().unwrap().path.ends_with("probe.wang"));
        assert_eq!(d.span.unwrap().start, 0);
        assert!(d.notes.iter().any(|n| n.starts_with("allowed modules:")));
    }
}

#[test]
fn builtin_authorization_applies_to_a_real_package_dependency() {
    let src = r#"import decimal as price; fn main() { Assert(price.add("0.1", "0.2") == "0.3"); }"#;
    let errors = script(src, Some("limited")).err().expect("nested denial");
    let d = &errors[0];
    assert_eq!(d.code.as_deref(), Some("E_MODULE_DENIED"));
    assert!(d.message.contains("bigint"));
    assert!(d.file.as_ref().unwrap().path.ends_with("decimal.wang"));

    let build = script(src, None).unwrap();
    assert_eq!(capabilities(&build.program), ["decimal", "bigint"]);
    assert_eq!(build.program.modules.len(), 3);
    assert_runs(&build);
}

#[test]
fn aliases_reuse_source_and_unreferenced_packages_do_not_enter_build() {
    let src = "import bigint as a; import bigint as b; fn main() {}";
    let build = script(src, None).unwrap();
    assert_eq!(build.program.modules.len(), 2);
    let entry = &build.program.modules[build.program.entry];
    assert_eq!(entry.aliases["a"], entry.aliases["b"]);
    assert_eq!(capabilities(&build.program), ["bigint"]);
    let allowed = build.allowed_modules.as_ref().expect("explicit allow list");
    assert!(allowed.contains("bigint"));
    assert!(!allowed.contains("cron"));

    let empty = script("fn main() {}", Some("closed")).unwrap();
    let allowed = empty.allowed_modules.as_ref().expect("explicit closed profile");
    assert!(allowed.is_empty());
    assert!(capabilities(&empty.program).is_empty());
    assert_eq!(empty.program.modules.len(), 1);
    assert!(empty
        .program
        .modules
        .iter()
        .all(|module| !module.source.text.contains("bigint: division by zero")));
}

#[test]
fn runtime_policy_cannot_ignore_a_real_import() {
    let program = build_sources(
        "main.wang",
        &[("main.wang".into(), "import bigint as num; fn main() {}".into())],
    )
    .unwrap();
    let policy = ModulePolicy {
        deny: vec!["bigint".into()],
        ..ModulePolicy::default()
    };
    let mut vm = Vm::new(BufferHost::new());
    vm.set_allowed_modules(Some(&policy.effective_allow(None)));
    let errors = vm.load(program, false).unwrap_err();
    assert!(
        errors.iter().any(|error| error.message.contains("bigint")),
        "{errors:?}"
    );
}

#[test]
fn explicit_link_beats_embedded_source_and_file_stems_are_not_capabilities() {
    let sources = [
        ("main.wang".into(), "import bigint as lib; fn main() { lib.custom(); }".into()),
        ("vendor/math.wang".into(), "pub fn custom() {}".into()),
    ];
    let links = HashMap::from([(("main.wang".into(), "bigint".into()), "vendor/math.wang".into())]);
    let loaded = build_sources_with_links("main.wang", &sources, &links).unwrap();
    assert_eq!(loaded.imported_packages().collect::<Vec<_>>(), ["bigint"]);
    assert_eq!(loaded.modules.len(), 2);
    let local = build_sources("main.wang", &[
        ("main.wang".into(), r#"import "bigint.wang" as local; fn main() { local.f(); }"#.into()),
        ("bigint.wang".into(), "pub fn f() {}".into()),
    ]).unwrap();
    assert_eq!(local.imported_packages().count(), 0);
}

#[test]
fn restricted_reload_checks_transitive_import_before_installing() {
    let old = build_sources("main.wang", &[("main.wang".into(), "fn main() {}".into())]).unwrap();
    let next = build_sources("main.wang", &[
        ("main.wang".into(), r#"import "helper.wang" as helper; fn main() {}"#.into()),
        ("helper.wang".into(), "import bigint as x; pub fn f() {}".into()),
    ]).unwrap();
    let mut vm = Vm::new(BufferHost::new());
    let allow: BTreeSet<_> = ["Bytes", "List", "ToString", "Panic", "x"].into_iter()
        .map(String::from).collect();
    vm.set_allowed_modules(Some(&allow));
    vm.load(old.clone(), false).unwrap();
    let errors = vm.load(next, true).unwrap_err();
    assert_eq!(errors[0].code.as_deref(), Some("E_MODULE_DENIED"));
    assert!(errors[0].message.contains("bigint"));
    assert!(Arc::ptr_eq(vm.project().unwrap(), &old));
    assert_eq!(vm.run().unwrap(), 0);
}

#[test]
fn baseenc_strict_binary_codec_does_not_require_crypto_or_text_packages() {
    let src = r#"import baseenc as labels;
        fn main() {
            let id = labels.base64url(false).decode_limited("-_8", 2);
            Assert(id.ok);
            Assert(labels.base32(true).encode(id.data) == "7P7Q====");
            Assert(!labels.base64(false).decode("-_8").ok);
        }"#;
    let errors = script(src, Some("closed")).err().expect("denied baseenc");
    assert_eq!(errors[0].code.as_deref(), Some("E_MODULE_DENIED"));
    assert!(errors[0].message.contains("baseenc"));
    let build = script(src, None).unwrap();
    assert_eq!(capabilities(&build.program), ["baseenc"]);
    assert_eq!(build.program.modules.len(), 2);
    assert_runs(&build);
}

#[test]
fn checksum_is_not_a_crypto_or_transport_wrapper() {
    let src = r#"import checksum as sum;
        fn main() {
            Assert(sum.crc32c(b"123456789") == 3808858755);
            Assert(sum.adler32(b"abc") == 38600999);
        }"#;
    let errors = script(src, Some("closed")).err().expect("denied checksum");
    assert_eq!(errors[0].code.as_deref(), Some("E_MODULE_DENIED"));
    assert!(errors[0].message.contains("checksum"));
    let build = script(src, Some("no-binary")).unwrap();
    assert_eq!(capabilities(&build.program), ["checksum"]);
    assert_eq!(build.program.modules.len(), 2);
    assert_runs(&build);
}

#[test]
fn framing_archive_does_not_require_server_or_transport() {
    let src = r#"import framing as wire;
        fn main() {
            let frame = wire.frame_varint(b"abc");
            let reader = wire.decoder("varint", 3);
            Assert(!reader.next(frame.Slice(0, 2), 0).ready);
            Assert(reader.next(frame, 2).payload.AsString() == "abc");
            Assert(reader.finish() == "");
        }"#;
    let errors = script(src, Some("no-binary")).err().expect("denied transitive import");
    assert_eq!(errors[0].code.as_deref(), Some("E_MODULE_DENIED"));
    assert!(errors[0].message.contains("binary"));
    let build = script(src, None).unwrap();
    assert_eq!(capabilities(&build.program), ["framing", "binary", "Simd"]);
    assert_eq!(build.program.modules.len(), 3);
    let allowed = build.allowed_modules.as_ref().expect("explicit allow list");
    for name in ["server", "Net", "Sys", "fs"] {
        assert!(!allowed.contains(name));
    }
    assert_runs(&build);
}

#[test]
fn framing_rejects_invalid_decoder_settings() {
    for (format, limit, reason) in [("xml", 1, "unknown format"), ("be", -1, "negative limit")] {
        let src = format!(r#"import framing; fn main() {{ framing.decoder("{format}", {limit}); }}"#);
        let build = script(&src, None).unwrap();
        let mut vm = Vm::new(BufferHost::new());
        vm.load(build.program, false).unwrap();
        let error = vm.run().expect_err("invalid configuration");
        assert!(format!("{error:?}").contains(reason), "{error:?}");
    }
}

#[test]
fn uri_archive_keeps_only_its_utf8_dependency_and_obeys_denials() {
    let src = r#"import uri as link;
        fn main() {
            let result = link.resolve("https://shop.test/orders/", "../search?q=tea+pot");
            Assert(result.path == "/search");
            Assert(link.form(result.query, 1).values("q").Get(0) == "tea pot");
            Assert(!link.unescape("%FF").ok);
        }"#;
    for (profile, name) in [("closed", "uri"), ("no-utf8", "utf8")] {
        let errors = script(src, Some(profile)).err().expect("import denied");
        assert_eq!(errors[0].code.as_deref(), Some("E_MODULE_DENIED"));
        assert!(errors[0].message.contains(name));
    }
    let build = script(src, None).unwrap();
    assert_eq!(capabilities(&build.program), ["uri", "utf8"]);
    assert_eq!(build.program.modules.len(), 3);
    assert_runs(&build);

    let standalone = script("import utf8; fn main() { Assert(utf8.valid(b\"hi\")); }", None).unwrap();
    assert_eq!(capabilities(&standalone.program), ["utf8"]);
    assert_eq!(standalone.program.modules.len(), 2);
    assert_runs(&standalone);
}

#[test]
fn csvstream_is_standalone_and_keeps_its_policy() {
    let src = r#"import csvstream as table;
        fn main() {
            let r = table.reader(",", 2, 30, 1);
            Assert(r.feed("x,\"a").ok);
            let batch = r.feed("\"\"b\"\r");
            Assert(batch.rows.Get(0).fields.Get(1) == "a\"b");
            Assert(table.encode_rows(batch.rows, ",") == "\"x\",\"a\"\"b\"\r\n");
            Assert(r.feed("\n").ok);
            Assert(r.finish().rows.Len() == 0);
        }"#;
    let errors = script(src, Some("closed")).err().expect("import denied");
    assert_eq!(errors[0].code.as_deref(), Some("E_MODULE_DENIED"));
    assert!(errors[0].message.contains("csvstream"));
    let build = script(src, None).unwrap();
    assert_eq!(capabilities(&build.program), ["csvstream"]);
    assert_eq!(build.program.modules.len(), 2);
    assert_runs(&build);
}

#[test]
fn csvstream_configuration_errors_are_not_data_errors() {
    for (call, reason) in [
        (r#"reader("", 2, 10, 1)"#, "delimiter"),
        (r#"reader("ab", 2, 10, 1)"#, "delimiter"),
        (r#"reader("\n", 2, 10, 1)"#, "delimiter"),
        (r#"reader("\"", 2, 10, 1)"#, "delimiter"),
        (r#"reader("\u{feff}", 2, 10, 1)"#, "delimiter"),
        (r#"reader(",", 0, 10, 1)"#, "limits"),
        (r#"reader(",", 2, -1, 1)"#, "limits"),
        (r#"reader(",", 2, 10, 0)"#, "limits"),
        (r#"encode_row(fields, ",")"#, "at least one field"),
        (
            r#"encode_rows(rows, "")"#,
            "expected one delimiter other than quote, CR, LF or BOM",
        ),
        (
            r#"encode_rows([new csvstream.Row { fields: fields }], ",")"#,
            "at least one field",
        ),
    ] {
        let src = format!("import csvstream; fn main() {{ let fields: List<string> = List.New(); let rows: List<csvstream.Row> = List.New(); csvstream.{call}; }}");
        let program = build_sources("main.wang", &[("main.wang".into(), src)]).unwrap();
        let mut vm = Vm::new(BufferHost::new());
        vm.load(program, false).unwrap();
        let errors = vm.run().expect_err(call);
        assert!(errors.iter().any(|d| d.message.contains(reason)), "{call}: {errors:?}");
    }
}

#[test]
fn timer_archive_keeps_only_its_real_dependency_and_enforces_transitive_policy() {
    let src = r#"import timer as ticks; fn main() {
        let q = ticks.schedule(0, 2);
        Assert(q.every("job", 10, 10));
        let batch = q.advance(42, 1);
        Assert(batch.events.Get(0).skipped == 3);
        Assert(q.wait_ms() == 8);
    }"#;
    for (profile, name) in [("closed", "timer"), ("no-heap", "heap")] {
        let errors = script(src, Some(profile)).err().expect("package must be denied");
        assert_eq!(errors[0].code.as_deref(), Some("E_MODULE_DENIED"));
        assert!(errors[0].message.contains(name), "{errors:?}");
    }
    let build = script(src, None).unwrap();
    assert_eq!(build.program.modules.len(), 3);
    assert_eq!(capabilities(&build.program), ["timer", "heap"]);
    assert_runs(&build);

    let only_heap = script("import heap; fn main() { heap.max_queue(); }", None).unwrap();
    assert_eq!(capabilities(&only_heap.program), ["heap"]);
    assert_eq!(only_heap.program.modules.len(), 2);
    assert_runs(&only_heap);
}

#[test]
fn timer_rejects_invalid_construction() {
    for (args, reason) in [
        ("-1, 1", "negative initial time"),
        ("0, 0", "capacity must be positive"),
        ("0, -1", "capacity must be positive"),
    ] {
        let src = format!("import timer; fn main() {{ timer.schedule({args}); }}");
        let program = build_sources("main.wang", &[("main.wang".into(), src)]).unwrap();
        let mut vm = Vm::new(BufferHost::new());
        vm.load(program, false).unwrap();
        let errors = vm.run().expect_err(args);
        assert!(errors.iter().any(|d| d.message.contains(reason)), "{args}: {errors:?}");
    }
}

#[test]
fn flags_does_not_pull_in_the_host_or_business_packages() {
    let src = r#"import flags as f; fn main() {
        let p = f.parser("sample");
        p.flag("verbose", "v", "");
        Assert(p.parse(["-v"]).enabled("verbose"));
    }"#;
    let denied = script(src, Some("closed")).err().expect("closed profile");
    assert_eq!(denied[0].code.as_deref(), Some("E_MODULE_DENIED"));
    assert!(denied[0].message.contains("flags"));
    let build = script(src, None).unwrap();
    assert_eq!(capabilities(&build.program), ["flags"]);
    assert_eq!(build.program.modules.len(), 2);
    assert_runs(&build);
}

#[test]
fn flags_rejects_invalid_definitions() {
    for (body, reason) in [
        (r#"p.flag("", "v", "");"#, "invalid long name"),
        (r#"p.flag("a=b", "", "");"#, "invalid long name"),
        (r#"p.flag("one", "1", "");"#, "invalid short name"),
        (r#"p.flag("verbose", "vv", "");"#, "invalid short name"),
        (r#"p.flag("a", "a", ""); p.option("a", "", "N", "");"#, "duplicate long name"),
        (r#"p.many("a", "x", "X", ""); p.flag("b", "x", "");"#, "duplicate short name"),
        (r#"p.many("a", "", " ", "");"#, "empty value label"),
        (r#"p.require("other");"#, "unknown required option"),
    ] {
        let src = format!(r#"import flags; fn main() {{ let p = flags.parser("sample"); {body} }}"#);
        let program = build_sources("main.wang", &[("main.wang".into(), src)]).unwrap();
        let mut vm = Vm::new(BufferHost::new());
        vm.load(program, false).unwrap();
        let errors = vm.run().expect_err(body);
        assert!(errors.iter().any(|d| d.message.contains(reason)), "{body}: {errors:?}");
    }
}

#[test]
fn yamlconfig_rejects_ambiguous_documents() {
    for (input, reason) in [
        ("a: 1\n'a': 2", "duplicate key a"),
        ("a: 1\n  b: 2", "unexpected indentation"),
        ("a:\n    b: 1\n  c: 2", "inconsistent dedent"),
        ("a:\n\tb: 2", "tab indentation"),
        ("a: 1\n- b", "mixed mapping and sequence"),
        ("a: 1\n---\nb: 2", "multiple documents"),
        ("a: 'unfinished", "unterminated quote"),
        ("a: &anchor", "unsupported scalar"),
        ("a: [1, 2]", "unsupported scalar"),
    ] {
        let src = format!("import yamlconfig; fn main() {{ yamlconfig.parse(r#\"{input}\"#); }}");
        let program = build_sources("main.wang", &[("main.wang".into(), src)]).unwrap();
        let mut vm = Vm::new(BufferHost::new());
        vm.load(program, false).unwrap();
        let errors = vm.run().expect_err(input);
        assert!(errors.iter().any(|d| d.message.contains(reason)), "{input}: {errors:?}");
    }
}

#[test]
fn decimal_errors_include_inexact_and_invalid_options() {
    for (expr, reason) in [
        (r#"normalize("1.")"#, "expected signed decimal digits"),
        (r#"round("1",2,"nearest")"#, "unknown rounding mode"),
        (r#"round("1.234",2,"exact")"#, "rounding required"),
        (r#"divide("5","-0.00",2,"floor")"#, "division by zero"),
        (r#"round("2",-1,"half_up")"#, "places outside"),
        (r#"pow("1.2",1000001)"#, "places outside"),
        (r#"pow("2",-3)"#, "negative exponent"),
    ] {
        let src = format!("import decimal; fn main() {{ decimal.{expr}; }}");
        let program = build_sources("main.wang", &[("main.wang".into(), src)]).unwrap();
        let mut vm = Vm::new(BufferHost::new());
        vm.load(program, false).unwrap();
        let errors = vm.run().expect_err(expr);
        assert!(errors.iter().any(|d| d.message.contains(reason)), "{expr}: {errors:?}");
    }
}

#[test]
fn bigint_runtime_errors_are_explicit() {
    for (operation, reason) in [
        (r#"normalize("1 0")"#, "expected decimal digits"),
        (r#"normalize("+")"#, "expected decimal digits"),
        (r#"div("19","-000")"#, "division by zero"),
        (r#"modulo("1","0")"#, "division by zero"),
        (r#"pow("2",-1)"#, "negative exponent"),
        (r#"to_base("10",37)"#, "radix must be in 2..36"),
        (r#"from_base("10",1)"#, "radix must be in 2..36"),
        (r#"from_base("ff",15)"#, "digit outside radix"),
        (r#"from_base("-",2)"#, "missing digits"),
    ] {
        let src = format!("import bigint; fn main() {{ bigint.{operation}; }}");
        let program = build_sources("main.wang", &[("main.wang".into(), src)]).unwrap();
        let mut vm = Vm::new(BufferHost::new());
        vm.load(program, false).unwrap();
        let errors = vm.run().expect_err(operation);
        assert!(errors.iter().any(|d| d.message.contains(reason)), "{operation}: {errors:?}");
    }
}

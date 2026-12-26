use wang_core::driver::build_sources;

fn errors(source: &str) -> Vec<wang_core::Diagnostic> {
    let files = vec![("main.wang".to_string(), format!("{source}\nfn main() {{}}"))];
    build_sources("main.wang", &files).expect_err("invalid @WangSymbol must fail check")
}

#[test]
fn ordinary_check_enforces_wang_symbol_shape() {
    for (source, expected) in [
        ("@WangSymbol(id = \"private\") fn hidden() {}", "public top-level"),
        ("@WangSymbol(2) pub fn bad() {}", "single named ASCII"),
        ("@WangSymbol(id = \"a\") @WangSymbol(id = \"b\") pub fn dup() {}", "duplicate @WangSymbol"),
        ("pub class Room { @WangSymbol(id = \"field\") value: int; }", "public top-level"),
    ] {
        let diagnostics = errors(source);
        assert!(
            diagnostics.iter().any(|d| d.code.as_deref() == Some("E_STABLE_SYMBOL")
                && d.message.contains(expected)),
            "{source}: {diagnostics:?}"
        );
    }
    let valid = vec![(
        "main.wang".to_string(),
        "@WangSymbol(id = \"entrypoint\") pub fn run() {}\nfn main() {}".to_string(),
    )];
    build_sources("main.wang", &valid).expect("valid @WangSymbol shape passes check");
}

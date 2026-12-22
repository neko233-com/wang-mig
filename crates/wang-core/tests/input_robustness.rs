use std::path::Path;
use std::time::{Duration, Instant};

use wang_core::driver::build_sources;
use wang_core::lexer::{self, TokenKind};
use wang_core::{formatter, json_order, parser, SourceFile};

#[test]
fn source_ranges_do_not_look_past_the_last_byte() {
    for (text, expected) in [
        ("//", TokenKind::Slash),
        ("0x", TokenKind::Int(0)),
        ("==", TokenKind::Eq),
        ("..", TokenKind::Dot),
    ] {
        let file = SourceFile::new("input.wang", text);
        let (tokens, errors) = lexer::lex_range(file, 0, 1);
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(tokens.len(), 2);
        assert_eq!(tokens[0].kind, expected);
        assert_eq!(tokens[1].span.start, 1);
    }
    let source = SourceFile::new("hello.wang", "王🦀");
    for (start, end) in [(1, 3), (0, 4), (3, 0), (9, usize::MAX)] {
        let (tokens, errors) = lexer::lex_range(source.clone(), start, end);
        assert_eq!(tokens.len(), 1);
        assert_eq!(tokens[0].kind, TokenKind::Eof);
        assert_eq!(errors[0].code.as_deref(), Some("E_LEX_RANGE"));
        assert!(source
            .text
            .is_char_boundary(errors[0].span.unwrap().start as usize));
        assert!(!wang_core::render_diagnostics(&errors).is_empty());
    }
}

#[test]
fn incomplete_escapes_and_out_of_range_floats_fail_early() {
    for literal in [
        r#""\u{41""#,
        r#"b"\u{41""#,
        "1.0e+9999",
        "0x",
        "0b",
        &"9".repeat(65536),
    ] {
        let (_, errors) = lexer::lex(SourceFile::new("input.wang", literal));
        assert!(!errors.is_empty());
    }
    for literal in [r#""\u{41}""#, r#"b"\u{1f980}""#, "1e308", "0x1a", "0b101"] {
        let (_, errors) = lexer::lex(SourceFile::new("input.wang", literal));
        assert!(errors.is_empty(), "{errors:?}");
    }
}

#[test]
fn recursion_and_left_associative_chains_fail_without_losing_the_span() {
    let n = 4096;
    for body in [
        format!("let x = {}1{};", "(".repeat(n), ")".repeat(n)),
        format!("let x = {}true;", "!".repeat(n)),
        format!("let x = 1{};", "+1".repeat(n)),
        format!("let x = a{};", ".b".repeat(n)),
        format!("let x = a{};", " as int".repeat(n)),
        format!("let x = a{};", "[0]".repeat(n)),
        format!("let x: {}int{} = 1;", "[".repeat(n), "]".repeat(n)),
        format!(
            "let x = match(1) {{ {}1{} => 1 }};",
            "[".repeat(n),
            "]".repeat(n)
        ),
        format!("let x = \"{{{}1{}}}\";", "(".repeat(n), ")".repeat(n)),
        format!("{}{}", "{".repeat(n), "}".repeat(n)),
        format!("{}{{}}", "if (true) {} else ".repeat(n)),
    ] {
        let source = SourceFile::new("input.wang", format!("fn main(){{ {body} }}"));
        let (_, errors) = parser::parse_file(source.clone());
        let diagnostic = errors
            .iter()
            .find(|e| e.code.as_deref() == Some("E_SYNTAX_DEPTH"));
        let span = diagnostic.expect(&body[..25]).span.unwrap();
        assert!(source
            .text
            .get(span.start as usize..span.end as usize)
            .is_some());
        assert!(formatter::validate_syntax(Path::new("a.script.wang"), &source.text).is_err());
    }
    let wide = format!("fn main() {{ let a = [{}1]; }}", "1,".repeat(n));
    formatter::validate_syntax(Path::new("input.wang"), &wide).unwrap();
    let broken = "{\n".repeat(8192);
    assert_eq!(formatter::format_source(&broken).text, broken);
}

#[test]
fn valid_tree_height_boundary_and_interpolation_ids() {
    let parse = |extra| {
        let expr = format!("1{}", "+1".repeat(extra));
        let source = format!("fn main() {{ let a = {expr}; }}");
        formatter::validate_syntax(Path::new("input.wang"), &source)
    };
    parse(63).unwrap();
    assert!(parse(64).unwrap_err().contains("64"));
    let source = r#"fn main() { let a = 1 + 2; let b = "{a+1}:{a+2}"; }"#;
    formatter::validate_syntax(Path::new("input.script.wang"), source).unwrap();
    build_sources("input.wang", &[("input.wang".into(), source.into())]).unwrap();
}

#[test]
fn ambiguous_sources_and_unbounded_imports_are_rejected() {
    let duplicate = build_sources(
        "a.wang",
        &[
            ("a.wang".into(), "fn main(){}".into()),
            ("./a.wang".into(), "fn main(){}".into()),
        ],
    )
    .err()
    .unwrap();
    assert!(
        duplicate
            .iter()
            .any(|d| d.message.contains("E_ARCHIVE_DUPLICATE")),
        "{duplicate:?}"
    );

    let files = (0..1024)
        .map(|i| {
            (
                format!("m{i}.wang"),
                format!("import \"m{}.wang\" as next; fn main() {{}}", i + 1),
            )
        })
        .collect::<Vec<_>>();
    let errors = build_sources("m0.wang", &files).unwrap_err();
    assert!(errors.iter().any(|d| d.message.contains("E_ARCHIVE_DEPTH")));
}

// Run separately so that the deterministic campaign does not slow normal IDE tests.
const COUNT: usize = 100_000;
const SEED: u32 = 0x5eed_1214;

fn exercise(i: usize, bits: u32) {
    // Every round reaches the checker: syntactically valid input includes a
    // unique variable and an intentional type mismatch in one of four cases.
    let reject = i % 4 == 3;
    let ty = if reject { "bool" } else { "int" };
    let value = bits % 30000;
    let op = ["+", "-", "*", "%"][(bits >> 30) as usize];
    let code = format!("fn main() {{\nlet v{i}: {ty} = {value} {op} 2;\n}}\n");
    let formatted = formatter::format_source(&code);
    assert!(
        !formatter::format_source(&formatted.text).changed,
        "format #{i}"
    );
    let built = build_sources("a.wang", &[("a.wang".into(), formatted.text)]);
    assert_eq!(built.is_err(), reject, "checker #{i}: {code}");

    // Mutation positions are ASCII boundaries. The inserted text may be
    // multi-byte, truncated, invalid syntax or another valid program.
    let mut changed = code.clone();
    let mutations = ["王", "🦀", "\\", "/*", "\0", ")", ">>", "\"{", "0x", "\r\n"];
    changed.insert_str(bits as usize % code.len(), mutations[i % mutations.len()]);
    let input = SourceFile::new("a.wang", changed.clone());
    let (tokens, diagnostics) = lexer::lex(input.clone());
    for span in tokens
        .iter()
        .map(|t| t.span)
        .chain(diagnostics.iter().filter_map(|d| d.span))
    {
        assert!(
            changed
                .get(span.start as usize..span.end as usize)
                .is_some(),
            "span #{i}"
        );
    }
    let (_, errors) = parser::parse_file(input);
    let result = formatter::format_source(&changed);
    if errors.is_empty() {
        formatter::validate_syntax(Path::new("a.wang"), &result.text)
            .unwrap_or_else(|e| panic!("mutation #{i}: {changed:?}: {e}"));
    }

    let json = format!(r#"{{"王{i}":[{value},false,null,"🦀"],"id":{bits}}}"#);
    let tree = json_order::parse(&json).unwrap();
    assert_eq!(
        json_order::parse(&tree.stringify()).unwrap(),
        tree,
        "JSON #{i}"
    );
    assert!(
        json_order::parse(&json[..json.len() - 1]).is_err(),
        "JSON #{i}"
    );
    assert!(changed.len() + json.len() < 1024);
}

#[test]
#[ignore = "100k deterministic input campaign; run separately on a stable candidate"]
fn mutation_campaign() {
    let started = Instant::now();
    let (progress, rx) = std::sync::mpsc::channel();
    let worker = std::thread::spawn(move || {
        let mut bits = SEED;
        for i in 0..COUNT {
            progress.send(i).unwrap();
            bits = bits.wrapping_mul(1664525).wrapping_add(1013904223);
            exercise(i, bits);
        }
    });
    let mut current = 0;
    loop {
        match rx.recv_timeout(Duration::from_secs(5)) {
            Ok(i) => current = i,
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
            Err(_) => panic!("timeout for #{current} (seed={SEED:#x})"),
        }
    }
    worker.join().unwrap_or_else(|e| {
        eprintln!("failed at #{current} (seed={SEED:#x})");
        std::panic::resume_unwind(e);
    });
    assert_eq!(current + 1, COUNT);
    println!("seed={SEED:#x} rounds={COUNT} source/check/format/json input<1KiB deadline=5s elapsed={:?}", started.elapsed());
}

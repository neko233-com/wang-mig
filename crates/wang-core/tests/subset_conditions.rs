use std::path::Path;
use wang_core::driver::build_sources;
use wang_core::{editor::Index, formatter::validate_syntax, BufferHost, Value, Vm};

// Only the parser and its lexer are loaded. Snippets are string arguments,
// never programs to compile or evaluate.
fn parser() -> (Vm<BufferHost>, usize) {
    let project = build_sources(
        "parser.wang",
        &[
            (
                "parser.wang".into(),
                include_str!("../../../selfhost/Parser.wang").into(),
            ),
            (
                "Lexer.wang".into(),
                include_str!("../../../selfhost/Lexer.wang").into(),
            ),
        ],
    )
    .unwrap();
    let entry = project.entry;
    let mut vm = Vm::new(BufferHost::new());
    vm.load(project, false).unwrap();
    (vm, entry)
}

fn field(node: &Value, name: &str) -> Value {
    let Value::Obj(obj) = node else {
        panic!("expected {name} on an object")
    };
    let obj = obj.borrow();
    obj.fields.iter().find(|(n, _)| n == name).unwrap().1.clone()
}

fn tokens(node: &Value, name: &str) -> Vec<String> {
    let Value::List(items) = field(node, name) else {
        panic!("expected tokens")
    };
    let items = items.borrow();
    items.iter().map(|t| field(t, "text").display()).collect()
}

#[test]
fn subset_preserves_postfix_order_else_if_and_range() {
    let (mut vm, entry) = parser();
    let text = "if ((true) && (false)) {} else if (!false) {}
                while ((1 < 0)) { break; }
                for i in 0..1 {}";
    let ast = vm
        .run_function(entry, "parse_program", vec![Value::str(text)])
        .unwrap();
    let Value::List(nodes) = ast else {
        panic!("expected statements")
    };
    let nodes = nodes.borrow();
    assert_eq!(nodes.len(), 3);
    assert!(matches!(field(&nodes[0], "kind"), Value::Int(4)));
    assert_eq!(tokens(&nodes[0], "cond"), ["true", "false", "&&"]);
    let Value::List(alt) = field(&nodes[0], "alt") else {
        panic!("expected else arm")
    };
    let alt = alt.borrow();
    assert_eq!(alt.len(), 1);
    assert!(matches!(field(&alt[0], "kind"), Value::Int(4)));
    assert_eq!(tokens(&alt[0], "cond"), ["false", "!"]);
    assert!(matches!(field(&nodes[1], "kind"), Value::Int(5)));
    assert_eq!(tokens(&nodes[1], "cond"), ["1", "0", "<"]);
    assert!(matches!(field(&nodes[2], "kind"), Value::Int(13)));
    assert_eq!(tokens(&nodes[2], "rpn"), ["0"]);
    assert_eq!(tokens(&nodes[2], "cond"), ["1"]);
}

const INVALID: &[(&str, &str, usize, &str)] = &[
    ("if ready() {}", "(", 1, "ready"),
    ("if (a) {} else if b {}", "(", 8, "b"),
    ("while flag {}", "(", 1, "flag"),
    ("if (a) || b {}", "{", 4, "||"),
    ("if (a) {} else if (b) && c {}", "{", 11, "&&"),
    ("while (a) && (b) {}", "{", 4, "&&"),
    ("while (false {}", ")", 3, "{"),
];

#[test]
fn subset_reports_the_first_wrong_delimiter_without_evaluating_input() {
    let (mut vm, entry) = parser();
    for &(text, expected, at, found) in INVALID {
        let errors = vm
            .run_function(entry, "parse_program", vec![Value::str(text)])
            .unwrap_err();
        assert_eq!(errors.len(), 1, "{text}: {errors:?}");
        let message =
            format!("selfhost parser: expected '{expected}' at token {at}, found '{found}'");
        assert!(errors[0].message.contains(&message), "{text}: {errors:?}");
    }
}

#[test]
fn production_editor_and_formatter_require_the_same_envelope() {
    let path = Path::new("main.wang");
    let source = "fn f(flag: bool) { if ((flag)) {} else if (!flag) {} while (flag) { break; } }";
    validate_syntax(path, source).unwrap();
    let index = Index::new(source).unwrap();
    let uses: Vec<_> = source.match_indices("flag").map(|(p, _)| p).collect();
    assert_eq!(index.query(uses[3], None).unwrap().offsets, uses);
    for &(header, ..) in INVALID {
        let input = format!("fn f() {{ {header} }}");
        assert!(Index::new(&input).is_err(), "{header}");
        assert!(validate_syntax(path, &input).is_err(), "{header}");
    }
}

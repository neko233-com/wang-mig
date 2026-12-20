use super::*;
use crate::driver::build_sources;

mod cases {
    include!("../../../../tests/support/cold_nominal_gate.rs");
}
const ORIGINAL: &str = include_str!("../../../../../../tests/F2GlobalInterfaceRead.test.wang");

#[test]
fn all_three_checked_paths_visit_the_selected_method_and_its_false_gate() {
    for (gate, field, argument) in cases::FORMS {
        let source = cases::insert(ORIGINAL, &cases::setup(gate, field, argument));
        let project = build_sources("main.wang", &[("main.wang".into(), source)]).unwrap();
        let ranks = project.globals_in_initialization_order().enumerate()
            .map(|(rank, slot)| (slot.key.as_str(), rank)).collect();
        let mut prefix = Prefix::new(&project, &ranks);
        for (rank, slot) in project.globals_in_initialization_order().enumerate() {
            assert!(prefix.advance(slot, rank).is_none());
            if slot.name == "result" {
                assert!(prefix.closed, "{gate}/{field}/{argument} left the proof");
                assert!(matches!(prefix.committed.get(slot.key.as_str()), Some(Value::Integer)));
                let target = format!("m{}::Conditional::sample", project.entry);
                assert_eq!(prefix.visits, [(target, false)]);
                assert!(matches!(prefix.committed.get(&*format!("m{}::current", project.entry)),
                    Some(Value::Class(class)) if class.name == "Conditional"));
                break;
            }
        }
        assert_eq!(prefix.visits.len(), 1);
    }
}

#[test]
fn an_opaque_prefix_cannot_resume_the_constructive_trace() {
    let prefix = "extern fn foreign_value() -> int32; let unavailable = foreign_value();";
    let source = cases::insert(ORIGINAL, &format!("{prefix}\n{}", cases::setup("false", "5", "number()")));
    let later = "let later_src = b\"ab\";\nlet later: memview = later_src.View();";
    let source = source.replacen(later, "", 1)
        .replacen("let result = inspect();", &format!("{later}\nlet result = inspect();"), 1);
    let project = build_sources("main.wang", &[("main.wang".into(), source)]).unwrap();
    let ranks = project.globals_in_initialization_order().enumerate()
        .map(|(rank, slot)| (slot.key.as_str(), rank)).collect();
    let mut proof = Prefix::new(&project, &ranks);
    for (rank, slot) in project.globals_in_initialization_order().enumerate() {
        assert!(proof.advance(slot, rank).is_none());
        if slot.name == "unavailable" { assert!(!proof.closed); }
    }
    assert!(proof.visits.is_empty());
    assert!(!proof.committed.contains_key(&*format!("m{}::result", project.entry)));
}

use std::sync::Arc;

use wang_core::ast::ExprKind;
use wang_core::checker::{CheckedProject, Res};
use wang_core::driver::build_sources;
use wang_core::ir::{
    executable_body, Code, Inputs, ResumeEdge, ResumeSlot, Statement, TaskJoinForm,
};
use wang_core::Type;

const SOURCE: &str = r#"
fn done() {}
fn blocked(gate: Channel<int>) {
    gate.Receive();
}

async fn ordered(first: Task, second: Task, owner: Arc<int>) {
    let started = await first.Join();
    let held = owner.Clone();
    let finished = await Task.Join(second);
    Io.Println(started);
    Io.Println(finished);
    Io.Println(held.Get());
}

fn main() {
    let a = Task.Launch(done);
    Assert(a.Join());
    let gate: Channel<int> = Channel.Create(1);
    let b = Task.Launch(blocked, gate);
    Assert(b.Cancel());
    Assert(!b.Join() && b.IsCancelled());
    let owner = Arc.New(41);
    let before = owner.StrongCount();
    let job = Task.LaunchResumable(ordered, a, b, owner);
    Assert(job.Join());
    AssertEq(owner.StrongCount(), before);
    Io.Println("ordered and drained");
}
"#;

fn source(text: &str) -> Arc<CheckedProject> {
    build_sources("entry.wang", &[("entry.wang".into(), text.into())]).unwrap()
}

fn assert_plan(project: &CheckedProject, targets: [usize; 2]) {
    let key = format!("m{}::ordered", project.entry);
    let worker = &project.functions[&key];
    let body = executable_body(project, worker).unwrap().unwrap();
    let plan = project.continuation(&key).expect("rechecked worker");
    assert_eq!(
        plan.slots,
        [ResumeSlot::Task, ResumeSlot::Task, ResumeSlot::RetainedArc]
    );
    let [first, last] = plan.sites.as_slice() else {
        panic!("expected two waits: {plan:?}");
    };
    assert_eq!(first.edge, ResumeEdge::Jump(last.pc));
    assert_eq!(last.edge, ResumeEdge::Stop);
    assert_eq!(first.incoming_mask, 0);
    assert_eq!(first.outgoing_mask, 0b11);
    assert_eq!(last.incoming_mask, first.outgoing_mask);
    assert_eq!(plan.spills.len(), 2);
    assert_eq!(plan.spills[0].binding, "started");
    assert_eq!(plan.spills[0].ty, Type::Bool);
    assert_eq!(plan.spills[1].binding, "held");
    assert_eq!(plan.spills[1].ty, worker.params[2].1);

    for (site, slot, form) in [
        (first, targets[0], TaskJoinForm::MethodReceiver),
        (last, targets[1], TaskJoinForm::StaticArgument),
    ] {
        assert_eq!(site.task_slot, slot);
        let Statement::Bind { init, .. } = &site.instructions(body).unwrap()[0].op else {
            panic!("expected a checked binding");
        };
        assert_eq!(site.await_id, init.id);
        let Res::Compute { op } = project.resolutions[init.id as usize] else {
            panic!("missing checked wait");
        };
        assert_eq!(op.code, Code::AwaitTaskJoin(form));
        let Inputs::AwaitTaskJoin(join) = op.bind(init).unwrap() else {
            panic!("not a typed task wait");
        };
        assert_eq!(project.types[join.task.id as usize], Type::Task);
        assert!(matches!(&join.task.kind, ExprKind::Ident(name) if name == &worker.params[slot].0));
    }
}

#[test]
fn rechecked_source_rebinds_waits_and_live_spills_to_its_own_executable_body() {
    let original = source(SOURCE);
    assert_plan(&original, [0, 1]);

    let swapped = SOURCE
        .replace("first.Join()", "second.Await()")
        .replace("Task.Join(second)", "Task.Join(first)");
    let changed = source(&swapped);
    assert_plan(&changed, [1, 0]);
    assert_plan(&original, [0, 1]);
}

#[test]
fn rechecked_source_rejects_unproved_bool_instead_of_reusing_an_old_wait() {
    for (operand, position) in [
        ("first.Join()", "first"),
        ("Task.Join(second)", "sequential"),
    ] {
        let invalid = SOURCE.replace(operand, "true");
        let errors = build_sources("entry.wang", &[("entry.wang".into(), invalid)])
            .expect_err("ordinary bool is not a proven suspension");
        let err = wang_core::render_diagnostics(&errors);
        assert!(err.contains("E_TASK_RESUME_UNPROVEN"), "{err}");
        assert!(
            err.contains(&format!(
                "{position} binding must be a checked Task join await"
            )),
            "{err}"
        );
    }
}

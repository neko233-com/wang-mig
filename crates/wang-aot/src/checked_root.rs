//! Whole-image eligibility for a single ordinary Win64 FS deadline owner.
//! This is compiler evidence, NOT an executable grant. There is no import or
//! dispatch change until the runtime can return every admitted obligation.

use super::{AotCompiler, CheckedProject, FnDef, Res, Type};
use wang_core::ast::{Expr, ExprId, ExprKind, Stmt, StrSeg, TypeRefKind};
use wang_core::ir::{
    executable_body, Call, CallTarget, Inputs, Instruction, ResumeEdge, ResumePc, ResumeRegion,
    ResumeSlot, Statement,
};
use wang_core::types::IntTy;

#[derive(Debug, PartialEq, Eq)]
pub(super) struct RootPlan {
    entry: String,
    worker: String,
    timer: ExprId,
    delay: ExprId,
    launch: ExprId,
    function: ExprId,
    capture: ExprId,
    cancel: Option<(ExprId, ExprId)>,
    wait: ExprId,
    join: ExprId,
    target: ExprId,
}

const CONTRADICTION: &str = "AOT inconsistent checked FS root continuation";

impl RootPlan {
    /// Wider *valid* images keep the existing path as a whole. Once we have
    /// the exact call graph, disagreement with checked identities is an error,
    /// including on a native-cache hit. No lookup by user function spelling.
    pub(super) fn checked(c: &AotCompiler<'_>) -> Result<Option<Self>, String> {
        let p = c.program;
        if !c.self_link_win64 || c.hosted_win64_leaf || c.test_mode || c.runtime.plugin.is_some()
            || !c.pruned_names.is_empty() || !c.pruned_packages.is_empty()
            || !c.pruned_modules.is_empty() || !p.globals.is_empty()
            || c.reachable.len() != 2 || !p.uses_resumable_tasks() || !p.uses_deadline_tasks()
        {
            return Ok(None);
        }
        let Some(entry) = p.main_key() else { return Ok(None) };
        let Some(main) = c.reachable.iter().find(|f| f.key == entry) else { return Ok(None) };
        if !plain(main) || main.is_async || !main.params.is_empty() {
            return Ok(None);
        }
        let Some(sites) = root_sites(p, main)? else { return Ok(None) };
        let Some(Res::FnRef { module, name }) = p.resolutions.get(sites.function.id as usize)
            else { return Err(CONTRADICTION.into()) };
        if *module != main.module {
            return Ok(None);
        }
        let key = format!("m{module}::{name}");
        let worker = c.reachable.iter().find(|f| f.key == key).ok_or(CONTRADICTION)?;
        if !plain(worker) {
            return Ok(None);
        }
        let [(param, Type::Task)] = worker.params.as_slice() else {
            return Err(CONTRADICTION.into());
        };
        let plan = p.continuation(&key).ok_or(CONTRADICTION)?;
        if plan.deadline_start.is_some() || plan.counted_loop.is_some() || plan.sites.len() != 1
            || !plan.spills.is_empty()
        {
            return Ok(None);
        }
        let site = plan.site(ResumePc::FIRST).ok_or(CONTRADICTION)?;
        let body = executable_body(p, worker).map_err(|e| e.to_string())?.ok_or(CONTRADICTION)?;
        let [first, tail @ ..] = body.instructions.as_ref() else { return Err(CONTRADICTION.into()) };
        let Statement::Bind { init: wait, .. } = &first.op else { return Ok(None) };
        if !tail.iter().all(|inst| scalar_step(p, inst)) {
            return Ok(None);
        }
        let Some(Res::Compute { op }) = p.resolutions.get(wait.id as usize)
            else { return Err(CONTRADICTION.into()) };
        let Inputs::AwaitTaskJoin(operand) = op.bind(wait)? else { return Err(CONTRADICTION.into()) };
        let ExprKind::Await(join) = &wait.kind else { return Err(CONTRADICTION.into()) };
        let call = resolved(p, join).ok_or(CONTRADICTION)?;
        let target = match (call.target, call.arguments()) {
            (CallTarget::BuiltinMethod { name: "Join" | "Await", receiver }, []) => receiver,
            (CallTarget::Builtin("Task.Join"), [task]) => task,
            _ => return Err(CONTRADICTION.into()),
        };
        if !worker.is_async || worker.module != *module || worker.name != *name
            || !p.may_unwind_fallible_task(&key)
            || !matches!(ty(p, sites.function), Some(Type::Fn(args, ret))
                if args.as_slice() == [Type::Task] && **ret == Type::Void)
            || ty(p, sites.timer) != Some(&Type::Task)
            || ty(p, sites.launch) != Some(&Type::Task)
            || ty(p, sites.delay) != Some(&Type::Int(IntTy::I32))
            || ty(p, wait) != Some(&Type::Bool) || ty(p, join) != Some(&Type::Bool)
            || !std::ptr::eq(operand.task, target) || !local_task(p, target, param)
            || plan.slots.as_slice() != [ResumeSlot::Task]
            || site.pc != ResumePc::FIRST || site.await_id != wait.id
            || site.region != ResumeRegion::ROOT || site.edge != ResumeEdge::Stop
            || site.task_slot != 0 || site.alternate_task.is_some()
            || site.incoming_mask != 0 || site.outgoing_mask != 0
            || site.new_spill_mask != 0 || site.writeback_mask != 0
            || !std::ptr::eq(site.instructions(body).ok_or(CONTRADICTION)?, body.instructions.as_ref())
            || plan.packed_targets() != 1 << 16 || plan.packed_edges() != 0
        {
            return Err(CONTRADICTION.into());
        }
        let proof = Self {
            entry,
            worker: key,
            timer: sites.timer.id,
            delay: sites.delay.id,
            launch: sites.launch.id,
            function: sites.function.id,
            capture: sites.capture.id,
            cancel: sites.cancel,
            wait: wait.id,
            join: join.id,
            target: target.id,
        };
        let mut ids = std::collections::HashSet::new();
        if !proof.roles().all(|id| ids.insert(id)) {
            return Err(CONTRADICTION.into());
        }
        Ok(Some(proof))
    }

    fn roles(&self) -> impl Iterator<Item = ExprId> {
        [
            self.timer, self.delay, self.launch, self.function, self.capture,
            self.wait, self.join, self.target,
        ].into_iter().chain(self.cancel.into_iter().flat_map(|(call, target)| [call, target]))
    }

    /// The checked-source fingerprint already covers operands and bodies.
    /// Separate the eligible, still-compatibility object from any future
    /// grant ABI. Zero is a valid ExprId; absence is not encoded as zero.
    pub(super) fn bind_compat_cache(&self, mut field: impl FnMut(&[u8])) {
        field(b"win64-fs-checked-root-compat-v1");
        field(self.entry.as_bytes());
        field(self.worker.as_bytes());
        field(&[u8::from(self.cancel.is_some())]);
        for id in self.roles() {
            field(&id.to_le_bytes());
        }
    }

    pub(super) fn verify(&self, compiler: &AotCompiler<'_>) -> Result<(), String> {
        if Self::checked(compiler)?.as_ref() != Some(self) {
            return Err(CONTRADICTION.into());
        }
        Ok(())
    }
}

fn plain(f: &FnDef) -> bool {
    !f.is_pub && !f.is_extern && f.dll.is_none() && f.annotations.is_empty()
        && f.type_params.is_empty() && f.generic_instance.is_none()
        && f.mutable_params.is_empty() && f.take_params.is_empty()
        && f.body.is_some() && f.ret == Type::Void && !f.name.contains('.')
}

fn ty<'a>(p: &'a CheckedProject, e: &Expr) -> Option<&'a Type> {
    p.types.get(e.id as usize)
}

fn resolved<'a>(p: &'a CheckedProject, e: &'a Expr) -> Option<Call<'a>> {
    Call::lower(e, p.resolutions.get(e.id as usize)?)
}

fn local_task(p: &CheckedProject, e: &Expr, binding: &str) -> bool {
    matches!(&e.kind, ExprKind::Ident(name) if name == binding)
        && ty(p, e) == Some(&Type::Task)
        && matches!(p.resolutions.get(e.id as usize), Some(Res::None))
}

struct RootSites<'a> {
    timer: &'a Expr,
    delay: &'a Expr,
    launch: &'a Expr,
    function: &'a Expr,
    capture: &'a Expr,
    cancel: Option<(ExprId, ExprId)>,
}

fn expression(inst: &Instruction) -> Option<&Expr> {
    match &inst.op {
        Statement::Bind { init, .. } | Statement::Evaluate(init) => Some(init),
        _ => None,
    }
}

/// No aliases, escapes, other observers or hidden launch sites. The AST
/// retains mutability, while the cached executable body is what AOT emits.
fn root_sites<'a>(p: &'a CheckedProject, f: &'a FnDef) -> Result<Option<RootSites<'a>>, String> {
    let source = &f.body.as_ref().ok_or(CONTRADICTION)?.stmts;
    let body = executable_body(p, f).map_err(|e| e.to_string())?.ok_or(CONTRADICTION)?;
    if body.instructions.len() != source.len() {
        return Err(CONTRADICTION.into());
    }
    for (stmt, inst) in source.iter().zip(body.instructions.iter()) {
        match (stmt, &inst.op) {
            (Stmt::Let { mutable: false, name, init, ty: annotation, .. }, Statement::Bind { name: n, init: e })
                if name == n && init.id == e.id =>
            {
                // Coercion writes the declared top type onto the launch or
                // Cancel expression itself. Only an actual erased binding
                // widens the graph; a stale type on an inferred call is not OK.
                if ty(p, e) == Some(&Type::Any)
                    && matches!(annotation.as_ref().map(|a| &a.kind),
                        Some(TypeRefKind::Named { module: None, name, args })
                            if args.is_empty() && Type::from_name(name) == Some(Type::Any))
                {
                    return Ok(None);
                }
            }
            (Stmt::Expr(a), Statement::Evaluate(b)) if a.id == b.id => {}
            _ => return Ok(None),
        }
    }
    let mut remaining = body.instructions.as_ref();
    while let Some((first, rest)) = remaining.split_first() {
        if !matches!(&first.op, Statement::Bind { init, .. } if scalar(p, init)) {
            break;
        }
        remaining = rest;
    }
    let [first, next, rest @ ..] = remaining else { return Ok(None) };
    let Statement::Bind { name, init: timer } = &first.op else { return Ok(None) };
    let Some(after) = resolved(p, timer) else { return Ok(None) };
    let (CallTarget::Builtin("Task.AfterMs"), [delay]) = (after.target, after.arguments())
        else { return Ok(None) };
    if !scalar(p, delay) || matches!(&next.op, Statement::Bind { name: n, .. } if n == name) {
        return Ok(None);
    }
    let Some(launch) = expression(next) else { return Ok(None) };
    let Some(call) = resolved(p, launch) else { return Ok(None) };
    let (CallTarget::Builtin("Task.LaunchResumable"), [function, capture]) =
        (call.target, call.arguments()) else { return Ok(None) };
    if !matches!(&capture.kind, ExprKind::Ident(n) if n == name) {
        return Ok(None);
    }
    if !local_task(p, capture, name) {
        return Err(CONTRADICTION.into());
    }
    let cancel = match rest {
        [] => None,
        [last] => {
            let Some(e) = expression(last) else { return Ok(None) };
            let Some(call) = resolved(p, e) else { return Ok(None) };
            let receiver = match (call.target, call.arguments()) {
                (CallTarget::BuiltinMethod { name: "Cancel", receiver }, []) => receiver,
                // The compatibility emitter has no static Task.Cancel route.
                _ => return Ok(None),
            };
            if !matches!(&receiver.kind, ExprKind::Ident(n) if n == name) {
                return Ok(None);
            }
            if !local_task(p, receiver, name) || ty(p, e) != Some(&Type::Bool) {
                return Err(CONTRADICTION.into());
            }
            Some((e.id, receiver.id))
        }
        _ => return Ok(None),
    };
    Ok(Some(RootSites { timer, delay, launch, function, capture, cancel }))
}

/// Inspect all operands, including both arms of short-circuit expressions.
/// A scalar *return type* alone is not proof of an effect-free expression.
fn scalar(p: &CheckedProject, e: &Expr) -> bool {
    if !matches!(ty(p, e), Some(Type::Int(_) | Type::UInt(_) | Type::LitInt(_) | Type::Bool)) {
        return false;
    }
    match p.resolutions.get(e.id as usize) {
        Some(Res::None) => matches!(&e.kind, ExprKind::Ident(_) | ExprKind::Int(_) | ExprKind::Bool(_)),
        Some(Res::Compute { op }) => match op.bind(e) {
            Ok(Inputs::Unary(_, child) | Inputs::Cast(child) | Inputs::BooleanToInteger(child)
                | Inputs::IntegerToBoolean(_, child)) => scalar(p, child),
            Ok(Inputs::Binary(_, a, b) | Inputs::StopOn(_, a, b)) => scalar(p, a) && scalar(p, b),
            Ok(Inputs::Constant(_)) => match &e.kind {
                ExprKind::Binary { left, right, .. } => scalar(p, left) && scalar(p, right),
                ExprKind::WideInt(_) => true,
                _ => false,
            },
            _ => false,
        },
        _ => false,
    }
}

fn scalar_step(p: &CheckedProject, inst: &Instruction) -> bool {
    let block = |b: &wang_core::ir::Body| b.instructions.iter().all(|step| scalar_step(p, step));
    match &inst.op {
        Statement::Bind { init, .. } => scalar(p, init),
        Statement::Evaluate(e) => {
            let Some(call) = resolved(p, e) else { return false };
            let (CallTarget::Builtin("Io.Print" | "Io.Println" | "Panic"), [value]) =
                (call.target, call.arguments()) else { return false };
            scalar(p, value) || (ty(p, value) == Some(&Type::Str)
                && matches!(&value.kind, ExprKind::Str(parts)
                    if parts.iter().all(|part| matches!(part, StrSeg::Text(_)))))
        }
        Statement::Branch { condition, if_true, if_false } => {
            ty(p, condition) == Some(&Type::Bool) && scalar(p, condition)
                && block(if_true) && if_false.as_ref().is_none_or(block)
        }
        Statement::Scope(inner) => block(inner),
        Statement::Return(None) => true,
        _ => false,
    }
}

#[cfg(all(test, target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
mod tests {
    use super::*;
    use crate::tests::in_memory_build;

    const SOURCE: &str = r#"
        async fn report(event: Task) {
            let ok = await event.Join();
            if (ok) { Io.Println(42); } else { Panic("observer"); }
        }
        fn main() {
            let interval: int32 = 23;
            let target = Task.AfterMs(interval);
            let waiter = Task.LaunchResumable(report, target);
            let applied = target.Cancel();
        }
    "#;

    #[test]
    fn fs_root_plan_binds_actual_roles_without_switching_runtime() {
        use cranelift_object::object::{self, Object, ObjectSymbol};

        let build = in_memory_build(SOURCE);
        let compiler = AotCompiler::new(&build, false, None, Vec::new(), false).unwrap();
        let plan = compiler.root_plan.as_ref().unwrap();
        let mut identity = Vec::new();
        plan.bind_compat_cache(|field| identity.push(field.to_owned()));
        assert_eq!(identity[0].as_slice(), b"win64-fs-checked-root-compat-v1");
        assert_eq!(identity[3], [1]);
        assert_eq!(identity[4..].len(), 10);
        assert_eq!(build.program.continuation(&plan.worker).unwrap().sites[0].await_id, plan.wait);
        let (bytes, _, _, _) = compiler.compile().unwrap();
        let file = object::File::parse(bytes.as_slice()).unwrap();
        let mut imports = std::collections::HashSet::new();
        for symbol in file.symbols().filter(|symbol| symbol.is_undefined()) {
            imports.insert(symbol.name().unwrap());
        }
        for name in ["wang_task_after_ms", "wang_task_spawn_resumable", "wang_task_drain"] {
            assert!(imports.contains(name), "missing compatibility import {name}");
        }
        assert!(!imports.iter().any(|name| name.starts_with("wang_task_run_root")));
        assert!(file.symbols().any(|s| s.is_definition() && s.name().ok() == Some("main")));
    }

    #[test]
    fn fs_root_plan_admits_static_join_and_dropped_waiter_without_magic_values() {
        let source = SOURCE.replace("event.Join()", "Task.Join(event)")
            .replace("report", "relay").replace("let waiter = ", "")
            .replace("Task.AfterMs(interval)", "Task.AfterMs(0)");
        let no_cancel = source.replace("let applied = target.Cancel();", "");
        for (text, count) in [(source, 10), (no_cancel, 8)] {
            let build = in_memory_build(&text);
            let compiler = AotCompiler::new(&build, false, None, Vec::new(), false).unwrap();
            assert_eq!(compiler.root_plan.unwrap().roles().count(), count);
        }
    }

    #[test]
    fn fs_root_plan_keeps_wider_valid_images_on_one_compatibility_path() {
        for source in [
            SOURCE.replace("target.Cancel()", "waiter.Cancel()"),
            SOURCE.replace("target.Cancel()", "Task.Cancel(target)"),
            SOURCE.replace("let interval:", "let other = Task.AfterMs(1); let interval:"),
            SOURCE.replace("target.Cancel()", "target.IsDone()"),
            SOURCE.replace("let ok = await event.Join();",
                "let first = await event.Join(); let ok = await event.Join();"),
        ] {
            let build = in_memory_build(&source);
            let compiler = AotCompiler::new(&build, false, None, Vec::new(), false).unwrap();
            assert!(compiler.root_plan.is_none());
        }
    }

    #[test]
    fn fs_root_plan_does_not_claim_explicitly_erased_results() {
        for binding in ["waiter", "applied"] {
            let source = SOURCE.replace(&format!("let {binding} ="), &format!("let {binding}: any ="));
            let build = in_memory_build(&source);
            let p = build.program.as_ref();
            let main = &p.functions[&p.main_key().unwrap()];
            let body = executable_body(p, main).unwrap().unwrap();
            let erased = body.instructions.iter().find_map(|inst| match &inst.op {
                Statement::Bind { name, init } if name == binding => Some(init),
                _ => None,
            }).unwrap();
            assert_eq!(ty(p, erased), Some(&Type::Any));
            let compiler = AotCompiler::new(&build, false, None, Vec::new(), false).unwrap();
            assert!(compiler.root_plan.is_none(), "{binding}");
        }
    }

    #[test]
    fn fs_root_plan_rejects_contradictions_before_lookup_and_again_before_codegen() {
        let mut build = in_memory_build(SOURCE);
        let mut compiler = AotCompiler::new(&build, false, None, Vec::new(), false).unwrap();
        let plan = compiler.root_plan.as_mut().unwrap();
        let launch = plan.launch;
        plan.wait = plan.target;
        assert!(matches!(compiler.compile(), Err(e) if e.contains(CONTRADICTION)));

        // with_packages precedes even a warm native cache lookup. The same
        // source and IDs cannot excuse a launch that no longer has Task type.
        std::sync::Arc::make_mut(&mut build.program).types[launch as usize] = Type::Bool;
        assert!(matches!(
            AotCompiler::new(&build, false, None, Vec::new(), false),
            Err(e) if e.contains(CONTRADICTION)
        ));
    }
}

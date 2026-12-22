//! One explicit non-watching CLI interpreter invocation. Never arm an
//! already loaded or caller-supplied VM.

use std::collections::BTreeSet;
use std::sync::Arc;

use super::{CheckedProject, Diagnostic, Vm};
use crate::host::StdHost;

#[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
use super::{root_eligibility::Eligibility, FnDef, PublicationPhase, RuntimeError, Value};
#[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
use crate::scheduler::{
    ordinary_join_observation::JoinStats,
    ordinary_ownership::{CloseScope, DrainStatus, Ledger},
    SchedulerBinding,
};
#[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
use std::time::{Duration, Instant};

#[cfg(all(test, feature = "private-win64-managed-task-vm", target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
struct ManagedSourceWitness {
    slots: Vec<std::sync::Weak<crate::builtins::TaskSlot>>,
    outcomes: Vec<crate::builtins::TaskOutcome>,
    physical: Option<(usize, usize)>,
}

type Unretired<'a> = &'a mut dyn FnMut(&[Diagnostic]) -> std::convert::Infallible;

#[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
#[path = "typed_scalar_frame.rs"]
mod typed_scalar_frame;
#[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
mod shutdown_diagnostic;

/// Cold load and execution have different existing CLI diagnostic paths.
#[doc(hidden)]
#[derive(Debug)]
pub enum FreshCliFailure {
    Load(Vec<Diagnostic>),
    Run(Vec<Diagnostic>),
}

enum TypedRootOrigin<'a> {
    Existing,
    #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    StockSource(Option<Unretired<'a>>),
    #[cfg(not(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc")))]
    _Unsupported(std::marker::PhantomData<&'a ()>),
}

impl Vm<StdHost> {
    /// Dispatch a successful source build for a one-shot CLI invocation.
    #[doc(hidden)]
    pub fn run_fresh_cli_source(
        source: crate::driver::FreshCliSource, args: Vec<String>,
    ) -> Result<i32, FreshCliFailure> {
        Self::run_fresh_cli_input(source, false, args)
    }

    /// Stock source CLI only. An unretired domain is never returned as a
    /// reusable Rust VM or dropped as though it had quiesced. The executable
    /// owns the non-returning diagnostic/termination edge and invokes it
    /// while this stack still owns the original timer and worker.
    #[doc(hidden)]
    pub fn run_fresh_cli_run_source(
        source: crate::driver::FreshCliRunSource, args: Vec<String>,
        on_unretired: impl FnOnce(&[Diagnostic]) -> std::convert::Infallible,
    ) -> Result<i32, FreshCliFailure> {
        let (source, deadline) = source.into_parts();
        if !deadline {
            let mut once = Some(on_unretired);
            let mut terminate = |diagnostics: &[Diagnostic]| once.take().expect("linear CLI terminal")(diagnostics);
            return Self::run_fresh_cli_input_with_terminal(source, true, args, Some(&mut terminate));
        }
        #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
        {
            let (project, allowed) = source.into_parts();
            Self::dispatch_checked_deadline(project, allowed, args, on_unretired)
        }
        #[cfg(not(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc")))]
        {
            let _ = (source, args, on_unretired);
            Err(FreshCliFailure::Load(vec![Diagnostic::error_code(
                None, crate::Span::default(), "E_TYPED_TASK_EXECUTOR",
                "checked deadline execution requires fresh Windows x64 MSVC source",
            )]))
        }
    }

    /// Nondefault source-only ordinary VM Task carrier. Neither this
    /// certificate nor a managed value can be opened from a package.
    #[cfg(all(feature = "private-win64-managed-task-vm", target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    #[doc(hidden)]
    pub fn run_win64_managed_task_source(
        source: crate::driver::FreshCliSource, args: Vec<String>,
        on_unretired: impl FnOnce(&[Diagnostic]) -> std::convert::Infallible,
    ) -> Result<i32, FreshCliFailure> {
        let mut callback = Some(on_unretired);
        let mut terminal = |errors: &[Diagnostic]| callback.take().expect("linear CLI terminal")(errors);
        Self::run_managed_task_input(
            source, args, &mut terminal,
            #[cfg(test)]
            None,
        )
    }

    #[cfg(all(feature = "private-win64-managed-task-vm", target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    fn run_managed_task_input(
        source: crate::driver::FreshCliSource, args: Vec<String>, terminal: Unretired<'_>,
        #[cfg(test)]
        receipt: Option<&mut Option<ManagedSourceWitness>>,
    ) -> Result<i32, FreshCliFailure> {
        let (project, allowed) = source.into_parts();
        let rejected = || FreshCliFailure::Load(vec![Diagnostic::error_code(
            None, crate::Span::default(), "E_TASK_CARRIER_UNPROVEN",
            "managed Task requires a closed checked ordinary source root",
        )]);
        let plan = super::managed_task::Plan::prove(&project).ok_or_else(rejected)?;
        let vm = load_fresh(&project, allowed.as_ref(), args)?;
        let mut root = (FreshCli { vm, project: &project }).arm_managed(plan).map_err(|_| rejected())?;
        // Only this source-only opt-in owns the new bounded pool. Do not
        // change ordinary or typed-deadline scheduler parallelism.
        let workers = std::thread::available_parallelism().map_or(1, |n| n.get().min(2));
        let pool = crate::scheduler::OwnedScheduler::new(workers, root.vm.fs_grants.clone());
        let binding = SchedulerBinding::Owned(pool);
        let scheduler = binding.queue().clone();
        root.vm.scheduler = Some(binding);
        let scope = crate::builtins::managed_task::Scope::root(
            scheduler.identity(), &project, allowed.as_ref(),
        );
        root.vm.managed_task_scope = Some(scope.clone());
        drop(scheduler);
        #[cfg(test)]
        if receipt.is_some() {
            root.vm.managed_task_witness = Some(Vec::new());
        }
        let finished = root.invoke();
        #[cfg(test)]
        let slots = finished.vm.managed_task_witness.clone();
        let (result, physical) = finished.finish_with_terminal(ROOT_ERROR_GRACE, Some(terminal));
        #[cfg(test)]
        if let Some(receipt) = receipt {
            *receipt = Some(ManagedSourceWitness {
                slots: slots.unwrap_or_default(), outcomes: scope.completed_outcomes(), physical,
            });
        }
        #[cfg(not(test))]
        let _ = physical;
        result
    }

    fn run_typed_root(
        project: Arc<CheckedProject>, allowed: Option<BTreeSet<String>>, args: Vec<String>,
        _origin: TypedRootOrigin<'_>,
    ) -> Result<i32, FreshCliFailure> {
        let denied = || FreshCliFailure::Load(vec![Diagnostic::error_code(
            None, crate::Span::default(), "E_TYPED_TASK_EXECUTOR",
            "typed task requires an eligible fresh main",
        )]);
        #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
        {
            let grant = if project.linked_i32_parent.is_some() {
                if !matches!(&_origin, TypedRootOrigin::StockSource(Some(_))) {
                    return Err(denied());
                }
                super::typed_task::Grant::root_linked(&project).ok_or_else(denied)?
            } else {
                super::typed_task::Grant::root(&project).ok_or_else(denied)?
            };
            let requires_stock_terminal = grant.requires_stock_terminal();
            let (frame, terminal) = match _origin {
                TypedRootOrigin::StockSource(terminal) => {
                    (if grant.allows_detached_shape() { typed_scalar_frame::Plan::prove(&project) } else { None }, terminal)
                }
                TypedRootOrigin::Existing => (None, None),
            };
            // Only explicitly sealed cold shapes have the stock CLI terminal.
            // Other stock source-only shapes cannot gain authority by reopen.
            if requires_stock_terminal && terminal.is_none() { return Err(denied()); }
            let mut vm = Vm::new(StdHost::with_args(args));
            vm.set_allowed_modules(allowed.as_ref());
            vm.typed_task = Some(grant);
            vm.load(project.clone(), false).map_err(FreshCliFailure::Load)?;
            let root = (FreshCli { vm, project: &project }).arm().map_err(|_| denied())?;
            if let Some(frame) = frame {
                return typed_scalar_frame::run(root, &project, frame, terminal);
            }
            if requires_stock_terminal {
                root.invoke().finish_with_terminal(ROOT_ERROR_GRACE, terminal).0
            } else {
                root.invoke().finish(ROOT_ERROR_GRACE)
            }
        }
        #[cfg(not(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc")))]
        { let _ = (project, allowed, args); Err(denied()) }
    }

    fn run_fresh_cli_input(
        source: crate::driver::FreshCliSource, stock: bool, args: Vec<String>,
    ) -> Result<i32, FreshCliFailure> {
        Self::run_fresh_cli_input_with_terminal(source, stock, args, None)
    }

    fn run_fresh_cli_input_with_terminal(
        source: crate::driver::FreshCliSource, stock: bool, args: Vec<String>,
        terminal: Option<Unretired<'_>>,
    ) -> Result<i32, FreshCliFailure> {
        let (project, allowed) = source.into_parts();
        #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
        if project.uses_typed_tasks() {
            let origin = if stock { TypedRootOrigin::StockSource(terminal) } else { TypedRootOrigin::Existing };
            return Self::run_typed_root(project, allowed, args, origin);
        }
        Self::run_fresh_cli_inner_with_origin(
            project, allowed.as_ref(), args, terminal, stock,
            #[cfg(all(test, target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
            None,
        )
    }

    /// Compatibility entry for already checked projects with no dispatch origin.
    /// Does not take custody of a caller's VM, host, or scheduler.
    #[doc(hidden)]
    pub fn run_fresh_cli(
        project: Arc<CheckedProject>,
        allowed_modules: Option<&BTreeSet<String>>,
        args: Vec<String>,
    ) -> Result<i32, FreshCliFailure> {
        Self::run_fresh_cli_inner(
            project, allowed_modules, args, None,
            #[cfg(all(test, target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
            None,
        )
    }

    fn run_fresh_cli_inner(
        project: Arc<CheckedProject>,
        allowed_modules: Option<&BTreeSet<String>>,
        args: Vec<String>,
        terminal: Option<Unretired<'_>>,
        #[cfg(all(test, target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
        join_witness: Option<&mut Option<Arc<Ledger>>>,
    ) -> Result<i32, FreshCliFailure> {
        // Already checked compatibility callers have no stock source origin,
        // even if an internal test supplies a physical retirement witness.
        Self::run_fresh_cli_inner_with_origin(
            project, allowed_modules, args, terminal, false,
            #[cfg(all(test, target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
            join_witness,
        )
    }

    fn run_fresh_cli_inner_with_origin(
        project: Arc<CheckedProject>,
        allowed_modules: Option<&BTreeSet<String>>,
        args: Vec<String>,
        terminal: Option<Unretired<'_>>,
        stock_source: bool,
        #[cfg(all(test, target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
        join_witness: Option<&mut Option<Arc<Ledger>>>,
    ) -> Result<i32, FreshCliFailure> {
        let mut vm = load_fresh(&project, allowed_modules, args)?;
        #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
        {
            vm = match (FreshCli { vm, project: &project }).arm() {
                Ok(root) => {
                    #[cfg(all(test, target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
                    let root = match join_witness {
                        Some(receipt) => root.with_join_witness(receipt),
                        None => root,
                    };
                    let finished = root.invoke();
                    // Archive terminals also own cleanup, but they do not
                    // grant this stock source diagnostic output policy.
                    let owner_scope = if stock_source && terminal.is_some() {
                        match finished.vm.scheduler.as_ref() {
                            Some(binding @ SchedulerBinding::Owned(_)) => Some(binding.queue().identity()),
                            _ => None,
                        }
                    } else {
                        None
                    };
                    let (result, retirement) = finished.finish_with_terminal(ROOT_ERROR_GRACE, terminal);
                    if owner_scope.is_none() { return result; }
                    return shutdown_diagnostic::ordinary_result(result, owner_scope, retirement);
                }
                Err(fresh) => fresh.vm,
            };
        }
        #[cfg(not(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc")))]
        let _ = (terminal, stock_source);
        // Ineligible remains an ordinary run on the very same loaded VM.
        vm.run().map_err(FreshCliFailure::Run)
    }
}

fn load_fresh(
    project: &Arc<CheckedProject>,
    allowed_modules: Option<&BTreeSet<String>>,
    args: Vec<String>,
) -> Result<Vm<StdHost>, FreshCliFailure> {
    let mut vm = Vm::new(StdHost::with_args(args));
    vm.set_allowed_modules(allowed_modules);
    // Do not substitute the owned archive host policy or rerun a loader on
    // fallback. Its first diagnostic and all original load effects win.
    vm.load(project.clone(), false).map_err(FreshCliFailure::Load)?;
    Ok(vm)
}

#[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
struct FreshCli<'p> {
    vm: Vm<StdHost>,
    project: &'p Arc<CheckedProject>,
}

#[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
impl<'p> FreshCli<'p> {
    fn fresh_entry(&self) -> Option<&'p FnDef> {
        if !Arc::ptr_eq(self.vm.project()?, self.project)
            || self.vm.scheduler.is_some()
            || self.vm.ordinary_owner.is_some()
            || self.vm.in_worker
            || self.vm.current_task.is_some()
            || self.vm.cancel_flag.is_some()
            || self.vm.call_depth != 0
            || self.vm.publication_phase != PublicationPhase::Idle
            || self.vm.reload_count != 0
            || Arc::strong_count(&self.vm.reload_slot) != 1
            || !self.vm.reload_slot.lock().is_ok_and(|pending| pending.is_none())
        {
            return None;
        }
        let project: &'p CheckedProject = self.project.as_ref();
        Vm::<StdHost>::run_entry(project).ok()
    }

    fn eligible(&self) -> Option<&'p FnDef> {
        let entry = self.fresh_entry()?;
        let project: &'p CheckedProject = self.project.as_ref();
        // This includes all actual cold initializers: ordinary workers
        // replay them before receiving the ledger's worker authority.
        let proof = if self.vm.typed_task.as_ref().is_some_and(|grant| grant.is_linked()) {
            let linked = crate::ir::CheckedLinkedI32Root::checked(project)?;
            Eligibility::prove_linked(project, &linked)
        } else if self.vm.typed_task.as_ref().is_some_and(|grant| grant.is_deadline()) {
            Eligibility::prove_deadline(project)
        } else {
            Eligibility::prove(project)
        };
        proof.ok()?.matches(project, entry).then_some(entry)
    }

    fn arm(self) -> Result<Root<'p, &'p FnDef>, Self> {
        let Some(entry) = self.eligible() else { return Err(self); };
        Ok(self.arm_entry(entry, true))
    }

    #[cfg(all(feature = "private-win64-managed-task-vm", target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    fn arm_managed(self, proof: super::managed_task::Plan) -> Result<Root<'p, &'p FnDef>, Self> {
        let Some(entry) = self.fresh_entry().filter(|entry| proof.matches(self.project, entry))
            else { return Err(self) };
        let mut root = self.arm_entry(entry, false);
        root.vm.managed_task_plan = Some(proof);
        Ok(root)
    }

    fn arm_entry(mut self, entry: &'p FnDef, report_join: bool) -> Root<'p, &'p FnDef> {
        let global_free = self.project.globals.is_empty();
        let join_stats = (report_join && global_free && std::env::var("WANG_JOIN_STATS").as_deref() == Ok("1"))
            .then(|| Arc::new(JoinStats::default()));
        let (close, authority) = Ledger::fresh_cli_scope(global_free, join_stats.clone());
        self.vm.ordinary_owner = Some(authority);
        Root { vm: self.vm, project: self.project.as_ref(), state: entry, close, join_stats }
    }
}

#[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
fn append_ordinary_error_debt(diagnostics: &mut Vec<Diagnostic>, debt: &crate::scheduler::ordinary_error::Debt) {
    use crate::scheduler::ordinary_error::Debt;
    if *debt == Debt::Timeout {
        if !diagnostics.iter().any(|d| d.code.as_deref() == Some("E_ROOT_DRAIN_TIMEOUT")) {
            diagnostics.push(Diagnostic::error_code(
                None, crate::Span::default(), "E_ROOT_DRAIN_TIMEOUT",
                "owned ordinary timer or worker did not physically retire within the root cleanup budget",
            ));
        }
    } else {
        diagnostics.push(Diagnostic::error_code(
            None, crate::Span::default(), "E_ROOT_DRAIN_STATE",
            format!("owned ordinary timer or worker retirement could not be proved: {debt:?}"),
        ));
    }
}

// Budget for the one private cooperative error drain, not a runtime
// deadline for main/host I/O or a proof of worker thread exit.
#[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
const ROOT_ERROR_GRACE: Duration = Duration::from_secs(2);

#[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
struct Root<'p, State> {
    vm: Vm<StdHost>,
    project: &'p CheckedProject,
    state: State,
    close: CloseScope,
    join_stats: Option<Arc<JoinStats>>,
}

#[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
impl<'p> Root<'p, &'p FnDef> {
    #[cfg(test)]
    fn with_join_witness(mut self, receipt: &mut Option<Arc<Ledger>>) -> Self {
        // Arm and load through the same gate as the stock CLI before adding
        // either observational fixture input. Do not enable Join from here.
        let owner = self.vm.ordinary_owner.as_ref().expect("fresh CLI root");
        *receipt = Some(owner.observe_fresh_join_fixture());
        let queue = crate::scheduler::OwnedScheduler::new(2, self.vm.fs_grants.clone());
        self.vm.scheduler = Some(crate::scheduler::SchedulerBinding::Owned(queue));
        self
    }

    fn invoke(mut self) -> Root<'p, Result<Value, RuntimeError>> {
        let outcome = self.vm.invoke_main(self.state, PublicationPhase::OneShotMain);
        let outcome = outcome.and_then(|value| {
            // Missing observations are errors too. Preserve all outstanding
            // slots until the same root drains or reports physical debt.
            if self.vm.typed_task.as_ref().is_some_and(|grant| !grant.consumed()) {
                return Err(RuntimeError::new(self.state.module, self.state.span,
                    "typed task missing final observation").with_code("E_TYPED_TASK_STATE"));
            }
            Ok(value)
        });
        self.vm.ordinary_owner = None;
        Root { vm: self.vm, project: self.project, state: outcome, close: self.close,
            join_stats: self.join_stats }
    }
}

#[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
impl Root<'_, Result<Value, RuntimeError>> {
    fn finish(self, grace: Duration) -> Result<i32, FreshCliFailure> {
        self.finish_with_worker_joins(grace).0
    }

    fn finish_with_worker_joins(
        self, grace: Duration,
    ) -> (Result<i32, FreshCliFailure>, Option<(usize, usize)>) {
        self.finish_with_terminal(grace, None)
    }

    fn finish_with_terminal(
        mut self, grace: Duration, terminal: Option<Unretired<'_>>,
    ) -> (Result<i32, FreshCliFailure>, Option<(usize, usize)>) {
        match self.state {
            Ok(value) => {
                if self.project.typed_task_group || self.project.has_stock_typed_observation()
                    || self.vm.typed_task.as_ref().is_some_and(|grant| grant.is_linked())
                {
                    // Authenticated packets follow body/counter retirement,
                    // but successful exit still owes a physical pool join.
                    let max_workers = if self.project.typed_task_group { 2 } else { 1 };
                    let terminal = terminal.expect("checked typed source requires stock terminal");
                    let mut errors = Vec::new();
                    let Some(SchedulerBinding::Owned(pool)) = self.vm.scheduler.as_mut() else {
                        append_ordinary_error_debt(&mut errors, &crate::scheduler::ordinary_error::Debt::State);
                        match terminal(&errors) {}
                    };
                    let now = Instant::now();
                    let mut owner = pool.ordinary_error_owner();
                    let proof = match owner.retire_until(now.checked_add(grace).unwrap_or(now)) {
                        Ok(proof) => proof,
                        Err(debt) => {
                            append_ordinary_error_debt(&mut errors, &debt);
                            match terminal(&errors) {}
                        }
                    };
                    let joins = Some((proof.joined, proof.panicked));
                    if let Value::Int(n) = value {
                        if (1..=max_workers).contains(&proof.joined) && proof.panicked == 0 {
                            if let Ok(code) = i32::try_from(n) { return (Ok(code), joins); }
                        }
                    }
                    append_ordinary_error_debt(&mut errors, &crate::scheduler::ordinary_error::Debt::State);
                    return (Err(FreshCliFailure::Run(errors)), joins);
                }
                let code = self.vm.finish_main_success(value);
                // Successful main has waited for accepted work, not for the
                // OS workers themselves. Consume only this one-shot owner's
                // pool. The normal finish gate rechecks pending under the
                // submit lock and joins the actual (possibly grown) pool.
                // Never close an attached scheduler or cancel successful work.
                let joins = match self.vm.scheduler.take() {
                    Some(SchedulerBinding::Owned(owner)) => owner.finish(),
                    _ => None,
                };
                if let Some(stats) = self.join_stats {
                    stats.write_summary();
                }
                (Ok(code), joins)
            }
            Err(error) => {
                let original = error.diagnostic(self.project);
                let now = Instant::now();
                let until = now.checked_add(grace).unwrap_or(now);
                let mut drained = self.close.on_error_until(original, until);
                // Timerless ordinary work still owns physical workers, even
                // after its ledger is quiet. The stock one-shot terminal can
                // retain those handles on the original stack on expiry.
                if let (Some(terminal), Some(SchedulerBinding::Owned(pool))) =
                    (terminal, self.vm.scheduler.as_mut())
                {
                    use crate::scheduler::ordinary_error::Debt;
                    let mut owner = pool.ordinary_error_owner();
                    let proof = if drained.status == DrainStatus::Quiet {
                        owner.retire_until(until)
                    } else {
                        Err(Debt::Timeout)
                    };
                    match proof {
                        Ok(proof) => {
                            let _joined_timer = proof.timer;
                            if proof.panicked != 0 {
                                drained.diagnostics.push(Diagnostic::error_code(
                                    None, crate::Span::default(), "E_ROOT_DRAIN_STATE",
                                    "an owned ordinary worker panicked before physical retirement",
                                ));
                            }
                            return (Err(FreshCliFailure::Run(drained.diagnostics)),
                                Some((proof.joined, proof.panicked)));
                        }
                        Err(debt) => {
                            append_ordinary_error_debt(&mut drained.diagnostics, &debt);
                            // Never return a reusable Rust VM, release an
                            // unproved worker handle, or report it joined.
                            // The real CLI callback diagnoses and exits.
                            match terminal(&drained.diagnostics) {}
                        }
                    }
                }
                // Only the fresh CLI owns admission: main has exited, and
                // Quiet means all reservations, bodies, and wake tails retired.
                // Do not wait for work or claim reuse if the scope timed out.
                let joins = if drained.status == DrainStatus::Quiet {
                    match self.vm.scheduler.take() {
                        Some(SchedulerBinding::Owned(owner)) => owner.finish_already_quiet(),
                        _ => None,
                    }
                } else {
                    None
                };
                (Err(FreshCliFailure::Run(drained.diagnostics)), joins)
            }
        }
    }
}


#[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
pub(super) mod checked_deadline {
    use std::thread::{self, ThreadId};
    use std::time::Instant;

    use super::*;
    use crate::builtins::typed_result::RootThread;
    use crate::scheduler::typed_deadline::{DeadlineWorker, Owner};
    use crate::timer_queue::owned::{ReactorRetireError, ReactorRetirement};
    use super::super::typed_task::{DeadlineRunState, Grant};
    #[cfg(test)]
    use super::super::typed_task::DeadlineFixtureConfig;

    // One policy for the existing bounded CLI task observation, with a
    // separate cleanup window after failure. Neither is a Windows scheduling
    // guarantee. No public option, environment value or probe changes either.
    const OBSERVATION_BUDGET: Duration = Duration::from_secs(2);
    const CLEANUP_BUDGET: Duration = Duration::from_secs(2);

    fn denied() -> FreshCliFailure {
        FreshCliFailure::Load(vec![Diagnostic::error_code(
            None, crate::Span::default(), "E_TYPED_TASK_EXECUTOR",
            "typed deadline execution requires the exact eligible fresh main",
        )])
    }

    impl Vm<StdHost> {
        pub(super) fn dispatch_checked_deadline(
            project: Arc<CheckedProject>, allowed: Option<BTreeSet<String>>, args: Vec<String>,
            on_unretired: impl FnOnce(&[Diagnostic]) -> std::convert::Infallible,
        ) -> Result<i32, FreshCliFailure> {
            // Establish and recheck the private grant before loading or
            // allowing any user effect. This branch never enters legacy run.
            let grant = Grant::root_deadline(&project, OBSERVATION_BUDGET, #[cfg(test)] None)
                .ok_or_else(denied)?;
            let mut run = Self::checked_deadline_root(project, allowed, grant, StdHost::with_args(args))?;
            match run.finish_until(Instant::now() + CLEANUP_BUDGET) {
                Progress::Finished { result, .. } => result,
                Progress::Retained(debt) => {
                    let diagnostics = run.retained_diagnostics(debt);
                    match on_unretired(&diagnostics) {}
                }
            }
        }

        fn checked_deadline_root(
            project: Arc<CheckedProject>, allowed: Option<BTreeSet<String>>, grant: Grant, host: StdHost,
        ) -> Result<DeadlineRun, FreshCliFailure> {
            let mut vm = Vm::new(host);
            vm.set_allowed_modules(allowed.as_ref());
            vm.typed_task = Some(grant);
            vm.load(project.clone(), false).map_err(FreshCliFailure::Load)?;
            let root = (FreshCli { vm, project: &project }).arm().map_err(|_| denied())?;
            Ok(invoke(root))
        }

        #[cfg(test)]
        pub(super) fn invoke_authored_deadline_fixture(
            packet: crate::driver::FreshCliDeadlineFixture,
            config: DeadlineFixtureConfig,
        ) -> Result<DeadlineRun, FreshCliFailure> {
            Self::dispatch_deadline_fixture(packet, config, StdHost::with_args(vec![]))
        }

        #[cfg(test)]
        pub(super) fn invoke_authored_deadline_with_stdout_fixture(
            packet: crate::driver::FreshCliDeadlineFixture,
            config: DeadlineFixtureConfig,
            output: impl std::io::Write + Send + 'static,
        ) -> Result<DeadlineRun, FreshCliFailure> {
            Self::dispatch_deadline_fixture(packet, config, StdHost::with_fixture_stdout(output))
        }

        #[cfg(test)]
        fn dispatch_deadline_fixture(
            packet: crate::driver::FreshCliDeadlineFixture,
            config: DeadlineFixtureConfig,
            host: StdHost,
        ) -> Result<DeadlineRun, FreshCliFailure> {
            let (project, allowed) = packet.into_parts();
            let grant = Grant::root_deadline_fixture(&project, config).ok_or_else(denied)?;
            Self::checked_deadline_root(project, allowed, grant, host)
        }
    }

    fn invoke(root: Root<'_, &FnDef>) -> DeadlineRun {
        let Root { mut vm, project, state: entry, close, .. } = root;
        let deadline = vm.typed_task.as_mut().and_then(Grant::deadline_mut)
            .expect("checked deadline root grant");
        deadline.close = Some(CloseOwner::new(close, deadline.root));
        let result = vm.invoke_main(entry, PublicationPhase::OneShotMain);
        let mut grant = vm.typed_task.take().expect("checked deadline root grant");
        let result = result.and_then(|value| {
            if !grant.consumed() {
                return Err(RuntimeError::new(entry.module, entry.span,
                    "typed task missing final observation").with_code("E_TYPED_TASK_STATE"));
            }
            Ok(value)
        }).map_err(|error| error.diagnostic(project));
        let mut deadline = grant.take_deadline().expect("checked deadline custody");
        vm.ordinary_owner = None; // no new authority can outlive main
        let custody = deadline.close.as_mut().expect("root's same close authority");
        let capture = custody.capture_pool(&mut vm.scheduler);
        if result.is_err() {
            custody.cancellation_pending = true;
        }
        DeadlineRun { vm, deadline, result: Some(result), capture_debt: capture.err() }
    }

    #[derive(Clone, Copy, Debug, Eq, PartialEq)]
    pub(in crate::interp) enum CloseDebt {
        Timer(ReactorRetireError),
        Worker(ReactorRetireError),
        Ledger,
        Timeout,
    }

    impl CloseDebt {
        pub(in crate::interp) fn code(self) -> &'static str {
            if self == Self::Timeout { "E_ROOT_DRAIN_TIMEOUT" } else { "E_TYPED_TASK_STATE" }
        }
    }

    #[derive(Clone, Copy)]
    struct Physical {
        reactor: ReactorRetirement,
        worker: Option<ThreadId>,
    }

    /// The same root owns this authority before main, at its lexical await,
    /// and in every retained retry. No handle is duplicated or replaced.
    pub(in crate::interp) struct CloseOwner {
        root: RootThread,
        close: CloseScope,
        pub(in crate::interp) timer: Option<Owner>,
        worker: Option<DeadlineWorker>,
        cancellation_pending: bool,
        timer_retired: Option<ReactorRetirement>,
        physical: Option<Physical>,
        sticky_close: Option<CloseDebt>,
    }

    impl CloseOwner {
        fn new(close: CloseScope, root: RootThread) -> Self {
            Self { root, close, timer: None, worker: None, cancellation_pending: false,
                timer_retired: None, physical: None, sticky_close: None }
        }

        pub(in crate::interp) fn capture_pool(
            &mut self, slot: &mut Option<SchedulerBinding>,
        ) -> Result<(), CloseDebt> {
            if !self.root.is_current() {
                return Err(CloseDebt::Ledger);
            }
            match &*slot {
                None => return Ok(()),
                Some(SchedulerBinding::Owned(_)) if self.worker.is_none() => {}
                _ => return Err(CloseDebt::Worker(ReactorRetireError::State)),
            }
            let Some(SchedulerBinding::Owned(pool)) = slot.take() else { unreachable!() };
            self.worker = Some(DeadlineWorker::new(pool, self.root));
            Ok(())
        }

        fn advance(&mut self) -> Result<Option<Physical>, CloseDebt> {
            if self.cancellation_pending {
                if let Some(owner) = &self.timer {
                    if !owner.try_cancel_checked().map_err(CloseDebt::Timer)? {
                        return Ok(None);
                    }
                }
                self.cancellation_pending = false;
            }
            let reactor = match self.timer_retired {
                Some(retired) => retired,
                None => {
                    let proof = if let Some(owner) = &mut self.timer {
                        match owner.retire_timer_until(Instant::now()) {
                            Ok(proof) => proof,
                            Err(ReactorRetireError::Active | ReactorRetireError::Timeout) => return Ok(None),
                            Err(error) => return Err(CloseDebt::Timer(error)),
                        }
                    } else {
                        ReactorRetirement::NeverStarted
                    };
                    self.timer_retired = Some(proof);
                    proof
                }
            };
            if !self.close.try_close_checked_deadline().map_err(|_| CloseDebt::Ledger)? {
                return Ok(None);
            }
            let worker = if let Some(pool) = &mut self.worker {
                match pool.try_retire() {
                    Ok(proof) => proof,
                    Err(ReactorRetireError::Active) => return Ok(None),
                    Err(error) => return Err(CloseDebt::Worker(error)),
                }
            } else {
                None
            };
            Ok(Some(Physical { reactor, worker }))
        }

        fn finish_until(&mut self, until: Instant) -> Result<Physical, CloseDebt> {
            if !self.root.is_current() {
                return Err(CloseDebt::Ledger);
            }
            if let Some(receipt) = self.physical {
                return Ok(receipt);
            }
            loop {
                match self.advance() {
                    Ok(Some(proof)) => {
                        self.physical = Some(proof);
                        return Ok(proof);
                    }
                    Err(debt) => return Err(self.retain(debt)),
                    Ok(None) => {}
                }
                let left = until.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    return Err(self.retain(CloseDebt::Timeout));
                }
                thread::sleep(left.min(Duration::from_millis(1)));
            }
        }

        fn retain(&mut self, debt: CloseDebt) -> CloseDebt {
            self.sticky_close.get_or_insert(debt);
            debt
        }

        /// This is the only gate from the worker candidate to Wang binding.
        /// A caller can later retire the same debt, but never restore value
        /// publication eligibility after a failed/expired pre-bind attempt.
        pub(in crate::interp) fn confirm_before_bind(&mut self, until: Instant) -> Result<(), CloseDebt> {
            if !self.root.is_current() {
                return Err(CloseDebt::Ledger);
            }
            if let Some(debt) = self.sticky_close {
                return Err(debt);
            }
            let physical = self.finish_until(until)?;
            if Instant::now() >= until {
                return Err(self.retain(CloseDebt::Timeout));
            }
            if !matches!(physical.reactor, ReactorRetirement::Joined(_)) || physical.worker.is_none() {
                return Err(self.retain(CloseDebt::Ledger));
            }
            Ok(())
        }
    }

    #[derive(Debug)]
    pub(super) enum Progress {
        Retained(CloseDebt),
        Finished {
            result: Result<i32, FreshCliFailure>,
            reactor: ReactorRetirement,
            worker: Option<ThreadId>,
        },
    }

    /// An outcome alone cannot release live custody. Explicitly retain this
    /// object across failure; a retry only cleans up, never re-enters main.
    #[must_use = "retain and finish the exact root if close reports outstanding custody"]
    pub(super) struct DeadlineRun {
        vm: Vm<StdHost>,
        deadline: DeadlineRunState,
        result: Option<Result<Value, Diagnostic>>,
        capture_debt: Option<CloseDebt>,
    }

    impl DeadlineRun {
        #[cfg(test)]
        pub(super) fn take_probe(&mut self) -> Option<crate::timer_queue::RetirementProbe> {
            self.deadline.probe.take()
        }

        #[cfg(test)]
        pub(super) fn pre_bind_active(&self) -> Option<usize> { self.deadline.pre_bind_active }

        #[cfg(test)]
        pub(super) fn bound_int32(&self) -> Option<i32> { self.deadline.bound_int32 }

        #[cfg(test)]
        pub(super) fn pre_bind_physical(&self) -> Option<(ReactorRetirement, Option<ThreadId>)> {
            let physical = self.deadline.close.as_ref()?.physical?;
            Some((physical.reactor, physical.worker))
        }

        #[cfg(test)]
        pub(super) fn retained_origins(&self) -> Option<(ThreadId, ThreadId)> {
            let close = self.deadline.close.as_ref()?;
            Some((close.timer.as_ref()?.original_thread_fixture()?,
                close.worker.as_ref()?.original_thread_fixture()?))
        }

        fn retained_diagnostics(&self, debt: CloseDebt) -> Vec<Diagnostic> {
            let mut diagnostics: Vec<_> = self.result.as_ref().and_then(|result| result.as_ref().err())
                .cloned().into_iter().collect();
            if !diagnostics.iter().any(|d| d.code.as_deref() == Some(debt.code())) {
                diagnostics.push(Diagnostic::error_code(None, crate::Span::default(), debt.code(),
                    "typed deadline resources did not retire before the CLI cleanup deadline"));
            }
            diagnostics
        }

        pub(super) fn finish_until(&mut self, until: Instant) -> Progress {
            if !self.deadline.root.is_current() || self.result.is_none() {
                return Progress::Retained(CloseDebt::Ledger);
            }
            if let Some(debt) = self.capture_debt {
                return Progress::Retained(debt);
            }
            let close = self.deadline.close.as_mut().expect("root's same close authority");
            let physical = match close.finish_until(until) {
                Ok(physical) => physical,
                Err(debt) => return Progress::Retained(debt),
            };
            let result = self.result.take().expect("one root result");
            let result = match (result, close.sticky_close) {
                (Ok(value), None) => Ok(self.vm.finish_main_success(value)),
                (Err(original), None) => Err(FreshCliFailure::Run(vec![original])),
                (result, Some(debt)) => {
                    let mut diagnostics: Vec<_> = result.err().into_iter().collect();
                    if !diagnostics.iter().any(|d| d.code.as_deref() == Some(debt.code())) {
                        diagnostics.push(Diagnostic::error_code(None, crate::Span::default(), debt.code(),
                            "typed root close was not proved within its original budget"));
                    }
                    Err(FreshCliFailure::Run(diagnostics))
                }
            };
            Progress::Finished { result, reactor: physical.reactor, worker: physical.worker }
        }
    }
}

#[cfg(all(test, target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
mod tests;

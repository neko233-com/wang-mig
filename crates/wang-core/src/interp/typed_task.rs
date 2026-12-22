//! Direct lexical pairs or one bounded checked task group. Neither a Wang Value nor a
//! process-wide handle carries the observer. Worker VMs only get load access.
use super::*;
use crate::host::StdHost;
use crate::builtins::typed_result::{has_root_role, join_all, Observer, RootThread};
use crate::ir::{CheckedHelperInput, CheckedHelperPlan, CheckedOwnerAction, CheckedRootTasks, CheckedTypedAwait, CheckedTypedHandoff, CheckedTypedLaunch, TypedTaskKind};
use crate::scheduler::{OwnedScheduler, OwnedTypedText, SchedulerBinding};
use std::time::{Duration, Instant};
use super::root_cli_bridge::checked_deadline::CloseOwner;


#[cfg(test)]
pub(super) struct DeadlineFixtureConfig {
    pub(super) observe_budget: Duration,
    pub(super) pre_bind_budget: Option<Duration>,
    pub(super) prove_armed: bool,
    pub(super) pin_retirement: bool,
}

pub(super) struct DeadlineRunState {
    pub(super) close: Option<CloseOwner>,
    pub(super) root: RootThread,
    observe_budget: Duration,
    #[cfg(test)]
    pub(super) probe: Option<crate::timer_queue::RetirementProbe>,
    #[cfg(test)]
    pub(super) pre_bind_active: Option<usize>,
    #[cfg(test)]
    pub(super) bound_int32: Option<i32>,
    #[cfg(test)]
    config: Option<DeadlineFixtureConfig>,
}

pub(super) const TYPED_LEAF_CANCELLED: &str = "E_TYPED_LEAF_COOPERATIVE_CANCEL";

enum Phase {
    Leaf, Ready, Pending(Observer), Consumed,
    // Slots never leave the entry VM except for a consuming retired wait.
    // On error the root retains every unobserved sibling during close.
    Group { step: usize, slots: Vec<GroupSlot> },
    JoinAll(JoinAllWindow),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum HelperPhase { Ready, Active(usize), Failed }

enum HelperTemplate {
    Plain(Sites),
    Recoverable(std::collections::VecDeque<OwnerAction>),
}

struct HelperWindow {
    phase: HelperPhase,
    root: RootThread,
    calls: Vec<(usize, usize, CheckedHelperInput)>,
    // Write once per original call, only after its exact owner plan closes.
    retired: std::collections::BTreeMap<usize, i32>,
    root_retired: std::collections::BTreeMap<ExprId, i32>,
    continuation: Option<std::collections::VecDeque<OwnerAction>>,
    templates: Vec<(usize, HelperTemplate)>,
}

#[cfg(test)]
thread_local! {
    static SCOPED_OFFERS: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
}

#[cfg(test)]
pub(super) fn with_scoped_offer_witness<T>(run: impl FnOnce() -> T) -> (T, usize) {
    struct Clear;
    impl Drop for Clear {
        fn drop(&mut self) { SCOPED_OFFERS.with(|witness| witness.set(None)); }
    }
    SCOPED_OFFERS.with(|witness| {
        assert!(witness.get().is_none());
        witness.set(Some(0));
    });
    let _clear = Clear;
    let result = run();
    let offers = SCOPED_OFFERS.with(|witness| witness.get().expect("armed stock offer witness"));
    (result, offers)
}

#[derive(Clone)]
struct Sites {
    launch: CheckedTypedLaunch,
    wait: CheckedTypedAwait,
    alternative: Option<CheckedTypedAwait>,
    original: [usize; 2],
    root: RootThread,
}

impl Sites {
    fn new(proved: &CheckedTypedHandoff<'_>, root: RootThread) -> Self {
        Self { launch: proved.launch().clone(), wait: proved.wait().clone(), alternative: None,
            original: proved.original_sites().map(|expr| expr as *const Expr as usize), root }
    }
}

struct GroupSlot {
    sites: Sites,
    offer: usize,
    observe: usize,
    observer: Option<Observer>,
}

struct JoinAllWindow {
    source: crate::ir::CheckedTaskJoinAll,
    originals: [usize; 3],
    root: RootThread,
    next: usize,
    slots: [Option<Observer>; 2],
    hub: Option<Arc<join_all::Hub>>,
}

#[derive(Clone)]
enum OwnerAction {
    Pair(Sites),
    Call(usize),
    Choose {
        site: ExprId, original: usize, root: RootThread, function: usize,
        yes: std::collections::VecDeque<Self>, no: std::collections::VecDeque<Self>,
    },
    Repeat {
        id: crate::ir::LoopId, site: ExprId, original: usize, root: RootThread, function: usize,
        turn: std::collections::VecDeque<Self>,
    },
}

impl OwnerAction {
    fn bind(actions: Vec<CheckedOwnerAction<'_>>, root: RootThread, owner: &FnDef) -> std::collections::VecDeque<Self> {
        let function = owner as *const FnDef as usize;
        actions.into_iter().map(|action| match action {
            CheckedOwnerAction::Pair(site) => Self::Pair(Sites::new(&site, root)),
            CheckedOwnerAction::Call(ordinal) => Self::Call(ordinal),
            CheckedOwnerAction::Choose { condition, yes, no } => Self::Choose {
                site: condition.id, original: condition as *const Expr as usize, root, function,
                yes: Self::bind(yes, root, owner), no: Self::bind(no, root, owner),
            },
            CheckedOwnerAction::Repeat { id, bounds, body } => Self::Repeat {
                id, site: bounds.start.id, original: bounds as *const crate::ir::RangeBounds as usize,
                root, function, turn: Self::bind(body, root, owner),
            },
        }).collect()
    }
}

// One shared non-renewable budget across the root and all nested typed
// turn plans. It bounds both normal loop body work and task submissions.
const OWNER_TURN_FUEL: u32 = 32;

// Use the original function and, for a borrowed call, its activation
// ordinal. Re-entering the same helper creates a new range scope.
#[derive(Clone, Copy, PartialEq, Eq)]
struct OwnerFrame {
    function: usize,
    call: Option<usize>,
}

struct ActiveRange {
    id: crate::ir::LoopId,
    original: usize,
    root: RootThread,
    frame: OwnerFrame,
    remaining: u32,
    turn: std::collections::VecDeque<OwnerAction>,
    continuation: std::collections::VecDeque<OwnerAction>,
}

enum LinkedPhase { Off, Ready(crate::scheduler::linked_i32::Plan), Sent }

pub(super) struct Grant {
    linked: LinkedPhase,
    program: Arc<CheckedProject>,
    sites: Option<Sites>,
    remaining: std::collections::VecDeque<Sites>,
    serial: bool,
    actions: Option<std::collections::VecDeque<OwnerAction>>,
    ranges: Vec<ActiveRange>,
    turn_fuel: u32,
    serial_scheduler: Option<u64>,
    helper: Option<HelperWindow>,
    phase: Phase,
    deadline: Option<DeadlineRunState>,
}

impl Grant {
    pub(super) fn matches(&self, program: &Arc<CheckedProject>) -> bool {
        Arc::ptr_eq(&self.program, program)
    }

    fn owner_frame(&self, project: &Arc<CheckedProject>, depth: usize) -> Option<OwnerFrame> {
        if !self.matches(project) { return None; }
        match (&self.helper, depth) {
            (window, 1) if window.as_ref().is_none_or(|state| state.phase == HelperPhase::Ready) => {
                let main = project.functions.get(&project.main_key()?)?;
                Some(OwnerFrame { function: main as *const FnDef as usize, call: None })
            }
            (Some(window), 2) => {
                let HelperPhase::Active(call) = window.phase else { return None; };
                let &(_, owner, _) = window.calls.get(call)?;
                let &(function, _) = window.templates.get(owner)?;
                Some(OwnerFrame { function, call: Some(call) })
            }
            _ => None,
        }
    }

    fn owns_scheduler(&self, scheduler: &Option<SchedulerBinding>) -> bool {
        match (self.serial_scheduler, scheduler) {
            (None, None) => true,
            (Some(id), Some(binding @ SchedulerBinding::Owned(_))) => binding.queue().identity() == id,
            _ => false,
        }
    }

    pub(super) fn is_leaf(&self) -> bool { matches!(self.phase, Phase::Leaf) }

    pub(super) fn consumed(&self) -> bool {
        if self.helper.as_ref().is_some_and(|window|
            window.phase != HelperPhase::Ready || window.continuation.is_some()
                || !self.actions.as_ref().is_some_and(|actions| actions.is_empty()))
        { return false; }
        match &self.phase {
            Phase::Consumed => self.ranges.is_empty(),
            Phase::Group { step, slots } =>
                *step == slots.len() * 2 && slots.iter().all(|slot| slot.observer.is_none()),
            _ => false,
        }
    }

    fn has_wide_result(&self) -> bool {
        self.sites.as_ref().is_some_and(|sites| sites.wait.result.has_wide_result())
    }

    fn has_stock_payload(&self) -> bool {
        self.sites.as_ref().is_some_and(|sites|
            matches!(sites.launch.result, TypedTaskKind::TextCapture | TypedTaskKind::Record))
    }

    pub(super) fn is_linked(&self) -> bool { !matches!(self.linked, LinkedPhase::Off) }

    pub(super) fn allows_detached_shape(&self) -> bool {
        !self.is_linked() && !self.program.has_stock_typed_observation()
            && !matches!(self.phase, Phase::Group { .. } | Phase::JoinAll(_)) && !self.serial && self.helper.is_none() && !self.has_stock_payload()
            && !self.sites.as_ref().is_some_and(|sites| sites.alternative.is_some())
    }

    pub(super) fn requires_stock_terminal(&self) -> bool {
        !self.allows_detached_shape() || self.has_wide_result()
    }

    fn next_owner_action(&mut self) {
        let actions = self.actions.as_mut().expect("owned conditional plan");
        self.sites = if matches!(actions.front(), Some(OwnerAction::Pair(_))) {
            let Some(OwnerAction::Pair(sites)) = actions.pop_front() else { unreachable!() };
            Some(sites)
        } else { None };
        self.phase = if self.sites.is_none() && actions.is_empty() { Phase::Consumed } else { Phase::Ready };
    }

    fn linked_proof(program: &CheckedProject) -> Option<crate::ir::CheckedLinkedI32Root<'_>> {
        let proof = crate::ir::CheckedLinkedI32Root::checked(program)?;
        root_eligibility::Eligibility::prove_linked(program, &proof)
            .ok()?.matches(program, proof.main).then_some(proof)
    }

    pub(super) fn root_linked(program: &Arc<CheckedProject>) -> Option<Self> {
        let proof = Self::linked_proof(program)?;
        let owner = RootThread::capture()?;
        Some(Self {
            linked: LinkedPhase::Ready(crate::scheduler::linked_i32::Plan::bind(program, &proof)?),
            program: program.clone(), sites: Some(Sites::new(&proof.root, owner)), remaining: Default::default(),
            serial: false, actions: None, ranges: Vec::new(), turn_fuel: 0, serial_scheduler: None,
            helper: None, phase: Phase::Ready, deadline: None,
        })
    }

    pub(super) fn root(program: &Arc<CheckedProject>) -> Option<Self> {
        if program.linked_i32_parent.is_some() { return None; }
        let shape = Self::prove_ordinary_root(program)?;
        let owner = RootThread::capture()?;
        let mut remaining = std::collections::VecDeque::new();
        let mut phase = Phase::Ready;
        let mut actions = None;
        let (first, serial, helper) = match shape {
            CheckedRootTasks::Conditional(plan) => {
                let main = program.functions.get(&program.main_key()?)?;
                actions = Some(OwnerAction::bind(plan, owner, main));
                (None, true, None)
            }
            CheckedRootTasks::Group(sites) => {
                let slots = sites.iter().map(|slot| GroupSlot {
                    sites: Sites::new(&slot.handoff, owner),
                    offer: slot.offer, observe: slot.observe, observer: None,
                }).collect();
                phase = Phase::Group { step: 0, slots };
                (None, false, None)
            }
            CheckedRootTasks::JoinAll(group) => {
                phase = Phase::JoinAll(JoinAllWindow {
                    source: group.row.clone(), originals: group.originals.map(|expr| expr as *const Expr as usize),
                    root: owner, next: 0, slots: [None, None], hub: None,
                });
                (None, false, None)
            }
            CheckedRootTasks::Single(site) => (Some(Sites::new(&site, owner)), false, None),
            CheckedRootTasks::Serial(sequence) => {
                let (first, tail) = sequence.split_first()?;
                remaining.extend(tail.iter().map(|site| Sites::new(site, owner)));
                (Some(Sites::new(first, owner)), true, None)
            }
            CheckedRootTasks::Helper(call) => {
                let main = program.functions.get(&program.main_key()?)?;
                actions = Some(OwnerAction::bind(call.entry, owner, main));
                let templates: Vec<_> = call.plans.into_iter().map(|(helper, plan)| {
                    let template = match plan {
                        CheckedHelperPlan::Plain(site) => HelperTemplate::Plain(Sites::new(&site, owner)),
                        CheckedHelperPlan::Recoverable(plan) =>
                            HelperTemplate::Recoverable(OwnerAction::bind(plan, owner, helper)),
                    };
                    (helper as *const FnDef as usize, template)
                }).collect();
                let serial = templates.iter().any(|(_, template)| matches!(template, HelperTemplate::Recoverable(_)));
                let calls: Vec<_> = call.calls.into_iter()
                    .map(|site| (site.original as *const Expr as usize, site.owner, site.input)).collect();
                (None, serial, Some(HelperWindow { phase: HelperPhase::Ready, root: owner,
                    retired: Default::default(), calls, templates,
                    root_retired: Default::default(), continuation: None }))
            }
            CheckedRootTasks::Join([yes, no]) => {
                let mut sites = Sites::new(&yes, owner);
                sites.alternative = Some(no.wait().clone());
                (Some(sites), false, None)
            }
        };
        let mut grant = Self {
            program: program.clone(), sites: first, remaining, serial, actions,
            ranges: Vec::new(), turn_fuel: OWNER_TURN_FUEL, serial_scheduler: None, helper,
            phase, deadline: None, linked: LinkedPhase::Off,
        };
        if grant.actions.is_some() { grant.next_owner_action(); }
        Some(grant)
    }

    #[cfg(test)]
    pub(super) fn root_deadline_fixture(
        program: &Arc<CheckedProject>, config: DeadlineFixtureConfig,
    ) -> Option<Self> {
        Self::root_deadline(program, config.observe_budget, Some(config))
    }

    pub(super) fn root_deadline(
        program: &Arc<CheckedProject>, observe_budget: Duration,
        #[cfg(test)] config: Option<DeadlineFixtureConfig>,
    ) -> Option<Self> {
        let proved = Self::prove_deadline_sites(program)?;
        Self::deadline_main(program, proved.launch().site, proved.wait().site)?;
        let root = RootThread::capture()?;
        Some(Self {
            program: program.clone(), sites: Some(Sites::new(&proved, root)),
            remaining: Default::default(), serial: false, actions: None, ranges: Vec::new(), turn_fuel: 0, serial_scheduler: None, helper: None,
            phase: Phase::Ready,
            linked: LinkedPhase::Off,
            deadline: Some(DeadlineRunState {
                root, observe_budget, close: None,
                #[cfg(test)] config,
                #[cfg(test)] probe: None,
                #[cfg(test)] pre_bind_active: None,
                #[cfg(test)] bound_int32: None,
            }),
        })
    }

    // Admission can check the exact root without creating its concrete owner.
    pub(super) fn prove_deadline_root_sites(program: &Arc<CheckedProject>) -> Option<(ExprId, ExprId)> {
        let proved = Self::prove_deadline_sites(program)?;
        let (launch, wait) = (proved.launch().site, proved.wait().site);
        Self::deadline_main(program, launch, wait)?;
        Some((launch, wait))
    }

    fn deadline_main(program: &CheckedProject, launch: ExprId, wait: ExprId) -> Option<()> {
        let main = program.functions.get(&program.main_key()?)?;
        if main.is_async || main.is_extern || main.dll.is_some() || main.generic_instance.is_some()
            || !main.type_params.is_empty() || !main.params.is_empty() || !main.annotations.is_empty() {
            return None;
        }
        let [start, observed, suffix] = executable_body(program, main).ok()??.instructions.as_ref()
            else { return None };
        let Statement::Bind { init, .. } = &start.op else { return None };
        let Statement::Bind { name, init: await_init } = &observed.op else { return None };
        if launch != init.id || wait != await_init.id {
            return None;
        }
        let ExprKind::Call { args, .. } = &init.kind else { return None };
        let [_, capture] = args.as_slice() else { return None };
        let literal = matches!(&capture.kind, ExprKind::Int(_))
            || matches!(&capture.kind, ExprKind::Unary { op: crate::ast::UnOp::Neg, expr }
                if matches!(&expr.kind, ExprKind::Int(_)));
        if !literal { return None; }
        let local = |v: &Expr| {
            matches!(&v.kind, ExprKind::Ident(local) if local == name)
                && matches!(program.resolutions.get(v.id as usize), Some(Res::None))
                && program.types.get(v.id as usize) == Some(&TypedTaskKind::Int32.value_type())
        };
        match &suffix.op {
            // Preserve the older private result-return fixture.
            Statement::Return(Some(v)) if main.ret == TypedTaskKind::Int32.value_type() && local(v) => Some(()),
            Statement::Evaluate(expr) if main.ret == Type::Void => {
                let call = Call::lower(expr, program.resolutions.get(expr.id as usize)?)?;
                matches!((call.target, call.arguments()), (CallTarget::Builtin("Io.Println"), [v]) if local(v))
                    .then_some(())
            }
            _ => None,
        }
    }

    pub(super) fn deadline_mut(&mut self) -> Option<&mut DeadlineRunState> {
        self.deadline.as_mut()
    }

    pub(super) fn is_deadline(&self) -> bool { self.deadline.is_some() }

    pub(super) fn take_deadline(&mut self) -> Option<DeadlineRunState> {
        self.deadline.take()
    }

    fn prove_ordinary_root(program: &Arc<CheckedProject>) -> Option<CheckedRootTasks<'_>> {
        let entry = program.functions.get(&program.main_key()?)?;
        if !root_eligibility::Eligibility::prove(program).ok()?.matches(program, entry) {
            return None;
        }
        CheckedRootTasks::ordinary(program, entry)
    }

    fn prove_deadline_sites(program: &Arc<CheckedProject>) -> Option<CheckedTypedHandoff<'_>> {
        if program.linked_i32_parent.is_some() { return None; }
        let entry = program.functions.get(&program.main_key()?)?;
        if !root_eligibility::Eligibility::prove_deadline(program).ok()?.matches(program, entry) {
            return None;
        }
        CheckedRootTasks::deadline(program, entry)
    }
}

impl Vm<crate::host::StdHost> {
    pub(crate) fn is_typed_cancellation(diagnostics: &[Diagnostic]) -> bool {
        matches!(diagnostics, [one] if one.code.as_deref() == Some(TYPED_LEAF_CANCELLED))
    }

    pub(crate) fn load_typed_leaf(&mut self, program: Arc<CheckedProject>) -> Result<(), ()> {
        if program.linked_i32_parent.is_some() { return Err(()); }
        self.load_typed_worker(program)
    }

    fn load_typed_worker(&mut self, program: Arc<CheckedProject>) -> Result<(), ()> {
        if !self.in_worker || has_root_role() || self.current_task.is_none()
            || self.ordinary_owner.is_none() || !program.globals.is_empty()
            || !program.uses_typed_tasks() { return Err(()); }
        self.typed_task = Some(Grant {
            linked: LinkedPhase::Off,
            program: program.clone(), sites: None, remaining: Default::default(), serial: false, actions: None, ranges: Vec::new(), turn_fuel: 0, serial_scheduler: None, helper: None, phase: Phase::Leaf,
            deadline: None,
        });
        self.load(program, false).map_err(|_| ())
    }

    pub(crate) fn run_linked_i32_turn(
        program: &Arc<CheckedProject>, plan: &crate::scheduler::linked_i32::Plan,
        turn: crate::scheduler::linked_i32::TurnPermit,
    ) -> crate::scheduler::linked_i32::Exit {
        use crate::scheduler::linked_i32::Exit;
        let (queue, owner, id, flag, retired) = turn.into_parts();
        let Some(proof) = plan.checked(program) else { return Exit::Hard; };
        if !queue.is_linked_fixed() || !owner.owns_worker_scope_signal(id, &flag) { return Exit::Hard; }
        if flag.is_cancelled() { return Exit::Cancelled; }
        let mut vm = Self::new(StdHost::new());
        vm.attach_scheduler(queue);
        vm.mark_worker();
        vm.enter_task(Some(id), flag.clone());
        vm.enter_ordinary_worker(owner);
        if vm.load_typed_worker(program.clone()).is_err() { return Exit::Hard; }
        let value: Result<Value, Vec<Diagnostic>> = if let Some(word) = retired {
            let parent = proof.root.worker();
            let mut scopes = vec![HashMap::from([(proof.local.to_owned(), Value::Int(i64::from(word)))])];
            vm.with_named_call(parent, parent.module, proof.returned.span, |vm| {
                vm.check_cancelled(parent.module, proof.returned.span)?;
                match vm.exec_stmt(parent.module, &mut scopes, proof.resume)? {
                    Flow::Return(value) => Ok(value),
                    _ => Err(RuntimeError::new(parent.module, proof.returned.span, "invalid linked suffix")),
                }
            }).map_err(|error| vec![error.diagnostic(program)])
        } else {
            let child = proof.child.worker();
            vm.run_function(child.module, &child.name, vec![Value::Int(i64::from(proof.input))])
        };
        match value {
            Ok(Value::Int(word)) => i32::try_from(word).map_or(Exit::Hard, Exit::Word),
            Err(errors) if flag.is_cancelled() && Self::is_typed_cancellation(&errors) => Exit::Cancelled,
            _ => Exit::Hard,
        }
    }
}

impl<H: Host> Vm<H> {
    pub(super) fn enter_stock_typed_helper(
        &mut self, call: &Expr, module: usize, name: &str, values: &[Value],
    ) -> Result<bool, RuntimeError> {
        let Some(grant) = &mut self.typed_task else { return Ok(false); };
        let Some(window) = &grant.helper else { return Ok(false); };
        let fail = || RuntimeError::new(module, call.span, "invalid stock typed helper call")
            .with_code("E_TYPED_TASK_OWNER");
        let project = self.project.as_ref().ok_or_else(fail)?;
        let Some(target) = project.functions.get(&format!("m{module}::{name}")) else { return Ok(false); };
        let target = target as *const FnDef as usize;
        if !window.templates.iter().any(|(original, _)| target == *original) { return Ok(false); }
        let Some(&OwnerAction::Call(ordinal)) = grant.actions.as_ref().and_then(|rows| rows.front())
            else { return Err(fail()); };
        if window.phase != HelperPhase::Ready || grant.owner_frame(project, self.call_depth).is_none()
            || self.call_depth != 1 || self.publication_phase != PublicationPhase::OneShotMain
            || !grant.owns_scheduler(&self.scheduler)
            || !window.root.is_current() || self.in_worker || self.current_task.is_some() || self.cancel_flag.is_some()
            || !self.ordinary_owner.as_ref().is_some_and(|o| o.is_fresh_global_free_entry())
            || !matches!(grant.phase, Phase::Ready) || grant.sites.is_some()
            || !grant.ranges.is_empty() || !grant.remaining.is_empty() || window.continuation.is_some()
            || window.retired.contains_key(&ordinal)
        { return Err(fail()); }
        let &(original, owner, input) = window.calls.get(ordinal).ok_or_else(fail)?;
        let expected = match input {
            CheckedHelperInput::Literal(bits) => bits,
            CheckedHelperInput::Retired(slot) => *window.retired.get(&slot).ok_or_else(fail)?,
            CheckedHelperInput::RootRetired(site) => *window.root_retired.get(&site).ok_or_else(fail)?,
        };
        if original != call as *const Expr as usize
            || !matches!(values, [Value::Int(bits)] if *bits == i64::from(expected))
        { return Err(fail()); }
        let window = grant.helper.as_mut().ok_or_else(fail)?;
        let (original_target, template) = window.templates.get(owner).ok_or_else(fail)?;
        if target != *original_target { return Err(fail()); }
        // Transfer the exact original suffix once. No later action has a live
        // slot yet, and only the successful helper exit can put it back.
        let mut continuation = grant.actions.take().ok_or_else(fail)?;
        let Some(OwnerAction::Call(next)) = continuation.pop_front() else { return Err(fail()); };
        if next != ordinal { return Err(fail()); }
        window.continuation = Some(continuation);
        window.phase = HelperPhase::Active(ordinal);
        match template {
            HelperTemplate::Plain(site) => {
                grant.sites = Some(site.clone());
                grant.phase = Phase::Ready;
            }
            HelperTemplate::Recoverable(actions) => {
                // Copy only the immutable lexical plan, never a live ticket,
                // observer, worker receipt or selected branch state.
                grant.actions = Some(actions.clone());
                grant.next_owner_action();
            }
        }
        Ok(true)
    }

    pub(super) fn leave_stock_typed_helper(&mut self, returned: Option<&Value>) -> bool {
        let Some(grant) = &mut self.typed_task else { return false; };
        let Some(project) = self.project.as_ref() else { return false; };
        let same_root = grant.matches(project) && self.call_depth == 1
            && self.publication_phase == PublicationPhase::OneShotMain && !self.in_worker
            && self.current_task.is_none() && self.cancel_flag.is_none()
            && self.ordinary_owner.as_ref().is_some_and(|owner| owner.is_fresh_global_free_entry());
        let Some(window) = &mut grant.helper else { return false; };
        let HelperPhase::Active(ordinal) = window.phase else { return false; };
        window.phase = HelperPhase::Failed;
        // Hard exits keep the current task state and cannot advance the
        // window. The original root alone drains or reports physical debt.
        let Some(Value::Int(bits)) = returned else { return false; };
        let Ok(result) = i32::try_from(*bits) else { return false; };
        let Some(binding @ SchedulerBinding::Owned(_)) = &self.scheduler else { return false; };
        let id = binding.queue().identity();
        if !same_root || !window.root.is_current() || !matches!(grant.phase, Phase::Consumed)
            || !grant.ranges.is_empty() || !grant.remaining.is_empty()
            || grant.actions.as_ref().is_some_and(|rows| !rows.is_empty())
            || grant.serial_scheduler.is_some_and(|old| old != id)
            || window.calls.get(ordinal).is_none() || window.retired.contains_key(&ordinal)
        { return false; }
        let Some(continuation) = window.continuation.take() else { return false; };
        grant.serial_scheduler = Some(id);
        grant.sites = None;
        grant.actions = Some(continuation);
        window.retired.insert(ordinal, result);
        window.phase = HelperPhase::Ready;
        grant.next_owner_action();
        true
    }

    pub(super) fn select_typed_owner_arm(
        &mut self, module: usize, condition: &Expr, chose_yes: bool,
    ) -> Result<(), RuntimeError> {
        let Some(grant) = &mut self.typed_task else { return Ok(()); };
        let Some(actions) = &grant.actions else { return Ok(()); };
        let Some(OwnerAction::Choose { site, original, root, function, .. }) = actions.front() else {
            return Ok(());
        };
        if *site != condition.id { return Ok(()); } // Ordinary branch with no typed actions.
        let fail = || RuntimeError::new(module, condition.span, "invalid typed owner branch")
            .with_code("E_TYPED_TASK_OWNER");
        let program = self.project.as_ref().ok_or_else(fail)?;
        if *original != condition as *const Expr as usize || !root.is_current()
            || grant.sites.is_some() || !matches!(grant.phase, Phase::Ready)
            || module != program.entry || self.in_worker || self.current_task.is_some() || self.cancel_flag.is_some()
            || self.publication_phase != PublicationPhase::OneShotMain
            || !grant.owner_frame(program, self.call_depth).is_some_and(|frame| frame.function == *function)
            || !grant.owns_scheduler(&self.scheduler)
            || !self.ordinary_owner.as_ref().is_some_and(|o| o.is_fresh_global_free_entry())
        { return Err(fail()); }
        let actions = grant.actions.as_mut().ok_or_else(fail)?;
        let Some(OwnerAction::Choose { yes, no, .. }) = actions.pop_front() else { return Err(fail()); };
        let mut selected = if chose_yes { yes } else { no };
        selected.append(actions);
        *actions = selected;
        grant.next_owner_action();
        Ok(())
    }

    pub(super) fn begin_typed_owner_range(
        &mut self, module: usize, id: crate::ir::LoopId, bounds: &crate::ir::RangeBounds,
        start: i64, end: i64,
    ) -> Result<bool, RuntimeError> {
        let Some(grant) = &mut self.typed_task else { return Ok(false); };
        let Some(actions) = &grant.actions else { return Ok(false); };
        let Some(OwnerAction::Repeat { id: expected, site, original, root, function, .. }) = actions.front() else {
            return Ok(false);
        };
        if *site != bounds.start.id { return Ok(false); }
        let fail = || RuntimeError::new(module, bounds.start.span, "invalid typed owner range")
            .with_code("E_TYPED_TASK_OWNER");
        let program = self.project.as_ref().ok_or_else(fail)?;
        let identity = bounds as *const crate::ir::RangeBounds as usize;
        let root = *root;
        let frame = grant.owner_frame(program, self.call_depth)
            .filter(|frame| frame.function == *function).ok_or_else(fail)?;
        if *expected != id || *original != identity || !root.is_current()
            || !matches!(bounds.integer, crate::ir::Integer::Signed(_))
            || grant.sites.is_some() || !matches!(grant.phase, Phase::Ready)
            || module != program.entry || self.in_worker || self.current_task.is_some() || self.cancel_flag.is_some()
            || self.publication_phase != PublicationPhase::OneShotMain || !grant.owns_scheduler(&self.scheduler)
            || !self.ordinary_owner.as_ref().is_some_and(|o| o.is_fresh_global_free_entry())
        { return Err(fail()); }

        // Widen before subtraction; the normal less-than range is half-open.
        let turns = (i128::from(end) - i128::from(start)).max(0);
        if turns > i128::from(grant.turn_fuel) {
            return Err(RuntimeError::new(module, bounds.start.span, "typed owner range exceeds remaining turn budget")
                .with_code("E_TYPED_TASK_RANGE_BUDGET"));
        }
        let actions = grant.actions.as_mut().ok_or_else(fail)?;
        let Some(OwnerAction::Repeat { turn, .. }) = actions.pop_front() else { return Err(fail()); };
        let continuation = std::mem::take(actions);
        grant.ranges.push(ActiveRange { id, original: identity, root, frame,
            remaining: turns as u32, turn, continuation });
        grant.next_owner_action();
        Ok(true)
    }

    pub(super) fn typed_owner_range_edge(
        &mut self, module: usize, id: crate::ir::LoopId, bounds: &crate::ir::RangeBounds,
        exit: bool,
    ) -> Result<(), RuntimeError> {
        let fail = || RuntimeError::new(module, bounds.start.span, "typed range edge still owns an observation")
            .with_code("E_TYPED_TASK_STATE");
        let grant = self.typed_task.as_mut().ok_or_else(fail)?;
        let range = grant.ranges.last().ok_or_else(fail)?;
        let program = self.project.as_ref().ok_or_else(fail)?;
        // Only the same original Range and function activation can refresh
        // this template, and only from zero outstanding custody.
        if range.id != id || range.original != bounds as *const crate::ir::RangeBounds as usize
            || !range.root.is_current() || grant.owner_frame(program, self.call_depth) != Some(range.frame)
            || module != program.entry || self.in_worker || self.current_task.is_some() || self.cancel_flag.is_some()
            || self.publication_phase != PublicationPhase::OneShotMain || !grant.owns_scheduler(&self.scheduler)
            || !self.ordinary_owner.as_ref().is_some_and(|o| o.is_fresh_global_free_entry())
            || !matches!(grant.phase, Phase::Consumed) || grant.sites.is_some()
            || !grant.actions.as_ref().is_some_and(|actions| actions.is_empty())
        { return Err(fail()); }
        let actions = grant.actions.as_mut().ok_or_else(fail)?;
        let range = grant.ranges.last_mut().ok_or_else(fail)?;
        if exit {
            if range.remaining != 0 { return Err(fail()); }
            let range = grant.ranges.pop().ok_or_else(fail)?;
            *actions = range.continuation;
        } else {
            if range.remaining == 0 { return Err(fail()); }
            if grant.turn_fuel == 0 {
                return Err(RuntimeError::new(module, bounds.start.span, "typed owner range exhausted turn budget")
                    .with_code("E_TYPED_TASK_RANGE_BUDGET"));
            }
            grant.turn_fuel -= 1;
            range.remaining -= 1;
            *actions = range.turn.clone();
        }
        grant.next_owner_action();
        Ok(())
    }

    fn bind_typed_group(
        &mut self, module: usize, scopes: &mut Vec<HashMap<String, Value>>,
        name: &str, init: &Expr,
    ) -> Result<bool, RuntimeError> {
        let fail = |code: &'static str| RuntimeError::new(module, init.span,
            format!("typed task group failed: {code}")).with_code(code);
        let state = || fail("E_TYPED_TASK_STATE");
        let admission = || fail("E_TYPED_TASK_ADMISSION");
        let grant = self.typed_task.as_ref().ok_or_else(state)?;
        let Phase::Group { step, slots } = &grant.phase else { return Err(state()); };
        let at = *step;
        let width = slots.len();
        if !(2..=crate::checker::MAX_STOCK_TYPED_GROUP).contains(&width) || at >= width * 2 {
            return Err(state());
        }
        let mut candidates = slots.iter().enumerate()
            .filter(|(_, slot)| slot.offer == at || slot.observe == at);
        let (index, slot) = candidates.next().ok_or_else(state)?;
        if candidates.next().is_some() { return Err(state()); }
        let site = &slot.sites;
        let offering = slot.offer == at;
        // Every slot's observer occupancy must agree with the exact
        // admitted prefix. Failure never advances, replays or shifts a slot.
        if !slots.iter().all(|slot|
            slot.observer.is_some() == (slot.offer < at && at <= slot.observe))
        { return Err(state()); }
        let program = self.project.clone().ok_or_else(state)?;
        let root = site.root;
        if !grant.matches(&program) || !program.typed_task_group || module != program.entry
            || self.call_depth != 1 || self.publication_phase != PublicationPhase::OneShotMain
            || !root.is_current() || self.in_worker || self.current_task.is_some() || self.cancel_flag.is_some()
            || !self.ordinary_owner.as_ref().is_some_and(|o| o.is_fresh_global_free_entry())
        { return Err(fail("E_TYPED_TASK_OWNER")); }

        // Reject even a cloned expression with the same numerical ID.
        let main = program.functions.get(&program.main_key().ok_or_else(state)?).ok_or_else(state)?;
        let body = executable_body(&program, main).ok().flatten().ok_or_else(state)?;
        let Statement::Bind { name: bound, init: original } =
            &body.instructions.get(at).ok_or_else(state)?.op else { return Err(state()); };
        if bound != name || !std::ptr::eq(original, init) { return Err(state()); }
        let scheduler = match (at, grant.serial_scheduler, &self.scheduler) {
            (0, None, None) => None,
            (_, Some(id), Some(binding @ SchedulerBinding::Owned(_)))
                if at > 0 && binding.queue().identity() == id => Some(id),
            _ => return Err(state()),
        };

        if offering {
            let plan = program.typed_task_launch(init)
                .filter(|plan| *plan == &site.launch && plan.result == TypedTaskKind::Int32)
                .ok_or_else(state)?;
            let worker = program.functions.get(&plan.worker).ok_or_else(state)?;
            let (_, capture) = crate::ir::typed_task_launch_operands(init).ok_or_else(state)?;
            self.require_committed_effect(PublicationEffect::Worker, module, init.span)?;
            let Value::Int(n) = self.eval(module, scopes, capture)? else { return Err(state()); };
            let capture = crate::ir::TypedTaskCapture::checked(TypedTaskKind::Int32, n).ok_or_else(state)?;
            let reservation = self.ordinary_owner.as_ref().and_then(|o| o.reserve()).ok_or_else(admission)?;
            if scheduler.is_none() {
                self.scheduler = Some(SchedulerBinding::Owned(OwnedScheduler::new(2, self.fs_grants.clone())));
            }
            let queue = self.scheduler.as_ref().ok_or_else(state)?.queue();
            let grant = self.typed_task.as_mut().ok_or_else(state)?;
            let Phase::Group { step, slots } = &mut grant.phase else { return Err(state()); };
            if *step != at || slots[index].observer.is_some() { return Err(state()); }
            grant.serial_scheduler = Some(queue.identity());
            // No fallible operation between successful enqueue and custody.
            // A rejected later offer leaves all earlier slots and the pool intact.
            slots[index].observer = Some(queue.submit_typed(program.clone(), worker.module, worker.name.clone(),
                capture, root, reservation).ok_or_else(admission)?);
            *step += 1;
            #[cfg(test)]
            SCOPED_OFFERS.with(|witness| {
                if let Some(n) = witness.get() { witness.set(Some(n + 1)); }
            });
        } else {
            let id = scheduler.ok_or_else(state)?;
            let wait = program.typed_task_await(init)
                .filter(|wait| *wait == &site.wait && wait.launch == site.launch.site
                    && wait.result == TypedTaskKind::Int32)
                .ok_or_else(state)?;
            let locals = scopes.last_mut().ok_or_else(state)?;
            if locals.contains_key(name) { return Err(state()); }
            let grant = self.typed_task.as_mut().ok_or_else(state)?;
            let Phase::Group { step, slots } = &mut grant.phase else { return Err(state()); };
            use crate::ir::TypedObservation::{Await, CancelAndJoin, JoinResult};
            if wait.mode != Await && (wait.mode != CancelAndJoin || width != 2 || index != 0 || at != 2) {
                return Err(state());
            }
            let observer = slots[index].observer.take().ok_or_else(state)?;
            let budget = Duration::from_secs(2);
            let value = match wait.mode {
                Await => Value::Int(i64::from(observer.wait_retired(id, budget).map_err(fail)?)),
                CancelAndJoin => Value::Bool(observer.cancel_and_wait_retired(id, budget).map_err(fail)?),
                JoinResult => return Err(state()),
            };
            // A hard result never advances this cursor. The original root
            // error terminal drains the still-owned sibling and pool.
            locals.insert(name.to_owned(), value);
            *step += 1;
        }
        Ok(true)
    }

    fn bind_typed_join_all(
        &mut self, module: usize, scopes: &mut Vec<HashMap<String, Value>>,
        name: &str, init: &Expr,
    ) -> Result<bool, RuntimeError> {
        let error_at = |span: crate::Span, code: &'static str| RuntimeError::new(module, span,
            format!("typed Task.JoinAll failed: {code}")).with_code(code);
        let state = || error_at(init.span, "E_TYPED_TASK_STATE");
        let program = self.project.clone().ok_or_else(state)?;
        let grant = self.typed_task.as_ref().ok_or_else(state)?;
        let Phase::JoinAll(window) = &grant.phase else { return Err(state()); };
        if !grant.matches(&program) || module != program.entry || self.call_depth != 1
            || self.publication_phase != PublicationPhase::OneShotMain || !window.root.is_current()
            || self.in_worker || self.current_task.is_some() || self.cancel_flag.is_some()
            || !self.ordinary_owner.as_ref().is_some_and(|owner| owner.is_fresh_global_free_entry())
        {
            return Err(error_at(init.span, "E_TYPED_TASK_OWNER"));
        }
        let entry = program.functions.get(&program.main_key().ok_or_else(state)?).ok_or_else(state)?;
        let body = executable_body(&program, entry).ok().flatten().ok_or_else(state)?;
        let next = window.next;
        let expected = *window.originals.get(next).ok_or_else(state)?;
        let Statement::Bind { name: local, init: original } =
            &body.instructions.get(next).ok_or_else(state)?.op else { return Err(state()); };
        if expected != init as *const Expr as usize || !std::ptr::eq(original, init) || local != name
            || !program.typed_task_join_all.as_ref().is_some_and(|row| row == &window.source)
            || !window.slots.iter().enumerate().all(|(i, slot)| slot.is_some() == (i < next))
            || !grant.owns_scheduler(&self.scheduler) || window.hub.is_some() != (next > 0)
        { return Err(state()); }

        if let Some(expected_launch) = window.source.launches.get(next) {
            let root = window.root;
            let launch = program.typed_task_launch(init).filter(|row| *row == expected_launch).ok_or_else(state)?;
            let worker = program.functions.get(&launch.worker).ok_or_else(state)?;
            let (_, capture) = crate::ir::typed_task_launch_operands(init).ok_or_else(state)?;
            self.require_committed_effect(PublicationEffect::Worker, module, init.span)?;
            let Value::Int(n) = self.eval(module, scopes, capture)? else { return Err(state()); };
            let capture = crate::ir::TypedTaskCapture::checked(TypedTaskKind::Int32, n).ok_or_else(state)?;
            let deny = || error_at(init.span, "E_TYPED_TASK_ADMISSION");
            let reservation = self.ordinary_owner.as_ref().and_then(|owner| owner.reserve()).ok_or_else(deny)?;
            if next == 0 {
                self.scheduler = Some(SchedulerBinding::Owned(OwnedScheduler::new(2, self.fs_grants.clone())));
            }
            let queue = self.scheduler.as_ref().ok_or_else(state)?.queue();
            let grant = self.typed_task.as_mut().ok_or_else(state)?;
            let Phase::JoinAll(window) = &mut grant.phase else { return Err(state()); };
            if next != window.next { return Err(state()); }
            let scheduler = queue.identity();
            let hub = window.hub.get_or_insert_with(|| Arc::new(join_all::Hub::new(root, scheduler)));
            grant.serial_scheduler = Some(scheduler);
            // Exact in-order offers. Failed registration/enqueue gives the
            // original admission error and never observes an incomplete group.
            window.slots[next] = Some(queue.submit_typed_join_all(
                program.clone(), worker.module, worker.name.clone(), capture, root, reservation, hub, next,
            ).ok_or_else(deny)?);
            window.next += 1;
            #[cfg(test)]
            SCOPED_OFFERS.with(|witness| {
                if let Some(n) = witness.get() { witness.set(Some(n + 1)); }
            });
        } else {
            if next != 2 || !window.source.binds(&program, init) { return Err(state()); }
            let scheduler = grant.serial_scheduler.ok_or_else(state)?;
            let locals = scopes.last_mut().ok_or_else(state)?;
            if locals.contains_key(name) { return Err(state()); }
            let hub = window.hub.as_ref().ok_or_else(state)?;
            if let Err(failure) = hub.wait(scheduler, Duration::from_secs(2)) {
                let span = failure.ordinal.and_then(|ordinal| body.instructions.get(ordinal))
                    .and_then(|original| match &original.op {
                        Statement::Bind { init, .. } => Some(init.span),
                        _ => None,
                    }).unwrap_or(init.span);
                // Preserve the selected original error and leave every
                // unconsumed observer rooted for the existing error terminal.
                return Err(error_at(span, failure.code));
            }
            let grant = self.typed_task.as_mut().ok_or_else(state)?;
            let Phase::JoinAll(window) = &mut grant.phase else { return Err(state()); };
            let [a, b] = &mut window.slots;
            let a = a.take().ok_or_else(state)?.wait_retired(scheduler, Duration::ZERO)
                .map_err(|code| error_at(init.span, code))?;
            let b = b.take().ok_or_else(state)?.wait_retired(scheduler, Duration::ZERO)
                .map_err(|code| error_at(init.span, code))?;
            locals.insert(name.to_owned(), Value::list(vec![Value::Int(i64::from(a)), Value::Int(i64::from(b))]));
            grant.phase = Phase::Consumed;
        }
        Ok(true)
    }

    pub(super) fn bind_typed_task(
        &mut self, module: usize, scopes: &mut Vec<HashMap<String, Value>>,
        name: &str, init: &Expr,
    ) -> Result<bool, RuntimeError> {
        let Some(grant) = &self.typed_task else { return Ok(false); };
        if matches!(grant.phase, Phase::Group { .. }) {
            return self.bind_typed_group(module, scopes, name, init);
        }
        if matches!(grant.phase, Phase::JoinAll(_)) {
            return self.bind_typed_join_all(module, scopes, name, init);
        }
        let Some(sites) = &grant.sites else { return Ok(false); };
        let (launch, root_thread) = (sites.launch.site, sites.root);
        let expected_wait = std::iter::once(&sites.wait).chain(&sites.alternative)
            .find(|wait| wait.site == init.id);
        let joined = sites.alternative.is_some();
        let serial_scheduler = grant.serial_scheduler;
        let linked = grant.is_linked();
        if init.id != launch && expected_wait.is_none() {
            return if linked { Err(RuntimeError::new(module, init.span, "unexpected linked root binding")
                .with_code("E_TYPED_TASK_STATE")) } else { Ok(false) };
        }
        let fail = |code: &'static str| RuntimeError::new(module, init.span,
            format!("typed task binding failed: {code}")).with_code(code);
        let state = || fail("E_TYPED_TASK_STATE");
        let admission = || fail("E_TYPED_TASK_ADMISSION");
        let program = self.project.clone().ok_or_else(state)?;
        let owner = program.functions.get(&sites.launch.owner_entry).ok_or_else(state)?;
        let original_frame = grant.owner_frame(&program, self.call_depth)
            .is_some_and(|frame| frame.function == owner as *const FnDef as usize);
        if module != program.entry || !original_frame
            || self.publication_phase != PublicationPhase::OneShotMain || !root_thread.is_current()
            || self.in_worker || self.current_task.is_some() || self.cancel_flag.is_some()
            || !self.ordinary_owner.as_ref().is_some_and(|o| o.is_fresh_global_free_entry())
        { return Err(fail("E_TYPED_TASK_OWNER")); }
        if (grant.helper.is_some() || linked)
            && sites.original[usize::from(init.id != launch)] != init as *const Expr as usize
        { return Err(state()); }
        if init.id == launch {
            let valid_owner = match (serial_scheduler, &self.scheduler) {
                (None, None) => true,
                (Some(id), Some(binding @ SchedulerBinding::Owned(_))) => binding.queue().identity() == id,
                _ => false,
            };
            if !matches!(grant.phase, Phase::Ready) || !valid_owner { return Err(state()); }
            let plan = program.typed_task_launch(init).filter(|plan| *plan == &sites.launch)
                .ok_or_else(state)?;
            if grant.deadline.is_some() && plan.deadline_proof(&program).is_none() {
                return Err(state());
            }
            let worker = program.functions.get(&plan.worker).ok_or_else(state)?;
            let ExprKind::Call { args, .. } = &init.kind else { return Err(state()); };
            let [_, capture] = args.as_slice() else { return Err(state()); };
            if plan.capture != capture.id { return Err(state()); }
            self.require_committed_effect(PublicationEffect::Worker, module, init.span)?;
            enum Offer { Integer(crate::ir::TypedTaskCapture), Text(OwnedTypedText) }
            let text_allowed = !grant.serial && grant.helper.is_none() && grant.deadline.is_none();
            let value = self.eval(module, scopes, capture)?;
            let capture = match (plan.result, value) {
                (TypedTaskKind::TextCapture, Value::Str(text)) if text_allowed => {
                    let owned = OwnedTypedText::copy_checked(&text)
                        .ok_or_else(|| fail("E_TYPED_TASK_CAPTURE_LENGTH"))?;
                    Offer::Text(owned)
                }
                (kind, Value::Int(n)) =>
                    Offer::Integer(crate::ir::TypedTaskCapture::checked(kind, n).ok_or_else(state)?),
                _ => return Err(state()),
            };
            let reservation = self.ordinary_owner.as_ref().and_then(|o| o.reserve()).ok_or_else(admission)?;
            // Every subsequent launch reuses the original owned pool
            // after its predecessor's body and packet retired.
            if serial_scheduler.is_none() {
                let pool = if linked { OwnedScheduler::try_linked_one_worker(self.fs_grants.clone()).map_err(|_| admission())? }
                    else { OwnedScheduler::new(1, self.fs_grants.clone()) };
                self.scheduler = Some(SchedulerBinding::Owned(pool));
            }
            let queue = self.scheduler.as_ref().ok_or_else(state)?.queue();
            if linked {
                let Offer::Integer(crate::ir::TypedTaskCapture::Int32(word)) = capture else { return Err(state()); };
                let grant = self.typed_task.as_mut().ok_or_else(state)?;
                let LinkedPhase::Ready(checked) = std::mem::replace(&mut grant.linked, LinkedPhase::Sent)
                    else { return Err(state()); };
                let observer = queue.submit_linked_i32(program, checked, word, root_thread, reservation)
                    .ok_or_else(admission)?;
                grant.phase = Phase::Pending(observer);
                return Ok(true);
            }
            if let Some(fixture) = self.typed_task.as_mut().ok_or_else(state)?.deadline.as_mut() {
                // This exact authored plan supplies the same immutable scalar
                // to AfterMs and the result; no arbitrary callbacks/delay input.

                let owner = crate::scheduler::typed_deadline::Owner::new(root_thread, queue)
                    .ok_or_else(admission)?;
                #[cfg(test)]
                {
                    fixture.probe = fixture.config.as_ref().is_some_and(|test| test.pin_retirement)
                        .then(|| owner.probe_fixture_retirement());
                }
                let close = fixture.close.as_mut().ok_or_else(state)?;
                close.timer = Some(owner); // Keep even on a rejected enqueue.
                let Offer::Integer(crate::ir::TypedTaskCapture::Int32(n)) = capture else { return Err(state()); };
                let (observer, accepted) = close.timer.as_ref().ok_or_else(admission)?
                    .submit_checked(queue, n, reservation).ok_or_else(admission)?;
                if !accepted { return Err(admission()); }
                self.typed_task.as_mut().ok_or_else(state)?.phase = Phase::Pending(observer);
                return Ok(true);
            }
            use crate::builtins::typed_result::ResultWidth;
            let width = if plan.result.has_wide_result() { ResultWidth::I64 } else { ResultWidth::I32 };
            let observer = match capture {
                Offer::Integer(crate::ir::TypedTaskCapture::Int32(n)) if plan.result == TypedTaskKind::Record =>
                    queue.submit_typed_record(program.clone(), plan, n, root_thread, reservation),
                Offer::Integer(capture) => queue.submit_typed_width(
                    program.clone(), worker.module, worker.name.clone(), capture, root_thread, width, reservation),
                Offer::Text(capture) => queue.submit_typed_text(
                    program.clone(), worker.module, worker.name.clone(), capture, root_thread, reservation),
            }.ok_or_else(admission)?;
            let grant = self.typed_task.as_mut().ok_or_else(state)?;
            grant.phase = Phase::Pending(observer);
            #[cfg(test)]
            if grant.serial || grant.has_stock_payload() || joined || program.has_stock_typed_observation() {
                SCOPED_OFFERS.with(|witness| {
                    if let Some(n) = witness.get() { witness.set(Some(n + 1)); }
                });
            }
        } else {
            let expected_wait = expected_wait.ok_or_else(state)?;
            let wait = program.typed_task_await(init).filter(|plan| *plan == expected_wait)
                .ok_or_else(state)?;
            let wide = wait.result.has_wide_result();
            let record = if wait.result == TypedTaskKind::Record {
                let key = wait.record_key.as_ref().ok_or_else(state)?;
                Some((key, crate::ir::stock_record_fields(&program, key).ok_or_else(state)?))
            } else { None };
            let Some(SchedulerBinding::Owned(_)) = &self.scheduler else { return Err(state()); };
            let scheduler = self.scheduler.as_ref().ok_or_else(state)?.queue().identity();
            let grant = self.typed_task.as_mut().ok_or_else(state)?;
            let Phase::Pending(observer) = std::mem::replace(&mut grant.phase, Phase::Consumed)
                else { return Err(state()); };
            if let Some(fixture) = &mut grant.deadline {
                let close = fixture.close.as_mut().ok_or_else(state)?;
                let owner = close.timer.as_ref().ok_or_else(state)?;
                #[cfg(test)]
                if fixture.config.as_ref().is_some_and(|test| test.prove_armed) {
                    let queue = self.scheduler.as_ref().ok_or_else(state)?.queue();
                    if !owner.probe_after_arm(queue, Duration::from_secs(5)) {
                        return Err(state());
                    }
                }
                let until = Instant::now().checked_add(fixture.observe_budget).ok_or_else(state)?;
                let n = observer.wait_checked_deadline_until(scheduler, until).map_err(fail)?;
                #[cfg(test)]
                if let Some(probe) = &fixture.probe {
                    // This is the existing reactor fence, after the real
                    // ready enqueue and before its active decrement.
                    let active = probe.terminal.recv_timeout(until.saturating_duration_since(Instant::now()))
                        .map_err(|_| state())?;
                    fixture.pre_bind_active = Some(active);
                }
                close.capture_pool(&mut self.scheduler).map_err(|debt| fail(debt.code()))?;
                #[cfg(test)]
                let until = match fixture.config.as_ref().and_then(|test| test.pre_bind_budget) {
                    Some(test_budget) => until.min(Instant::now().checked_add(test_budget).ok_or_else(state)?),
                    None => until,
                };
                close.confirm_before_bind(until).map_err(|debt| fail(debt.code()))?;
                // Retirement has closed the sole scope. The proved suffix
                // can only observe the exact int32; no new scheduling power.
                self.ordinary_owner = None;
                let locals = scopes.last_mut().ok_or_else(state)?;
                locals.insert(name.to_owned(), Value::Int(i64::from(n)));
                #[cfg(test)]
                {
                    fixture.bound_int32 = match locals.get(name) {
                        Some(Value::Int(bound)) => i32::try_from(*bound).ok(),
                        _ => None,
                    };
                }
                return Ok(true);
            }
            let budget = Duration::from_secs(2);
            let value = if wait.mode == crate::ir::TypedObservation::CancelAndJoin {
                Value::Bool(observer.cancel_and_wait_retired(scheduler, budget).map_err(fail)?)
            } else if wait.mode == crate::ir::TypedObservation::JoinResult {
                let shape = crate::ir::TypedResultShape::for_kind(wait.result).ok_or_else(state)?;
                observer.wait_retired_join_result(scheduler, budget, shape).map(Value::InlineSum).map_err(fail)?
            } else if let Some((key, fields)) = record {
                let bits = observer.wait_retired_record(scheduler, budget, key, fields).map_err(fail)?;
                // The original checked await has the exact nominal local
                // type. Only its private fixed-word representation enters it.
                Value::Record(bits)
            } else if wide {
                Value::Int(observer.wait_retired_int64(scheduler, budget).map_err(fail)?)
            } else {
                Value::Int(i64::from(observer.wait_retired(scheduler, budget).map_err(fail)?))
            };
            if self.call_depth == 1 {
                if let Some(window) = &mut grant.helper {
                    // This value came from the exact retired root observer,
                    // not from a similarly named local or from the caller.
                    let Value::Int(bits) = &value else { return Err(state()); };
                    if wait.mode != crate::ir::TypedObservation::Await
                        || wait.result != TypedTaskKind::Int32 || window.phase != HelperPhase::Ready
                        || window.root_retired.insert(wait.site, i32::try_from(*bits).map_err(|_| state())?).is_some()
                    { return Err(state()); }
                }
            }
            scopes.last_mut().ok_or_else(state)?.insert(name.to_owned(), value);
            // Only a successful exact retired packet permits the next
            // pair. Timeout/cancel/failure return with Consumed and no offer.
            if grant.actions.is_some() {
                let _ = grant.serial_scheduler.get_or_insert(scheduler);
                grant.next_owner_action();
            } else if let Some(next) = grant.remaining.pop_front() {
                grant.sites = Some(next);
                let _ = grant.serial_scheduler.get_or_insert(scheduler);
                grant.phase = Phase::Ready;
            }
        }
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{driver::build_fresh_cli_source, host::StdHost, manifest::Project};

    #[test]
    fn typed_source_signed_assertion_publishes_only_the_successful_result() {
        for (capture, expected) in [(i32::MAX, Some(i32::MIN)), (i32::MIN, None)] {
            let text = format!(r#"
                async fn echo(n: int32) -> int32 {{ Assert(n >= 0); return n + 1; }}
                fn main() -> int32 {{
                    let pending: Task<int32> = Task.Launch(echo, {capture});
                    let result: int32 = await pending;
                    return result;
                }}
            "#);
            let path = std::env::temp_dir().join(format!(
                "wang_typed_assertion_{}_{capture}.wang", std::process::id(),
            ));
            let mut file = std::fs::File::create_new(&path).unwrap();
            std::io::Write::write_all(&mut file, text.as_bytes()).unwrap();
            drop(file);
            let project = Project::discover(&path).unwrap();
            let checked = build_fresh_cli_source(&project, None);
            std::fs::remove_file(&path).unwrap();
            match (Vm::<StdHost>::run_fresh_cli_source(checked.unwrap(), vec![]), expected) {
                (Ok(actual), Some(expected)) => assert_eq!(actual, expected),
                (Err(FreshCliFailure::Run(errors)), None) => assert_eq!(
                    errors[0].code.as_deref(), Some("E_TYPED_TASK_FAILED"),
                ),
                _ => panic!("typed assertion did not respect the successful result edge"),
            }
        }
    }

    #[test]
    fn typed_source_root_runs_real_leaf_and_rejects_reopened_arc() {
        for (case, (n, expr, expected, fail)) in [
            (i32::MIN, "n", i32::MIN, false),
            (i32::MAX, "n", i32::MAX, false),
            (i32::MIN, "-1 - n", i32::MAX, false),
            (i32::MAX, "-1 - n", i32::MIN, false),
            (i32::MAX, "n + 1", i32::MIN, false),
            (i32::MIN, "-n", i32::MIN, false),
            (i32::MAX, "((n + 1) * 3) - 4", 2147483644, false),
            (7, "2147483647 + 1", i32::MIN, false),
            (7, "(n * 0) + -(2 + 3)", -5, false),
            (7, "-1 - n", 0, true),
        ].into_iter().enumerate() {
            let check = if fail { "Assert(false);" } else { "" };
            let text = format!(r#"
                async fn echo(n: int32) -> int32 {{ {check} return {expr}; }}
                fn main() -> int32 {{
                    let pending: Task<int32> = Task.Launch(echo, {n});
                    let result: int32 = await pending;
                    return result;
                }}
            "#);
            let path = std::env::temp_dir().join(format!("wang_typed_{}_{case}.wang", std::process::id()));
            let mut file = std::fs::File::create_new(&path).unwrap();
            std::io::Write::write_all(&mut file, text.as_bytes()).unwrap();
            drop(file);
            let project = Project::discover(&path).unwrap();
            let first = build_fresh_cli_source(&project, None);
            let second = build_fresh_cli_source(&project, None);
            std::fs::remove_file(&path).unwrap();
            let (program, allowed) = first.unwrap().into_parts();
            assert!(program.uses_typed_tasks());
            let Err(FreshCliFailure::Load(errors)) =
                Vm::<StdHost>::run_fresh_cli(program, allowed.as_ref(), vec![])
                else { panic!("bare checked project received typed authority"); };
            assert_eq!(errors[0].code.as_deref(), Some("E_TYPED_TASK_EXECUTOR"));
            let outcome = Vm::<StdHost>::run_fresh_cli_source(second.unwrap(), vec![]);
            if fail {
                let Err(FreshCliFailure::Run(errors)) = outcome else { panic!("failed worker returned"); };
                assert_eq!(errors[0].code.as_deref(), Some("E_TYPED_TASK_FAILED"));
            } else {
                assert_eq!(outcome.unwrap(), expected);
            }
        }
    }
}

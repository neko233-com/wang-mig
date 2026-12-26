//! Checked scalar monomorphization for closed qualified or explicitly marked functions.
use super::{settle_literal, Checker, FnDef, Res, StructDef};
use crate::ast::{BinOp, Block, Expr, ExprId, ExprKind, FnDecl, Item, Stmt, TypeRef, TypeRefKind};
use crate::types::UIntTy;
use crate::{Span, Type};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};

pub(super) const MARKER: &str = "Specialize";
const PREFIX: &str = "$wang-specialize$";
pub const SCALAR_INSTANCE_LIMIT: usize = 64;
const TEMPLATE_DEPTH: usize = 16;
const TEMPLATE_STATEMENTS: usize = 128;
const TEMPLATE_COMPOSITION_HOPS: usize = 16;

pub(super) fn plain_template_slots(decl: &FnDecl) -> Option<&[String]> {
    if !decl.type_bounds.is_empty() {
        return Some(&decl.type_params);
    }
    if !decl.annotations.is_empty() {
        return None;
    }
    let ret = decl.ret.as_ref()?;
    if bare_slot(&decl.type_params, ret).is_some() {
        return Some(&decl.type_params);
    }
    let [a, b] = decl.params.as_slice() else { return None };
    (decl.type_params.len() == 1
        && matches!(&ret.kind, TypeRefKind::Named { module: None, name, args }
            if name == "bool" && args.is_empty())
        && bare_slot(&decl.type_params, &a.ty) == Some(0)
        && bare_slot(&decl.type_params, &b.ty) == Some(0)
        && decl.body.as_ref().is_some_and(|body| is_closed_equality(body, &a.name, &b.name)))
        .then_some(&decl.type_params)
}

pub(super) fn bare_slot(params: &[String], ty: &TypeRef) -> Option<usize> {
    match &ty.kind {
        TypeRefKind::Named { module: None, name, args } if args.is_empty() => {
            params.iter().position(|parameter| parameter == name)
        }
        _ => None,
    }
}

#[derive(Default)]
pub(super) struct ScalarSpecialization {
    verified: HashMap<String, TemplateSlots>,
    pub(super) pending: VecDeque<String>,
    checking_template: Option<ScalarDomain>,
    instances: usize,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GenericInstance {
    /// Project-local qualified template identity; never a persisted identifier.
    pub template: String,
    pub concrete_types: Vec<Type>,
}

impl ScalarSpecialization {
    pub(super) fn is_verified(&self, key: &str) -> bool {
        self.verified.contains_key(key)
    }

    pub(super) fn enter_template_body(&mut self, key: &str) {
        self.checking_template = self.verified.get(key).map(|slots| slots.domain);
    }

    pub(super) fn leave_template_body(&mut self) {
        self.checking_template = None;
    }

    pub(super) fn checking_symbolic_integer_arithmetic(&self) -> bool {
        self.checking_template == Some(ScalarDomain::IntegerArithmetic)
    }
}

/// Maps checked operands to the declaration's ordered type parameters.
// Marked templates retain the earlier source-shape certificate; plain
// templates use their distinct qualified signature types.
#[derive(Clone)]
struct TemplateSlots {
    params: Vec<Option<usize>>,
    result: TemplateResult,
    domain: ScalarDomain,
}

#[derive(Clone, Copy)]
enum TemplateResult {
    Slot(usize),
    Bool,
}

impl TemplateResult {
    fn resolve(self, concrete: &[Type]) -> Type {
        match self {
            Self::Slot(ordinal) => concrete[ordinal].clone(),
            Self::Bool => Type::Bool,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ScalarDomain {
    Scalar,
    ScalarOrString,
    IntegerArithmetic,
}

impl ScalarDomain {
    fn accepts(self, ty: &Type) -> bool {
        match self {
            Self::Scalar => scalar(ty),
            Self::ScalarOrString => scalar(ty) || *ty == Type::Str,
            Self::IntegerArithmetic => matches!(ty, Type::Int(_) | Type::UInt(_)),
        }
    }

    fn inference_description(self) -> &'static str {
        match self {
            Self::Scalar => "concrete bool, integer or float type",
            Self::ScalarOrString => "concrete bool, integer, float or string type",
            Self::IntegerArithmetic => "concrete signed or unsigned integer type",
        }
    }
}

impl TemplateSlots {
    fn single(template: &FnDef) -> Self {
        Self {
            params: template.params.iter().map(|(_, ty)| (*ty == Type::TypeParam).then_some(0)).collect(),
            result: TemplateResult::Slot(0),
            domain: ScalarDomain::Scalar,
        }
    }

    fn qualified(template: &FnDef) -> Option<Self> {
        let domain = ScalarDomain::ScalarOrString;
        let ordinal = |ty: &Type| match ty {
            Type::GenericSlot { declaration, ordinal }
                if declaration == &template.key && *ordinal < template.type_params.len() =>
            {
                Some(*ordinal)
            }
            _ => None,
        };
        if template.ret == Type::Bool {
            let [(a, at), (b, bt)] = template.params.as_slice() else { return None };
            return (template.type_params.len() == 1
                && ordinal(at) == Some(0)
                && ordinal(bt) == Some(0)
                && template.body.as_ref().is_some_and(|body| is_closed_equality(body, a, b)))
                .then(|| Self {
                    params: vec![Some(0), Some(0)],
                    result: TemplateResult::Bool,
                    domain: ScalarDomain::Scalar,
                });
        }
        let result = TemplateResult::Slot(ordinal(&template.ret)?);
        let params = template.params.iter().map(|(_, ty)| {
            if let Some(slot) = ordinal(ty) {
                Some(Some(slot))
            } else {
                domain.accepts(ty).then_some(None)
            }
        }).collect::<Option<Vec<_>>>()?;
        if !(0..template.type_params.len()).all(|slot| params.contains(&Some(slot))) {
            return None;
        }
        Some(Self { params, result, domain })
    }

    fn pair(decl: &FnDecl) -> Option<Self> {
        let position = |ty: &TypeRef| bare_slot(&decl.type_params, ty);
        let result = TemplateResult::Slot(position(decl.ret.as_ref()?)?);
        let params: Vec<_> = decl.params.iter().map(|param| position(&param.ty)).collect();
        if !params.contains(&Some(0)) || !params.contains(&Some(1)) {
            return None;
        }
        Some(Self { params, result, domain: ScalarDomain::Scalar })
    }

    fn parameter(&self, template: &FnDef, name: &str) -> Option<usize> {
        template.params.iter().zip(&self.params)
            .find_map(|((param, _), slot)| (param == name).then_some(*slot).flatten())
    }

    fn permits_return(&self, template: &FnDef, name: &str) -> bool {
        matches!(self.result, TemplateResult::Slot(slot) if self.parameter(template, name) == Some(slot))
    }
}

pub fn is_scalar_instance_name(name: &str) -> bool {
    name.starts_with(PREFIX)
}

fn scalar(ty: &Type) -> bool {
    matches!(ty, Type::Bool | Type::Int(_) | Type::UInt(_) | Type::Float(_))
}

fn method_owner(f: &FnDef) -> Option<&str> {
    f.key.rsplit_once("::")
        .and_then(|(namespace, _)| namespace.contains("::").then_some(namespace))
}

fn declaration_problem(f: &FnDef, owner: Option<&StructDef>) -> Option<&'static str> {
    if !f.has_qualified_generic_slots()
        && (f.annotations.len() != 1 || !f.annotations[0].args.is_empty())
    {
        return Some("@Specialize takes no arguments and cannot combine with other annotations");
    }
    if f.is_async || f.is_extern || f.name == "main"
        || !(1..=2).contains(&f.type_params.len())
        || !f.take_params.is_empty() || !f.mutable_params.is_empty()
    {
        return Some("checked generic functions require a synchronous non-entry Wang function with one or two type parameters");
    }
    if method_owner(f).is_some() && !f.has_qualified_generic_slots() && f.type_params.len() != 1 {
        return Some("@Specialize class methods still require exactly one type parameter");
    }
    if method_owner(f).is_some()
        && !owner.is_some_and(|class| {
            !class.is_value && class.type_params.is_empty() && class.implements.is_empty()
        })
    {
        return Some(if f.has_qualified_generic_slots() {
            "checked generic methods require a concrete non-generic class without interface dispatch"
        } else {
            "@Specialize methods require a concrete non-generic class without interface dispatch"
        });
    }
    if !f.has_qualified_generic_slots() && (f.ret != Type::TypeParam
        || !f.params.iter().any(|(_, ty)| *ty == Type::TypeParam)
        || f.params.iter().any(|(_, ty)| *ty != Type::TypeParam && !scalar(ty)))
    {
        return Some("@Specialize needs a parameter-type result, at least one generic input and only generic or fixed scalar parameters");
    }
    None
}

// The non-executable template can mention just the two distinct inputs. The
// concrete comparison is checked by normal expression checking, not by proof.
fn is_closed_equality(body: &Block, a: &str, b: &str) -> bool {
    let [Stmt::Return { value: Some(value), .. }] = body.stmts.as_slice() else {
        return false;
    };
    let ExprKind::Binary { op: BinOp::Eq | BinOp::Ne, left, right } = &value.kind else {
        return false;
    };
    matches!((&left.kind, &right.kind), (ExprKind::Ident(l), ExprKind::Ident(r))
        if a != b && ((l == a && r == b) || (l == b && r == a)))
}

// This is a declaration certificate, not arithmetic lowering. No calls,
// coercions, literals, or nested operators are admitted in this body.
fn is_closed_integer_arithmetic(f: &FnDef, slots: &TemplateSlots, body: &Block) -> bool {
    let [(a, _), (b, _)] = f.params.as_slice() else {
        return false;
    };
    if !slots.permits_return(f, a) || !slots.permits_return(f, b) {
        return false;
    }
    let [Stmt::Return { value: Some(value), .. }] = body.stmts.as_slice() else {
        return false;
    };
    let ExprKind::Binary { op: BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Mod, left, right } = &value.kind else {
        return false;
    };
    matches!((&left.kind, &right.kind), (ExprKind::Ident(l), ExprKind::Ident(r))
        if a != b && ((l == a && r == b) || (l == b && r == a)))
}

// Translate the callee's slot ordinals into intact caller slot identities.
// Fixed inputs and repeated slots admit equality only, never coercion.
fn qualified_forwarded_result(slots: &TemplateSlots, target: &FnDef, actual: &[Type]) -> Option<Type> {
    let TemplateResult::Slot(result) = slots.result else { return None };
    if actual.len() != target.params.len() {
        return None;
    }
    let mut bindings: Vec<Option<&Type>> = vec![None; target.type_params.len()];
    for ((actual, (_, fixed)), slot) in actual.iter().zip(&target.params).zip(&slots.params) {
        if let Some(ordinal) = slot {
            if !matches!(actual, Type::GenericSlot { .. }) {
                return None;
            }
            let bound = bindings.get_mut(*ordinal)?;
            if matches!(*bound, Some(prior) if prior != actual) {
                return None;
            }
            *bound = Some(actual);
        } else if actual != fixed {
            return None;
        }
    }
    bindings.get(result).copied().flatten().cloned()
}

fn forwarding_target(checker: &Checker, caller: &FnDef, callee: &Expr, args: &[Expr]) -> Option<String> {
    let ExprKind::Ident(name) = &callee.kind else { return None };
    if method_owner(caller).is_some() || caller.params.iter().any(|(param, _)| param == name) {
        return None;
    }
    let key = format!("m{}::{name}", caller.module);
    let target = checker.functions.get(&key)?;
    if caller.has_qualified_generic_slots() && target.has_qualified_generic_slots() {
        if method_owner(target).is_some() || declaration_problem(target, None).is_some() {
            return None;
        }
        let slots = TemplateSlots::qualified(target)?;
        let actual = args.iter().map(|arg| {
            let ExprKind::Ident(name) = &arg.kind else { return None };
            caller.params.iter().find(|(param, _)| param == name).map(|(_, ty)| ty.clone())
        }).collect::<Option<Vec<_>>>()?;
        return (qualified_forwarded_result(&slots, target, &actual).as_ref() == Some(&caller.ret))
            .then_some(key);
    }

    // Marked single-slot composition retains its independent certificate.
    if caller.has_qualified_generic_slots() || caller.type_params.len() != 1
        || !target.is_specialization_template() || target.has_qualified_generic_slots()
        || target.type_params.len() != 1
        || method_owner(target).is_some()
        || args.len() != target.params.len()
        || !args.iter().zip(&target.params).all(|(actual, (_, expected))| {
            // T forwards as T and a fixed scalar can only go to the
            // identical fixed type. No other expression acquires proof.
            matches!(&actual.kind, ExprKind::Ident(name)
                if caller.params.iter().any(|(param, ty)| param == name && ty == expected))
        })
    {
        return None;
    }
    Some(key)
}

#[derive(Default)]
struct BodyCertificate {
    forwarded: Option<String>,
    wrong_result_slot: Option<(Span, usize)>,
}

fn body_is_closed(
    checker: &Checker,
    f: &FnDef,
    owner: Option<&StructDef>,
    slots: &TemplateSlots,
    body: &Block,
    depth: usize,
    budget: &mut usize,
    proof: &mut BodyCertificate,
) -> bool {
    if depth >= TEMPLATE_DEPTH {
        return false;
    }
    body.stmts.iter().all(|stmt| {
        let Some(remaining) = budget.checked_sub(1) else { return false };
        *budget = remaining;
        match stmt {
            Stmt::Return { value: Some(value), .. } => match &value.kind {
                ExprKind::Ident(name) => {
                    let input = slots.parameter(f, name);
                    if slots.permits_return(f, name) {
                        true
                    } else {
                        if f.has_qualified_generic_slots() {
                            proof.wrong_result_slot = input.map(|slot| (value.span, slot));
                        }
                        false
                    }
                }
                ExprKind::Call { callee, args } if proof.forwarded.is_none() => {
                    proof.forwarded = forwarding_target(checker, f, callee, args);
                    proof.forwarded.is_some()
                }
                _ => false,
            },
            Stmt::If { cond, then_block, else_block, .. } => {
                let condition_is_bool = match &cond.kind {
                    ExprKind::Bool(_) => true,
                    ExprKind::Ident(name) => f.params.iter().any(|(param, ty)| param == name && *ty == Type::Bool),
                    ExprKind::Field { base, name } => {
                        matches!(&base.kind, ExprKind::Ident(receiver) if receiver == "self")
                            && owner.and_then(|class| class.field_type(name)) == Some(&Type::Bool)
                    }
                    _ => false,
                };
                condition_is_bool
                    && body_is_closed(checker, f, owner, slots, then_block, depth + 1, budget, proof)
                    && else_block.as_ref().is_none_or(|alt| body_is_closed(checker, f, owner, slots, alt, depth + 1, budget, proof))
            }
            Stmt::Block(body) => body_is_closed(checker, f, owner, slots, body, depth + 1, budget, proof),
            _ => false,
        }
    })
}

// A template certificate still validates every branch, including dead ones.
// This separate shape check determines only whether the function can fall
// through. After ordinary checking, only a resolved exact Bool literal
// (never a fixed parameter, receiver field or generic value) can pick a side.
fn literal_branches_return(
    body: &Block, depth: usize, budget: &mut usize,
    literal: &impl Fn(&Expr) -> Option<bool>,
) -> bool {
    if depth >= TEMPLATE_DEPTH {
        return false;
    }
    for stmt in &body.stmts {
        let Some(remaining) = budget.checked_sub(1) else { return false };
        *budget = remaining;
        let returns = match stmt {
            Stmt::Return { value: Some(_), .. } => true,
            Stmt::Block(inner) => literal_branches_return(inner, depth + 1, budget, literal),
            Stmt::If { cond, then_block, else_block, .. } => {
                let known = literal(cond);
                let yes = known == Some(false)
                    || literal_branches_return(then_block, depth + 1, budget, literal);
                yes && (known == Some(true) || else_block.as_ref().is_some_and(|other| {
                    literal_branches_return(other, depth + 1, budget, literal)
                }))
            }
            _ => return false,
        };
        if returns {
            return true;
        }
    }
    false
}

fn bool_literal(cond: &Expr) -> Option<bool> {
    match cond.kind {
        ExprKind::Bool(value) => Some(value),
        _ => None,
    }
}

// Each template can certify at most one outgoing edge. Prove every path
// before any concrete function body can request a downstream instance.
fn composition_problem<'a>(
    graph: &'a BTreeMap<String, Option<String>>,
    integer_only: &HashSet<String>,
    mut key: &'a str,
) -> Option<(&'static str, &'static str)> {
    let origin = key;
    let mut visited = HashSet::new();
    for _ in 0..=TEMPLATE_COMPOSITION_HOPS {
        if !visited.insert(key) {
            return Some(("E_GENERIC_DECL", "specialization forwarding contains a cycle"));
        }
        if key != origin && integer_only.contains(key) {
            return Some(("E_GENERIC_DECL", "specialization cannot forward to an integer-only addition template"));
        }
        match graph.get(key) {
            Some(Some(next)) => key = next,
            Some(None) => return None,
            None => return Some(("E_GENERIC_DECL", "specialization forwarding target is unproven")),
        }
    }
    Some(("E_GENERIC_BUDGET", "specialization forwarding exceeds 16 direct calls"))
}

impl Checker {
    pub(super) fn specialized_literal_returns(&self, function: &FnDef, body: &Block) -> bool {
        let origin = function.generic_instance.as_ref().map_or(function.key.as_str(), |instance| {
            instance.template.as_str()
        });
        if !self.scalar_specialization.is_verified(origin) {
            return false;
        }
        let mut budget = TEMPLATE_STATEMENTS;
        literal_branches_return(body, 0, &mut budget, &|cond| {
            let at = cond.id as usize;
            if self.types.get(at) == Some(&Type::Bool)
                && matches!(self.resolutions.get(at), Some(Res::None))
            {
                bool_literal(cond)
            } else {
                None
            }
        })
    }

    pub(super) fn resolve_free_signature_type(
        &mut self,
        tr: &TypeRef,
        module: usize,
        scope: Option<(&str, &[String])>,
    ) -> Type {
        if let Some((declaration, params)) = scope {
            if let Some(ordinal) = bare_slot(params, tr) {
                return Type::GenericSlot { declaration: declaration.into(), ordinal };
            }
        }
        self.resolve_type(tr, module)
    }

    pub(super) fn check_specialization_declarations(&mut self) {
        let source_pairs: HashMap<_, _> = self.modules.iter().flat_map(|module| {
            module.ast.items.iter().filter_map(move |item| {
                let Item::Fn(decl) = item else { return None };
                if decl.type_params.len() != 2 || !decl.annotations.iter().any(|a| a.name == MARKER) {
                    return None;
                }
                Some((format!("m{}::{}", module.id, decl.name), TemplateSlots::pair(decl)?))
            })
        }).collect();
        let mut failures = Vec::new();
        let mut graph = BTreeMap::new();
        let mut proven_slots = HashMap::new();
        let mut integer_only = HashSet::new();
        for f in self.functions.values()
            .chain(self.interfaces.values().flat_map(|i| &i.methods))
            .filter(|f| f.is_specialization_template())
        {
            if self.nominal_bounds.interface(&f.key).is_some() { continue; }
            let owner = method_owner(f).and_then(|key| self.structs.get(key));
            if let Some(reason) = declaration_problem(f, owner) {
                failures.push((f.module, f.span, "E_GENERIC_DECL", reason.to_owned()));
                continue;
            }
            let slots = if f.has_qualified_generic_slots() {
                TemplateSlots::qualified(f)
            } else if f.type_params.len() == 1 {
                Some(TemplateSlots::single(f))
            } else {
                source_pairs.get(&f.key).filter(|slots| {
                    slots.params.len() == f.params.len()
                        && slots.params.iter().zip(&f.params)
                            .all(|(slot, (_, ty))| slot.is_some() == (*ty == Type::TypeParam))
                }).cloned()
            };
            let Some(mut slots) = slots else {
                failures.push((f.module, f.span, "E_GENERIC_DECL",
                    "each checked type parameter must have a bare input, with only concrete scalar inputs in the remaining positions".to_owned()));
                continue;
            };
            let mut budget = TEMPLATE_STATEMENTS;
            let mut proof = BodyCertificate::default();
            if matches!(slots.result, TemplateResult::Bool) {
                // qualified() proved exactly one direct comparison. This
                // certificate has no outgoing generic call or forwarding.
                graph.insert(f.key.clone(), None);
                proven_slots.insert(f.key.clone(), slots);
            } else if f.type_params.len() == 1 && method_owner(f).is_none()
                && f.body.as_ref().is_some_and(|body| is_closed_integer_arithmetic(f, &slots, body))
            {
                slots.domain = ScalarDomain::IntegerArithmetic;
                integer_only.insert(f.key.clone());
                graph.insert(f.key.clone(), None);
                proven_slots.insert(f.key.clone(), slots);
            } else if f.body.as_ref().is_some_and(|body| {
                body_is_closed(self, f, owner, &slots, body, 0, &mut budget, &mut proof)
                    && (super::block_returns(body) || {
                        // Source prequalification only. The body checker again
                        // demands resolved Bool and the same checked certificate.
                        let mut return_budget = TEMPLATE_STATEMENTS;
                        literal_branches_return(body, 0, &mut return_budget, &bool_literal)
                    })
            }) {
                graph.insert(f.key.clone(), proof.forwarded);
                proven_slots.insert(f.key.clone(), slots);
            } else if let (Some((span, returned)), TemplateResult::Slot(result)) =
                (proof.wrong_result_slot, slots.result)
            {
                failures.push((f.module, span, "E_GENERIC_SLOT", format!(
                    "cannot return type parameter {} as declared result parameter {}",
                    f.type_params[returned], f.type_params[result],
                )));
            } else {
                failures.push((f.module, f.span, "E_GENERIC_DECL",
                    "checked generic bodies must return a parameter of the declared result slot or use a supported closed operation; forwarding must preserve the exact declared result slot and input roles".to_owned()));
            }
        }
        for key in graph.keys() {
            if let Some((code, reason)) = composition_problem(&graph, &integer_only, key) {
                let f = &self.functions[key];
                failures.push((f.module, f.span, code, reason.to_owned()));
            } else {
                let slots = proven_slots.remove(key).expect("checked template slots");
                self.scalar_specialization.verified.insert(key.clone(), slots);
            }
        }
        failures.sort_by_key(|(module, span, _, _)| (*module, span.start));
        for (module, span, code, reason) in failures {
            self.error_code(module, span, code, reason);
        }
    }

    pub(super) fn specialize_call(
        &mut self,
        template: &FnDef,
        call: ExprId,
        args: &[Expr],
        span: Span,
    ) -> Type {
        if self.nominal_bounds.interface(&template.key).is_some() {
            return self.specialize_nominal_bound(template, call, args, span);
        }
        let owner_key = method_owner(template);
        let Some(slots) = self.scalar_specialization.verified.get(&template.key).cloned() else {
            return Type::Error;
        };
        if self.in_global_init {
            self.error_code(self.current_module, span, "E_GENERIC_TARGET",
                "specialized generic calls are not supported in global initializers");
            return Type::Error;
        }
        if self.scalar_specialization.checking_template.is_some() {
            // Only the certified forwarding edge can reach here. Check the
            // source template for diagnostics, but don't generate an erased
            // fallback body; only concrete clones are execution targets.
            let result = if template.has_qualified_generic_slots() {
                let actual = args.iter().map(|arg| self.check_expr(arg, None)).collect::<Vec<_>>();
                let Some(result) = qualified_forwarded_result(&slots, template, &actual)
                    .filter(|result| result == &self.current_ret)
                else {
                    self.error_code(self.current_module, span, "E_GENERIC_SLOT",
                        "checked forwarding must preserve the caller's declared result slot");
                    return Type::Error;
                };
                result
            } else {
                self.check_call_args(template, args, span);
                template.ret.clone()
            };
            self.set_res(call, direct_resolution(template.module, template.name.clone()));
            return result;
        }
        if template.params.len() != args.len() {
            self.error_code(self.current_module, span, "E_GENERIC_INFERENCE", format!(
                "expected {} generic call operands, found {}", template.params.len(), args.len()
            ));
            return Type::Error;
        }
        let mut operands = Vec::new();
        let mut numeric_context: [Option<Type>; 2] = [None, None];
        for ((arg, (_, ty)), slot) in args.iter().zip(&template.params).zip(&slots.params) {
            let Some(slot) = *slot else {
                self.check_expr(arg, Some(ty));
                continue;
            };
            // WideInt has no provisional signed carrier. Only this inert
            // leaf may wait for an anchor to its right; never recheck a call.
            if matches!(arg.kind, ExprKind::WideInt(_)) {
                operands.push((arg, slot, None));
                continue;
            }
            let actual = self.check_expr(arg, None);
            if actual.is_error() {
                return Type::Error;
            }
            if matches!(actual, Type::Int(_) | Type::UInt(_) | Type::Float(_))
                && numeric_context[slot].is_none()
            {
                numeric_context[slot] = Some(actual.clone());
            }
            operands.push((arg, slot, Some(actual)));
        }
        // Only a concrete operand can anchor its slot's literal width, no
        // matter where it occurs. Slots with just literals keep their defaults.
        let mut inferred: [Option<Type>; 2] = [None, None];
        for (arg, slot, actual) in operands {
            let actual = match actual {
                Some(ty) => ty,
                None => {
                    // No inference from the result, a sibling slot, a previous
                    // instance, or another literal. With no uint64 anchor the
                    // ordinary checker diagnoses this exact magnitude.
                    let anchor = numeric_context[slot].as_ref()
                        .filter(|ty| **ty == Type::UInt(UIntTy::U64));
                    let checked = self.check_expr(arg, anchor);
                    if checked.is_error() {
                        return Type::Error;
                    }
                    checked
                }
            };
            let concrete = match (&actual, &numeric_context[slot]) {
                (Type::LitInt(_), Some(context @ (Type::Int(_) | Type::UInt(_))))
                | (Type::LitFloat(_), Some(context @ Type::Float(_))) => context.clone(),
                _ => settle_literal(actual.clone()),
            };
            if !slots.domain.accepts(&concrete)
                || inferred[slot].as_ref().is_some_and(|previous| *previous != concrete)
            {
                self.error_code(self.current_module, arg.span, "E_GENERIC_INFERENCE", format!(
                    "all {} operands must have the same {}",
                    template.type_params[slot], slots.domain.inference_description()
                ));
                return Type::Error;
            }
            if actual != concrete && self.coerce(arg, actual, &concrete).is_error() {
                return Type::Error;
            }
            inferred[slot] = Some(concrete);
        }
        let concrete: Vec<_> = inferred.into_iter().take(template.type_params.len())
            .map(|ty| ty.expect("verified type parameter has an input")).collect();
        let result_type = slots.result.resolve(&concrete);
        let Some(name) = self.enqueue_specialization(template, &slots.params, concrete, &result_type, span) else {
            return Type::Error;
        };
        let (namespace, _) = template.key.rsplit_once("::").expect("checked template key");
        let key = format!("{namespace}::{name}");
        let resolution = if let Some(owner) = owner_key {
            Res::UserMethod { key, owner: owner.to_owned() }
        } else {
            direct_resolution(template.module, name)
        };
        self.set_res(call, resolution);
        result_type
    }

    pub(super) fn enqueue_specialization(
        &mut self, template: &FnDef, slots: &[Option<usize>], concrete: Vec<Type>,
        result_type: &Type, span: Span,
    ) -> Option<String> {
        let mut name = format!("{PREFIX}{}", template.name);
        for ty in &concrete {
            name.push('$');
            if matches!(ty, Type::Struct(_)) {
                // The fully qualified key is data, not a namespace separator
                // in the private instance identifier consumed by both backends.
                use std::fmt::Write as _;
                name.push_str("nominal_");
                for byte in ty.key().bytes() { write!(name, "{byte:02x}").unwrap(); }
            } else {
                name.push_str(&ty.key());
            }
        }
        let (namespace, _) = template.key.rsplit_once("::").expect("checked template key");
        let key = format!("{namespace}::{name}");
        if !self.functions.contains_key(&key) {
            if self.scalar_specialization.instances >= SCALAR_INSTANCE_LIMIT {
                self.error_code(self.current_module, span, "E_GENERIC_BUDGET", format!(
                    "checked scalar generic specialization is limited to {SCALAR_INSTANCE_LIMIT} distinct instances"
                ));
                return None;
            }
            self.scalar_specialization.instances += 1;
            let mut instance = template.clone();
            instance.key = key.clone();
            instance.name = name.clone();
            instance.type_params.clear();
            instance.annotations.clear();
            instance.is_pub = false;
            instance.generic_instance = Some(GenericInstance {
                template: template.key.clone(),
                concrete_types: concrete.clone(),
            });
            instance.statements = Default::default();
            for ((_, ty), slot) in instance.params.iter_mut().zip(slots) {
                if let Some(slot) = *slot {
                    *ty = concrete[slot].clone();
                }
            }
            instance.ret = result_type.clone();
            let mut next = self.types.len() as ExprId;
            crate::ast::renumber_block(instance.body.as_mut().expect("checked template body"), &mut next);
            if !self.rebase_nominal_bound(template, &instance, &concrete, span) { return None; }
            self.types.resize(next as usize, Type::Void);
            self.resolutions.resize(next as usize, Res::None);
            self.functions.insert(key.clone(), instance);
            self.scalar_specialization.pending.push_back(key.clone());
        }
        Some(name)
    }
}

pub(super) fn direct_resolution(module: usize, name: String) -> Res {
    Res::Fn {
        module,
        name,
        is_extern: false,
        dll: None,
        take_params: Default::default(),
        mutable_params: Default::default(),
    }
}

//! A packed span is a checked lexical place, never an expression value.
use super::*;
use crate::ir::{PackedLoan, PackedLoanMode, PackedOp, PackedSpanSite, PackedView};
use crate::types::PackedElement;
use super::packed_list::packed_element;

impl Checker {
    pub(super) fn packed_span_error(
        &mut self, span: Span, mode: PackedLoanMode, suffix: &str, message: impl Into<String>,
    ) {
        let head = match mode { PackedLoanMode::Read => "READ", PackedLoanMode::Write => "WRITE" };
        self.error_code(self.current_module, span, &format!("E_PACKED_{head}_{suffix}"), message);
    }

    pub(super) fn check_packed_span_place(
        &mut self, name: &str, mutable: bool, ty: Option<&TypeRef>, init: &Expr, span: Span,
    ) -> bool {
        let Some(TypeRef { kind: TypeRefKind::Named { module: None, name: family, args }, .. }) = ty
            else { return false };
        let mode = match family.as_str() {
            "PackedRead" => PackedLoanMode::Read,
            "PackedWrite" => PackedLoanMode::Write,
            _ => return false,
        };
        let m = self.current_module;
        if args.is_empty() || self.structs.contains_key(&format!("m{m}::{family}")) {
            return false;
        }
        let Some(element) = packed_element(args) else {
            self.packed_span_error(span, mode, "TYPE",
                format!("expected {family}<float32>, {family}<int32> or {family}<uint32>"));
            return true;
        };
        let Some(block) = self.packed_region.filter(|_| self.packed_function.is_some()
            && self.scopes.len() > 2 && self.async_depth == 0 && !mutable) else {
            self.packed_span_error(span, mode, "SCOPE",
                format!("bind a {} with let in a nested synchronous block", mode.label()));
            return true;
        };
        if self.is_local(name) || self.lookup_global(m, name).is_some() {
            self.packed_span_error(span, mode, "SCOPE", format!("a {} needs a fresh local name", mode.label()));
            return true;
        }
        let initializer = mode.initializer();
        let origin = match &init.kind {
            ExprKind::Call { callee, args } => match (&callee.kind, args.as_slice()) {
                (ExprKind::Field { base, name }, [start, count]) if name == initializer => {
                    if let Some(binding) = self.list_place(base) {
                        Some((binding, None, base, start, count))
                    } else if mode == PackedLoanMode::Write {
                        self.packed_binding(base).and_then(|id| self.packed_lists.views.get(&id))
                            .map(|view| (view.binding, Some(*view), base, start, count))
                    } else {
                        None
                    }
                }
                _ => None,
            },
            _ => None,
        };
        let Some((binding, parent, base, start, count)) = origin else {
            let reborrow = if mode == PackedLoanMode::Write { " or a direct write span" } else { "" };
            self.packed_span_error(init.span, mode, "INIT",
                format!("initialize a {} with {initializer}(start, count) on a checked packed owner{reborrow}", mode.label()));
            return true;
        };
        let Some(owner) = self.packed_lists.place(self.packed_lists.bindings[&binding]) else {
            self.packed_span_error(span, mode, "LOAN", "missing checked packed owner");
            return true;
        };
        if element != owner.element() {
            self.packed_span_error(span, mode, "TYPE", "a packed span must retain its owner's exact element type");
            return true;
        }
        let active = self.packed_borrows[owner.slot()];
        if let Some(parent) = parent {
            if parent.loan.owner != owner || parent.loan.mode != PackedLoanMode::Write
                || parent.parent.is_some() || parent.block == block || active != Some(parent.loan)
            {
                self.packed_span_error(span, mode, "LOAN",
                    "reborrow only a live direct packed write span in a strictly nested block");
                return true;
            }
        } else if let Some(active) = active {
            self.packed_span_error(span, active.mode, "LOAN",
                format!("this owner already has a live {}", active.mode.label()));
            return true;
        }
        let loan = PackedLoan { owner, view: init.id, mode };
        let index = Type::Int(IntTy::I32);
        // The next loan is not live until both scalar expressions finish.
        // If reborrowing, the parent stays active even inside those operands.
        self.check_expr(start, Some(&index));
        self.check_expr(count, Some(&index));
        self.set_type(base.id, if parent.is_some() { element.write() } else { element.list() });
        self.set_type(init.id, mode.ty(element));
        self.set_res(init.id, Res::Method { name: initializer.into() });
        self.packed_lists.views.insert(init.id, PackedView { loan, binding, base: base.id,
            start: start.id, count: count.id, block, parent: parent.map(|view| view.loan) });
        self.packed_borrows[owner.slot()] = Some(loan);
        self.scopes.last_mut().expect("packed span scope").insert(name.into(), VarInfo {
            ty: mode.ty(element), mutable: false, packed: Some(init.id), class_constructor: None, async_view_origin: None,
            view_origin: None, fn_ref: None,
        });
        true
    }

    pub(super) fn check_packed_span_call(
        &mut self, call: &Expr, callee: &Expr, args: &[Expr],
    ) -> Option<Type> {
        let ExprKind::Field { base, name } = &callee.kind else { return None };
        let view = self.packed_binding(base)?;
        let loan = self.packed_lists.views.get(&view)?.loan;
        let mode = loan.mode;
        if self.packed_borrows[loan.owner.slot()] != Some(loan) {
            self.packed_span_error(call.span, mode, "LOAN", format!("inactive {}", mode.label()));
            return Some(Type::Error);
        }
        if name == PackedSpanSite::COPY_METHOD {
            return Some(self.check_packed_copy(call, base, loan, args));
        }
        if name == PackedSpanSite::COPY_WITHIN_METHOD {
            return Some(self.check_packed_copy_within(call, base, loan, args));
        }
        if matches!(name.as_str(), PackedSpanSite::LOAD4_METHOD | PackedSpanSite::STORE4_METHOD) {
            return Some(self.check_packed_float_packet(call, base, loan, name, args));
        }
        let Some(op) = PackedOp::resolve(name).filter(|&op| self.async_depth == 0 && mode.allows_span(op)) else {
            let allowed = match mode { PackedLoanMode::Read => "Len and Get", PackedLoanMode::Write => "Len, Get, Set, CopyFrom and CopyWithin" };
            self.packed_span_error(call.span, mode, "USE", format!("{} only supports {allowed}", mode.label()));
            return Some(Type::Error);
        };
        let element = loan.owner.element();
        let (params, output) = op.signature(element);
        if args.len() != params.len() {
            self.packed_span_error(call.span, mode, "USE",
                format!("{} {name} expects {} argument(s)", mode.label(), params.len()));
            return Some(Type::Error);
        }
        for (arg, ty) in args.iter().zip(params) {
            self.check_expr(arg, Some(ty));
        }
        self.set_type(base.id, mode.ty(element));
        self.set_res(call.id, Res::Method { name: name.clone() });
        self.packed_lists.span_calls.insert(call.id, PackedSpanSite::lane(loan, base.id, op, args));
        Some(output)
    }

    fn check_packed_float_packet(
        &mut self, call: &Expr, base: &Expr, loan: PackedLoan, name: &str, args: &[Expr],
    ) -> Type {
        let mode = loan.mode;
        let (offset, value, output) = match (mode, name, args) {
            (PackedLoanMode::Read, PackedSpanSite::LOAD4_METHOD, [at]) =>
                (at, None, Type::Float32x4),
            (PackedLoanMode::Write, PackedSpanSite::STORE4_METHOD, [at, value]) =>
                (at, Some(value), Type::Void),
            _ => {
                self.packed_span_error(call.span, mode, "SIMD",
                    "Load4 needs a read span and one offset; Store4 needs a write span, offset and vector");
                return Type::Error;
            }
        };
        if loan.owner.element() != PackedElement::F32 || self.async_depth != 0 || self.in_global_init {
            self.packed_span_error(call.span, mode, "SIMD", "expected an ordinary active packed float32 span");
            return Type::Error;
        }
        if !self.check_builtin_module(SimdOp::MODULE, call.span) {
            return Type::Error;
        }
        let before = self.diagnostics.len();
        let signed = Type::Int(IntTy::I32);
        let mut index = self.check_expr(offset, None);
        if matches!(&index, Type::LitInt(_)) {
            index = self.coerce(offset, index, &signed);
        }
        if index != signed && !index.is_error() {
            self.packed_span_error(offset.span, mode, "SIMD", "packet offset must be a concrete int32");
        }
        let vector = value.map(|e| self.check_expr(e, None));
        if let (Some(e), Some(actual)) = (value, &vector) {
            if *actual != Type::Float32x4 && !actual.is_error() {
                self.packed_span_error(e.span, mode, "SIMD", "Store4 needs a concrete float32x4 value");
            }
        }
        if index != signed || vector.as_ref().is_some_and(|ty| *ty != Type::Float32x4)
            || self.diagnostics.len() != before
        {
            return Type::Error;
        }
        self.set_type(base.id, mode.ty(PackedElement::F32));
        self.set_res(call.id, Res::Method { name: name.into() });
        self.packed_lists.span_calls.insert(call.id,
            PackedSpanSite::float_packet(loan, base.id, offset.id, value.map(|e| e.id)));
        output
    }

    fn check_packed_copy(&mut self, call: &Expr, base: &Expr, loan: PackedLoan, args: &[Expr]) -> Type {
        let mode = loan.mode;
        if mode != PackedLoanMode::Write || self.async_depth != 0 {
            self.packed_span_error(call.span, mode, "COPY", "CopyFrom needs an active synchronous packed write destination");
            return Type::Error;
        }
        let [source_expr, dst_at, src_at, count] = args else {
            self.packed_span_error(call.span, mode, "COPY", "expected CopyFrom(reader, dstStart, srcStart, count)");
            return Type::Error;
        };
        let source = self.packed_binding(source_expr).and_then(|id| self.packed_lists.views.get(&id))
            .map(|view| view.loan).filter(|source| source.mode == PackedLoanMode::Read
                && source.owner != loan.owner && source.owner.slot() != loan.owner.slot()
                && self.packed_borrows[source.owner.slot()] == Some(*source));
        let Some(source) = source else {
            self.packed_span_error(source_expr.span, mode, "COPY",
                "CopyFrom requires a named active packed read span from a different local owner");
            return Type::Error;
        };
        if source.owner.element() != loan.owner.element() {
            self.packed_span_error(source_expr.span, mode, "COPY", "CopyFrom requires the same packed element type");
            return Type::Error;
        }
        let scalar = Type::Int(IntTy::I32);
        for expression in [dst_at, src_at, count] {
            self.check_expr(expression, Some(&scalar));
        }
        self.set_type(base.id, mode.ty(loan.owner.element()));
        self.set_type(source_expr.id, PackedLoanMode::Read.ty(source.owner.element()));
        self.set_res(call.id, Res::Method { name: PackedSpanSite::COPY_METHOD.into() });
        self.packed_lists.span_calls.insert(call.id, PackedSpanSite::copy(loan, base.id, source,
            source_expr.id, [dst_at.id, src_at.id, count.id]));
        Type::Bool
    }

    fn check_packed_copy_within(&mut self, call: &Expr, base: &Expr, loan: PackedLoan, args: &[Expr]) -> Type {
        let mode = loan.mode;
        if mode != PackedLoanMode::Write || self.async_depth != 0 {
            self.packed_span_error(call.span, mode, "COPY_WITHIN",
                "CopyWithin needs an active synchronous packed write span");
            return Type::Error;
        }
        let [dst_at, src_at, count] = args else {
            self.packed_span_error(call.span, mode, "COPY_WITHIN",
                "expected CopyWithin(dstStart, srcStart, count)");
            return Type::Error;
        };
        let scalar = Type::Int(IntTy::I32);
        for arg in [dst_at, src_at, count] {
            self.check_expr(arg, Some(&scalar));
        }
        self.set_type(base.id, mode.ty(loan.owner.element()));
        self.set_res(call.id, Res::Method { name: PackedSpanSite::COPY_WITHIN_METHOD.into() });
        self.packed_lists.span_calls.insert(call.id,
            PackedSpanSite::copy_within(loan, base.id, [dst_at.id, src_at.id, count.id]));
        Type::Bool
    }

    pub(super) fn forbid_packed_owner_operation(&mut self, binding: ExprId, op: PackedOp, span: Span) -> bool {
        let Some(owner) = self.packed_lists.place(self.packed_lists.bindings[&binding]) else {
            self.error_code(self.current_module, span, "E_PACKED_LIST_USE", "missing checked packed owner");
            return true;
        };
        if let Some(loan) = self.packed_borrows[owner.slot()].filter(|loan| loan.conflicts_with_owner(owner, op)) {
            let message = match loan.mode {
                PackedLoanMode::Read => "cannot write or grow this owner while its packed read span is live",
                PackedLoanMode::Write => "cannot access this owner or its aliases while its packed write span is live",
            };
            self.packed_span_error(span, loan.mode, "LOAN", message);
            return true;
        }
        false
    }
}

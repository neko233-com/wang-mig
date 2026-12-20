//! Shared checker boundaries for finite, non-erased scalar sums.
use super::*;

impl Checker {
    fn intrinsic_result_args<'a>(&self, call: &'a Expr, member: &str) -> Option<&'a [Expr]> {
        let ExprKind::Call { callee, args } = &call.kind else { return None };
        let ExprKind::Field { base, name } = &callee.kind else { return None };
        if name != member || !matches!(&base.kind, ExprKind::Ident(namespace) if namespace == "Result") {
            return None;
        }
        let module = self.current_module;
        if self.is_local("Result") || self.modules[module].aliases.contains_key("Result")
            || self.globals.contains_key(&format!("m{module}::Result"))
        {
            return None;
        }
        Some(args)
    }

    pub(super) fn result_try_args<'a>(&self, call: &'a Expr) -> Option<&'a [Expr]> {
        self.intrinsic_result_args(call, "Try")
    }

    fn result_try_plan(
        &mut self,
        call: &Expr,
        args: &[Expr],
    ) -> Option<crate::ir::ResultPropagation> {
        let module = self.current_module;
        let Some(output @ InlineSum::Result(_, output_err)) = self.current_ret.direct_inline_sum()
            .filter(|_| !self.in_global_init && self.async_depth == 0 && self.generic_params.is_empty())
        else {
            self.error_code(module, call.span, "E_RESULT_PROPAGATION_CONTEXT",
                "Result.Try requires a non-generic synchronous function returning an inline Result");
            return None;
        };
        let [operand] = args else {
            self.error_code(module, call.span, "E_RESULT_PROPAGATION_OPERAND",
                "Result.Try expects exactly one inline Result operand");
            return None;
        };
        let ty = self.check_expr(operand, None);
        if ty.is_error() { return None; }
        let Some(input @ InlineSum::Result(_, input_err)) = ty.direct_inline_sum() else {
            self.error_code(module, operand.span, "E_RESULT_PROPAGATION_OPERAND",
                format!("Result.Try requires an inline Result operand, found `{ty}`"));
            return None;
        };
        let Some(plan) = crate::ir::ResultPropagation::checked(input, output) else {
            self.error_code(module, operand.span, "E_RESULT_PROPAGATION_ERROR_TYPE", format!(
                "Result.Try requires identical Err payload types; operand uses `{}`, return uses `{}`",
                input_err.ty(), output_err.ty(),
            ));
            return None;
        };
        Some(plan)
    }

    pub(super) fn check_result_try(
        &mut self,
        call: &Expr,
        args: &[Expr],
        declared: Option<&Type>,
    ) -> Type {
        let Some(plan) = self.result_try_plan(call, args) else { return Type::Error };
        let module = self.current_module;
        let ok = plan.success().ty();
        if declared.is_some_and(|declared| !declared.is_error() && *declared != ok) {
            self.error_code(module, call.span, "E_RESULT_PROPAGATION_BINDING",
                format!("Result.Try binds the exact Ok payload type `{ok}`"));
            return Type::Error;
        }
        self.set_type(call.id, ok.clone());
        self.set_res(call.id, Res::ResultPropagation { plan });
        ok
    }

    /// Recognize exactly `return Result.Ok(Result.Try(input))`. The outer
    /// checked expression owns the statement plan; neither call is evaluated
    /// as a normal expression by a backend.
    pub(super) fn check_propagating_result_return(&mut self, outer: &Expr) -> bool {
        let Some([attempt]) = self.intrinsic_result_args(outer, "Ok") else { return false };
        let Some(args) = self.result_try_args(attempt) else { return false };
        let Some(plan) = self.result_try_plan(attempt, args) else { return true };
        let actual = plan.success().ty();
        let expected = plan.returned_success().ty();
        if !self.assignable_to(&actual, &expected) {
            self.error_code(
                self.current_module, attempt.span, "E_RESULT_PROPAGATION_SUCCESS_TYPE",
                format!("Result.Try cannot return an Ok payload of `{actual}` as `{expected}`"),
            );
            return true;
        }
        self.set_type(attempt.id, actual);
        self.set_type(outer.id, plan.output().ty());
        self.set_res(outer.id, Res::ResultPropagation { plan });
        true
    }

    pub(super) fn reject_sum(
        &mut self,
        module: usize,
        span: Span,
        layout: InlineSum,
        context: &str,
    ) -> Type {
        let code = match layout.family() {
            InlineFamily::Option => "E_OPTION_CONTEXT",
            InlineFamily::Result => "E_RESULT_CONTEXT",
        };
        self.error_code(module, span, code,
            format!("{layout} is not supported in {context}; use a checked local or ordinary Wang function"));
        Type::Error
    }

    pub(super) fn resolve_sum(
        &mut self,
        module: usize,
        span: Span,
        family: InlineFamily,
        args: &[TypeRef],
    ) -> Type {
        let layout = match (family, args) {
            (InlineFamily::Option, [payload]) => {
                let resolved = self.resolve_type(payload, module);
                if InlineSum::from_option_type(&resolved).is_some() {
                    return InlineSum::from_option_type(&resolved).unwrap().ty();
                }
                if self.is_class_rc_handle(&resolved) {
                    return Type::RcOption(Box::new(resolved));
                }
                None
            }
            (InlineFamily::Result, [ok, err]) => {
                let ok = self.resolve_type(ok, module);
                let err = self.resolve_type(err, module);
                InlineSum::from_result_types(&ok, &err)
            }
            _ => None,
        };
        if let Some(layout) = layout {
            return layout.ty();
        }
        self.reject_sum_payload(module, span, family)
    }

    fn reject_sum_payload(&mut self, module: usize, span: Span, family: InlineFamily) -> Type {
        let (code, message) = match family {
            InlineFamily::Option => ("E_OPTION_PAYLOAD",
                "Option<P> requires bool, an integer or float payload, or the local rc<int64> produced by Weak.Upgrade"),
            InlineFamily::Result => ("E_RESULT_PAYLOAD",
                "Result requires bool or a signed/unsigned 8-, 16-, 32-, or 64-bit integer in each arm, or exactly Result<float32, int32>"),
        };
        self.error_code(module, span, code, message);
        Type::Error
    }

    pub(super) fn signature_sum(ret: &Type, params: &[(String, Type)]) -> Option<InlineSum> {
        ret.inline_sum()
            .or_else(|| params.iter().find_map(|(_, ty)| ty.inline_sum()))
    }

    pub(super) fn sum_argument(&self, args: &[Expr]) -> Option<InlineSum> {
        args.iter()
            .find_map(|arg| self.types.get(arg.id as usize).and_then(Type::inline_sum))
    }

    pub(super) fn check_sum_constructor(
        &mut self,
        call: &Expr,
        variant: InlineVariant,
        args: &[Expr],
        expected: Option<&Type>,
    ) -> Type {
        let family = variant.family();
        let arity = usize::from(variant.has_payload());
        if arity != args.len() {
            let code = match family {
                InlineFamily::Option => "E_OPTION_CONSTRUCTOR",
                InlineFamily::Result => "E_RESULT_CONSTRUCTOR",
            };
            self.error_code(
                self.current_module,
                call.span,
                code,
                format!("{} expects {arity} argument(s)", variant.pattern_name()),
            );
            return Type::Error;
        }
        let context = expected
            .and_then(Type::direct_inline_sum)
            .filter(|s| s.family() == family);
        let rc_option = expected.and_then(Type::rc_option_handle);
        if variant == InlineVariant::Some
            && (context.is_some_and(InlineSum::owns_rc) || rc_option.is_some())
        {
            if let [expr] = args { self.check_expr(expr, None); }
            self.error_code(self.current_module, call.span, "E_OPTION_RC_PRODUCER",
                "only Weak.Upgrade() can produce Some for an optional reference");
            return Type::Error;
        }
        let layout = if let (None, InlineVariant::Some, [expr]) = (context, variant, args) {
            let actual = self.check_expr(expr, None);
            // Match ordinary inference when no Option layout was written.
            // Keep the original literal for the normal checked coercion.
            let settled = actual.is_literal().then(|| settle_literal(actual.clone()));
            let payload = if let Some(payload) =
                SumPayload::from_option_scalar(settled.as_ref().unwrap_or(&actual))
            {
                payload
            } else if actual.is_error() {
                return Type::Error;
            } else if InlineSum::from_option_type(&actual).is_some_and(InlineSum::owns_rc) {
                self.error_code(self.current_module, call.span, "E_OPTION_RC_PRODUCER",
                    "only Weak.Upgrade() can produce Some for Option<rc<int64>>");
                return Type::Error;
            } else {
                return self.reject_sum_payload(self.current_module, expr.span, family);
            };
            if self.coerce(expr, actual, &payload.ty()).is_error() {
                return Type::Error;
            }
            InlineSum::Option(payload)
        } else if rc_option.is_some() {
            // Class-lane optional reference: only the None literal is writable;
            // reuse the owning rc-option inline tag for the IR/VM carrier.
            InlineSum::RcOptionI64
        } else {
            let layout = context.unwrap_or_else(|| family.default_layout());
            if let (Some(payload), [expr]) = (layout.payload(variant), args) {
                let expected = payload.ty();
                let signed_literal = matches!(&expr.kind,
                    ExprKind::Unary { op: UnOp::Neg, expr } if matches!(expr.kind, ExprKind::Int(_)));
                // Keep the original sign until the width check. Otherwise a
                // contextual unsigned lane treats -1 as unsigned arithmetic.
                // An explicit numeric cast still has its normal wrap rules.
                let actual = if payload.is_unsigned() && signed_literal {
                    let literal = self.check_expr(expr, None);
                    self.coerce(expr, literal, &expected)
                } else {
                    self.check_expr(expr, Some(&expected))
                };
                if actual.is_error() {
                    return Type::Error;
                }
            }
            layout
        };
        self.set_res(call.id, Res::InlineSum { variant, layout });
        if let Some(handle) = rc_option {
            return Type::RcOption(Box::new(handle.clone()));
        }
        layout.ty()
    }
}

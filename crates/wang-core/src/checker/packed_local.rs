//! The fixed-array local is a checked place, not a first-class value.
use super::*;
use crate::ir::{PackedDecl, PackedRecordLayout, MAX_PACKED_ROWS};

impl Checker {
    pub(super) fn check_packed_local(
        &mut self,
        name: &str,
        mutable: bool,
        annotation: &TypeRef,
        init: &Expr,
        span: Span,
    ) {
        let TypeRefKind::FixedArray {
            element,
            length,
            length_span,
        } = &annotation.kind
        else {
            return;
        };
        let module = self.current_module;
        let element_type = self.resolve_type(element, module);
        if !self.is_record(&element_type) {
            if !element_type.is_error() {
                self.error_code(
                    module,
                    element.span,
                    "E_FIXED_ARRAY_CONTEXT",
                    "standalone fixed arrays require a value record element",
                );
            }
            return;
        }
        let Some(function) = self
            .packed_function
            .clone()
            .filter(|_| self.scopes.len() == 2)
        else {
            self.error_code(
                module,
                span,
                "E_PACKED_LOCAL_CONTEXT",
                "use packed locals only in an ordinary function's outer body",
            );
            return;
        };
        if self.packed_declarations >= PackedRecordLayout::PLACES_PER_FRAME {
            self.error_code(
                module,
                span,
                "E_PACKED_LOCAL_CONTEXT",
                "use at most two packed locals in an ordinary function's outer body",
            );
            return;
        }
        if !(1..=MAX_PACKED_ROWS).contains(length) {
            self.error_code(
                module,
                *length_span,
                "E_PACKED_LOCAL_LENGTH",
                format!("packed local length must be from 1 through {MAX_PACKED_ROWS}"),
            );
            return;
        }
        let ExprKind::Array(items) = &init.kind else {
            self.error_code(
                module,
                init.span,
                "E_PACKED_LOCAL_INIT",
                "packed local requires an array literal of record constructors",
            );
            return;
        };
        if items.len() != *length as usize
            || items
                .iter()
                .any(|item| !matches!(item.kind, ExprKind::StructLit { .. }))
        {
            self.error_code(
                module,
                init.span,
                "E_PACKED_LOCAL_INIT",
                format!("packed local requires exactly {length} record constructors"),
            );
            return;
        }
        for item in items {
            self.check_expr(item, Some(&element_type));
        }
        if self
            .scopes
            .last()
            .is_some_and(|scope| scope.contains_key(name))
        {
            self.error(
                module,
                span,
                format!("variable `{name}` is already declared in this scope"),
            );
            return;
        }
        let Type::Struct(record) = element_type else {
            unreachable!("checked value record")
        };
        // A packed binding and its initializer have no first-class Type.
        // Looking them up through any ordinary value path is a diagnostic.
        self.scopes.last_mut().expect("outer block").insert(
            name.to_owned(),
            VarInfo {
                ty: Type::Void,
                mutable,
                packed: Some(init.id),
                class_constructor: None,
                async_view_origin: None,
                view_origin: None,
                fn_ref: None,
            },
        );
        self.packed_declarations += 1;
        self.packed_records.declarations.insert(
            init.id,
            PackedDecl {
                module,
                span,
                function,
                record,
                rows: *length as u8,
                mutable,
                layout: None,
            },
        );
    }

    pub(super) fn packed_binding(&self, expression: &Expr) -> Option<ExprId> {
        let ExprKind::Ident(name) = &expression.kind else {
            return None;
        };
        self.lookup_local(name)?.packed
    }

    pub(super) fn check_packed_index(
        &mut self,
        expression: &Expr,
        base: &Expr,
        index: &Expr,
    ) -> Option<Type> {
        let declaration = self.packed_binding(base)?;
        let row = Type::Struct(
            self.packed_records
                .declarations
                .get(&declaration)?
                .record
                .clone(),
        );
        if !self.check_packed_signed_index(index) {
            return Some(Type::Error);
        }
        self.packed_records.reads.insert(expression.id, declaration);
        Some(row)
    }

    pub(super) fn check_packed_store(&mut self, target: &Expr, op: AssignOp, rhs: &Expr) -> bool {
        let ExprKind::Index { base, index } = &target.kind else {
            return false;
        };
        let Some(declaration) = self.packed_binding(base) else {
            return false;
        };
        let Some(decl) = self.packed_records.declarations.get(&declaration) else {
            return false; // Other packed places must not fall through to row storage.
        };
        let module = self.current_module;
        if !decl.mutable || op != AssignOp::Set {
            let (code, message) = if decl.mutable {
                (
                    "E_PACKED_LOCAL_UPDATE",
                    "packed record rows only allow simple assignment",
                )
            } else {
                (
                    "E_PACKED_LOCAL_IMMUTABLE",
                    "cannot replace a row of an immutable packed local; use `var`",
                )
            };
            self.error_code(module, target.span, code, message);
            return true;
        }
        let row = Type::Struct(decl.record.clone());
        // Like ordinary Store, the checked destination is lexical; only the
        // index is an evaluated operand. Records permit no implicit cross-type coercion.
        let signed = self.check_packed_signed_index(index);
        if self.check_expr(rhs, Some(&row)) == row && signed {
            self.set_type(target.id, row);
            self.packed_records.writes.insert(target.id, declaration);
        }
        true
    }

    fn check_packed_signed_index(&mut self, index: &Expr) -> bool {
        let ty = self.check_expr(index, None);
        if !matches!(ty, Type::Int(_) | Type::LitInt(_)) {
            if !ty.is_error() {
                self.error_code(
                    self.current_module,
                    index.span,
                    "E_PACKED_LOCAL_INDEX",
                    "packed record array index must be a signed integer",
                );
            }
            return false;
        }
        true
    }

    pub(super) fn reject_packed_use(&mut self, expression: &Expr) -> Type {
        let binding = match &expression.kind {
            ExprKind::Index { base, .. } => self.packed_binding(base),
            _ => self.packed_binding(expression),
        };
        if let Some(view) = binding.and_then(|id| self.packed_lists.views.get(&id)) {
            let mode = view.loan.mode;
            self.packed_span_error(expression.span, mode, "USE",
                format!("a {} is a lexical place, not an expression value", mode.label()));
            return Type::Error;
        }
        if binding.is_some_and(|id| self.packed_lists.bindings.contains_key(&id)) {
            self.error_code(self.current_module, expression.span, "E_PACKED_LIST_USE",
                "use a checked packed list method or direct immutable local alias");
            return Type::Error;
        }
        self.error_code(
            self.current_module,
            expression.span,
            "E_PACKED_LOCAL_USE",
            "packed local arrays cannot be used as whole values; index a row directly",
        );
        Type::Error
    }
}

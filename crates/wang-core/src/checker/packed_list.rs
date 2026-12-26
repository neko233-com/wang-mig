//! Lexical ownership admission for checked 32-bit packed lists. Like packed
//! record arrays, these places cannot be read as general expression values.
use super::*;
use crate::ir::{PackedOp, PackedOwner, PackedPlace, PackedUse};
use crate::types::PackedElement;

pub(super) fn packed_element(args: &[TypeRef]) -> Option<PackedElement> {
    let [element] = args else { return None };
    match &element.kind {
        TypeRefKind::Named { module: None, name, args } if args.is_empty() =>
            PackedElement::from_name(name),
        _ => None,
    }
}

fn list_args(ty: &TypeRef) -> Option<&[TypeRef]> {
    match &ty.kind {
        TypeRefKind::Named { module: None, name, args }
            if name == "PackedList" && !args.is_empty() => Some(args),
        _ => None,
    }
}

impl Checker {
    pub(super) fn list_place(&self, e: &Expr) -> Option<ExprId> {
        self.packed_binding(e).filter(|id| self.packed_lists.bindings.contains_key(id))
    }

    pub(super) fn check_list_place(
        &mut self, name: &str, mutable: bool, ty: Option<&TypeRef>, init: &Expr, span: Span,
    ) -> bool {
        let alias = self.list_place(init);
        let explicit = ty.and_then(list_args);
        if alias.is_none() && explicit.is_none() {
            return false;
        }
        let m = self.current_module;
        // Never steal a user-defined class's spelling.
        if explicit.is_some() && self.structs.contains_key(&format!("m{m}::PackedList")) {
            return false;
        }
        let Some(function) = self.packed_function.clone()
            .filter(|_| self.scopes.len() == 2 && !mutable && self.async_depth == 0)
        else {
            self.error_code(m, span, "E_PACKED_LIST_CONTEXT",
                "use an immutable outer let in an ordinary synchronous free function");
            return true;
        };
        if self.is_local(name) || self.lookup_global(m, name).is_some() {
            self.error_code(m, span, "E_PACKED_LIST_BINDING", "a packed list requires a fresh local name");
            return true;
        }
        let requested = explicit.and_then(packed_element);
        if ty.is_some() && requested.is_none() {
            self.error_code(m, span, "E_PACKED_LIST_TYPE",
                "expected exactly PackedList<float32>, PackedList<int32> or PackedList<uint32>");
            return true;
        }

        let (owner, element) = if let Some(binding) = alias {
            let birth = self.packed_lists.bindings[&binding];
            let Some(place) = self.packed_lists.place(birth) else {
                self.error_code(m, span, "E_PACKED_LIST_BINDING", "missing checked packed list owner");
                return true;
            };
            if requested.is_some_and(|lane| lane != place.element()) {
                self.error_code(m, span, "E_PACKED_LIST_TYPE", "a packed alias must retain its owner's exact element type");
                return true;
            }
            (birth, place.element())
        } else {
            let Some(element) = requested else {
                self.error_code(m, span, "E_PACKED_LIST_TYPE", "a packed constructor requires an explicit element type");
                return true;
            };
            let mut occupied = [false; PackedPlace::LIMIT];
            for owner in self.packed_lists.owners.values().filter(|o| o.function == function) {
                occupied[owner.place.slot()] = true;
            }
            let Some(place) = occupied.iter().position(|&used| !used)
                .and_then(|slot| PackedPlace::for_element(init.id, slot, element)) else {
                self.error_code(m, span, "E_PACKED_LIST_CONTEXT", "at most two packed list owners per function");
                return true;
            };
            let constructor = place.constructor();
            let capacity = match &init.kind {
                ExprKind::Call { callee, args } if args.len() == 1
                    && matches!(&callee.kind, ExprKind::Field { base, name }
                        if constructor.strip_prefix("List.") == Some(name.as_str()) && matches!(&base.kind,
                            ExprKind::Ident(namespace) if namespace == "List"))
                    && !self.is_local("List") && self.lookup_global(m, "List").is_none()
                    && !self.modules[m].aliases.contains_key("List") => &args[0],
                _ => {
                    self.error_code(m, init.span, "E_PACKED_LIST_INIT",
                        format!("use {constructor}(capacity) or a direct packed list alias"));
                    return true;
                }
            };
            if !self.check_builtin_module("List", init.span)
                || !self.check_builtin_module("Bytes", init.span)
            {
                return true;
            }
            self.check_expr(capacity, Some(&Type::Int(IntTy::I32)));
            self.set_res(init.id, Res::Builtin { name: constructor.into() });
            self.packed_lists.owners.insert(init.id, PackedOwner {
                place,
                source: Arc::clone(&self.modules[m].source),
                body: self.functions[&function].statements.clone(),
                function,
                module: m,
                span,
            });
            (init.id, element)
        };
        let list_type = element.list();
        self.set_type(init.id, list_type.clone());
        self.packed_lists.bindings.insert(init.id, owner);
        self.scopes.last_mut().expect("outer let").insert(name.into(), VarInfo {
            ty: list_type, mutable: false, packed: Some(init.id), class_constructor: None, async_view_origin: None,
            view_origin: None, fn_ref: None,
        });
        true
    }

    pub(super) fn check_list_operation(
        &mut self, call: &Expr, callee: &Expr, args: &[Expr],
    ) -> Option<Type> {
        let ExprKind::Field { base, name } = &callee.kind else { return None };
        let binding = self.list_place(base)?;
        let m = self.current_module;
        let Some(op) = PackedOp::resolve(name).filter(|_| self.async_depth == 0) else {
            self.error_code(m, callee.span, "E_PACKED_LIST_USE",
                "packed lists only support Len, Capacity, Get, Set and TryPush");
            return Some(Type::Error);
        };
        if self.forbid_packed_owner_operation(binding, op, call.span) {
            return Some(Type::Error);
        }
        let Some(owner) = self.packed_lists.place(self.packed_lists.bindings[&binding]) else {
            self.error_code(m, call.span, "E_PACKED_LIST_USE", "missing checked packed list owner");
            return Some(Type::Error);
        };
        let element = owner.element();
        let (params, output) = op.signature(element);
        if args.len() != params.len() {
            self.error_code(m, call.span, "E_PACKED_LIST_ARGUMENTS",
                format!("packed list {name} expects {} argument(s)", params.len()));
            return Some(Type::Error);
        }
        for (arg, ty) in args.iter().zip(params) {
            self.check_expr(arg, Some(ty));
        }
        self.set_type(base.id, element.list());
        self.set_res(call.id, Res::Method { name: name.clone() });
        self.packed_lists.methods.insert(call.id, PackedUse {
            binding, receiver: base.id, op, operands: args.iter().map(|a| a.id).collect(),
        });
        Some(output)
    }
}

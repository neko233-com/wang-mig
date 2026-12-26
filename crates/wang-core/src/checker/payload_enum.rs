//! Closed named value enums. Source type checks are nominal; the
//! private word codec is shared only after the case and type have been proved.
use super::*;
use crate::ir::{PayloadCase, PayloadLane};

fn payload_lane(signature: Option<&EnumCaseSignature>) -> Option<PayloadLane> {
    match signature? {
        EnumCaseSignature::Unit => Some(PayloadLane::Unit),
        EnumCaseSignature::Value(TypeRef {
            kind: TypeRefKind::Named { module: None, name, args }, ..
        }) if args.is_empty() => match name.as_str() {
            "bool" => Some(PayloadLane::Bool),
            "int8" => Some(PayloadLane::Int8),
            "int16" => Some(PayloadLane::Int16),
            "int32" => Some(PayloadLane::Int32),
            "uint8" => Some(PayloadLane::UInt8),
            "uint16" => Some(PayloadLane::UInt16),
            "uint32" => Some(PayloadLane::UInt32),
            _ => None,
        },
        _ => None,
    }
}

/// A package link (or any edge without ordinary file provenance) quarantines
/// its target graph for imported named enums. A second quoted alias cannot
/// turn a package target into a local source declaration.
pub(super) fn non_file_modules(modules: &[ModuleUnit]) -> HashSet<usize> {
    let mut todo = Vec::new();
    for module in modules {
        todo.extend(module.aliases.iter().filter_map(|(alias, &target)| {
            (!module.source_file_aliases.contains(alias)).then_some(target)
        }));
    }
    let mut excluded = HashSet::new();
    while let Some(id) = todo.pop() {
        if excluded.insert(id) {
            todo.extend(modules[id].aliases.values().copied());
        }
    }
    excluded
}

impl EnumDef {
    /// The declaration and its uses must share a checked nominal type key.
    pub fn declared_type(&self) -> Type {
        if self.is_payload() {
            Type::PayloadEnum(self.key.clone())
        } else {
            Type::Enum(self.key.clone())
        }
    }

    pub(super) fn is_payload(&self) -> bool {
        self.variants
            .iter()
            .any(|variant| variant.case_signature.is_some())
    }
}

impl FnDef {
    /// Named payload words are a Wang source-call carrier, never a host ABI.
    pub fn has_payload_signature(&self) -> bool {
        self.ret.contains_payload_enum()
            || self.params.iter().any(|(_, ty)| ty.contains_payload_enum())
    }
}

fn has_closed_payload_signature(f: &FnDef) -> bool {
    !f.is_extern
        && f.body.is_some()
        && !f.is_async
        && f.name != "main"
        && f.type_params.is_empty()
        && f.generic_instance.is_none()
        && f.annotations.is_empty()
        && f.take_params.is_empty()
        && f.mutable_params.is_empty()
        && f.key == format!("m{}::{}", f.module, f.name)
}

impl Checker {
    pub(super) fn check_payload_enum_declaration(&mut self, module: usize, decl: &EnumDecl) {
        if !decl.variants.iter().any(|v| v.case_signature.is_some()) {
            return;
        }
        if !decl.annotations.is_empty()
            || is_builtin_namespace(&decl.name)
            || matches!(decl.name.as_str(), "Option" | "Result")
            || !(2..=PayloadCase::MAX_CASES).contains(&decl.variants.len())
            || !decl
                .variants
                .iter()
                .any(|v| matches!(v.case_signature, Some(EnumCaseSignature::Unit)))
        {
            self.error_code(module, decl.span, "E_PAYLOAD_ENUM_DECL",
                "a named value enum needs 2–16 unannotated cases, including a unit and a typed payload case, and a non-intrinsic name");
        }
        let mut has_value = false;
        for variant in &decl.variants {
            match payload_lane(variant.case_signature.as_ref()) {
                Some(PayloadLane::Unit) => {}
                Some(_) => has_value = true,
                None => self.error_code(module, variant.span, "E_PAYLOAD_ENUM_DECL",
                    "use explicit Case(), Case(bool), Case(int8|int16|int32) or Case(uint8|uint16|uint32); other payload types and integral enum values are unsupported here"),
            }
        }
        if !has_value {
            self.error_code(
                module,
                decl.span,
                "E_PAYLOAD_ENUM_DECL",
                "a named value enum needs a bool, int8/16/32 or uint8/16/32 payload case",
            );
        }
    }

    pub(super) fn reject_payload_context(&mut self, span: Span, message: &str) -> Type {
        self.error_code(self.current_module, span, "E_PAYLOAD_ENUM_CONTEXT", message);
        Type::Error
    }

    /// The existing integral-enum lexical boundary also applies to named
    /// cases. The qualifier is syntax; it is never executed as an operand.
    pub(super) fn enum_qualifier<'a>(
        &self, base: &'a Expr,
    ) -> Option<(usize, &'a str, Option<&'a str>)> {
        let module = self.current_module;
        match &base.kind {
            ExprKind::Ident(name) if !self.is_local(name)
                && self.lookup_global(module, name).is_none()
                && !self.modules[module].aliases.contains_key(name) => Some((module, name, None)),
            ExprKind::Field { base: qualifier, name } => {
                let ExprKind::Ident(alias) = &qualifier.kind else { return None };
                if self.is_local(alias) {
                    return None;
                }
                let owner = *self.modules[module].aliases.get(alias)?;
                if self.lookup_global(owner, name).is_some() {
                    return None;
                }
                Some((owner, name, Some(alias)))
            }
            _ => None,
        }
    }

    pub(super) fn check_payload_import(
        &mut self, module: usize, owner: usize, alias: &str, is_pub: bool, span: Span,
    ) -> bool {
        let message = if owner != module && !is_pub {
            "named payload enum is private to its defining module"
        } else if !self.proven_payload_file_edge(module, owner, alias) {
            "imported named payload enums require a direct project source-file import, not a package or an unproven alias"
        } else {
            return true;
        };
        self.error_code(module, span, "E_PAYLOAD_ENUM_CONTEXT", message);
        false
    }

    /// None is not a named enum qualifier; Err already has its diagnostic.
    pub(super) fn resolve_payload_case(
        &mut self, callee: &Expr,
    ) -> Option<Result<PayloadCase, ()>> {
        let ExprKind::Field { base, name } = &callee.kind else { return None };
        let (owner, type_name, alias) = self.enum_qualifier(base)?;
        let key = format!("m{owner}::{type_name}");
        let def = self.enums.get(&key).filter(|def| def.is_payload())?;
        let is_pub = def.is_pub;
        if let Some(alias) = alias {
            if !self.check_payload_import(self.current_module, owner, alias, is_pub, callee.span) {
                return Some(Err(()));
            }
        }
        let Some((ordinal, variant)) = self.enums[&key].variants.iter().enumerate()
            .find(|(_, variant)| variant.name == *name)
        else {
            self.error_code(self.current_module, callee.span,
                "E_PAYLOAD_ENUM_CASE", "unknown named payload enum case");
            return Some(Err(()));
        };
        let Some(lane) = payload_lane(variant.case_signature.as_ref()) else {
            return Some(Err(())); // rejected at the declaration
        };
        Some(PayloadCase::new(owner, &key, ordinal, lane).ok_or(()))
    }

    pub(super) fn check_payload_constructor(
        &mut self,
        call: &Expr,
        callee: &Expr,
        args: &[Expr],
    ) -> Option<Type> {
        let module = self.current_module;
        let Ok(case) = self.resolve_payload_case(callee)? else { return Some(Type::Error) };
        let expected = case.lane().ty();
        if args.len() != usize::from(expected.is_some()) {
            self.error_code(
                module,
                call.span,
                "E_PAYLOAD_ENUM_CASE",
                "wrong number of arguments for the checked enum case",
            );
            return Some(Type::Error);
        }
        if let (Some(expected), [payload]) = (expected, args) {
            // Check the operand before supplying a numeric context, so a
            // negative literal is not first interpreted as unsigned negation.
            let actual = self.check_expr(payload, None);
            if matches!(actual, Type::LitInt(_)) && matches!(expected, Type::Int(_) | Type::UInt(_)) {
                if self.coerce(payload, actual, &expected).is_error() {
                    return Some(Type::Error);
                }
            } else if actual != expected {
                if !actual.is_error() {
                    self.error_code(module, payload.span, "E_PAYLOAD_ENUM_VALUE",
                        format!("a named payload case requires an exact {expected} value"));
                }
                return Some(Type::Error);
            }
        }
        let ty = Type::PayloadEnum(case.enum_key().to_owned());
        self.set_res(call.id, Res::PayloadConstructor(case));
        Some(ty)
    }

    pub(super) fn has_payload_arguments(&self, args: &[Expr]) -> bool {
        args.iter().any(|a| {
            self.types
                .get(a.id as usize)
                .is_some_and(Type::contains_payload_enum)
        })
    }

    pub(super) fn is_payload_direct_call(&self, id: ExprId) -> bool {
        let Some(Res::Fn { module, name, is_extern: false, .. }) = self.resolutions.get(id as usize) else {
            return false;
        };
        // The two direct free-function call branches admit the signature
        // before recording this resolution. Dynamic dispatch never reaches it.
        self.functions.get(&format!("m{module}::{name}"))
            .is_some_and(FnDef::has_payload_signature)
    }

    fn proven_payload_file_edge(&self, from: usize, to: usize, alias: &str) -> bool {
        !self.payload_non_file_modules.contains(&from)
            && !self.payload_non_file_modules.contains(&to)
            && self.modules[from].source_file_aliases.contains(alias)
            && self.modules[from].aliases.get(alias) == Some(&to)
    }

    fn sees_payload_owner(&self, from: usize, key: &str) -> bool {
        let Some(owner) = self.enums.get(key).filter(|def| def.is_pub && def.is_payload()) else {
            return false;
        };
        !self.payload_non_file_modules.contains(&from)
            && (from == owner.module || self.modules[from].source_file_aliases.iter()
                .any(|alias| self.proven_payload_file_edge(from, owner.module, alias)))
    }

    /// Track independently visible nominal owners, not their identical
    /// carrier width. A scalar/void helper may combine two input families;
    /// any payload-returning signature stays on the original one-family path.
    fn source_payload_keys<'a>(&self, f: &'a FnDef) -> Option<[Option<&'a str>; 2]> {
        if !f.is_pub || !has_closed_payload_signature(f) {
            return None;
        }
        let mut nominal = [None; 2];
        for ty in f.params.iter().map(|(_, ty)| ty).chain(
            (f.ret != Type::Void).then_some(&f.ret),
        ) {
            match ty {
                Type::PayloadEnum(key) => {
                    let key = Some(key.as_str());
                    if !nominal.contains(&key) {
                        *nominal.iter_mut().find(|slot| slot.is_none())? = key;
                    }
                }
                Type::Int(_) | Type::UInt(_) | Type::Float(_) | Type::Bool => {}
                _ => return None,
            }
        }
        if nominal[0].is_none()
            || (nominal[1].is_some() && matches!(f.ret, Type::PayloadEnum(_)))
            || !nominal.iter().flatten().all(|&key| self.sees_payload_owner(f.module, key))
        {
            return None;
        }
        Some(nominal)
    }

    /// Before recording a direct resolution, including a factory that only
    /// returns the named type. Do not confer a transient type via re-export.
    pub(super) fn check_payload_direct_call(
        &mut self, f: &FnDef, qualifier: Option<&str>, span: Span,
    ) -> bool {
        if !f.has_payload_signature() {
            return true;
        }
        let caller = self.current_module;
        if !f.is_pub && caller == f.module && has_closed_payload_signature(f) {
            return true;
        }
        let message = if !f.is_pub {
            "named payload enum function is private to its defining module"
        } else if caller != f.module && !qualifier.is_some_and(|alias|
            self.proven_payload_file_edge(caller, f.module, alias))
        {
            "named payload enum calls require a direct project source-file import of the function"
        } else if let Some(keys) = self.source_payload_keys(f) {
            if !keys.into_iter().flatten().all(|key| self.sees_payload_owner(caller, key)) {
                "caller must directly see each source-public named payload enum declaration"
            } else {
                return true;
            }
        } else {
            "source-public named payload enum calls require a synchronous free function with directly visible enum families and scalar slots (one family for a payload return, at most two for scalar or void)"
        };
        self.error_code(caller, span, "E_PAYLOAD_ENUM_CONTEXT", message);
        false
    }

    pub(super) fn check_payload_signatures(&mut self) {
        let invalid: Vec<_> = self.functions.values()
            .chain(self.interfaces.values().flat_map(|i| &i.methods))
            .filter(|f| f.has_payload_signature() && if f.is_pub {
                self.source_payload_keys(f).is_none()
            } else {
                !has_closed_payload_signature(f)
            })
            .map(|f| (f.module, f.span, f.is_pub))
            .collect();
        for (module, span, public) in invalid {
            self.error_code(module, span, "E_PAYLOAD_ENUM_CONTEXT", if public {
                "source-public named payload enum signatures require an ordinary synchronous free function with directly visible public enum families and scalar slots (one family for a payload return, at most two for scalar or void)"
            } else {
                "named payload enum signatures require a same-module private synchronous free function"
            });
        }
    }
}

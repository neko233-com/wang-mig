//! Closed, constructor-inferred generic class instances.
use super::{settle_literal, Checker, FnDef, GenericInstance, Res};
use crate::ast::{Expr, ExprKind, FnDecl, Stmt, StructDecl, TypeRef, TypeRefKind, UnOp};
use crate::{Span, Type};
use std::collections::HashMap;

const PREFIX: &str = "$wang-class$";
const CLASS_INSTANCE_LIMIT: usize = 64;

/// Applies to the reserved class name in either a class key or a method key.
pub fn is_generic_class_instance_key(key: &str) -> bool {
    key.split("::").nth(1).is_some_and(|name| name.starts_with(PREFIX))
}

pub(super) fn carries_instance_type(ty: &Type) -> bool {
    use Type::*;
    match ty {
        Struct(key) => is_generic_class_instance_key(key),
        Array(inner) | List(inner) | ReadOnlyList(inner) | Set(inner) | ReadOnlySet(inner)
        | Queue(inner) | Channel(inner) | Rc(inner) | Arc(inner) | Weak(inner)
        | ArenaRef(inner) => carries_instance_type(inner),
        Map(key, value) | ReadOnlyMap(key, value) => {
            carries_instance_type(key) || carries_instance_type(value)
        }
        Fn(params, ret) => carries_instance_type(ret) || params.iter().any(carries_instance_type),
        _ => false,
    }
}

#[derive(Default)]
pub(super) struct ClassSpecialization {
    templates: HashMap<String, ClassTemplate>,
    instances: usize,
}

#[derive(Clone)]
struct ClassTemplate {
    // Declaration order drives ConstructorPlan. The slot ordinal, not
    // that order or the call site's spelling, indexes concrete_types.
    fields: Vec<ClassField>,
}

#[derive(Clone)]
struct ClassField {
    name: String,
    ordinal: usize,
    getter: Option<FnDecl>,
}

fn prove_template(decl: &StructDecl) -> Option<ClassTemplate> {
    let arity = decl.type_params.len();
    if !(1..=2).contains(&arity) || decl.fields.len() != arity
        || decl.methods.len() > arity || !decl.implements.is_empty()
    {
        return None;
    }
    // `@ThreadSafe` is the only member-admitted annotation on an inferred
    // generic class; the capture-safety pass re-checks each concrete instance.
    if decl.annotations.iter().any(|a| a.name != super::task_capture_safety::THREAD_SAFE_ANNOTATION) {
        return None;
    }
    let mut fields: Vec<ClassField> = Vec::with_capacity(arity);
    for field in &decl.fields {
        let ordinal = super::specialization::bare_slot(&decl.type_params, &field.ty)?;
        if !field.readonly || !field.annotations.is_empty()
            || fields.iter().any(|prior| prior.name == field.name || prior.ordinal == ordinal)
        {
            return None;
        }
        fields.push(ClassField { name: field.name.clone(), ordinal, getter: None });
    }
    for method in &decl.methods {
        if method.is_async || !method.type_params.is_empty() || !method.params.is_empty()
            || !method.annotations.is_empty()
            || fields.iter().any(|field| field.getter.as_ref().is_some_and(|g| g.name == method.name))
        {
            return None;
        }
        // Prove the symbolic return slot before inference. Even if K and V
        // happen to be int32 at this call, a V getter cannot return a K field.
        let ordinal = super::specialization::bare_slot(&decl.type_params, method.ret.as_ref()?)?;
        let field = fields.iter_mut().find(|field| field.ordinal == ordinal)?;
        let [Stmt::Return { value: Some(value), .. }] = method.body.as_ref()?.stmts.as_slice() else {
            return None;
        };
        if field.getter.is_some() || !matches!(&value.kind, ExprKind::Field { base, name }
            if name == &field.name && matches!(&base.kind, ExprKind::Ident(id) if id == "self"))
        {
            return None;
        }
        field.getter = Some(method.clone());
    }
    Some(ClassTemplate { fields })
}

fn scalar_slot(ty: &Type) -> bool {
    matches!(ty, Type::Bool | Type::Int(_) | Type::UInt(_) | Type::Float(_) | Type::Str)
}

/// Recursive generic declarations (a generic class field that references the
/// declaring class itself, directly or through an array/container spelling)
/// are outside the closed specialization shape. Reject them explicitly
/// instead of leaving an unproven phantom template that later erases.
fn references_self(decl: &StructDecl) -> bool {
    fn scans(ty: &TypeRef, name: &str) -> bool {
        match &ty.kind {
            TypeRefKind::Named { module, name: n, args } => {
                (module.is_none() && n == name) || args.iter().any(|arg| scans(arg, name))
            }
            TypeRefKind::Array(inner) => scans(inner, name),
            TypeRefKind::FixedArray { element, .. } => scans(element, name),
        }
    }
    decl.fields.iter().any(|field| scans(&field.ty, &decl.name))
}

fn bare_integer_literal(mut value: &Expr) -> bool {
    while let ExprKind::Unary { op: UnOp::Neg, expr } = &value.kind {
        value = expr.as_ref();
    }
    matches!(&value.kind, ExprKind::Int(_) | ExprKind::WideInt(_))
}

fn append_instance_argument(name: &mut String, ty: &Type) {
    name.push('$');
    let key = ty.key();
    if matches!(ty, Type::Struct(_)) {
        use std::fmt::Write as _;
        // A scalar never starts with this reserved marker. Encode the full
        // canonical key, including the child's nominal owner, without exposing
        // another `::` method separator or a `$` argument separator.
        name.push_str("ref_");
        for byte in key.bytes() {
            write!(name, "{byte:02x}").expect("write to String");
        }
    } else {
        name.push_str(&key);
    }
}

impl Checker {
    /// The prefilled declaration is metadata only; no erased methods enter
    /// the checked function table, even when an unproven class is unused.
    pub(super) fn register_generic_class(&mut self, key: &str, decl: &StructDecl) {
        let module = self.structs[key].module;
        let diagnostics = crate::effects::unexecutable_class_member_contracts(&self.file(module), decl);
        self.diagnostics.extend(diagnostics);
        for method in &decl.methods {
            if let Some(marker) = method.annotations.iter().find(|annotation| annotation.name == "Specialize") {
                self.error_code(module, marker.span, "E_GENERIC_DECL",
                    "@Specialize requires a non-generic receiver; inferred generic classes only support direct getters");
            }
        }
        if references_self(decl) {
            self.error_code(module, decl.span, "E_GENERIC_CLASS_DECL",
                "recursive generic classes are not supported: a generic class field cannot reference the declaring class");
            return;
        }
        let Some(template) = prove_template(decl) else { return };
        let def = self.structs.get_mut(key).expect("prefilled generic class");
        def.fields = template.fields.iter().map(|field| (
            field.name.clone(),
            Type::GenericSlot { declaration: key.to_owned(), ordinal: field.ordinal },
            Vec::new(),
        )).collect();
        def.readonly_fields = template.fields.iter().map(|field| field.name.clone()).collect();
        self.class_specialization.templates.insert(key.to_owned(), template);
    }

    fn visible_generic_class_key(
        &self, module: usize, qualifier: Option<&str>, name: &str,
    ) -> Option<String> {
        let owner = qualifier.map_or(Some(module), |alias| self.modules[module].aliases.get(alias).copied())?;
        let key = format!("m{owner}::{name}");
        let def = self.structs.get(&key)?;
        (!def.type_params.is_empty() && (owner == module || def.is_pub)).then_some(key)
    }

    pub(super) fn generic_class_type_reference(
        &mut self, module: usize, qualifier: Option<&str>, name: &str, span: Span,
    ) -> Option<Type> {
        self.visible_generic_class_key(module, qualifier, name)?;
        self.error_code(module, span, "E_GENERIC_CLASS_TARGET",
            "generic class types are not supported here; use direct construction or an exact readonly local annotation");
        Some(Type::Error)
    }

    fn local_annotation_template<'a>(
        &self, annotation: &'a TypeRef,
    ) -> Option<(String, &'a [TypeRef])> {
        let TypeRefKind::Named { module, name, args } = &annotation.kind else { return None };
        if args.is_empty() {
            return None;
        }
        let key = self.visible_generic_class_key(self.current_module, module.as_deref(), name)?;
        self.class_specialization.templates.contains_key(&key).then_some((key, args.as_slice()))
    }

    pub(super) fn is_readonly_generic_local_annotation(&self, annotation: &TypeRef) -> bool {
        self.local_annotation_template(annotation).is_some()
    }

    fn matches_readonly_generic_local(
        &self, annotation: &TypeRef, actual: &Type, permit_child: bool,
    ) -> bool {
        let Some((template, written)) = self.local_annotation_template(annotation) else { return false };
        let Type::Struct(key) = actual else { return false };
        let Some(def) = self.structs.get(key) else { return false };
        let Some(origin) = &def.generic_instance else { return false };
        if def.is_value || def.is_pub || !def.type_params.is_empty()
            || origin.template != template || !(1..=2).contains(&written.len())
            || written.len() != origin.concrete_types.len()
        {
            return false;
        }
        written.iter().zip(&origin.concrete_types).all(|(arg, ty)| {
            if scalar_slot(ty) {
                // The same primitive table used by ordinary type resolution;
                // a visible generic declaration with that spelling still wins.
                let TypeRefKind::Named { module: None, name, args } = &arg.kind else { return false };
                args.is_empty()
                    && self.visible_generic_class_key(self.current_module, None, name).is_none()
                    && Type::from_name(name).as_ref() == Some(ty)
            } else {
                permit_child && self.is_scalar_class_reference(ty)
                    && self.matches_readonly_generic_local(arg, ty, false)
            }
        })
    }

    pub(super) fn check_readonly_generic_local(
        &mut self, annotation: &TypeRef, initializer: &Expr,
    ) -> Type {
        // The annotation is only an assertion; it cannot choose a type for
        // the expression or materialize a class instance on its own.
        let actual = self.check_expr(initializer, None);
        if actual.is_error() || self.matches_readonly_generic_local(annotation, &actual, true) {
            actual
        } else {
            self.error_code(self.current_module, annotation.span, "E_GENERIC_CLASS_ANNOTATION",
                "readonly generic annotation must match the checked initializer's qualified class and ordered type arguments");
            Type::Error
        }
    }

    pub(super) fn reject_generic_class_use(&mut self, span: Span, reason: &str) -> Type {
        self.error_code(self.current_module, span, "E_GENERIC_CLASS_TARGET", reason);
        Type::Error
    }

    fn is_scalar_class_reference(&self, ty: &Type) -> bool {
        let Type::Struct(key) = ty else { return false };
        let Some(def) = self.structs.get(key) else { return false };
        let Some(origin) = &def.generic_instance else { return false };
        // Trust the checked instantiated declaration, not its display name
        // or object carrier. A nested instance cannot itself be embedded.
        !def.is_value && !def.is_pub && def.type_params.is_empty()
            && self.class_specialization.templates.get(&origin.template).is_some_and(|template| {
                template.fields.len() == origin.concrete_types.len()
                    && origin.concrete_types.iter().all(scalar_slot)
            })
    }

    fn explicit_scalar_constructor_tuple(
        &mut self, span: Span, args: &[TypeRef], arity: usize,
    ) -> Option<Vec<Type>> {
        let module = self.current_module;
        if args.len() != arity {
            self.error_code(module, span, "E_GENERIC_CLASS_ARGS",
                format!("expected {arity} explicit class type argument(s), found {}", args.len()));
            return None;
        }
        let mut tuple = Vec::with_capacity(arity);
        for arg in args {
            // This selects explicit scalar slots in the constructor, not
            // general named generic type resolution or authority to
            // instantiate a child.
            if let TypeRefKind::Named { module: None, args, .. } = &arg.kind {
                if args.is_empty() {
                    let ty = self.resolve_type(arg, module);
                    if ty.is_error() {
                        return None;
                    }
                    if scalar_slot(&ty) {
                        tuple.push(ty);
                        continue;
                    }
                }
            }
            self.error_code(module, arg.span, "E_GENERIC_CLASS_ARGS",
                "an explicit class type argument must be a concrete bool, integer, float or string type");
            return None;
        }
        Some(tuple)
    }

    pub(super) fn check_generic_class_constructor(
        &mut self, key: &str, whole: &Expr, type_args: &[TypeRef], fields: &[(String, Expr)],
    ) -> Type {
        if self.in_global_init || self.async_depth > 0 || !self.generic_params.is_empty() {
            return self.reject_generic_class_use(whole.span,
                "inferred generic classes require a concrete synchronous local context");
        }
        let Some(template) = self.class_specialization.templates.get(key).cloned() else {
            self.error_code(self.current_module, whole.span, "E_GENERIC_CLASS_DECL",
                "generic class inference requires one or two distinct parameters, one readonly field per parameter and at most one direct getter per field");
            return Type::Error;
        };
        if fields.len() != template.fields.len() {
            self.error_code(self.current_module, whole.span, "E_GENERIC_CLASS_INFERENCE",
                "generic class construction requires each declared field exactly once");
            return Type::Error;
        }
        let requested = if type_args.is_empty() {
            None
        } else {
            let Some(tuple) =
                self.explicit_scalar_constructor_tuple(whole.span, type_args, template.fields.len())
            else { return Type::Error };
            Some(tuple)
        };
        let mut inferred = [None, None];
        for (name, value) in fields {
            let Some(field) = template.fields.iter().find(|field| &field.name == name) else {
                self.error_code(self.current_module, value.span, "E_GENERIC_CLASS_INFERENCE",
                    format!("unknown generic class field `{name}`"));
                return Type::Error;
            };
            if inferred[field.ordinal].is_some() {
                self.error_code(self.current_module, value.span, "E_GENERIC_CLASS_INFERENCE",
                    format!("generic class field `{name}` is initialized more than once"));
                return Type::Error;
            }
            let required = requested.as_ref().map(|tuple| &tuple[field.ordinal]);
            // Only a bare integer literal has no independently chosen width.
            // Ordinary literal checking decides the value/range; a written
            // tuple cannot convert a typed binding, expression, or float.
            let literal_context = required.filter(|ty| matches!(ty, Type::Int(_) | Type::UInt(_))
                && bare_integer_literal(value));
            let actual = self.check_expr(value, literal_context);
            if actual.is_error() {
                return Type::Error;
            }
            let concrete = settle_literal(actual.clone());
            if !scalar_slot(&concrete) && !self.is_scalar_class_reference(&concrete) {
                let message = if matches!(concrete, Type::Struct(_)) {
                    "generic class reference field requires a closed scalar-only inferred readonly class instance"
                } else {
                    "generic class field must determine an exact concrete bool, integer, float or string type"
                };
                self.error_code(self.current_module, value.span, "E_GENERIC_CLASS_INFERENCE", message);
                return Type::Error;
            }
            if let Some(required) = required {
                if required != &concrete {
                    self.error_code(self.current_module, value.span, "E_GENERIC_CLASS_ARGS",
                        format!("field `{name}` has independently checked type `{concrete}`, expected explicit type `{required}`"));
                    return Type::Error;
                }
            }
            if actual != concrete && self.coerce(value, actual, &concrete).is_error() {
                return Type::Error;
            }
            inferred[field.ordinal] = Some(concrete);
        }
        // Distinct fields cover all slots once. Preserve existing scalar
        // key bytes; append each argument in declared parameter order.
        let concrete_types: Vec<_> = inferred.into_iter().take(fields.len())
            .map(|ty| ty.expect("verified generic class slot has a named initializer")).collect();
        let def = &self.structs[key];
        let mut name = format!("{PREFIX}{}", def.name);
        for ty in &concrete_types {
            append_instance_argument(&mut name, ty);
        }
        let concrete_key = format!("m{}::{name}", def.module);
        if !self.structs.contains_key(&concrete_key) {
            if self.class_specialization.instances >= CLASS_INSTANCE_LIMIT {
                self.error_code(self.current_module, whole.span, "E_GENERIC_CLASS_BUDGET",
                    format!("checked generic class construction is limited to {CLASS_INSTANCE_LIMIT} distinct instances"));
                return Type::Error;
            }
            self.class_specialization.instances += 1;
            let mut instance = def.clone();
            instance.key = concrete_key.clone();
            instance.type_params.clear();
            instance.is_pub = false;
            for ((_, ty, _), field) in instance.fields.iter_mut().zip(&template.fields) {
                *ty = concrete_types[field.ordinal].clone();
            }
            instance.generic_instance = Some(GenericInstance {
                template: key.to_owned(),
                concrete_types: concrete_types.clone(),
            });
            let module = instance.module;
            self.structs.insert(concrete_key.clone(), instance);
            for field in template.fields {
                let Some(getter) = field.getter else { continue };
                let getter_key = format!("{concrete_key}::{}", getter.name);
                let mut body = getter.body.expect("proven getter");
                let mut next = self.types.len() as crate::ast::ExprId;
                crate::ast::renumber_block(&mut body, &mut next);
                self.types.resize(next as usize, Type::Void);
                self.resolutions.resize(next as usize, Res::None);
                self.functions.insert(getter_key.clone(), FnDef {
                    key: getter_key.clone(),
                    module,
                    name: format!("{name}.{}", getter.name),
                    type_params: Vec::new(),
                    params: Vec::new(),
                    take_params: Default::default(),
                    mutable_params: Default::default(),
                    generic_instance: Some(GenericInstance {
                        template: format!("{key}::{}", getter.name),
                        concrete_types: concrete_types.clone(),
                    }),
                    ret: concrete_types[field.ordinal].clone(),
                    body: Some(body),
                    statements: Default::default(),
                    annotations: Vec::new(),
                    span: getter.span,
                    is_pub: getter.is_pub,
                    is_extern: false,
                    is_async: false,
                    dll: None,
                });
                self.scalar_specialization.pending.push_back(getter_key);
            }
        }
        self.set_res(whole.id, Res::StructCtor { key: concrete_key.clone() });
        Type::Struct(concrete_key)
    }
}

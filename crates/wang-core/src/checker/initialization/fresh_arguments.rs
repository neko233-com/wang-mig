//! One immediate, source-owned interface argument in a cold invocation.
use super::{resolved_global, CheckedProject, Res, StructDef};
use crate::ast::{Expr, ExprKind};
use crate::ir::{ConstructorPlan, FieldPlan};
use crate::Type;

pub(super) fn class_for<'a>(
    project: &'a CheckedProject,
    operand: &Expr,
    interface: &str,
) -> Option<&'a StructDef> {
    if !matches!(project.types.get(operand.id as usize), Some(Type::Struct(key)) if key == interface)
        || !project.interfaces.contains_key(interface)
    {
        return None;
    }

    // ConstructorPlan authenticates the resolved class, not the coerced
    // expression's interface type or the class name written in source.
    let plan = ConstructorPlan::lower(project, operand).ok()?;
    let class = plan.definition;
    if class.is_value
        || !class.type_params.is_empty()
        || class.generic_instance.is_some()
        || !class.annotations.is_empty()
        || !class.implements.iter().any(|key| key == interface)
        || class.fields.iter().any(|(_, _, annotations)| !annotations.is_empty())
    {
        return None;
    }
    for field in plan.initializers() {
        let field = field.ok()?;
        if project.types.get(field.expression.id as usize) != Some(field.ty)
            || !matches!(
                (&field.expression.kind, field.ty),
                (ExprKind::Bool(_), Type::Bool)
                    | (ExprKind::Int(_), Type::Int(_) | Type::UInt(_))
            )
        {
            return None;
        }
    }
    // This proves only the class of one operand. It neither runs the
    // constructor nor grants permission to call this implementation.
    project.structs.get(class.key.as_str())
}


/// One already identified receiver slot behind a direct immutable global.
/// The normal expression scanner still visits the global and every call operand.
pub(super) fn readonly_global_field_class<'a>(
    project: &'a CheckedProject, operand: &Expr, interface: &str,
) -> Option<&'a StructDef> {
    if !matches!(project.resolutions.get(operand.id as usize), Some(Res::None)) {
        return None;
    }
    let FieldPlan::Instance(member) = FieldPlan::lower(project, operand).ok()? else {
        return None;
    };
    let holder = resolved_global(project, member.receiver)?;
    let slot = member.slot()?;
    if holder.mutable || holder.hot
        || !matches!(&holder.ty, Type::Struct(key) if key == &member.definition.key)
        || member.definition.is_value
        || !member.definition.annotations.is_empty()
        || !member.definition.type_params.is_empty()
        || member.definition.generic_instance.is_some()
        || !member.definition.readonly_fields.iter().any(|name| name == member.name)
        || !member.definition.fields[slot.index].2.is_empty()
        || !matches!(slot.ty, Type::Struct(key) if key == interface)
        || project.types.get(operand.id as usize) != Some(slot.ty)
    {
        return None;
    }
    let initializer = ConstructorPlan::lower(project, holder.init.as_ref()?).ok()?;
    if !std::ptr::eq(initializer.definition, member.definition) {
        return None;
    }
    let field = initializer.initializers().nth(slot.index)?.ok()?;
    if field.name != member.name || field.ty != slot.ty {
        return None;
    }
    class_for(project, field.expression, interface)
}


#[cfg(test)]
mod tests {
    use super::*;
    use crate::ir::{Call, CallTarget};

    const SOURCE: &str = include_str!("../../../../../tests/fixtures/ColdReadonlyInterfaceField.wang");

    fn has_exact_field_proof(text: &str) -> bool {
        let later = "let later_src = b\"four\";\nlet later: memview = later_src.View();\n";
        let normalized = text.replacen(later, "", 1)
            .replacen("let direct =", &format!("{later}let direct ="), 1);
        let project = crate::driver::build_sources(
            "main.wang", &[("main.wang".into(), normalized.into())],
        ).unwrap();
        let init = project.globals["m0::direct"].init.as_ref().unwrap();
        let plan = Call::lower(init, &project.resolutions[init.id as usize]).unwrap();
        let CallTarget::InterfaceMethod { interface, method: "sample", receiver } = plan.target else {
            panic!("expected checked interface dispatch");
        };
        readonly_global_field_class(&project, receiver, interface)
            .is_some_and(|class| class.key == "m0::Early")
    }

    #[test]
    fn readonly_global_field_proof_declines_unproved_holder_and_field_origins() {
        assert!(has_exact_field_proof(SOURCE));
        assert!(!has_exact_field_proof(&SOURCE.replacen("let holder =", "var holder =", 1)));
        assert!(!has_exact_field_proof(&SOURCE.replacen("readonly reader:", "reader:", 1)));
        assert!(!has_exact_field_proof(&SOURCE.replacen("let direct = holder.reader",
            "let alias = holder;\nlet direct = alias.reader", 1)));
        assert!(!has_exact_field_proof(&SOURCE.replacen(
            "let holder = new Holder { spare: new Deferred { bias: 50 }, reader: new Early { bias: 10 } };",
            "fn build_holder()->Holder { return new Holder { spare: new Deferred { bias: 50 }, reader: new Early { bias: 10 } }; }\nlet holder = build_holder();",
            1,
        )));
    }
}

//! Evaluate the taken result of one checked, exhaustive Boolean selection.
//! This is a cold-prefix fact, not an executor or a new effect permission.

use crate::ir::{MatchPlan, PatternPlan};

use super::{Expr, ExprKind, Frame, Proof, Type, Unproven, Value, Walker};

impl<'a> Walker<'a, '_> {
    pub(super) fn boolean_match(
        &mut self,
        expr: &'a Expr,
        result_type: &Type,
        frame: &Frame<'a>,
    ) -> Proof<'a, Value<'a>> {
        let project = self.project;
        let plan = MatchPlan::checked(expr, &project.resolutions).ok_or(Unproven)?;
        if project.types.get(plan.subject.id as usize) != Some(&Type::Bool) {
            return Err(Unproven);
        }
        let mut arms = plan.arms();
        let first = arms.next().ok_or(Unproven)?;
        let second = arms.next().ok_or(Unproven)?;
        if arms.next().is_some()
            || first.guard.is_some()
            || second.guard.is_some()
            || [first.result, second.result]
                .iter()
                .any(|arm| project.types.get(arm.id as usize) != Some(result_type))
        {
            return Err(Unproven);
        }
        let literal = |pattern: PatternPlan<'_>| {
            let PatternPlan::Constant(test) = pattern else {
                return None;
            };
            match (&test.kind, project.types.get(test.id as usize)) {
                (ExprKind::Bool(value), Some(Type::Bool)) => Some(*value),
                _ => None,
            }
        };
        let first_truth = literal(first.pattern).ok_or(Unproven)?;
        if !matches!(second.pattern, PatternPlan::Any)
            && literal(second.pattern) != Some(!first_truth)
        {
            return Err(Unproven);
        }

        // Establish the complete match shape first. Then use the original
        // walker for real operand order, effect limits, and staged writes.
        // An unproved subject or chosen arm leaves no newly committed facts.
        let Value::Bool(actual) = self.expr(plan.subject, frame)? else {
            return Err(Unproven);
        };
        let taken = if actual == first_truth { first } else { second };
        let value = self.expr(taken.result, frame)?;
        value.fits(result_type).then_some(value).ok_or(Unproven)
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Prefix, Value};
    use crate::checker::CheckedProject;
    use crate::driver::build_sources;

    const SOURCE: &str = include_str!("../../../../../../tests/fixtures/ColdRootBooleanMatch.wang");

    fn checked(source: &str) -> std::sync::Arc<CheckedProject> {
        build_sources("main.wang", &[("main.wang".into(), source.into())])
            .expect("ordinary Wang source passes normal checking")
    }

    #[test]
    fn cold_root_boolean_match_commits_only_the_taken_arm_after_one_subject_call() {
        for source in [
            SOURCE.to_string(),
            SOURCE.replacen("_ => select_fallback()", "false => select_fallback()", 1),
        ] {
            let project = checked(&source);
            let ranks = project
                .globals_in_initialization_order()
                .enumerate()
                .map(|(rank, slot)| (slot.key.as_str(), rank))
                .collect();
            let mut prefix = Prefix::new(&project, &ranks);
            for (rank, slot) in project.globals_in_initialization_order().enumerate() {
                assert!(prefix.advance(slot, rank).is_none());
                assert!(prefix.closed, "unproved cold root {}", slot.key);
                if slot.name == "picked" {
                    let standby = format!("m{}::standby", project.entry);
                    let original = format!("m{}::Premium", project.entry);
                    assert!(matches!(prefix.committed.get(standby.as_str()), Some(Value::Class(actual)) if actual.key == original));
                }
            }
            let module = project.entry;
            for (slot, class) in [
                ("active", "Premium"),
                ("picked", "Premium"),
                ("fallback", "Standard"),
                ("standby", "Standard"),
            ] {
                let key = format!("m{module}::{slot}");
                let expected = format!("m{module}::{class}");
                assert!(matches!(prefix.committed.get(key.as_str()), Some(Value::Class(actual)) if actual.key == expected));
            }
            for slot in ["charge", "untouched", "fallback_charge", "live_charge"] {
                let key = format!("m{module}::{slot}");
                assert!(matches!(prefix.committed.get(key.as_str()), Some(Value::Integer)));
            }
            let publish = format!("m{module}::publish_premium");
            assert_eq!(prefix.visits, [(publish.clone(), true), (publish, false)]);
        }
    }

    #[test]
    fn cold_root_boolean_match_keeps_unsupported_shapes_and_unproved_effects_uncommitted() {
        let undecided = SOURCE.replacen("return enabled;", "return enabled == true;", 1);
        let guarded = SOURCE.replacen("true => active", "true if (enabled) => active", 1);
        let fallback = "let fallback: Reader = choose_reader(false);\n";
        for (source, subject_visits) in [(guarded, 0), (undecided, 1)] {
            // The strict global initializer check runs after these shape
            // controls; keep later globals ready so it does not mask the
            // uncommitted-prefix behavior under test.
            let source = source.replacen(fallback, "", 1)
                .replacen("let charge =", &format!("{fallback}let charge ="), 1);
            let project = checked(&source);
            let ranks = project
                .globals_in_initialization_order()
                .enumerate()
                .map(|(rank, slot)| (slot.key.as_str(), rank))
                .collect();
            let mut prefix = Prefix::new(&project, &ranks);
            for (rank, slot) in project.globals_in_initialization_order().enumerate() {
                assert!(prefix.advance(slot, rank).is_none());
                if slot.name == "picked" {
                    assert!(!prefix.closed);
                    assert!(!prefix.committed.contains_key(slot.key.as_str()));
                    break;
                }
            }
            let module = project.entry;
            let active = format!("m{module}::active");
            let original = format!("m{module}::Standard");
            assert!(matches!(prefix.committed.get(active.as_str()), Some(Value::Class(actual)) if actual.key == original));
            assert_eq!(prefix.visits.len(), subject_visits);
        }
    }
}

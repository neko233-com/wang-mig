//! A complete Boolean value selection can supply one local receiver fact.
use crate::ast::{Expr, ExprKind};
use crate::ir::{MatchPlan, PatternPlan};
use crate::Type;

use super::super::{checked_bool, fresh_arguments, CheckedProject};
use super::Candidates;
use std::collections::BTreeSet;

pub(super) fn candidates<'a>(project: &'a CheckedProject, expr: &'a Expr) -> Option<Candidates<'a>> {
    let Type::Struct(interface) = project.types.get(expr.id as usize)? else {
        return None;
    };
    if !project.interfaces.contains_key(interface) {
        return None;
    }
    let plan = MatchPlan::checked(expr, &project.resolutions)?;
    if project.types.get(plan.subject.id as usize) != Some(&Type::Bool) {
        return None;
    }
    // This proof is only a finite nominal fact, not a general expression
    // evaluator. Check a fixed prefix limit even when paths resolve early.
    const MAX_ARMS: usize = 16;
    if plan.arms().take(MAX_ARMS + 1).count() > MAX_ARMS {
        return None;
    }
    let known = checked_bool(project, plan.subject);
    let mut remaining = [known != Some(true), known != Some(false)];
    let mut classes = BTreeSet::new();
    for arm in plan.arms() {
        let matches = match arm.pattern {
            PatternPlan::Any => [true, true],
            PatternPlan::Constant(test) => {
                match (&test.kind, project.types.get(test.id as usize)) {
                    (ExprKind::Bool(value), Some(Type::Bool)) => [!*value, *value],
                    _ => return None,
                }
            }
            _ => return None,
        };
        let guard = match arm.guard {
            Some(guard) if project.types.get(guard.id as usize) == Some(&Type::Bool) => checked_bool(project, guard),
            Some(_) => return None,
            None => Some(true),
        };
        if guard == Some(false) || !(0..2).any(|value| matches[value] && remaining[value]) {
            continue;
        }

        // ConstructorPlan recovers the exact qualified class of every
        // return that can reach this binding, not just the first matching arm.
        let class = fresh_arguments::class_for(project, arm.result, interface)?;
        classes.insert(class.key.as_str());
        if guard == Some(true) {
            for (path, selected) in remaining.iter_mut().zip(matches) {
                if selected {
                    *path = false;
                }
            }
        }
        // An unknown guard may select this arm or fall through. Consuming
        // its subject paths here would omit later implementations.
    }
    (!classes.is_empty() && !remaining.into_iter().any(|path| path))
        .then_some(Candidates::Closed(classes))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ir::{executable_body, Statement};

    const SOURCE: &str =
        include_str!("../../../../../../tests/fixtures/ColdBoolMatchInterface.wang");

    fn proven(source: &str) -> bool {
        let Ok(project) = crate::driver::build_sources("main.wang", &[("main.wang".into(), source.into())])
        else { return false; };
        let worker = &project.functions["m0::select_reader"];
        let body = executable_body(&project, worker).unwrap().unwrap();
        let Statement::Bind { init, .. } = &body.instructions[0].op else {
            panic!("fixture begins with receiver binding")
        };
        candidates(&project, init).is_some()
    }

    #[test]
    fn cold_bool_match_receiver_proof_requires_direct_reachable_arms_and_exact_patterns() {
        assert!(proven(SOURCE));
        let indirect = SOURCE.replacen("new Alternate { bias: 20 }", "indirect()", 1)
            + "\nfn indirect() -> Reader { return new Alternate { bias: 20 }; }\n";
        assert!(!proven(&indirect));
        let known = indirect.replacen("match (prefer)", "match (!false)", 1);
        assert!(proven(&known));
        let guarded = SOURCE.replacen("true =>", "true if (prefer) =>", 1)
            .replacen("false =>", "_ =>", 1);
        assert!(proven(&guarded));

        let guards = |count: usize| {
            let extra = "true if (prefer) => new Early { bias: 10 }, ".repeat(count);
            SOURCE.replacen("true =>", &format!("{extra}true =>"), 1)
        };
        assert!(proven(&guards(14)), "16 exact checked arms are bounded");
        assert!(!proven(&guards(15)), "17 arms keep the prior fallback path");
    }
}

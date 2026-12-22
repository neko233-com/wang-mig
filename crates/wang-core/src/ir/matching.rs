//! Branch decisions shared by match execution and native reachability.
use crate::ast::{Expr, ExprKind, MatchArm, MatchPattern};
use crate::checker::Res;
use crate::types::{InlineVariant, Type};

use super::PayloadCase;

#[cfg(test)]
mod exact_bool_tests;

pub struct MatchPlan<'a> {
    pub subject: &'a Expr,
    arms: &'a [MatchArm],
    resolutions: Option<&'a [Res]>,
    // Only the checked exact-scalar view may replace a proven final Bool
    // literal or closed-enum variant with an unconditional edge. Raw match
    // plans never set this.
    exact_bool_tail: bool,
    exact_enum_tail: bool,
}

#[derive(Clone, Copy)]
pub struct MatchArmPlan<'a> {
    pub pattern: PatternPlan<'a>,
    pub guard: Option<&'a Expr>,
    pub result: &'a Expr,
}

#[derive(Clone, Copy)]
pub enum PatternPlan<'a> {
    Any,
    InlineSum(InlineVariant, Option<&'a str>),
    PayloadCase(&'a PayloadCase, Option<&'a str>),
    Constant(&'a Expr),
    Sequence(SequencePlan<'a>),
}

#[derive(Clone, Copy)]
pub struct SequencePlan<'a> {
    items: &'a [MatchPattern],
    rest: Option<usize>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PatternLength {
    Exactly(usize),
    AtLeast(usize),
}

impl PatternLength {
    pub fn accepts(self, length: usize) -> bool {
        match self {
            Self::Exactly(count) => length == count,
            Self::AtLeast(count) => length >= count,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PatternIndex {
    FromStart(usize),
    /// One-based distance from the end, e.g. FromEnd(1) is the last item.
    FromEnd(usize),
}

impl PatternIndex {
    pub fn resolve(self, length: usize) -> Option<usize> {
        let index = match self {
            Self::FromStart(index) => index,
            Self::FromEnd(offset) => length.checked_sub(offset)?,
        };
        (index < length).then_some(index)
    }
}

impl<'a> MatchPlan<'a> {
    pub fn lower(expr: &'a Expr) -> Option<Self> {
        let ExprKind::Match { subject, arms } = &expr.kind else {
            return None;
        };
        Some(Self { subject, arms, resolutions: None, exact_bool_tail: false, exact_enum_tail: false })
    }

    pub fn checked(expr: &'a Expr, resolutions: &'a [Res]) -> Option<Self> {
        let mut plan = Self::lower(expr)?;
        plan.resolutions = Some(resolutions);
        Some(plan)
    }

    /// Select a scalar result without emitting known-unreachable arms.
    /// Only inert, checked Bool literals can make an evaluated decision.
    pub(crate) fn literal_bool_arm(
        &self, types: &[Type], resolutions: &[Res], result: &Type,
    ) -> Option<&'a Expr> {
        if self.exact_bool_tail || self.arms.len() > 16
            || !matches!(result, Type::Bool | Type::Int(_) | Type::UInt(_))
        {
            return None;
        }
        let inert_bool = |expr: &Expr| {
            let id = expr.id as usize;
            match (&expr.kind, types.get(id), resolutions.get(id)) {
                (ExprKind::Bool(value), Some(Type::Bool), Some(Res::None)) => Some(*value),
                _ => None,
            }
        };
        let subject = inert_bool(self.subject)?;
        for arm in self.arms() {
            let matches = match arm.pattern {
                PatternPlan::Any => true,
                PatternPlan::Constant(expr) => inert_bool(expr)? == subject,
                _ => return None,
            };
            if !matches {
                continue; // the guard would not run
            }
            if let Some(guard) = arm.guard {
                if !inert_bool(guard)? {
                    continue;
                }
            }
            // Require the result's own checked type, not only equal
            // representation. No conversion or nominal erasure is inferred.
            return (types.get(arm.result.id as usize) == Some(result)).then_some(arm.result);
        }
        None
    }

    /// A borrowed ordered match with only exact non-owning scalar operands.
    /// Keep a final unguarded wildcard, or prove the final Bool literal is
    /// the only subject left after an earlier unguarded complementary literal.
    pub(crate) fn exact_scalar(mut self, types: &[Type], result: &Type) -> Option<Self> {
        fn scalar(ty: &Type) -> bool {
            matches!(ty, Type::Bool | Type::Int(_) | Type::UInt(_) | Type::Enum(_))
        }
        let subject = types.get(self.subject.id as usize)?;
        if !scalar(subject) || !scalar(result) || self.arms.is_empty() {
            return None;
        }

        // Always derive the proof from the written arms, never from a
        // previously specialized view of this plan.
        self.exact_bool_tail = false;
        self.exact_enum_tail = false;
        let enum_subject = matches!(subject, Type::Enum(_));
        let mut covered = [false; 2];
        let mut exact_bool_tail = false;
        let mut exact_enum_tail = false;
        for (index, arm) in self.arms().enumerate() {
            let literal = match arm.pattern {
                PatternPlan::Any => None,
                PatternPlan::Constant(value) if types.get(value.id as usize) == Some(subject) => {
                    match &value.kind {
                        ExprKind::Bool(value) if subject == &Type::Bool => Some(*value),
                        _ => None,
                    }
                }
                _ => return None,
            };
            if arm.guard.is_some_and(|guard| types.get(guard.id as usize) != Some(&Type::Bool))
                || types.get(arm.result.id as usize) != Some(result)
            {
                return None;
            }

            if index + 1 == self.arms.len() {
                if !arm.is_fallback() {
                    if enum_subject {
                        // Closed-set exhaustive enum matches are proven by the
                        // checker; the final variant is the residual arm.
                        if arm.guard.is_some()
                            || !matches!(arm.pattern, PatternPlan::Constant(_))
                        {
                            return None;
                        }
                        exact_enum_tail = true;
                    } else {
                        let tail = literal?;
                        if arm.guard.is_some() || covered[usize::from(tail)] || !covered[usize::from(!tail)] {
                            return None;
                        }
                        exact_bool_tail = true;
                    }
                }
            } else if arm.is_fallback() {
                return None;
            } else if arm.guard.is_none() {
                if let Some(value) = literal {
                    covered[usize::from(value)] = true;
                }
            }
        }
        self.exact_bool_tail = exact_bool_tail;
        self.exact_enum_tail = exact_enum_tail;
        Some(self)
    }

    pub fn arms(&self) -> impl Iterator<Item = MatchArmPlan<'a>> {
        let resolutions = self.resolutions;
        let proven_tail = (self.exact_bool_tail || self.exact_enum_tail)
            .then(|| self.arms.len() - 1);
        self.arms.iter().enumerate().map(move |(index, arm)| MatchArmPlan {
            pattern: if proven_tail == Some(index) {
                PatternPlan::Any
            } else {
                PatternPlan::lower(&arm.pattern, resolutions)
            },
            guard: arm.guard.as_ref(),
            result: &arm.result,
        })
    }
}

impl MatchArmPlan<'_> {
    pub fn is_fallback(self) -> bool {
        matches!(self.pattern, PatternPlan::Any) && self.guard.is_none()
    }
}

impl<'a> PatternPlan<'a> {
    fn lower(pattern: &'a MatchPattern, resolutions: Option<&'a [Res]>) -> Self {
        match pattern {
            MatchPattern::Any => Self::Any,
            MatchPattern::InlineSum { variant, binding } => Self::InlineSum(*variant, binding.as_ref().map(|(name, _)| name.as_str())),
            MatchPattern::Constant(value) => {
                match resolutions.and_then(|r| r.get(value.id as usize)) {
                    Some(Res::PayloadPattern { case, binding }) => {
                        Self::PayloadCase(case, binding.as_ref().map(|(name, _)| name.as_str()))
                    }
                    _ => Self::Constant(value),
                }
            }
            MatchPattern::Sequence { items, rest } => Self::Sequence(SequencePlan {
                items,
                rest: *rest,
            }),
        }
    }

    pub fn visit_constants(self, visit: &mut impl FnMut(&Expr)) {
        match self {
            Self::Any | Self::InlineSum(..) | Self::PayloadCase(..) => {}
            Self::Constant(value) => visit(value),
            Self::Sequence(sequence) => {
                for (_, pattern) in sequence.parts() {
                    pattern.visit_constants(visit);
                }
            }
        }
    }
}

impl<'a> SequencePlan<'a> {
    pub fn length(self) -> PatternLength {
        match self.rest {
            None => PatternLength::Exactly(self.items.len()),
            Some(_) => PatternLength::AtLeast(self.items.len()),
        }
    }

    /// Callers must first pass the length guard. Wildcards never read a slot.
    pub fn parts(self) -> impl Iterator<Item = (PatternIndex, PatternPlan<'a>)> {
        let count = self.items.len();
        let split = self.rest.unwrap_or(count);
        self.items.iter().enumerate().filter_map(move |(i, part)| {
            let plan = PatternPlan::lower(part, None);
            if matches!(plan, PatternPlan::Any) {
                return None;
            }
            let index = if i < split {
                PatternIndex::FromStart(i)
            } else {
                PatternIndex::FromEnd(count - i)
            };
            Some((index, plan))
        })
    }
}

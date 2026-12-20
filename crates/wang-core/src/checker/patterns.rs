//! Coverage is computed from resolved constants, never from spelling.
//! A guard may fail, so a guarded arm does not add coverage.
use super::*;

#[derive(PartialEq)]
enum Key {
    Any,
    Bool(bool),
    InlineSum(InlineVariant),
    Payload(u8),
    Int(i64),
    WideInt(u64),
    Enum(i64),
    Text(String),
    Sequence(Vec<Key>, Option<usize>),
    Invalid,
}

const MAX_EMPTY_OPTION_DEPTH: usize = 16;
const MAX_EMPTY_OPTION_SITES: usize = 64;

enum EmptyOptionSite {
    Constructor(ExprId),
    Match(ExprId),
}

impl Key {
    fn covers(&self, other: &Key) -> bool {
        if matches!(self, Self::Any) { return true; }
        let (Self::Sequence(a, ar), Self::Sequence(b, br)) = (self, other) else {
            return self == other && !matches!(self, Self::Invalid);
        };
        if ar.is_none() {
            return br.is_none() && a.len() == b.len()
                && a.iter().zip(b).all(|(x, y)| x.covers(y));
        }
        if b.len() < a.len() { return false; }
        let prefix = ar.unwrap();
        let suffix = a.len() - prefix;
        if let Some(split) = *br {
            if split < prefix || b.len() - split < suffix { return false; }
        }
        a[..prefix].iter().zip(b).all(|(x, y)| x.covers(y))
            && a[prefix..].iter().zip(&b[b.len() - suffix..]).all(|(x, y)| x.covers(y))
    }
}

// Lengths covered for every possible element value. Keep the contiguous
// upper interval folded even when its exact predecessors arrive out of order.
// This also lets us reject a redundant nonempty arm before [] has appeared.
#[derive(Default)]
struct SequenceCoverage {
    exact: std::collections::HashSet<usize>,
    tail: Option<usize>,
    bool_heads: [bool; 2],
}

impl SequenceCoverage {
    fn covers(&self, key: &Key) -> bool {
        let Key::Sequence(items, rest) = key else { return false };
        self.tail.is_some_and(|start| items.len() >= start)
            || (rest.is_none() && self.exact.contains(&items.len()))
    }

    // Only called for unguarded, non-redundant rows. A constrained suffix
    // never establishes a Boolean head, even if the shortest row is length 1.
    fn record(&mut self, key: &Key, ty: &Type) {
        let Key::Sequence(items, rest) = key else { return };
        if items.iter().all(|item| matches!(item, Key::Any)) {
            if rest.is_some() {
                self.tail = Some(items.len().min(self.tail.unwrap_or(usize::MAX)));
            } else {
                self.exact.insert(items.len());
            }
        } else if *rest == Some(1) && matches!(ty,
            Type::Array(t) | Type::List(t) | Type::ReadOnlyList(t) if t.as_ref() == &Type::Bool
        ) {
            if let [Key::Bool(head)] = items.as_slice() {
                self.bool_heads[usize::from(*head)] = true;
                if self.bool_heads == [true, true] {
                    self.tail = Some(1);
                }
            }
        }
        if let Some(mut start) = self.tail {
            while start > 0 && self.exact.remove(&(start - 1)) {
                start -= 1;
            }
            self.tail = Some(start);
        }
    }
}

impl Checker {
    fn pattern_key(&mut self, pattern: &MatchPattern, ty: &Type, span: Span) -> Key {
        let module = self.current_module;
        match pattern {
            MatchPattern::Any => Key::Any,
            MatchPattern::InlineSum { variant, .. } => {
                let family_ok = ty.direct_inline_sum().map(InlineSum::family) == Some(variant.family())
                    || (variant.family() == InlineFamily::Option && ty.rc_option_handle().is_some());
                if !family_ok {
                    self.error_code(module, span, "E_MATCH_PATTERN",
                        format!("{} pattern requires a matching inline sum family, found {ty}", variant.pattern_name()));
                    return Key::Invalid;
                }
                Key::InlineSum(*variant)
            }
            MatchPattern::Sequence { items, rest } => {
                let elem = match ty {
                    Type::Array(t) | Type::List(t) | Type::ReadOnlyList(t) => t.as_ref(),
                    _ => {
                        self.error_code(module, span, "E_MATCH_PATTERN",
                            format!("list pattern requires an array or list, found `{ty}`"));
                        return Key::Invalid;
                    }
                };
                let keys = items.iter().map(|p| self.pattern_key(p, elem, span)).collect();
                Key::Sequence(keys, *rest)
            }
            MatchPattern::Constant(e) => {
                if let Type::PayloadEnum(key) = ty {
                    return self.payload_pattern(e, key);
                }
                let expected = matches!(e.kind, ExprKind::WideInt(_)).then_some(ty);
                let actual = self.check_expr(e, expected);
                if actual.is_error() { return Key::Invalid; }
                let key = match &e.kind {
                    ExprKind::Bool(b) if *ty == Type::Bool => Key::Bool(*b),
                    ExprKind::Int(n) if ty.is_int() => Key::Int(*n),
                    ExprKind::WideInt(n) => Key::WideInt(*n),
                    ExprKind::Str(parts) if *ty == Type::Str => {
                        let mut text = String::new();
                        for part in parts {
                            let StrSeg::Text(s) = part else {
                                self.error_code(module, e.span, "E_MATCH_PATTERN",
                                    "a string pattern cannot contain interpolation");
                                return Key::Invalid;
                            };
                            text.push_str(s);
                        }
                        Key::Text(text)
                    }
                    ExprKind::Field { .. } if matches!(ty, Type::Enum(_)) => {
                        match self.resolutions.get(e.id as usize) {
                            Some(Res::EnumVariant { value, .. }) => Key::Enum(*value),
                            _ => Key::Invalid,
                        }
                    }
                    _ => Key::Invalid,
                };
                if matches!(key, Key::Invalid) {
                    self.error_code(module, e.span, "E_MATCH_PATTERN",
                        format!("expected a constant pattern for `{ty}`; use a guard for runtime conditions"));
                } else if self.coerce(e, actual, ty).is_error() {
                    return Key::Invalid;
                }
                key
            }
        }
    }

    fn payload_pattern(&mut self, expression: &Expr, key: &str) -> Key {
        let candidate = match &expression.kind {
            ExprKind::Call { callee, args } => match self.resolve_payload_case(callee) {
                Some(Ok(case)) => Some((case, args)),
                Some(Err(())) => return Key::Invalid,
                None => None,
            },
            _ => None,
        };
        let proof = (|| {
            let (case, args) = candidate?;
            if case.enum_key() != key { return None; }
            let binding = match (case.lane().ty().is_some(), args.as_slice()) {
                (false, []) => None,
                (true, [arg]) => {
                    let ExprKind::Ident(name) = &arg.kind else { return None };
                    (name != "_").then(|| (name.clone(), arg.span))
                }
                _ => return None,
            };
            Some((case, binding))
        })();
        let Some((case, binding)) = proof else {
            self.error_code(self.current_module, expression.span, "E_PAYLOAD_ENUM_PATTERN",
                "use a case of this exact enum with () or one payload binding (_ ignores it)");
            return Key::Invalid;
        };
        let ordinal = case.ordinal();
        self.set_res(expression.id, Res::PayloadPattern { case, binding });
        Key::Payload(ordinal)
    }

    fn missing_patterns(&self, ty: &Type, covered: &[Key], lengths: &SequenceCoverage) -> Vec<String> {
        if covered.contains(&Key::Any) { return Vec::new(); }
        match ty {
            Type::Bool => [false, true].into_iter()
                .filter(|v| !covered.contains(&Key::Bool(*v))).map(|v| v.to_string()).collect(),
            Type::InlineSum(layout) => layout.family().variants().into_iter()
                .filter(|variant| !covered.contains(&Key::InlineSum(*variant)))
                .map(|variant| variant.pattern_name().into()).collect(),
            Type::RcOption(_) => InlineFamily::Option.variants().into_iter()
                .filter(|variant| !covered.contains(&Key::InlineSum(*variant)))
                .map(|variant| variant.pattern_name().into()).collect(),
            Type::PayloadEnum(key) => {
                let def = &self.enums[key];
                def.variants.iter().enumerate()
                    .filter(|(ordinal, _)| !covered.contains(&Key::Payload(*ordinal as u8)))
                    .map(|(_, v)| format!("{}.{}", def.name, v.name)).collect()
            }
            Type::Enum(key) => {
                let def = &self.enums[key];
                def.variants.iter().filter(|v| !covered.contains(&Key::Enum(v.value)))
                    .map(|v| format!("{}.{}", def.name, v.name)).collect()
            }
            Type::Array(_) | Type::List(_) | Type::ReadOnlyList(_) if lengths.tail == Some(0) => Vec::new(),
            _ => vec!["_".into()],
        }
    }

    pub(super) fn check_match(
        &mut self, subject: &Expr, arms: &[MatchArm], expected: Option<&Type>, span: Span,
    ) -> Type {
        let module = self.current_module;
        let diagnostics_before = self.diagnostics.len();
        let ty = settle_literal(self.check_expr(subject, None));
        if ty == Type::Void {
            self.error_code(module, subject.span, "E_MATCH_PATTERN", "cannot match a void expression");
        }
        let finite = match &ty {
            Type::Bool | Type::InlineSum(_) | Type::RcOption(_) => Some(2),
            Type::Enum(key) | Type::PayloadEnum(key) => self.enums.get(key).map(|e| e.variants.len()),
            _ => None,
        };
        let mut covered: Vec<Key> = Vec::new();
        let mut lengths = SequenceCoverage::default();
        let mut complete = false;
        let mut results = Vec::new();
        for arm in arms {
            let key = self.pattern_key(&arm.pattern, &ty, arm.span);
            let redundant = complete || lengths.covers(&key)
                || covered.iter().any(|prior| prior.covers(&key));
            if redundant {
                self.error_code(module, arm.span, "E_MATCH_UNREACHABLE",
                    "unreachable match arm: earlier unguarded patterns already cover it");
            }
            let mut payload_scope = false;
            if let MatchPattern::InlineSum { variant, binding: Some((name, at)) } = &arm.pattern {
                let payload = ty
                    .direct_inline_sum()
                    .filter(|sum| sum.family() == variant.family())
                    .and_then(|layout| layout.payload_type(*variant))
                    .or_else(|| {
                        (variant.family() == InlineFamily::Option && *variant == InlineVariant::Some)
                            .then(|| ty.rc_option_handle().cloned())
                            .flatten()
                    });
                if self.lookup_local(name).is_some() {
                    let code = match variant.family() {
                        InlineFamily::Option => "E_OPTION_PATTERN_SHADOW",
                        InlineFamily::Result => "E_RESULT_PATTERN_SHADOW",
                    };
                    self.error_code(module, *at, code,
                        format!("{} pattern binding `{name}` cannot shadow a visible local or parameter", variant.pattern_name()));
                } else if let Some(payload) = payload {
                    self.scopes.push(HashMap::new());
                    self.declare(name, payload, false, *at);
                    payload_scope = true;
                }
            }
            if let MatchPattern::Constant(value) = &arm.pattern {
                if let Some(Res::PayloadPattern { case, binding: Some((name, at)) }) =
                    self.resolutions.get(value.id as usize).cloned()
                {
                    if self.lookup_local(&name).is_some() {
                        self.error_code(module, at, "E_PAYLOAD_ENUM_PATTERN",
                            format!("payload binding {name} cannot shadow a visible local or parameter"));
                    } else if let Some(payload) = case.lane().ty() {
                        self.scopes.push(HashMap::new());
                        self.declare(&name, payload, false, at);
                        payload_scope = true;
                    }
                }
            }
            if let Some(guard) = &arm.guard {
                self.check_expr(guard, Some(&Type::Bool));
            } else if !redundant && !matches!(key, Key::Invalid) {
                lengths.record(&key, &ty);
                complete = matches!(key, Key::Any);
                covered.push(key);
                // Only distinct unguarded constants count. Avoid formatting
                // the list of missing variant names on every single arm.
                complete |= finite == Some(covered.len())
                    || lengths.tail == Some(0);
            }
            let result = self.check_expr(&arm.result, expected);
            if payload_scope { self.scopes.pop(); }
            if result == Type::Void {
                self.error_code(module, arm.result.span, "E_MATCH_RESULT", "a match arm must produce a value");
            }
            results.push(result);
        }
        let missing = self.missing_patterns(&ty, &covered, &lengths);
        if !ty.is_error() && (!missing.is_empty() || arms.is_empty()) {
            self.error_code(module, span, "E_MATCH_MISSING",
                format!("non-exhaustive match; missing: {}", missing.join(", ")));
        }
        if let Some(ty) = expected { return ty.clone(); }
        if !crate::source::has_errors(&self.diagnostics[diagnostics_before..]) {
            self.contextualize_match_none(arms, &mut results);
        }
        // Choose a common assignable type, preserving untyped literals until
        // all branches have been seen (e.g. 0 and an int64 variable).
        let mut result = Type::Error;
        for ty in &results {
            if ty.is_error() { continue; }
            if result.is_error() || self.assignable_to(&result, ty) {
                result = ty.clone();
            } else if !self.assignable_to(ty, &result) {
                let a = settle_literal(result.clone());
                let b = settle_literal(ty.clone());
                if self.assignable_to(&a, &b) { result = b; }
                else if self.assignable_to(&b, &a) { result = a; }
            }
        }
        let result = settle_literal(result);
        for (arm, actual) in arms.iter().zip(results) {
            self.coerce(&arm.result, actual, &result);
        }
        result
    }

    fn empty_option_sites(
        &self, expr: &Expr, default: &Type, depth: usize, remaining: &mut usize,
        sites: &mut Vec<EmptyOptionSite>,
    ) -> Option<()> {
        if depth >= MAX_EMPTY_OPTION_DEPTH || self.types.get(expr.id as usize) != Some(default) {
            return None;
        }
        *remaining = remaining.checked_sub(1)?;
        let resolution = self.resolutions.get(expr.id as usize)?;
        match (&expr.kind, resolution) {
            (ExprKind::Call { args, .. }, Res::InlineSum { variant: InlineVariant::None, layout })
                if args.is_empty() && &layout.ty() == default =>
            {
                sites.push(EmptyOptionSite::Constructor(expr.id));
            }
            (ExprKind::Match { arms, .. }, Res::None) if !arms.is_empty() => {
                // This is a proof about result expressions, not reachability:
                // every written result must still be an intrinsic empty value.
                for arm in arms {
                    self.empty_option_sites(&arm.result, default, depth + 1, remaining, sites)?;
                }
                sites.push(EmptyOptionSite::Match(expr.id));
            }
            _ => return None,
        }
        Some(())
    }

    fn contextualize_match_none(&mut self, arms: &[MatchArm], results: &mut [Type]) {
        let default = InlineFamily::Option.default_layout();
        let default_ty = default.ty();
        let mut bare = Vec::new();
        let mut agreed = None;
        for (index, (arm, result)) in arms.iter().zip(results.iter()).enumerate() {
            let Some(layout @ InlineSum::Option(_)) = result.direct_inline_sum() else { return };
            let mut sites = Vec::new();
            let mut remaining = MAX_EMPTY_OPTION_SITES;
            if layout == default && self.empty_option_sites(
                &arm.result, &default_ty, 0, &mut remaining, &mut sites,
            ).is_some() {
                bare.push((index, sites));
            } else if agreed.is_some_and(|prior| prior != layout) {
                return;
            } else {
                agreed = Some(layout);
            }
        }
        let Some(layout) = agreed.filter(|layout| *layout != default) else { return };
        // Commit only after every concrete sibling agrees. Internal match
        // nodes change their checked result type; only authentic None leaves
        // change their resolution. Subjects, guards and patterns stay checked.
        let ty = layout.ty();
        for (index, sites) in bare {
            results[index] = ty.clone();
            for site in sites {
                match site {
                    EmptyOptionSite::Constructor(id) => {
                        self.set_type(id, ty.clone());
                        self.set_res(id, Res::InlineSum { variant: InlineVariant::None, layout });
                    }
                    EmptyOptionSite::Match(id) => self.set_type(id, ty.clone()),
                }
            }
        }
    }
}

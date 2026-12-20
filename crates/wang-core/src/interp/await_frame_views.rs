//! Guard only a checked ordinary Join frame. No heap/global walk or payload copy.
use super::{CallerAwaitRoots, RuntimeError, Span};
use crate::value::{LocalRcOption, Value};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

const MAX_ROOTS: usize = 256;
const MAX_NODES: usize = 256;
const MAX_EDGES: usize = 4096;
const MAX_DEPTH: usize = 64;
const BUSY: Failure = Failure::Unproved("local storage is already mutably borrowed");

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Failure {
    View,
    Unproved(&'static str),
}

impl Failure {
    pub(super) fn diagnostic(self, module: usize, span: Span) -> RuntimeError {
        match self {
            Self::View => RuntimeError::new(module, span,
                "a raw memview is reachable from the ordinary await frame; use an independent byte copy")
                .with_code("E_VIEW_ASYNC"),
            Self::Unproved(reason) => RuntimeError::new(module, span,
                format!("cannot prove the ordinary await frame contains no raw view: {reason}"))
                .with_code("E_VIEW_ASYNC_UNPROVEN"),
        }
    }
}

fn leaf(value: &Value) -> bool {
    // Shared contains no VM references; do not take its lock. Bytes owns the
    // allocation; it does not point back to its views. Fn has no captures.
    matches!(value,
        Value::Void | Value::Bool(_) | Value::Int(_) | Value::UInt(_) | Value::Float(_)
        | Value::Int32x4(_) | Value::Float32x4(_) | Value::Str(_) | Value::Json(_)
        | Value::Bytes(_) | Value::Fn(_) | Value::Record(_) | Value::OwnedRecord(_)
        | Value::InlineSum(_) | Value::OwnedResult(_) | Value::PayloadEnum(_, _) | Value::Arc(_)
        | Value::WeakArc(_) | Value::RcFromArc(_) | Value::CancellationToken(_)
        | Value::LocalRcOption(LocalRcOption::None | LocalRcOption::Shared(_))
    )
}

fn simple(value: &Value) -> bool {
    if leaf(value) {
        return true;
    }
    // Inline proof for normal Task handles and small scalar class values.
    // Even there, inspect the actual fields rather than trusting a name.
    matches!(value, Value::Obj(cell) if cell.try_borrow().ok().is_some_and(|obj|
        obj.fields.len() <= 4 && obj.fields.iter().all(|(_, value)| leaf(value))))
}

/// An actual strict-operator operand held by its evaluator stack frame. The
/// links are borrowed and never become VM state or a second owner of a Value.
pub(super) struct PendingAwaitValue<'a> {
    pub(super) value: &'a Value,
    pub(super) parent: Option<&'a PendingAwaitValue<'a>>,
}

impl<'a> PendingAwaitValue<'a> {
    fn values(head: Option<&'a Self>) -> impl Iterator<Item = &'a Value> {
        std::iter::successors(head, |node| node.parent).map(|node| node.value)
    }
}

pub(super) fn admit(
    scopes: &[HashMap<String, Value>],
    task: &Value,
    evaluated: &[Value],
    caller: Option<CallerAwaitRoots<'_>>,
    prefix: Option<&PendingAwaitValue<'_>>,
) -> Result<(), Failure> {
    let callers = || std::iter::successors(caller, |frame| frame.previous.copied());
    let lexical = || scopes.iter().chain(callers().flat_map(|frame| frame.scopes));
    let pending = || evaluated.iter().chain(callers().flat_map(|frame| frame.evaluated))
        .chain(PendingAwaitValue::values(prefix));
    let size = lexical().try_fold(0usize, |count, scope| count.checked_add(scope.len()))
        .filter(|count| {
            count.saturating_add(evaluated.len())
                .saturating_add(callers().fold(0usize, |count, frame| count.saturating_add(frame.evaluated.len())))
                .saturating_add(PendingAwaitValue::values(prefix).take(MAX_ROOTS).count())
                .saturating_add(1) <= MAX_ROOTS
        })
        .ok_or(Failure::Unproved(if evaluated.is_empty() && caller.is_none() && prefix.is_none() {
            "lexical root limit"
        } else {
            "frame root limit"
        }))?;
    if simple(task) && pending().all(simple) && lexical().flat_map(HashMap::values).all(simple) {
        return Ok(());
    }
    // Keep refusal order independent of HashMap random seeds. This vector
    // holds borrowed lexical roots only, never clones a Wang Value.
    let mut roots = Vec::with_capacity(size);
    for (scope, values) in lexical().enumerate() {
        roots.extend(values.iter().map(|(name, value)| (scope, name.as_str(), value)));
    }
    roots.sort_unstable_by(|a, b| (a.0, a.1).cmp(&(b.0, b.1)));
    let mut walk = Walk::default();
    walk.value(task, 0)?;
    for value in pending() {
        walk.value(value, 0)?;
    }
    for (_, _, value) in roots {
        walk.value(value, 0)?;
    }
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Identity {
    Sequence(*const ()),
    Map(*const ()),
    Queue(*const ()),
    Object(*const ()),
    Local(*const ()),
    Arena(*const ()),
    ArenaSlot(*const (), usize),
}

#[derive(Default)]
struct Walk {
    seen: HashSet<Identity>,
    edges: usize,
}

fn ptr<T>(cell: &Rc<RefCell<T>>) -> *const () {
    Rc::as_ptr(cell).cast()
}

impl Walk {
    fn first(&mut self, key: Identity) -> Result<bool, Failure> {
        if self.seen.contains(&key) {
            return Ok(false);
        }
        if self.seen.len() >= MAX_NODES {
            return Err(Failure::Unproved("unique local object limit"));
        }
        self.seen.insert(key);
        Ok(true)
    }

    fn local(&mut self, cell: &Rc<RefCell<Value>>, depth: usize) -> Result<(), Failure> {
        if self.first(Identity::Local(ptr(cell)))? {
            let content = cell.try_borrow().map_err(|_| BUSY)?;
            self.value(&content, depth + 1)?;
        }
        Ok(())
    }

    fn value(&mut self, value: &Value, depth: usize) -> Result<(), Failure> {
        if self.edges >= MAX_EDGES || depth > MAX_DEPTH {
            return Err(Failure::Unproved("value edge or nesting limit"));
        }
        self.edges += 1;
        match value {
            Value::MemView(_) => return Err(Failure::View),
            // A machine address has no checked VM ownership identity.
            Value::Ptr(_) => return Err(Failure::Unproved("foreign pointer in a lexical root")),
            Value::Obj(items) => {
                if self.first(Identity::Object(ptr(items)))? {
                    for (_, item) in &items.try_borrow().map_err(|_| BUSY)?.fields {
                        self.value(item, depth + 1)?;
                    }
                }
            }
            Value::Array(items) | Value::List(items) | Value::Set(items) => {
                if self.first(Identity::Sequence(ptr(items)))? {
                    for item in items.try_borrow().map_err(|_| BUSY)?.iter() {
                        self.value(item, depth + 1)?;
                    }
                }
            }
            Value::Map(items) => {
                if self.first(Identity::Map(ptr(items)))? {
                    for (key, item) in items.try_borrow().map_err(|_| BUSY)?.iter() {
                        self.value(key, depth + 1)?;
                        self.value(item, depth + 1)?;
                    }
                }
            }
            Value::Queue(items) => {
                if self.first(Identity::Queue(ptr(items)))? {
                    for item in items.try_borrow().map_err(|_| BUSY)?.iter() {
                        self.value(item, depth + 1)?;
                    }
                }
            }
            Value::Rc(cell) | Value::LocalRcOption(LocalRcOption::Local(cell)) =>
                self.local(cell, depth)?,
            Value::WeakRc(weak) => {
                if let Some(cell) = weak.upgrade() {
                    self.local(&cell, depth)?;
                }
            }
            Value::Arena(arena) => {
                if self.first(Identity::Arena(ptr(arena)))? {
                    let frame = arena.try_borrow().map_err(|_| BUSY)?;
                    if frame.alive.get() {
                        for item in frame.slots.try_borrow().map_err(|_| BUSY)?.iter() {
                            self.value(item, depth + 1)?;
                        }
                    }
                }
            }
            Value::ArenaRef(reference) => {
                if let Some(arena) = reference.arena.upgrade() {
                    if self.first(Identity::ArenaSlot(ptr(&arena), reference.index))? {
                        let frame = arena.try_borrow().map_err(|_| BUSY)?;
                        if frame.alive.get() {
                            let slots = frame.slots.try_borrow().map_err(|_| BUSY)?;
                            let item = slots.get(reference.index)
                                .ok_or(Failure::Unproved("missing live arena slot"))?;
                            self.value(item, depth + 1)?;
                        }
                    }
                }
            }
            other if leaf(other) => {}
            _ => return Err(Failure::Unproved("unsupported local carrier")),
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cycles_aliases_and_unproved_bounds_are_distinct() {
        let cycle = Value::list(Vec::new());
        let Value::List(cell) = &cycle else { unreachable!() };
        cell.borrow_mut().push(cycle.clone());
        let bytes = Rc::new(RefCell::new(vec![b'B']));
        let view = Value::memview(bytes, 0, 1);
        let roots = [HashMap::from([("a".into(), cycle.clone()), ("b".into(), cycle.clone())])];
        let safe = admit(&roots, &Value::Void, &[], None, None);
        cell.borrow_mut().push(view);
        let rejected = admit(&roots, &Value::Void, &[], None, None);
        cell.borrow_mut().clear(); // never leave a self-cycle behind on an assertion edge
        assert_eq!(safe, Ok(()));
        assert_eq!(rejected, Err(Failure::View));

        let locked = cell.borrow_mut();
        assert_eq!(admit(&roots, &Value::Void, &[], None, None), Err(BUSY));
        drop(locked);

        let too_many = [HashMap::from([("large".into(), Value::array(vec![Value::Void; MAX_EDGES]))])];
        assert_eq!(admit(&too_many, &Value::Void, &[], None, None), Err(Failure::Unproved("value edge or nesting limit")));
    }
}

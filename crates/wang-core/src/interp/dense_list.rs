//! VM-only storage for an admitted ordinary List<int32>.
//! One checked place owns the raw words. Alias binds carry no Value or address.
use super::{HashMap, Host, RuntimeError, Span, Value, Vm};
use crate::ast::Expr;
use crate::ir::{DenseListBinding, DenseListCall, DenseListGeometry, DenseListOp, DenseListPlace};

const ALLOCATION_FAILED: &str = "collection allocation failed";

struct Owner {
    place: DenseListPlace,
    words: Vec<i32>,
    // A logical capacity is different from allocator-granted Vec capacity.
    requested: usize,
    #[cfg(test)]
    trace: Option<OwnerTrace>,
}

impl Owner {
    fn new(place: DenseListPlace) -> Self {
        Self {
            place, words: Vec::new(), requested: 0,
            #[cfg(test)]
            trace: None,
        }
    }

    fn push(&mut self, word: i32) -> Option<()> {
        self.push_with(word, |words, extra| words.try_reserve_exact(extra).is_ok())
    }

    fn push_with(
        &mut self, word: i32, reserve: impl FnOnce(&mut Vec<i32>, usize) -> bool,
    ) -> Option<()> {
        let next = DenseListGeometry::next(self.words.len(), self.requested)?;
        if next != self.requested {
            let extra = next - self.words.len();
            if !reserve(&mut self.words, extra) || self.words.capacity() < next {
                return None;
            }
            self.requested = next;
            #[cfg(test)]
            if let Some(trace) = self.trace.as_mut() {
                trace.steps.push((next, self.words.capacity()));
            }
        }
        // There is enough backing storage; the original prefix is still
        // in the same sole owner and no call can observe a half append.
        self.words.push(word);
        Some(())
    }
}

#[derive(Default)]
pub(super) struct Frame {
    owner: Option<Owner>,
}

impl Frame {
    fn get(&self, place: DenseListPlace) -> Option<&Owner> {
        self.owner.as_ref().filter(|owner| owner.place == place)
    }

    fn get_mut(&mut self, place: DenseListPlace) -> Option<&mut Owner> {
        self.owner.as_mut().filter(|owner| owner.place == place)
    }
}

impl<H: Host> Vm<H> {
    pub(super) fn bind_dense_list(
        &mut self, module: usize, plan: DenseListBinding, span: Span,
    ) -> Result<(), RuntimeError> {
        let invalid = || RuntimeError::new(module, span, "missing checked dense list owner");
        match plan {
            DenseListBinding::Allocate { owner } => {
                // Same publication gate as call_builtin("List.New"), with
                // no new Bytes authority or dynamic reference.
                self.admit_builtin("List.New", module, span)?;
                if self.dense_list.owner.is_some() { return Err(invalid()); }
                let installed = Owner::new(owner);
                #[cfg(test)]
                let installed = {
                    let mut installed = installed;
                    if let Some(audit) = self.dense_list_audit.as_ref() {
                        installed.trace = Some(OwnerTrace {
                            steps: Vec::new(),
                            retired: super::Rc::clone(&audit.retired),
                        });
                    }
                    installed
                };
                self.dense_list.owner = Some(installed);
            }
            DenseListBinding::Alias { owner } => {
                self.dense_list.get(owner).ok_or_else(invalid)?;
            }
        }
        Ok(())
    }

    pub(super) fn eval_dense_list(
        &mut self, module: usize, scopes: &mut Vec<HashMap<String, Value>>,
        plan: DenseListCall<'_>, span: Span,
    ) -> Result<Value, RuntimeError> {
        let invalid = || RuntimeError::new(module, span, "invalid checked dense list call");
        // Resolve the source receiver first. Keep only its checked identity
        // while args run; a nested synchronous function has its own frame.
        self.dense_list.get(plan.owner).ok_or_else(invalid)?;
        let mut word = |arg: &Expr| {
            let Value::Int(value) = self.eval(module, scopes, arg)? else { return Err(invalid()); };
            i32::try_from(value).map_err(|_| invalid())
        };
        match (plan.op, plan.operands) {
            (DenseListOp::Len, []) => {
                let owner = self.dense_list.get(plan.owner).ok_or_else(invalid)?;
                Ok(Value::Int(owner.words.len() as i64))
            }
            (DenseListOp::Get, [index]) => {
                let index = word(index)?;
                let owner = self.dense_list.get(plan.owner).ok_or_else(invalid)?;
                let value = usize::try_from(index).ok().and_then(|i| owner.words.get(i))
                    .ok_or_else(|| RuntimeError::new(module, span, "get index out of bounds")
                        .with_code(crate::trap::BOUNDS))?;
                Ok(Value::Int(i64::from(*value)))
            }
            (DenseListOp::Set, [index, value]) => {
                let index = word(index)?;
                let value = word(value)?;
                let owner = self.dense_list.get_mut(plan.owner).ok_or_else(invalid)?;
                let slot = usize::try_from(index).ok().and_then(|i| owner.words.get_mut(i))
                    .ok_or_else(|| RuntimeError::new(module, span, "set index out of bounds")
                        .with_code(crate::trap::BOUNDS))?;
                *slot = value;
                Ok(Value::Void)
            }
            (DenseListOp::Push, [value]) => {
                let value = word(value)?;
                self.dense_list.get_mut(plan.owner).ok_or_else(invalid)?.push(value)
                    .ok_or_else(|| RuntimeError::new(module, span, ALLOCATION_FAILED))?;
                Ok(Value::Void)
            }
            _ => Err(invalid()),
        }
    }
}

#[cfg(test)]
struct OwnerTrace {
    steps: Vec<(usize, usize)>,
    retired: super::Rc<std::cell::Cell<usize>>,
}

#[cfg(test)]
impl Drop for OwnerTrace {
    fn drop(&mut self) {
        self.retired.set(self.retired.get() + 1);
    }
}

#[cfg(test)]
pub(super) struct Audit {
    retired: super::Rc<std::cell::Cell<usize>>,
    frames: Vec<Metrics>,
}

#[cfg(test)]
struct Metrics {
    used_bytes: usize,
    requested_bytes: usize,
    actual_words: usize,
    sum: i64,
    steps: Vec<(usize, usize)>,
}

#[cfg(test)]
impl Audit {
    pub(super) fn record(&mut self, frame: &Frame) {
        if let Some(owner) = frame.owner.as_ref() {
            let Some(trace) = owner.trace.as_ref() else { return };
            self.frames.push(Metrics {
                used_bytes: std::mem::size_of_val(owner.words.as_slice()),
                requested_bytes: DenseListGeometry::bytes(owner.requested).unwrap(),
                actual_words: owner.words.capacity(),
                sum: owner.words.iter().copied().map(i64::from).sum(),
                steps: trace.steps.clone(),
            });
        }
    }
}

#[cfg(all(test, target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
mod tests {
    use super::*;
    use crate::ast::Stmt;
    use crate::checker::CheckedProject;
    use crate::driver::build_sources;
    use crate::{ir::dense_list_binding, BufferHost};

    const FIXTURE: &str = include_str!("../../../../tests/fixtures/OrdinaryDenseInt32List.wang");

    fn project(source: &str) -> super::super::Arc<CheckedProject> {
        build_sources("main.wang", &[("main.wang".into(), source.into())]).unwrap()
    }

    fn owner(project: &CheckedProject, name: &str) -> DenseListPlace {
        let f = &project.functions[&format!("m{}::{name}", project.entry)];
        f.body.as_ref().unwrap().stmts.iter().find_map(|stmt| {
            let Stmt::Let { init, .. } = stmt else { return None };
            match dense_list_binding(project, f.module, init).unwrap() {
                Some(DenseListBinding::Allocate { owner }) => Some(owner),
                _ => None,
            }
        }).expect("actual admitted ordinary list owner")
    }

    #[test]
    fn ordinary_dense_list_grows_raw_words_and_retires_each_activation() {
        let project = project(FIXTURE);
        assert_ne!(owner(&project, "scratch"), owner(&project, "rows_demo"));
        let module = project.entry;
        let mut vm = Vm::new(BufferHost::new());
        vm.load(project, false).unwrap();
        vm.dense_list_audit = Some(Audit {
            retired: super::super::Rc::new(std::cell::Cell::new(0)),
            frames: Vec::new(),
        });
        assert!(matches!(vm.run_function(module, "main", vec![]).unwrap(), Value::Void));
        assert_eq!(vm.host().out, "17\n-5\n42\n8\n1\n2\n");
        assert_eq!(vm.host().err, "");
        assert!(vm.dense_list.owner.is_none());
        let audit = vm.dense_list_audit.as_ref().unwrap();
        assert_eq!(audit.retired.get(), 2);
        let [scratch, rows] = audit.frames.as_slice() else {
            panic!("exact nested owner retires, then exact outer owner");
        };
        assert_eq!((scratch.used_bytes, scratch.requested_bytes, scratch.sum), (4, 16, 42));
        assert_eq!((rows.used_bytes, rows.requested_bytes, rows.sum), (68, 128, 47));
        assert!(scratch.actual_words >= 4);
        assert!(rows.actual_words >= 32);
        assert_eq!(rows.steps.iter().map(|&(n, _)| n).collect::<Vec<_>>(), [4, 8, 16, 32]);
        assert!(rows.steps.iter().all(|&(requested, actual)| actual >= requested));
    }

    #[test]
    fn ordinary_dense_list_unknown_uses_keep_entire_owner_generic() {
        // Only the checker runs. The sources below are lawful existing
        // List operations that must retain their generic representation.
        for (sig, tail) in [
            ("", "let removed = rows.Pop();"),
            ("", "var alias = rows; alias.Push(9);"),
            ("", "let alias = rows; let selected = alias[0];"),
            ("", "{ let rows: List<int32> = [2]; rows.Push(3); }"),
            ("", "let dynamic: any = rows;"),
            (" -> List<int32>", "return rows;"),
        ] {
            let source = format!(
                "fn holder(){sig} {{ let rows: List<int32> = List.New(); rows.Push(1); {tail} }} fn main() {{}}"
            );
            let project = project(&source);
            let f = &project.functions[&format!("m{}::holder", project.entry)];
            let [Stmt::Let { init, .. }, Stmt::Expr(push), ..] = f.body.as_ref().unwrap().stmts.as_slice() else {
                panic!("regular checked List binding and use");
            };
            assert!(dense_list_binding(&project, f.module, init).unwrap().is_none(), "{tail}");
            assert!(crate::ir::dense_list_call(&project, f.module, push).unwrap().is_none(), "{tail}");
        }
    }

    #[test]
    fn ordinary_dense_list_growth_refusal_keeps_initialized_prefix() {
        let project = project(FIXTURE);
        let mut raw = Owner::new(owner(&project, "rows_demo"));
        assert!(raw.words.is_empty());
        assert_eq!((raw.requested, raw.words.capacity()), (0, 0));
        for word in [i32::MIN, -1, 0, i32::MAX] { raw.push(word).unwrap(); }
        let before = (raw.words.as_ptr(), raw.words.capacity(), raw.requested);
        let denied = raw.push_with(99, |words, extra| {
            assert_eq!(words.as_slice(), &[i32::MIN, -1, 0, i32::MAX]);
            assert_eq!(extra, 4);
            false
        });
        assert!(denied.is_none());
        assert_eq!((raw.words.as_ptr(), raw.words.capacity(), raw.requested), before);
        assert_eq!(raw.words.as_slice(), &[i32::MIN, -1, 0, i32::MAX]);
        raw.push(99).unwrap();
        assert_eq!(raw.requested, 8);
        assert_eq!(raw.words.as_slice(), &[i32::MIN, -1, 0, i32::MAX, 99]);
    }
}

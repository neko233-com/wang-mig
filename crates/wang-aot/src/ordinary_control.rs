//! Module spellings of existing ordinary Task and cancellation-token
//! methods. These reuse the existing ABI, with no extra task authority.
use super::*;

#[derive(Clone, Copy)]
enum Control {
    NewToken,
    Task(&'static str),
    Token(&'static str),
}

impl Control {
    fn checked_name(name: &str) -> Option<Self> {
        Some(match name {
            "Cancellation.Token" => Self::NewToken,
            "Task.Cancel" => Self::Task("Cancel"),
            "Task.IsDone" => Self::Task("IsDone"),
            "Task.IsCancelled" => Self::Task("IsCancelled"),
            "Cancel.Cancel" | "Cancellation.Cancel" => Self::Token("Cancel"),
            "Cancel.IsCancelled" | "Cancellation.IsCancelled" => Self::Token("IsCancelled"),
            _ => return None,
        })
    }
}

impl AotCompiler<'_> {
    pub(super) fn lower_ordinary_control(
        &mut self, builder: &mut FunctionBuilder, state: &mut FnState,
        name: &str, args: &[Expr],
    ) -> Result<Option<Value>, String> {
        let Some(operation) = Control::checked_name(name) else { return Ok(None) };
        if !self.self_link_win64 || self.runtime.plugin.is_some() {
            return Err(format!("AOT {name} requires the default Win64 MSVC self-linker with --no-plugins"));
        }
        if matches!(operation, Control::NewToken) {
            if !args.is_empty() { return Err(format!("AOT {name} takes no arguments")); }
            let token = self.call_runtime(builder, self.runtime.token_new, &[])
                .ok_or_else(|| format!("AOT {name} returned no CancellationToken"))?;
            return Ok(Some(token));
        }
        let [operand] = args else { return Err(format!("AOT {name} takes one argument")) };
        let expected = if matches!(operation, Control::Task(_)) { Type::Task } else { Type::Cancellation };
        if self.expr_type(operand.id)? != expected {
            return Err(format!("AOT {name} requires a checked {expected} argument"));
        }
        let receiver = self.expr(builder, state, operand)?;
        let value = match operation {
            Control::Task(method) => self.task_method(builder, state, method, receiver, &[])?,
            Control::Token(method) => {
                let value = self.token_method(builder, state, method, receiver, &[])?;
                // The internal C call returns an acceptance bit. The checked
                // module cancellation call is void, unlike ordinary Task.Cancel.
                if method == "Cancel" { builder.ins().iconst(types::I64, 0) } else { value }
            }
            Control::NewToken => unreachable!("handled above"),
        };
        Ok(Some(value))
    }
}

#[cfg(all(test, target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
mod tests {
    use super::*;
    use cranelift_object::object::{self, Object, ObjectSection, ObjectSymbol, RelocationTarget};

    const FIXTURE: &str = include_str!("../../../tests/fixtures/OrdinaryTaskModuleCancellation.wang");

    #[test]
    fn module_task_cancellation_uses_existing_native_receipts_only() {
        let build = crate::tests::in_memory_build(FIXTURE);
        let compiler = AotCompiler::new(&build, false, None, Vec::new(), false).unwrap();
        let (bytes, _, _, _) = compiler.compile().unwrap();
        let coff = object::File::parse(bytes.as_slice()).unwrap();
        let mut actual = BTreeMap::new();
        for section in coff.sections() {
            for (_, relocation) in section.relocations() {
                let RelocationTarget::Symbol(index) = relocation.target() else { continue };
                let symbol = coff.symbol_by_index(index).unwrap();
                if symbol.is_undefined() {
                    let name = symbol.name().unwrap();
                    *actual.entry(name).or_insert(0) += 1;
                }
            }
        }
        for (name, count) in [
            ("wang_token_new", 2), ("wang_token_cancel", 2), ("wang_token_cancelled", 3),
            ("wang_task_cancel", 2), ("wang_task_done", 2), ("wang_task_cancelled", 1),
            ("wang_task_join", 2), ("wang_task_i32_observe", 0),
        ] {
            assert_eq!(actual.get(name).copied().unwrap_or(0), count, "{name}");
        }

        let plugins = AotCompiler::new(&build, true, None, Vec::new(), false).unwrap();
        assert!(plugins.compile().unwrap_err().contains("--no-plugins"));
        let cross = AotCompiler::new(&build, false, Some("x86_64-unknown-linux-gnu"), Vec::new(), false).unwrap();
        assert!(cross.compile().unwrap_err().contains("default Win64 MSVC self-linker"));
    }

    #[test]
    fn module_task_cancellation_does_not_substitute_token_and_task_types() {
        for invalid in [
            "Task.Cancel(Cancel.Token());",
            "let job = Task.Launch(worker); Cancellation.IsCancelled(job);",
        ] {
            let src = format!("fn worker() {{}} fn main() {{ {invalid} }}");
            let result = wang_core::driver::build_sources(
                "main.wang", &[("main.wang".into(), src)],
            );
            assert!(result.is_err(), "must reject a different nominal handle: {invalid}");
        }
    }
}

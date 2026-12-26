//! Canonicalize the float ABI carrier at a checked ordinary task call's
//! bare literal source, before transport. Do not coerce dynamic values.
use super::*;

impl Checker {
    pub(super) fn check_ordinary_task_capture_literals(&mut self, args: &[Expr], target_index: usize) {
        let Some(target) = args.get(target_index) else {
            for arg in args { self.check_expr(arg, None); }
            return;
        };
        for arg in &args[..target_index] {
            self.check_expr(arg, None); // token in Task.LaunchWith, in lexical order
        }
        let checked_target = self.check_expr(target, None);
        let captures = &args[target_index + 1..];
        let widths = self.ordinary_float_capture_widths(target, &checked_target, captures.len());
        for (index, arg) in captures.iter().enumerate() {
            let expected = if matches!(arg.kind, ExprKind::Int(_) | ExprKind::Float(_)) {
                widths.and_then(|types| types.get(index))
                    .filter(|ty| matches!(ty, Type::Float(_)))
            } else {
                None
            };
            self.check_expr(arg, expected);
        }
    }

    fn ordinary_float_capture_widths<'a>(
        &self, target: &Expr, checked: &'a Type, len: usize,
    ) -> Option<&'a [Type]> {
        let Res::FnRef { module, name } = self.resolutions.get(target.id as usize)? else {
            return None;
        };
        let Type::Fn(params, ret) = checked else { return None };
        let key = format!("m{module}::{name}");
        let worker = self.functions.get(&key)?;
        if worker.key != key || worker.module != *module || worker.name != *name
            || worker.is_extern || worker.is_async || worker.body.is_none()
            || !worker.type_params.is_empty() || worker.generic_instance.is_some()
            || worker.is_specialization_template() || !worker.mutable_params.is_empty()
            || !worker.take_params.is_empty() || worker.ret != Type::Void || ret.as_ref() != &worker.ret
            || params.len() != len || params.iter().ne(worker.params.iter().map(|(_, ty)| ty))
        {
            return None;
        }
        Some(params.as_slice())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ordinary_task_bare_float_captures_use_the_exact_worker_signature() {
        let source = include_str!("../../../../tests/fixtures/OrdinaryTaskFloatLiterals.wang");
        let project = crate::driver::build_sources("main.wang", &[("main.wang".into(), source.into())])
            .unwrap();
        let main = &project.functions[&project.main_key().unwrap()];
        let body = crate::ir::executable_body(&project, main).unwrap().unwrap();
        let captures: Vec<_> = body.instructions.iter().filter_map(|inst| {
            let crate::ir::Statement::Bind { name, init } = &inst.op else { return None };
            let position = match name.as_str() {
                "first" => 1,
                "second" => 2,
                _ => return None,
            };
            let ExprKind::Call { args, .. } = &init.kind else { panic!("test changed") };
            Some(project.types[args[position].id as usize].clone())
        }).collect();
        assert_eq!(captures, [Type::Float(FloatTy::F64), Type::Float(FloatTy::F32)]);
    }

    #[test]
    fn ordinary_task_function_alias_retypes_literals_but_dynamic_captures_do_not() {
        let source = r#"
            fn worker(x:float64) {}
            fn supply() -> int64 { return 7; }
            fn main() {
                let direct = Task.Launch(worker, supply());
                let handle = worker;
                let aliased = Task.Launch(handle, 7);
            }
        "#;
        let project = crate::driver::build_sources("main.wang", &[("main.wang".into(), source.into())])
            .unwrap();
        let main = &project.functions[&project.main_key().unwrap()];
        let body = crate::ir::executable_body(&project, main).unwrap().unwrap();
        for inst in body.instructions.iter() {
            let crate::ir::Statement::Bind { name, init } = &inst.op else { continue };
            let expected = match name.as_str() {
                "direct" => Type::Int(IntTy::I64),
                "aliased" => Type::Float(FloatTy::F64),
                _ => continue,
            };
            let ExprKind::Call { args, .. } = &init.kind else { panic!("test changed") };
            assert_eq!(project.types[args[1].id as usize], expected);
        }
    }
}

//! `Build` / `CheckedProject` → `wanglib/2`。P1 切片：
//!
//! - 镜像包含所有模块（`TypeHandle == module id`）与标量签名的顶层自由函数（ABI = WyABI v1）；
//! - 可由标量寄存器图标量降低的函数写入 WBC 字节码并得到 `code: Some(...)`；
//! - 其余函数保留为 `code: None`（AOT-only）或被列出原因，绝不静默错译；
//! - 每个字节码方法配一份（当前为空的）safepoint 栈图，标量帧不含引用；
//! - 导出 = `is_pub` 且已降到字节码的方法（公共 API 即热更边界）。

use std::collections::{BTreeSet, HashMap};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use crate::checker::{CheckedProject, FnDef};
use crate::driver::Build;
use crate::hybrid::abi::{
    AbiScalar, AbiSignature, AbiType, ImageId, MethodHandle, TypeHandle,
};
use crate::hybrid::bytecode::CodeUnit;
use crate::hybrid::container::{Lib2Error, Lib2Image};
use crate::hybrid::image::{
    compute_struct_layout, layout_hash, CodeRef, ExportEntry, ExportKind, FieldDef, MethodDef,
    MethodFlags, TypeDef, TypeKind, TypeRef, WangImage, WANGMETA_VERSION,
};
use crate::hybrid::lower::{lower_scalar_graph, CallTarget};
use crate::hybrid::stackmap::StackMap;
use crate::types::{IntTy, Type, UIntTy};
use crate::wanglib::ArchiveTarget;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnloweredFunction {
    pub key: String,
    pub reason: String,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct BuildReport {
    /// 已进入字节码单元的函数 key（顺序即代码下标）。
    pub lowered: Vec<String>,
    /// 有标量签名但未降低的函数（保留为 AOT-only / 或被上级调用方引用时拒绝）。
    pub aot_only: Vec<UnloweredFunction>,
    /// 签名超出标量范围、未写入镜像的顶层函数数量。
    pub skipped_functions: usize,
}

fn scalar_of_type(ty: &Type) -> Option<(TypeRef, AbiType)> {
    Some(match ty {
        Type::Bool => (TypeRef::Bool, AbiType::Scalar(AbiScalar::Bool)),
        Type::Int(i) => {
            let (t, s) = match i {
                IntTy::I8 => (TypeRef::I8, AbiScalar::I8),
                IntTy::I16 => (TypeRef::I16, AbiScalar::I16),
                IntTy::I32 => (TypeRef::I32, AbiScalar::I32),
                IntTy::I64 => (TypeRef::I64, AbiScalar::I64),
            };
            (t, AbiType::Scalar(s))
        }
        Type::UInt(u) => {
            let (t, s) = match u {
                UIntTy::U8 => (TypeRef::U8, AbiScalar::U8),
                UIntTy::U16 => (TypeRef::U16, AbiScalar::U16),
                UIntTy::U32 => (TypeRef::U32, AbiScalar::U32),
                UIntTy::U64 => (TypeRef::U64, AbiScalar::U64),
            };
            (t, AbiType::Scalar(s))
        }
        _ => return None,
    })
}

fn signature_of(f: &FnDef) -> Option<(Vec<TypeRef>, TypeRef, AbiSignature)> {
    if f.is_extern || f.is_async || f.body.is_none() || !f.type_params.is_empty()
        || f.generic_instance.is_some() || !f.take_params.is_empty() || !f.mutable_params.is_empty()
    {
        return None;
    }
    let mut refs = Vec::with_capacity(f.params.len());
    let mut abi_params = Vec::with_capacity(f.params.len());
    for (_, ty) in &f.params {
        let (r, a) = scalar_of_type(ty)?;
        refs.push(r);
        abi_params.push(a);
    }
    let (ret_ref, ret_abi) = if f.ret == Type::Void {
        (TypeRef::Void, AbiType::Void)
    } else {
        scalar_of_type(&f.ret)?
    };
    Some((refs, ret_ref, AbiSignature::new(abi_params, ret_abi)))
}

fn top_level_key(f: &FnDef) -> bool {
    f.key == format!("m{}::{}", f.module, f.name)
}

fn is_candidate(f: &FnDef) -> bool {
    top_level_key(f)
}

/// Lexical path of `path` relative to `base`, without touching the filesystem.
fn lexical_relative(base: &Path, path: &Path) -> Option<PathBuf> {
    if base.is_absolute() != path.is_absolute() {
        return None;
    }
    let base: Vec<Component> = base
        .components()
        .filter(|component| !matches!(component, Component::CurDir))
        .collect();
    let path: Vec<Component> = path
        .components()
        .filter(|component| !matches!(component, Component::CurDir))
        .collect();
    let common = base.iter().zip(path.iter()).take_while(|(a, b)| a == b).count();
    let mut relative = PathBuf::new();
    for _ in common..base.len() {
        relative.push("..");
    }
    for component in &path[common..] {
        relative.push(component.as_os_str());
    }
    Some(relative)
}

/// WANGMETA module names are logical project-relative paths. They never embed
/// a host checkout root, so the same project produces identical wanglib/2
/// bytes on macOS, Linux and Windows.
fn logical_module_path(build: &Build, module: &crate::checker::CheckedModule) -> String {
    let raw = Path::new(&module.path);
    let root = Path::new(&build.root);
    let relative = match (root.canonicalize(), raw.canonicalize()) {
        (Ok(canonical_root), Ok(canonical_path)) => {
            lexical_relative(&canonical_root, &canonical_path)
        }
        _ => lexical_relative(root, raw),
    }
    .or_else(|| raw.file_name().map(PathBuf::from))
    .unwrap_or_else(|| raw.to_path_buf());
    relative.to_string_lossy().replace('\\', "/")
}

pub fn build_lib2(
    build: &Build,
    target: ArchiveTarget,
) -> Result<(Lib2Image, Vec<u8>, BuildReport), String> {
    let project = build.program.as_ref();
    let mut report = BuildReport::default();

    let mut image = WangImage::new(ImageId(1), 1, WANGMETA_VERSION);
    for module in &project.modules {
        let layout = compute_struct_layout(&[]).map_err(|e| e.to_string())?;
        let fields: Vec<FieldDef> = Vec::new();
        let name = logical_module_path(build, module);
        let hash = layout_hash(&name, TypeKind::Interface, &layout, &fields);
        image.types.push(TypeDef {
            id: crate::hybrid::abi::TypeHandle(module.id as u32),
            name,
            kind: TypeKind::Interface,
            generic_params: 0,
            fields,
            interfaces: Vec::new(),
            layout,
            layout_hash: hash,
        });
    }

    let mut keys: Vec<String> = project
        .functions
        .values()
        .filter(|f| top_level_key(f))
        .map(|f| f.key.clone())
        .collect();
    keys.sort();
    keys.dedup();

    // 1. 镜像方法：所有标量签名的顶层函数。
    let mut signable: Vec<(String, AbiSignature, Vec<TypeRef>, TypeRef)> = Vec::new();
    for key in &keys {
        let f = &project.functions[key];
        match signature_of(f) {
            Some((params, ret, abi)) => signable.push((key.clone(), abi, params, ret)),
            None => report.skipped_functions += 1,
        }
    }
    for (index, (key, abi, params, ret)) in signable.iter().enumerate() {
        let f = &project.functions[key];
        let base = MethodFlags::STATIC;
        let flags = if f.is_pub {
            MethodFlags(base).with(MethodFlags::EXPORTED).with(MethodFlags::HOT_UPDATABLE)
        } else {
            MethodFlags(base)
        };
        image.methods.push(MethodDef {
            handle: MethodHandle(index as u32),
            owner: crate::hybrid::abi::TypeHandle(f.module as u32),
            name: f.name.clone(),
            params: params.clone(),
            ret: ret.clone(),
            abi: abi.clone(),
            flags,
            code: None,
        });
    }

    // 2. 可降级集合：先假设所有候选可降级，反复剔除失败者直至稳定（支持递归与互相调用）。
    let candidates: Vec<String> = signable
        .iter()
        .map(|(key, ..)| key.clone())
        .filter(|key| is_candidate(&project.functions[key]))
        .collect();
    let mut provision: BTreeSet<String> = candidates.iter().cloned().collect();
    let mut failures: HashMap<String, String> = HashMap::new();
    loop {
        let mut newly_failed: Vec<(String, String)> = Vec::new();
        for key in &provision {
            let f = &project.functions[key];
            let Some(graph) = crate::ir::checked_scalar_register_graph(project, f) else {
                newly_failed.push((key.clone(), "not a scalar register graph".into()));
                continue;
            };
            let resolve = |module: usize, name: &str| -> Option<CallTarget> {
                let callee = format!("m{module}::{name}");
                provision.contains(&callee).then_some(CallTarget::Local(0))
            };
            if let Err(err) = lower_scalar_graph(&graph, &resolve) {
                newly_failed.push((key.clone(), err.to_string()));
            }
        }
        if newly_failed.is_empty() {
            break;
        }
        for (key, reason) in newly_failed {
            provision.remove(&key);
            failures.insert(key, reason);
        }
    }

    // 3. 分配代码下标并正式降低。
    let lowered_keys: Vec<String> = candidates
        .iter()
        .filter(|k| provision.contains(*k))
        .cloned()
        .collect();
    let index_of: HashMap<&str, u32> = lowered_keys
        .iter()
        .enumerate()
        .map(|(i, k)| (k.as_str(), i as u32))
        .collect();
    let mut methods = Vec::with_capacity(lowered_keys.len());
    for key in &lowered_keys {
        let f = &project.functions[key];
        let Some(graph) = crate::ir::checked_scalar_register_graph(project, f) else {
            failures.insert(key.clone(), "no scalar register graph".into());
            continue;
        };
        let resolve = |module: usize, name: &str| -> Option<CallTarget> {
            let callee = format!("m{module}::{name}");
            index_of.get(callee.as_str()).copied().map(CallTarget::Local)
        };
        match lower_scalar_graph(&graph, &resolve) {
            Ok(code) => methods.push(code),
            Err(err) => {
                failures.insert(key.clone(), err.to_string());
            }
        }
    }
    // `methods` 与 `lowered_keys` 必须一一对应；若上面出现失败说明稳定性判定有缺口，
    // 这里以实际成功列表为准重建下标映射并校验。
    if methods.len() != lowered_keys.len() {
        return Err(format!(
            "E_HYBRID_LOWER: unstable lowering plan ({} methods, {} keys): {:?}",
            methods.len(),
            lowered_keys.len(),
            failures
        ));
    }
    report.lowered = lowered_keys.clone();
    for (i, key) in lowered_keys.iter().enumerate() {
        let method = image
            .methods
            .iter_mut()
            .find(|m| {
                let f = &project.functions[key];
                m.owner.0 == f.module as u32 && m.name == f.name
            })
            .ok_or_else(|| format!("E_HYBRID_IMAGE: lowered function {key} missing from image"))?;
        method.code = Some(CodeRef { unit: 0, method: i as u32 });
    }

    // 4. 未降低原因与导出。
    for (key, _, _, _) in &signable {
        if provision.contains(key) {
            continue;
        }
        let reason = failures
            .get(key)
            .cloned()
            .unwrap_or_else(|| "not a scalar register graph".into());
        report.aot_only.push(UnloweredFunction { key: key.clone(), reason });
    }
    for (key, _, _, _) in &signable {
        let f = &project.functions[key];
        if !f.is_pub || !provision.contains(key) {
            continue;
        }
        if let Some(m) = image.methods.iter().find(|m| m.owner.0 == f.module as u32 && m.name == f.name) {
            let module_name = logical_module_path(build, &project.modules[f.module]);
            image.exports.push(ExportEntry {
                name: format!("{}.{}", module_name, f.name),
                kind: ExportKind::Method,
                handle: m.handle.0,
            });
        }
    }

    let stackmaps: Vec<StackMap> = (0..methods.len())
        .map(|_| StackMap::new(Vec::new()).expect("empty stackmap is valid"))
        .collect();
    let code = CodeUnit { methods };
    let lib = Lib2Image::new(target, image, code, stackmaps, None, None)
        .map_err(|e: Lib2Error| format!("E_HYBRID_IMAGE: {e}"))?;
    let bytes = lib.encode().map_err(|e| format!("E_HYBRID_ENCODE: {e}"))?;
    Ok((lib, bytes, report))
}

/// 供测试与调用方使用：直接对已检查工程构建（`single_file` 根目录为空）。
pub fn build_lib2_project(
    project: Arc<CheckedProject>,
    name: &str,
) -> Result<(Lib2Image, Vec<u8>, BuildReport), String> {
    let build = Build::from_checked(project, std::path::PathBuf::from("."), name, "0.0.0");
    build_lib2(&build, ArchiveTarget::Server)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::driver::build_sources;
    use crate::hybrid::bytecode::{verify_unit, VerifyContext, VmHost, Value};
    use crate::hybrid::abi::FieldHandle;
    use std::collections::HashMap;
    use std::sync::Arc;

    struct NoHost;
    impl VmHost for NoHost {
        fn call_native(&mut self, _m: MethodHandle, _a: &[Value]) -> Result<Value, crate::hybrid::bytecode::VmError> {
            Err(crate::hybrid::bytecode::VmError::Native("unexpected".into()))
        }
        fn new_object(&mut self, _t: crate::hybrid::abi::TypeHandle) -> Result<u64, crate::hybrid::bytecode::VmError> {
            Err(crate::hybrid::bytecode::VmError::Native("unexpected".into()))
        }
        fn get_field(&mut self, _o: u64, _f: FieldHandle) -> Result<Value, crate::hybrid::bytecode::VmError> {
            Err(crate::hybrid::bytecode::VmError::Native("unexpected".into()))
        }
        fn set_field(&mut self, _o: u64, _f: FieldHandle, _v: Value) -> Result<(), crate::hybrid::bytecode::VmError> {
            Err(crate::hybrid::bytecode::VmError::Native("unexpected".into()))
        }
    }

    #[test]
    fn builds_valid_lib2_with_scalar_functions_and_aot_only_rest() {
        let source = "pub fn fib(n: int) -> int { if (n < 2) { return n; } return fib(n - 1) + fib(n - 2); }\n\
pub fn add(a: int, b: int) -> int { return a + b; }\n\
fn main() { let _x = add(1, 2); }";
        let project = build_sources("main.wang", &[("main.wang".into(), source.into())]).unwrap();
        let (lib, bytes, report) = build_lib2_project(project, "demo").unwrap();

        // 线格式可被独立解码且摘要校验通过。
        let decoded = Lib2Image::decode(&bytes).unwrap();
        assert_eq!(decoded, lib);
        assert_eq!(decoded.image.generation, 1);
        assert!(report.lowered.contains(&"m0::fib".to_string()));
        assert!(report.lowered.contains(&"m0::add".to_string()));
        // main 没有标量返回值，但签名是 void() 仍在镜像里，且必须保持 AOT-only。
        assert!(report.aot_only.iter().any(|u| u.key == "m0::main"));
        let main_def = decoded.image.methods.iter().find(|m| m.name == "main").unwrap();
        assert!(main_def.code.is_none());

        // 导出的都是公开且已降到字节码的方法。
        let exported: Vec<&str> = decoded.image.exports.iter().map(|e| e.name.as_str()).collect();
        assert!(exported.iter().any(|n| n.ends_with(".fib")));
        assert!(exported.iter().any(|n| n.ends_with(".add")));
        assert!(!exported.iter().any(|n| n.ends_with(".main")));

        // 字节码通过验证器并真的能跑：fib(10) == 55。
        let natives = HashMap::new();
        let fields = HashMap::new();
        let ctx = VerifyContext { natives: &natives, fields: &fields };
        verify_unit(&decoded.code.methods, &ctx).unwrap();
        let fib_index = decoded
            .image
            .methods
            .iter()
            .find(|m| m.name == "fib")
            .and_then(|m| m.code)
            .unwrap()
            .method as usize;
        let mut host = NoHost;
        assert_eq!(
            crate::hybrid::bytecode::run(&decoded.code, fib_index, &[Value::I64(10)], &mut host, &ctx).unwrap(),
            Value::I64(55)
        );
        let add_index = decoded
            .image
            .methods
            .iter()
            .find(|m| m.name == "add")
            .and_then(|m| m.code)
            .unwrap()
            .method as usize;
        assert_eq!(
            crate::hybrid::bytecode::run(&decoded.code, add_index, &[Value::I64(20), Value::I64(22)], &mut host, &ctx).unwrap(),
            Value::I64(42)
        );
    }

    #[test]
    fn caller_of_unlowered_function_is_not_lowered() {
        // `sum` 调用的 `helper` 不是标量签名（被排除出镜像与代码单元），
        // sum 必须保持 AOT-only，而不是生成一个悬空调用。
        let source = "fn helper(s: string) -> int { return 1; }\n\
pub fn sum(n: int) -> int { return helper(\"x\") + n; }\nfn main() {}";
        let project = build_sources("main.wang", &[("main.wang".into(), source.into())]).unwrap();
        let (_lib, _bytes, report) = build_lib2_project(project, "demo").unwrap();
        assert!(!report.lowered.contains(&"m0::sum".to_string()));
        assert!(report.aot_only.iter().any(|u| u.key == "m0::sum"));
    }
}
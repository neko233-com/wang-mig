# Tasks — wanglib-hybrid-aot

## P0 地基（已落地，`cargo test -p wang-core --lib hybrid` 23/23）

- [x] WyABI v1 常量与 `classify` 调用布局（`hybrid/abi.rs`）
- [x] `MethodTable` 方法槽 + 代际 `rebind`（`hybrid/abi.rs`）
- [x] 代际 `HandleTable` + GC mark/sweep 根集合（`hybrid/abi.rs`）
- [x] `wangmeta` 镜像 `WangImage` 编解码 / 校验 / 布局哈希（`hybrid/image.rs`）
- [x] `compute_struct_layout` 统一布局算法（`hybrid/image.rs`）
- [x] `InstantiationTable` 泛型闭合去重（`hybrid/image.rs`）
- [x] safepoint 栈图 `StackMap` 编解码 / 校验 / 根扫描（`hybrid/stackmap.rs`）
- [x] WBC v1 指令编解码 + 双遍验证器 + 参考解释器（`hybrid/bytecode.rs`）
- [x] `wanglib/2` 容器编解码 / 摘要校验 / 版本探测（`hybrid/container.rs`）
- [x] 设计文档与 `AGENTS.md` 规范（`design.md`、两仓 `AGENTS.md`）

## P1 完整语言字节码

- [ ] checked typed HIR → WBC lowering（对象、集合、字符串、闭包、接口虚调用、match、枚举、异常、Task/async、泛型）
- [ ] 扩展指令：CallVirtual/IC、异常表与 unwind、类型转换、`ConstRef`
- [ ] 用 WBC 覆盖替换结构化执行器回退；保留其作为诊断降级
- [ ] 验证器补齐虚调用 / 异常边 / 泛型实参类型检查

## P2 AOT 接入与互调

- [ ] Cranelift 发射 WyABI 入口（`classify` → 平台寄存器/栈）
- [ ] 可热更符号经 `MethodTable` 槽 / trampoline 调用
- [ ] VM 帧按 `CallPlan` 直调 AOT；值类型寄存器展开与 sret
- [ ] AOT 调用点/回边发射 safepoint 栈图并接入 GC
- [ ] `InstantiationTable` 接入装载与 runtime 类型对象创建
- [ ] tier-JIT 仅限允许申请可执行页的平台；iOS 走预 AOT WangLib 核心

## P3 性能

- [ ] 超指令融合、类型特化 op、单态/多态内联缓存（热更换代清空 IC）
- [ ] `benchmarks/` 三口径基准（AOT / VM / 结构化执行器）并进 CI 门禁

## P4 热更与 BlackEngine

- [ ] `wang build-lib --format 2` 产出 `wanglib/2`；`wang.pack.json` 记录 ABI / 镜像哈希 / 代际
- [ ] 装载器按 `imports[].key` 解析、`exports` 白名单覆盖、布局哈希兼容判定
- [ ] 安全点提交 + 旧代帧按 generation 查旧实现 + 代际回收
- [ ] BlackEngine player 内嵌 VM 消费 `wanglib/2`；本地 Play 路径收口到统一安全点切换

## 验收

- [x] P0 单测通过（23 项）
- [ ] P1–P4 各自正例、拒绝用例、真实产物与实测数据（未完成前不勾选）
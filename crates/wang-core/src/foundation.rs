//! Contract inventory for the CLI. A partial contract is not a platform pass.
#[derive(serde::Serialize)]
pub struct Contract {
    id: &'static str,
    priority: &'static str,
    status: &'static str,
    scope: &'static str,
}

pub const CONTRACTS: &[Contract] = &[
    Contract {
        id: "types",
        priority: "P0",
        status: "signed",
        scope: "mN::Name 跨模块隔离；结构化 Type::key 递归保留类别和限定名，真实 VM 对象携带限定 key，不把 Display 当身份或缓存键。",
    },
    Contract {
        id: "memory",
        priority: "P0",
        status: "partial",
        scope: "显式 Rc/Arc/Weak、Arena；ownership 为可选检查，安全性未闭合。",
    },
    Contract {
        id: "layout",
        priority: "P0",
        status: "signed",
        scope: "struct 可嵌套或内联固定数组字段，共最多 4 个 int32/float32 标量；class 为引用；布局可查。局部紧密记录数组按逻辑步幅存放，`var` 支持整行替换。",
    },
    Contract {
        id: "ir",
        priority: "P0",
        status: "partial",
        scope: "VM 与 Cranelift 共享受检语句和运算；有限 bool 与同宽 int8/16/32/64、uint8/16/32/64 自由函数（含局部赋值、有符号区间、布尔条件的 `while` 和带兜底的同型标量 `match`）可实际执行私有寄存器程序；同模块的受检标量叶调用可直传寄存器值。",
    },
    Contract {
        id: "generics",
        priority: "P0",
        status: "signed",
        scope: "按限定模板命名空间与有序具体类型序列按需实例化；模块同名隔离、标量类各 64 实例上限、实例私有且反射/符号/stable 排除，通用约束与递归显式拒绝。",
    },
    Contract {
        id: "nullability",
        priority: "P0",
        status: "signed",
        scope: "默认非空；内联 Option 有穷尽匹配与合法解包；读取前所有入边须确定初始化，分支漏赋、零次循环、未完成构造在检查期拒绝。",
    },
    Contract {
        id: "errors",
        priority: "P0",
        status: "partial",
        scope: "有 Diagnostic、Panic、受检任务失败和内联标量 Result；通用错误传播未完成。",
    },
    Contract {
        id: "memory-order",
        priority: "P0",
        status: "partial",
        scope: "已有互斥、通道及受限原子操作，未证明所有数据竞争。",
    },
    Contract {
        id: "runtime",
        priority: "P0",
        status: "partial",
        scope: "VM 用 Rust，AOT 用 C 胶合；共享检查规则和布局，未统一执行。",
    },
    Contract {
        id: "reload",
        priority: "P0",
        status: "signed",
        scope: "稳定符号、布局指纹与持久化 schema 分离；依赖重排后 hot 槽身份不变，布局冲突或迁移失败时旧模块继续服务并支持回滚。",
    },
    Contract {
        id: "numbers",
        priority: "P0",
        status: "partial",
        scope: "整数收窄回绕与 int32x4 逐路回绕；浮点跨平台仍有限制。",
    },
    Contract {
        id: "abi",
        priority: "P0",
        status: "signed",
        scope: "有嵌入 ABI 和受限 FFI，值结构不跨 v1。",
    },
    Contract {
        id: "modules",
        priority: "P0",
        status: "signed",
        scope: "清单、锁文件、权限策略和模块级裁剪。",
    },
    Contract {
        id: "strings",
        priority: "P0",
        status: "signed",
        scope: "区分 string 与 bytes，提供字符长度和字节操作。",
    },
    Contract {
        id: "containers",
        priority: "P0",
        status: "partial",
        scope: "已有 bytes、按列连续 int32 和受限局部紧密记录数组（可按值替换 `var` 行）；通用 List 不能保证紧密存储。",
    },
    Contract {
        id: "simd",
        priority: "P0",
        status: "signed",
        scope: "int32x4 与 float32x4 均有未对齐小端字节读写；float32x4 构造、加乘、取路和原始位模式复制（Win64 已验证）。",
    },
    Contract {
        id: "views",
        priority: "P0",
        status: "partial",
        scope: "已有 bytes 和受限视图，Simd.Load 返回快照而非借用。",
    },
    Contract {
        id: "determinism",
        priority: "P0",
        status: "signed",
        scope: "@Deterministic 严格子集拒绝外部副作用；固定种子与重放摘要，同输入 10,000 帧逐帧及最终摘要一致并可定位首个分歧。",
    },
    Contract {
        id: "tasks",
        priority: "P0",
        status: "partial",
        scope: "已有 wang func、Task、取消和进程退出等待；async 未共享完整状态机。",
    },
    Contract {
        id: "schema",
        priority: "P0",
        status: "signed",
        scope: "显式标量记录 C ABI 与热更字段采用独立版本和稳定字段 ID；未覆盖通用持久化。",
    },
    Contract {
        id: "capabilities",
        priority: "P0",
        status: "partial",
        scope: "模块门控、文件沙箱等按宿主有差异。",
    },
    Contract {
        id: "const-eval",
        priority: "P1",
        status: "signed",
        scope: "强制求值零参纯标量返回，VM / Cranelift 读取同一结果；普通 `@Pure` 保留原运行路径。",
    },
    Contract {
        id: "observability",
        priority: "P1",
        status: "signed",
        scope: "性能事件按符号、任务、模块与源码范围归因；真实调用计数/调用树/分配计数对照，@NoAlloc 有编译期与运行时零分配双证据。",
    },
    Contract {
        id: "incremental",
        priority: "P1",
        status: "signed",
        scope: "有文件图和局部缓存，非全链路增量。",
    },
    Contract {
        id: "agent",
        priority: "P1",
        status: "partial",
        scope: "有版本化 check/layout/symbols/ir/capabilities JSON。",
    },
];

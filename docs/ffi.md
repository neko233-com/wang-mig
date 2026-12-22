# FFI / 动态库绑定 — 原生库调用

> 状态：解释器侧跨平台加载抽象 + 三套 ABI 槽位模型已落地；Win64 在 Windows x64
> 解释器与 native AOT 双侧实跑通过（Vulkan loader 探针双侧 stdout 一致，见 §8）。
> Linux x86_64 musl：Kiri 中解释器和 Cranelift 已实测裸指针、整数/浮点槽、
> 指针槽、UTF-8 C 字符串与缺库失败。SysV AMD64 和 AAPCS64 真实外部函数
> 调用仍未端到端验收；槽位布局单测不代表任意动态库可用。

## 1. 声明语法

两种形式，裸 `extern fn` 形式保留不破坏既有用例：

```wang
// 库绑定块：把一组函数绑定到同一个动态库
extern "kernel32.dll" {
    fn GetCurrentProcessId() -> int;
    fn GetVersionExW(p: ptr) -> int;
}

// 裸声明：仅声明，不绑定任何宿主库（调用仍走 host 拒绝路径）
extern fn Unbound() -> int;
```

- 块内每个函数沿用普通函数的参数 / 返回类型写法；`body` 为 `None`，即 extern。
- 解析出的库名随 `FnDecl` → `FnDef` → `Res::Fn` 一路带到代码生成面。
- 程序化加载也可用 `Lib.Open` / `Lib.Sym` / `Lib.Close`（见 §4.2，`docs/stdlib.md`）。

## 2. 三套调用约定

SysV AMD64 与 AAPCS64 的标量整型/指针、浮点按类计数；Win64 的前四个位置由两类共享，
第 5 个参数起入栈。三套 ABI 的返回值均为
整型/指针一个寄存器、浮点一个寄存器。

### 2.1 Win64（Windows x64，Microsoft x64 ABI）

| 类别 | 槽位（参数顺序） | 溢出 |
|---|---|---|
| 整型 / 指针 | `RCX` `RDX` `R8` `R9` | 栈 `stack[0]` … |
| 浮点 / 向量 | `XMM0` `XMM1` `XMM2` `XMM3` | 栈 `stack[0]` … |

- 调用前 caller 保留 **32 字节 shadow space**；调用点栈指针 16 字节对齐。
- 返回值：整型/指针 `RAX`；浮点 `XMM0`。

### 2.2 SysV AMD64（Linux x86_64 psABI）

| 类别 | 槽位（参数顺序） | 溢出 |
|---|---|---|
| 整型 / 指针 | `RDI` `RSI` `RDX` `RCX` `R8` `R9` | 栈 `stack[0]` … |
| 浮点 / 向量 | `XMM0` `XMM1` `XMM2` `XMM3` `XMM4` `XMM5` `XMM6` `XMM7` | 栈 `stack[0]` … |

- **无 shadow space**；调用点栈指针 16 字节对齐。
- 返回值：整型/指针 `RAX`；浮点 `XMM0`。

### 2.3 AArch64 AAPCS64（Android / Linux / macOS ARM64）

| 类别 | 槽位（参数顺序） | 溢出 |
|---|---|---|
| 整型 / 指针 | `X0` `X1` `X2` `X3` `X4` `X5` `X6` `X7` | 栈 `stack[0]` … |
| 浮点 / 向量 | `V0` `V1` `V2` `V3` `V4` `V5` `V6` `V7` | 栈 `stack[0]` … |

- **无 shadow space**；调用点栈指针 16 字节对齐。
- 返回值：整型/指针 `X0`；浮点 `V0`。

### 2.4 混参布局断言（6 整型 + 4 浮点）

被调方签名：六个 `int64` 后跟四个 `float64`。Win64 按位置分配，不能打乱签名顺序。

| # | Win64 | SysV AMD64 | AArch64 |
|---|---|---|---|
| 0 (int) | `RCX` | `RDI` | `X0` |
| 1 (int) | `RDX` | `RSI` | `X1` |
| 2 (int) | `R8` | `RDX` | `X2` |
| 3 (int) | `R9` | `RCX` | `X3` |
| 4 (int) | `stack[0]` | `R8` | `X4` |
| 5 (int) | `stack[1]` | `R9` | `X5` |
| 6 (float) | `stack[2]` | `XMM0` | `V0` |
| 7 (float) | `stack[3]` | `XMM1` | `V1` |
| 8 (float) | `stack[4]` | `XMM2` | `V2` |
| 9 (float) | `stack[5]` | `XMM3` | `V3` |

槽位模型的 Rust 单测（不等同于真实 Win64 混参验证）：`crates/wang-core/src/ffi_abi.rs`
(`mixed_6int_4float_layout`、`mixed_alternating_0_to_14_slot_by_slot`、
`win64_int_register_then_stack`、`sysv_int_register_then_stack`、
`aarch64_int_register_then_stack`、`overflow_floats_go_to_stack`)。

## 3. 动态库加载对照

| 平台 | 打开 | 取符号 | 关闭 |
|---|---|---|---|
| Windows | `LoadLibraryW` | `GetProcAddress` | `FreeLibrary` |
| Linux / Android | `dlopen` (`RTLD_NOW \| RTLD_LOCAL`) | `dlsym` | `dlclose` |
| macOS | `dlopen`（libSystem） | `dlsym` | `dlclose` |

- 句柄按库名缓存；`Lib.Close` 释放缓存并调用平台关闭原语。
- 缺库 / 缺符号在首次解析阶段报错，禁止静默返回 `0` 兜底。
- AOT 运行时解析器 `wang_ffi_resolve`：Windows 走 `LoadLibraryA`/`GetProcAddress`；
  非 Windows hosted 分支走 `dlopen`/`dlsym`。freestanding（自研 PE 链接器）分支
  仅服务 Windows x64，非 Windows freestanding FFI 仍 `[blocked]`。

## 4. 类型映射

| Wang 类型 | C / ABI 形态 | 备注 |
|---|---|---|
| `int` / `int64` | `int64` / `void*` 位宽 | 符号扩展到 64 位入槽 |
| `uint` / `uint64` | `uint64` | 零扩展 |
| `float64` / `float32` | `double` / `float` | 走浮点寄存器文件 |
| `byte[]` | 底层指针（零拷贝） | 不拷贝缓冲；传底层 `Vec<u8>` 数据指针 |
| `memview` | 底层指针（零拷贝） | 同上，带 offset/len 窗口 |
| `ptr` | `void*` | 裸机器地址，空指针为 `0` |
| `void` | 无返回值 | 不占用返回寄存器 |

**声明先于加载检查。** 具名库的 `extern "库名" { ... }` 每条声明都要有确定的签名，即使没被调用。参数仅允许有/无符号整数、`float32`、`float64`、`ptr`，返回还可为 `void`。拒绝泛型声明、按值传入或返回类/枚举/容器/字符串等未列类型、超过 14 个参数或超过 8 个浮点参数。新增诊断 `E_FFI_SIGNATURE` 指向不支持的类型、首个超额参数类型或泛型声明；已有更具体的类型错误优先。检查器不查询库或符号。VM 在加载前复核，AOT 在发射调用前复核。

`byte[]` / `memview` 是可绑定到 `ptr` 的**实参**，不是原始动态库声明中的按值类型。原生 C 字符串也必须明确使用 `ptr` 并由调用方管理有效期。`extern fn` 宿主回调的按长度字符串是另一条接口。这些限制不校验真实导出签名，调用方必须保证库、导出、调用约定及类型与声明一致。

**D4 解释器调用范围比声明窄。** 源码与冷包的 0／1 参数调用支持整数/指针参数和整数/指针/`void` 返回；Windows x64 MSVC 还支持这类调用的 `float32`／`float64` 参数和返回，并额外接受固定两个数值参数：每槽可为 `int32`、`uint32`、`int64`、`uint64`、`float32` 或 `float64`，返回限相同六种类型或 `void`。调用使用声明的 `extern "system"` 参数数目、位置及位宽；浮点实际值必须为浮点数，`f32` 返回后才拓宽。不填充参数、不把 `void` 当整数读。Win64 的其他双参数签名或至少三个参数，以及其他目标的浮点或至少两个参数，仍在符号解析前报 `E_FFI_VM_ABI` 并定位声明。`Ptr.Call*`、回调和原生 lowering 未改变。已有 0／1 参数的 Windows 局部实机证据；新增的双参数[夹具](../tests/fixtures/win64-numeric-pair-dll.md)待实跑。

- **出参**：`ptr` 形参即 out 参数。调用方在 Wang 侧用 `Ptr.Alloc(n)` 取得缓冲，把指针交给被调函数回填。
- **零拷贝**：`byte[]` / `memview` 传入 `ptr` 形参时直接传底层指针，语言侧不做拷贝。

### 4.1 `ptr` 内置函数（目标签名）

| 函数 | 语义 |
|---|---|
| `Ptr.Alloc(n: int64) -> ptr` | 分配 `n` 字节可写缓冲（**零初始化**）；调用方负责 `Ptr.Free` |
| `Ptr.Free(p: ptr) -> void` | 释放 `Ptr.Alloc` 返回的缓冲；二次 free / 释放非本分配必须报错 |
| `Ptr.Add(p: ptr, n: int64) -> ptr` | 指针算术，返回 `p + n`（字节偏移） |
| `Ptr.Cast(p: ptr) -> ptr` | 显式转指针位宽；不做类型安全检查 |
| `Ptr.IsNull(p: ptr) -> bool` | `p == 0` |
| `Ptr.LoadU8(p: ptr) -> int64` | 读 1 字节无符号值（native AOT 已支持） |
| `Ptr.LoadI32(p: ptr) -> int64` / `Ptr.StoreI32(p: ptr, v: int64) -> void` | 32 位读 / 写 |
| `Ptr.LoadI64(p: ptr) -> int64` / `Ptr.StoreI64(p: ptr, v: int64) -> void` | 64 位读 / 写 |
| `Ptr.LoadF64(p: ptr) -> float64` / `Ptr.StoreF64(p: ptr, v: float64) -> void` | 64 位浮点读 / 写 |
| `Ptr.LoadPtr(p: ptr) -> ptr` / `Ptr.StorePtr(p: ptr, v: ptr) -> void` | 读 / 写指针槽（COM vtable 取值用） |
| `Ptr.Resolve(dll: string, fn: string) -> ptr` | 解析 DLL 导出符号到裸机器地址；缺 DLL / 缺符号显式报错退出 1 |
| `Ptr.CallI32(fn: ptr, a0..a13: int/ptr) -> int64` | 裸函数指针间接调用，整型 / 指针类，返回 32 位整型 |
| `Ptr.CallI64(fn: ptr, a0..a13: int/ptr) -> int64` | 同上，返回 64 位整型 / 指针宽度 |
| `Ptr.CallPtr(fn: ptr, a0..a13: int/ptr) -> ptr` | 同上，返回函数 / 对象指针（承接 `vkGetInstanceProcAddr` 类取址结果） |
| `Ptr.CallF64(fn: ptr, a0..a13: float64) -> float64` | 裸函数指针间接调用，浮点类 |
| `Ptr.CallVoid(fn: ptr, a0..a13: int/ptr) -> void` | 裸函数指针间接调用，无返回值 |
| `Ptr.ReadCstr(p: ptr) -> string` | 读 NUL 结尾 UTF-8/ASCII 缓冲到 Wang 字符串（native AOT 已支持） |
| `Ptr.ToCstr(s: string) -> ptr` | 支持字符串表达式；拷贝 UTF-8 并追加 NUL，返回独立指针，调用方用 `Ptr.Free` 释放 |
| `Ptr.ReadWide(p: ptr) -> string` | 读 NUL 结尾 UTF-16LE，最多 256 个码元；孤立代理项替换为 U+FFFD（Cranelift 已写待验） |

### 裸函数指针调用约定（`ptr.call_*`）

- 第一参是被调裸地址；其后是标量参数。运行期上限：整型 + 浮点总数 ≤ 14，浮点 ≤ 8；
  checker 把裸调用校验为 fn + 最多 14 参（`0 < n <= 15`），越界编译期拒绝。
- Win64 整型 / 指针槽：`RCX`、`RDX`、`R8`、`R9`；第 5+ 参入栈。浮点槽：`XMM0`–`XMM3`。
- 调用前 32 字节 shadow space；调用前后栈 16 字节对齐。整型 / 指针返回 `RAX`，浮点返回 `XMM0`。
- Win64 Cranelift 按实参位置发射类型化调用；裸调用按 int64、ptr、float64 传递，方法名选择返回值类型。特定位宽的 ABI 用带类型的 `extern "dll"` 声明。
- 空指针被调地址（`fn == 0`）必须 `wang_fail` 报错退出 1，不得落到访问冲突。

### 4.2 `lib` 内置函数

| 函数 | 语义 |
|---|---|
| `Lib.Open(name: string) -> ptr` | 打开动态库；缺库报 `ffi: cannot open library "<name>": <平台明细>` |
| `Lib.Sym(lib: ptr, name: string) -> ptr` | 取符号；缺符号报 `ffi: cannot resolve \`<name>\` in library "<name>"` |
| `Lib.Close(lib: ptr) -> void` | 释放句柄；空句柄报错 |

## 5. 错误文本约定（接口的一部分）

- 缺库：`ffi: cannot open library "<name>": <平台明细>`；Windows 明细为
  `os error <code>`（如 `os error 126`），Unix 明细取 `dlerror()` 文本。
- 缺符号：`ffi: cannot resolve \`<symbol>\` in library "<name>"`；Unix 分支追加
  `(<dlerror 明细>)`。
- 空指针解引用：`ptr.<op>: null pointer dereference`；`Lib.Sym` / `Lib.Close`
  空句柄：`lib.<op>: null library handle`。
- 二次 free / 释放非本分配指针：`Ptr.Free: pointer not owned by the allocator (double free or dangling)`。
- 缺符号 / 缺库在装载期（首次解析阶段）报错，禁止静默返回 `0` / 空值兜底。

## 6. 显式拒绝项（不糊）

以下形状当前 ABI **不支持**，遇到必须显式报错并写入诊断，不得静默回退：

- 结构体 / 枚举按值传参、按值返回（出参一律用 `ptr` 指向调用方缓冲）。
- 变参 / 可变参数函数（C `printf` 一族）。
- 函数回调指针（把 Wang 闭包 / 函数转成 C 回调地址；当前无此转换入口）。
- 浮点参数超过 8 个；标量参数总数超过 14 个。
- `byte[]` / `memview` 之外的内存拷贝约定；字符串以 `ptr` 传递，语言侧不代为复制 C 字符串。

> 整型与浮点寄存器类别**可以混参**（§2.4）；此前“混类一律拒绝”的限制已移除。

## 7. 生命周期与边界

- `ptr` 只在 `extern` 动态库绑定上下文内有效；语言运行时没有 GC，不扫描/移动/收集指针。
- 分配的缓冲生命周期由调用方负责：分配后必须配对 `Ptr.Free`，语言不做自动回收。
- 核心不引入窗口 / GPU 依赖；FFI 是宿主绑定通道，COM 调用经 vtable 取函数指针再 `Ptr.Cast` 调用。

## 8. 落地状态与验收对照

### 已实测通过（Windows x64，解释器）

- [x] 跨平台加载抽象：`Lib.Open` / `Lib.Sym` / `Lib.Close`，句柄与符号缓存。
- [x] 自编 C 参考 DLL 覆盖 0 / 1 / 2 / 4 / 6 参整型导出，外加 6 整型 + 4 浮点混参导出；
  Wang 探针与 C 参考程序 stdout 逐字节一致：

  ```text
  add0=42
  add1=43
  add2=7
  add4=10
  add6=21
  mix64=29.0
  ```

- [x] 反例一（缺库）：`Lib.Open("nope-missing-library-xyz.dll")` →
  `ffi: cannot open library "nope-missing-library-xyz.dll": 找不到指定的模块。 (os error 126)`，退出码 1。
- [x] 反例二（缺符号）：`Lib.Sym(kernel32.dll, "WangNoSuchExport")` →
  `ffi: cannot resolve `WangNoSuchExport` in library "kernel32.dll"`，退出码 1。
- [x] `Ptr.Resolve` + 裸 `Ptr.CallI32` 与直接 extern thunk 结果一致（`ptr_call.test.wang`）。

### 跨平台实测与待验收项

- [x] **Linux x86_64 裸指针**：`scripts/verify-hosted-linux.ps1 -Full` 验证分配、读写、
      空指针、从已知缓冲区内起始的跨界读、非基址释放和重复释放。外部地址不具备通用边界检查。
- [ ] **Linux x86_64（SysV AMD64）**：目标 ABI 已接线；静态 musl 探针只验证缺库失败，未做成功的 `dlopen` + SysV 调用。
- [ ] **macOS / Android ARM64（AAPCS64）**：同上，仅槽位模型单测覆盖，未在目标机器实跑。
- [ ] AOT freestanding 分支非 Windows FFI：`[blocked]`，与 hosted 分支分开验收。

### native AOT（Cranelift）现状

- [x] Cranelift native thunk：`wang_ffi_resolve` 解析地址 → `call_indirect` 按目标
      默认调用约定间接调用；Win64 寄存器顺序此前已反汇编核对。
- [x] Windows x64：`pwsh -NoProfile -File scripts/verify-native-ffi.ps1` 验证 DLL 绑定、裸指针、负例、整数/指针双端输出。浮点与混参用 native 的 sqrt、ldexp 验算；解释器的具名 DLL 调用明确拒绝此类浮点或多参数形状。
- [partial] 仅跟踪运行时自有分配；无法保证外部裸地址、过期别名或 DLL 输入的内存安全。未绑定的 extern、非标量签名不得作为已支持接口使用。`Ptr.ReadCstr`（最多 4096 字节）和 `Ptr.ReadWide` 从自有分配内起读时，在分配末尾之前只读完整码元，空指针报错。
- [ ] `lib.*` 内置目前仅解释器侧分派；native AOT 尚未接线 `Lib.Open/sym/close`。

### Vulkan loader 探针（Windows x64，双侧实跑）

探针 `build/ffi_vulkan.wang`（scratch，不入库）：`Ptr.Resolve` 取 `vkGetInstanceProcAddr`
→ `Ptr.CallPtr` 经 gipa 取 `vkCreateInstance` → 填最小 `VkApplicationInfo`（`apiVersion =
VK_MAKE_VERSION(1,1,0) = 0x401000`）与 `VkInstanceCreateInfo` → `vkCreateInstance` →
`vkEnumeratePhysicalDevices` → `vkGetPhysicalDeviceProperties` / `vkGetPhysicalDeviceMemoryProperties`。

解释器与 native AOT（`build-bin --backend native`）双侧输出一致：

```text
gipa_nonnull=true
create_fn_nonnull=true
vkCreateInstance result=0 instance_nonnull=true
phys count=1
device=NVIDIA GeForce RTX 2080 SUPER apiVersion=4211029 deviceType=2 vram_bytes=8374976512 vram_mb=7987.0
```

- `apiVersion=4211029`（`0x404155`，设备上报版本）；`deviceType=2`（离散 GPU）；
  `vram_bytes=8374976512` ≈ `7987.00 MB`。
- 设备级函数（枚举 / 属性 / 内存属性）必须用已创建的 instance 作第一参再向 gipa 取地址；
  传 `NULL` instance 会取回 NULL。
- 缺 loader 反例：解释器退出 1，`ffi: cannot open library "<dll>": 找不到指定的模块。 (os error 126)`；
  native 退出 1，`wang: cannot load DLL \`<dll>\``。引擎层那句
  `graphics: Vulkan loader not found (vulkan-1.dll). Install current GPU drivers.` 属于图形后端
  包装层文案，不在 FFI 内置层。
- `byte[]` / `memview` 零拷贝到 `ptr` 形参：解释器侧已验证（`lstrlenA` 读回长度 5）；
  native AOT 目前显式拒绝 `byte[]` 类型（`AOT does not support type byte[] yet`），未零拷贝。

## 9. 切片 4a：图形管线与 `VK_ERROR_UNKNOWN` 定位

> 探针 `build/ffi_vulkan_tri.wang`（scratch，不入库）；自包含 C 参考
> `build/vk_triangle_ref.c`。设备 NVIDIA RTX 2080 SUPER，api=4211029。
> 离屏 clear→copy→map 回读链路在切片 3 已双侧打通；本节只补 graphics pipeline。

### 9.1 现象与复现

- `vkCreateGraphicsPipelines` 返 `VK_ERROR_UNKNOWN(-13, 0xFFFFFFFFFFFFFFF3)`，C 参考
  同样复现 → **排除 Wang FFI 调用层 / 传参 / 存指针错位**。
- `vkCreateShaderModule` 双侧先返 0（无校验层时轻校验放过）；失败集中在管线编译/链接。

### 9.2 `-13` 根因链（逐条由 `spirv-val` 校验确认）

1. **指令 word0 位域写反**：SPIR-V word0 高 16 位=字长、低 16 位=opcode。生成器初版写成
   高=op、低=字长，指令流被解析错位（校验器报 `OpSourceContinued ... word count 17`）。
2. **`OpVariable` 缺 storage class**：必须带 storage class 操作数，否则指令流非法。
3. **`OpTypeVector` 操作数顺序**：`<component type> <component count>`，初版写反。
4. **Fragment 缺原点执行模式**：Vulkan 环境必须 `OriginUpperLeft=7`；`OriginLowerLeft=8`
   被 VUID `StandaloneSpirv-OriginLowerLeft-04653` 拒绝。
5. **管线状态指针隔离置 NULL**：graphics pipeline 的 `pVertexInputState` /
   `pInputAssemblyState` / `pViewportState` / `pRasterizationState` / `pMultisampleState` /
   `pColorBlendState` 必须非 NULL；NULL 进驱动解引用直接崩 `0xC0000005`。

### 9.3 实测（C 参考）

- 格式属性（`vkGetPhysicalDeviceFormatProperties`，optimalTilingFeatures）：

  | Format | value | optimal | COLOR_ATTACHMENT_BIT(0x80) |
  |---|---|---|---|
  | R8G8B8A8_UNORM | 37 | 0x1dd83 | 是 |
  | B8G8R8A8_UNORM | 44 | 0x1dd83 | 是 |
  | R8G8B8A8_SRGB | 43 | 0x1dd81 | 否 |
  | B8G8R8A8_SRGB | 50 | 0x1dd81 | 否 |

  注：`COLOR_ATTACHMENT_BIT=0x80`、`COLOR_ATTACHMENT_BLEND_BIT=0x100`，以头文件为准。
- `vkCreateShaderModule` vert=0 frag=0；`vkCreateRenderPass`=0；`vkCreatePipelineLayout`=0；
  **`vkCreateGraphicsPipelines` result=0**，pipeline 非空。
- 回读：`center BGRA=(13,13,13,255)`，`triangle_pixels=0`（未出片元，见 9.5）。
- Wang 探针 `build/ffi_vulkan_tri.wang` 解释器实测（RTX 2080 SUPER）：

  ```text
  vkCreateInstance result=0 instance_nonnull=true
  queueFamily=0 qfamCount=5
  vkCreateDevice result=0 device_nonnull=true
  fmt 37 optimal=0x1dd83  fmt 44 optimal=0x1dd83
  fmt 43 optimal=0x1dd81  fmt 50 optimal=0x1dd81
  vkCreateShaderModule(vert) result=0 module_nonnull=true
  vkCreateShaderModule(frag) result=0 module_nonnull=true
  vkCreateRenderPass result=0 rp_nonnull=true
  vkCreatePipelineLayout result=0 pl_nonnull=true
  vkCreateGraphicsPipelines result=0 pipeline_nonnull=true
  pipeline_ok=1
  ```

  解释器侧管线创建与 C 参考一致：module / renderPass / layout / graphics pipeline 全 `result=0`。
  FFI 调用层（指针取址、结构体偏移、参数传递）未复现错位；早期 `-13` 来自非法 SPIR-V 字节，
  不是 Wang FFI 层问题。

### 9.4 FFI / Vulkan 探针踩坑

- `Ptr.Alloc` 已零初始化（已知）；但结构体**必填指针字段仍须 `Ptr.StorePtr` 显式写入**，
  不能靠零值跳过——漏写就是 0，触发 VUID 或驱动空引用。
- 结构体偏移逐字段对照 `build/vulkan/vulkan_core.h`（x64 指针 8 字节对齐）；sType 编号、
  枚举值以头文件为准，不要凭记忆写。
- **device 级函数**（shader module / render pass / pipeline layout / graphics pipeline /
  image / buffer / command buffer / framebuffer / image view）从 loader 导出表
  `GetProcAddress` 取 trampoline；instance/全局级才走 `vkGetInstanceProcAddr`。
- 无校验层时 NVIDIA 把 shader 编译/链接失败笼统报 UNKNOWN。离线定位首选 `spirv-val`：
  msys2 包 `mingw-w64-x86_64-spirv-tools`，运行时还需 `gcc-libs`、`libwinpthread` 的 DLL。

### 9.5 未定位 / 边界

- 片元未产生（`triangle_pixels=0`）：管线创建与回读链路已通，光栅化/链接阶段被静默剔除；
  本机无 Vulkan SDK / validation layer，拿不到 VUID，剩余根因待装层后定位。
- **native AOT 阻塞（未双端对齐）**：`build-bin --backend native` 探针产物加载即退出
  `0xC0000139`（ENTRYPOINT_NOT_FOUND）。`dumpbin /imports` 显示 `wang_json_remove` 被挂进
  kernel32 静态导入段；源码定义在 `runtime_types.c`（`wang_json_remove` → `wang_map_remove`），
  旧 `runtime-types-x64-windows.obj` 陈旧漏编（`get/set/map_remove` 在、独缺 `remove`）。
  重编 types obj 后符号已在 obj 内且为 External，但 native 链接器仍把 declare 表登记的 runtime
  符号写成静态导入、未解析内嵌 obj 本地定义，加载依旧 0xC0000139。这是 native 链接器符号解析
  缺口（CORE 车道），本切片未改链接器逻辑；native 探针 stdout 本轮未能与解释器逐行对齐。
- wsc 现成 `unlit.spv` / `pbr_lit.spv` 的 opcode / 装饰编号表错位（生成器
  `tools/gen_spirv_ids.ps1` 解析 bug），属 wsc 仓，不在本仓 FFI/Vulkan 边界内。

### 9.6 第二轮定位：提交链路已通，rp 回读全黑待 VUID

**已修的真实错误（按决定性排序）**

- **`VkSubmitInfo` 漏字段（决定性崩溃根因）**：真实布局含 `pWaitDstStageMask@32`，
  字段为 `sType@0 pNext@8 waitCount@16 pWait@24 pWaitDstStageMask@32 cmdCount@40
  pCmdBufs@48 signalCount@56 pSignal@64`。原代码把 `cmdCount` 写到 `signalCount`、
  `pCmdBufs` 写 NULL，命令从未提交；补 `pWaitDstStageMask` 后校正为
  `cmdCount@40 / pCmdBufs@48 / signalCount@56 / pSignal@64`。修复后 `vkQueueSubmit`
  内部 `0xC0000005` 不再复现，`submit=0 wait=0`。
- **memory properties flags 偏移错位 4 字节**：`memoryTypes[32]` 每类型 8B（`flags@0`、
  `heapIndex@4`），代码曾按 `flags@8` 读成 `heapIndex`，类型选择失效。vbo / image /
  readback 三处改为 `mp + 4 + i*8`。
- **`VkBufferImageCopy` extent 错位**：`layerCount@28`、`extent{w@44 h@48 d@52}`，
  原代码把 extent 写到 `@40/44/48`，拷图区域整体错位 4 字节。
- **layout / access / tiling 枚举写错**：`TRANSFER_DST_OPTIMAL=7`（原写 3，3 是
  DEPTH_STENCIL_ATTACHMENT_OPTIMAL）；`TRANSFER_WRITE_BIT=0x1000`（原写 0x200）；
  `IMAGE_TILING_OPTIMAL=0`（原写 1，1 是 LINEAR）。`TRANSFER_SRC_OPTIMAL=6`、
  `TRANSFER_READ=0x800` 正确。image usage 补 `TRANSFER_DST(0x2)`，最终
  `0x10 | 0x1 | 0x2`（COLOR_ATTACHMENT | SRC | DST）。

**隔离实测（RTX 2080 SUPER，C 参考 `build/vk_clear_only.c` / `build/vk_triangle_ref.c`）**

- 物理内存类型 `mtCount=6`：type0 flags=0x0 heap1；type1/2 flags=0x1（DEVICE_LOCAL）
  heap0；type3 flags=0x6（HV|HC）heap1；type4 flags=0xe heap1；type5 flags=0x7 heap2。
  image 选 type1（memTypeBits=0x3），vbo / readback 选 type3（bits=0x3b）。
- **clear-only 链路健康**：不经 render pass / framebuffer / pipeline，两段 barrier
  （UNDEFINED→DST、DST→SRC）+ `vkCmdClearColorImage` 刷红 + copy 回读，
  `submit=0 wait=0 map=0`，`center BGRA=(0,0,255,255)`（B8G8R8A8 红：B0 G0 R255 A255），
  `nonred_pixels=1`（唯一非红是 map 后自检写入的前 4 字节 127,126,125,124）。
  结论：提交、device memory 分配绑定、image→buffer 拷贝、map 回读全链路无错位，
  **Wang FFI 取址 / 传参层健康**。
- **render-pass 路径回读全黑**：image / imageView / framebuffer 均 `result=0`、句柄非空，
  `submit=0 wait=0 map=0`，但 `center BGRA=(0,0,0,0)`、`triangle_pixels=230400`
  （计数基准仍是旧清屏色 13,13,13，口径不准）。剔除 bind pipeline / draw 后纯 clear
  仍全黑、A=0 → clear 都未触及 image；问题锁定在 **render pass / image view /
  framebuffer / image 绑定链**，与 shader / vertex input 无关。

**validation layer 未加载（VUID 暂未取到）**

- layer 包 `mingw-w64-x86_64-vulkan-validation-layers-1.4.363.0-1` 已解压到
  `build/val-layer/mingw64/bin`；loader 已枚举到清单，但 `LoadLibrary` 返回 error 127。
- pefile 解析导入表：layer dll 依赖的 `libstdc++-6.dll` 缺 2 个旧版 `call_once` getter
  符号 `_ZSt15__get_once_callv`、`_ZSt19__get_once_callablev`；当前从 spirv-tools 包复制的
  新版 libstdc++ 已用 emutls（`__emutls_v._ZSt11__once_call`），移除了这两个 getter。
  其余依赖（libgcc / libwinpthread / libSPIRV-Tools / -opt）符号齐备。需 GCC 13/14 配套
  旧 `gcc-libs` 或官方 Vulkan SDK 自带运行时补齐，本轮未拿到 VUID，rp 黑根因待层加载后定位。

**未决**

- 4a 双端 stdout 逐行一致未达成：解释器探针管线 `result=0`；native `build-bin` 仍被
  0xC0000139（链接器符号解析，CORE 车道）阻塞。
- 4b 待 wsc 合法 `.spv`（unlit / pbr_lit / skybox / shadow_receive / post_bloom / ui）接同一管线。
- 4c：`byte[]` / `memview` → native 零拷贝未实现；read_wide 代码已接线但 CLI 未 rebuild、
  native 用例未验证。


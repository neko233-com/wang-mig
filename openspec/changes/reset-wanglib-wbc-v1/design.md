# Design

## 命名

- 产品格式：`wanglib/1`。
- 运行时：`wbc/1`。
- Wire magic：`WANGWBC1`（8 字节）。
- Sidecar：`format = "wang-pack/1"`、`archive_format = 1`、`runtime = "wbc/1"`。

这里的 `wanglib/1` 是版本号重置后的新语义，不复用旧 `WANGLIB\x01` 源码 JSON 格式。独立 magic 用于防止开发机构建缓存、测试夹具和旧热更文件被新读取器错误解析。

## 容器

新容器采用 length-prefixed、逐 section SHA-256 和整包摘要：

1. manifest：入口、target、最低 host ABI、WBC ABI、能力、模块策略和源码哈希；
2. wangmeta：类型、字段、方法、布局、泛型和接口；
3. WBC program：模块/函数/常量/导入/异常/异步恢复表和指令流；
4. stackmap：调用帧与引用槽 safepoint（无 tracing GC）；
5. 可选 debug/source-map；
6. 可选 native slab；
7. 可选 assets；
8. signature/integrity。

未知 required section 拒绝；未知 optional section 可跳过。所有表数量、字符串、代码长度和递归深度必须有上限。

## 与 IL2CPP/HybridCLR 的对应

- WBC + WangMeta + 解释器承担 HybridCLR 的可移植热更 IL/元数据角色。
- Cranelift/native backend 承担 IL2CPP 式 AOT 性能角色，但 WBC 是兼容基线。
- 泛型、异常、async、热更代际和宿主句柄使用 Wang 自己的运行时模型，不引入 C# assembly/metadata 历史包袱。v1 不实现 tracing GC、标记清扫或 STW 停顿；`Ref(u64)` 是宿主对象表句柄，统一帧表描述调用帧、异常展开和显式 ARC/确定性析构所需的句柄释放槽；safepoint 只服务于显式所有权与热更代际边界，不用于追踪回收。
- iOS/macOS 下载热更以纯解释 WBC 为主；native slab 只随 App 本体签名发布，热更通道不得携带原生代码、动态库、JIT 映像或可执行内存段。
- Wang 核心不绑定通用下载器或游戏资源分包器。BlackEngine 与各平台层可按 YooAsset 类方案、原生资源系统或微信/抖音小游戏平台包实现下载、缓存、分包、断点续传和跨语言绑定（如小游戏侧 `BlackEngine-{libName}`）；任何来源的更新进入 Wang 运行时前都必须通过同一签名、解密、ABI、能力、epoch 与 anti-rollback 门禁。

## 迁移与删除门槛

迁移期允许内部存在旧 VM 载荷，但必须显式标记为非最终回退。满足以下条件后删除旧实现：

- Tour 与 VM 测试语料可由 WBC 加载器执行；
- host、embed、watch、CLI run/build-bin 全部走新容器；
- 移动 release 严格模式不允许源码 VM 回退；
- iOS Simulator 与 Android emulator/APK/JNI 通过；
- 旧 `WANGLIB\x01`、`WANGLIB\x02`、`--format` 和 section 5 不再有生产引用。

不保留旧公开格式读取兼容期；删除前由 Git 历史保留迁移记录。

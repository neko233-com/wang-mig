## 1. 规范与命名

- [x] 记录版本重置裁决：唯一最终产品格式为 WBC `wanglib/1`。
- [x] 记录独立 `WANGWBC1` wire magic 与旧开发期 magic 的迁移边界。
- [ ] 新增 WBC program section 版本、错误码、表上限和二进制编码规范。
- [ ] 将 CLI 帮助、移动文档、README 和 pack sidecar 从双 format 叙事改为单一 WBC 目标。

## 2. 运行时与 lowering

- [ ] 实现模块、函数、类型、常量池、导入、异常和 async 恢复表。
  - 已落地：WBC 常量池支持 UTF-8 字符串（tag=2，长度前缀，上限 16 MiB），解释器经 `VmHost::intern_string` 转为对象句柄；`HybridHost` 句柄表按字符串驻留并在句柄失效后重建。
  - 已落地：异常表按 try 区间和表序匹配 typed catch / catch-all；类型判定走 `VmHost::exception_is_type`，`CallLocal` 捕获被调方 `Thrown` 并在调用点展开。当前 `HybridHost` 支持精确类型与直接接口匹配，父类链、finally/rethrow、异常边数据流和 IR lowering 未完成。
- [ ] 建立 IR → WBC 函数级 lowering 与加载期验证器。
- [ ] 接通字符串、集合、class、接口、闭包、异常、JSON/YAML、Task/调度能力。
  - 字符串目前仅闭合常量池/驻留句柄；字符串操作、集合字面量、class/接口/闭包/泛型/反射 WangMeta 仍未完成。
- [ ] WBC 与当前 VM 做 Tour、错误、堆栈、取消、热更状态差分测试。
- [ ] host/embed/watch/build-bin 迁移到 WBC 加载入口。

## 3. AOT 与移动端

- [ ] 定义 native slab target/ABI/布局匹配和 WBC fallback。
- [ ] release 移动构建启用严格模式：未完整 WBC lowering 即失败。
- [ ] 固化 iOS Simulator 与 Android emulator/APK/JNI 验证脚本和性能基准。
- [ ] 线上热更只接受签名 WBC/WangMeta/资源与严格 ABI、epoch、anti-rollback 校验；native slab、JIT 映像和下载代码不得进入热更包。
- [ ] 通用下载器、CDN、分包、断点续传和平台资源对接不由 Wang 核心强制实现：BlackEngine/平台层可按 YooAsset 类方案及微信/抖音小游戏包机制实现；跨语言绑定产物按平台命名（如 `BlackEngine-{libName}`），进入 Wang 运行时前仍必须通过同一 WBC 安全门禁。

## 4. 旧实现删除

- [ ] 删除公开 `--format 1|2` 和 format 选择测试。
- [ ] 删除独立 `WANGLIB\x01` 发布读取链与 typed-cold magic 混用兼容分支。
- [ ] 删除 format2 section 5 源码 VM 归档注入和递归打开逻辑。
- [ ] 删除旧源码打包生产路径；测试夹具改为直接构造 WBC 或显式测试专用 builder。

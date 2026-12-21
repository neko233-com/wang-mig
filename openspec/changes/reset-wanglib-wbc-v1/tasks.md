## 1. 规范与命名

- [x] 记录版本重置裁决：唯一最终产品格式为 WBC `wanglib/1`。
- [x] 记录独立 `WANGWBC1` wire magic 与旧开发期 magic 的迁移边界。
- [ ] 新增 WBC program section 版本、错误码、表上限和二进制编码规范。
- [ ] 将 CLI 帮助、移动文档、README 和 pack sidecar 从双 format 叙事改为单一 WBC 目标。

## 2. 运行时与 lowering

- [ ] 实现模块、函数、类型、常量池、导入、异常和 async 恢复表。
- [ ] 建立 IR → WBC 函数级 lowering 与加载期验证器。
- [ ] 接通字符串、集合、class、接口、闭包、异常、JSON/YAML、Task/调度能力。
- [ ] WBC 与当前 VM 做 Tour、错误、堆栈、取消、热更状态差分测试。
- [ ] host/embed/watch/build-bin 迁移到 WBC 加载入口。

## 3. AOT 与移动端

- [ ] 定义 native slab target/ABI/布局匹配和 WBC fallback。
- [ ] release 移动构建启用严格模式：未完整 WBC lowering 即失败。
- [ ] 固化 iOS Simulator 与 Android emulator/APK/JNI 验证脚本和性能基准。

## 4. 旧实现删除

- [ ] 删除公开 `--format 1|2` 和 format 选择测试。
- [ ] 删除独立 `WANGLIB\x01` 发布读取链与 typed-cold magic 混用兼容分支。
- [ ] 删除 format2 section 5 源码 VM 归档注入和递归打开逻辑。
- [ ] 删除旧源码打包生产路径；测试夹具改为直接构造 WBC 或显式测试专用 builder。

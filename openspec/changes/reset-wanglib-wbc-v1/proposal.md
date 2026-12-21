## Why

Wang 尚未发布需要长期兼容的外部归档生态。继续保留 `wanglib/1` 源码包与 `wanglib/2` hybrid 容器的版本叙事，会把迁移期回退方案误固化成正式 ABI，也与“直接以 WBC 替代 IL2CPP + HybridCLR 组合”的目标冲突。

## What Changes

- 最终只定义一个对外产品格式：`wanglib/1`，其运行时载荷是全语言 WBC 程序，而不是源码归档。
- WBC 容器使用独立 wire magic `WANGWBC1`，避免与开发期旧 `WANGLIB\x01` / `WANGLIB\x02` 测试包互相误识别。
- 移除公开 `--format 1|2` 选择；CLI 最终只产出 WBC `wanglib/1`。
- 现有 hybrid 标量 WBC 段、wangmeta、stackmap 成为新容器的组成部分；迁移期源码 VM section 仅作为内部测试执行桥，不作为兼容格式承诺。
- 全语言 WBC lowering、宿主绑定、异常/async/集合/字符串/JSON 等能力和差分测试完成后，删除旧 magic 读取链、源码打包链、format 选择和 VM 回退 section。
- iOS/Android 模拟器继续作为无真机时的验收环境。

## Impact

影响 `wang-core` 归档/hybrid/WBC 模块、`wang-cli` 打包与运行入口、`wang-host`、`wang-embed`、`ArchiveWatch`、移动打包文档和 OpenSpec。迁移必须分阶段并保持每阶段可测试；不能在 WBC 尚不能执行完整 Tour 时直接删除当前 VM 执行桥并宣称完成。

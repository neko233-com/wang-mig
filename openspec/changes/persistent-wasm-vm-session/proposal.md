# 持久 Wasm VM 会话

## Why

BlackEngine 的逐帧 Web 玩法目前每次都重新解析、检查并装载整个 Wang bundle；为恢复游戏状态还要从头重放输入历史。工作量随游戏时长增长，长时间按键会把每帧耗时推高，无法作为实时 Player 路径。

## What Changes

- 将 Wang Wasm 嵌入 ABI 升为 v2，增加一次装载、重复运行与显式卸载接口。
- 保持 `wang_run_bundle` 的一次性语义，避免把持久 VM 状态隐式扩展到旧调用。
- 为连续入口调用中的 Wang 全局状态、未装载错误、重新装载和卸载增加测试及文档。

## Out of Scope

- 多 VM 句柄、并发 Wasm worker、JS 值映射、热替换迁移和异步入口。
- 更改 Wang 源语言全局变量或热更语义。

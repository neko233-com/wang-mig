# 设计

`wang_load_bundle` 在当前 Wasm 实例的 thread-local VM 中解析 bundle、构建 `CheckedProject` 并以冷加载策略装载一次，不调用入口。`wang_run_loaded` 只调用已装载 VM 的 `run`，因此连续帧复用同一份检查结果和 Wang 全局状态。`wang_unload` 把 VM 从 thread-local 槽位移除，明确结束状态生命周期。

`wang_run_bundle` 继续调用 `build_sources`、冷装载和运行，保留一次性脚本语义。坏 bundle 不会替换当前 VM；成功装载新 bundle 才会原子替换旧项目。运行时诊断使用现有退出码与 Host stderr 回调。

ABI 版本从 1 升为 2。宿主必须检查版本并使用持久 API；Wasm 实例只持有一个 VM，独立项目需要独立 Wasm 实例。VM 状态只在该实例内保留，不跨页面重启或实例重建。

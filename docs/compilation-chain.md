# 编译链端到端验证

当前先在 Windows x64 MSVC 验证语言和宿主功能。功能或重构尚未完成时，主线阶段提交只跑受影响的检查。全部落地后才冻结干净候选，执行 [Windows 整仓门禁](local-ci.md)。源码由 Rust 前端检查，解释器是语义基准，Cranelift 是唯一原生后端。使用必要的 C 运行时胶合或 MSVC 链接不等于导出业务源码。

## Windows 功能与重构完成后的整仓门禁

从仓库根目录的 VS 开发者 pwsh 7 运行。先核对候选提交，并使用该提交构建的 CLI 和运行时。

```powershell
pwsh -NoProfile -File ./scripts/verify-main.ps1 -Jobs 6 -Stable
```

门禁检查工作区、Rust 测试、规格、格式及严格 VM/native 用例身份，并验证独立 PE、显式 hosted、可恢复任务、.NET 热换和跨进程 C ABI。以实际退出码和同一 SHA 的收据为准；计数相等不能代替用例身份相等。已知失败、非预期跳过、原生不支持或证据缺失不能当作通过。专项命令见[交付手册](developer-gates.md)。

## 编译与消费路径

| 目的 | 当前入口 | 核对 |
|---|---|---|
| 格式、类型与模块策略 | `wang format <path> --check`；`wang check <path> --json`；按需要使用 `--ownership` 或 `--profile` | 看退出码及版本化诊断；检查不等于运行。 |
| 语义基准 | `wang run <path>` | 记录 stdout、stderr、退出码及可观察状态。 |
| 默认原生，或显式选择原生 | `wang build <path> --no-plugins -o <新目录>`；等价入口见 [AOT](aot.md) | 检查 `wang.pack.json` 的 `target=bin-aot`，实际运行新产物；原生失败不会回退 VM。 |
| 显式 VM 自包含程序 | `wang build-bin <path> --backend vm -o <新目录>` | 程序内嵌解释器；不计入原生通过。 |
| 热更归档与替换 | `wang build-lib <path> -o <文件.wanglib>`（默认 format 2 = wanglib/2 混合 AOT 容器 `WANGLIB\x02`；`--format 1` 旧源码归档已废弃） | 检查 wanglib/2 镜像/ABI 与目标，分别核对一次性消费、同进程状态保留、无效候选拒绝与旧模块仍可服务。见[热更新](hot-reload.md)。 |

同一确定性探针在源码与新 PE 上应有相同的退出码和逐字节相同的输出；同时按探针定义核对副作用。原生发布兼容性、模块实际裁剪、内嵌插件宿主和安装是不同验证项，不能由一次 hello 输出推断。见[产物保留证据](native-retention.md)和 [Windows 功能边界](windows-readiness.md)。

## 扩展诊断与旧记录

[扩展协调脚本](../scripts/chain_gate.ps1)可用于排查单个入口，但仍包含实验 Wasm 和 Node 冒烟，不是当前 Windows-only 门禁。它使用固定的 `%TEMP%/opencode/chain-gate`，每次重建该目录，不应并行运行或用来保存证据。脚本允许工具缺失时跳过；归档的实际输出和超时语义仍需独立核对，不能只凭汇总退出码签收。

- [ff1e5d4 精确收据](validation/local-ci-ff1e5d4.md)记录 2026-12-14 的 Windows VM/PE 用例和同一提交的独立 Kiri 结果。历史 Linux 验证不替代本轮 Windows 门禁，也不代表之后的提交已验证。
- [4b341e1 的 Windows x64 编译器 MSI 收据](validation/windows-x64-compiler-msi-4b341e1.md)证明实际建包、只读解包和解包后 VM/原生 hello；不证明正式安装或发布。
- 2026-12-11 的旧链曾记录 `11 PASS / 0 FAIL / 0 SKIP`；当时的 hello 输出为 23 字节，另有 Node 冒烟和归档热换示例。这些是当时的结果，包含已退役路径；完整命令及计数留在 Git 历史，不作为当前门禁。

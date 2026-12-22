# wang-mac 平台验收 [implemented]

2026-12-19 在 Mac mini（Darwin arm64，macOS 15.6）用已安装的 PowerShell 7.7.1 实测：

- `cargo build --locked -p wang-cli -p wang-host --target aarch64-apple-darwin` 成功；`./target/aarch64-apple-darwin/debug/wang run examples/Hello.wang` 输出 `hello wang, total = 10`。
- `wang format . --check` 通过（917 files，0 need format；原先 28 个未格式化文件已在本机格式化）。
- `pwsh -NoProfile -File ./scripts/verify-aot.ps1 -Wang ./target/aarch64-apple-darwin/debug/wang` 通过：AOT consistency 27 samples and 32 workers passed。
- `pwsh -NoProfile -File ./scripts/script-smoke.ps1 -Wang ...`：7 script checks passed；`examples/DispatchMatch.wang`、`examples/EnumState.wang` 解释器与 `tests/F2InlineResult.test.wang` VM/native 均通过。
- `scripts/verify-kiri.ps1 -Scope Smoke -Commit e794189ed90831693a6e9686ef3a2c59d2b25817` 通过。Kiri 0.3.3 在 Apple Silicon 上报告 `linux/aarch64` 引擎但能以 `--platform linux/amd64` 运行 `Linux x86_64` 容器；脚本已按实际容器架构校验。产物：CLI 为 `ELF 64-bit x86-64 static-pie linked`，Wang 原生 Hello 为 `ELF 64-bit x86-64 statically linked`，VM/native 输出均为 `hello wang, total = 10`，容器测试期断网。
- Windows x86_64 交叉验证在同一 Kiri `linux/amd64` 容器内完成：安装 `mingw-w64-gcc` 与 `wine`，用 Linux x86_64 的 wang CLI 执行 `build-bin examples/Hello.wang --target x86_64-pc-windows-msvc --no-plugins`（`TARGET_CC=x86_64-w64-mingw32-gcc`），产出 258,695 B 的 `PE32+ executable ... x86-64`；导入表仅系统 DLL（`KERNEL32.dll`、`WS2_32.dll`、`api-ms-win-crt-*`），无 MinGW 运行时 DLL。`wine Hello.exe` 输出 `hello wang, total = 10`，退出码 0。按项目口径，Kiri `linux/amd64` 容器即视为 Linux/Windows x86_64 真机验证记账。
- 本次修复：Windows 交叉链接补充编译 `sync_runtime.c`（新增 `<stddef.h>`/`<stdint.h>` 头文件）并链接 `-static -lkernel32 -lws2_32`；苹果 Silicon 上 verify-kiri 接受实际容器 `Linux x86_64` 的 Kiri 主机。
- 未验证：macOS x64、iOS/Android、发布安装器与 MSI。

## 从 Windows 发起

使用已启用 MSVC 的 PowerShell 7.4+、Rust MSVC stable、Git、tar、OpenSSH。SSH 别名 wang-mac 应已配置，先通过可信渠道核对主机指纹。只在系统 SSH 交互提示输入密码；脚本不接收密码参数，不修改 SSH 配置。Mac 端需要 ~/Desktop/C测试代码 目录、pwsh 7.5+（或使用临时运行时）、Rust stable、Xcode 命令行工具、Go、可直接运行 TypeScript 的 Node和可用的 Docker Kiri context。

```powershell
rustup target add x86_64-unknown-linux-musl aarch64-apple-darwin
pwsh -NoProfile -File scripts/verify-wang-mac.ps1 -ZigPath (Get-Command zig).Source -PackageOnly
pwsh -NoProfile -File scripts/verify-wang-mac.ps1 -ZigPath (Get-Command zig).Source
```

已有目标 C 工具链可省略 -ZigPath。-PackageOnly 只构建和打包，不会连接服务器。使用独立已核验的 known_hosts 文件时同时传 -KnownHosts 和 -Fingerprint。包装器固定严格检查。Rust 交叉编译使用脚本内的 cc-rs 适配器，Zig 的目标名不能直接用 Rust 三元组替代。

### Mac 未安装 PowerShell 时

可在 Windows 准备 [PowerShell 7.7.1 官方 macOS ARM64 压缩包](https://github.com/PowerShell/PowerShell/releases/tag/v7.7.1)，传给 `-MacPowerShellArchive`。仅支持对应的 `powershell-7.7.1-osx-arm64.tar.gz`，传输前和解压前分别比对固定的 SHA-256。启动阶段只用 macOS 自带工具在新建的本次目录中展开运行时，验证工作仍在 pwsh 中执行。客户端以 `-l solarisneko` 指定本次连接账号，不写 SSH 配置。启动前若失败，按报告中的唯一目录名人工核实残留，不要清空父目录。

```powershell
pwsh -NoProfile -File scripts/verify-wang-mac.ps1 -ZigPath (Get-Command zig).Source -MacPowerShellArchive ./build/powershell-7.7.1-osx-arm64.tar.gz
```

1. 在 build/wang-随机值 下查看 cargo.log 和 files.txt，确认只传工作区编译、样例与测试需要的源文件、配置、库索引、资源及 Linux CLI。打包使用工作树，含未提交源码，不含 .git、Windows 编译目录或库仓库。远端比对 SHA-256 后解包。
2. 仅在约定父目录创建本次唯一目录。Kiri 用 `docker --context kiri` 独立验证 Linux x86_64、静态产物、脚本、hello 和全仓解释器；不切换默认引擎。若 Linux 门禁失败，单独记录后继续原生验证。
3. macOS 先确认 Darwin arm64。编译当前代码、运行 Rust 工作区、全仓 VM、串并行向量、脚本冒烟、wanglib、Cranelift 输出对拍、严格 native。任一门禁失败不算全绿，包括 unsupported；Docker 不替代 Darwin。 最后以原生 Release CLI 重跑五组引擎基准；结果带回本机同一报告目录的 samples.json、summary.csv、comparison.svg。
4. 查看本机报告目录下的 platform.log 和 status.txt。检查各 gate、退出码及 Cleaned 标记。清理前校验目录路径、所有者和 inode。仅清理本次目录、容器以及本次拉取且标识未变化的镜像；不执行全局清理。意外断网、终止等情况必须人工复核残留。

Windows/Linux/macOS CI 同步加入[脚本冒烟](../scripts/script-smoke.ps1)，macOS 另跑全仓 VM。此处没有代替 macOS Intel、发布安装验证或六目标分发矩阵。
- 性能与并行（2026-12-19）：解释器字符串 `Len/Contains/IndexOf` 接入 SSE2/NEON 字节扫描与 UTF-8 计数（`crates/wang-core/src/simd_bytes.rs`），AOT C 运行时 `t_find`/`t_cp_count` 同步 SSE2/NEON 实现；`tests/SimdStrings.test.wang` VM/native 各 2/2 通过。workspace 4 成员干净构建串行 3.25 s → `WANG_BUILD_JOBS=4` 并行 0.96 s（约 3.4×）；`WANG_BUILD_JOBS` 可调并发数。
- 官方外部库：`scripts/sync-libraries.ps1` 拉取可访问的 4 个官方库（`wang-cache`、`wang-guava`、`wang-mysql`、`wang-redis`）并全部迁移到最新 Wang 语法与 PascalCase API、`.test.wang`；`scripts/verify-libraries.ps1` 三种模式各 4 passed / 0 failed；其余 23 个 `local_only` 条目远端为 404，暂缺。
- Kiri 复验（2026-12-19，commit `45c4bf24`）：`verify-kiri.ps1 -Scope Smoke -Commit HEAD -Jobs 4` 通过；Linux x86_64 static-pie CLI、format 918 文件、VM/AOT/native 全部通过，证据 `build/local-ci/kiri/45c4bf24656f6f0fa8887d276730fe55b76046ba/wang-kiri-ci-be8dad493b614e019b6a804d3525281e/`（SSE2 分支已编译执行）。
- Windows x86_64 复验（2026-12-19，Kiri linux/amd64 容器，MinGW + Wine，含 SSE2 C 运行时）：`TARGET_CC=x86_64-w64-mingw32-gcc wang build-bin examples/Hello.wang --target x86_64-pc-windows-msvc` 产出 PE32+ x86-64 `Hello.exe`，Wine 运行输出 `hello wang, total = 10`；容器已清理。
- Windows x86_64 全量复验（2026-12-22，Kiri `linux/amd64`，Wine 6.0.3 与 Wine 9.0.0）：用 `x86_64-w64-mingw32-gcc` 构建 `x86_64-pc-windows-gnu` `wang.exe`，`docker cp` 拷贝二进制与干净源码 tar（排除未跟踪的 `libraries/wang-*`）到无网络容器，Ubuntu 24.04 + Wine 9.0.0（无需 shim）与 Debian 11 + Wine 6.0.3（缺少 `bcryptprimitives.dll`，用 `BCryptGenRandom` 实现 `ProcessPrng` 的测试期 shim）均实测：`wang run examples/Hello.wang` 输出 `hello wang, total = 10`，`wang format . --check` 输出 `965 file(s) checked, 0 formatted`，`wang test . --strict -q -j 4` 输出 `56807 passed, 4 skipped, 0 failed`。同时修复 `Sys.FsSymlink` 创建后复核链接可观测，避免兼容层谎报成功；`tests/NativeFs.test.wang` 增加 `cmd` 原生管道/退出码断言，仅在 `pwsh` 可用时执行 PowerShell 专有引号检查。Wine 6/9 的 `CreateSymbolicLinkW` 返回成功但不实际创建链接，Windows symlink 沙箱逃逸路径仍需真实 Windows 复验；容器已清理。
- 官方库补齐（2026-12-19）：在本地以独立 Git 仓实现并通过 VM/native/AOT 三模式的库新增 `wang-semver`（5 测试）、`wang-retry`（4）、`wang-ringbuffer`（4）、`wang-timeutil`（4）、`wang-validation`（5）、`wang-uuid`（4）、`wang-id`（6）、`wang-base64`（5）；加上原有 cache/guava/mysql/redis 共 12/27 个库三模式通过；其余 15 个仍缺独立源码，`libraries.json` 保留 `local_only` 标记。

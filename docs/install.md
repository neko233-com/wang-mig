# 安装、升级与回滚

> 官网：`https://wang.neko233.com`。Release：`https://github.com/neko233-com/wang/releases`。
> 脚本：`scripts/install.ps1`、`scripts/install.sh`、`install.cmd`；站点根目录同文件由 `scripts/build-site.ps1` 复制。

## 0. 一键安装、更新与回滚

Unix（macOS / Linux，POSIX `sh`）：

```sh
curl -fsSL https://wang.neko233.com/install.sh | sh
curl -fsSL https://wang.neko233.com/install.sh | sh -s -- --version v1.0.0
curl -fsSL https://wang.neko233.com/install.sh | sh -s -- --rollback v1.0.0
```

Windows 同时支持 PowerShell 7（`pwsh`）与 Windows PowerShell 5.1（`powershell`）；`install.cmd` 会优先使用 `pwsh.exe`，不存在时回退 `powershell.exe`：

```powershell
# 双击或 CMD 中运行（自动选择 pwsh / powershell）
.\install.cmd -Version v1.0.0

# PowerShell 7
pwsh -NoProfile -ExecutionPolicy Bypass -File .\install.ps1 -Version v1.0.0
# Windows PowerShell 5.1
powershell -NoProfile -ExecutionPolicy Bypass -File .\install.ps1 -Version v1.0.0
# 切换到已安装版本（回滚，不联网）
pwsh -NoProfile -ExecutionPolicy Bypass -File .\install.ps1 -Rollback v1.0.0
```

已安装后的语言自更新/回滚命令：

```powershell
wang update                         # 更新到最新 Release（校验 SHA256SUMS 后原子切换）
wang update --version v1.1.0        # 安装或切换到指定版本
wang update --rollback v1.0.0       # 回滚到已安装的指定版本（不联网）
wang update --rollback              # 回滚到上一个已安装版本
wang update --list                  # 列出已安装版本与当前 * 版本
wang update --source-dir DIR        # 从受信本机 Release 镜像安装（vX/资产 + SHA256SUMS + latest）
```

`wang update` 由当前托管安装布局（`<prefix>/versions/vX.Y.Z/` 与 `<prefix>/current` 链接/联接）定位前缀；也可设置 `WANG_PREFIX` 或 `--prefix DIR`。`--rollback` 只操作本地已安装版本，永不联网、绝不覆盖非链接的 `current` 目录；失败时保留原当前版本。网络更新支持 `GITHUB_TOKEN`（只读 Release API）与 `WANG_MIRROR=auto|github|ghfast|ghproxy`。

## 1. 公开版本

[已发布的 v0.1.0](https://github.com/neko233-com/wang/releases/tag/v0.1.0)使用旧后端。它的
[发布资产](https://github.com/neko233-com/wang/releases/expanded_assets/v0.1.0)包含 Windows x64 ZIP、
macOS／Linux 归档及 SHA256SUMS，没有 MSI。只使用同一 tag 的[版本说明](https://github.com/neko233-com/wang/blob/v0.1.0/README.md)、
归档及校验表；校验所下载的确切文件后再解包。若使用发布中的安装脚本，也从同一 tag 的资产取得，不混用开发树脚本。

## 2. 当前开发工具链

1.0.0 是开发树的工具链版本，不是公开可下载的版本。按[主 README](../README.md#build-from-source)
从当前提交构建。下面的 MSI 命名是本机开发打包约定，不是下载链接：

- `dist/wang-1.0.0-x86_64-pc-windows-msvc.msi`（x64）
- `dist/wang-1.0.0-aarch64-pc-windows-msvc.msi`（ARM64）

## 3. MSI 本地出包

不依赖 GitHub Actions。先构建对应架构的 CLI（`wang.exe` + `wang_host.dll`），再执行：

```powershell
.\scripts\build-msi.ps1 -Arch x64
.\scripts\build-msi.ps1 -Arch arm64 -SourceDir target\aarch64-pc-windows-msvc\release
```

脚本输出 `dist\wang-<version>-<target>.msi`，与 `install.ps1` 的命名一致。

普通出包会在启动 WiX 前检查两个固定文件的 PE32+ 架构、EXE／DLL 角色和
SHA-256。省略 `-SourceDir` 时，x64 使用 `target\release`，ARM64 使用
`target\aarch64-pc-windows-msvc\release`。目录选错会明确停止，而不是生成错误标签的 MSI。

只核对候选输入、不出包时，可显式传入本机目录和版本：

```powershell
.\scripts\build-msi.ps1 -Arch x64 -SourceDir target\release -Version 1.0.0 -PreflightOnly
```

该模式只读两个输入并将 `wang-msi-inputs/1` JSON 写到标准输出，不调用 Cargo、
WiX、负载程序或安装器。摘要绑定已读取的输入，不能证明两文件来自同一提交或
随后生成的 MSI 含这两份字节；实际出包仍应使用不会被并行改写的候选目录。
这不是数字签名、安装或回滚证据。

### MSI 升级失败与回滚

`deploy/wang.msi.wxs` 显式使用 `afterInstallInitialize`，在 MSI 事务开始后才移除旧产品，
以便 Windows Installer 在可回滚的升级失败中恢复旧版本。仍允许降级，安装范围、目录、文件、
组件标识和系统 PATH 规则不变。这与下面的 PowerShell 版本切换回滚是两条独立路径。

仅检查 XML 并未验证实际回滚。仍需在隔离的 Windows 客户机中验证：先安装旧版，
再确认故意失败的替换已移除旧版并触发回滚，随后核对旧版注册、两个文件的哈希和系统 PATH；
另用未注入故障的包完成升级、降级、卸载。这不保证停电、系统崩溃或重启时的原子性。

### WiX 解析顺序

`build-msi.ps1` 按以下顺序找 `wix.exe`：

1. `-WixPath` 参数；
2. `WANG_WIX` 环境变量；
3. 仓库内便携目录 `<repo>\tools\wix*\tools\net*\any\wix.exe`；
4. PATH 上的 `wix.exe`；
5. `%USERPROFILE%\.dotnet\tools\wix.exe`（dotnet 全局工具）；
6. `C:\Program Files\WiX Toolset v7.0\bin`、v3.14。

找不到时脚本直接报出上述可执行方案，不会静默回退。

### 本机 WiX 7 失败根因（2026-12-08 实测记录）

`C:\Program Files\WiX Toolset v7.0\bin\wix.exe`（7.0.1+642f1a0）：

1. 不带 EULA 参数直接 `wix build` 报：
   `error WIX7015: You must accept the Open Source Maintenance Fee (OSMF) EULA to use WiX Toolset v7.`
2. 加 `--acceptEula` 后报：
   `error WIX0118: Additional argument '-arch' was unexpected. Remove the argument and add the '-?' switch for more information.`
   该安装为混合状态：`wix.exe.config` 指向 .NET Framework 4.7.2，bin 内是 v7 托管程序集，
   v4/v5 的 `-arch` CLI 不被识别。可复现命令见下；本机未修复 v7，改用便携 WiX 5。

### 便携工具链（不装系统 SDK）

本机没有 .NET SDK / 运行时。可用纯便携方式出包：

1. 取 WiX 5 工具包（NuGet，框架依赖 net6.0）：
   `https://www.nuget.org/api/v2/package/wix/5.0.2`，解压 `.nupkg`，
   得到 `tools\net6.0\any\wix.exe` + `WixToolset.*.dll`。
2. 取便携 .NET 8 运行时 zip（x64，本机实测 8.0.34），解压到目录（含 `dotnet.exe`）。
   脚本探测到 `<repo>\tools\dotnet*` 时会自动把 `DOTNET_ROOT` 指过去；
   便携运行时不在仓库内时，手动 `$env:DOTNET_ROOT="<runtime 目录>"`。
3. 指定 wix 路径后出包：

```powershell
$env:WANG_WIX = "<wix5>\tools\net6.0\any\wix.exe"
$env:DOTNET_ROOT = "<dotnet8 运行时目录>"   # 便携运行时不在仓库内时需要
.\scripts\build-msi.ps1 -Arch x64 -SourceDir target\release
```

### 在 Windows 全量测试前核对便携打包工具输入

使用已独立批准的便携 WiX 5.0.2 工具目录和 x64 .NET 运行时目录，不使用 PATH
猜测输入。可先执行本地只读核对；不运行 WiX、.NET、Cargo 或 Windows Installer，
不读注册表，不创建 MSI，也不做安装或工具启动认证：

```powershell
.\scripts\verify-windows-msi-toolchain.ps1 -WixRoot C:\WangTools\wix5\tools\net6.0\any `
  -DotNetRoot C:\WangTools\dotnet8 -DotNetVersion 8.0.34 `
  -WixTreeSha256 $ApprovedWixTree -DotNetTreeSha256 $ApprovedDotNetTree
```

批准摘要应来自可信的已核对解包目录，同机器临时读取的任意目录不能替代授权。
树摘要按相对路径（斜杠分隔，区分大小写的序数排序）排列，每个普通文件一行：
大写 SHA-256、两个空格、相对路径、LF；再对整段无 BOM 的 UTF-8 求 SHA-256。
禁止链接和非本机固定盘目录，输入路径必须独立，文件清单和总字节有上限。只在自己控制、
核对期间不修改的目录使用。回执确认文件集合与已批准字节、角色名和版本元数据相符，
不证明 CLR 实际选择、WiX 可启动或出包成功，因此始终标记 ready_to_build 为 false。
首次真实工具启动和出包另验；真正安装只在独立客机验证。

该核对与 build-msi.ps1 的 -PreflightOnly 分开，后者只检查产品 EXE/DLL。
出包时若显式给出 -WixPath 或 WANG_WIX 而该路径无效，直接停止，不改用 PATH 工具。

### 出包状态（2026-12-08 本机实测）

- **x64 MSI：`[implemented]`**。
  - 产物：`dist\wang-1.0.0-x86_64-pc-windows-msvc.msi`，**4.84 MB**（5,070,848 字节）。
  - SHA256：`4A620BE7FEFAFA18A7A5B0A9E9FD88523415FF23DB112C160030F3ED1E4A58A1`。
  - `msiexec /a <msi> TARGETDIR=<临时目录> /qn` 管理性解包退出码 0；解出
    `Languages\wang\wang.exe`、`wang_host.dll`，`wang.exe` 哈希与 `target\release` 一致。
  - 干净 PATH（仅 `C:\Windows\System32`）下解出的 `wang.exe --version` → `wang 1.0.0`，
    `wang.exe run examples\Hello.wang` → `hello wang, total = 10`，退出码 0。
- **ARM64 MSI：`[built · 结构校验通过；本机未执行]`**。本机是 x64 主机，跑不了 ARM64
  二进制，因此只做 PE 结构与解包校验，未跑 `--version` / `hello.wang`。
  - 工具链（免提权便携路径）：
    - `rustup target add aarch64-pc-windows-msvc`：**成功**。
    - MSVC ARM64 组件已在位：`VC\Tools\MSVC\14.51.36231\bin\Hostx64\arm64\cl.exe`、
      `link.exe`；`lib\arm64` 与 SDK `10.0.26100.0\um\arm64`、`ucrt\arm64` 库存在。
    - Clang 走官方便携包，未用 VS Installer（前者曾因缺提权退出 5007）：
      `clang+llvm-19.1.7-x86_64-pc-windows-msvc.tar.xz`（845,236,708 字节）解压到
      工作区 `toolchains\`，`clang` / `clang-cl` / `lld-link` 均为 **19.1.7** 并放入 PATH。
    - 在 `vcvarsamd64_arm64.bat` 环境下 `cargo build --release --target aarch64-pc-windows-msvc`
      成功（8m42s）。`ring` 直接在 PATH 上找到 `clang` 即通过，**无需**
      `CC_` / `AR_` / `CFLAGS_` 覆盖。
  - 产物：`target\aarch64-pc-windows-msvc\release\wang.exe`（8,540,672 字节）、
    `wang_host.dll`（3,247,616 字节）。
  - MSI：`dist\wang-1.0.0-aarch64-pc-windows-msvc.msi`，**4.46 MB**（4,673,536 字节）。
    SHA256：`19B3E5B4061D4601DFB03B1100BB621118C8C37AEBA8C02013B8D355F8E5F295`。
  - 结构校验：`msiexec /a` 解包退出码 0；解出 `wang.exe` 哈希与 release 一致
    （`9A239FAD60235E0A33B68E01147435755A682C0B5C5C865D794A7B21878EAED0`）；
    PE 头 `Machine = 0xAA64`（ARM64），`Subsystem = 3`（Windows Console），
    导入表含 `kernel32.dll`、`ntdll.dll`、`VCRUNTIME140.dll`、`api-ms-win-crt-*`、
    `bcrypt.dll`、`ws2_32.dll`、`advapi32.dll` 等。
  - 历史卡点（已绕过）：`ring 0.17.14` 在 Windows/aarch64 强制切 clang；此前本机无
    `clang`/`clang-cl`，报错 `failed to find tool "clang"`。VS Installer 加装
    `Microsoft.VisualStudio.Component.VC.Llvm.Clang` / `...VC.Llvm.ClangToolset`
    需提权，非管理员 `--quiet` 修改退出 5007；便携 LLVM 为免提权替代方案。

开发 MSI 是按机器注册，使用系统 PATH。脚本路径则管理自己的版本目录和 Windows
current 目录联接，加入用户 PATH。两条路线的可执行文件来源不同，不要把脚本打印的绝对路径版本
当作新开的 shell 的命令解析，也不要假定并存时会切换到想要的版本。

## 4. 升级、回滚和安装验收

当前开发候选尚未签收 Windows 安装、升级、卸载或回滚。在完成语言验收后，将干净环境里的
独立 MSI 安装／卸载与脚本切换／回滚分开测试。在每次切换后重新打开 shell，记录：

```powershell
Get-Command wang -All | Select-Object -ExpandProperty Source
wang --version
```

用首条实际解析路径的文件哈希和匹配该版本的例子核对，不能只看安装器打印的版本。
ARM64 模拟运行不算原生验收。历史管理性解包没有注册应用或验证正常 PATH 生命周期。

## 5. 校验

从同一发布下载 SHA256SUMS，确认里面有实际下载的文件；缺表、缺目标文件或哈希不符，都不要解包或切换当前版本。
Windows 可用 `Get-FileHash -Algorithm SHA256 <下载文件>`，将输出与同一发布、同名文件的完整摘要逐字核对。
Windows 开发树脚本通过 Release 安装或重选版本时，都要求同一发布的校验表可读取且所选资产条目唯一可确定。缺表、下载或读取失败、摘要格式无效或同名条目冲突都会在切换 `current` 和修改 PATH 前停止。新下载包还要核对自身 SHA256 才能解包；已安装版本的快捷切换不重新验证本地字节。

没有网络或所选发布的表不可用时，显式 `-Use vX.Y.Z` 仍可切换到已经安装的版本。校验和只能检查资产相对该发布的完整性，不是独立签名或来源认证。实际安装、升级、回滚和卸载仍需在独立环境验证。

### 仅使用本机发布文件

把已另行确认来源和信任的发布 MSI 与该版本的完整 `SHA256SUMS` 放在本机固定磁盘的
`<根目录>\vX.Y.Z\`。可并排保留多个版本目录；一次命令只选一个确切版本：

```powershell
.\scripts\install.ps1 -OfflineReleaseRoot C:\WangReleases -Version 1.0.0
```

需要原生架构对应的 MSI，不回退到其他架构、ZIP、镜像或 GitHub，也不读取 GitHub
令牌。离线模式拒绝 `latest`、链接目录或文件及覆盖已有版本；回到已安装版本用
单独的 `-Use vX.Y.Z`。离线表必须包含所选 MSI 的确切文件名和可确定的 SHA-256。
安装器先核对私有暂存副本，解包成功并确认 `wang.exe` 与 `wang_host.dll` 后才会
发布新版本并切换。校验或解包失败不会更换当前版本、也不会改 PATH；后续 Windows
联接或 PATH 操作不承诺联合原子回滚。

这不是发行签名验证。只给安装器提供你信任的 MSI；命令成功时会按正常安装方式
切换当前版本并更新用户 PATH。完整安装、回滚和新终端命令解析须在隔离 Windows
环境单验。

版本切换先暂存新的联接，再保留原联接备份；新联接和用户 PATH 核对后才报告切换成功。
遇到同步移动或 PATH 写入错误，安装器尝试恢复原联接和原始用户 PATH（包括值类型或原来不存在）。
恢复失败会保留尚未恢复的备份联接并提示，不会删除已安装版本或覆盖不明当前联接。
这不是断电恢复或 Windows 原子事务，也不覆盖其他应用并发编辑用户 PATH 的情况。
桌面刷新在提交后单独尽力通知；若新终端未读到更新，重新登录再检查命令解析。

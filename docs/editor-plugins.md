# Wang 编辑器与网页 API

> Wang Script：`*.script.wang` 沿用 .wang 高亮；命令行 `wang format` 按该后缀识别脚本。现有单文档语义服务仍按普通模块工作，不能承诺隐式变量跳转、重命名或嵌入式格式化。脚本检查请用 `wang script --check`，逐行入口另加 `--each`。

四个仓库是 Wang 主仓的一部分，使用 Git 子模块锁定源码。它们不放在 `libraries/`。已有克隆在主仓根目录执行：

```powershell
git submodule sync --recursive
git submodule update --init --recursive
git submodule status
```

| 用户入口 | 安装方式 | 可用范围 |
|---|---|---|
| [Rider / IntelliJ IDEA](https://github.com/neko233-com/wang-jetbrains) | Settings → Plugins → 齿轮 → Install Plugin from Disk，选 `wang-jetbrains-版本.zip`，不用解压 | 平台 262+，启用 TextMate Bundles；Tools / 编辑器右键 / Find Action 提供格式化、定义、文件内引用和局部重命名 |
| [VS Code](https://github.com/neko233-com/wang-vscode) | Extensions → Install from VSIX，选 `wang-lang-版本.vsix` | F12 定义、Shift+F12 引用、F2 局部重命名、悬停、大纲、格式化 |
| [OpenIDEA](https://github.com/neko233-com/wang-openidea) | Settings → Plugins → Install Plugin from Package File，选 `.oiplugin`；Code Style → Formatter → Plugin Formatters 选 Wang | 插件 API 1.21+，独立 Wasm 组件；语法高亮、定义、悬停、引用高亮、局部重命名、整篇格式化与解析器语法诊断（UTF-16 范围，支持 `.script.wang`）。不是 Open VSX；市场收录与签名步骤见[OpenIDEA 发布指引](openidea-marketplace.md) |
| [TypeScript](https://github.com/neko233-com/wang-typescript) | `npm install ./build/editors/1.0.0/neko233-com-wang-1.0.0.tgz`（按版本替换） | 浏览器及 Node ESM。用 `createWang(bytes)` 加载包内的 `dist/wang.wasm`，提供 highlight / symbols / symbolAt / definition / references / rename / format |

**Rider 优先。** 先在终端验证 `wang editor --help`，确认安装的是本次构建或更新版本的 CLI。未加入 PATH 时，在启动 IDE 之前把环境变量 `WANG_CLI` 设为 wang.exe 绝对路径。插件动作可在 Keymap 自行绑定按键，不接管 ReSharper 全局快捷键。VS Code 可用机器级 `wang.executablePath`，未配置且 PATH 找不到 CLI 时使用内嵌格式化器。网页和 OpenIDEA 不需要启动子进程。编辑器 Wasm 桥接为 [experimental]，不是运行 Wang 游戏的宿主。

## 格式和符号约定

- 唯一基准为 [formatter.rs](../crates/wang-core/src/formatter.rs)。四空格、去行尾空白、合并多余空行，不重排 import，不重写表达式，不修改多行字符串内部内容。格式化前后均解析；不通过时不写回。仅整篇格式化。
- 插值表达式里嵌套的普通字符串、原始字符串以及多行字节字面量，均按原始词法范围保留，换行两侧的空格、制表符和 LF／CRLF 也是内容。结束引号后的代码仍参与后续行的缩进计算。`wang format 文件.wang --check` 不写文件；有改动时非零退出，写入并再次检查后应返回 0。
- [editor.rs](../crates/wang-core/src/editor.rs) 直接处理内存快照，不执行项目、下载依赖或调用构建钩子。按声明、块作用域、类型和部分已知接收者解析。输入语法不完整时保留词法高亮，不提供假位置。
- 命令 `wang editor --offset N [--rename NAME]` 从 stdin 读源码。起点为 0，单位 UTF-16，必须落在符号内的 Unicode 标量边界。UTF-16 代理对中间的位置会在查询或验证重命名前直接拒绝；混合宽度、原始 CRLF 与开头 BOM 仍按 stdin 中的实际 UTF-16 码元计数。输出一行：种类、名称、声明起点、各引用起点（制表符分隔）。失败退出非零；命令仅验证候选名、返回位置，不直接改文件。
- 重命名只改当前绑定及其使用，包括字符串插值，不动注释、普通字符串或被遮蔽的同名变量。构造表达式中的类型名只指向本模块类型声明，不会成为同名局部变量的引用；带模块限定的外部构造不猜测指向本文件的声明。保守拒绝文件中已出现的其他标识符、保留名和关键字。跨文件引用、重命名公开 API、提取方法、移动类、完整 LSP、语义补全和类型级实时诊断均为 [planned]；OpenIDEA 插件已接入解析器语法诊断（稳定诊断码 + UTF-16 范围）。
- 对不含导入、检查通过的单文档，`Motion.Move(raw) if (raw > 0) => raw` 中的三个 `raw` 属于同一个局部绑定。重命名只返回该分支内的位置，不影响其他分支的同名绑定，也不改构造器或枚举成员名。`_` 是弃元，不能作为该绑定的重命名目标。无法证明时不猜测绑定，不加载其他文件。
- Rider / VS Code 共用 `source.wang`，包括类型全称、类、枚举、接口、函数声明和调用、字段、注解、数字、注释、原始字符串、插值。正则高亮不表示已完成类型推断。

## 构建、验证和更新

使用 pwsh 7.4+、稳定 Rust、Node 22+、npm、JDK 25+ 和 Rider 安装根目录（含 product-info.json、lib 和 plugins）。Windows 还需 MSVC 和 Windows SDK。构建脚本从指定的 OpenIDEA 提交获取 SDK 并校验 SHA256；更新 SDK 时同时审查 API、版本限制、提交号及校验值。

```powershell
rustup target add wasm32-wasip2 wasm32-unknown-unknown
cargo test -p wang-core --lib editor::
pwsh -NoProfile -File ./editors/build.ps1 -IdeHome "D:\IDE\Rider"
```

输出在 `build/editors/<工作区版本>/`。脚本用真实 Wang CLI 测试 Rider、VS Code 桥接，运行 OpenIDEA 单元测试、TypeScript Wasm 测试并验证包结构。手动验收：打开 `examples/Hello.wang`，从 total 使用处跳到声明，重命名后检查字符串插值、撤销，再对语法错误输入执行格式化，原文应不变；OpenIDEA 语法错误输入应显示对应诊断，修复后消失。

OpenIDEA 插件独立仓库为 [`neko233-com/wang-openidea`](https://github.com/neko233-com/wang-openidea)。开发时先推子仓库，再更新主仓 `editors/openidea` gitlink；当前 OpenIDEA Wasm 组件是 Rust SDK 胶水层，社区注册表收录需发布者签名与 GitHub 登录，完整步骤见 [OpenIDEA 市场发布](openidea-marketplace.md)。直接由 Wang 语言编译插件 WebAssembly 仍受 `wasm32-wasip2`/WIT 后端缺失阻塞，不得写成已完成。

[插件工作流](../.github/workflows/editors.yml) 在相关变更及每周检查时按最新稳定版 Rider SDK 编译；Dependabot 每周检查 gitlink 并提出更新 PR，不自动合并。维护者先推子仓库，再提交主仓 gitlink。CLI 与包的发行版本来自根 Cargo 元数据。发布流程把四种包及 `updatePlugins.xml` 加入同一份草稿和校验清单，不自动公开。

JetBrains [自定义更新源](https://plugins.jetbrains.com/docs/intellij/custom-plugin-repository.html) 必须先有公开 HTTPS 索引和对应 ZIP。维护者发布并设为 Latest 后，确认 `https://github.com/neko233-com/wang/releases/latest/download/updatePlugins.xml` 可访问，再添加到 Manage Plugin Repositories。是否自动安装由 IDE 设置决定。磁盘安装不等于已订阅。VS Code、OpenIDEA 和 npm 目前按版本手动安装，未接入市场自动发布。不得把本地打包、CI 或生成索引写成已上架。

GitHub 统计与 IDE 识别相互独立。按 [Linguist 贡献规则](https://github.com/github-linguist/linguist/blob/main/CONTRIBUTING.md#language-extension-and-filename-usage-requirements)，常规源码扩展名需要过去一年索引至少 2,000 个非 fork 公开文件，且分布于不同作者和项目。达到门槛后再准备语言元数据、样本与 TextMate 语法；不以批量生成文件凑数。
## Agent CLI：语义重命名预览

```text
wang refactor rename path/to/package --file src/main.wang --at-byte 142 --to Reload
```

CLI 在明确指定的本地包根（必须含 `wang.toml`）检查入口及实际文件导入图。
`--file` 是使用 `/` 的准确包内路径；`--at-byte` 是定位到函数名词元内部的
零起点 UTF-8 原始字节偏移，不是编辑器的 UTF-16 坐标。可从声明或任何受检
直接调用选中普通顶层函数；跨文件调用仅改别名后的函数名。
同名的其他定义、注释、字符串和别名不改。

stdout 是一行 `wang-refactor-rename/1` JSON。成功时 `plan` 包含作用域、声明位置、
`snapshot_sha256`、全部受查输入及其 SHA-256（缺失的 `wang.lock` 为 `null`）、
以及按相对路径排序的 `files`。每个文件包含 `base_sha256`/`result_sha256` 和
按升序排列的原字节半开区间 `start..end`、预期原文 `old`、替换文 `replacement`。
这不是统一 diff，也不要求使用某一种编辑工具。Agent 应先核对仍是同一批输入，
然后在自己选定的工具中按倒序位置应用，并重新执行 Wang 检查。
可用 `--expect-snapshot SHA` 拒绝基于旧快照的操作。绝对路径不进回执。

该命令只生成计划，不写入源文件、锁、缓存或产物，不运行钩子、程序或 Git。
它在内存重解析和重查新图，对照选中声明和调用的确切绑定并重读原快照；
但不是磁盘事务，也不覆盖包外或未加载的调用者。首版拒绝包依赖导入、
重定向、错误项目、入口公开 ABI、更改可见性、目标函数值引用、动态反射、
外部绑定、方法、泛型目标，以及已加载源码中可能引用旧名、却未被编译器证明的
位置（例如尚未实例化的泛型方法）；拒绝时退出 1，`plan: null`，
不输出部分编辑。若清单声明了安装式 Git 子包，即使没有导入它，也会在解析包依赖前拒绝。
最多检查 64 个源文件、每文件 1 MiB、源码合计 4 MiB，
配置和锁各 64 KiB，最多给出 2,048 处替换。原 `wang editor` 协议保持不变。
### 查找引用：先确认重构范围

```text
wang refactor find-usages path/to/package --file src/main.wang --at-byte 142
```

Agent 可以把返回的 `declaration.path`、`declaration.start` 作为 `--file`、`--at-byte`，把 `snapshot_sha256`、`snapshot_symbol_id` 分别传给 `refactor rename --expect-snapshot`、`--expect-symbol`，再指定 `--to`。即使同一图里另一个函数同名，符号不匹配也不会返回计划。两个标记只适用于这次检查的快照；它们不提供按 ID 查找、写入或应用权限。

这是重命名之前的只读查询，不需要先选择新名字。stdout 为一行
`wang-refactor-usages/1` JSON。成功的 `report` 包含函数名、单独的
`declaration`、按路径和 UTF-8 字节位置排序的 `usages`、同一份
`snapshot_sha256` 和全部受查输入的摘要。每个位置是
`{path,start,end}`，区间为零起点左闭右开。没有替换文或文件编辑。
从声明或任一已证明的调用查询，得到同一份结果。

这个命令复用上面的普通包及语义限制，只列出同一函数的完整受检直接调用。
如果已加载源码存在无法证明归属的可能引用，或 `--expect-snapshot SHA`
不再匹配，退出 1 并返回 `report: null`，不返回部分结果。它不能替代
跨包引用索引，也不判断将来选的替换名是否合法。可以把返回的快照摘要
交给 `wang refactor rename --expect-snapshot`，由重命名命令检查新名称及修改后的图。

### 导出补丁：交给 Agent 或人工审阅

```text
wang refactor rename-patch path/to/package --file src/main.wang --at-byte 142 --to Reload --expect-snapshot SHA --multi-file
```

使用同一次 `rename` 预览的定位、替换名和实际快照摘要。默认仍只接受一个改动文件；
只有显式加 `--multi-file`，才按包内路径排序返回同一已检查包的多文件 unified diff。
保留源码原始 UTF-8 与 LF／CRLF，仍只允许可直接写入 diff 头的普通相对路径
及完整文本行（每文件最多 4,096 行）。总补丁共享 256 KiB 上限。
整个图重查且完整补丁在内存通过后才写 stdout；快照过期、任何文件不支持或超限都
拒绝，不返回已生成的部分。命令不写源码、不执行项目或 Git、不应用补丁；stdout
写入故障不保证交付完整。它不扩大原语义重命名的包与符号作用域。

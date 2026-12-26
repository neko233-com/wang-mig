# OpenIDEA 插件收录与发布

Wang 的 OpenIDEA 插件源码在独立仓库 [`neko233-com/wang-openidea`](https://github.com/neko233-com/wang-openidea)，主仓通过 `.gitmodules` 的 `editors/openidea` 子模块锁定提交（先推送子仓库，再更新主仓 gitlink）。当前插件是 OpenIDEA Wasm 组件，提供 `.wang` / `.script.wang` 识别、高亮、整篇格式化、定义、悬停、引用高亮、局部重命名与解析器语法诊断。

## 1. 官方插件库 vs 社区注册表

OpenIDEA 有两套插件来源，流程不同：

| 渠道 | 仓库 | 规则 |
|---|---|---|
| 官方插件（`openidea.*`） | [`l0ng-ai/openidea`](https://github.com/l0ng-ai/openidea) `plugins/official/` | 由 OpenIDEA 维护者维护、官方构建并签名；新官方插件**先在 issue 提议**，经维护者接受后才进官方仓，不是直接提交第三方插件 PR |
| 社区/市场插件（`<publisher>.<name>`） | [`l0ng-ai/openidea-plugins`](https://github.com/l0ng-ai/openidea-plugins) | 第三方作者自己的仓库、自己的发布者 Ed25519 密钥签名；通过向注册表提 PR 上架，CI 校验后自动并入 OpenIDEA 市场 |

Wang 插件 id 为 `neko233-com.wang`，主体在 authors 自己的仓库，适用**社区注册表**频道；若未来希望成为 OpenIDEA 官方维护的 `openidea.wang`，按官方仓规则先开 issue 讨论，由其维护者决定是否接收，不把社区 PR 冒充官方收录。

## 2. 收录 PR 需要的材料

社区注册表 [`README.md`](https://github.com/l0ng-ai/openidea-plugins) 要求：

1. 公开源码仓库（当前 `https://github.com/neko233-com/wang-openidea`，MIT）且包由该源码构建；
2. README 说明功能与高风险能力用途——本插件**不需要任何 `network:` / `process:` / `fs` / secrets 权限**（仅编辑内存文档）；
3. `plugin.toml` 使用 `<publisher>.<name>` 作为 id（`neko233-com.wang`），`categories = ["languages", "linters"]`，版本号与主仓一致（当前 `1.0.5`）；
4. 发布者公钥与 GitHub 所有者账号：`publishers/neko233-com.toml`；
5. 已用发布者私钥签名的 `.oiplugin` 包，随插件仓库 GitHub Release 发布，记录 SHA-256；`plugins/neko233-com.wang.toml` 指向该 Release 资产。

## 3. 需要账号/私钥的步骤（当前阻塞：gh token 已失效）

当前环境 `gh auth status` 显示活动账号 `Linabellbell` 的 token 失效，无法 fork 或创建 PR；且签名私钥必须由所有者本人生成并只保存在本机，**不得写入仓库、提交或聊天记录**。请按下面步骤在已登录环境执行：

1. **安装 OpenIDEA 工具**（任选其一）：
   ```sh
   # 从 OpenIDEA 最新 release 下载 openidea-plugin-<platform>
   cargo install --locked --git https://github.com/l0ng-ai/openidea ide-host --bin openidea-plugin
   ```
2. **重新登录 GitHub**：
   ```sh
   gh auth login -h github.com
   gh auth status
   ```
   需要的 GitHub 账号必须是对 `neko233-com/wang-openidea` 有写权限且能出现在注册表 `owners` 中的个人账号（组织账号不能直接作为 PR 作者）。
3. **生成发布者密钥一次**（私钥保存在仓库外，例如 `~/.config/wang/neko233-com.key`，绝不提交）：
   ```sh
   openidea-plugin keygen ~/.config/wang/neko233-com.key
   # 记下打印的 Ed25519 公钥，用于 publishers/neko233-com.toml
   ```
4. **构建并签名插件包**（主仓已通过 `editors/build.ps1` 准备 `build/editors/<version>/openidea/` 与 `plugin.wasm`）：
   ```powershell
   pwsh -NoProfile -File ./editors/build.ps1 -IdeHome "<OpenIDEA 安装目录>"
   ```
   将 `build/editors/1.0.5/openidea/` 暂存目录用 `openidea-plugin` 打包并签名（参数以工具 `--help` 为准），验证：
   ```sh
   openidea-plugin pack build/editors/1.0.5/openidea --key ~/.config/wang/neko233-com.key --publisher neko233-com
   openidea-plugin check neko233-com.wang-1.0.5.oiplugin
   shasum -a 256 neko233-com.wang-1.0.5.oiplugin
   ```
   注意：`openidea-plugin pack` 需要将 `plugin.toml` 中 `@VERSION@` 替换为实际版本（`editors/build.ps1` 已生成）。签名文件与 `.oiplugin` 都放在仓库外或 Release 附件，构建临时文件不入库。
5. **发布插件仓库 Release**（GitHub 网页或已登录 `gh`）：
   ```sh
   git -C ../wang-openidea tag -a v1.0.5 -m "Wang OpenIDEA plugin 1.0.5"
   git -C ../wang-openidea push origin v1.0.5
   gh release create v1.0.5 -R neko233-com/wang-openidea \
     neko233-com.wang-1.0.5.oiplugin --title "Wang OpenIDEA plugin 1.0.5" \
     --notes "OpenIDEA 1.21+; parser diagnostics; no network/process capabilities."
   ```
   记下资产的最终 URL 与 SHA-256（必须与第 4 步一致，上传后可用 `shasum -a 256` 重算）。
6. **Fork 注册表并准备两个 TOML**：
   ```sh
   gh repo fork l0ng-ai/openidea-plugins --clone=true --remote=false
   cd openidea-plugins
   git switch -c add-neko233-com-wang
   mkdir -p publishers plugins
   ```
   `publishers/neko233-com.toml`：
   ```toml
   name = "neko233-com"
   owners = ["<你的 GitHub 个人账号登录名>"]
   keys = ["<openidea-plugin keygen 打印的 Ed25519 公钥>"]
   revoked-keys = []
   ```
   `plugins/neko233-com.wang.toml`：
   ```toml
   repository = "https://github.com/neko233-com/wang-openidea"
   suggest = ["wang.toml"]

   [[versions]]
   version = "1.0.5"
   package = "https://github.com/neko233-com/wang-openidea/releases/download/v1.0.5/neko233-com.wang-1.0.5.oiplugin"
   sha256 = "<上传后的 .oiplugin SHA-256，小写十六进制>"
   ```
7. **运行注册表校验并提 PR**：
   ```sh
   python3 scripts/registry.py validate --base origin/main --author <你的 GitHub 登录名>
   git add publishers/neko233-com.toml plugins/neko233-com.wang.toml
   git commit -m "Add neko233-com.wang OpenIDEA language plugin"
   git push -u origin add-neko233-com-wang
   gh pr create --repo l0ng-ai/openidea-plugins --fill
   ```
   PR 正文按注册表模板填写：插件 id/源码仓库、功能与权限说明、勾选“由仓库构建并签名”和 `openidea-plugin check <package>` 通过。CI 下载包、校验 SHA/签名/`check` 后由维护者评审合入；合入后索引在一小时内并入 OpenIDEA 市场，IDE 可在 Settings › Plugins › Marketplace 搜索或 Rescan。
8. **可选：请求官方插件收录**：在 `l0ng-ai/openidea` 开 issue，说明 `openidea.wang` 的维护价值、对话法与格式化语义的长期同步方式；不要直接把社区插件 PR 到官方仓。只能由 OpenIDEA 维护者决定、构建和签名。

> 登录/凭据规则：私钥、token、认证材料不入库；如果只差 GitHub 登录或 Release 上传，先完成本仓库与主仓的代码/文档提交，再由所有者执行上面第 2、3、5–7 步即可。

## 4. 版本更新流程

- 插件版本跟随主仓 workspace 版本发布：先推送 `wang-openidea` 子仓库，再更新主仓 gitlink，最后在主仓打 `vX.Y.Z` 标签。
- 注册表新版本 PR 只新增/更新 `[[versions]]` 表，保留旧版本表（OpenIDEA 按 `engines.openidea` 选择可加载的最新版本）。
- 插件功能/权限变更时同步更新插件 README、主仓 `docs/editor-plugins.md`、`docs/change-records.md` 与 `CHANGELOG.md`。

## 5. 当前证据与边界

- 本地已验证：`cargo test --manifest-path editors/openidea/Cargo.toml` 3 passed；`cargo build --release --target wasm32-wasip2` 成功产出 `wang_openidea.wasm`（约 1.4 MB）。
- 尚未执行：`openidea-plugin pack/check` 签名、GitHub Release 上传、注册表 PR、OpenIDEA 宿主手动安装验收（需要上述账号/私钥或 OpenIDEA 桌面端）。
- 没有 `network:`/`process:`/文件/密钥权限；不提供项目级 LSP 或跨文件重构。

## 6. 目标：插件 WebAssembly 直接用 Wang 编写（当前 blocked）

用户目标要求插件本体（包括 WebAssembly）最终直接由 Wang 语言编写。当前实现的真实状态：

- 现有 OpenIDEA 插件是 **Rust SDK 胶水层**（`openidea-plugin` WIT 绑定 + `wang-core` 解析/格式化/编辑语义）编译为 `wasm32-wasip2` 组件；Wasm 二进制不是 Wang 编译器生成。
- Wang 当前 Wasm 能力仅是**实验性解释器 bundle**（`wang build --target wasm` 产出 `index.html` / `wang_wasm.wasm` / `bundle.json`，由 Rust 实现的解释器编译成 `wasm32-unknown-unknown` 加载 Wang 源码）；没有 component-model 目标、WIT world 导入/导出生成、OpenIDEA provider 导出 ABI、资源/变体映射或签名打包集成。
- 因此在现有编译器上无法诚实地产出“用 Wang 编写并由 Wang 直接编译成 OpenIDEA 插件 WebAssembly 组件”。已把该目标登记到 `PLAN.md` 与 `docs/change-records.md`（R-11），当前状态为 `[blocked]`，不把 Rust 胶水冒充 Wang 编写。

要落地该目标，需要按顺序补齐编译器能力：

1. `wasm32-wasip2` / component-model 后端：把 Wang 函数/结构/枚举/结果映射为 WIT 导出，并生成 component 包装与类型布局；
2. OpenIDEA SDK 的 Wang 绑定包（`openidea-plugin` 的 WIT world 声明、host call、资源句柄、UTF-16 文本范围），作为 Wang 扩展模块/内置绑定；
3. 把当前 Rust 中的 `editor.rs` / `formatter.rs` 单文档语义服务改为 Wang 实现（或在 Wang 中实现等价逻辑），并通过同一套规格/差分测试；
4. `wang build --target openidea-wasm` 或独立构建入口、能力审计、确定性产物与 `openidea-plugin check` 集成；
5. 在 OpenIDEA 宿主 Wasm sandbox 上用真实 `.oiplugin` 验证，再替换现有 Rust 胶水组件并同步注册表版本。

在此之前，保持 Rust 胶水版插件可用、可签名、可收录；每项编译器能力完成时在本文件与 `PLAN.md` 更新状态与证据，禁止提前宣称已完成。

# 原生构建迁移：Cranelift

Wang 已删除 wang2cpp、`build-cpp` 和 `--emit-cpp`。没有兼容别名，也不再导出 C++ 源码。已有脚本先按**消费的产物**分类，不要批量替换命令名。

| 需要的产物 | 当前入口 |
|---|---|
| 本机可执行程序 | `wang build examples/Hello.wang -o build/hello`（默认即纯 AOT 无插件宿主，`--plugins` 才嵌入热插拔宿主，`--no-plugins` 保留兼容）；默认与 `--target native` 都强制使用 Cranelift |
| 指定目标的可执行程序 | `wang build-bin <path> --backend native --target <triple>`；Win64 x64 内建 PE 链接、Linux 自动 `zig cc` 零预装工具链，其余见[目标工具链](cross-compilation.md) |
| 内嵌解释器的可执行程序 | `wang build-bin <path> --backend vm`，不是原生编译 |
| 热更归档（WBC `wanglib/1` 容器 `WANGWBC1`，运行时 `wbc/1`） | `wang build-lib <path> -o build/app.wanglib`，不是目标文件或静态库 |

原生验收须确认 `wang.pack.json` 的 `target` 为 `bin-aot`，运行该目录下的新产物，与 `wang run` 对照输出、退出码及必要的副作用。`build-bin` 默认严格原生；任何原生错误都不会退回 VM。旧 `--backend auto` 调用须改为默认原生、显式 `--backend native` 或显式 `--backend vm`。详见 [Cranelift 支持范围与插件边界](aot-cranelift.md)。

## Windows x64 桌面可执行文件

在本机 Windows x64 MSVC 上，`wang build-bin src/main.wang --backend native --no-plugins --mode app`
直接链接 GUI 子系统 PE。默认及 `--mode server` 仍为控制台子系统。两者都调用同一个
Wang `main`，只改变链接行为，不额外提供窗口宿主。显式托管 MSVC 路径也直接生成 GUI
子系统；无需在构建后修改 PE 头。其他平台、交叉构建和 VM 包不变。

<a id="consumers"></a>

## BlackEngine 消费边界：正式构建须迁移

**旧源码入口不能用于新的构建。** 仍依赖它的正式消费端尚未迁移；不提供旧工具或兼容开关作为前置。改用公开 Embed ABI 或受支持的原生产物边界，不能把原生可执行文件当成可嵌入的翻译单元。

- Android 的 `tools/pack-apk.wang.ps1` 给生成代码追加平台适配，再用 NDK 构建 `libblackengine.so`。
- iOS 的 `tools/pack-ios.ps1` 和 Windows 的 `tools/windows/build.ps1` 依赖旧源码接口；重载、快照和预算脚本也需改用正式接口。Web 调用方不在当前交付范围。

Windows 已有[真实基础 player 源码的嵌入 ABI 探针及迁移映射](blackengine-windows-embed.md)，没有改动正式 player 脚本，也没有完成发行安装。

迁移后须用真实游戏验证打包、宿主入口、状态读取和重载。现有[移动 VM 方案](mobile-hot-update.md)并未替这些脚本完成迁移。Wang 离线 Playground APK 使用 WebView + Wasm，不能作为 BlackEngine 的验证证据。

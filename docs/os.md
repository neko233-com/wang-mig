# os — 进程环境、参数、时钟与 stdio 桥接

`os` 是内置官方包，`import os;` 不需要 `wang.toml` 依赖。环境变量经宿主钩子读取，嵌入方可注入假环境；`set_cwd` 受 fs 沙箱约束。

## API

| 函数 | 签名 | 说明 |
|---|---|---|
| `env` | `(name: string) -> string` | 读环境变量；未设置返回空串 |
| `env_all` | `() -> json` | 全部环境变量，`[key, value]` 对数组 |
| `args` | `() -> List<string>` | 命令行参数，不含启动器可执行文件；解释器跳过 `wang.exe` 与脚本路径，native 产物只跳过自身 exe（详见下方“命令行参数语义”） |
| `cwd` | `() -> string` | 当前工作目录；Windows 解释器将启动目录的 8.3 短名展开，与默认沙箱根使用同一规范形式 |
| `set_cwd` | `(path: string) -> void` | 切换工作目录；目标必须在沙箱根内，否则 `SandboxViolation` |
| `exit` | `(code: int64) -> void` | 以指定退出码终止宿主进程；仅 CLI 入口使用，测试禁止调用 |
| `now_ms` | `() -> int64` | 墙钟 epoch 毫秒 |
| `monotonic_ms` | `() -> int64` | 单调时钟毫秒，不回退，与墙钟无关 |
| `locale` | `() -> string` | 宿主/环境注入的 locale（`LC_ALL` / `LC_MESSAGES` / `LANG`，缺省 `C`） |
| `stdio_write` | `(stream: string, text: string) -> void` | 写 `"stdout"`（默认）或 `"stderr"` |
| `platform` | `() -> string` | `windows` / `linux` / `macos` |

## 环境变量（原生对齐已写待验）

`os.env_all()` 返回由两个字符串组成的数组的列表，例如 `[["LABEL", "中文=a"], ["EMPTY", ""]]`。只在首个等号处分割，保留值中的等号和空串；不保证顺序。Windows 原生后端通过宽字符 API 读取，转为 UTF-8。解释器和 Cranelift 枚举时都不返回以 `=` 开头的盘符工作目录伪变量。`os.locale()` 的确定性契约是**宿主/环境注入**：取第一个已设置的 `LC_ALL` / `LC_MESSAGES` / `LANG`（包括显式空串），三者均缺失才返回 `C`。嵌入宿主通过环境钩子注入目标语言环境；命令行走进程环境。它不承诺读取 OS UI 语言（Windows `GetUserDefaultLocaleName` 等），Web/引擎目标按 [平台能力矩阵](platform-capabilities.md) 通过宿主环境桥接。不要把真实环境变量写入日志。

## 独立程序与进程状态

标准流写入不自动添加换行。单调时钟用于计算间隔，不能换算为时间戳。只在独立子进程验收 `os.exit`，避免终止测试宿主。

### 工作目录和沙箱根

`os.set_cwd("reports")` 改变的是**整个进程**的工作目录，不会把沙箱根改成 `reports`。相对沙箱路径仍从固定根解析，不从上一次切换后的目录解析。应在启动并发工作前完成切换。

```wang
import os;

fn main() {
    // 假定根目录下已存在 reports 和 cache 两个同级目录。
    os.set_cwd("reports");
    os.set_cwd("cache");
    os.set_cwd("."); // 回到沙箱根，不是 cache
    Io.Println(os.cwd());
}
```

要分支处理错误，用 `Sys.OsSetCwd(path)` 读取 `ok`、`kind`、`message`、`path`、`value` 信封；`os.set_cwd` 是失败即 panic 的便捷接口。操作不会创建目录，也不改变读写等文件能力。空路径为 `InvalidPath`，越界、链接祖先和链接叶子为 `SandboxViolation`，缺失目录为 `NotFound`，普通文件为 `IoError`。失败后 cwd 保持不变。

源码和归档由 VM 解释执行，可在启动前用 `WANG_SANDBOX` 指定可信根。Windows x64 自链接程序的文件运行时不读该变量，首次取根时使用当前目录；应在预期根目录中启动程序。原生路径编码和错误信封需按平台单独验证，见 [fs](fs.md)。

[os_cwd.rs](../crates/wang-cli/tests/os_cwd.rs) 在独立的源码和归档子进程中覆盖默认根与显式根，Windows 缺少创建符号链接权限时单列未执行场景。原生默认根与退出码见 [cli_tools.rs](../crates/wang-cli/tests/cli_tools.rs)。

## 平台差异

| 能力 | Windows | Linux | macOS | 备注 |
|---|---|---|---|---|
| 环境变量读取 | ✅ | ✅ | ✅ | 经宿主 `env` 钩子；`env_all` 走本机环境 |
| 命令行参数 | ✅ 解释器 / ✅ native(Win) | ✅ 解释器 / ✅ hosted native x86_64 | ✅ 解释器 | macOS native 未实测 |
| cwd / set_cwd | ✅ | ✅ | ✅ | `set_cwd` 过沙箱 containment 校验 |
| 墙钟 / 单调时钟 | ✅ | ✅ | ✅ | 单调时钟进程内基准 |
| locale | ✅ | ✅ | ✅ | [implemented] 宿主/环境注入契约（env 优先，缺省 `C`）；Web 经宿主环境桥接 |
| stdio 桥接 | ✅ | ✅ | ✅ | 复用宿主 `print` / `eprint` |
| `exit` | ✅ | ✅ | ✅ | 直接终止宿主进程 |

## 命令行参数语义

`Os.Args()` 暴露的是“传给脚本/产物的参数”，永远不含启动器可执行文件本身。

- **解释器** `wang run script.wang -- a b`：进程 argv 为 `[wang.exe, script.wang, a, b]`，`Os.Args()` 返回 `[a, b]`（`skip(2)`，跳过 `wang.exe` 与脚本路径）。
- **native AOT 产物**（`build-bin --backend native`，Windows x64）：进程 argv 为 `[product.exe, a, b]`，`Os.Args()` 返回 `[a, b]`（`skip(1)`，只跳过自身 exe）。
- Windows freestanding 从 `GetCommandLineA` 解析命令行。Linux hosted 在执行模块初始化前从 `main(argc, argv)` 采集，跳过自身。Kiri 已实测空串、含空格参数和中文。

### Linux 子进程

`os.exec(program, argv, cwd)` 在 Linux musl native 使用 `posix_spawnp`，不经过 shell；空 cwd 表示继承。标准输入接空设备，同时读取 stdout/stderr，返回 `{code, stdout, stderr}`。启动失败返回 -1 和诊断，非零退出码不改写。原生每路上限 16 MiB，超出继续排空并报错；没有超时。仅运行可信程序，子进程可使用宿主权限。macOS native 已接入同一路径，指定 cwd 需要 macOS 10.15+，实机验证待补。

### native 透传冒烟

`examples/ArgsSmoke.wang` 打印 `argc=<n>` 与每个 `argv[i]=<value>`。解释器与 native 产物逐行对齐：

```powershell
# 解释器（脚本参数必须放在 `--` 之后）
.\target\debug\wang.exe run examples\ArgsSmoke.wang -- --mode bench

# native 产物
.\target\debug\wang.exe build-bin examples\ArgsSmoke.wang --backend native --no-plugins -o build\args-smoke
.\build\args-smoke\ArgsSmoke.exe --mode bench
```

两边均应为：

```text
argc=2
argv[0]=--mode
argv[1]=bench
```

> **已知 CLI 体验缺口（parity gap）**：`wang run script.wang --mode x` 会被 CLI 参数解析拒绝（`unexpected argument '--mode'`），必须写成 `wang run script.wang -- --mode x`，`--` 之后的参数才透传给脚本。native 产物没有这层 CLI，直接把参数传给 exe 即可。

## 示例

```wang
import os;

fn main() {
    Io.Println("platform=" + Os.Platform());
    Io.Println("cwd=" + os.cwd());
    Io.Println("args=" + Os.Args().len());
    os.stdio_write("stderr", "diagnostic line\n");
}
```

## 回归

```powershell
.\target\debug\wang.exe test crates\wang-core\stdlib\tests\Os.test.wang -j 4
```

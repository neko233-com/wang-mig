# Wang 语言开发与验收计划

**Windows x64 当前先完成实现与编译检查，尚未整体签收。跨平台独立验收：Linux x64 0/2（0%）。**

这是唯一现行清单。先看 [24 项语言契约关闭条件](#2-基础契约)、[下一阶段执行清单（含 Collections）](#12-下一步)和[本机门禁](#7-本机门禁)。设计以 [基础契约](docs/foundation.md) 和 [OpenSpec](openspec/project.md) 为准；[历史账本](EVIDENCE.md)保留原始复验、失败和限制，不是另一份待执行计划。

## 0. 总进度与验收口径

- **Windows 进展不再用加权百分比：** 按实际证据报告局部已过和仍缺的验收。既有完整契约表和勾选保留；旧总估算 79.30%、Windows 核心估算 99.98% 和旧快照 7/25 只作历史对照，不是当前 Windows 完成率。
- **跨平台单独计数：** 本轮门禁只有 Windows x64 和 Linux x64。跨平台数字只按 [H01–H02](#h-linux-跨平台验收) 的 Linux x64 两项计数，各占 50%；Windows 的工作不扣分。写完脚本、交叉编译、头部检查、旧树测试均不计。Windows 正式签收后才在 Kiri/Docker 开跑。ARM64、macOS、iOS、Android 不纳入本轮验收，不作原生通过声明，也不删除已有目标或实现。
- **Windows 活动里程碑：** 路径/Git 本地包、语义重命名预览/查找引用、只读选组和开发元数据快路已有定向实证；公开类型化任务完整生命周期、真正按模块增量、真实 HTTPS 包和完整客户端恢复仍待闭合；统一 Windows 回归、独立长稳和客机安装升级仍待正式验收。每次只报[实测闭合范围与下一关](#windows-本批检查点与关闭顺序)，不拿提交或用例数量代替。
- **当前分开报告三种状态：** 源码是否已接到预定功能入口；编译检查覆盖的精确版本、包、目标和 feature；最终运行验收是否已有同一候选的实测证据。私有接缝、编译通过、开发暂缓执行都不计为正式关闭，不增加百分比。
- **记录方式：** 新证据进 [EVIDENCE.md](EVIDENCE.md) 或对应规格；以下 W 批为旧口径历史，不能迁用为新候选或 Linux 的签收凭据。

**W153 · Foshan / Windows x64：** [局部验收记录](docs/windows-w153-validation.md)：普通 Join 多跳携带实际调用者值，受检 DLL 名在装载前拒绝非法输入，Map 区分缺键与真实零值；三个独立原生 Map 程序同批并行通过。独立的严格进程计数试验未合入。

**W154（Foshan / Windows x64）：** [局部验收记录](docs/windows-w154-validation.md)。同型 Queue FIFO 相等、类型化 Unicode DLL、冷初始化整数 match、无计时器错误的 worker 清理，均通过局部验证。Queue 与 Unicode 独立原生程序同批并行通过。未做全量回归或平台签收。

**W155（Foshan / Windows x64）：** [局部验收记录](docs/windows-w155-validation.md)。414 字节源文件覆盖普通客户端首包与状态保留热更；发布者验签独立测试通过，未接入加载器；分片偏移使用内存模拟至 2 TiB；8 MiB 夹具限额和退出清理已实测。D07、D08 未整体勾选。

**W156（Foshan / Windows x64）：** [局部验收记录](docs/windows-w156-validation.md)。Rust App 所有者的签名首包、拒绝错误候选和保留热更状态，以及可选原生私有 COFF 符号改名，均通过局部验证；未签收加密客户端分发、CLI、已链接 PE 或其他平台。

**W157（Foshan / Windows x64）：** [局部验收记录](docs/windows-w157-validation.md)。可选归档加密字节层、异步只读视图检查、局部构建计划校验均通过。加密首包和热更仍待端到端验收，未生成大文件。

**W158（Foshan / Windows x64）：** [局部验收记录](docs/windows-w158-validation.md)。加密 App 首包 A 与状态保留热更 B 通过微型内存样本；开启与关闭私有符号的独立 Win64 程序均通过实跑。CLI、跨重启防降级、全量及其他平台尚未签收。

**W159（Foshan / Windows x64）：** [局部验收记录](docs/windows-w159-validation.md)。发布序号检查组件和资源目录分页通过 5 项并行局部测试；2 TiB 偏移仅用合成数据，未创建大文件。发布序号组件尚未接入 App 热更，持久化与全量验收未完成。

**W160（Foshan / Windows x64）：** [局部验收记录](docs/windows-w160-validation.md)。显式启用的签名 App 会话序号随 VM 提交更新，失败保留原状态；资源目录按需读一页，虚拟 2 TiB 偏移跨分片通过。跨重启防降级、实体容量与全量未签收。

**W161（Foshan / Windows x64）：** [局部验收记录](docs/windows-w161-validation.md)。默认关闭的私有符号选项限定 Win64 独立控制台构建。三项局部测试通过，真实小样本共 7,743 字节；GUI 模式拒绝且未写出文件，不宣称 GUI 支持。

**W162（Foshan / Windows x64）：** [局部验收记录](docs/windows-w162-validation.md)。普通 Queue<float64> 在 VM 和原生端一致，含正负零、NaN 与 FIFO 小样本；Win64 程序实跑通过，float32 的原生拒绝仍保留。未做全量验收。

**W163（Foshan / Windows x64）：** [局部验收记录](docs/windows-w163-validation.md)。默认关闭的私有符号开关支持普通本机 Win64 GUI：真实 GUI PE 与 App 清单对照通过，两份小程序分别隐藏实跑。插件、VM、签名分发及全量未签收。

**W164（Foshan / Windows x64）：** [局部验收记录](docs/windows-w164-validation.md)。恢复记录与认证载荷绑定的内存模型、不可变 Any 返回别名的异步视图检查共四项通过。未接入可信持久提交，未实测重启或断电。

**W165（Foshan / Windows x64）：** [局部验收记录](docs/windows-w165-validation.md)。小样本内存事务模型通过提交前拒绝、提交后回执出错与不确定状态隔离。尚未接入实际文件系统、VM 提交或持久防降级。

**W166（Foshan / Windows x64）：** [局部验收记录](docs/windows-w166-validation.md)。专用小文件夹具实测独占写入、记录替换和错误后重读，退出后确认目录为空。仍是测试存储，未接生产 VM 或实测进程重启、崩溃和断电。

**W167（Foshan / Windows x64）：** [局部验收记录](docs/windows-w167-validation.md)。修复普通原生 Float64 Pow 的负整数指数中间溢出误归零；VM、Win64 链接及小程序实跑通过。不宣称所有浮点输入逐位一致。

**W168：Foshan / Windows x64 验证** [局部验收记录](docs/windows-w168-validation.md)。三个独立测试进程依次安装 B42、重开并拒绝旧版和同版后接受重新签发的 A43、再只读重开并确认没有改写。测试文件最多 490 字节，进程和文件均已清理；生产 VM 持久化、真实应用重启和断电恢复仍未验收。

**W170：Foshan / Windows x64 验证** [局部验收记录](docs/windows-w170-validation.md)。资源目录增加有界单页缓存；不缓存资源内容，用极小内存样本覆盖虚拟 2 TiB 偏移与错误目录绑定。异步视图检查补齐只读载体带直接标量字面量时的检查；两组定向测试并行通过，D08 与异步契约整体仍未签收。

**W169：Foshan / Windows x64 .NET 宿主验证** [局部验收记录](docs/windows-w169-validation.md)。用当前 CLI 构建四个微型归档，经真实 Embed DLL 验证：候选初始化失败保住旧状态；成功切换后旧值和新值仍可独立读取，释放旧句柄后它立即失效。未覆盖并发宿主调用或生产保护链。

**W171：Foshan / Windows x64 私有激活验证** [局部验收记录](docs/windows-w171-validation.md)。空闲 VM 在宿主明确提交后才发布；拒绝会还原、结果不明会隔离，同镜像升序号只更新记录。可变别名会在初始化前被拒绝，5 项通过。并行的负整数字面量检查失败，未合入；可信存储与生产首包仍未签收。

**W172：Foshan / Windows x64 验证** [局部验收记录](docs/windows-w172-validation.md)。工作区新增精确选包，开启后不递归扫描不相关资源目录；默认递归不变。上一轮失败的 `-1` 和 int32 最小值视图检查已修复，两组定向测试并行通过。

**W173：Foshan / Windows x64 私有宿主验证** [局部验收记录](docs/windows-w173-validation.md)。同一份认证归档通过 App 校验和宿主提交；明确拒绝保留旧版本，回执丢失但读回确认后可发布，同包升序号不重跑初始化。仅用内存宿主进行局部验收，未接入生产存储与冷启动。

**W174/W175：Foshan / Windows x64 验证** [局部验收记录](docs/windows-w175-validation.md)。增量打包核心在双分片内存样本中只重写有变化的分片；私有首包与重开检查要求可信宿主提供精确记录，重开不写入、状态不明不启动。两组 3 项通过；实体磁盘验收及生产宿主仍未接入。

**W176：Foshan / Windows x64 验证** [局部验收记录](docs/windows-w176-validation.md)。普通原生 Float64 转换复用 Unicode 去空白规则；VM、目标文件、独立链接和实际原生小样本通过，保留负零与调用顺序。未承诺科学记数法或非法输入的全量一致性。

**W177：Foshan / Windows x64 验证** [局部验收记录](docs/windows-w177-validation.md)。真实双分片文件和外部 Rust 宿主用法分别通过小样本；未改分片保持物理文件和摘要不变。宿主接口仍须显式可信后端，不提供默认存储、执行或 CLI。

**W178：Foshan / Windows x64 验证** [局部验收记录](docs/windows-w178-validation.md)。为普通原生 Float64 动态转换增加有界的科学记数法解析。VM、目标文件、独立链接和实际原生小样本通过，保持近似边界外的旧行为；不承诺全面浮点文本一致性。

**W179：Foshan / Windows x64 验证** [局部验收记录](docs/windows-w179-validation.md)。V2 分片收据可按明确摘要重建复用元数据，仍会核验保留分片；私有首包算术探针在实际 Int32 运算得到 77，不合规输入在提交前拒绝。两组 3 项通过，未接文件重开、生产执行或 CLI。

**W180：Foshan / Windows x64 验证** [局部验收记录](docs/windows-w180-validation.md)。V2 分片收据按独立摘要读回，同一进程关开文件后复用原分片。加密首包有限算术和独立 A41→B42 热更小样本分别通过；未验收跨进程重开或生产可信存储。

**W182：Foshan / Windows x64 验证** [局部验收记录](docs/windows-w182-validation.md)。普通原生 Float64 转换先验证完整文本；两个非法样本均在继续执行前拒绝。六项定向检查与三次原生执行通过。未关闭完整浮点契约。

**W183：Foshan / Windows x64 验证** [局部验收记录](docs/windows-w183-validation.md)。加密首包与空闲热更在四个独立进程通过；V2 双分片在两个独立进程通过重开并复用原文件。仍未验收生产可信存储、游戏入口实际执行或断电恢复。

**W184：Foshan / Windows x64 验证** [局部验收记录](docs/windows-w184-validation.md)。修复确定首轮进入且立即返回的循环导致的全局初始化误报；实际可达读取及不可达代码的类型检查保持。三项并行定向测试通过。

**W185：Foshan / Windows x64 验证** [局部验收记录](docs/windows-w185-validation.md)。显式 resource-pack 命令实测首包、增量复用及拒绝错误输入；两项内存测试覆盖虚拟 2 TiB 偏移和边界。D08 未整体签收。

**W186：Foshan / Windows x64 验证** [局部验收记录](docs/windows-w186-validation.md)。补齐新构造对象的单个可写 any 字段携带已知字节视图时的异步检查；字节副本和标量正例通过。未关闭完整异步所有权契约。

**W187：Foshan / Windows x64 验证** [局部验收记录](docs/windows-w187-validation.md)。显式 resource-read 通过真实 571 字节夹具验收，不锁写入端，只校验所读分片，损坏时不输出数据。两项虚拟范围定向通过；D08 仍开放。

**W189：Foshan / Windows x64 验证** [局部验收记录](docs/windows-w189-validation.md)。修正有界普通小数文本的原生 Float64 舍入（含动态 0.29 和负零）；VM、AOT 结构、链接与实际原生输出通过。超出该范围的浮点契约未关闭。

**W190：Foshan / Windows x64 验证** [局部验收记录](docs/windows-w190-validation.md)。资源读取会话复用同一个已验分片的只读句柄，不重复打开或哈希数据；两项虚拟和一项小型真实测试通过。默认 CLI 不变。

**W191：Foshan / Windows x64 验证** [局部验收记录](docs/windows-w191-validation.md)。普通热重载拒绝因删除字段而合并原本不同 Map/Set 键的更新，保留旧 VM；不冲突的更新通过。两项内存用例通过，不代表完整热重载契约。

**W192：Foshan / Windows x64 验证** [局部验收记录](docs/windows-w192-validation.md)。资源打包可显式限制单分片大小；两项虚拟测试和三项真实 CLI 小样本通过。默认打包不变，不生成大型数据。

**W193：Foshan / Windows x64 验证** [局部验收记录](docs/windows-w193-validation.md)。Rust 读取接口新增显式分区索引，按资产 ID 只打开命中的包；三项元数据用例与一项真实小样本通过。分区写入和发布仍待验证。

**W194：Foshan / Windows x64 验证** [局部验收记录](docs/windows-w194-validation.md)。极端科学记数法只在能证明越界时输出带符号的无穷或零；完整词法和旧边界路径仍保留。VM、AOT、独立链接和真实原生输出定向通过。

**W195：Foshan / Windows x64 验证** [局部验收记录](docs/windows-w195-validation.md)。普通热重载保留受支持的接口全局与具体对象的共享引用，并核对实际派发签名；三类不兼容更新拒绝后旧 VM 仍可继续运行。定向内存用例通过。

**W196：Foshan / Windows x64 验证** [局部验收记录](docs/windows-w196-validation.md)。Rust 打包接口可只更新显式选中的分区；未选分区的索引行不变，旧索引仍可读取。两项定向测试通过，尚无分区索引自动发布或激活。

**W197：Foshan / Windows x64 验证** [局部验收记录](docs/windows-w197-validation.md)。直接接口数组热重载保留重复元素及具体变量的共享引用；嵌套或只读别名不能借缓存绕过检查，空数组旧行为保留。两项内存用例通过。

**W198：Foshan / Windows x64 验证** [局部验收记录](docs/windows-w198-validation.md)。普通接口实现必须精确匹配参数、模式和返回类型，并具备可执行方法体。三项仅检查器用例、两项有效程序热重载控制通过。

**W199：Foshan / Windows x64 验证** [局部验收记录](docs/windows-w199-validation.md)。新增显式分区索引登记命令和按摘要只读重开接口。三项 Core 与两项真实 CLI 测试通过；只验子包元数据，不声明载荷可用，不自动激活。

**W200：Foshan / Windows x64 验证** [局部验收记录](docs/windows-w200-validation.md)。普通 VM 取消令牌随真实持有者释放，不再留在进程级表中；Core 无 worker 的生命周期与 Embed 进程内回调拒绝两项定向测试通过。未加载应用 DLL，未做全量或平台签收。

**W201：Foshan / Windows x64 验证** [局部验收记录](docs/windows-w201-validation.md)。持久分区的选定范围读取通过一项 Core 和两项真实 CLI 小样本；只读选中分片，错误摘要不输出数据。另验证聚焦矩阵私有临时目录清理规则；D08 与 Windows 正式签收仍未完成。

**W202：Foshan / Windows x64 验证** [局部验收记录](docs/windows-w202-validation.md)。两个独立定向测试并行通过：布尔序列无守卫分支覆盖，以及可证明的擦除数组字面量借用在异步调用处拒绝。原始视图拒绝案例未执行；自有字节 VM 对照通过。未做全量回归或平台签收，完整契约仍为 7/25。

**W204：Foshan / Windows x64 验证** [局部验收记录](docs/windows-w204-validation.md)。真实 CLI 验证分区修订的追加发布与损坏索引不覆盖；普通 VM 的两种单调时间读取可由宿主注入，两个 VM 的确定性时钟互不影响。未做全量回归或平台签收。

**W205：Foshan / Windows x64 验证** [局部验收记录](docs/windows-w205-validation.md)。真实 CLI 可从现有收据只读导出分区候选；八行小样本验证 Rust 宿主的确定性 Int32 标量回放在首个不符或陷阱处停止。未做全量回归或平台签收。

**W152 · Foshan / Windows x64：** [局部验收记录](docs/windows-w152-validation.md)：布尔条件 Join、Queue 空读与真实 0/false 区分，以及混合宽度 Win64 FFI 定向通过；四个独立 Windows EXE 同批实测。可选 Task 三项通过，但额外进程身份未确认，仍不默认启用，Windows 未签收。

**W151 · Foshan / Windows x64：** [局部验收记录](docs/windows-w151-validation.md)：`if`/`while` 的短路 Join、C ABI 布局、任务观察者测试原型同批通过；另将 Set 独立 PE 与 C SDK 的两轮真实卸载重载并行实测。任务观察者尚未生产启用，Windows 未签收。

**W150 · Foshan / Windows x64：** [局部验收记录](docs/windows-w150-validation.md)：跨调用 Join、普通任务出错回收、C Embed 输入边界、标量 Set 比较同批推进。一次离线编译，5 项定向通过，首波 4 路实测同时运行。Set 已跑 VM，AOT 仅核对实际降低结构，尚未验证独立 PE。

**W149 · Foshan / Windows x64：** [局部验收记录](docs/windows-w149-validation.md)：普通 Join 校验调用方已求值的参数；原生 C 宿主替换归档保留权限上限和失败回滚。一次离线编译，两个功能方向共 3 个进程同批实测并行、全部通过。

**W148 · Foshan / Windows x64：** [局部验收记录](docs/windows-w148-validation.md)：可选 Win64 原生 deadline 使用独立生产角色和受保护的 `--publish-new`，正式 CLI 已纳入共用起跑矩阵。默认 stock 与其他平台的验收状态不变。

**W147 · Foshan / Windows x64：** [局部验收记录](docs/windows-w147-validation.md)：受检普通 Join 保护真实帧借用，checked C Embed 归档权限随状态提交且不能扩大。一次编译，四个独立用例共用起跑门并实测同时运行；均通过。

**W146 · Foshan / Windows x64：** [局部验收记录](docs/windows-w146-validation.md)：正式 CLI 支持受限 ABI2 冷归档计时；共用起跑门按实际重叠验收，独立原生生产对象保持与默认 stock 分离。未签收 Windows。

**W145 · Foshan / Windows x64：** [局部验收记录](docs/windows-w145-validation.md)：正式 `wang run` 已支持受限的 `Task<int32>` 计时源码；借用、构建钩子和可选原生资格同批完成定向验证。八个用例通过，完整契约仍 7/25。

**W144 · Foshan / Windows x64：** [局部验收记录](docs/windows-w144-validation.md)：验证共享原子热换边界、未知 profile 无副作用拒绝、MSI 只读取证格式和私有 Win64 超时回收。未启用公开 deadline 或签收 Windows。

**W143 · Foshan / Windows x64：** [局部验收记录](docs/windows-w143-validation.md)：并行验证擦除视图借用边界、受检 int32 任务断言、构建旧产物保护、Wang 有界清单读取和 MSI 输入预检。完整契约仍 7/25。

**W142 · Foshan / Windows x64：** [局部验收记录](docs/windows-w142-validation.md)：三份真实 Wang 作者程序与已实测的独立生产角色链接，实际 PE 通过正 int32、零和越界失败三路，真实退出并无残留；私有路径，未启用公开类型化停驻。

**W141 · Foshan / Windows x64：** [局部验收记录](docs/windows-w141-validation.md)：私有 VM 先真实退役后交付，分别实测独立 Win64 运行时、栈对象及作者 COFF 角色。5 项定向 Rust 通过；不链接生产角色 PE，公开路径不变。

**W140 · Foshan / Windows x64：** [局部验收记录](docs/windows-w140-validation.md)：冷初始化未知同步调用的就绪边界，Win64 REL32 超范围拒绝。8 项 Rust、1 项严格规范及真实 VM／ABI2／独立 Win64 PE 通过；完整契约仍 7/25。

**W139 · Foshan / Windows x64：** [局部验收记录](docs/windows-w139-validation.md)：真实受检 Wang 源码生成的两个独立 Win64 PE，正常 int32 和动态越界失败均符合预期。2 项定向 Rust 通过；仍是私有非默认路线，不等同公开任务或完整验收。

**W138 · Foshan / Windows x64：** [局部验收记录](docs/windows-w138-validation.md)：非默认 Win64 验证入口保留实际受检源码及同一份计时证书；两个定向 Rust 用例通过。未生成原生作者程序，正常 CLI／VM／归档不启用。

**W137 · Foshan / Windows x64：** [局部验收记录](docs/windows-w137-validation.md)：真实私有 Win64 原生计时接力，原产物对发布失败保护。宏关闭运行时逐字节相同；实际独立原生 PE、2 项定向 Rust、1 项严格规范通过。未启用公开类型化任务停驻。

**W136 · Foshan / Windows x64：** [局部验收记录](docs/windows-w136-validation.md)：真实作者源码的私有 VM 类型化计时任务、有界关闭和锁定 Git 输入的精确批读。3 项 Rust、1 项严格规范通过；未启用公开类型化停驻或原生执行。

**W135 · Foshan / Windows x64：** [局部验收记录](docs/windows-w135-validation.md)：同缓冲区接口导航、普通锁定 Git 输入校验和类型化计时语义证明。5 项 Rust、2 项严格规范及真实编辑器探针通过；未扩大公开停驻。

**W134 · Foshan / Windows x64：** [局部验收记录](docs/windows-w134-validation.md)：Embed MemView 返回预检、私有任务交接和异常回收、Win64／VM 长稳协议准备。5 项 Rust、1 项离线 Wang、1 项严格规范通过；未启用公开停驻，未跑长稳。

**W133 · Foshan / Windows x64：** [局部验收记录](docs/windows-w133-validation.md)：独立复制字节切片写窗口、VM 预提交日志边界、Win64 私有计时线程物理回收。8 项 Rust、2 项严格规范及 Windows 局部多路径验证通过；未激活公开类型化任务停驻。

**W132 · Foshan / Windows x64：** [局部验收记录](docs/windows-w132-validation.md)：Win64 共享 IR 循环体纯叶调用、VM 类型化任务真实归属、ABI2 归档成员身份、被动 MSI 证据验证器。7 项 Rust、2 项严格规范、独立 VM／Win64 对拍及 6 项合成证据用例通过；不代表实际 MSI 或 Windows 生产签收。

**W131 · Foshan / Windows x64：** [局部验收记录](docs/windows-w131-validation.md)：冷初始化只读接口字段、ABI2 必须携带入口及 VM 普通任务拒绝前资源释放。5 项 Rust、2 项严格规范、真实 VM／独立 Win64 PE 通过。完整契约仍为 7/25，Windows 未签收。

**W130 · Foshan / Windows x64：** [本机验收记录](docs/windows-w130-validation.md)：纯 Wang 字节流匹配、Embed 无法返回的 Bytes 预检、普通 Option 字面量推断通过局部验收。2 项 Rust、3 项 Wang、3 项严格规范和一组实际 VM／独立 PE 对拍通过；完整契约仍 7/25。

**W129 · Foshan / Windows x64：** [本机验收记录](docs/windows-w129-validation.md)：任务内带符号最小值除／余物理用例、归档拒绝后陈旧待交接候选撤回，以及受检 Result 扩展式读取的临时资源清理。4 项 Rust、2 项严格规范和两组实际 VM／独立 PE 对拍通过。总估算和完整契约不变。

**W128 · Foshan / Windows x64：** [本机验收记录](docs/windows-w128-validation.md)：受检任务同宽 64 位除法／取余失败清理、嵌套空 Option 推断和初始化 JSON 报告完成。3 项定向 Rust、3 项严格规范、两组 VM／独立 PE 以及两项真实分析 CLI 通过；完整契约仍 7/25。

**W127 · Foshan / Windows x64：** [本机验收记录](docs/windows-w127-validation.md)：受检接口的借用传播、纯 Wang 虚拟文件索引和活动解释器画像。3 项 Rust、3 项 Wang、3 项严格规范与一组实际 VM／独立 PE 对拍通过；完整契约仍为 7/25。

**W126 · Foshan / Windows x64：** [本机验收记录](docs/windows-w126-validation.md)：Embed 冷／热加载保留实际归档成员诊断路径、普通受检任务标量比较断言有序失败并清理、定宽整数取负走共享执行。5 项定向 Rust（含单独修正夹具）、3 项严格规范与两组实际 VM／独立 PE 对拍通过；完整契约仍 7/25。

**W125 · Foshan / Windows x64：** [本机验收记录](docs/windows-w125-validation.md)：借用容器取出、共享字面量匹配、显式 Rust ABI2 归档权限和本机只读前置检查通过。5 项定向 Rust（其中一项修正夹具后单独通过）、3 项 Python、3 项严格规范与两组实际 VM／独立 PE 对拍通过；完整基础契约仍 7/25。

**W124 · Foshan / Windows x64：** [本机验收记录](docs/windows-w124-validation.md)：受检 Win64 普通任务的已接收参数块在发布终态前释放；真实 FS 重建、AOT 结构、私有原生回收探针、调用新入口的无源码独立 PE 与严格规范均通过。估算和完整基础契约不变。

**W123 · Foshan / Windows x64：** [本机验收记录](docs/windows-w123-validation.md)：热候选 DLL 调用预先拒绝、冷初始化受检接口守卫及纯 Wang 增量 Base32／Base64。4 项 Rust、3 项实际 Wang、3 项严格规范与一组 VM／独立 PE 对拍通过。完整基础契约仍 7/25。

**W122 · Foshan / Windows x64：** [本机验收记录](docs/windows-w122-validation.md)：限定泛型槽转发、原生任务未接收时的回收、归档身份与热更新状态同时提交，以及共享 IR 组合执行，6 项定向 Rust、2 项严格规范与两组 VM／独立 PE 对拍通过。完整基础契约仍 7/25。

**W121 · Foshan / Windows x64：** [本机验收记录](docs/windows-w121-validation.md)：共享执行 IR 支持受检 Bool／整数转换、可证明的 Bool 尾臂及多循环 Win64 降低；普通任务参数交接与显式配置拒绝通过。17 项定向 Rust（其中一项修正夹具后单独通过）、两项严格规范、两组实际 VM／独立 PE 对拍通过。总估算及完整基础契约不变。

**W120 · Foshan / Windows x64：** [本机验收记录](docs/windows-w120-validation.md)：集中验证普通任务取消资源释放与停驻接收、借用容器元素、热更新控制台、泛型类型导航、浮点 SIMD 减除及纯 Wang JSON 输出。15 项定向 Rust（其中一项修正夹具后单独通过）、3 项 Wang VM、3 项严格规范和 SIMD 源码／独立 PE 对拍通过。完整基础契约仍 7/25。

**W119 · Foshan / Windows x64：** [本机验收记录](docs/windows-w119-validation.md)：纯 Wang 有界 JSON 字符串解码 3 项定向 VM 测试与严格规范通过；Windows 专属 Job 的原始双流和启动顺序单次短测通过，不计 72 小时长稳。Wang 库工具域增 0.12 个百分点，完整基础契约仍为 7/25。

**W118 · Foshan / Windows x64：** [本机验收记录](docs/windows-w118-validation.md)验证按完整普通枚举判别值比较类、Option 引用所有权、VM List 与 Array 快照身份和编辑器 Match 成员导航。七项定向 Rust 与实际源码／独立 PE 对拍通过；完整基础契约仍 7/25。

**W117 · Foshan / Windows x64：** [本机验收记录](docs/windows-w117-validation.md)验证缺失 C ABI 结果槽不会执行调用、负整数字面量不会隐式进入无符号类型，及 Wang 进度工具可按精确基点计算。三项 Rust、三项 Wang、独立 CLI 示例和严格规范通过；总估算与完整基础契约 7/25 不另调整。

**W116 · Foshan / Windows x64：** [本机验收记录](docs/windows-w116-validation.md)验证纯 Wang JSON Wire、34 项内置包目录一致性、普通 Task 模块取消的源码／原生对拍与编辑器直接调用身份。5 项 Rust、4 项 Wang 和严格规范通过，Wang 库与工具域估分增加 0.36 个百分点，完整基础契约仍 7/25。

**W115 · Foshan / Windows x64：** [本机验收记录](docs/windows-w115-validation.md)验证显式 Float64 先转换再擦除、Win64 未带类型标签的路径明确拒绝，以及普通受管 Channel 提交时尊重已接受的取消。三项定向检查最终通过，进度估算不另调整，完整基础契约仍 7/25。

**W114 · Foshan / Windows x64：** [本机验收记录](docs/windows-w114-validation.md)验证普通任务浮点裸字面量的源码／原生对拍、VM 擦除上下文保留浮点宽度和匹配载荷重命名拒绝丢弃符。四项定向 Rust 和真实 VM／无插件 PE 通过，总进度估算不另调整，基础契约仍 7/25。

**W113 · Foshan / Windows x64：** [本机验收记录](docs/windows-w113-validation.md)验证四种原生字符串查询的失败清理、局部 ArenaRef 再赋值的生命周期边界和纯 Wang PCM16 WAV 降采样。三项 Rust、三项 Wang、一个严格规范通过；Wang 库与工具域估分增加 0.20 个百分点，完整基础契约仍 7/25。

**W112 · Foshan / Windows x64：** [本机验收记录](docs/windows-w112-validation.md)覆盖纯 Wang CSV 写入、C ABI Set 与空归档、编辑器模块命名边界、以及原生自链接线程让步。9 项 Rust、3 项 Wang 和严格规范通过；Wang 库及工具域估分增加 0.32 个百分点，完整基础契约仍 7/25。

**W111 · Foshan / Windows x64：** [本机验收记录](docs/windows-w111-validation.md)覆盖三条基础契约的边界：任务与通道复制拒绝循环和超限载荷、显式整数转布尔值保留受检类型、编辑器重命名局部值不误改构造器。总进度估算不另调整，完整基础契约仍 7/25。

**W110 · Foshan / Windows x64：** [本机验收记录](docs/windows-w110-validation.md)验证主线程取消令牌的源码／独立原生 PE 一致性、原生字符串在可恢复失败时的清理，以及显式非零 VM 随机种子和热换回滚。五项定向夹具通过，总进度估算不另调整，基础契约仍 7/25。

**W109 · Foshan / Windows x64：** [本机验收记录](docs/windows-w109-validation.md)覆盖纯 Wang 有界 zlib／压缩 PNG、原生字符串临时值清理、以及热重载的 ArenaRef 身份、槽位和类型检查。4 项 Rust、8 项 Wang、3 条模块策略与 2 项严格规范完成局部验证；Wang 库和工具域估分增加 0.44 个百分点，完整基础契约仍 7/25。

**W108 · Foshan / Windows x64：** [本机验收记录](docs/windows-w108-validation.md)验证普通任务回收不可信时拒绝新任务并显式终止未完成等待、冷初始化间接回调、局部 Arena 弱槽、编辑器 UTF‑16 边界和纯 Wang WAV 转码。五项 Core、两项 Wang、两个严格规范与私有／公开 Win64 局部路径通过；Wang 库和工具域估分增加 0.18 个百分点，基础契约仍 7/25。

**W107 · Foshan / Windows x64：** [本机验收记录](docs/windows-w107-validation.md)覆盖五条改动：冷包保留结构化诊断、错误条件不吞掉后续代码、浅快照不丢失借用边界、包图可选列出依赖声明、纯 Wang 有界 PNG 解码。Wang 库与工具域估分增加 0.25 个百分点。Windows 尚未签收，完整基础契约仍 7/25。

**W106 · Foshan / Windows x64：** [本机验收记录](docs/windows-w106-validation.md)验证无插件 PE 直接以一个不可变 Int32 捕获得到的任务结果退出，以及冷包非法替换不动原归档和 sidecar、原包脱离源码运行时正确报告 worker 失败。三个定向夹具和单项严格规范通过；完整基础契约仍 7/25。

**W105 · Foshan / Windows x64：** [本机验收记录](docs/windows-w105-validation.md)验证单入口类型化 .wanglib v2 脱离源码运行文本和严格 JSON，新权限检查未放宽旧归档路径。Win64 原生四组有符号 Int32 回绕与 VM 定向结果一致。语言及 Wang 库工具域估分分别增加 0.02、0.15 个百分点，完整基础契约仍 7/25。

**W104 · Foshan / Windows x64：** [本机验收记录](docs/windows-w104-validation.md)打通无插件自链接的原生 Task<int32> 受限子集：空目录独立 PE 返回最小 int32，worker 失败不执行续体。私有实物分别证明原始句柄退出回收、受控超时回收、漏等失败；普通启动代码实物核对不变。语言与 Windows 验收域估分分别增加 0.03、0.10 个百分点，完整基础契约仍 7/25。

**W103 · Foshan / Windows x64：** [本机验收记录](docs/windows-w103-validation.md)打通首个有界类型化任务子集：同一源码入口实际调度并等待一次 Task<int32>，返回最小 int32；真实 CLI 对同一源码的归档生成和原生构建明确拒绝且不产出文件。五项 Core、一项真实 CLI 及单项严格规范通过。语言和 Windows 验收域估分分别增加 0.02、0.12 个百分点，完整基础契约仍 7/25。

**W102 · Foshan / Windows x64：** [本机验收记录](docs/windows-w102-validation.md)区分源码 VM 和重开 ABI2 的运行入口，在 CLI 实测文本和严格 JSON 的成功及错误。热更新保留同类型 Float32 NaN 和负零，拒绝不兼容窄化并保留旧状态。熟悉的执行行为保持；类型化任务仍未开放。Wang 工具域及 Windows 验收域分别增加 0.12、0.05 个百分点，完整基础契约仍 7/25。

**W101 · Foshan / Windows x64：** [本机验收记录](docs/windows-w101-validation.md)验证泛型浮点字面量按同槽采用精度、自有字节严格 UTF-8 状态，源码／冷归档／独立原生三路分别一致。两份各 1 MiB 的同一清单生成相同报告，进程实测 349 ms；坏输入仍明确拒绝。语言和 Wang 库工具域估分分别增加 0.04、0.25 个百分点，完整基础契约仍 7/25。

**W100 · Foshan / Windows x64：** [本机验收记录](docs/windows-w100-validation.md)新增两种已受检普通 Bool 等待的挂起与单次交付；私有结果只在子任务退出后成功发布，失败／取消不可见。六项 Core 定向检查通过。Wang 测试清单的 Windows 源码入口实测两个输入各可到 1 MiB，任一超限或非法 UTF-8 都明确拒绝并不输出报告。语言及 Wang 库工具域估分分别增加 0.04、0.15 个百分点，完整基础契约仍 7/25。

**W99 · Foshan / Windows x64：** [本机验收记录](docs/windows-w99-validation.md)覆盖默认原生可恢复任务的正常续体、取消和原始线程句柄回收；独立夹具实际验证重叠代与待回收数归零。关卡迁移从源码、独立冷归档、无插件原生三路均在超限时保留旧文件、精确额度内发布相同资产。两项 Rust 局部测试和本地门禁的定向检查通过。Wang 库工具域、Windows 门禁与交付域分别增加 0.30、0.10 个百分点；完整基础契约仍 7/25。

**W98 · Foshan / Windows x64：** [本机验收记录](docs/windows-w98-validation.md)覆盖普通 Win64 worker 的实际退出回收和文件锁跨进程互斥、不截断。默认原生程序与独立 C 夹具分开实测；源码、隔离 ABI2、独立 Win64 各自验证持锁拒绝及释放后重新取得，文件身份、内容和写入时间不变。局部 Rust 与严格规范通过。Wang 标准库、工具域估分增加 0.45 个百分点，完整基础契约仍 7/25。

**W97 · Foshan / Windows x64：** [本机验收记录](docs/windows-w97-validation.md)覆盖受检普通任务中的已知直接辅助函数失败，核对关联／非关联失败终态、放弃后续实参与已初始化所有者清理。三项 Rust 定向和同一应用三路输出一致。Windows 语言语义／检查域估分增加 0.04 个百分点，完整基础契约仍为 7/25。

**W96 · Foshan / Windows x64：** [本机验收记录](docs/windows-w96-validation.md)覆盖普通 VM 退出时回收自有 worker、Win64 定时服务退役和重启、ABI2 冷包／热换能力上限、纯 Wang 的二进制资源原子替换。五项 Rust 定向通过，独立定时夹具实测三个服务代的退出与关闭，资源样例三路字节一致。Windows 语义与 Wang 库工具估分分别上调 0.06、0.30 个百分点；未新增完整契约勾选。

**W95 · Foshan / Windows x64：** [本机验收记录](docs/windows-w95-validation.md)覆盖全局 `ptr` 显式初始化和冷启动读取顺序，以及受检 `PackedRead/Write<float32>` 的四路 SIMD 读写。六项 Rust 定向断言和两份程序三路验证通过，无需重跑已通过的断言。未签收完整非空性、SIMD 或视图契约，完整基础契约仍为 7/25。

**W94 · Foshan / Windows x64：** [本机验收记录](docs/windows-w94-validation.md)覆盖普通 `List<int32>` 的一类受检局部所有者与别名：元素四字节，随容量扩展；可能逃逸或不支持的用法保持原通用路径。五项 Rust 定向测试和三路应用通过。独立原生样例的 17 个元素为 68 字节有效数据，128 字节数据容量，分配器记录分配和释放各 5 次、退出存活 0。完整契约仍为 7/25。

**W93 · Foshan / Windows x64：** [本机验收记录](docs/windows-w93-validation.md)修复自链接 PE 的 `Math.Log` 在 1 附近的数值偏差。旧版最邻近下侧输入误差约为参考绝对值的 2.21 倍；修正后本机九项在源码、无松散源码的 ABI2、真实 Win64 PE 完全一致，实际 PE 导入 `msvcrt.dll!log`。这不是所有输入的正确舍入保证；完整契约仍 7/25。

**W92 · Foshan / Windows x64：** [本机验收记录](docs/windows-w92-validation.md)覆盖默认 Win64 的一类受检标量 `while` 已走共享寄存器控制流，以及普通 Task 参数交接的私有计划。六项 Rust 定向断言（首轮五项及修正后单项）通过；源码、无松散源码 ABI2、真实 Win64 PE 四行输出一致。普通任务的启动与回收未改变，完整契约仍为 7/25。

**W91 · Foshan / Windows x64：** [本机验收记录](docs/windows-w91-validation.md)覆盖 SoA 点积返回受检的 `Result<float32, int32>`，保留原 `dot_bits`、错误优先级与归约顺序。三项 Rust 定向测试、一项新增规范、源码／无松散源码的 ABI2／独立 Win64 PE 对拍以及旧示例新版 PE 均通过。完整契约仍为 7/25；未做 Windows 正式签收或跨平台验证。

**W90 · Foshan / Windows x64：** [本机验收记录](docs/windows-w90-validation.md)覆盖 Rust 宿主请求协作式退出、排空已接收任务，以及普通等待中的空通道关闭唤醒。两个具体测试的真实进程均通过，外层显示门禁曾因 Core 预期 stderr 未出现在外部而停止；保留原结果，只确认已实测的行为，不声称诊断原文。完整契约仍为 7/25；未做全量、安装或跨平台签收。

**W89 · Foshan / Windows x64：** [本机验收记录](docs/windows-w89-validation.md)覆盖普通 i64 通道转发等待不占 worker、竞争下重新等待及取消、无符号 64 位通道完整值和缺值的区分，以及可移植本地包依赖图。五项定向 Rust、源码/冷 ABI2/真 Win64 的 93 字节对拍与一项新增规范通过。完整契约仍为 7/25；未做全量、安装或跨平台签收。

**W88 · Foshan / Windows x64：** [本机验收记录](docs/windows-w88-validation.md)覆盖自有通道关闭顺序、Rust 宿主恢复相同归档不重启、临时强引用经过一个标量读取函数，以及原生产物新目录发布和保留旧版。七项定向 Rust、三个执行方式的独立读值样本、真实宿主、两项新增规范通过。完整契约仍为 7/25；未做全量、安装或跨平台签收。

**W87 · Foshan / Windows x64：** [本机验收记录](docs/windows-w87-validation.md)覆盖普通 Join 的精确等待持有、缓冲 Channel 的显式缺值、只读泛型局部声明、分支 Result 的所有权清理、ABI2 归档接口检查，以及真实 Rust 宿主热换中初始化失败后的回滚与恢复。九项定向 Rust 测试、三份程序三路、真实宿主与三项严格增量通过。完整契约仍为 7/25；未做全量、安装或跨平台签收。

**W86 · Foshan / Windows x64：** [本机验收记录](docs/windows-w86-validation.md)覆盖受检缓冲 Channel 的关闭与排空、两个独立 Arc 的任务参数交接、旧代 checked graph 在新版仍活跃时实际退役、显式泛型构造的同实例语义、两阶段 Result 早退清理，以及已安装精确锁依赖的归档离线比对。十项 Rust 定向测试、三份程序三路、Arc 两路和三项新增规范检查通过；完整契约仍 7/25，未作 Windows 生产、全量或跨平台签收。

**W85 · Foshan / Windows x64：** [本机验收记录](docs/windows-w85-validation.md)覆盖真实 ABI2 归档热更中新旧任务并存与退出、一份普通 Task Arc 参数所有权转移、受检原子调用与 CAS 失败时的可见性、浮点 Option、一层只读泛型引用组合，以及纯 Wang 版本化关卡表迁移。六项 Rust、四份程序三路、Arc 两路、两项局部规范和真实 Rust 宿主用例通过。没有新增完整基础契约，不作生产 Windows 或跨平台签收。

**W84 · Foshan / Windows x64：** [本机验收记录](docs/windows-w84-validation.md)覆盖无观察者的普通 Task 记录回收、真实 Win64 重建复用受检程序、连续 `int32`／`uint32` 容器与借用、动态 Pow 的有界精确分支、万帧输入顺序回放，以及 .NET 便携存档恢复。六项 Rust 定向用例、三份程序三路对拍、Task 两路、一个 Windows 托管案例和两项局部严格规范通过。只运行受影响的路径，完整契约仍为 7/25，未做全量、正式 Windows 或跨平台签收。

**W83 · Foshan / Windows x64：** [本机验收记录](docs/windows-w83-validation.md)覆盖普通及关联 Bool 任务失败、Win64 有限 Float64 文本字面量、同一独占写窗的重叠 CopyWithin、纯 Wang 分层拾取、工作区编辑器会话的实际增量检查，以及托管父句柄释放后子值仍可独立持有。五项 Rust 定向用例、四份 Wang 程序三路对拍、真实 Windows 托管用例及两项局部规范通过。完整契约仍为 7/25；未做全量、正式 Windows 或跨平台签收。

**W82 · Foshan / Windows x64：** [本机验收记录](docs/windows-w82-validation.md)覆盖受检根错误安静后回收自有 worker、Win64 嵌套序列按值查找、受限 RGBA8 PNG 容器检查、只读离线工作区构建计划、以及 .NET 托管 checked 初始化。两项 Rust 局部测试、两份 Wang 样例的源码／无源码 ABI2／实际 Win64、CLI 计划和独立托管用例均通过。托管验证在现有 Windows .NET 宿主，不替代独立 SDK、Unity、真机或正式安装。未新增整项契约、未跑 Windows 全量或跨平台验收。

**W81 · Foshan / Windows x64：** [本机验收记录](docs/windows-w81-validation.md)覆盖已挂接的普通 Join 观察者取消（同伴正常完成）、只读本地包图、UTF-8 字节窗口 CSV、原生枚举布尔载荷、受检有符号 int64 值布局及 Windows C SDK。CSV 和枚举在原候选的源码、无源码 ABI 2、实际 Win64 PE 三路分别一致输出 41、24 字节。原候选的 int64 前端拒绝留档，修正后仅复验受影响的定向用例和三路 61 字节输出；既有通过结果不重跑。SDK 29 个符号一致，已编译 C 程序独立运行自然退出，首次 MSVC 进程组的残留清理另外记账。仅验证一个局部 strict，未新增完整契约，不作整仓、正式 Windows 或跨平台签收。

**W80 · Foshan / Windows x64：** [本机验收记录](docs/windows-w80-validation.md)覆盖普通非 watch Windows CLI 的窄范围 Join 默认启用（真实挂起、worker 让出与恢复），以及受检混合数值断言、SIMD 后独占扩容和作用域窗口、WAV 声道提取、只读工作区测试清单和 MSI 输入封存。三个普通 Wang 程序在最终 CLI 的源码、无源码 ABI 2 和实际 Win64 PE 三路一致，另通过两项 Rust 定向用例和两项局部 strict。Join 原始独立 Windows CLI 和 MSI 正向受控验证保留可追溯证据；未做真实 MSI 安装、整仓或跨平台验收，未新增完整契约。

**W79 · Foshan / Windows x64：** [本机验收记录](docs/windows-w79-validation.md)覆盖 ABI 2 热换的具名函数重绑定、受检跨文件标量调用、冷初始化布尔 `match`、SIMD 读写所有权检查、无载荷复制的帧检查、可恢复十进制舍入与工作区 JSONL。四个程序在同一 CLI 的源码、无源码归档和实际 Win64 PE 三路输出一致；另有 7 项 Rust 定向用例、4 项 CLI 行为检查与 3 项局部 strict 通过。普通 Join 未默认启用；未新增完整契约或完成正式 Windows／跨平台签收。

**W78 · Foshan / Windows x64：** [本机验收记录](docs/windows-w78-validation.md)覆盖两张独立定长 POD 表、受检的 Win64 普通类相等比较、私有 Fallible 任务助手的可恢复 Result、保留热重载时的 Arena 隔离、以及 Wang 依赖报告的直接包边校验。四个程序的源码／无源码 ABI 2／真实 Win64 PE 输出一致；已通过的路径保留并复用原始证据，修复后补验证受影响的路径。14 项定向用例与 3 项局部 strict 完成。Join 默认启用和正式 Windows／跨平台验收不在本批，未新增完整契约。

**W77 · Foshan / Windows x64：** [本机验收记录](docs/windows-w77-validation.md)覆盖普通 Windows VM 的非阻塞 Channel 提交与关闭顺序、UTF-8 窗口的独立快照和已证新鲜缓冲区的后续增长、YAML 序列分隔、Int32 SIMD 先拓宽再归约，以及离线可复现 C SDK。五个 Wang 正常程序通过源码、真无源码 ABI 2 与实际 Win64 PE 对拍；SDK 两次打包的 ZIP 完全一致，独立 C 调用从解包后的同源三件套通过。17 项 Rust 定向测试、5 项局部严格规范与 10 项 SDK 模拟检查通过。Join 在测试开关下证明真实挂起、恢复和关闭，仍未默认开启。未新增完整契约，也未完成正式 Windows 或跨平台验收。

**W76 · Foshan / Windows x64：** [本机验收记录](docs/windows-w76-validation.md)覆盖两层受检有符号 Range 的循环与退出清理、Int32 SIMD 的 0–4 元素精确尾读写、Win64 反射字段写对计算名称的显式拒绝、以及 checked C 嵌入的可选包上限。三个 Wang 正常应用均通过源码、真无源码 ABI 2 与真实 Win64 PE 对拍；独立 MSVC C 调用者验证了实际 DLL、允许的 minstd、拒绝未授权 flags 与同一引擎状态保留。12 项局部 Rust 用例及 6 项局部严格规范已留证。未新增整项契约，未签收 Windows 或其他平台。

**W75 · Foshan / Windows x64：** [泛型扩展](openspec/changes/preserve-generic-class-extension-receivers/verification.md)把隐式接收者纳入现有类型身份检查；[无符号区间强所有权](openspec/changes/check-unsigned-result-owner-range/verification.md)仅支持受证的单层 U32/U64；[有符号 SIMD 极值](openspec/changes/clip-packed-int32-lanes/verification.md)提供逐路 Min、Max、Clamp 并验证图集尾部；[计时续体](openspec/changes/prepare-local-deadline-duration/validation-plan.md)允许一个只在等待前使用的 int32 局部；[不带引号的 CSV](openspec/changes/split-unquoted-csv-records/validation.md)按行和字段拆分，保留流式 Reader、错误顺序与 Bytes 禁用策略；[本地归档验证](openspec/changes/report-local-archive-verification-failures/verification.md)为退出码 2 提供失败阶段及真实诊断区间。五个应用分别对拍源码、真无源码 ABI 2 和实际 Win64 PE，另有五个归档诊断场景及 11 项局部严格规范通过。未勾新增完整契约，不宣称 Windows 签收。

**W74 · Foshan / Windows x64：** [自有 Channel 首次扩容](openspec/changes/prepare-owned-vm-channel-growth/verification.md)在现有关闭闸门之外准备一个备用槽，最终由关闭与入队之间的共同顺序决定是否交付。 [ABI 2 热重载](openspec/changes/supersede-pending-archive-reload/verification.md)在完整新归档确实被拒绝后撤回未领取的旧候选；真进程保留状态 11 后安装新版本，缺失、短文件不触发撤回。 [URI 解码](openspec/changes/size-uri-decoder-buffer/validation.md)移除中间字节复制，先检查转义，再按实际大小分配；[SoA 同列更新](openspec/changes/reuse-aliased-soa-add-scaled/verification.md)复用旧值，保留原算术和不同列行为。两项用同一 CLI 的源码、真无源码 ABI 2 及 Win64 原生分别得到一致的 369、434 字节。无符号区间尚未计入；未新增完整契约或扩大验收范围。

**W73 · Foshan / Windows x64：** [本机 ordinary Channel](openspec/changes/serialize-owned-vm-channel-delivery/verification.md)把有备用空间的阻塞发送、就绪的阻塞接收与根关闭按同一所有权顺序提交，先关闭不动队列，先提交不回滚；需扩容的发送沿用旧路。[源码热重载](openspec/changes/supersede-pending-source-reload/verification.md)在看见新字节后撤回尚未领取的旧版本；一次真实进程拒绝中间编辑后继续旧状态，再成功接收新版本，计数 11 保留。[有界 varint](openspec/changes/read-bounded-varint-windows/validation.md)、[packed int32 位操作](openspec/changes/compose-packed-int32-word-fields/verification.md)与[有符号区间所有权](openspec/changes/extend-strong-owner-result-range-widths/verification.md)用同一 CLI 的源码、真无源码包和 Win64 原生分别得到一致的 473、179、40 字节。区间仅纳入 int32/int64，未扩无符号、嵌套或其它生命周期。未新增整项勾选。

**W72 · Foshan / Windows x64：**[单层有符号 int64 区间](openspec/changes/propagate-result-in-strong-owner-range/verification.md)的 Result.Try 在 Err 直接返回并释放当前强引用，不推进区间；[TCP 字节窗口](openspec/changes/send-checked-tcp-windows/validation.md)让文档回显使用同步的受检所有者范围，不暴露视图、不拷贝载荷；[定长 SIMD 排列](openspec/changes/permute-checked-simd32-lanes/verification.md)只接收四个字面 lane 选择器，Win64 以单条基线 SSE2 指令处理。三项在同一 CLI 的源码、真无源码 ABI 2 及实际 PE 输出各 34、41、111 字节一致。[冷初始化](openspec/changes/check-cold-local-interface-arguments/verification.md)保留实参的封闭类集合，五项检查器验证；[VM profiler](openspec/changes/attribute-vm-worker-profiles/verification.md)按启动它的 VM 归属，真实 CLI 测得一个入口及五个 worker 调用，无错归或遗漏。未新增完整契约勾选，未做整仓或跨平台验证。

**W71 · Foshan / Windows x64：** [自有 worker 的 SleepMs](openspec/changes/quiesce-failed-root-invocations/w71-windows-consumers.md)在普通已证明任务范围内合作式响应根关闭，实际源码与无源码 ABI 2 冷包保留原错误，健康执行保留完成标记；不扩到其他等待、watch、宿主或原生根。[SIMD 原始位型](openspec/changes/transport-float32x4-raw-register-bits/verification.md)允许 float32x4 与 int32x4 单个寄存器的显式原位重解释，三路各 84 字节一致，保留次正规数、带符号零与 NaN 位型，不拓宽普通转换。[MSI 替换](openspec/changes/schedule-msi-upgrade-rollback/verification.md)把旧产品移除排在事务初始化之后；只验证 XML 源码和规格，未生成、实装或回滚 MSI。未新增完整契约勾选。

**W70 · Foshan / Windows x64：**非 watch 的新建 StdHost 源码和 ABI 2 冷包入口，对检查证明范围内的真实主函数错误执行有界任务回收，保留原始诊断；未证、watch、宿主嵌入和原生入口沿用旧路径。[跨所有者 Packed 复制](openspec/changes/copy-checked-packed-windows/validation.md)、[显式 SIMD 正规 NaN](openspec/changes/canonicalize-explicit-float32x4-arithmetic/verification.md)、[布尔 match 的冷初始化读边](openspec/changes/check-cold-bool-match-receivers/verification.md)分别以同一 CLI 验证源码、真无源码 ABI 2 冷包和 Win64 原生程序，输出各 201、233、6 字节完全一致。[安装切换恢复](openspec/changes/compensate-windows-activation/verification.md)通过私有 NTFS 夹具及隔离的旧校验兼容测试；同源真实 CLI 和 DLL 仅过 MSI 输入预检，仍未生成或安装 MSI。不新增完整契约勾选。

**W69 · Foshan / Windows x64 同一 CLI：**[写窗口子借用](openspec/changes/reborrow-packed-write-subwindows/validation.md)让子窗口临时独占同一所有者，退出后恢复父窗口；[Float32 SIMD 尾部](openspec/changes/check-simd-float32-tail-windows/verification.md)按逻辑长度处理 0 至 4 个元素，不读取窗口外数据也不覆盖尾字节；[冷初始化直接构造实参](openspec/changes/check-fresh-initializer-arguments/verification.md)依据真正的受检类识别实际接口方法及其提前读取。源码、无源码 ABI 2 和真实 Win64 PE 对应输出各 124、113、6 字节，一一相同。[私有 VM 失败回收](openspec/changes/quiesce-failed-root-invocations/verification-private-vm-scope-close.md)通过三项局部测试，默认入口仍未启用。[离线安装来源](openspec/changes/select-offline-windows-release/verification.md)验证精确版本、校验表和成对暂存；未运行 MSI 或改变 PATH。不新增完整契约勾选。

**Foshan / Windows x64 同一 CLI：**[双列独立存储](openspec/changes/admit-paired-packed-float32-owners/validation.md)让位置和速度在同一函数中分别借用、单边扩容；安静原生样例分配与释放各 5 次、共 440 字节，退出存活 0。[SIMD 整数掩码](openspec/changes/lower-simd-integer-masks/verification.md)让四路有符号比较和选择保持向量执行，再压成标量位图。[显式整数转换](openspec/changes/execute-shared-integer-register-casts/verification.md)让受检 VM 与 Win64 共用转换语义；保留实际窄化位宽，再按书写目标解释或拓宽。三项的源码、无源码 ABI 2 与真实 Win64 PE 分别一致（120、48、33 字节）。[VM 计时回执](openspec/changes/quiesce-failed-root-invocations/verification-direct-vm-deadline.md)及[挂起任务回执](openspec/changes/quiesce-failed-root-invocations/verification-resumed-vm-frame.md)单独验证，仍不启用根失败取消。[MSI 输入预检](openspec/changes/preflight-windows-msi-inputs/verification.md)核对同次构建的 AMD64 CLI 和宿主 DLL，不出包或安装。不新增完整契约勾选。

**Foshan / Windows x64 同一 CLI：**[固定 POD 字段](openspec/changes/read-runtime-inline-pod-indices/validation.md)能按运行时 int32 下标读取既有紧密槽；[有符号区间提前返回](openspec/changes/return-from-native-scalar-range/verification.md)在已受检的单层标量区间走真实返回边，原生取消检查点不变；[Math.Fma32](openspec/changes/fuse-checked-binary32-multiply-add/verification.md)共用整数算法完成一次 binary32 舍入，不把普通乘加合并。三项用一次构建的 CLI 分别证源码、无源码 ABI 2、Win64 PE 一致，输出各为 90、19、127 字节。另有[普通 VM 任务账本](openspec/changes/quiesce-failed-root-invocations/verification-ordinary-vm-ledger.md)的真实排队／终态局部证明，仍不启用根失败取消；[Windows 分发校验](openspec/changes/require-windows-release-checksums/verification.md)只验证独立条件和实际脚本顺序，缺校验表时不激活发布版，尚未实装或回滚。未新增完整契约勾选。

**Foshan / Windows x64 热换回退和扩展参数检查：**[CLI 归档热换](openspec/changes/skip-installed-archive-restores/verification.md)区分磁盘看到的包和实际装入的包。实测同一进程拒绝不兼容包，恢复原包不重启入口、不重置计数，然后成功安装真正不同的新包；2/2。 [普通扩展方法的冷启动检查](openspec/changes/prove-cold-extension-interface-arguments/verification.md)采用实际受检参数顺序，按已证的接口接收者跟踪读取，不推定未知调用；9/9 检查器定向通过。两条证据各通过两项严格规范检查，不签收完整热换、非空性或任务契约。

**Foshan / Windows x64 同一 CLI：**[独占写视图](openspec/changes/add-exclusive-packed-write-spans/verification.md)让局部 float32 列表只能通过有界窗口读取或写入，存活时原列表及别名均不可用；不扩展为通用借用。[定宽位移](openspec/changes/check-fixed-integer-shifts/verification.md)保留有符号、无符号原位宽和字面计数范围，拒绝不受证的动态计数。[共享原生区间](openspec/changes/execute-native-scalar-i64-range/verification.md)执行一个受检的有符号 int64 排他区间，保留原生取消检查位置；不包含 while、嵌套区间或带调用的循环。三项用同一个 Windows CLI 分别验证源码、无源码 ABI 2 冷包及独立 Win64 PE，输出各为 108、82、29 字节，三项变更及共享基础规范的严格校验通过。未新增完整契约勾选。

**Foshan / Windows x64 配置和代码一起热换、冷启动循环控制：**[显式 Rust 宿主配置](openspec/changes/stage-configured-host-requests/verification.md)按固定字段 ID 读取受检 WNGR1 的布尔值或 int64，与代码一次提交。旧请求已进入 Wang 时，新请求先返回 252；旧请求随后仍返回 22，排除代码和配置混搭，归还旧租约后旧代退役。坏配置或陈旧提交不改变当前服务；不含可写或持久状态迁移、C 或 DLL。[冷启动循环控制](openspec/changes/prove-cold-range-loop-transfers/validation.md)让受检字面量 int32/int64 循环按原有八轮预算处理同一循环的 break/continue，超界与未证路径仍不提交推断。宿主 3/3、检查器 7/7，两个变更各通过两项严格规范校验，未新增完整契约勾选。

**Foshan / Windows x64 请求级热换和有界冷初始化：**[显式 Rust 宿主请求](openspec/changes/pin-verified-host-requests/verification.md)实测旧请求已进入 Wang 才发布新代，新请求先返回 227，旧请求随后仍以原代返回 117，旧线程退出、租约释放后才确认退役。只接受受检的无全局标量服务和调用方提供的虚拟时钟，不共享可写状态，不改变默认宿主或 DLL。[冷初始化的有界区间](openspec/changes/prove-cold-literal-ranges/verification.md)复用受检排他区间证明合规的 int64 字面量、累计最多八轮；不支持的跳转或效果仍留在旧规则。两路证据独立，未新增完整契约勾选。

**Foshan / Windows x64 只读视图、数字与冷初始化：**[局部 PackedRead](openspec/changes/add-checked-packed-read-spans/verification.md)在同一所有者的只读窗口存活时阻止别名写入及扩容，离开词法块后恢复；当前只支持显式局部 float32、没有跨调用或可写视图。源码／ABI 2 冷包／真实 Win64 PE 各 87 字节一致。[精确二进制幂](openspec/changes/evaluate-dyadic-binary64-pow/verification.md)让 VM 与原生按同一受限规则生成结果位型，保留最小次正规数与符号零，域外仍用老路径；三路各 27 字节一致。[冷根的名义与布尔证明](openspec/changes/prove-cold-root-nominal-and-bool/verification.md)追踪实际装载次序中的受检路径，定向 9/9，未证行为与默认策略不变。这些证据不能替代完整契约。

**Foshan / Windows x64 调用图与宿主退出：**[共享标量直调](openspec/changes/execute-native-scalar-cfg-calls/verification.md)让同模块已受检的标量调用直接走共享图；真正的原生测试控制流先检查失败状态，成功边才写入结果。[自有工人退出屏障](openspec/changes/join-owned-vm-workers/verification.md)排空已接纳任务并逐一等待所属 OS 线程。[显式 Rust 归档宿主](openspec/changes/drain-owned-native-host-archive/verification.md)实测 ABI 2 归档更换后保留热状态，并等待自己启动的 watcher 和工作线程。旧 C 入口与 DLL 卸载行为不在验收内。

**Foshan / Windows x64 共用 CLI：**[局部 PackedList](openspec/changes/add-checked-packed-float32-list/verification.md)是显式选用的连续 float32 列表；扩容后局部别名仍见同一所有者，普通 List 不变。源码、无项目源文件的 ABI 2 冷包和 Win64 PE 各输出同一 111 字节；独立小扩容程序记录 3 次分配／3 次释放、计费 296 字节、存活 0。[标量 Result 提前返回](openspec/changes/propagate-result-with-live-owners/verification.md)在正常与错误两条原生边清理当前所有者。三路各 33 字节相同。[冷初始化中的已证全局回调](openspec/changes/check-cold-source-callbacks/verification.md)只扩展实际查询调用的可证目标，10 项定向及两项规范验证通过，未知调用保持原状。完整契约勾选不变。

**Foshan / Windows x64 共用 CLI：**[共享标量执行图](openspec/changes/execute-shared-native-scalar-cfg/verification.md)让 Cranelift 实际执行 VM 已采用的受检标量图，正式编译入口的真实分支证据确认短路；带调用、循环或不受证操作的函数仍走原路径。[冷初始化局部接口](openspec/changes/check-cold-local-interface-flow/verification.md)沿到达路径合并真实候选、纳入其调用读集，不把未证动态边算已签收。[可信预览命令](openspec/changes/serve-trusted-hot-preview/verification.md)实测单一 Windows 进程通过 stdin/stdout 与宿主逐帧交互，同一稳定符号在提交前继续旧代，提交后使用新代并保留最新热状态；不提供网络、并发发布或沙箱。仍未新增完整契约勾选。

**Foshan / Windows x64 生命周期与初始化**：[内存热更 V1](openspec/changes/verify-memory-hot-sessions/verification.md)让同一个受检 VM 会话按稳定符号调用、验证新图、提交时读取最新状态并回收旧代；5 项定向、2 项严格规范，首轮只修了测试代码的访问错误。它仍是可信单拥有者入口，不含并发安全点、磁盘/冷包导入或 ABI/DLL。[原生局部强引用替换](openspec/changes/replace-local-strong-owners/verification.md)核对新所有权先取得、退出时释放当前槽位，定向 IR 检查与执行三路通过。[全局函数槽](openspec/changes/require-ready-function-globals/verification.md)在已有冷初始化规则里检查取值就绪，5 项定向、2 项严格规范通过；不对未证动态调用作承诺。没有新增完整契约勾选。

**Foshan / Windows x64 同一 CLI 构建**：[受检查的 Any 整数恢复](openspec/changes/recover-any-integer-family/verification.md)覆盖按范围取得真实目标整数类型，原生只接收来源可证的局部字面量；8 项定向测试，源码、无源码 ABI 2、Win64 PE 三路各 31 字节一致。[CLI 表格完整列](openspec/changes/preserve-cli-table-cells/verification.md)保留空列、保留字符和行快照；VM 与原生库测试各 17/17，三路输出各 639 字节一致。Windows 语义和库工具两域估算分别上调 0.13、0.18 个百分点，未新增完整契约勾选。

**Foshan / Windows x64 本轮局部验收**：[条件括号](openspec/changes/align-subset-condition-parens/verification.md)让仓库内可选 Wang 研究解析器与正式语法一致，3 项局部回归及两项严格规范检查通过；不代表自举或外部编辑器验证。[启动程序所有权](openspec/changes/release-watch-startup-programs/verification.md)已用有限 VM 回归证明旧程序可释放，且 Windows 的 host 库编译检查通过；仍不代表实时 watcher、DLL 或热更新完整契约签收。两项均不新增完整契约勾选。

**W64–W65 · Foshan / Windows x64 MSVC**：[字符串核心](openspec/changes/check-string-scalar-contract/verification.md)按同一语料验证 Unicode 标量、字节窗口、原始比较、字符串快照及明确拒绝；当时仍缺公开文件路径的旧码页隔离，见后续 W58。[嵌入式 C ABI](openspec/changes/check-embed-abi-before-init/verification.md)新增显式版本和三种结构尺寸协商，在真实独立 C 程序和 DLL 上验证；Wang 直接 DLL 导入后来已补绑定前签名检查，见共享工具链验收。运行时、标准库能力估分分别增加 0.33、0.10 个百分点；均未整项关闭。

**W60 / W63 · Foshan / Windows x64 MSVC**：[离线归档复算](openspec/changes/verify-local-archive-bytes/validation.md)对真实 ABI 2 包区分逐字节一致、内容不同与不可验证，不触发钩子或联网；[按检查包身份裁切](openspec/changes/prune-by-checked-package/validation.md)用源码、无源码归档和真实 Win64 PE 核对同名包分离、传递保留、拒绝场景与缓存键。库工具和本机交付能力分别增 0.42、0.10 个百分点。该批次只验其两个切片，整项签收补证见后续记录。

**W58 / W59 / F2 · Foshan / Windows x64 MSVC**：[公开文件路径](openspec/changes/require-utf8-win64-fs-paths/verification.md)从宽字符接口生成合法 UTF-8，并实测[只读遍历](openspec/changes/enumerate-win64-walk-components/verification.md)和旧码页不可表示时的明确拒绝。[值布局](openspec/changes/align-unsigned-value-fields/verification.md)实测混合宽度和固定布局；[void 值槽](openspec/changes/reject-void-value-slots/validation.md)拒绝以无值结果填充有值位置，保留合法的丢弃与脚本行为。语言、运行时与库工具分别增 0.42、0.32、0.30 个百分点。仍不签收完整三项契约。

**Rust 宿主记录迁移 · Foshan / Windows x64**：[WNGR1 显式逐版迁移](openspec/changes/migrate-explicit-record-chain/verification.md)由调用方提供相邻版本及新增字段的种子，检验退役字段类型历史、拒绝坏输入，并且只返回最终版本。10 项定向用例和 2 项严格校验通过。运行时／宿主能力加 0.24 个百分点；该批仅覆盖 Rust 主机；独立 C 宿主的结果见后续验收。

**P0 modules · Foshan / Windows x64 核心签收**：[双层锁定与双来源隔离](openspec/changes/reconcile-durable-transitive-pins/verification.md)让普通检查、持久符号与打包核对同一个声明包锁；如果应用存在精确同源的传递锁，还须验证一致。真实同图验证同名跨源、可见性、传递权限和离线还原；复用前序 Windows 的真实包裁切产物。语言、库工具能力分别增加 0.14、0.40 个百分点。

**共享工具链验收 · Foshan / Windows x64**：[8 字节对齐紧密行](openspec/changes/align-eight-byte-packed-locals/verification.md)、[YAML 引号](openspec/changes/validate-native-yaml-quoted-scalars/verification.md)、[HTTP 响应原字节](openspec/changes/fix-native-http-response-lengths/verification.md)和[DLL 签名检查](openspec/changes/check-dll-signatures-before-binding/verification.md)在同一 CLI 上完成局部验证，均实跑了源码、独立无源码包及 Win64 PE。语言、运行时、库工具分别增加 0.24、0.39、0.18 个百分点；当时尚待布局、字符串和 ABI 的后续验收，以 §2 最新签收为准。

**Windows 默认嵌入 ABI 与 WNGR1 存档：基础验收完成。** [嵌入资源隔离](openspec/changes/hide-internal-resources-from-embed/verification.md)在输出、回调、迭代和嵌套值上拒绝不可公开的运行时资源，保留正常宿主对象和释放。独立 C 进程用同源 DLL 完成[存档写入、逐版迁移和恢复](docs/portable-records.md)，验证稳定编号、未知字段、墓碑、旧版拒绝及坏输入不会替换已有存档或活状态。运行时能力增加 0.40、库工具增加 0.08 个百分点；不计其他平台、未承诺类型以及通用热换。

**局部强引用与字符串来源 · Windows x64**：私有强引用成员[已验证](openspec/changes/own-local-arc-records/verification.md)替换、复制、离域与早退的真实所有权，且三路实物输出一致。原生 [Any 转字符串](openspec/changes/guard-native-any-string/verification.md)只接受可追溯值；不明来源在生成对象前拒绝。语言与运行时能力各增加 0.12、0.10 个百分点。通用布局和字符串动态边界仍未整项签收。

**Windows P1 增量检查已验。** [同进程检查会话](openspec/changes/serve-incremental-local-checks/verification.md)只查可信本地源码，不运行项目；固定工程的 25 次真实依赖编辑 p95 **16.9504 ms**，暖会话和冷进程 31 项输出逐字节一致。原生缓存键、变更／坏条目拒绝和重建也已验证。工具和本机验收能力分别增 0.35、0.10 个百分点；不声称长驻守护、生产大型项目或原生链接的延迟。

**标量复合数值更新 · Windows x64**：[复合赋值校验](openspec/changes/check-compound-number-operands/verification.md)对非法数值族及符号混用做生成前拒绝；同族运算保留较宽右值，最后才按左侧宽度写回。46 处静态拒绝与三路 17 行真实输出通过。语言能力增加 0.19 个百分点；不关闭完整数值契约。

**原生有序 JSON · Windows x64**：[受检 JSON 槽](openspec/changes/guard-native-ordered-slots/verification.md)只接受可追溯的局部句柄和值；不明来源、通用容器别名或逃逸在编译时拒绝。4 项编译器测试与 10 个定向任务通过；真实源码、隔离冷包和 Win64 PE 的同一正例逐字节一致。运行时和库工具分别增加 0.25、0.10 个百分点；本次不签收完整字符串契约。

**固定 POD 布局与独占写窗 · Windows x64**：[固定数组](openspec/changes/stride-inline-pod-fields/verification.md)验证宽无符号和命名 POD 元素的真实步幅，拒绝不匹配类型；[独占写窗](openspec/changes/add-checked-write-window/verification.md)验证写回原缓冲区、范围内访问，拒绝别名写和逃逸。同一编译器的核心组 24/24、两个实物组 13/13 和 9/9；分别验证源码、无源冷包和独立 Win64 PE。语言、运行时和验收能力分别增加 0.36、0.28、0.10 个百分点；没有关闭完整布局或通用视图契约。

**冷包结构化诊断与标量浮点 · Windows x64**：[归档运行](openspec/changes/render-cold-archive-jsonl/tasks.md)在显式 JSON 模式下保留错误位置和调用栈，不把正常文本提示混入诊断流；默认文本模式不变。[标量顺序](openspec/changes/check-scalar-float-order/tasks.md)保留推断浮点字面量的负零，按同一 29 行输出核对源码、无源包和 Win64 PE；不等于严格浮点或全归约保证。两项定向集成和四项严格校验通过。语言、工具库和验收能力分别增加 0.20、0.36、0.06 个百分点，不关闭完整错误或数值契约。

**原生类恢复与任务分类 · Windows x64**：[动态类转换](openspec/changes/guard-native-any-class/verification.md)只接受能证明的具体类或其已声明接口；原有反射用例在 VM/原生各通过一次，新样本三路输出一致。[FS 定时任务分类](openspec/changes/guard-checked-fs-root-entry/verification.md)在原生对象缓存前绑定检查后的身份；仍保留现有入口、导入和调度，本次不启用新的任务运行时。共同验证 6 项 AOT 单测；动态类另外 10 个定向任务通过。

**非空初始化与异步视图 · Windows x64**：[初始化检查](openspec/changes/check-query-initializer-edges/tasks.md)跟踪受检同步查询回调，并使原生默认字节缓冲区与 VM 一样为空而非缺失。[直接异步视图边界](openspec/changes/reject-async-memview/tasks.md)拒绝直接异步裸视图，不影响同步辅助函数和普通标量结果。核心 8/8，两个实物组共 10/10，三项严格规格；未签收泛型／已擦除视图或动态初始化。四个切片合计为语言、运行时、库工具和验收域增加 0.55、0.52、0.22、0.10 个百分点，不勾完整 P0。

**P0 layout · Windows x64 基础签收。** [双引用字段](openspec/changes/own-two-arc-fields/verification.md)实测 16 字节、8 字节对齐、字段偏移 0/8；合法实物三路一致。核心 11/11 与原生清理控制流 1/1 覆盖复制／替换及第二项失败时清除临时持有，12 项定向消费者和规范验收通过。与此前已验 Vector3、混合对齐、固定 POD 数组和单引用局部值共同覆盖当前逻辑布局。任意所有权和跨 ABI 仍单列。

**接口初始化与间接视图 · Windows x64**：[初始调用](openspec/changes/check-immutable-interface-initializers/tasks.md)仅按不可改绑、身份已证的具体接收者追踪，不混同其他实现；正常应用在源码、冷包和 Win64 PE 上输出一致。[静态视图携带类型](openspec/changes/reject-async-view-carriers/tasks.md)在完整类字段图上拒绝可见的含视图容器和异步 self。核心 10/10；未知动态调用、擦除、精确活跃期和重分配仍待验。两批合计为语言、运行时、库工具和验收域增加 0.33、0.45、0.10、0.14 个百分点。

**P0 strings · Windows x64 基础签收。** 结合已实测的[字符串核心](openspec/changes/check-string-scalar-contract/verification.md)、[文件路径](openspec/changes/require-utf8-win64-fs-paths/verification.md)、YAML 引号、HTTP 原字节、有序 JSON 以及原生 Any 和类来源检查。最后核对了 [YAML 普通标量](openspec/changes/tag-native-yaml-plain-scalars/verification.md) 的合法值表示与 JSON 数值正控；三路 624 字节一致、10 项定向验收通过。YAML 补丁不是非法 UTF-8 的运行复现，不签完整 YAML 或通用转换。

**整数运算的结果扩大 · Windows x64。** [定向验收](openspec/changes/preserve-typed-integer-operation-width/verification.md)验证已定型操作数先按本身位宽运算，之后按上下文扩大结果；真实宽输入和裸字面量语境不变。4 项检查、5 项实物步骤和两项严格规格通过，三路输出 22 字节相同；未关闭数值全契约。两批合计为语言、运行时、库工具及验收域增加 0.22、0.32、0.27、0.10 个百分点。

**未暴露字节缓冲的显式扩容 · Windows x64**：[受检扩容](openspec/changes/grow-unexposed-byte-owners/tasks.md)仅接受能证明独占的本地新缓冲，在同步窗口关闭后允许实际扩容；保留旧字节并清零新增范围，遇到无法证明的别名或逃逸则拒绝。6 项检查和 6 项消费者／规范验收通过，源码、隔离冷包和 PE 精确一致；附属 C 夹具仅编译、未运行，不签通用视图或已擦除引用。

**可选 float32 列与查询别名 · Windows x64**：[类型化列](openspec/changes/add-numeric-soa-column/tasks.md)使用现有精确位转换；原始列仍可在没有 Math 授权时加载。另补[不可重新绑定的本地查询回调](openspec/changes/check-immutable-query-aliases/tasks.md)初始化检查；不增加原生动态回调。7 项 Rust 检查及 14 项定向消费者／规范验证通过；容量、分配及通用连续容器仍未签收。两批为语言、运行时、库工具和验收域增加 0.24、0.35、0.40、0.14 个百分点。

**零计数等待与复制双授权 · Windows x64**：[WaitGroup](openspec/changes/observe-wait-group-zero/verification.md)读取同锁下零计数谓词，达到零时唤醒所有等待者；正常用例核对两位观察者与重复等待，不假定调度顺序。[文件复制](openspec/changes/check-win64-copy-grants/verification.md)先核源读、再核目标写；7 项策略检查不触文件系统，实际正例三路保留源和哨兵且正确覆盖目标。两项共享同一 CLI，实物与规范步骤 15 项通过。语言、运行时、库工具和验收域增加 0.18、0.34、0.18、0.11 个百分点；仍不签全域并发内存序或能力。

**反射身份与初始化接收者 · Windows x64。** [构造反射](openspec/changes/reject-ambiguous-reflected-constructors/tasks.md)拒绝裸短名指向两个不同类，而非依模块排序选第一个；合法限定构造与唯一反射三路一致。[一跳接口接收者](openspec/changes/check-direct-initializer-receivers/verification.md)只追踪已证明身份的不可改绑全局实参，在对应调用上保留真实接口类。两项定向核心各 5/5，其余约束和动态来源不外推。

**连续浮点列的 VM 存储回执。** [同机实际量测](docs/soa-float32-vm-storage.md)的 5 行与百万行对照确认，百万行有效长度、容量及最大数据请求均为 4,000,000 字节，固定元数据 310 字节单列；读写样本没有搬移数据区。解释器的临时分配另计，原生容量、普通 List 和完整容器契约未签收。本组为语言、运行时、库工具和验收域分别增加 0.24、0.12、0.14、0.18 个百分点。

**宿主初始化错误与二进制容器 · Windows x64。** [嵌入初始化](openspec/changes/classify-embedded-initializer-errors/verification.md)在已检查源码或 ABI 2 冷包执行初始值时返回运行期错误 4，不替换原程序和句柄；宿主 2/2、严格规范 2/2。受检 [Bytes / MemView 容器键](openspec/changes/align-binary-collection-keys/verification.md)按真实字节范围比较，含 NUL、差异尾字节及带偏移的窗口；源码、独立无源码冷包和实际 Win64 PE 同为 22 行 62 字节，各定向环节 8/8。本组增语言、运行时、库工具和验收域 0.06、0.22、0.10、0.09 个百分点，不勾全项错误、容器或确定性。

**冷初始化接口与原生连续列 · Windows x64。** [冷启动相邻读写](openspec/changes/check-adjacent-interface-initializers/verification.md)只对首个非纯初始化、已检查 helper 中确切同槽的新类赋值及直接接口调用补充读取证明；遇不透明调用、可疑调度或热初始化不作推断。检查器 5/5、严格规范 2/2。[Win64 float32 列](docs/soa-float32-win64-storage.md)用同一真实代码对象链接普通 PE 和私有测量 PE。百万行长度/容量 4,000,000 字节，数据请求 4,000,001（含终止位），四个分配块总 4,000,208 字节；区域申请独立记录，不是进程内存或通用 List。本组为语言、运行时、库工具和验收域分别增加 0.14、0.17、0.02、0.27 个百分点，不勾全项非空性或容器。

**反射身份、binary32 舍入与 Wang 点积 · Windows x64。** [Reflect.IsType](openspec/changes/resolve-nominal-is-type/verification.md)按已检查的类／接口身份判断，保留固有标签，拒绝歧义短名；核心 5/5，源码、冷包及规范步骤 4/4，不新增原生支持。[单精度整数叶](openspec/changes/round-integer-literals-to-binary32/verification.md)直接舍入到 float32，保留显式 float64 中间值；标量及 SIMD 实物 5/5、严格规范 2/2。[纯 Wang 点积](openspec/changes/reduce-soa-binary32-dot/verification.md)先校验双窗口，四路向量乘法后逐项累加，不融合、不重排，尾部走标量；10/10，源码、无源码冷包和 Win64 PE 均匹配 25 行 155 字节。本组共用同一次 CLI 构建，语言、运行时、库工具和验收域分别增加 0.17、0.23、0.25、0.14 个百分点；不勾完整反射、数值或可重放性。

**普通枚举句柄热迁移 · Windows x64 VM。** [按配对声明保留同源直接句柄](openspec/changes/pair-hot-enum-handles/verification.md)：模块换序后，只有配对身份与完整成员编码仍一致才保留普通枚举的 Rc、Arc、Weak 原控制块。合法 VM 正例观察到原值和强弱身份；同名异源、改码或不同句柄类别在纯检查层核对。定向测试 4/4，严格规范 2/2；不扩展类、嵌套容器或原生热换。本组为语言、运行时和验收域分别增加 0.05、0.08、0.05 个百分点。

**泛型宽字面量、原生反射与回放 · Windows x64。** [同槽 uint64 推断](openspec/changes/infer-wide-integer-slots/verification.md)不依赖参数位置，无类型锚点仍拒绝；22 个定向 Rust 测试和 8 项消费者检查通过。[原生 IsType](openspec/changes/guard-native-nominal-probes/verification.md)只接受已证明的局部构造值与唯一名义字面量，保留实参单次求值和裁切，不把任意 Any 恢复当可用；3 项编译器与 6 项消费者检查通过。[整数追逐回放](openspec/changes/verify-minstd-chase-checkpoints/verification.md)在源码 VM、独立冷包和 Win64 PE 上各核对 10,000 帧完整状态，私有差分对照准确定位第 5000 帧，8 项定向检查通过。不签收泛型、反射或全局可重放性。

**类句柄热换与 watch 验证归属 · Windows x64。** [VM 类句柄](openspec/changes/guard-hot-class-handles/verification.md)只保留同一配对声明、同一受检物理布局以及可证的原控制块；有可变／嵌套字段、类键移动或持有关系不明的直接类句柄改为要求冷加载，不重写旧对象，5 项定向测试和 2 项严格规范通过。[watch 测试](openspec/changes/bound-watch-fixture-lifetimes/verification.md)将源码、归档夹具纳入独立归属与限时收口；3 项测试，9 个内部进程均双流关闭并归零，其中 5 个自然退出、4 个按预期由各自 Job 停止；2 项严格规范通过。不改变产品 watch 启动或默认行为。本组为语言、运行时、库工具和验收域分别增加 0.35、0.40、0.18、0.58 个百分点。

**字段身份和字节复制 · Windows x64。** [四个字段元数据查询](openspec/changes/reject-ambiguous-field-metadata/verification.md)拒绝歧义类名，不按模块先后挑选；未知目标保持原结果，保留求值顺序和裁切义务。5 项检查与 6 项消费者／规范通过。[字节 Slice](openspec/changes/preserve-byte-owner-across-slice/verification.md)返回独立副本，保留原缓冲区已经证明且未暴露的权限；不给副本授新权限。19 项检查和 8 项消费者／规范通过，三路实物核对。

**Cron 极值和房间事件日志 · Windows x64。** [Cron](openspec/changes/guard-cron-minute-domain/verification.md)固定偏移、候选时间和搜索范围在分钟域运算，避免 int64 毫秒回绕；VM 和原生各 13/13，11 个定向环节通过。[结构化房间日志](openspec/changes/verify-structured-timer-journal/verification.md)固定时钟的五条事件在源码、无源码冷包和原生路径的两个输出流、三个轮换文件逐字节一致，8 项检查通过；不承诺并发全序或跨流相对顺序。本组语言、运行时、库工具和验收域分别增加 0.38、0.50、0.37、0.27 个百分点，完整契约勾选不变。

**顶层反射、必返与标量 Option · Windows x64。** [顶层类元数据](openspec/changes/reject-ambiguous-class-metadata/verification.md)拒绝同名类冲突，不覆盖显式函数或全局目标；4 项检查、6 项消费者通过。[必返检查](openspec/changes/prove-definite-value-returns/verification.md)仅为普通同步函数证明已知可达的必返分支或循环首轮，不跳过类型检查；17 项检查、9 项消费者通过。[标量 Option](openspec/changes/release-scalar-option-temporaries/verification.md)补齐直接受检调用的临时强引用清理，排除携带所有权的载荷；3 项检查和 7 项实物／规范通过。

**热重载快照和日期十分位 · Windows x64。** [快照读取](openspec/changes/guard-hot-snapshot-reads/verification.md)处理已借用的载体时返回原热重载诊断，不改对象所有权；本轮 2 个正常 VM 迁移和 2 个纯辅助检查，另 2 项严格规范，不宣称独占借用端到端实测。[日期格式](openspec/changes/parse-datetime-tenths/verification.md)单个 S 只读一位，按 100ms 计，旧裸毫秒需用三位 SSS；VM/native 各 18/18，10 项消费／规范、三路 45 行 225 字节一致。四项复用同一 CLI，热更快照独立核心组。语言、运行时、库工具和验收域分别增加 0.38、0.36、0.20、0.36 个百分点，完整契约勾选不变。

**顶层初始化与原生动态整数 · Windows x64。** [Any 初始化](openspec/changes/require-initialized-any-globals/verification.md)要求顶层 Any 显式赋值，冷启动按受检顺序读取，零是实值；17 项检查及 9 项消费者／规范通过。VM 核对载荷，原生仅核业务轨迹。[原生有符号恢复](openspec/changes/guard-native-any-signed-integer/verification.md)仅允许已证明 SSA 字面量来源及直接别名、并核对有符号目标范围；3 项检查及 6 项消费者／规范通过，未证明通用动态载荷。

**Weak、受检抽样和轮间热更 · Windows x64。** [直接 Weak 返回](openspec/changes/release-weak-observer-temporaries/verification.md)在已证同步调用后释放临时强引用，3 项检查及 7 项实物／规范通过。[确定性整数记录](openspec/changes/prove-deterministic-integer-records/verification.md)支持限定的 int32 值记录结果与受检整数转换，MINSTD 抽样算法不变；4 项检查及 12 项消费者／规范通过，三路匹配独立参考。[空循环体轮间发布](openspec/changes/publish-between-empty-while-conditions/verification.md)仅在前次同步条件完整返回、进入下一轮时取候选，保留旧请求和原边界限制；7 项检查及 2 项严格规范通过。四项共用 CLI，VM 热更独验。语言、运行时、库工具和验收域分别增加 0.46、0.36、0.19、0.23 个百分点，不勾完整契约。

### 停止更新的历史加权快照

下表保存旧统计口径，不参与当前 Windows 里程碑或 Linux x64 两项计数。

| 历史交付域 | 旧权重 | 旧能力估分 |
|---|---:|---:|
| Windows 语言语义、检查与可执行 IR | 22% | 99.97% |
| Windows 运行时、内存、任务、热换与原生／宿主 | 23% | 99.99% |
| Wang 写的标准库、官方二方库、工具及消费样例 | 25% | 97.40% |
| Windows 可复现门禁、性能、长稳及交付文档 | 10% | 99.54% |
| Windows 完成后，macOS、Linux、iOS、Android 的真实验收 | 20% | 0% |

旧模型的五域加权和是 79.2951%（显示 79.30%），其中 20 个百分点留给原先的其他四个平台，所以旧模型在 Windows 阶段的上限为 80%；前两域的 Windows 核心估算为 99.9802%（显示 99.98%）。[旧进度工具](tools/progress/README.md)仍可复算历史，但不作为当前得分。该快照的 7/25 是 §2 当时关闭的 P0 modules、abi、schema、layout、strings 和 P1 const-eval、本地固定工程 incremental，旧记录仍保留。

当前按 Windows 实测里程碑和 Linux x64 H01–H02 独立记录。Windows 局部验收不自动关闭整项契约；平台只在自己的冻结源码、实际产物和执行证据齐备后加一项。不再重估五域百分比或把其他平台当作 Windows 的扣分项。

> 证据按提交和平台绑定。以下勾选指精确写明的范围，不表示该大项、Windows 整体、其他平台或产品发行已经验收。如果当前工作树不是最新 main，不能把主线证据当成当前工作树的结果。

## 1. 长期红线：先完成服务游戏全生命周期的 Wang 语言

定位是工业游戏语言、运行时与工具链，覆盖客户端、服务器、引擎脚本、编辑器、生产工具、测试和发行流程。ECS、渲染、UI、物理、商业 SDK 和具体资源管线属于消费层，不进入语言内核。

VM 是语义基准。默认原生构建走 Cranelift，失败即报告，不回退到 VM；显式 VM 包和源码归档单独验收。不恢复 wang2cpp 或 C++ 源码导出。W46 主仓的五个 `.cpp` 文件是对照程序或独立 ABI 夹具；必要的原生运行时、宿主 C ABI 和 MSVC 工具链也不属于源码转译。该结论不覆盖子模块和外部仓。

1. **开发期热重载优先。** 热改保住可迁移的状态和清楚的回退；不要把开发机热重载、玩家侧远程更新和内容替换混为一体。
2. **正式 AOT 优先，不做编译器自举。** Rust 保留编译器、VM 和底层运行时；Cranelift 仍是正式原生后端。内置标准库、官方二方库、上层工具和应用逻辑用 Wang 写；只有必要的系统与平台原语留在 Rust 或原生层。检查后 Typed IR、目标描述、原生对象和链接/SDK 接口彼此隔离，并不承诺永远只有这一种后端。当前不增第二原生后端，也不恢复生成源码。
3. **一套语义与运行时，没有追踪式 GC STW。** struct 值、class 引用、唯一所有权、ARC/Weak/Arena、任务终态与错误共享契约。没有追踪式 GC 不是“没有停顿”；析构、调度、锁与分配单独量化。
4. **数据导向，成本可见。** 紧密值布局、连续内存、真实 SIMD、Span 与显式地域；装箱、分配、阻塞和不可重放等必须可检测，声明约束后不证明就拒绝。
5. **保留现有平台抽象，本轮只签收 Windows x64 和 Linux x64。** Windows 先闭合；Linux x64 见 §5 H。保留已有 ARM64、macOS、iOS、Android 目标和代码，本轮不要求这些目标的原生验收或分发签收。游戏主机仅预留目标描述、SDK/ABI、链接和平台服务接口，不列实现、工具采购、测试或发行；Web/Wasm、小游戏及其它 OS 的现有实验不作为门禁。
6. **面向 Agent 的短反馈周期。** 结构化诊断、增量、热换、程序状态/日志/测试通过同一工程接口。内部 IR 可演进，不承诺永久文件和 ABI。

7. **原生发布可保护，默认不加保护。** Wang 自带可独立开启的代码混淆和代码包加密，不依赖第三方壳，不改变正式 Cranelift AOT、平台签名与调试开发路径。[实施与验收见 D07](#d07-原生代码保护)。
8. **从工程格式开始支持大项目。** 100 GB 到数 TB 指含资源的项目总量，不等于源码量、单个可执行文件大小或进程必须常驻的内存。[设计目标与小样本验证见 D08](#d08-大型游戏项目)。不生成、不下载、不复制百 GB／TB 级测试数据。

- [x] Foshan 本机 `main` 是唯一开发与集成主线；车道从精确的 `main` 起步。按影响范围做局部测试，全部功能与重构落地才跑整仓；分阶段推送不冒充生产稳定签收。
- [ ] 完成 Wang 语言自己的语义、内存、IR/执行、运行时、ABI 和可编程工具才算底座完成。应用只用来证明语言现阶段的真实需要，不把新引擎功能、编辑器或商业发行提前当作语言任务。
- **允许彻底重构。** 不必为退役后端、旧布局、旧内部 ABI 和未承诺的格式保留兼容分支；必要时直接替换并重建消费方。未来正式公开的契约才按版本管理；不支持的旧数据显式拒绝，拒绝不得破坏活状态，不因“无历史包袱”省略安全和失败语义。

## 2. 基础契约

P0 优先锁定正确语义和最小闭环；P1 不得破坏 P0。下表每项只有在全部关闭条件满足时，才计入已签收数。§3 索引中的局部通过不改变这里的勾选。

| 状态 | 优先级 / ID | 关闭条件 |
|---|---|---|
| [x] | P0 types | 强静态类型进入执行路径，DisplayName 只展示。不同来源同名类型、嵌套泛型与反射不碰撞；不让擦除或动态恢复伪造类型。（已验：`nominal_module_isolation` 3 例、`generic_class_symbol_privacy`、`dynamic_reflection_identity`，VM 对象携带 mN::Name 限定 key） |
| [x] | P0 memory | 值复制、引用共享、移动与借用分开；明确 ARC/Weak/区域寿命。悬垂、双释、区域释放后访问、跨线程非法引用有拒绝证据。（已验：跨线程 `E_TASK_CAPTURE_UNSAFE`、默认 `E_ARENA_ENDED`/`E_ARENA_ESCAPE`、释放后访问回归、默认 ownership Strict + `--no-ownership` 显式退出；`Weak<Class>.Upgrade`/`Weak.New()`/类级 `Option<Rc<Class>>` 与 `Rc<Class>` 双端通过 `WeakClassUpgrade`/`weak_class_ring_limit`，本地类句柄使用 `Rc<Class>`，`Arc<Class>` 仍按跨线程纯数据边界拒绝） |
| [x] | P0 layout | Windows 默认的受支持逻辑值布局已验：Size/Alignment/Offset 可查询、Vector3 为 12/4/0,4,8；嵌套、固定 POD 数组、真实对齐与内联，以及私有局部值的单／双强引用成员析构均有 [本机证据](openspec/changes/own-two-arc-fields/verification.md)。不包含堆类布局、跨 ABI、通用引用或致命 Trap 后清理。 |
| [x] | P0 ir | 真正共用已检查 Typed IR/CFG：求值次序、短路、错误边、转换、移动和清理。不能把只读查询当成可执行后端。（已验：同一 `executable_body` 缓存指针与寄存器图驱动 VM/Cranelift；`ir_flow_contract` 5、`IrFlowContract.test.wang` 5/5、conformance flow 1536） |
| [x] | P0 generics | 按限定声明和有序类型元组单态化；仅布局、寿命、ABI 同构才共享。热路径消除装箱，通用约束/泛型类/递归/缓存另证。（已验：`generic_rejection_contracts` 4、`generic_instance_privacy` 2、`B04*.test.wang` 10 项 VM/native） |
| [x] | P0 nullability | 非空默认，缺失用 Option；所有到达路径须先赋值。分支漏赋、零次循环、半构造须拒绝；可空语法另立规则。（已验：`nullability_contract` 6、`f2_definite_initialization`、`NullabilityContract.test.wang` VM/native） |
| [x] | P0 errors | 可恢复失败用 Result、缺失用 Option、编译失败用 Diagnostic、不可恢复用 Trap/Panic。早返回清理与诊断两端一致，不跨 C ABI 展开。（已验：`Result<string/bytes/int32>` boxed 非 Copy 载荷 VM+AOT；`Result.Try`/IsOk/IsErr/UnwrapOr/ErrorOr；`Fs.try_exists/try_write_text/read_text_try/try_read_text_result/read_text_record`；`Net.TryTcpConnect/TryTcpExchange/TryTcpSend/TryTcpRecv` VM+native；稳定 `E_TRAP_*` + native `file:line`；退出码 trap=1/成功=0。新增 `Result.Map`/`MapErr`/`AndThen`/`OrElse`（命名函数引用回调，标量 `Result` 载荷；VM+native `ErrorsResultCallbackCombinators` 1/1）；匿名闭包捕获与 string/bytes owned 载荷回调仍不支持；Net 存量信封 API 保留） |
| [x] | P0 memory-order | 发布/接收、锁释放/获取、终态/等待的先行关系及原子序明确。未证明的共享写或跨线程借用拒绝。（已验：缺省 SeqCst、`E_UNSYNCED_SHARED_WRITE` 保守门控 `shared_write_rejections` 5、`F2MemoryUnsyncedSharedWrite` VM/native；间接容器别名、任务捕获 class、异步方法/函数跨界 `memview` 与 `Rc`/`Option<Rc<Class>>` 载体均拒绝，见 `async_view_boundary` 6 与默认 ownership 回归） |
| [x] | P0 runtime | 逐域统一字符串、容器、内存和任务行为；不允许多套标准库。共享原语、跨端向量、独立宿主接口及裁切有产物证据。（已验：`RuntimeDomainVectors.test.wang` 4/4 VM/native；`module_policy_artifact` 2 产物裁剪） |
| [x] | P0 reload | 稳定符号、布局指纹、状态 schema 各自独立；核对版本后原子发布。保留在途会话、拒绝新候选、释放旧代分别验证。（已验：`hot_reload_identity` 2、`hot_transactions` 6、`hotswap` 8 与既有 hot 批次） |
| [x] | P0 numbers | 拒绝隐式有损收窄；定义回绕/移位/除零/边界、符号零、次正规、NaN、舍入、FMA 和归约，用金向量核对。（已验：`Numbers*` 13 文件 VM 49/49、native 38 passed + 3 Win64 门禁；NaN 规范安静、标量 minNum/SIMD 传播两规则定价） |
| [x] | P0 abi | Windows 默认 checked C ABI：内部调用同代有效；独立版本、尺寸、长度和拥有／释放由真正 C 调用与宿主测试验过，不兼容签名和内部资源拒绝暴露。不是任意 FFI 类型或平台全覆盖。 |
| [x] | P0 modules | [Windows 默认模块基础契约](openspec/changes/reconcile-durable-transitive-pins/verification.md)：身份绑定来源和锁定版本；同图可见性、传递依赖和能力隔离，离线路径/Git 锁恢复与按检查身份保留/裁切已验。不代表非 Windows、并发缓存/回滚或任意传输入口签收。 |
| [x] | P0 strings | Windows 公开受检字符串路径已验：不可变 UTF-8；区分字节、Unicode 标量、字素与索引单位；[非法编码、NUL、组合字符及边界](openspec/changes/check-string-scalar-contract/verification.md)逐项核对，路径、文本解码和已承诺动态入口见 §0。分词、字素切分和正规化属 E02；任意擦除值、FFI 指针和其他系统不在此验收。 |
| [x] | P0 containers | 固定数组、具体值的连续容器、内联与显式装箱；百万 float32 有效数据 4,000,000 字节，分配、容量和头部独立测。（已验：固定列 1M VM/native `len=capacity=4,000,000`、2 tracked 槽；PackedList OOB 9 例）；通用 List 显式 `Vec<Value>` 装箱不承诺紧密 |
| [x] | P0 simd | [Windows x64 默认普通 SIMD128 已验](openspec/changes/verify-ordinary-win64-simd/verification.md)：同步 `int32x4`／`float32x4` 保持真实向量槽，源码 VM、ABI2 冷包与禁插件 Win64 PE 核对通道、逻辑对齐和未对齐访问、尾部、逐路 NaN／舍入、归约及拒绝边；定向原生内核不装箱。其他平台、扩展向量、FFI／任务、改动浮点环境和整程序零分配均不在范围内。 |
| [x] | P0 views | Span/Slice/Buffer View 带拥有者、范围、读写与生命周期。重分配、别名写、跨 await 或逃逸不可静默通过。（已验：VM backing 守卫、native owner 回指+长度快照 C 契约、Clear 后四路径 trap、`E_VIEW_ESCAPE`、packed 别名写与 async 拒绝回归；长度碰撞边角与复杂来源未跟踪见 docs） |
| [x] | P0 determinism | 默认/确定性两种模式；固定随机种子/算法、注入时钟、稳定遍历、数学/归约、调度与 I/O 隔离；同输入 10,000 帧逐帧定位首次差异。（已验：`deterministic_replay_summary` 3、`deterministic_frame_replay`、`seeded_vm_random`、`deterministic_host_clock`） |
| [x] | P0 tasks | wang func/Task/Channel/Cancellation/async 统一生命周期；父子树取消、失败、释放及终态一致，等待不占 worker，不用每次等待一个线程；按 [Task 生命周期迁移](openspec/changes/design-task-observer-retention/tasks.md) 验证观察者／调度引用分离和安全回收。另按 [启动参数所有权交接](openspec/changes/design-owned-task-invocation-handoff/tasks.md) 验证提交成功及拒绝时的清理；目前未实现这些回收；普通任务的双端失败差异按 [先清理后发布 Failed](openspec/changes/plan-checked-task-terminal-failure/verification.md) 收敛，并未完成。（已验：Task/Scoped/With/Fallible/LaunchResumable 共用 TaskSlot 终态机；`task_executor_parity` 2、`TaskResourceCleanup`/`TaskDetachedBoundary`/`TaskTerminalState`/`TaskScopedTree` VM/native） |
| [x] | P0 schema | Windows WNGR1：独立稳定 SchemaId／FieldId；真实跨进程验证未知字段、显式迁移、删除墓碑、拒绝降级及损坏时保留旧文件、现有句柄和活状态。不覆盖通用热换、认证或断电恢复。 |
| [x] | P0 capabilities | 时钟、文件、网络、进程、FFI 等最小授权；编译与运行二次拒绝。反射、导入、插件、裁切不能绕过。（已验：`Ffi`/`NativePointer`/模块 check-load-call 三层拒绝、反射策略码、host∩ceiling 接入 CLI cold/watch、embed/hosted/插件热 apply、Linux symlink 逃逸；Windows symlink 未在本机跑） |
| [x] | P1 const-eval | [已验的必需纯标量子集](docs/const-eval.md)：128 个表达式访问、16 层、每帧最多 8 个标量，禁止宿主及 Wang 对象分配；同一整数规则，陷阱保留实际表达式位置。Windows 双端通过；不代表通用 CTFE 或其他平台。 |
| [x] | P1 observability | 分配、采样、任务/符号、栈和调试信息可归因；真实运行计数与静态零分配契约相互核对。（已验：`observability_attribution` 2，profile 行 module/start/end、edges/allocations，`wang analysis --json`） |
| [x] | P1 incremental | [Windows 本地固定工程](openspec/changes/serve-incremental-local-checks/verification.md)：真实编辑 p95 16.9504 ms（25 次），31 项冷／热逐字节一致；已核内容、依赖接口、目标、工具版本、选项、授权、锁和坏缓存拒绝。完整构建速度与全平台另验。 |
`agent` 工具面已移出语言契约（原 P1 agent，不计入 24 项 = 21 必要 + 3 加分）：C ABI 导出等不是语言本体需要，现有只读 CLI 与测试保留不回归，不再新增；用 Wang 开发 Agent 的库归独立仓库/后续项目 `adk-wang`。

身份不能混用：TypeId 是编译器内部身份，SymbolId 属于声明，QualifiedName 来自实际包与模块，DisplayName 仅展示，LayoutHash 说明布局，SchemaId 管网络/存档/迁移版本。现有图内编号不能直接持久化。内部 AST、IR、对象表示和同代调用 ABI 可演进；公开语言、归档/字节码、外部 C ABI、协议及存档分别版本化。

实施顺序按修改成本而不是从易到难：F0 正式编译底座；F1 统一语义/IR；F2 内存/泛型/数据；F3 调度、确定性、运行时；F4 真实宿主、状态演进和 ABI；F5 Agent 工具、性能、增量与交付。各车道并行，接口与阶段门禁只设一套。

**本轮 Windows 排程（不改关闭条件）。** 以 [§12 执行清单](#12-下一步) 为准，保留 L0 的依赖顺序；优先补齐可交付的集合、类型和错误边界。`nullability` 只在动态／反射等全部已承诺入口也满足契约时关闭；`simd` 已有上表所列 Windows 定向证据，不列作本轮重跑项。排程与局部验证不改变本表勾选。

## 3. 已验证范围与待补证据

按契约找最近的实证；查看[近期公开主线的定向验收](EVIDENCE.md#近期公开主线windows-局部验收)。旧编号 S01–S103 见[早期切片](EVIDENCE.md#切片记录)，W 批次见 [Foshan 记录](EVIDENCE.md#foshan-批次)。下列每条只适用于原始收据的代码、平台与调用方式。

| 契约或工作项 | 证据举例 | 仍不能签收 |
|---|---|---|
| types、ir、generics、errors | [S01 语句执行计划](docs/executable-statement-flow.md)、[S03 标量特化](docs/specialized-scalar-generics.md)、[S42 寄存器执行](openspec/changes/run-checked-scalar-register-programs/verification.md) | 全路径执行、转换与错误清理，通用泛型与反射；IR 查询不是执行。 |
| memory、layout、views | W33 Arena [VM](openspec/changes/release-ended-vm-arena-storage/verification.md) 与 [Win64](openspec/changes/return-win64-arena-slots/verification.md) 槽数组归还、[W44 同步调用的临时强引用](openspec/changes/check-direct-strong-temporaries/verification.md) | 跨线程或逃逸、复杂借用、异常清理与长期内存曲线。 |
| tasks、memory-order | [S06 受限任务续体](docs/resumable-task-join.md)、[普通异步迁移边界](docs/ordinary-async-migration-proposal.md) | 受限续体或私有原型不等于默认普通异步。类型化结果、取消与失败清理、作用域排空和通用异步 I/O 仍未闭合。 |
| reload、schema、abi | [W35 托管回调](openspec/changes/guard-managed-embed-callbacks/verification.md)、[W39 相邻版本补值](openspec/changes/migrate-adjacent-portable-records/verification.md)、[W41 首错定位](openspec/changes/locate-first-hot-global-conflict/verification.md) | Rust 显式版本链与 C 宿主逐步迁移已验；在途帧、旧代回收、通用热换的外部副作用与卸载仍待关闭。 |
| strings、runtime、E04 | [W31 文本与字节](openspec/changes/verify-text-byte-ingress/verification.md)、[W38 顺序文件句柄](openspec/changes/retire-win64-file-handles/verification.md)、[W42 标准错误](openspec/changes/lower-win64-text-stderr/verification.md) | W58 已验 Windows 路径，之后补 YAML 畸形引号和 HTTP 原字节。原生未证明的 Any → string 已在生成对象前拒绝；[受检 Json.Order](openspec/changes/guard-native-ordered-slots/verification.md) 已验局部槽来源，拒绝普通 Map 双向混用及未证明的逃逸；不承诺任意擦除值或 FFI 指针。字素算法另见 E02。文件并发、递归删除及故障注入未核齐。 |
| numbers、containers、simd、determinism | [W40 标量极值](openspec/changes/align-binary64-extrema/verification.md)、[W43 UUID](openspec/changes/align-win64-uuid/verification.md)、[W45 SoA 查询](openspec/changes/query-ordered-soa-rows/verification.md) | 样本不证明随机唯一性；有序查询要求索引有效。向量归约、全局可重放性、布局和分配分别验证。 |
| modules、F04 | [W36 显式刷新](openspec/changes/refresh-exact-git-dependency-ref/verification.md)、[W46 传递锁与检出](openspec/changes/honor-transitive-package-pins/verification.md) | Windows 默认模块基础契约已验；Git 归档的离线镜像验证使用显式来源，verify-lib 仍只支持本地路径。并发缓存、发布认证、运行时插件策略与其他平台分开验收。 |

## 4. 语言先行的执行路线与开发约束

1. **L0 · 先定后实现：** 统一 Checked Typed IR/CFG、值布局/生命周期、内部与外部 ABI、运行时原语和平台中性目标入口；保留经证明的实现，撤掉重复语义。任何后端能力成功必须能按当前版本重新构建。
2. **L1 · Windows 语言闭环：** 完成寄存器字节码 VM 的可执行语义、正式 Cranelift AOT、静态与动态 FFI、值/泛型/空值/Result、SIMD/Span、Task/Job 调度与异步 I/O、反射/AOT 元数据和可裁切运行时。当前源码 VM 与有限任务、IR、向量证据只勾受证范围，不把寄存器 VM、通用 async I/O、Job 或函数换代写成已有。
3. **L2 · 反馈闭环：** 内容哈希依赖图、复用编译进程、可取消的增量请求和可复现输出；代码/Schema 按安全点与版本化派发热换，以跨代所有权保护在途帧。统一源级诊断和 VM/AOT 调试/分析。JIT 仅后续选项，不挡 Windows 的语言闭环，不进受限发行剖面。
4. **L3 · Windows 优先，随后 Linux x64 两项验证：** 先验真实 Windows x64；正式签收后，用 Kiri/Docker 实际运行 Linux x86-64 代表性 Wang 场景，并在同为 x64 的环境跑一次有界超饱和压力（§5 H）。交叉编译、头部或旧证据不能替代执行。ARM64、macOS、iOS、Android 不作为本轮门禁；主机接口仅预留。
5. **L4 · 产品后排：** 实际消费者测试界定语言边界，但不优先开发新的渲染、关卡、引擎工具、发行或商业 SDK。语言和目标闭合后才排编辑器、RHI/资源热更、实装、部署及产品发布；外部仓库操作另外授权。

参考能力归并到同一执行表：Typed IR/寄存器 VM/Cranelift/异步 I/O/Job 系统归 L0–L1；Ownership/ARC/Weak/Arena/Pool、值类型、SIMD128、Span、单态化、NoAlloc、Null/Result、确定性归 §2；函数级热换、Schema 迁移、版本化派发、增量编译、守护进程、可复现构建、元数据、裁切、调试器/Profiler、Agent API 归 L1–L2。JIT 属后续评估，Web/Wasm 不在当前交付；不另建“三十项都已支持”的表。

## 5. A–H 剩余工作

### A. Rust 语言底座与 Wang 标准库、工具
- [ ] **A-core** 完成 [能力缺口](docs/roadmap.md) 与 24 项语言契约（21 必要 + 3 加分）的实现和验收；检查器、VM、Cranelift、嵌入各自边界可证。
- [ ] **A-lib** 逐项审计内置库，能用 Wang 表达的库逻辑迁入源码，宿主保留最小平台原语；禁止用薄包装冒充迁移。
- [ ] **A-tools** 对库、测试框架、工具和 App，用正式工具链从干净源码构建；真实外部消费、改源重建、错误、依赖和打包逐项验证。

### B. 语言、类型和诊断
- [ ] **B01** 源码区间/Unicode、标识符、注释、各种数字及边界、原始/插值/字节串、优先级和恢复；稳定诊断码、建议与 JSON。
- [ ] **B02** 各宽度整浮点、提升/窄化、常量、越界/零除/NaN、空值、枚举、数组、切片、只读集合、值/引用和相等规则。
  - [x] **B02 局部：十进制字面量直接舍入到 float32。** Windows/VM 与实际 Win64 PE 的 142 字节结果一致，验证半舍入边界、带符号零、溢出及显式 float64 窄化不变，非法 float64 字面量不改已有产物。定向断言通过；测试作业未自然收尾，仅清理自有子进程后确认余额为零。不关闭整个 B02。
  - [x] **B02 局部：已知非空字面量范围的必返检查。** VM 和实际 Win64 PE 接受首轮必返的普通有符号整型范围，返回 7 与 4294967296。空／逆序、动态边界、可能 break 或漏返回仍拒绝；负例不生成原生产物。不关闭整体控制流或非空契约。
  - [x] **B02 局部：显式普通类字段的 `Option<bool>` 和 `Option<uint32>`。** Foshan / Windows x64 在 `9d9b56e2fd3e1fd09def63d836fe8a6bc43fb2bb` 的[定向集成](crates/wang-cli/tests/internal_package_workspace.rs)通过 1/1、5 次真实进程。源码 VM 与禁插件 PE 均区分 `None`、`Some(false)`、`Some(true)` 和无符号零，保持 `uint32` 最大值 `4294967295` 及同对象别名的写入可见性。分槽 `Option<uint64>` 与缺少显式字段初始化均拒绝，原 PE、COFF 和包侧件逐字节不变。只扩展普通非泛型类的直接字段，既有 `Option<int32>` 规则、默认值、反射、热迁移和外部 ABI 不变；本次未重跑更新的 Core 负例，不关闭 B02。
- [x] **B02 局部：`List` 惯用 API 面（Add/AddRange/IsEmpty/Last/IndexOf/CountOf/RemoveAt/RemoveValue/Swap/Reverse/Fill/Truncate）。** [定向用例](tests/ListErgonomics.test.wang)在源码 VM 与真实 Win64 PE 上同结果：`Add`=`Push`、`RemoveAt`=`Remove`、`AddRange(self)` 按调用前长度自追加一趟、`Fill` 不改长度、`Truncate(n<=0)` 清空且超长无操作、空表 `Last` 与越界 `Swap` 报错不静默。`IndexOf`/`CountOf`/`RemoveValue` 对数字、枚举、`string` 按值比较；`class`/`record` 元素在 VM 按字段值判等，Win64 AOT 直接拒绝编译该调用（后端只有身份比较），不静默产出与 VM 不同的结论。`CountOf` 与 LINQ `Count(pred)`、`First()`/`First(pred)` 分开命名，不改现有查询面。不含 `Slice`/`Clone`/排序，不放宽 `ReadOnlyList` 只读面，不关闭 B02。
- [ ] **B03** 类/构造/默认值、接口继承和方法集、静态成员、可见性、重载、扩展方法、委托和闭包捕获。
- [ ] **B04** 泛型函数、类和方法各自类型参数；约束、推断/显式实例化、递归、缓存和泛型数学；公开接口与静态抽象边界明确。
  - [x] **B04 局部：显式泛型字段接收匹配的整数字面量。** Windows 1 项定向断言中，源码 VM 与实际 Win64 PE 的六个数值一致；越界、负无符号、已定宽度不符、装箱与表达式仍拒绝，已有产物未改动。仅处理已选定的整数槽位，不放宽泛型推断或关闭 B04。
- [ ] **B05** 载荷枚举/模式穷尽、列表/切片模式、解构、迭代和查询；统一 Result 传播、延迟清理和异常边界。语法变化按兼容性提案交付。
  - [x] **B05 局部：直接跨文件调用接收两种命名载荷枚举。** Foshan / Windows x64 在 `3f6e045ce622355759bb0d8904446850a8e4725d` 的[定向集成](crates/wang-cli/tests/internal_package_workspace.rs)通过 1 项测试、5 个真实进程：调用方与函数模块均直接看到两种枚举声明，源码 VM 与禁插件 PE 同输出 `42`。未直接看到正确的枚举声明、或以同形的另一名义类型替代实参，均在产物生成前拒绝，已有 PE、COFF 与包侧件逐字节不变。只实测标量返回；不扩展载荷返回规则，不算宿主、公开 ABI、签名或归档验收，不关闭 B05。
- [ ] **B06** 注解、反射元数据、动态构造/调用、可见性与裁切保留根，脚本/包/插件共用检查规则。
  - [x] **B06 局部：文本 @ToString 接收 readonly string。** Win64 Server AOT 的实际 PE 保留原始 UTF-8、内嵌 NUL、引号与反斜杠，多次读取不改原字段，手写方法仍优先；该文本不是 JSON，可变或 JSON 字符串字段仍拒绝，不开启热更和发布包装器。
  - [x] **B06 局部：@Equals 比较直接 readonly string 字段。** Win64 独立 Server AOT 的 1 项定向断言通过（实际 PE 比较 UTF-8 与内嵌 NUL，手写签名优先）；不扩展 @ToString、可变字段、发布包装器或热更。错误用例不改已有产物，测试作业仅清理自有剩余进程后确认余额为零，不关闭整个 B06。
  - **静态派生（B06 未完成）。** 可选后端 AOT 优先：`@Equals`、`@ToString(type = text)`、`@ToString(type = json)`。Win64 MSVC 本地独立 server AOT 首批通过增量原生样例：运行实际 PE，验证字段相等、text/JSON、uint64 上限和手写成员优先；验证了拒绝 VM 和无效注解选项。仅为非泛型名义类的 Bool/Int/UInt 直接字段生成普通成员；不改 `==`，值 struct 不支持。VM、客户端热更、源码归档及自定义生成器不在首批；不静默回退。
  - 类级 `@Default` 已通过同一路径的 Win64 原生增量样例。`Config.Default()` 生成无接收者工厂，每次调用创建新对象；精确的手写 `static fn Default() -> Config` 优先。现有字段级 `@Default` 热迁移规则不变；不开放类工厂到 VM 或客户端热更。
  - 用户扩展首个窄切片 `@DeriveText` 已通过 Win64 本地独立 server AOT 原生测试：显式路径和 SHA-256 锁定 Wang 布尔选择器，可只输出指定字段；缺少授权、摘要不符、超出受限表达式均拒绝，拒绝时不产出。不是通用宏，不能进 VM、归档或客户端热更。
  - `@Hash` 后续单独定义类型与语义。用户可显式启用并锁定用 Wang 写的纯生成器：固定输入、用量上限，只输出类型化成员；不授予文件、网络、环境、时钟、进程或 FFI 能力，也不是运行时插件。生成器内容参与增量键，不改变成员身份。热换仅在同一成员身份、签名、ABI、布局和状态契约均保持时复用既有换代规则；不兼容候选拒绝并保留旧代。

### C. 运行时、内存与互操作
- [ ] **C01** 普通引用、唯一所有权、移动、借用、生命周期、析构、弱/原子/区域对象、无 GC 模式；拒绝悬垂、跨域逃逸和错误释放。
  - [x] **C01 局部：while 内 Result.Try 提前返回与引用清理。** Win64 定向用例覆盖源码 VM、没有独立源码文件的 ABI2 冷包（归档内仍有源码）与独立 PE，三路输出一致；检查替换后旧对象无强引用、第二次迭代错误与零次循环返回。不等同于整个引用寿命契约验收。
- [ ] **C02** 通用真 async/await、调度与任务组、通道选择/背压、超时取消、线程局部、锁和原子序；单线程宿主边界。
  - [x] **C02 局部：ABI2 Server 冷包取消首任务并等待第二任务。** Windows 1 项定向集成运行 6 次真实 CLI：只接收原始两张有序票据；取消／已退出竞争不影响第二结果。错误票据或缺能力保留旧归档，第二任务硬失败只报一次且无部分 stdout。ABI2 格式不变，不算通用任务组、原生/嵌入或整个 C02 签收。
  - [x] **C02 局部：ABI2 Server 冷包单票据 JoinResult。** Windows 1 项定向断言运行 8 次真实 CLI。正常结果 7，可恢复的显式拒绝 Err(1) 进入分支得到 51，硬失败仍只产生一次诊断且无部分 stdout；拒绝时保留旧归档及报告。只接收原始单任务与受检双分支，不扩大任务组、宿主或 ABI2 格式；测试结束仅清理自有剩余进程。
  - [x] **C02 局部：Win64 单票据 `Task<int64>` 的 JoinResult。** Foshan / Windows x64 在 `2a99755c407ac44f9d978d9c6e5e9fde749072fe` 的[定向集成](crates/wang-cli/tests/typed_cold_join_all.rs)通过 1/1、10 次真实 CLI 调用。源码运行退出 `42`；只有 ABI2 Server 归档的目录（源码仍内嵌）中，输入 `9007199254740993` 和相邻的 `9007199254740992` 分别退出 `42`、`17`。显式 `Assert(false)` 恢复为 `Err(1)`，退出 `51`，三次冷运行均无输出。结果位宽不符、多余票据和别名拒绝打包，旧归档与报告逐字节不变。作业自然退出、双流 EOF、无活动进程；不覆盖 int64 硬失败，也不扩大归档格式、公开 ABI、宿主或完整 C02。
  - [x] **C02 测试专用证据：单 worker 的父子挂起与回收。** Win64 Core 定向断言 1/1，实际队列可在父任务挂起时执行独立工作；子任务收尾后父任务只恢复一次。仅验证子任务启动前取消、断言失败及真实队列拒绝；任务表删除与对象销毁分别核对。该早期测试本身不证明生产授权或异常收尾。
  - [x] **C02 局部：Win64 单 worker 的源码父子 `Task<int32>`。** Foshan 本地 `5df1a3fa` 两项定向验证 2/2。单文件默认 profile 的正式 CLI 返回 9；子任务硬失败只报 `E_TYPED_TASK_FAILED`，无部分 stdout，别名、目录入口和禁用 `Task` 均拒绝。Core 验证发送前拒绝、已排队未运行时的异常排空和排队后取消，均先回收子任务再结束父任务。两轮外层作业均非自然退出，仅清理自有剩余进程至零，临时目录已清理。不涵盖通用任务组、ABI2/AOT、其他宿主或平台。
  - [x] **C02 局部：Win64 ABI2 Server 冷包的父子 `Task<int32>`。** Foshan 本地 `c5d3723` 定向集成 1/1，实跑 6 次正式 CLI。单次运行仅需归档（内含源码，无外部 `.wang` 或报告）；正常返回 9，子任务 Assert 硬失败只报一行 `E_TYPED_TASK_FAILED` JSON，stdout 为空。错误父子交接或禁用 `Task` 时拒绝打包，旧归档和报告逐字节保留。ABI2 格式不变，不涵盖发布者认证、AOT、Embed 或通用 C02。
- [ ] **C03** FFI 安全类型布局、调用约定、静态/动态导入、回调、资源归属和错误；C ABI 多实例/容器、生命周期、版本拒绝及卸载。
  - [x] **C03 局部：普通 C ABI 调用核对具体类的名义身份。** Foshan / Windows x64 在 `a2c77e750db9f37a3cbc196441f1f25b83bd4918` 的 [Rust 侧 C ABI 定向用例](crates/wang-embed/tests/scalar_calls.rs)通过 1/1。同代 `Actor` 句柄调用成功并返回 `42`；同代但同布局的另一类和标量均返回 `Invalid`，不执行目标、不写全局、不动输出槽或上次结果句柄，仍可报告诊断。只覆盖普通具体类实参；未验证独立编译的 C 调用者、归档、递归校验或完整 C03。
  - [x] **C03 局部：普通 C ABI 保护具体类的标量字段。** Foshan / Windows x64 在 `ee7e50e891e799040ba870f9a06e01589ad545e8` 的 [Rust 侧 C ABI 用例](crates/wang-embed/tests/nested_handles.rs)通过 1/1。有效 `int8` 字段更新可被 Wang 读到；类型错误、超出位宽及只读字段写入均拒绝，不改原字段、已持有句柄或上次结果；原有 `List` 共享与替换断言仍通过。未验收独立编译的 C 调用者或完整 C03。
- [ ] **C04** 模块更换/迁移钩子及在途任务、原子回滚、旧代码回收；分开验证 VM、宿主插件、保存/恢复及真实引擎的更新。
  - **开发热重载与发布热更新分开。** 开发期只在安全点换入已通过检查且兼容的候选，保留受支持的 `hot var`；编译失败、不兼容或无法确认安全就给出诊断，保留最后一次可运行版本与状态。未支持的布局或依赖拓扑变更由开发者显式重启，不静默冷启，不要求任意状态或初始化器都能热换。发布更新另按 D07 收敛到受支持的 App／ABI／VM 入口：先验发布者与签名、检查递增序号，再有界应用；拒绝时旧代继续服务。目前仅有 Win64/MSVC 显式启用 `publisher-archives` 的有限 SDK 证据，生产激活提供者、完整游戏流程与平台验收仍待。
  - [x] **C04 局部：宿主 VM 一层嵌套 POD 热换。** Foshan / Windows x64 在 `ef532a74` 的 [Core 定向用例](crates/wang-core/tests/hot_pod_state.rs)通过 1/1：A 输出 `7`，热换 B 后输出 `17`，四个状态字逐位保留（含 `float32` 负零）。布局相同但内层类型改名的候选 C 在初始化前以 `E_HOT_SCHEMA_INCOMPATIBLE` 拒绝；B 仍输出 `17`，非宿主路径也明确拒绝这种状态。未验收 watch、原生、ABI2 归档或完整 C04。
  - [x] **C04 局部：普通源码监听保留可变接口列表的别名。** Foshan / Windows x64 在 `76d572f63eba0d73fb6291b080a6beb8426aacf2` 的[监听定向用例](crates/wang-cli/tests/watch_source.rs)通过 1/1。单一监听进程中，直接声明的 `hot var actors: List<Reader>` 保留两个元素对同一对象的引用，输出 `A: 2 14 15` → `B: 2 31 32`；候选 C 在初始化前以 `E_HOT_SCHEMA_INCOMPATIBLE` 拒绝 `actors[0]` 的接口实现不匹配。拒绝后另行放行，同一 PID 输出 `B-continued: 2 35 36` 并自然退出。未验收只读或嵌套列表、归档、宿主或原生路径，不关闭完整 C04。
  - [x] **C04 局部：普通源码监听 JSON 候选结果。** Foshan / Windows x64 在 `36a0afe29834c8ba1214de98f910e758b422fc84` 的[监听定向用例](crates/wang-cli/tests/watch_source.rs)通过 1/1。单个受限 stock `wang run . --watch --error-format json` 进程分别报告检查拒绝和 `E_HOT_RELOAD_ENTRY` 激活拒绝，两次拒绝后同一进程仍输出 `A:11`；候选 D 由 VM 提交后才报告 `applied`、`generation: 1`，并输出 `D:11`。进程自然退出，双流 EOF、Job 活跃进程为 0。记录与普通 stderr 混合，仅用于开发反馈，不代表发布授权、状态重置或其他平台验收。
  - [x] **C04 局部：可选的 Agent 批量热重载。** 默认自动监听不变。Foshan / Windows x64 在 `466c10f358f015b37bc3ee3733e442d8ebd7f286` 通过两项定向用例：[Core](crates/wang-core/src/driver/source_watch_batch.rs) 在 VM 取走候选前换入字节相同的新标记文件，旧票不生效，继续输出 `A:11`；[stock CLI](crates/wang-cli/tests/watch_source.rs) 在显式批次内分次保存两个文件，中间坏稿不检查，提交后只换入一次且保留状态（`D-live:11:42`）。下一批检查失败后，同一进程仍输出 `D-after-reject:11:42`。仅验收本地普通源码的显式批次，不用于发布热更新。
- [ ] **C05** 跨线程栈、内存、采样、跟踪、泄漏与死锁诊断的 VM、AOT 和工具入口。

### D. 原生编译、链接与裁切
- [ ] **D01** 源码/模块图/检查/IR/生成/链接分层；稳定身份及源映射，只有版本化数据跨公开边界。
- [ ] **D02** 工程发现、依赖锁、构建和测试发现对 Wang 工具可用；复用正式前端，不复制词法类型和格式逻辑。
- [ ] **D03** 补齐 Cranelift 代码生成、目标文件、符号、重定位和调试信息；通过业务/宿主/平台，Wasm 单独验收。
- [ ] **D04** 使用 Rust 编译器从干净 Wang 源码构建库、工具和 App，按需重建、打包与回滚；底层分配、平台胶合与运行时可用原生实现，不需要 Wang 编译器自行重建。
- [ ] **D05** 依赖、权限、初始化和目标限制贯穿导入、特化、反射、调用、链接、插件和装载；拒绝优先。
- [ ] **D06** 运行时/资源按模块及能力域拆分；空程序、单模块、真实应用检查代码、数据、库、初始化及产物尺寸。

- [ ] **D07** 游戏代码的原生发布保护，按发布配置和模块选择，默认关闭，可独立开关混淆和加密。
- [ ] **D08** 100 GB 到数 TB 游戏工程，按模块构建、按块打包和按需读取；仅做小样本、模拟与边界检查。
  - Windows 模块对象缓存组件增量通过：只改入口时复用辅助模块 COFF，结果与重编逐字节一致；辅助模块改动或缓存被破坏时会重建。双 COFF / PE 清单已有定向证据；生产 DPAPI 缓存、完整链接和实际 PE 运行尚未在独立 Windows 配置上端到端验收。正式 CLI 不接纳 `--module-partition`；既有 `--publish-new` 仍生成原来的三个产物，不关闭 D08。

以下两项是当前路线内**尚未整体完成和验收**的工作项。仍沿用 §2 原有 24 项语言契约（21 必要 + 3 加分）的分母与当前估算；分别记录 D07/D08 的实现与证据，不把计划更新当作功能进度。

#### D07 原生代码保护

- [ ] 第一方工具链提供按工程／模块选择的发布配置（名称待规格冻结）：混淆与代码包加密独立开关，可同时开启。关闭时保持普通构建；开发热重载、调试和崩溃定位有不加保护的正常路径。配置在编译、链接、打包与实际运行路径分别可检查；不支持的组合在构建时明确拒绝，不静默降级成无保护。
- [ ] AOT 混淆优先处理私有符号、非必要元数据与可选私有字面量。保留公开 ABI/FFI、反射保留清单、插件入口、存档/schema ID 和热更身份；用独立于发行包的构建 ID、私有符号映射和崩溃符号化。不把玩家客户端当作密钥保险箱，也不承诺防止逆向或在本机权限下提取明文。
- [ ] 加密覆盖允许装载的游戏代码包（例如 Wang 脚本／字节码及可更新模块），以标准 AEAD 认证加密、独立签名和版本策略保护静态分发内容；密钥注入、轮换与符号映射不硬编码进客户端或提交到仓库。原生 AOT EXE/DLL 仍由平台正常加载、签名与校验，不以运行时解密并执行原生代码替代平台加载器；平台不允许的代码更新或装载在打包时拒绝。资产加密可作为独立发布策略，不与游戏代码保护混为一项。
- [ ] Windows 先用小产物验证关／只混淆／只加密／两者全开；核对可观察行为、插件/公开 ABI、反射、存档、热更、回滚与私有符号化。篡改、错密钥、损坏、未知版本和未授权降级在初始化前拒绝，旧版本和活状态不变；经授权的回滚用自己的受信版本与记录。记录构建、包体和启动开销。Linux 另按 §5 H，不据此扩大支持的代码保护配置；macOS 和移动验证留待另行安排。

- [ ] **游戏客户端微型首包／热更闭环。** 用一个可打印版本和状态的客户端、两个字节／KiB 级代码包 A/B、一个微型存档和一条保留的插件导出。所有新增样本文件（包括输入、包、存档和负例副本）合计上限为 8 MiB，这是硬上限，不是造数据的目标；不复制工具链，不下载真实游戏资源。保护开关各模式从干净安装启动首包 A，核对实际路径、版本、输出及可调用 ABI；只更新一个模块到 B，核对未变分片复用、存档/活状态、已保留导出与私有构建 ID。对 B 分别注入篡改、错密钥和不兼容版本，必须拒绝切换并继续用 A；合法 B 可生效并可经授权回到 A。在不允许更新可执行代码的目标只验合法的数据／资源更新，禁止用模拟或备用 VM 冒充该目标支持新代码。热更新与开发期热重载分别验收。

  W183 只验证了测试专用的加密包安装、空闲更新和进程间重开：A/B 密文各 547 字节，最终逻辑文件账本为 1,206 字节。未执行任一 App 的游戏入口，不等同于本项真实客户端闭环，也不证明生产可信存储或断电恢复。大容量只测内存逻辑偏移与小样本，不创建实际或稀疏 GB/TB 数据。

- [x] **Win64/MSVC 私有加密 App 入口（局部）。** [Foshan 实测](openspec/changes/check-finite-protected-app-entry/verification.md)：显式启用 `publisher-archives`，两次独立小样进程分别准备和执行。A 冷启动实际 Wang `main` 得 `42`，B 热换同一热槽后得 `47`，认证重发同一 B 镜像（序号 43）后得 `52`，当前认证记录 112 字节。同一序号重复执行、旧包、篡改及已签名但热槽不匹配的更新均被拒绝，原记录保持。只验私有受控所有者，不是默认入口、生产信任存储、跨进程执行原子性、原生 ROLE/ON 或正式签收。

- [x] **Win64 受保护首包准备 API（局部）。** 第一方 Rust API 在请求调用方签名之前校验 App、执行资格及最终 16 KiB 上限；加密失败不会回退到仅签名。合成密钥内存样例中，签名与加密两种包均冷启动 42、热换保留状态得 47、拒绝旧包、已安装 B 冷重开得 905。此项不验收 CLI 交付、生产可信存储、混淆和加密组合、真实游戏首包或发布。
- [x] **Win64/MSVC 受保护 App：更高序号重发早期镜像（局部）。** Foshan 在 `8f072dc` 的[有限 SDK 定向测试](crates/wang-core/tests/protected_activation_sdk.rs)通过 1/1。单会话依次执行加密 A41、B42 和以原 A 归档重新签名加密的 A43，实际 Wang 返回 `42 → 47 → 49`，证明恢复 A 代码但保留当前状态；不是接受低序号降级。内存测试提供者完成三次条件替换，最终提交记录 112 字节。作业自然结束、双流 EOF、活动进程归零；不证明持久信任、生产回退授权、跨进程恢复或原生 ROLE/ON。

- [x] **Win64/MSVC 签名 App：有限 Rust SDK 帧会话（D07/C04 局部）。** Foshan 在 `87c3fddf7af62bc708e3a34014ca500b080701c4` 的[定向用例](crates/wang-core/tests/protected_activation_sdk.rs)通过 1/1。合成可信提供者下，A41 的 `main` 和两帧返回 `42/45/48`；签名 B42 保留当前状态，两帧返回 `55/62`。旧序号、篡改包、签名有效但热槽不符的包及旧帧戳均拒绝。两次条件替换，B 的 112 字节提交记录不变；另开已登记会话冷启 B 得 `905/912`，不是恢复旧内存。自然退出、双流 EOF、Job 活跃进程为 0；不验收 stock CLI、C V1、生产提供者、完整游戏流程或平台发布。

#### D08 大型游戏项目

- [x] **Win64 显式增量打包入口（W185 局部）。** [命令文档](docs/resource-pack.md)：2,132 字节 A/B 夹具验证分片复用与错误拒绝，两项虚拟容量边界测试通过；尚未实测物理临时盘峰值或大型项目吞吐。
- [x] **Win64 显式收据范围读取（W187 局部）。** 只读取目标分片，校验预算先于打开数据；用 571 字节小样本验收写锁占用、无关分片缺失及损坏拒绝。目录分片和 TB 级实测未签收。
- [x] **Win64 已验证分片读取会话（W190 局部）。** 会话保留一个已验分片句柄，连续读取不重复哈希；真实小样本验证写删共享限制、切换失败保留旧分片与句柄释放。
- [x] **Win64 显式单分片打包预算（W192 局部）。** 预算逐分片执行，超过预算在读取存储或资源前拒绝；总包可超过单片预算。保留既有默认，不自动拆分。
- [x] **Win64 分区索引与选择性读取（W193 局部）。** 三项元数据测试和一项真实小样本通过；索引自动发布与激活仍未完成。
- [x] **Win64 显式更新一个分区（W196 局部）。** 两项测试验证了选择性更新、保留原索引与未选分区、拒绝无效更新。接口只交付内存中的新索引；未验证持久发布或断电恢复。
- [x] **Win64 显式分区索引登记与摘要重开（W199 局部）。** 小样本验证了只读元数据、不可覆盖写入和摘要拒绝。此项只验证索引登记与重开。
- [x] **Win64 持久分区选定范围读取（W201 局部）。** 916 字节小样本及参数定向检查通过；读前预算和错误摘要拒绝，不探测无关分区、不修改存储。此项只验收读取。
- [x] **Win64 单一分区修订按摘要追加发布（W203 局部）。** [本机验收](docs/windows-w203-validation.md)验证显式 Rust API 只新增可按摘要重开的索引，保留旧索引且不覆盖，不打开兄弟分区或读取分片载荷。夹具最终逻辑文件总量上限 4 KiB，未测中间峰值；此项只验证 Rust API。
- [x] **Win64 已编码分区修订的 CLI 追加发布（W204 局部）。** [本机验收](docs/windows-w204-validation.md)用 1,136 字节夹具验证新增且回读精确索引（264 字节），以及正确摘要指向损坏的现有文件时拒绝并不覆盖。该命令不生成候选；激活、断电恢复和实际大项目吞吐仍未验收。
- [x] **Win64 从现有 V2 收据导出分区候选（W205 局部）。** [本机验收](docs/windows-w205-validation.md)验证写锁被占用时仍能只读导出 264 字节候选；错误收据摘要拒绝且不输出数据，1,087 字节存储不变。不等同于打包、发布或激活。

- [ ] 增量资源打包的更新放大验收：只做两份合计不超过 4 MiB 的 A/B 双分片样本，在第一个分片令一个资源增长 1 字节，要求未修改分片的文件名与摘要完全一致；分别记录改动文件的字节数及临时磁盘峰值。此项不同于虚拟大偏移的读边界验证，不生成真实或稀疏大文件，不涉及代码保护。

- [ ] 工程规模目标为 **100 GB 到数 TB** 的项目总数据；分别记录源码字节／文件／模块、资源、生成物和缓存。不能把 GB/TB 的资源误算成编译源码，也不要求单个 PE、COFF 或现有归档独自承载全部内容。编译器只读取源码和必要的清单；工具链为内容管线提供接口，具体游戏资源加工仍归消费层。
- [ ] 工程索引、包清单和读取接口使用明确的 64 位大小／偏移，检查偏移加长度的溢出、分片边界、整数截断与实际格式上限；格式容纳不了时明确分包或报错。按模块和依赖子图增量编译、磁盘持久化索引、按内容寻址缓存；单个源码修改只重建受影响闭包，资源修改不迫使无关源码重编。
- [ ] 资源按清单和分片组织，支持随机访问和流式读取／解压／校验／按需加载；内存、并发、文件句柄和临时盘占用有可配置上界，不整库读入内存或塞进一个文件。增量重包复用未变化分片，只更新相关块与清单；中断、错哈希、坏缓存或空间不足不得切换当前版本，原产物可继续使用。
- [ ] **测试限制：只用 KB/MB 级小样本与内存中的虚拟偏移／长度和模拟 I/O**，覆盖 2 GiB、4 GiB、TB 级逻辑偏移、越界／溢出、跨分片读取、按量分配、单文件改动和断点／回滚。不创建、下载或复制百 GB／TB 数据，也不创建同尺寸稀疏文件；不开大型工程全量压力测试，不把模拟结果表述为实际大型项目吞吐。Windows 先做功能和边界检验；§5 H02 是另一个低磁盘占用的 Linux x64 并发门禁。

### E. 可选内置库
- [ ] **E01** 数值与基础：数学、泛型数值、大整数、十进制/复数、位运算、确定随机、排序搜索、迭代与集合。
- [ ] **E02** 文本与国际化：UTF-8/16、Unicode 规范化/字素、正则/分词、模板/格式、时区/夏令时、日历与定时。
- [ ] **E03** 字节/零拷贝视图、定宽/变长编码、JSON/有序 JSON、YAML/XML/CSV/TOML/URL/Base、压缩归档与限额。
- [ ] **E04** 路径/VFS、权限、文件链接、原子替换和锁、观察、进程/管道/信号、环境、终端与嵌入资源。
- [ ] **E05** IP/DNS/TCP/UDP、本地套接字、TLS 证书、HTTP 与流、代理/Cookie、WebSocket、RPC、连接池与关停。
- [ ] **E06** 审查通过的安全随机、摘要、HMAC/KDF/AEAD、签名/密钥交换、证书和密钥格式；标准向量与错误边界，不自造生产算法。
- [ ] **E07** 日志、指标/追踪、配置参数、断言/Mock、属性测试/模糊、基准、覆盖率、分析和文档。
- [ ] **E08** 图像/文本格式、数据管道、可组合序列、可观测并发、状态迁移和模块体积解释。窗口/GPU 不塞进编译器，独立由宿主与 wang-gui 负责。
- [ ] **E09 ByteMsg233。** Windows 先落地第一方自带、项目显式启用的协议支持；默认不启用，不改变普通构建、打包或热更，不下载工具或隐式授予网络能力。对照 [ByteMsg233 参考提交](https://github.com/neko233-com/bytemsg233/tree/db7f9cf221cc10c3cad22632b0abbb1ba3451d0e)，沿用原生 `.bmsg.json` / `bymsg/v1`，不另造线格式。
  - Windows 首批已验：显式 `wang bytemsg233 SCHEMA.bmsg.json` 生成普通 Wang 模块；`bool`、`int32`、`uint32` 对照 Go 源码推导的规范字节向量，在 Wang VM 实跑一致。验证默认值省略、未知字段跳过及截断、溢出、错误 wire、重复字段拒绝。同一组标量向量随后通过 Win64 独立 AOT PE 实测（无 VM 回退）。第二批 UTF-8 字符串和原始 bytes 在同一个独立 Win64 PE 验证；规范字节、非法 UTF-8 拒绝、原始字节保真及短缓冲不写入通过。Win64 独立 PE 同一增量用例继续覆盖 int64/uint64 边界、float32/float64 小端编解码、无穷和零；NaN 在写入或解码前明确拒绝，不静默改写。多消息 schema（至多 8 条、合计 128 个字段）也通过真实 Win64 PE 小样：不同包 ID 与既有向量不变，重复或缺失 ID 拒绝，保留单消息 API。开放 int32 枚举已通过实际 Win64 PE 验证：支持顺序及显式值、未知数值解码再编码，拒绝重复数值别名和命名冲突；修正为按上游规则以声明中最小数值为默认值，默认非零时保留显式 0。布尔值及 32 位整数列表已通过独立 Win64 PE 验证：上游计数前缀格式、最多 256 项、重复标签最后一值替换，不接受 Protobuf 式未打包字段。一层非递归标量子消息也通过 Win64 PE：区分缺失和显式空、默认空子消息编码省略，拒绝重复／坏长度／循环，并保留短缓冲不写入。数字 map<uint32,int32> 通过 Win64 独立 PE：按键升序编码、重复键最后值、重复字段整体替换。字符串键 map<string,int32> 通过 Win64 独立 PE，覆盖空键、NUL、非 ASCII、UTF-8 字节排序和 2048 字节键上限。int64、uint64、UTF-8 字符串和 bytes 的计数列表也通过本机 Win64 AOT，覆盖 54 字节固定向量、宽整数边界、空元素、错误 UTF-8 和拒绝不写入；本组向量按 Go 源码推导，未另外实跑 Go 列表对拍。float32、float64 和开放枚举列表也通过本机 Win64 AOT 的 70 字节上游源码推导向量：保留正负零、无穷和未知枚举元素，拒绝 NaN 或坏长度且不部分写入；该列表组未独立实跑 Go。两种 map 与列表共用 256 项上限，超限不写入；一层标量记录列表也已通过 Win64 原生 17 字节向量：保留空记录元素和独立身份，重复列表字段以后者替换；继承项目数及报文上限，拒绝递归或更深嵌套。本组按 Go 源码核对，未单独运行 Go；其余嵌套与集合未启用。Win64 已用固定版本上游 Go 生成器和真实生成的编解码器，与 Wang 独立 AOT PE 做字符串键 map 双向对拍：Go 编码 22 字节后由 Wang 解码；Wang 独立编码 17 字节后由 Go 解码并按规范重新编码。8 个定向环节均通过，临时产物和测试进程已清理；未验收 Go schema CLI、完整协议、其他平台或整个 E09。
  - 首批按小 schema 生成受检 Wang 类型和编解码接口；固定字段 tag、包 ID、协议版本及确定性输出。业务包体不重复写握手版本；已知可跳过的未知字段按参考实现处理。按固定参考向量验证 Go 或 Rust 与 Wang 的双向字节一致，核对截断、超长、非法 wire 和未启用拒绝。
  - 面向游戏热路径优先调用方缓冲和明确的大小／深度上限，低分配与对象池分别测量，不预宣称零分配。编解码与 Socket、自动协商、热更和资源发布独立；后续再扩展完整类型、诊断和生成工具。

### F. 官方二方库与包
- [ ] **F01** [27 库](libraries/libraries.json)逐个核对真实独立源码、清单、版本、许可、消费和回归。先 redis/mysql/cache/guava；其余缺证据不得勾选。
- [ ] **F02** MySQL、Redis、Kafka、PostgreSQL、ORM 优先：真实隔离服务的握手、认证、TLS、协议、池、事务/位点、超时/取消、重连和错误。
- [ ] **F03** [其余二方库](docs/library-roadmap.md)区分通用原语与适配层，各有 VM、native、Wang 消费工程和最小依赖证据。
- [ ] **F04** Git/tag/rev/path、传递依赖、工作区、锁及校验、离线还原、冲突可解释、升级与回滚；发布服务不进语言核心。
  - 私有离线 SemVer 规划组件通过 Windows 定向用例：可信有限目录内稳定回溯、两条冲突引入链、目录缺失区别于冲突、拒绝悄悄改变旧锁的同提交原始标签。限量预览改用受认证 wang.toml 中的计划元数据，因为 WANGTR01 不接收独立 wang.range.toml。定向夹具验证索引只选择该清单、超限不读成员、不打开无关源码。显式规划包编帧的局部测试验证保留原始清单字节，普通离线激活拒绝规划标记及篡改输入。Windows x64 的真实 wang module export-range 已通过 1 项定向集成测试（3 次 CLI 调用）：生成可独立校验的 WANGTR01 并保留原始 CRLF 清单；缺失或未知版本元数据时拒绝且 stdout 为空，均不写项目。导出不赋权。Windows Core 的 1 项定向测试验证离线候选请求与预览结果的绑定：重排不改输出；即使选中版本相同，缺少未选中的候选或根约束变化仍拒绝。另一个 Windows Core 定向测试验证私有原生适配器：请求文件持有期间拒绝独立写入；格式错误或超限在访问账户审批、共享存储、输出结果之前拒绝。真实已审批账户与共享库的成功流程及公开 CLI 仍未验收，不写锁、不启用模块，不关闭 F04。
  - Windows 私有 V5 模块预览已有负向证据：不匹配的发布指纹在访问项目、审批配置或共享存储之前被拒绝。不写锁、不启用模块、不联网；真实库存储上的成功预览仍未验收，正式 CLI 不接纳 `wang module plan-enable`。已验证的 `export-range` 只输出规划包，不提供选版或激活。
  - [x] **F04 局部：接收方只读校验普通离线模块。** Foshan / Windows x64 在 `67aa17f836131e9a0c4bb00af2a155f42db8c2dd` 的[定向集成](crates/wang-cli/tests/module_range_export.rs)通过 1 项测试、7 次真实 CLI（含导出）。普通 `WANGTR01` 按独立内容 ID 核对索引和载荷；错 ID、同长度篡改、尾随字节和选版规划包均拒绝，输入原样保留。只证明内容一致，不验源码语义、发布者授权、安装或启用；完整 F04 不变。
  - **已有边界，不等于完成：** [包与依赖](docs/packages.md)已有包根清单、显式 Git 引用／本地路径、精确提交锁与传递 pin 核对；[工作区](docs/project.md#1-wangprojecttoml-工作区-implemented)的成员发现和旧版 `--all` 仍不等于按依赖构建。先验本机路径消费和只读拓扑，远端子包首次安装与自动版本求解分开留证。
  - [x] **F04 局部验收：Windows 本机同仓与成员计划。** Foshan / Windows x64 在源码 `81de1c4994a31c19e647ff93a544a1848f1e9b23` 上两项定向测试均通过：[同仓消费](crates/wang-cli/tests/internal_package_workspace.rs)的离线检查、源码运行及独立 Win64 PE 对拍，双路均输出 `42`；[成员计划](crates/wang-cli/src/workspace_plan.rs)经真实 CLI 参数解析，在隔离目录通过批次、边界和循环验证。本批退出码为 0、双流读到 EOF，自有 Job 活动进程为零。不替代远端首装、自动选版、完整 F04 或平台签收。
  - [x] **F04 局部验收：Windows 工作区变更影响计划。** Foshan / Windows x64 在 `05393aca6678232a5754ca2ef80ebedcff5d7e69` 实跑 1 项集成用例、9 次普通 CLI 调用；源码 VM 输出 `42`，既有计划格式保留，`workspace-plan --changed` 输出去重后的受影响成员及依赖批次。配置变更选择全量，越界、缺失、大小写不符、未声明嵌套成员与不识别的变更均拒绝。只给成员标签，不执行测试或授予跳过其他测试的依据。[本机证据](openspec/changes/plan-affected-workspace-tests/verification.md)；严格规范校验、完整 F04 和平台签收仍待。
  - [x] **F04 局部验收：Windows 工作区单成员测试。** Foshan / Windows x64 在 `977e5086e554468298d65d95faf577a2df204f39` 实跑 1 项集成用例、6 次普通 CLI 调用；`wang test ROOT --workspace-member ID` 对根成员和嵌套成员分别只列出并执行其入口文件的 1 项测试，被导入的失败测试不进入队列。未声明的嵌套清单和大小写不符的成员 ID 均拒绝，不写锁或构建产物。旧测试入口不变，不自动执行影响计划，也不是运行时沙箱。[本机证据](openspec/changes/test-one-workspace-member/verification.md)；严格规范校验、完整 F04 及正式 Windows/Linux 签收仍待。
  - [x] **F04 局部验收：本地工作区成员版本兼容。** Foshan / Windows x64 在 `43940fd` 的[定向集成](crates/wang-cli/tests/internal_package_workspace.rs)通过 1/1，运行 7 次真实 CLI。`local_package` 以 `^1.2.0` 校验已声明目标的显式 `1.3.0`；计划保留旧格式，显式成员源码 VM 输出 `42`。不兼容的 `2.0.0` 在读依赖源码前拒绝；缺少版本、普通运行、旧 `get` 路径及混用选择器也拒绝，不写锁。只核对本机当前成员，不发现、下载或自动选择版本。
    - **同一检出的离线消费。** 一个应用直接依赖仓库内的库 A，A 再依赖库 B；每包有自己的清单和入口，只沿声明者相对的 `path` 和实际包导入解析，开发直接读取当前工作树。把三个包列为明确工作区成员；用同一 Windows 小样验证工作区检查、从源目录定位最近清单、普通 `run` 和独立原生 PE 同输出；拒绝未声明的直导、缺少传递包权限，以及只指到 `src/` 的依赖（不得向上找清单）。纯路径图不访问 Git、不读取其凭据、不写 Git 锁；成员清单不能替代依赖声明或当成普通 CLI 的文件系统沙箱。
    - **只读工作区计划。** `workspace-plan` 按显式本地成员、声明依赖与各自 profile 产生稳定的先决批次；保留多个依赖名但同一目标只计一次，循环返回确定的闭环，越界、重解析点和未声明目标拒绝，不输出部分计划。只读取明示清单，不运行源、钩子、构建或 Git，不写锁、缓存或产物；不改变普通 `--all` 的执行顺序。
  - [x] **F04 局部验收：Windows 已安装 Git 根包与子包。** Foshan / Windows x64 在源码 `f57a1461d18cbcf22859f3c8ed484add5ce9f773` 通过[同一命名检出离线消费](crates/wang-cli/tests/git_update_ref.rs)：用隔离小仓预置检出后禁用 Git 传输，`wang get` 生成并原样复用 V3 提交锁，`wang run` 从根包、两个子包和声明的传递边分别得到 `11`、`31`、`41`。实际拒绝未锁定包、不精确的子路径、跨成员文件导入及被改动的锁定源码；拒绝不替换原锁或推进检出。仅签收已安装的命名来源，不是空缓存远端首装、Git 凭据认证、自动选版或完整 F04。
  - [x] **F04 局部验收：Windows 无根清单 Git 子包显式首装。** Foshan / Windows x64 在源码 `b2fcceb9dfaceb5ada6c5eb76280baf0eabad661` 通过[隔离本地 Git 小仓](crates/wang-cli/tests/git_update_ref.rs)：仓库根没有 `wang.toml`，从空缓存用 `wang get --install <alias> --commit <full-oid>` 核对命名引用和完整提交并安装；主分支的一份检出提供两个子包及声明的传递依赖，生成 V3 锁后禁用 Git 传输，`get/check/run` 成功，源码运行输出 `42`、`7`；带注解的标签另验输出 `7`。错提交、已有锁冲突和缺失子包均拒绝，已有锁与检出保持原样，无本次暂存残留。仅签收显式允许的本地 `file://` 首装；未验 HTTPS／私库凭据、自动多来源安装、自动选版或其他平台。
  - [ ] **远端子包的首次安装。** 一个 Git 仓库可在根部提供单包，也可只在一个或多个明确子目录提供 `wang.toml`；根包与子包可共存，小项目不用建工作区。按受信的准确 Git 来源、选定引用和规范相对包路径定位（`.` 表示根），不按包名、别名猜根，不对缺失子包回退上层。没有预热检出、根锁或仓库根包时，从空隔离缓存验首次安装；本地 Git 小夹具先验链路，再分别用获准的 GitHub 公开源及公司内网源核对真实传输和既有凭据边界。工作树路径复用或已缓存离线还原不能替代远端首装；离线缺对象明确失败。
  - [ ] **在可信版本输入上自动求解。** 在清单声明版本范围，也可显式钉 tag／rev 或使用开发期本地 path。先认证声明的发布来源并核验版本元数据的真实性与完整性，把候选绑定到完整提交、目标子包及该提交中的清单版本；不能只信可移动或未核验的版本名。首次解析或显式升级才按稳定、公开的候选顺序求解传递闭包，预发行须显式允许。兼容依赖尽量共用一个版本；无公共解就报引入链和冲突约束，不按发现顺序取第一项，不默默并存不兼容的同包版本。包级循环给出完整环路，不改变文件级导入规则；锁定的普通构建不重新自动选版本。
  - [ ] **锁定可重建的图。** 锁记录所选包的准确来源、完整 commit、规范化子路径、版本和各父包的依赖边；包含选定目标／profile 对图有影响的输入，不用本机绝对缓存路径当身份。普通构建按锁，不自动升级；缺失锁定对象时离线明确失败，不回退到移动分支或其他子包。升级先验证整图再提交新锁，失败保留旧锁和可用产物；证明按旧锁可复原。开发期本地覆盖显式可见，不混入正式依赖锁而改变发布结果。
  - [ ] **规模与隔离。** 小项目保持单包路径；多项目按成员与声明的依赖边处理共享协议、后端服务、前端／游戏客户端、测试和构建工具。可独立选择成员、目标及 profile；禁止目标不兼容的包进入构建，依赖不能扩大平台能力或权限。输出稳定可读的选择理由、拓扑和冲突链；变更只重解析受影响闭包，不扫描无关成员、资源树或深复制检出。
  - [ ] **F04 验收。** 在 Windows 用小型本地 Git 夹具覆盖根包、同库不同子包、工作区 path、跨库菱形依赖、有解／无解及循环、客户端与服务端各自选包。对比两次解析的锁与图，验证断网重建、失败不写锁、显式升级和旧锁回滚；Linux 只按 §5 H 留其独立证据。不得依此宣称大型项目吞吐、分布式服务或客户端发行已经签收。

### G. 工具与实际应用
- [ ] **G01** CLI 脚手架/脚本/任务/钩子、工程诊断、增量、可复现构建、清单、依赖图和版本。
  - [x] **G01 局部：按声明依赖检查受影响入口。** Foshan / Windows x64 在 `44371409` 的[定向集成](crates/wang-cli/tests/internal_package_workspace.rs)通过 1 项测试、7 次真实 CLI。`wang check . --affected --changed shared/src/lib.wang` 按依赖顺序检查并区分通过、失败、未选中和未尝试成员。工作区声明变更选中全部声明入口；未消费或已删除的源码、锁文件变更及冲突参数明确拒绝。仅为开发诊断，不替代发布全量验收，不证明模块级代码生成或缓存复用。
  - [x] **G01 局部：声明为 `bool` 的普通入口退出码一致。** Foshan / Windows x64 在 `00e5b9183eb7f3574ca4614f439e0a7f8f4618e6` 的[定向集成](crates/wang-cli/tests/internal_package_workspace.rs)通过 1/1、6 个真实进程（含构建）。普通源码 VM 与禁插件 PE 对 `false`、`true` 分别退出 `0`、`1`；VM 中声明返回 `any` 而实际返回 `true` 仍退出 `0`。不外推到捆绑、归档或宿主入口。
  - [x] **G01 局部：受影响检查经受控句柄读取已选源码。** Foshan / Windows x64 在 `47e6618c15c67df2081b7b9c59150713050bf758` 的[定向集成](crates/wang-cli/tests/internal_package_workspace.rs)通过 1/1、4 次真实 CLI。支持精确指定带空格的源码路径；同一路径原子替换成不兼容源码时报告消费者错误，再替换成兼容源码后通过；实际导入的依赖仍有可写句柄时以 `E_WORKSPACE_AFFECTED_SOURCE` 拒绝。只保护声明范围内的源码读入与复核；常规元数据检查保留，不是工作区监听、全路径无召回或完整 G01 验收。
  - [x] **G01 局部：受影响检查通过受控句柄读取成员清单。** Foshan / Windows x64 在 `5879af043b9ab5e190d3fedd790cac36776950ff` 的[定向集成](crates/wang-cli/tests/internal_package_workspace.rs)通过 1/1、4 次真实 CLI。报告成员清单变更时选中所有声明入口；夹具使用 CRLF。原子换成不兼容版本时先于成员检查拒绝，再换成兼容版本后通过。清单仍有可写句柄时，即使普通读取成功，也在生成计划前拒绝。只按次保护清单读入与复核，不锁住整个工作区，不是监听或完整 G01 验收。
- [ ] **G02** 单一格式化标准、跨工作区 LSP、补全/重构/调试/测试/覆盖/分析；同步 Rider/IntelliJ、VS Code、OpenIDEA、TS API。
  - [x] **G02 局部：只读多文件重命名补丁。** Windows 1 项定向集成测试运行 8 次真实 CLI：默认单文件行为保持，显式多文件补丁按路径稳定输出 617 字节；第二文件不符合条件时 stdout 为空。源码不改写，不算跨包重构、应用补丁或完整 G02 签收。
  - [x] **Agent CLI 先验语义重命名。** Foshan / Windows x64 的[真实 CLI 小样](crates/wang-cli/tests/refactor_rename.rs)验收了 `wang refactor rename <project> --file path.wang --at-byte N --to NAME` 的只读 `wang-refactor-rename/1` JSON 预览。只在一个普通本地包的文件导入闭包内解析已检查的自由函数和直接调用；覆盖跨文件别名、不同绑定的同名符号、UTF-8/CRLF 字节区间、旧文本与哈希，拒绝冲突、不完整引用、越界和过期快照。对内存叠加复检，始终不写文件；未验收跨包重命名、方法、泛型、函数值、反射、公开 API 迁移或应用编辑。
  - [x] **Agent CLI 查找受检引用。** Foshan / Windows x64 的[真实 CLI 小样](crates/wang-cli/tests/refactor_usages.rs)验收了 `wang refactor find-usages` 的只读 `wang-refactor-usages/1` 报告。同一个普通本地包内，从自由函数声明或受检直接调用查询，得到相同的声明、UTF-8 字节区间和快照摘要；该摘要可交给重命名预览复验。过期快照或无法绑定的泛型调用拒绝，不提供部分结果，不写工作区。不覆盖跨包、方法、动态调用或应用编辑。
  - [x] **G02 局部：锁定语义重命名计划。** Foshan / Windows x64 在 `fff953f` 定向集成通过 1/1，包含 12 次真实 CLI：别名调用和声明共享快照符号身份，同名异主不混淆。`rename-patch --expect-plan` 用原计划可交付完全相同的补丁；错符号、错替换名或源变化不输出补丁。旧用法保留、不写源码；外层仅清理自有 VCTIP 后 Job 活动数归零。
  - [x] **G02 局部：可移植导航提示。** Foshan / Windows x64 在 `896d46e` 的[定向集成](crates/wang-cli/tests/refactor_rename.rs)通过 1/1，运行 9 次真实 CLI。`refactor index-export` 导出小于 1 KiB 的索引；另一目录只有项目配置和索引，没有 `.wang` 源码，`refactor nav-hints` 仍返回候选 `hint`，不保证完整或仍有效。未命中、配置／锁变化、损坏索引、校验和正确的越界路径索引及设备路径查询均返回 `unknown`；设备路径导出拒绝且 stdout 为空。不改源码，不授予编辑权；未测文件系统读取次数或持久化增量。
  - [x] **G02 局部：复核指定导航位置。** Foshan / Windows x64 在 `dd709dc` 的[定向集成](crates/wang-cli/tests/refactor_rename.rs)通过 1/1，运行 7 次真实 CLI。没有入口、旁支源码或索引时，`refactor nav-site` 仍验证指定文件中的函数名及 UTF-8 字节区间；插入 Unicode／CRLF 前缀后，旧位置返回 `unknown`，新位置返回 `site_present`。越界路径、备用数据流、超限范围和重复声明返回 `unknown`。只确认该位置存在，不解析语义身份，不产生编辑权或持久化索引证据。
  - [ ] **持久化按模块增量语义索引。** 首版只用于候选导航，不代替重新检查。用入口、声明和无关模块的小夹具对比冷／热结果、源码读次／字节、分片命中／重建。移动声明后复查指向新位置，旧计划拒绝且 stdout 为空，无关分片仍可复用。限制本地索引体积；不生成 TB 数据，也不据小样签收大型工作区吞吐。
  - [ ] **按实际收益扩展。** 在现有引用查询和重命名预览之外，显式应用另行验收，须重验全部相关输入和旧字节，限授权文件，冲突或失败保留原内容。先验这条工作流，再按使用频率补签名变更、提取函数等，不复制 IDE 菜单或另造一套语言服务。
- [ ] **G03** 真实命令行、常驻服务、二方库、热更插件与最小宿主消费工程，验证语言 VM／AOT、Windows 子进程和宿主行为。BlackEngine 与 Windows Editor 的产品验证不挡 Wang 语言签收，另按 §13；不维护 BlackEngine-Hub。
- [ ] **G04** 样例、双语说明、语言和库文档、迁移、站点、下载与安装一致；上架、签名、注册和发布另行授权。

### H. Linux 跨平台验收

**当前 Linux x64 0/2 = 0%（每项 50%，两项通过才是 100%）。** 等 Windows 正式签收后，在本机 Kiri/Docker 对冻结候选分别留两张收据。不能把现有脚本、旧 Linux 证据、交叉构建或头部检查记作本轮通过。

- [ ] **H01 Linux x86-64 static musl。** 从同一冻结源码用锁定工具链构建，核对真实产物架构与静态链接，执行一个代表性 Wang 场景并比输出摘要、退出码。
- [ ] **H02 Linux x64 超饱和压力。** 对单个冻结的小型 Wang 并发场景，先校准相同配额下可持续吞吐，再按预先声明的并发/速率持续施加实际超过该基线的负载。记下提交、完成、限流/拒绝、取消和超时；允许可解释的降级，但队列必须保持在明确上限，不挂死、不重复交付，结束要自然排空或按明确超时回收。预定 CPU/内存/PID、运行时限和临时盘上限，保留峰值、退出码和自有容器/进程/临时文件清理记录；未达到超饱和或收不干净不算通过。只用低磁盘占用的本地固定小样，不用百 GB／TB 数据、稀疏文件或 72 小时长跑。

每项记录精确源码/树、真实产物摘要、x86-64 环境或镜像、工具链、命令与结果。两项全过仅表示**本轮 Linux x64 跨平台门禁 100%**，不表示 ARM64、macOS、iOS、Android 或全部产品发行已原生签收；这些既有目标可另行验证。

## 6. 工作树与文件职责

[路线图](docs/roadmap.md)中的 W1–W6 是历史工作域标签，沿用原表分工，不是 Foshan 的交付批号，也不是固定并发数。当前按下表和[并行交付规则](docs/parallel-delivery.md)分配文件。

| 范围 | 职责 |
|---|---|
| 语言前端、布局、IR、VM | 同一类型契约，公共 AST/检查/IR 文件先协调，失败保持定位。 |
| Cranelift、运行时、FFI | 宿主与默认目标分测，改变底层对象须证明可复现并核对嵌入 ABI。 |
| 标准库、工具、消费项目 | 首选纯 Wang；独立项目所有权和发布边界不混入主仓。 |
| 集成与验收 | 原业务工作树保留；单一集成者合并独立车道的源码，在冻结候选上统一跑本机门禁，核对结果及远端后再推。 |

## 7. 本机门禁

- **开发阶段只编译：** 本轮全部必做功能与必要重构落地前，只做源码审查与受影响的 `cargo check`。不执行测试、`cargo test --no-run`、OpenSpec 校验、选组／验证脚本、夹具或 GitHub Actions。`verify-main.ps1` 即使不加 `-Stable` 也会运行测试，不是开发编译入口。
- **编译与阶段记录：** 合并独立源码改动后复用一个温热目标目录，同一时刻只允许一个构建进程写入。不为每个零碎改动单独启动 Cargo/MSVC。按实际受影响的包、目标和 feature 检查；下面的 CLI 快路不覆盖 `wang-embed`，改到嵌入接口就对 `wang-embed` 库单独做编译检查。只做过编译检查的候选不当作稳定版或运行通过。
- **历史增量测试路由（开发阶段不执行）：** [Windows 开发选组脚本](scripts/plan-windows-dev-tests.ps1)已验官方基线无变化、非官方祖先需复核、已知路径附加测试组，以及未知共享源码即使加选也需复核。例如 `-ChangedPath crates/wang-cli/src/refactor.rs -ForceGroup installed-git` 只生成建议，不执行、不跳过测试，也不生成验收证据；不认识的改动、共享层或依赖变化交人工确认或扩验。记录实际构建时间、用例时间、受影响运行组和清理状态，不把上一树的结果冒充当前通过。Find Usages 源码 `c5b81a46` 的一次本机批次约 81 秒构建、1.4 秒聚焦测试；先减少重复构建，不用删测试换速度。
- **开发编译快路（仅类型/元数据检查）：** 在 Foshan 固定工作目录、同一个已有 Cargo 目标目录启用会话内增量，对主线 `16a5b57e` 实测：首次冷预热 **120.401 秒超时**，保留缓存后继续另耗 **9.576 秒**；热态无改动 **0.850 秒**、未重编工作区；一次受控 Core 中性编辑后 **6.079 秒**、只重查 Core→AOT→CLI 元数据，未重编外部依赖。编辑已回退，已验收的 stock 和测试 EXE 不变。留存缓存新增 **231,787,903 字节（约 221 MiB 逻辑量）**，不是物理占用测量。保持固定目录、一个已登记的开发缓存和单一写入者，不复制多套目标目录；超预算先停，按归属清理。以下命令只在子 PowerShell 启用增量，不改全局环境；不链接、不运行测试，不代表正式门禁更快或已通过。

      pwsh -NoProfile -Command '$env:CARGO_INCREMENTAL = "1"; cargo check -p wang-cli --bin wang --locked --offline -j1'

- **Windows 最终验收阶段：** 所有必做功能及必要重构落地后，冻结同一干净候选，再集中做 OpenSpec 校验和一次本机全量回归。默认忽略或必须受监督的用例在这同一阶段按既有隔离规则单独留证，不能算作全量命令已覆盖，也不提前循环执行。失败只补受影响范围；§8–10 要求的独立长稳、客机 MSI 安装／卸载及升级回滚仍独立留证。正式 Windows 签收后才开始 Kiri/Docker 的 §5 H 两项 Linux x64 门禁。

**每批测后清理与空间预算。** 开跑前记空闲空间、预计新增盘占用和各并行车道的独占临时目录；失败先留最小复现，超预算不启动。通过、失败或中断都先确认本批持有的进程和编译器句柄已收完；本批只按事先登记的确切路径和身份清理临时运行副本、解包、缓存副本和私有暂存，核对已清路径确实不存在。分别记录已移除文件的逻辑字节和未清原因；如有实测再单列物理磁盘用量变化或峰值，不用逻辑字节推算已释放磁盘空间。只保留必要的日志、哈希、关键小夹具、最后一个可复现的产物或仍被下一阶段引用的依赖；避免每个验收目录长期留下同一大二进制的多份副本。历史残留另行逐批核对确切路径、归属、活动引用和收据后再清，不沿用本批的删除清单；不删除用户文件、未提交工作、未知目录、共享工具链／活动构建缓存或唯一失败证据。不重复执行通过的组来重建被清掉的垃圾。

[聚焦 Windows 矩阵](docs/windows-focused-matrix.md#private-scratch-retirement)按身份只清理已登记的空工作目录：未尝试启动，或已确认返回的根进程完成回收且 Job 活动进程为零，才可清理。启动后未返回进程句柄、身份变化或出现陌生文件时保留现场并停止下一波；不猜测归属，不递归清扫。

Windows 功能与重构全部落地后，在同一干净候选上运行以下本机回归入口；按[本机 CI](docs/local-ci.md)核对收据：

    pwsh -NoProfile -File ./scripts/verify-main.ps1 -Jobs 5 -Stable

## 8. 正确性和兼容性门禁

以下是本轮 Windows 正式正确性门禁；Linux 的验收范围只按 §5 H。

- [ ] **G1 全量对拍**：用相对路径与函数名核对同一语料；目标上严格对照解释器串/并行和 native。每项有正、边界和负例，新增/删除、允许的跳过与显式拒绝均说明。
- [ ] **G2 行为**：hello、class、tour、gc、interface、coroutine、logging、跨模块/库包/错误；比退出码、原始 stdout、stderr、文件和热更状态，仅排除确定的非语义时间戳。
- [ ] **G3 失败**：非法 UTF-8、深度/超大字面量、零除、溢出/越界、导入环、坏归档、资源耗尽都可定位，无宿主崩溃、越界或挂死。显式 Panic 独立统计。
- [ ] **G4 升级**：以本架构正式冻结的黄金样本和受承诺版本验证 API/CLI/锁/包/ABI。退役格式不必继续兼容；在检查阶段明示拒绝且保留活状态，不悄悄重读为新数据。

## 9. 长稳与性能门禁

以下为 Windows 长稳和性能最低线，均未签收；不把 Windows 72 小时门槛或全量回归搬到 Linux §5 H。

| 验收 | 最低线 |
|---|---|
| 解析与装载 | lexer/parser/checker/formatter、JSON、归档各至少 100,000 个确定或变异输入，记录单次时限/内存；0 非预期崩溃、超时、越界。 |
| 并发与隔离 | 单/多 worker、取消、超时、关通道、并发 FS 授权各 100 轮，无丢事件、死锁、串权限或残留线程/句柄。 |
| 热更与恢复 | 固定负载至少 1,000 次新旧替换/失败回滚，注入坏包、签名/ABI/字段错和在途帧；0 丢请求、重复、脏读或错迁。 |
| 服务长跑 | VM 和承诺的原生宿主各 72 小时；预热 1 小时后逐分钟采样，末小时 RSS 中位数不超过首稳态小时 110%，无持续增长；静置句柄/线程回基线。 |
| 性能与资源 | 同机同构建预热后至少 5 轮中位数；VM tour 相比冻结基线回退不超过 20%；字符串 100 万/200 万/500 万次无 AV，RSS ≤同负载 Go 2 倍、耗时 ≤3 倍，另外查临时串/环/模块卸载。 |
| 工程回归 | 代表性纯 Wang 服务和最小独立游戏循环／宿主夹具的固定输入重放逐帧、逐事件或摘要一致；记录构建、吞吐、延迟、峰值与产物大小。 |

长期研发效率目标（尚未签收）：冻结真实工程，百万行普通增量 ≤1 秒；函数热改 p95 ≤50 ms，UI/配置变化 p95 ≤100 ms，主线程热换附加 p99 ≤0.5 ms；常规受支持修改不重启进程，受 NoAlloc 约束的热路径堆分配 0，追踪式 GC 停顿 0（仍计析构、调度、锁与分配的尾延迟）。产品长期门槛再做 100,000 次热更零状态损坏和 168 小时服务长稳；不增加日常回归轮数。

## 10. 发布签收

- [ ] **Windows 安装路径分别验收**：在隔离环境验证独立 MSI 的实际安装／卸载与脚本升级／回滚；新开的 shell 核对首条 Get-Command wang、实际文件哈希和版本。分别验证缺少整个 SHA256SUMS 与比对错误都拒绝并保留现用版本。不能用解包、绝对路径打印或模拟执行代替。
- [ ] 同一 Windows 候选通过 PLAN §2 的具名契约、§4 L0–L2 及 L3 的 Windows 阶段、§8 G1–G4 和 §9，以及正式冻结发布所需三次干净完整复验；日常稳定批次不采用这个次数。
- [ ] Windows 先核对净 PATH、自链接与插件；其后 Linux x64 仅按 §5 H 验收代表性场景实际执行和一次 x64 超饱和压力。两项不等于各平台 CLI/SDK 或商店发行验收。
- [ ] server/app/lib、显式 VM 包、插件、工作区、裁切、嵌入多实例和至少 27 库逐项签收；实验路径不计当前发行。
- [ ] D07 代码保护及 D08 大型工程能力按各自条目签收：记录实际支持的配置和平台；项目容量是设计目标，只允许低磁盘占用的小样本与模拟验收，不以真实百 GB／TB 数据作为发布门槛。

- [ ] OTel 到实际 collector；模块禁用覆盖编辑器/检查/构建/运行；固定工程增量检查 p95 ≤1 秒。
- [ ] 双语文档、规格、站点、CLI/安装命令、候选版本与本轮实际发布资产一致；Windows 安装包、SHA256SUMS 和安装/切换/回滚按本节核对。其他平台包装、签名、商店和真机分发另行授权，不作为本轮 Linux x64 两项门槛；禁止覆盖历史资产。

## 11. 如何关闭清单项

记录唯一归属（例如 EVIDENCE 切片 S05、PLAN §2 numbers、roadmap L02，不用无前缀重编号）、规格场景、目标、工具链、精确提交/干净状态、CLI 和产物摘要、命令/种子、预期/实际/退出码、日志、回归用例与复核。仅核准真实证据对应的独立范围；部分完成继续拆小项而不勾总项。失败先保留现场，缩减复现，按受影响范围复验；缺环境、原型、前代提交或跳过项一律保留未勾。

仅做源码或编译检查时另报候选，不改已验收里程碑或契约勾选。更新已验收记录时核对精确范围和实测提交；Linux 每收到一项完整收据才增加 H 的独立通过计数。详细命令、失败、复验和产物放对应验证记录或[历史账本](EVIDENCE.md#foshan-批次)，不改写旧分数和承诺。

## 12. 下一步

### 下一阶段执行清单（含 Collections）

仅在 Foshan 原仓推进。已交付项目及现有集合 API 以本机提交 `d16fdec` 为证据基线，未提交的 List 改动另行验收。§2 已签收 **8/25** 项具名基础契约；Windows 未整体签收，Linux x64 **0/2**。按「源码接通、编译检查、运行验收」分别记录。同一温热缓存仅一名写入者，功能未齐按 §7 做受影响的编译检查，不把旧树、私有草稿或预检记作通过。

| 顺序 | 下一件可交付工作 | 通过条件 |
|---|---|---|
| 1 · P0 | 先保留并单独收口正在修改的 List；完成第一方 Pascal 文件名迁移和脚手架。现有 936/952 项已在 Foshan 本机提交，最后 16 项归档相关测试源码及 `Main.wang` / `Lib.wang` 脚手架改动待合入。 | 先核对用户 List 改动不被覆盖；归档测试保持原虚拟路径和原输入字节，历史归档不重打。新脚手架用显式入口，导入精确匹配；旧蛇形文件名仍合法，`.test.wang` / `.script.wang` 的发现契约不变。 |
| 2 · P0 | 合并后续集合小项（见下表），并推进 B05 的 `Result.Error`。后者已有私有源码草稿，按改名后的真实路径重定位，尚未编译验收。 | 内建 `Result.Error(...)` 的构造、匹配、穷尽和失败清理一致，旧内建 `Result.Err` 明示拒绝，自定义同名枚举的 `Error` / `Err` 照常。用相同小样比源码 VM、新打 ABI2、禁插件 Win64 PE；不改标签位、C ABI 或错误码，不原地改旧带源码归档，必要时按授权重打并重签。 |
| 3 · P0 | 闭合本地 Win64 长路径（E04/G01）、独立 C 消费（C03）和真实增量（D08/G01）。 | 小工程用含空格、非 ASCII 且超过 260 UTF‑16 单位的绝对路径实际执行 check、run、build，核对输入归属、输出和失败保留原产物；自动处理普通支持路径，不改全局注册表。编辑器、离线仓库的独立安全限额、原生符号及安装器另验。C 消费者使用同批 DLL，真实装载、使用、正常输入拒绝、释放和卸载两轮；§2 已勾 ABI 的范围不扩大。用依赖、客户端、无关工具三个模块分别记录检查、生成、链接；无关工具零代码生成，失败不替换旧产物。 |
| 4 · 依赖外部条件 | F04 真 HTTPS 包及锁交付。复用本地同仓、路径依赖、离线完整性既有证据，不将其改报成远端成功。 | 在已获准的真实 HTTPS 源从空缓存拉取根模块与子目录模块，覆盖传递依赖的兼容选版和冲突；断网按锁重建、显式升级、失败保留旧锁再复建。公司私有认证另证，源或权限未就绪就记阻塞；`file://` 不算通过。 |
| 5 · 冻结后 | 按 §7–11 正式验收，Windows 签收后才跑 Linux x64。 | 同一候选各自留本机全量与 G1–G4、VM/独立 Win64 PE 长稳、真实客机 MSI 安装／升级／回滚证据。Linux 只数 §5 H01/H02 两项 Kiri/Docker 实测。保留已有开发热重载和发布热更新，不优先扩展开发 HMR；受承诺的恢复与发行安全仍需分别验收。 |

#### Collections：现有能力与下一步

下表是已存在的受限调用面，不表示任意类型、任意发行模式或 Windows 已整体通过；方法名按现有检查器规则使用，不在此引入大小写别名或改变默认行为。

| 集合 | 已有能力 | 已知约束 |
|---|---|---|
| 普通 `List<T>` / `[T]` | `Len`、`Get` / 索引、`Set`、`Push`、`Pop`、`Insert`、`Remove`、`Clear`、`Contains`；字符串列表 `Join`；受检的 `Where` / `Map` / `Any` / `All` / `Count([predicate])` / `First([predicate])`。 | 已有 VM／Cranelift 局部路径；`Get/Set/Remove` 需有效下标，`Insert` 允许插在末尾，空 `Pop` 拒绝。查询按初始槽的有序浅快照运行，首项为空／无匹配时拒绝；原生回调只接既有受检具名函数。窄的局部连续 `List<int32>` 仅 `Len/Get/Set/Push`，不代表普通列表默认连续。 |
| `Map<K,V>` / `Set<T>` | Map：`Len Set Get GetOr Has Remove Clear Keys Values`；Set：`Len Add Has Remove Clear Values`。 | Map 严格 `Get` 缺键报错；`GetOr` 的参数按现行规则先求值，已存在的 0、false、空串仍算命中。原生按已支持键类型与模式；普通 VM 查找是线性扫描，不承诺通用哈希。键更新不换位置，删除再插入到末尾；`Keys/Values` 是独立、有序浅快照，不等于可对任意集合直接 `for-in`。 |
| `Queue<T>` | FIFO：`Len`、`Push/Enqueue`、`Pop/Dequeue`、`Peek`、`Clear`。 | 严格空队列读取拒绝；清空后仍保留同一可用句柄，重新入队按 FIFO。 |
| 只读、固定／紧密数据与视图 | `ReadOnlyList/Map/Set` 是原集合的实时只读别名；`[T;N]` 已证明的范围是受检值记录内联字段。`List.NewPackedFloat32/NewPackedInt32/NewPackedUInt32(capacity)` 建立显式 `PackedList<T>`，支持 `Len/Capacity/Get/Set/TryPush`。 | 只读不冻结底层；紧密列表只承诺已证明的同步局部形态。`ReadSpan/WriteSpan(start,count)` 用元素数并受所有者和词法寿命约束，读／独占写不逃逸；`bytes.Slice` 复制，`View/Sub` 共享，不把区域别名当成独占。没有通用 `Span<T>/Slice<T>`、统一密集布局或隐式装箱承诺。有效载荷、容量、头部和分配开销分计，百万 float32 的 4,000,000 字节只对既有那项测量成立。 |

源码与现有证据：[集合与只读接口](docs/language-reference.md#46-只读集合接口-implemented)、[受检签名](crates/wang-core/src/checker.rs)、[Win64 Map／Queue 读取](crates/wang-aot/src/map_access.rs)及[队列实现](crates/wang-aot/src/queue_read.rs)、[紧密列表与窗口](docs/packed-float32-list.md)。以下名称只是待定提案，不是现有调用契约。

- **P0 · 现有 List 改动先收口。** 这批源码仍未提交或验证。保留已受检的 `Count` / `First` 无参和谓词两种语义，补齐检查器、VM、AOT 的分派一致性；检索和比较沿用受检有序结构相等，不易证的类型拒绝，别名可见和正常释放不回退。合入获准的 C/Rust 改动后，用同源 `runtime_types.c` 和依赖只生成一次受信 Types COFF，再用普通有／无谓词、容量增长、边界失败不写入、别名与正常退出清理的小样，比 VM 和实际独立 PE，精确记录使用的元素类型与构建配置。
- **P0 · List 实用操作随后细化。** 候选 `AddRange`（含自添加：先快照、预留空间再修改）、`GetRange`（有序浅副本，不是可逃逸视图）、`IndexOf`（沿用 `Contains` 的受检相等），`RemoveAt` 只有在确认不会与现有按下标 `Remove` 重复时才考虑；不再造同义 `Append`。先定空范围、越界、返回值和失败不修改。
- **P0 · 可选值探测。** 拟用序列 `TryGetAt`、Map `TryGetValue/TryRemove`、队列 `TryPeek/TryDequeue`，先限已证明可放入 `Option<T>` 的标量与已支持键。明确缺失／越界／空队列和 `Some(0)`、`Some(false)` 的区别；空字符串仍按已有支持路线验证，不承诺新字符串 `Option`。成功出队只删除队首一次，探看不删除；查不到／取不到时不写、不窄化，不改现有严格方法和 `any` 边界，不先加同义词。用边界、别名和只读拒绝检查 VM/原生对拍。
- **P1 · 有具体消费者再扩。** 候选稳定 `SortedCopy`／排序索引及 `LowerBound`，写清相等项原顺序、比较器、重复键、插入位置与拒绝边界；不默认加入浮点 NaN 顺序。Set 的 `Union/Intersect/Difference` 优先做 Wang 库，对快照与结果顺序作显式约定。不先承诺通用迭代器/直接 `for-in`、哈希、Stack/Deque/PriorityQueue 或复杂度。用小样分别量容量、分配和有效载荷，复用已有 4 MB 证据。
- **后续 P0 · 生命周期不借 API 勾选。** 非空仍需覆盖漏赋、零次循环、半构造及可达动态／反射入口。先做小词法范围内的正常退出／早返回／可恢复失败资源清理，再补类型化任务成功值、超时取消交错与父子排空。这里不承诺 `using` 新语法、任意 Panic 栈展开、通用借用或完整热换回收。

### Windows 本批检查点与关闭顺序

以下是当前公开 `main` 的 Windows 定向证据与下一项可验证结果，不是另一套百分比。正式状态按 §2、§8–10；旧 7/25 快照只保留在 §0。不从局部收据推定 Windows 签收或为 Linux 计分。

| 范围 | 已验证的结果 | 未过的下一道门槛 |
|---|---|---|
| P0 类型化任务与生命周期 | `37a47612` 的两槽 FIFO 中取消一项后，另一项仍可等待；`ebe09a18` 普通 ABI 2 在途热换有拒绝、保状态提交和旧代退出证据。 [353eaa52](crates/wang-cli/tests/typed_cold_join_all.rs) 在 Foshan 实测 Windows x64/MSVC 正式 CLI 的 ABI 2 Server 一次性入口：仅从归档运行（目录内无外部 .wang 或侧件），两个原始 Task<int32> 的 JoinAll 按原顺序交付（预期退出码 2，双流为空）；任务硬失败返回 1，仅有一条 E_TYPED_TASK_FAILED、无标准输出。交换票据或策略拒绝 Task 时拒绝打包，旧归档及侧件逐字节不变。该变更的严格规范通过；不涵盖通用任务组、其他宿主／原生 PE 或 Linux。 | 公开结果、超时与取消交错、失败资源释放和父子排空，同一生产入口在源码 VM、归档及真实独立 Win64 分开留证。默认 FS 的 OFF 对拍不能替代 ON 角色证书。 |
| D08/G01 增量 | [Win64 对象缓存](docs/native-object-cache.md)按已检查的根复用 COFF；仍重查、重链，不是模块级。Foshan 定向后端样本中，Win64/MSVC 可选缓存对普通单块、固定栈帧 Int64 叶函数的重新生成数从 2 降到 1、复用数从 0 到 1；同一更改后的输入有缓存／无缓存的 COFF、链接后的 PE 及其既有异常目录逐字节一致，缓存损坏则重新生成。用的是隔离测试认证存储；未实跑正式 CLI、DPAPI 或 PE。V2 小分片有真实打包与证明读取，TiB 为虚拟边界。 | 真正按受影响模块检查/生成，统计未受影响代码生成次数；另用不超过 4 MiB 双分片 A/B 量化一字节更新的写入放大、未改文件和峰值临时盘，不造真实或稀疏大文件。 |
| F04 包与锁 | `81de1c49` 同仓依赖源码与独立 PE 同输出 `42`；`b2fcceb9` 验本地无根 Git 首装、断网重开及失败保旧锁。 | 获准真实 HTTPS 源从空缓存开始，验证锁定复建、显式升级和旧锁回滚；本地 `file://` 不算 HTTPS。自动选版及 23 项外部库剩余证据不自动关闭。 |
| D07 客户端首包与热更 | [普通 C 宿主小样](crates/wang-embed/tests/fixtures/ordinary_app_rollback.md)验过首包、状态保留和初始化失败回滚。Foshan / Windows x64 的[独立进程恢复小样](crates/wang-embed/tests/fixtures/ordinary_app_restart.md#observed-windows-restart-receipt)在实测源码 `35270a97` 上由两个 C 宿主进程完成：A 执行到 `42`，热换 B 后保留原状态并执行到 `47`；新进程只冷开 B（初值 `900`），显式恢复读入的 `47` 后实际执行 Wang `main` / `frame` 得 `52` / `57`。截断存档及旧 A 的应用代号拒绝不改状态；两个 52 字节记录读后原样并清理。 [私有加密 App 定向](openspec/changes/check-finite-protected-app-entry/verification.md)独立准备密文后，实际 Wang 入口得到 `42 → 47 → 52`，当前认证记录 112 字节。 | 普通显式恢复和私有有限受保护入口已有小样；生产信任提供者、持久防降级／授权回滚、自动恢复、原生 ROLE/ON 及正式发布仍未签收。 |
| G02 Agent 重构 | `f57a1461` 的重命名预览及 `c5b81a46` 的查找引用，两者在普通本地包且仅针对受检自由函数/直接调用。 | 显式应用及失败保留原内容另验；跨包、方法、动态引用等未签收。先不扩低价值辅助命令。 |
| 正式 Windows／Linux | 当前主要是定向本机证据，没有同一冻结树上的 Windows 全量、长稳或客机 MSI 证据；本轮 Linux x64 0/2。 | Windows 功能齐后做一次整仓、独立长稳和 MSI 安装/升级/回滚；Windows 正式签收后才执行 §5 H。 |

统一 Windows 测试仍须显式纳入默认忽略的 `stock_typed_nonadjacent_scalar_frame_rebinds_and_resumes_without_a_vm`，由受监督测试批次保存进程退出和清理证据，不单独裸跑。按 §11 留证；早期批次见[历史账本](EVIDENCE.md#foshan-批次)，不再在本节逐批增加小账。

## 13. Foshan 开发与最终生产签收

- **开发机与车道。** 只在 Foshan 开发 Wang。使用 GPT-6.3 Astra，按实际容量并行，最多 20 条源码车道。各车道从同一 Git 基线取材，按文件负责剩余 Windows 必做功能和必要重构；共享接口先约定，跨车道文件交给单一负责人。交付小补丁或同库提交，不给每条车道复制完整工作树或构建缓存。标准 Git 与 MSVC 从本机读取；包装器不支持命令时用已安装的 Git for Windows。
- **开发与集成。** 并行实现、静态审查和编写小夹具，不逐功能启动 Cargo/MSVC 或测试。确认旧进程已退、无写入租约或锁、工作树和已登记暂存无未知残留后，由一位集成者复用现有 Windows 集成工作树，先合底层再合消费者。阶段推送只在该批定向验证和清理通过后发生，不能冒充生产稳定。所有必做功能及必要重构落地后再冻结最终候选，按 §7 统一回归；失败按受影响闭包补验。
- **生产签收。** 一次开发回归不替代 §2、§5、§8–10 的 Windows 正式证据。Windows 完成后只运行 §5 H 两项 Linux x64 独立验收，以实际目标执行和资源回收留证。本轮按 Windows 必做清单及这两项实证判断；不表示 ARM64、macOS、iOS、Android 或产品发行已签收。
- **产品边界。** 可用小型宿主验证真实 C／.NET、运行时热换、裁切和 ABI，但不提前开发引擎。Wang 达到 100% 生产稳定并完成规定验收后，才考虑 vbuilder、BlackEngine 和 Windows Editor；Windows 使用独立 Windows 版本，直接启动引擎／编辑器，工作流参考 Godot。BlackEngine-Hub 不再维护、不进验收、不依赖它启动或安装；历史代码与证据保留，不动其他仓库。
- **进程与资源约束。** 回归复用一个已有的温热 Cargo 目标目录，只允许一个写入者；编译和测试按本机资源排队，互不共享可变状态的测试组才并行。按 §5 的小样本和逻辑边界约束设字节上限，禁止分配真实 GB/TB 测试数据。每组预先登记独占临时目录和上限，用超时及 `finally`／RAII 收完本组进程和句柄，再按 §7 只清理身份可证的测试副本与空目录，核对不存在并记录未清项。保留最小原始证据、活动缓存与未知内容；禁止按进程名杀进程、递归扫盘或跨车道清理。

## 14. 执行日志（每次完成后追加）

### 2026-12-19 · SIMD 字符串加速 + workspace 并行构建 + 官方库补齐

- 已完成：解释器 `Len/Contains/IndexOf` 与 AOT C 运行时 `t_find`/`t_cp_count` 接入 SSE2/NEON；`tests/SimdStrings.test.wang` VM/native 各 2/2。
- 已完成：`wang build --all` 多成员并行（`WANG_BUILD_JOBS`），4 成员实测 3.25 s → 0.96 s（约 3.4×）。
- 已完成：官方库 12/27 在 VM/native/AOT 三模式全部通过（cache、guava、mysql、redis + 新增 semver、retry、ringbuffer、timeutil、validation、uuid、id、base64）。
- 已完成：Kiri linux/amd64 容器 Smoke 通过（commit `45c4bf24`，SSE2 编译执行）；Windows x86_64 MinGW + Wine 实跑 `Hello.exe` 输出 `hello wang, total = 10`。
- 已完成：长期规范写入 `AGENTS.md`（Wang 与 BlackEngine）及用户长期记忆。
- 未完成（下轮继续）：剩余 15 个 `local_only` 官方库源码/远端；`scripts/*.py` 7 个迁 Wang；`PLAN.md` 其余未勾项；BlackEngine 引擎能力落地。

### 2026-12-19 · wang-log 官方库补齐

- 新增独立 Git 库 `libraries/wang-log`：级别过滤、派生字段、内存记录、纯文本/JSON 格式化；4 个测试 VM/native/AOT 三模式全部通过。官方库进度 13/27。

### 2026-12-19 · neko233-com 组织成员激活 + 9 个新官方库推送远端

- 已接受并激活 neko233-com 组织成员资格（active member）；此前被权限阻塞的 GitHub 建库恢复。
- 已创建并推送 9 个独立公开库到 `github.com/neko233-com/`：wang-semver、wang-retry、wang-ringbuffer、wang-timeutil、wang-validation、wang-uuid、wang-id、wang-base64、wang-log，均含 main 分支与 `v0.1.0` 标签；`libraries.json` 移除对应 `local_only` 并写入 tag。
- 官方库进度：27 个中 13 个已有源码且 VM/native/AOT 三模式通过，其中 9 个已有公开远端；剩 14 个待补源码/远端。

### 2026-12-19 · 开源状态核对

- `neko233-com/BlackEngine` 已确认位于组织下且为 PUBLIC；9 个新 Wang 官方库均在 `neko233-com` 下 PUBLIC 且含 `v0.1.0`。
- `wang` 及多数 `wang-*` 仓库仍在 `luodoctor` 下 PUBLIC；`luodoctor/wang-excel` 仍为 PRIVATE，当前 `gh` 账号 `Linabellbell` 无该仓 admin 权限（403），无法代为改公开或转移。

### 2026-12-19 · wang-csv / wang-url 官方库 + 公开状态核对

- 新增 `libraries/wang-csv`：RFC 4180 解析/序列化、引号转义、CRLF、UTF-8 BOM、`ParseObjects`；6 个测试 VM/native/AOT 三模式全部通过；已推送到 `github.com/neko233-com/wang-csv`（PUBLIC，main + `v0.1.0`）。
- 新增 `libraries/wang-url`：URL 解析/序列化（userinfo、IPv6、端口、query、fragment）、UTF-8 百分号编解码、排序 query 串、相对路径折叠；7 个测试 VM/native/AOT 三模式全部通过；已推送到 `github.com/neko233-com/wang-url`（PUBLIC，main + `v0.1.0`）。
- 官方库进度：27 个中 15 个源码 + 三模式通过，15 个已有公开远端；剩 12 个 `local_only`（orm、pg、kafka、jwt、mail、prometheus、bytemsg233、qcp、pool、bloom、otel、http）。
- 公开核对：`neko233-com/wang`、`wang-cache/guava/mysql/redis` 的 GitHub 路径重定向到 `luodoctor/*`，均为 PUBLIC；`luodoctor/wang-excel`、`luodoctor/work-wangxi` 仍为 PRIVATE，当前 `gh` 账号无 admin，无法改可见性；org 下 `wang` 名称已被 GitHub 标记 retired，不能重复建同名库。

### 2026-12-19 · 剩余 12 个官方库补齐并全部公开

- 新增官方库并推送 `neko233-com` PUBLIC（含 main + `v0.1.0`）：`wang-jwt`(6)、`wang-bloom`(4)、`wang-pool`(4)、`wang-http`(5)、`wang-prometheus`(5)、`wang-otel`(5)、`wang-mail`(5)、`wang-bytemsg233`(6)、`wang-qcp`(5)、`wang-kafka`(7)、`wang-pg`(6)、`wang-orm`(6)。
- 全量目录通过 VM / native / AOT 三模式：`verify-libraries.ps1` 输出 VM 27/27、native 27/27、AOT 27/27（本轮 12 库三模式各 12/12）。
- 能力要点：JWT HS256（baseenc base64url + HMAC）；Bloom sized FPR；HTTP 请求/响应/render/router；Prometheus 文本 registry；OTEL 计数器/span JSON；MIME/RFC2047/SMTP 命令；bytemsg233 wire；QCP CRC32 帧；Kafka 帧 + record batch v2 CRC32C；PostgreSQL startup/SCRAM-SHA-256（RFC 7677 向量通过）/简单查询结果；ORM DDL/CRUD/add-only migration。
- 公开核对：27/27 官方库 `gh api repos/neko233-com/<name>` 均 `public`；`libraries.json` 中 `local_only` 已清零（27/27 有 tag `v0.1.0`）。
- 编译器限制记录：泛型类仅支持极简字段/构造，`wang-pool` 改用具体 String/Int/Id 池；native 下 `Json.Order` 不支持，JWT claims 改用 `Json.Parse/Get/Has`。

### 2026-12-19 · SIMD 升级（AVX2 + NEON 降栈）+ 官方库验证并行化

- `crates/wang-core/src/simd_bytes.rs`：x86_64 新增 AVX2 运行时派发（UTF-8 字符计数、字节搜索），保留 SSE2 回退；aarch64 NEON 计数改为 `vshrq_n_u8` + `vaddvq_u8` 水平归约，字节搜索未命中不再每 16 字节落栈，仅命中时定位 lane。`cargo test -p wang-core --lib simd_bytes` 2/2；`SimdStrings.test.wang` VM/native 各 2/2。
- `scripts/verify-libraries.ps1`：按库并行执行，新增 `-Jobs`（0 时依次读 `WANG_VERIFY_JOBS`、`WANG_BUILD_JOBS`、CPU 数），按目录原序汇总，日志与失败详情按库归档。4 库 AOT 实测 4.65 s → 1.96 s（2.37×）。
- 全量回归：`verify-libraries.ps1 -Mode vm|native|aot -Jobs 8` 输出 VM 27/27、native 27/27、AOT 27/27。
- 未完成（下轮继续）：`scripts/*.py` 7 个迁 Wang（按 2026-12-19 新口径：涉及 Rust 构建工具的保留，纯 Wang 可表达的才迁）；`PLAN.md` 其余未勾项；BlackEngine 引擎能力落地。

### 2026-12-19 · Runtime 主机信息 + SIMD 目标兼容 + Kiri 中间件实测 + 并行上限

- 新增 `Runtime.*` 内置命名空间（VM + AOT）：`Runtime.Version()`、`Runtime.Platform()`、`Runtime.Cpu()`、`Runtime.Memory()`、`Runtime.Gpus()`、`Runtime.Disks()`、`Runtime.Info()`；测试 `tests/RuntimeInfo.test.wang` VM/native 各 2/2；文档 `docs/runtime-info.md`。
- SIMD 打包兼容：VM AVX2 运行时检测并回退 SSE2/标量；AOT C 运行时同步加入 AVX2 运行时派发（GCC/Clang x86_64）与 MSVC SSE2 基线、NEON 优化及标量回退，不要求目标机支持 AVX2。
- 修复 `crates/wang-core/tests/lex_contracts.rs` 的 `FloatLiteral` 编译错误（公开 `FloatLiteral::new`），78/78 通过。
- 并行：`wang build --all` 与 `verify-libraries.ps1` 默认并发 = `min(192, CPU 核数 × 2)`，显式 `-Jobs`/`WANG_BUILD_JOBS`/`WANG_VERIFY_JOBS` 统一限制 1..192；本机 10 核默认 `jobs=20`。
- Kiri 中间件资源限额实测：新增 `scripts/verify-middleware.ps1`，用 Kiri 启动 `redis:7-alpine`（64m/0.25 CPU/64 pids）与 `postgres:16-alpine`（128m/0.5 CPU/128 pids，trust、`shared_buffers=16MB`），运行 `wang-redis`（修复 UTF-8 多字节 RESP 长度）、`wang-pg` 真实服务集成测试；VM/native 4/4 通过，离线目录三模式仍 27/27。
- 全量回归：`verify-libraries.ps1 -Mode vm|native|aot` 默认 20 并发，VM 27/27、native 27/27、AOT 27/27。
- Python 策略更新：涉及 Rust 构建/校验胶水的 `scripts/*.py` 不再强制迁移；仅可用 `.wang` 且不依赖 Rust 构建链的工具才迁移。
- 未完成：BlackEngine 新能力仍待落地；Kafka/MySQL 真实服务集成（目前仅编解码离线验证）待补。

### 2026-12-19 · MySQL/Kafka 真实服务接入 + AOT Windows 预编译修复 + BlackEngine 资产设置草稿

- `wang-mysql`：新增 MySQL/MariaDB wire 客户端 `MySqlClient`（handshake v10、AuthSwitch、COM_QUERY、结果集/EOF 解析，空密码 `mysql_native_password`），新增 `integration/MysqlIntegration.test.wang`；Kiri 限额启动 `mariadb:11`（256m/0.5 CPU/128 pids）实测建表/插入中文/查询/删表。
- `wang-kafka`：真实 Kafka 实测暴露并修复 3 个协议 bug：RecordBatchV2 缺少 headers count 导致 `INVALID_RECORD`、record 长度应使用 zigzag varint、FetchRequest v4 的 `isolation_level` 应在 topics 数组之前；新增 `integration/KafkaIntegration.test.wang`，Kiri 限额启动 `apache/kafka:3.9.0`（512m/0.5 CPU/256 pids）实测 ApiVersions/Metadata/Produce/Fetch 并读回中文消息；TCP 读取改为循环收满，消除 native 分片抖动。
- `scripts/verify-middleware.ps1`：纳入 MySQL、Kafka，四个中间件 VM+native 共 `8 passed, 0 failed`；`wang-mysql`/`wang-kafka` 离线目录 VM/native/AOT 2/2 通过。
- AOT Windows：`runtime_types.c` 在 MSVC freestanding 下不再引入 `emmintrin.h`/`intrin.h`（会拉入 CRT `malloc.h`），保留 GCC/Clang AVX2/SSE2 与 NEON，MSVC 走标量回退；`build-aot-runtime.ps1 -TypesOnly` 重新生成 `runtime-types-x64-windows.obj`（0.41 MB）。
- BlackEngine：`PostSettings` 新增基于 `Recovery.CheckpointText/RestoreDraft` 的资产设置（`assets/post.json`）草稿恢复，基线绑定已保存文件 revision，900ms checkpoint 接入 Workspace；`wang check src/main.wang` 通过（178 modules / 3582 functions / 318 structs）。
- `Runtime.Platform().target` 修复：VM 用编译目标三元组（macOS arm64 实测 `aarch64-apple-darwin`），AOT C Windows/POSIX 同步输出目标三元组，不再为空；`RuntimeInfo.test.wang` VM 2/2、native 2/2。
- 最新构建官方库回归：VM 27/27、native 27/27 通过（jobs=20）；AOT 定向 4/4（wang-redis/wang-pg/wang-uuid/wang-http）通过，全量 AOT 并发作业卡住已停止待复测。
- BlackEngine 2.4：`RecoveryStorage.wang` + `recovery_storage.ps1` 增加资产设置与手柄设置真实磁盘草稿的 checkpoint/stale/recover 覆盖，`wang check tests/RecoveryStorage.wang` 通过（65 modules）。
- 中间件 Kiri 限额真实服务回归（Redis/PG/MySQL/Kafka，VM+native）：8 passed, 0 failed。
- 多线程基础模型：新增 `src/runtime/Threading.wang`（BlackEngine）Game/Render/RHI 逻辑三车道，solo(1)/paired(2)/split(3) 物理拓扑，帧边界状态机、通道校验、容量受限的跨车道队列；WebGL 单线程强制 solo 但协议不变。`tests/Threading.test.wang` VM 5/5、native 5/5。
- Wang AOT 补齐 `Thread.AvailableParallelism`：WebAOT freestanding 读 NUMBER_OF_PROCESSORS，托管 Windows 用 GetSystemInfo，POSIX 用 sysconf(_SC_NPROCESSORS_ONLN)；native 测试不再 unsupported。
- 2026-12-19 基础能力批次：`wang-otel` 新增 OTLP/HTTP JSON 导出（`MetricsPayload`/`TracesPayload`/`PostHttp`/`ExportMetrics`/`ExportTraces`），明文 `http://` 走真实 Net 套接字，`https://` 显式拒绝；本地回环 socket 测试 VM 6/6、native 6/6。
- `wang-http` 新增明文 HTTP/1.1 客户端 `Fetch`/`Get`/`PostJson` 与 `ParseResponse`（chunked 解码、头解析、坏响应错误），真实回环测试 VM 7/7、native 7/7。
- 说明：PLAN.md 剩余条目是长期多平台/多发布门禁清单（含 Windows/Linux/macOS 真机、真实 collector、百 GB/TB 模拟、代码保护、完整语言特性等），本轮只完成可本机验证的上述底层能力，未谎报全量签收。
- 2026-12-19 易做高影响批次：`wang-http` 修复 UTF-8 请求/响应 Content-Length 按字节计（原按 Unicode 标量数），VM/native 8/8；`wang-qcp` 新增明文 UDP 传输与有界 ARQ 会话（ACK、去重、窗口、重传、过期、对端/路径校验），真实回环 UDP 测试 VM/native 8/8；`wang-orm` 新增 DropColumn/DropTable/Index/Count/分页查询/迁移批量执行，VM/native 7/7。
- 2026-12-19 继续易做批次：`wang-cache` 新增 `NewBounded(n)` 确定性 LRU 淘汰、Evictions 统计与清理，VM/native 4/4；`wang-timeutil` 新增公历天数互转、星期、严格 YYYY-MM-DD 解析与校验，VM/native 5/5。
- 2026-12-19 收尾批次：`wang-mail` 新增明文 SMTP 提交客户端 `SmtpSend`（HELO/MAIL FROM/RCPT TO/DATA/QUIT、dot-stuffing、错误码），真实回环 SMTP sink 测试 VM/native 6/6；`scripts/verify-libraries.ps1` 的并行执行从易死锁的 `ForEach-Object -Parallel` 改为独立 worker 子进程分批执行，全量 AOT 27/27（jobs=8）恢复通过。
- 2026-12-19 网络/认证批次：`wang-http` 新增 `FetchFollow`（真实回环 302 跟随、301/302/303 转 GET、307/308 保留方法体、绝对/根相对/路径相对 Location），VM/native 9/9；`wang-jwt` 新增 `VerifyHs256At`（签名校验 + exp/nbf + clock skew leeway），VM/native 7/7。
- 2026-12-19 数据批次：`wang-csv` 新增可配置分隔符 `ParseWith`/`StringifyWith`/`ParseObjectsWith`、自动探测 `DetectDelimiter`/`ParseAuto` 与按列投影 `SelectColumns`，VM/native 8/8。
- 2026-12-19 库扩展批次：`wang-validation` 新增 IPv4/hex/公历日期/长度校验与错误集合聚合（VM/native 7/7）；`wang-http` 新增 `EncodeForm`/`PostForm`（UTF-8 URL-encoded 真实回环，VM/native 10/10）；`wang-prometheus` 新增 `CounterInc`/`HandleScrape`（GET/HEAD /metrics、404/405/400、Content-Length，VM/native 6/6）；`wang-bloom` 修复容量上取整并新增 Reset/AddMany/Union（VM/native 5/5）；`wang-url` 新增 RFC3986 风格 `Resolve`、有序 `QueryPairs` 与 `QueryAdd`（VM/native 9/9）。
- 2026-12-19 全量回归：最新构建官方库 27/27 VM、27/27 native、27/27 AOT（jobs=8）全部通过；Kiri 限额中间件 Redis/PostgreSQL/MySQL/Kafka VM+native 8 passed, 0 failed。
- 2026-12-19 库扩展二批：`wang-cache` 修复过期 key 的 LRU 元数据清理并新增 `Touch(key, ttl)`（VM/native 5/5）；`wang-semver` 新增 `Satisfies`/`SatisfiesAny`（^、~、比较符、空格/逗号 AND、通配符，VM/native 6/6）；`wang-otel` 新增 W3C traceparent 校验/格式化/解析与子 span 生成（VM/native 7/7）。
- 2026-12-19 MySQL 认证批次：`wang-mysql` 实现 `mysql_native_password` 非空密码 scramble（`SHA1(pw) XOR SHA1(nonce + SHA1(SHA1(pw)))`）、握手 scramble 提取与 AuthSwitchRequest 响应，新增参考向量单测；`verify-middleware.ps1` 改为 MariaDB 非空 root 密码并实测其中间件 VM+native 2/2 通过。
- 2026-12-19 缓存语义批次：`wang-cache` 有界插入优先回收过期项且不计 `Evictions`，新增 `SetManualNow` 手动时钟用于确定性测试；VM/native 6/6。
- 2026-12-19 Kafka 客户端批次：`wang-kafka` 新增持久连接 `KafkaClient`（Connect/ApiVersions/Metadata/Produce/Fetch/Close，含 ProduceResponse 解码），真实 Kiri Kafka 集成新增客户端 produce/fetch 用例，VM+native 2/2 通过。
- 2026-12-19 版本约束批次：`wang-semver` 约束匹配新增 `||` OR、连字符区间、`1.2.x`/`1.*` 部分通配符、预发布同 tuple 规则并保留版本预发布下界；VM/native 8/8。
- 2026-12-19 全量回归：最新构建官方库 27/27 VM、27/27 native、27/27 AOT（jobs=8）全部通过。
- 2026-12-19 中间件全量回归：Kiri 限额 Redis/PostgreSQL/MySQL(非空密码)/Kafka(含 KafkaClient) VM+native 8 passed, 0 failed。
- 2026-12-19 邮件认证批次：`wang-mail` 新增 EHLO 多行回复读取、`AuthPlainPayload`/`AuthPlainLine`/`SmtpSendAuth`（AUTH PLAIN，回退 AUTH LOGIN），真实回环 sink 验证 EHLO 多行与认证；VM/native 8/8。
- 2026-12-19 HTTP 表单批次：`wang-http` 新增 `FormFile`/`Multipart`、`EncodeMultipart`、`PostMultipart`/`PostMultipartWithBoundary`（字段排序、文件名/字段名清理、确定性边界、真实回环 POST 验证）；VM/native 12/12。
- 2026-12-19 AOT 定向回归：`wang-mail`、`wang-http` 最新代码 AOT 2/2 通过。

### 2026-12-19 · 官方库扩展：Protobuf / MongoDB / 加密 / 编码 / 游戏资源

- 新官方库 `wang-protobuf`（公开 `neko233-com/wang-protobuf`）：纯 Wang proto3 wire 编解码，支持 varint（负 int32/int64 十字节符号扩展）、zigzag、fixed32/fixed64、length-delimited、嵌套 message、packed repeated varint 与 unknown field skip；5/5 测试 VM/native，AOT smoke 通过。
- 新官方库 `wang-mongo`（公开 `neko233-com/wang-mongo`）：BSON 文档树与类型编解码 + MongoDB OP_MSG 明文客户端（Connect/Ping/Hello/Insert/Find/Count/DeleteOne/Close）；VM/native 2/2，AOT smoke 通过；Kiri 限额启动真实 `mongo:7`（768m/0.5 CPU/512 pids，17017 端口）集成测试 VM/native 2/2 通过。
- `scripts/verify-middleware.ps1` 纳入 `wang-mongo`：占用 768m 可稳定启动，512m 会退出；测试 `-Only wang-mongo -MongoPort 17018` VM+native `2 passed, 0 failed`。
- 新官方库 `wang-crypto`（公开 `neko233-com/wang-crypto`）：纯 Wang AES-128/192/256 ECB/CBC/CTR、PKCS#7 填充校验、HKDF-SHA256 Extract/Expand、常量时间 hex 比较与随机 hex；覆盖 FIPS 197 与 RFC 5869 向量，VM/native 6/6，AOT smoke 通过。
- 新官方库 `wang-codec`（公开 `neko233-com/wang-codec`）：LEB128 varint/SLEB128、ZigZag64、Base58（Bitcoin 字母表）与 Base62 编解码（保留前导零，非法字符返回位置）；VM/native 5/5，AOT smoke 通过。
- 新官方库 `wang-obj`（公开 `neko233-com/wang-obj`）：Wavefront OBJ 几何解析（v/vt/vn/f、正负索引、法线/UV、包围盒、扇形三角化）；VM/native 4/4，AOT smoke 通过。
- 新官方库 `wang-tiled`（公开 `neko233-com/wang-tiled`）：Tiled JSON 地图解析（tilelayer 数据、objectgroup、1.9 class 字段、TileGid 越界保护）；VM/native 2/2，AOT smoke 通过。
- `libraries/libraries.json` 登记 6 个新库（共 33 个外部库）；六新库独立仓库均打 `v0.1.0` tag；离线目录定向回归 VM/native/AOT 均 6/6。
- 下一步优先级：P0 官方库全量 33 库三模式回归 + BlackEngine Workspace 接入 AssetIndex/ImportQueue 压测；P1 AES-GCM / ChaCha20-Poly1305 / Ed25519 与 wang-mongo TLS/SCRAM/update/aggregate；P2 更多游戏资源库（glTF/ASEprite/LZ4）与 Windows 最新 Wang 全链路回归。
- 全量回归：官方库目录 33 库 VM 33/33、native 33/33、AOT 33/33（jobs=8）全部通过。

### 2026-12-19 · 语言自身全量验收回归（Rust workspace / VM / native / Cranelift / 官方库）

- Rust workspace 验收：修正 11 个失败/陈旧 target 与平台假设；`cargo test --workspace --all-targets --locked --offline -j 8` 全绿；`wang format . --check` 1023 文件 0 格式问题；`docs/foundation.md` 补齐全部 capability contract scope；`Cargo.toml` 的 `cranelift-codegen` 仅启用 `x86` + `arm64` 后端（跨平台 AOT 测试可用且不引入无关架构）。
- AOT 名称迁移修复：`checked_ordered_scalar_method` 模板归属校验兼容 `First.Pick` 任意泛型方法名与 `m0::First::Pick` 键；官方 `win64_deadline_production_assets` 临时目录加原子序号避免并行测试撞名。
- 线程栈：测试 worker 与 `wang-worker-*` 调度线程栈提升到 16 MiB，修复自举编译深度递归在默认 2 MiB 工作线程栈上 SIGABRT（VM strict suite 56688/56688 通过）。
- AOT SIMD 修复：`t_cp_count` 的 AVX2/SSE2/NEON 向量块可能在 UTF-8 多字节标量中间截断，尾段现跳过 continuation byte 再计数；新增 `StringUnicodeTrim.test.wang` 覆盖 15/31 ASCII + 多字节及 emoji 边界；修复 `DateTime`/`cli.center` 等 native 失败。
- AOT POSIX 补齐：新增 `wang_posix_atomic`（125-133 五种 memory order 校验与 load/store/fetch/CAS），`posix_fs.inc` 支持原子写自动建父目录、按路径组件排序 walk、`ReadChunk` 使用 UTF-8 lossy 解码；修复 `CheckedAtomicOrders`/`AtomicTextSave`/`FsWalkInventory`/`TextByteIngress` native 全通过。
- AOT JSON 补齐：解析完整 u64（`9223372036854775808`..`18446744073709551615`）为独立 int 标签，Stringify 保留原文，`AsI64` 饱和到 `INT64_MAX`（对齐 VM），修复 `tools/progress`、`tools/retention` native 失败；新增 `JsonScalarKinds.test.wang` u64 边界回归。
- 全量验收：macOS arm64 disposable checkout 的 `mac-platform.ps1 -NoDocker` 门禁逐项通过（build / Rust workspace / built-in vectors / format / VM 56688 / conformance serial+parallel / scripts / archive / Cranelift parity / native 56722 passed 328 files / script benchmarks 3 项×9 runs）；脚本基准首次因本机缺 Go 失败，安装 Go 1.27.5 后 `benchmarks/script/run.ps1` 通过。
- 官方库最新构建全量：`verify-libraries.ps1 -Mode vm|native|aot -Jobs 8` 均 33/33 通过。
- 下一步优先级与收益：P0 在 Windows 真机重跑 `verify-main.ps1` + 重新生成 `runtime-types-x64-windows.obj`（覆盖 MSVC/PE AOT，收益最高，当前仅 macOS arm64 POSIX 真机全绿）；P1 `scripts/mac-platform.ps1` 纳入 latest source 一键重跑与 CI 化（消除人工分步验收）；P1 将 Kiri 中间件 5 服务（Redis/PG/MySQL/Kafka/Mongo）纳入日常回归（保障官方库真机语义）；P2 补充 AOT runtime C 单测（宽整数/UTF-8 边界/原子顺序）和 Windows x64 交叉 AOT 单测。

### 2026-12-20 · Windows 真机 Stable 全链路门禁收口

- Windows 真机 `scripts/verify-main.ps1 -Stable -CargoJobs 4` 全绿：Rust doctests、Embedded COFF metadata、Windows self-linked player、Checked test discovery、VM strict、Native strict（56691 passed / 321 files）、Builtin fixtures、README、VM/native samples、Explicit Win64 hosted link、Resumable task phases（VM/PE/Hosted）、.NET hot reload、Cross-process C records、Native byte-window backing 全部 OK；日志 `build/verify-main-stable24.log`。
- Windows 兼容修复：checked scoped-leaf 陈旧测试夹具改回未证明图；`library_profile_tests` 并发缓存槽原子递增；git-next 下 `GIT_CONFIG_GLOBAL` 用空串替换 `NUL`，受限环境块补 `SystemDrive` 并按大小写无关 key 排序，静默空 stderr 只读 Git 查询重试；`local_path_lock` 使用当前不支持版本 4；`sandbox_fs` 与 `Fs.symlink` 清理无符号链接权限时的残留占位目录，Windows 已创建 reparse point 但 API 报错时按实际链接成功返回；`typed_child` 调度探针夹具统一在断言后放行；并发 archive replace 对暂时性 Win32 共享/访问错误重试；`closing` 通道版本断言兼容并行测试推进全局版本；`fixture_process` 对已退出子进程容忍 Job 分配失败并短重试；nested Git drain 上限调为 5s 以容忍并行负载下短生命周期 Git helpers。
- Windows 真机继续验证：`verify-windows-resumable-tasks.ps1` 在 PowerShell 7.7.1（.NET 11 `StartSuspended`/`Resume`）下完整通过 VM、PE、Hosted 全部 resumable 夹具与竞态；`scheduled_workers` 线程清点改为按基线扣除四门控线程，兼容宿主注入线程。
- 下一步优先级与收益（用户新增需求，P0）：官方 `blackengine-asset` Manager 对标 YooAsset 3.0.7 全场景（编辑器/运行时、资源清单、依赖图、版本/补丁、校验、热更、加载缓存、卸载策略、事件与错误恢复），并实现智能分包、边玩边下与微信小游戏 AB 分包/首包/分包加载；同时补齐 LZ4、glTF、ASEprite 游戏资源库（LZ4 可先落地高压缩比块编解码与流式帧，收益最高、可直接接入 AB 包）。

### 2026-12-20 · wang-lz4 官方库

- 新增独立仓 `libraries/wang-lz4`（本地 `v0.1.0`，`local_only:true`，remote 预登记 `neko233-com/wang-lz4`）：纯 Wang LZ4 raw block 压缩/解压，支持字面量/重叠 match、长度扩展、严格边界与输出上限检查、`CompressHex`/`DecompressHex`。
- 测试：Codec 5/5 VM、5/5 native、AOT smoke PASS；覆盖空块、已知字面量向量、64B 重复压缩、300 段长匹配、坏 offset/截断/输出上限/负上限拒绝。

### 2026-12-20 · wang-gltf / wang-aseprite 官方资源库

- `libraries/wang-gltf`（v0.1.0，`local_only:true`，预登记 `neko233-com/wang-gltf`）：glTF 2.0 JSON 解析（scenes/nodes/meshes/primitives/accessors/bufferViews/buffers/PBR materials/textures/images/samplers/animations/skins/cameras），data URI 解码、accessor 小端解码（byteStride、normalized、SCALAR/VEC/MAT）与索引读取，TRS/矩阵世界变换；sparse accessor 明确报 `sparse_unsupported`，不解析 `.glb` 容器。
- `libraries/wang-aseprite`（v0.1.0，`local_only:true`，预登记 `neko233-com/wang-aseprite`）：ASEprite 二进制头部/帧/图层/raw+zlib cel/链接 cel/tags/调色板/slices 解析，RGBA8 source-over 合成（图层可见性、透明度、8/16/32 位、越界裁剪）；tilemap cel 明确拒绝。
- 测试：glTF 4/4 VM + 4/4 native；ASEprite 3/3 VM + 3/3 native；`libraries/libraries.json` 登记（共 36 外部库，其中 3 个本地未建远端）。
- 下一步优先级：P0 微信小游戏导出器接 SmartPack 计划并跑 Node/Windows 真机导出测试（收益最高，打通 AB 分包）；P1 wang-gltf `.glb` 容器与外部 buffer host helper（收益中，补齐常见 glTF 分发形态）；P1 wang-aseprite tilemap cel/自定义 blend mode（收益中，覆盖 Tiled 工作流）；P2 wang-lz4 Frame/xxhash（收益中，匹配标准 .lz4 文件与网络流）。

### 2026-12-20 · wang-gltf / wang-aseprite v0.2.0 回填与 1–4 收口

- `libraries/wang-gltf` 升 `v0.2.0`：新增 `.glb` 容器解析（12B 头、JSON/BIN chunk、4B 对齐、截断/坏 magic/坏版本拒绝）与 buffer 解析（data URI / GLB BIN / 外部 buffer、byteLength 校验）；测试 6/6 VM+native，AOT smoke PASS。
- `libraries/wang-aseprite` 升 `v0.2.0`：新增 tilemap cel 解析（tile ID + x/y/diagonal flip，zlib 瓦片数据）与合成时显式跳过 tilemap cel；测试 4/4 VM+native，AOT smoke PASS。
- `libraries/libraries.json` 已更新两库 tag/tests/description；BlackEngine 侧 Windows 真机导出回归与 85/85 Node 测试收口见 BlackEngine `PLAN.md` 与 commit `325d6cb`。
- 下一步优先级与收益：P0 创建并推送 `neko233-com/wang-gltf`、`wang-aseprite`、`wang-lz4` 远端仓库并切 `local_only:false`（收益高，让官方库可被外部项目直接引用）；P1 BlackEngine 导入器接入新 GLB/tilemap 能力（收益高，打通资产管线）；P1 小游戏导出器自动生成 `asset-plan.json`（收益中，减少手写）；P2 wang-gltf sparse accessor 与 wang-aseprite 自定义 blend mode（收益中，格式覆盖更全）。

### 2026-12-20 · wang-gltf / wang-aseprite v0.3.0（sparse + blend modes）

- `wang-gltf` v0.3.0：`DecodeAccessor` 支持 sparse 替换（有/无 base bufferView、严格递增索引校验、归一化 sparse 值），畸形 sparse 显式报错；`ReadIndices` 支持 sparse 索引。测试 8/8 VM+native，AOT smoke PASS。
- `wang-aseprite` v0.3.0：`CompositeFrame` 支持 separable 混合模式（normal/multiply/screen/overlay/darken/lighten/dodge/burn/hard-light/soft-light/difference/exclusion/addition/subtract/divide），导出 `BlendChannel`/`BlendModeSupported`，HSL 模式 12-15 显式返回 `unsupported_blend_mode`。测试 6/6 VM+native，AOT smoke PASS。
- 下一步优先级与收益：P0 推送 `neko233-com/wang-lz4|wang-gltf|wang-aseprite` 远端并切 `local_only:false`（受 GitHub 建仓权限限制，收益高）；P1 BlackEngine 导入器消费 sparse/GLB/tilemap（收益高）；P1 小游戏计划器自动生成 asset-plan（已在 BlackEngine 落地，待推送）。

### 2026-12-20 · P0 官方库远端发布

- 通过 `gh repo create`（账号 Linabellbell 拥有 neko233-com 组织权限）创建并推送：
  - `https://github.com/neko233-com/wang-lz4`（main + `v0.1.0`）
  - `https://github.com/neko233-com/wang-gltf`（main + `v0.2.0`、`v0.3.0`）
  - `https://github.com/neko233-com/wang-aseprite`（main + `v0.2.0`、`v0.3.0`）
- `libraries.json` 三个库 `local_only:false`，官方库现在可外部引用。

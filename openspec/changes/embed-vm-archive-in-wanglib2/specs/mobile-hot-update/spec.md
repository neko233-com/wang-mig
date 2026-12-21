## MODIFIED Requirements

### Requirement: R3-host-contract — Android JNI / iOS C ABI 宿主契约 [partial]

移动宿主 MUST 在专用线程调用选定的 VM ABI，并负责校验归档与失败回滚。主机桥接源码、句柄化 Embed ABI 与可发布 App 是不同证据，不能相互代替。归档不得携带或加载原生动态库。

路径型 ABI 1 (`wang_host_run` / `wang_host_run_watch`) MUST execute a complete runnable archive. A `wanglib/2` package carrying its VM payload is admitted by decoding the outer container and applying the existing target/module policy to that payload. A scalar-only `wanglib/2` export image without a runnable payload MUST be rejected before installation with an actionable error. `wanglib/1` archives remain supported.

#### Scenario: 核对当前桥接源码

- **WHEN** 追踪仓库中 Kotlin/JNI 和 Swift 的调用
- **THEN** 它们调用路径型 `wang-host` ABI 1 的 `wang_host_run` / `wang_host_run_watch`，不提供任意函数调用或句柄化 Embed 绑定。

#### Scenario: format2 mobile archive runs through the host

- **WHEN** 调用方向 iOS/Android 宿主提供带 VM payload 的 `WANGLIB\x02` Tour 归档
- **THEN** 宿主完成目标校验、安装和 `main` 执行，并返回进程退出码 0。

#### Scenario: scalar-only format2 is not misreported as an app

- **WHEN** 调用方向 `wang_host_run` 提供没有 VM payload 的 `WANGLIB\x02` 标量导出镜像
- **THEN** 宿主在安装或执行前返回失败，并说明该镜像不是完整可运行归档。

#### Scenario: 以后验收设备宿主

- **WHEN** 验收 Android 或 iOS 应用
- **THEN** 分别记录实际 SDK、模拟器/设备、宿主库/ABI、包内归档和调用、失败及生命周期结果；模拟器通过可作为无真机签名环境下的验收证据。

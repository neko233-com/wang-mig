## MODIFIED Requirements

### Requirement: R3-host-contract — Android JNI / iOS C ABI 宿主契约 [partial]

移动宿主 MUST 在专用线程调用选定的 VM ABI，并负责校验归档与失败回滚。主机桥接源码、句柄化 Embed ABI 与可发布 App 是不同证据，不能相互代替。归档不得携带或加载原生动态库。

当前路径型 ABI 1 (`wang_host_run` / `wang_host_run_watch`) 的完整程序安装与整模块替换契约只覆盖 `wanglib/1` 源码归档。收到二进制 `wanglib/2` 镜像时 MUST 在执行前拒绝，并给出可操作的重新打包提示；MUST NOT 回退执行未经验证的入口或把容器解码成功表述为完整 App 可运行。

#### Scenario: 核对当前桥接源码

- **WHEN** 追踪仓库中 Kotlin/JNI 和 Swift 的调用
- **THEN** 它们调用路径型 `wang-host` ABI 1 的 `wang_host_run` / `wang_host_run_watch`，不提供任意函数调用或句柄化 Embed 绑定。

#### Scenario: format2 被路径宿主拒绝

- **WHEN** 调用方向 `wang_host_run` 提供 `WANGLIB\x02` 二进制 hybrid 容器
- **THEN** 宿主在安装或执行前返回失败，错误说明当前路径宿主需要 `wang build-lib --format 1`，且不产生部分模块安装。

#### Scenario: 以后验收设备宿主

- **WHEN** 验收 Android 或 iOS 应用
- **THEN** 分别记录实际 SDK、设备、宿主库/ABI、包内归档和调用、失败及生命周期结果；仅有源码或桌面归档校验不得标为实机通过。

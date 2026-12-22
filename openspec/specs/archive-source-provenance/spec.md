# 归档来源声明

## Purpose

`wang build-lib --provenance` 可在 WBC `.wanglib` 的 `.pack.json` sidecar 记录未认证的源码来源声明；普通运行与装载不验证它。旧源码归档来源核验工具链（`wang stable-symbols --verify-source`、`wang verify-lib`、`wang archive-interface`、`wang-verify-lib/1`）已移除，稳定符号身份只从本机检查后的源项目生成（见 [`../stable-public-symbols/spec.md`](../stable-public-symbols/spec.md)）。

## Requirements

### Requirement: AP1-untrusted-source-claims — Opt-in sidecar source claims [implemented]

`wang build-lib --provenance` MUST 仅对 `server` 目标在 `.pack.json` sidecar 中写入确定性的未认证来源声明：块格式 `wang-archive-provenance/2-sidecar`，包含 `target`、`image_sha256`（与归档镜像字节的 SHA-256 对应）以及参与检查的模块路径、源码 SHA-256 与 `owner = { kind: "local-source" }`。该路径不运行普通 build 生命周期钩子；普通 `build-lib` 不写 provenance 块。声明是 sidecar 数据，不进入 `WANGWBC1` 容器，不是签名、授权、远端账号所有权证明或可直接信任的稳定 ID。

#### Scenario: 记录来源声明
- **WHEN** `wang build-lib ./game --provenance -o ./game.wanglib` 针对 `server` 目标成功
- **THEN** 生成的 `game.wanglib` 是 `WANGWBC1` 容器，`game.pack.json` 含 `provenance.format = "wang-archive-provenance/2-sidecar"`、目标、镜像哈希与模块源码哈希声明；普通运行/装载不校验该声明。
- **WHEN** 目标不是 `server` 或调用方使用旧 `--format 1`，**THEN** 拒绝，不写出来源声明或归档。

### Requirement: AP2-archive-verification-removed — 旧归档核验链已移除 [removed]

旧 `WANGLIB\x01` 源码归档来源核验、`wang stable-symbols --verify-source`、`wang verify-lib` 与 `wang archive-interface` 工具/协议（含 `wang-verify-lib/1` 报告）已删除，不再有“以侧车声明匹配本机源码并签发稳定符号 ID”的归档核验入口。稳定符号身份 MUST 只由 `wang stable-symbols <源项目> --json` 从本机检查结果生成；普通 `.wanglib` 查询返回 `E_STABLE_SYMBOL_ARCHIVE`。sidecar 声明不能替代对源码项目和 Git 锁的直接检查。

#### Scenario: Archive-only input
- **WHEN** 调用方只提供 `.wanglib` 或带 provenance 声明的 sidecar 而没有授权本机源项目
- **THEN** 不生成稳定符号 ID、不声称来源已认证，也不触碰或修复缓存与锁。

### Requirement: AP3-read-only-boundaries — 不执行、不自动信任

provenance 写入是本地只读检查后的一次构建输出；声明本身 MUST NOT 触发 Wang 代码执行、网络访问、Git 状态变更或改变普通归档执行行为。任何读取 provenance 的消费方 MUST 将其视为未认证提示数据，不得据此授予安装权限、信任发布者或推断跨进程稳定身份。

#### Scenario: Edited claims
- **WHEN** 有人修改 sidecar 中的模块路径、源码哈希或镜像哈希
- **THEN** 普通 WBC 装载不把它当作授权；消费方若自行核对必须把声明与可信本地输入重新比对，而不能信任声明本身。

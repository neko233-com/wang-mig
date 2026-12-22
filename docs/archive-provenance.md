# Wang 归档来源声明

`wang build-lib --provenance` 为 **server** 目标在 `.pack.json` sidecar 中记录确定性的来源声明（`format = "wang-archive-provenance/2-sidecar"`）。声明包含目标、归档镜像 SHA-256，以及每个参与检查的模块路径、源码 SHA-256 与 `local-source` 所有者标记。声明是未认证数据，不是签名、授权、远端账号所有权证明或可直接信任的稳定 ID；普通运行与装载不验证它。

```powershell
wang build-lib ./game --provenance -o ./game.wanglib
```

- 只有 server 目标支持 `--provenance`；该路径不运行普通 build 生命周期钩子。
- 旧 `--format 1` 源码归档不再接受 `--provenance`。
- 旧 `WANGLIB\x01` 归档来源核验、`wang stable-symbols --verify-source`、`wang verify-lib` 与 `wang archive-interface` 工具已移除；来源声明不能替代对源码项目和 Git 锁的直接检查。
- 稳定符号身份只由 `wang stable-symbols <源项目> --json` 从本机检查结果生成；参见 [稳定符号身份](./stable-symbols.md)。

# `wang bench`：JMH 风格性能测试

在入口模块中使用零参数同步 `@Bench` 函数标记基准，然后运行：

```sh
wang bench path/to/BenchFile.wang --json
```

入口模块存在 `@Bench` 时自动进入 `mode: "jmh"`：

- 每个 `@Bench` 函数独立装载 VM，先预热（默认 2 轮），再采样（默认 7 轮）；
- 单轮迭代次数默认 20，可用 `--iterations N`、`--warmup N` 调整；
- 输出每项 `iterations`、`warmup`、`samples_ms`、`min_ms`、`max_ms`、`mean_ms`、`ns_per_op`、`ops_per_sec`，顶层 `total_ms`；
- 无 `@Bench` 函数时保持旧 `wang-bench/1` 行为。

demo 见 `tests/BenchJmhDemo.wang`，验收见 `crates/wang-cli/tests/bench_jmh.rs`（要求全部 demo 总耗时 < 5 秒）。
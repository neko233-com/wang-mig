# logging 规格

## Purpose

记录解释器与各编译后端的实现差异、验收条件和不在本轮支持范围内的功能。

统一结构化日志、级别过滤与输出目标在各后端的行为。

## Requirements

### Requirement: logging 约束

日志实现 MUST 遵守以下分级过滤、格式与输出约束，并明确各后端的支持范围。

#### Scenario: 为日志设置最低级别

- **WHEN** 为日志设置最低级别
- **THEN** 低于阈值的消息不会输出。

**logging 约束与验证依据**

**后端范围**

| 能力 | 解释器 | Cranelift native |
|---|---|---|
| trace/debug/info/warn/error 与级别过滤 | [implemented] | [implemented] |
| `{}` 占位符和计数校验 | [implemented] | [implemented] 数量不符时运行期报错，无源码 span |
| pattern / json 双格式 | [implemented] | [implemented] 固定布局与八字段 JSON |
| console / file / rolling-file | [implemented] | [implemented] 条数和字节滚动；warn/error 走 stderr，其余 stdout |
| 固定时钟注入 | [implemented] | [implemented] |
| `Log.InfoFields` / `Log.Event` | [implemented] 普通 JSON 排序 | [implemented] Windows x64 固定时钟/结构化字段用例通过；`stack`/`code`/`span` 保留位输出 `null`（[房间日志专项](../../changes/verify-structured-timer-journal/verification.md)） |

**接口**

```
Log.Trace(template, ...args)
Log.Debug(template, ...args)
Log.Info(template, ...args)
Log.Warn(template, ...args)
Log.Error(template, ...args)
Log.InfoFields(message: string, fields: json)
Log.Event(level: string, message: string, fields: json)
Log.Configure(path, level, max_bytes, max_files)
Log.SetLevel(level)
Log.SetFormat("pattern" | "json")
Log.SetAppender("console" | "file" | "both")
Log.SetLogger(name)
Log.SetMaxLines(n: int64)
Log.SetClock(ms: int64)   // <0 恢复宿主时钟
Log.Level() -> string
Log.Flush()
```

**MUST**

1. 级别顺序 `trace < debug < info < warn < error < off`；低于阈值的记录不做格式化、不写 sink。
2. 在普通级别模板调用中，占位符 `{}` 个数必须等于后续参数个数；不匹配时运行期报错，错误信息同时给出占位符数与参数数。
3. 级别被过滤时不得先在调用侧拼接消息字符串。
4. pattern 默认布局 `%d %-5level [%logger] %msg%n`；json 一行一对象，字段固定为
   `timestamp` / `level` / `logger` / `message` / `fields` / `stack` / `code` / `span`，
   字段顺序固定；未采集字段为 `null`。
5. 滚动按大小或条数触发；文件名 `app-YYYY-MM-DD.N.log`，序号从 1 递增，超出 `max_files` 删除最旧。
6. 时间戳来自可注入时钟；测试固定时钟后，同一用例双跑的日志文件名序列与内容逐字节一致。
7. 默认配置：console + rolling file，INFO，单文件 10 MB，保留 7 份。
8. 运行时不引入任何外部日志 crate；格式化、滚动、命名均由运行时自身实现。

**边界 / 不做**

- `stack` / `code` / `span` 为保留字段，当前不采集。
- 固定时钟仅测试入口可用；生产读宿主时钟。
- 跨后端字节一致以解释器为基准。不承诺普通 JSON 保留插入顺序，不为日志单独开启全局 `preserve_order`。
- 原生运行期错误暂不附加源码位置；栈帧展开单独验收。

### Requirement: 结构化日志

解释器和 Cranelift MUST 把 `Log.InfoFields` 视为 INFO 记录，并使用 `Log.Event` 的动态级别。参数从左到右求值一次；门控通过后才渲染字段。结构化消息中的 `{}` MUST 原样保留。

#### Scenario: pattern 记录结构化值

- **WHEN** 使用 pattern 记录带 JSON 字段的事件
- **THEN** 对象按键字典序渲染为空格分隔的 `key=<紧凑 JSON>`，嵌套对象也排序；空对象不追加空格，非对象追加 `fields=<紧凑 JSON>`。

#### Scenario: JSON 保持类型及原始记录语义

- **WHEN** 使用 JSON 格式记录带嵌套对象或数组的事件
- **THEN** `fields` MUST 是该 JSON 值本身而不是转义后的 JSON 字符串；时间戳、级别、流向和文件滚动与同级普通记录采用相同规则。

### Requirement: 固定时钟的房间事件日志

Windows x64 的房间计时器夹具 MUST 以同一已检查入口分别观察源码 VM、隔离的 `WANGWBC1` 归档和自链接原生程序。每路在独立空目录写入，分别比对两个输出流和每个日志文件的原始字节；不得用一次运行的输出充当另一路的参考。该夹具不定义两个输出流之间的顺序。

#### Scenario: 分批交付与被过滤事件

- **WHEN** save 和 timeout 同在 5 ms 到期，36 ms 分两次各取一条；其间额外提交一条 DEBUG，阈值为 INFO
- **THEN** 先交付 save（跳过 3 个周期），再交付 timeout；包括 DEBUG 在内的调用参数均按源顺序各求值一次，DEBUG 不得输出或占用轮换计数

#### Scenario: 同时到期与两个轮换边界

- **WHEN** 45 ms 先交付保留原注册次序的 save 再交付 report，46 ms 交付 closed，前两条可见记录用 pattern，后三条用 JSON，每卷两条且保留两卷
- **THEN** 最旧卷含第 1、2 条，次旧卷含第 3、4 条，当前文件只含第 5 条；应用 stdout 依次含第 1、3、5 条，应用 stderr 依次含第 2、4 条，结构化消息保留字面 `{}`，嵌套值保留类型，逐条以 LF 结束

### Requirement: Hosted Linux 日志
Linux hosted native MUST 支持级别过滤、占位符、固定时钟、pattern 与 JSON、UTF-8 文件路径、按条数和字节轮换。过滤前求值但不过早格式化。记录写入与轮换须互斥，stdout 和 stderr 的原始字节必须与固定时钟下的解释器输出一致。

#### Scenario: 双流与滚动
- **WHEN** 使用固定时钟分别输出 INFO、WARN、ERROR 并让文件超出条数或字节限制
- **THEN** WARN 和 ERROR 只走标准错误流，其余可见级别走标准输出；滚动文件按日期编号，内容不拆行。

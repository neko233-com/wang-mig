# Input robustness

## Purpose

统一 Wang 前端与内存源码包/归档容器对损坏输入的拒绝语义，避免词法读取越界、递归耗尽和歧义链接。约束应用于正规解析、脚本解析、内存源码包装载和 WBC 容器解码，不能替代运行期资源隔离。

## Requirements

### Requirement: Bounded source slices

词法分析 MUST 只读取指定 UTF-8 半开字节区间，非法范围只返回 E_LEX_RANGE 与 EOF。字符串、字节字面量的 Unicode 转义必须闭合；浮点字面量超出有限 float64 范围必须产生错误。

#### Scenario: Slice ending before a comment or number
- **WHEN** 切片末字节是斜杠或零，其后源文件还有斜杠或进制前缀
- **THEN** 识别单独的斜杠或整数零，不跨过切片末端；若切片分割 Unicode 标量，拒绝而不 panic。

### Requirement: Bounded syntax

解析器 MUST 在递归语法预算或表达式树高度超过上限时产生带跨度的 E_SYNTAX_DEPTH，停止继续扩张；插值子解析共享父级预算。独立格式化工具遇到越界缩进不能产生平方级空白。

#### Scenario: Depth and width
- **WHEN** 输入深层括号、模式、类型、块、插值或很长的二元与字段链
- **THEN** 超过预算的输入可定位地失败，不允许无限调用、宿主崩溃或成功产出截断程序；平坦列表的元素个数不是嵌套深度。

### Requirement: Archive identity and depth

内存源码包 MUST 拒绝重复的规范模块名、有歧义的包链接和超过深度预算的首次装入链。相同目标的重复包别名链接不视为冲突。WBC 容器解码 MUST 拒绝重复/未知 section、section 哈希或整体摘要错误、尾部多余字节和缺失必需 section（见 [`../wanglib-packaging/spec.md`](../wanglib-packaging/spec.md) R3/R5）。

#### Scenario: Ambiguous bundle
- **WHEN** 两个源文件名仅以点斜杠前缀区分，或同一个模块的同名包指向不同目标
- **THEN** 装载拒绝，不依赖哈希表覆盖顺序，不执行入口。

### Requirement: Reproducible mutation gate

专项回归 MUST 使用固定种子，对源代码、检查器、格式化、JSON 和内存源码包各执行至少十万轮带结果断言的生成或变异输入。失败必须保留可复现序号。

#### Scenario: Deterministic campaign
- **WHEN** 独立运行 input_robustness 专项
- **THEN** 报告轮数、种子和时间，预期拒绝必须被观察到，意外拒绝、超时或宿主崩溃使专项失败。

### Requirement: UTF-8 encoding marker is not Wang source

An ordinary source or script MAY start with one UTF-8 BOM. The lexer MUST skip that marker without shifting absolute byte spans; first-line display columns count source scalars after it. Formatting MUST preserve the original encoding marker. An interior U+FEFF outside text or comments is not a BOM and MUST NOT be silently skipped.

#### Scenario: Windows editor saves Wang source with a UTF-8 BOM

- **WHEN** a source file begins with a UTF-8 BOM and the CLI checks, formats, packages or compiles it
- **THEN** program behavior is unchanged, the format output still has the marker, and diagnostics refer to original file bytes with columns anchored in the visible source


### Requirement: Filesystem import I/O location

When the selected filesystem source of an import cannot be opened or read, the loader MUST report the existing I/O error at the selecting import declaration's source path and half-open byte range. Missing project entries without imports remain unlocated. Diagnostics produced by a readable source retain that source's locations.

#### Scenario: A typo in a transitive import after multibyte text

- **WHEN** a loaded source file imports a missing disk module after a comment with multibyte scalars
- **THEN** `wang check --json` reports the loaded importer's exact original byte span and scalar line and columns in the existing diagnostic object, not the root file or a locationless failure.

### Requirement: Invalid escape source location

The lexer MUST report each invalid escape in ordinary and byte strings using the half-open original UTF-8 byte range from its backslash through the last scalar consumed for that escape. A missing delimiter MUST NOT consume the following scalar for the diagnostic. This applies inside interpolation slices as well. Valid escapes, raw text, full token bounds, recovery and diagnostic messages remain unchanged.

#### Scenario: A non-ASCII escape follows a multibyte prefix

- **WHEN** a string or byte string contains valid text followed by a backslash and an unsupported non-ASCII escape
- **THEN** the error covers only those two scalars and the diagnostic's line and columns refer to the original source.

#### Scenario: The selected source range ends after a backslash

- **WHEN** lexing a bounded literal whose final selected scalar is a backslash
- **THEN** the lexer reports one unterminated escape covering only that backslash, without reading the next scalar outside the range.

#### Scenario: Accepted literals

- **WHEN** a valid Unicode escape occurs in either literal mode or an escape-like sequence occurs in raw text
- **THEN** both ordinary and byte literals decode the scalar, and raw text stays literal.

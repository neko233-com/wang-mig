## ADDED Requirements

### Requirement: Scalar Option combinators
Checked scalar `Option<P>` values MUST support non-allocating `Option.IsSome`, `Option.IsNone`, `Option.UnwrapOr`, `Option.Map`, `Option.AndThen` and `Option.OrElse` across VM, WBC and native AOT. `Map`/`AndThen` MUST NOT invoke callbacks for `None`; `OrElse` MUST invoke its callback only for `None`. Callbacks MUST be named synchronous function references with matching arity, scalar input, and supported scalar/Option output layouts; invalid operands or callbacks MUST be rejected at check time.

#### Scenario: Callback side effects follow variant
- **WHEN** `Option.Map` or `Option.AndThen` receives `None`, or `Option.OrElse` receives `Some`
- **THEN** the callback is not invoked and the corresponding variant/output is preserved.

#### Scenario: Layout-changing Map and AndThen
- **WHEN** a `Some` payload is mapped to another scalar or `AndThen` returns a different scalar Option layout
- **THEN** VM, WBC and native AOT produce the same payload/tag result without heap wrapping.

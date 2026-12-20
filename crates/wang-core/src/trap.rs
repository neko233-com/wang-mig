//! Stable runtime trap diagnostic codes.
//!
//! Boundary violations (out-of-bounds access, expired window, zero divisor,
//! NaN ordering, unavailable IO) are traps: they never carry a recoverable
//! payload and do not unwind across the checked C ABI. Each trap kind maps
//! to one stable machine-readable code that survives through the VM
//! diagnostic (source file, span, call trace) and the CLI exit-code pairing.

/// Integer division or remainder by zero.
pub const DIV_ZERO: &str = "E_TRAP_DIV_ZERO";

/// Ordered comparison against an unordered (NaN) float operand.
pub const NAN_ORDER: &str = "E_TRAP_NAN_ORDER";

/// Checked binary32 Fma32 carrier rejected by the layout proof.
pub const FMA32_CARRIER: &str = "E_TRAP_FMA32_CARRIER";

/// Collection, bytes or memview index/address outside the checked range.
pub const BOUNDS: &str = "E_TRAP_BOUNDS";

/// Borrowed window / arena reference whose backing storage no longer covers
/// the recorded range.
pub const VIEW_EXPIRED: &str = "E_TRAP_VIEW_EXPIRED";

/// Host IO (file read/write, network) failed before a recoverable envelope
/// could be produced.
pub const IO_UNAVAILABLE: &str = "E_TRAP_IO_UNAVAILABLE";

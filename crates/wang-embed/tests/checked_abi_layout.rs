//! Windows x64 MSVC only. The independent C translation unit checks these
//! same values with sizeof, _Alignof and offsetof against the shipped header.
#![cfg(all(windows, target_arch = "x86_64", target_env = "msvc"))]

use std::mem::{align_of, offset_of, size_of};
use wang_embed::{WangConfig, WangError, WangStatus, WangValue, WANG_EMBED_ABI_VERSION};

#[test]
fn host_layout_and_statuses() {
    // Protocol metadata snapshot only; the runtime does not negotiate revisions.
    assert_eq!(WANG_EMBED_ABI_VERSION, 2);
    assert_eq!(
        [
            WangStatus::Ok,
            WangStatus::Null,
            WangStatus::Invalid,
            WangStatus::Compile,
            WangStatus::Runtime,
            WangStatus::NoFunction,
            WangStatus::UnsupportedValue,
            WangStatus::Blocking,
            WangStatus::Unknown,
            WangStatus::StaleHandle,
        ]
        .map(WangStatus::as_i32),
        [0, 1, 2, 3, 4, 5, 6, 7, 8, 9]
    );

    macro_rules! layout {
        ($ty:ty, $bytes:literal, $($field:ident => $offset:literal),+) => {
            assert_eq!((size_of::<$ty>(), align_of::<$ty>()), ($bytes, 8));
            $(assert_eq!(offset_of!($ty, $field), $offset);)+
        };
    }
    layout!(
        WangConfig, 80, sandbox_root => 0, sandbox_root_len => 8, allowed_modules => 16,
        allowed_count => 24, allowed_paths => 32, allowed_path_count => 40,
        allow_ffi => 48, allow_native_pointer => 52, single_thread => 56,
        error_cb => 64, error_user => 72
    );
    layout!(WangValue, 48, kind => 0, i => 8, u => 16, f => 24, s => 32, s_len => 40);
    layout!(
        WangError, 56, code => 0, module => 8, module_len => 16,
        path => 24, path_len => 32, message => 40, message_len => 48
    );
}

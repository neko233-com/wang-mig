//! `wang-embed`: stable C ABI embedding layer for the Wang interpreter.
//!
//! This crate is the boundary an engine (Unity, a native host, a mobile app)
//! links against. It exposes:
//!
//! - an independent [`WangEngine`] per host instance, with engine-local values;
//! - compile / eval / call / archive-load / hot-reload entry points;
//! - registered native callbacks bound to Wang `extern fn` declarations;
//! - a single-thread / WebGL degradation mode.
//!
//! The C ABI surface is documented in [`docs/embedding.md`](../../../docs/embedding.md).
//! ABI version: [`WANG_EMBED_ABI_VERSION`].

pub mod abi;
pub mod engine;
pub mod host;
pub mod values;
pub mod values_abi;

mod ffi;

pub use abi::*;
pub use engine::WangEngine;
pub use ffi::*;

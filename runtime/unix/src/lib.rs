//! Safe Unix runtime for projections that need socket operations.
#![forbid(unsafe_code)]

// Keep the smaller, separately locked adapter available byte-for-byte for
// archived file and signal projections that need no socket support.
#[path = "../base/src/lib.rs"]
mod base;
pub use base::*;

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub mod linux;

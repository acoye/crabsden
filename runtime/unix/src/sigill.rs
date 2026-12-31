//! Terminal signal delivery for standalone diagnostic projections.
#![forbid(unsafe_code)]
#![cfg(any(target_os = "linux", target_os = "macos"))]

/// Requires the default SIGILL disposition and permission to deliver it.
/// A refused or ignored signal must never let a diverging call return.
pub fn raise_sigill() -> ! {
    use nix::sys::signal::{SigSet, Signal, raise};

    let mut mask = SigSet::empty();
    mask.add(Signal::SIGILL);
    if mask.thread_unblock().is_ok() {
        let _ = raise(Signal::SIGILL);
    }
    std::process::abort()
}

//! Compile the same host interface and implementation used by selected
//! libraries. Generated packages replace this file with the projected code.
include!("interface.rs");
include!("bridge.rs");

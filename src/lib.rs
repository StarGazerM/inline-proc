//! Define function-like procedural macros as ordinary functions in a normal
//! Rust package and use them in that same package.
//!
//! Build packages containing tagged definitions through the
//! `cargo-inline-proc` pre-driver. Invocation tokens remain on rustc's native
//! proc-macro bridge, preserving Syn and `quote!` spans and hygiene.

pub use inline_proc_tag::inline_proc as proc_macro;
pub use inline_proc_tag::inline_proc_module as proc_macro_module;

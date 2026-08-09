//! Ascent enables writing logic programs in the style of Datalog in Rust.
//!
//! See the documentation for [`ascent`], one of the main macros of this crate, for more information.

#![allow(unused_crate_dependencies)]

extern crate self as ascent;
pub mod aggregators;
#[cfg(feature = "par")]
mod c_lat_index;
#[cfg(feature = "par")]
mod c_rel_full_index;
#[cfg(feature = "par")]
mod c_rel_index;
#[cfg(feature = "par")]
mod c_rel_index_combined;
#[cfg(feature = "par")]
mod c_rel_index_read;
#[cfg(feature = "par")]
mod c_rel_no_index;
mod convert;
mod exps;
pub mod internal;
#[doc(hidden)]
pub mod rel;
mod rel_index_boilerplate;
mod rel_index_read;
mod to_rel_index;
mod tuple_of_borrowed;

inline_proc::proc_macro_module! {
    #[inline_proc(
        dependencies = [
            "derive-syn-parse",
            "duplicate",
            "itertools",
            "lazy_static",
            "petgraph",
            "proc-macro2",
            "quote",
            "syn"
        ],
        strict_dependencies
    )]
    pub mod ascent_macro_impl;
}

pub use ascent_macro_impl::{ascent, ascent_run, ascent_source};
#[cfg(feature = "par")]
pub use ascent_macro_impl::{ascent_par, ascent_run_par};
#[cfg(feature = "par")]
pub use dashmap;
#[cfg(feature = "par")]
pub use rayon;
pub use {boxcar, hashbrown};
pub mod lattice;
#[doc(hidden)]
pub mod util;
pub use lattice::{Dual, Lattice};

#[cfg(test)]
#[path = "upstream_tests/agg_tests.rs"]
mod agg_tests;
#[cfg(test)]
#[path = "upstream_tests/analysis_exp.rs"]
mod analysis_exp;
#[cfg(test)]
#[path = "upstream_tests/ascent_maybe_par.rs"]
mod ascent_maybe_par;
#[cfg(test)]
#[path = "upstream_tests/example_tests.rs"]
mod example_tests;
#[cfg(test)]
#[path = "upstream_tests/exps.rs"]
mod exps_tests;
#[cfg(test)]
#[path = "upstream_tests/include_source_tests.rs"]
mod include_source_tests;
#[cfg(test)]
#[path = "upstream_tests/macros_tests.rs"]
mod macros_tests;
#[cfg(test)]
#[path = "upstream_tests/se.rs"]
mod se;
#[cfg(test)]
#[path = "upstream_tests/tests.rs"]
mod tests;
#[cfg(test)]
#[path = "upstream_tests/utils.rs"]
pub mod utils;

# inline-proc

Define a function-like procedural macro inside an ordinary Rust crate and use
it in that same crate, with native rustc spans and hygiene.

```rust
#[inline_proc::proc_macro]
fn twice(input: TokenStream) -> TokenStream {
    quote!((#input) * 2)
}

const ANSWER: i32 = twice!(21);
```

The macro implementation can use Syn 2, `quote!`, `proc_macro2::TokenStream`,
custom `syn::parse::Parse` inputs, call-site spans, and mixed-site spans. The
defining package stays a normal library or binary package; it does not contain
a proc-macro target, build script, generated source file, or companion crate.

This is an experimental stable-Rust implementation of the package-local part
of [RFC 3826](https://github.com/rust-lang/rfcs/pull/3826). It does not modify
rustc. The minimum supported Rust version is 1.88.

## Install

Install the Cargo pre-driver:

```sh
cargo install --git https://github.com/StarGazerM/inline-proc.git cargo-inline-proc
```

Add `inline-proc` and the libraries used by your macro implementation:

```toml
[dependencies]
inline-proc = { git = "https://github.com/StarGazerM/inline-proc.git" }

[dev-dependencies]
proc-macro2 = "1"
quote = "1"
syn = { version = "2", features = ["full"] }
```

Then prefix normal Cargo commands with `inline-proc`:

```sh
cargo inline-proc check
cargo inline-proc test
cargo inline-proc build --release
```

Plain `cargo build` cannot work for a crate containing tagged definitions;
Cargo build scripts cannot add the required native proc-macro `--extern` to
their own rustc invocation. The tag emits a direct error explaining this when
the pre-driver is missing.

## Compiler modules

For a macro compiler split across files, keep the entire implementation under
the normal `src/` tree:

```rust
inline_proc::proc_macro_module! {
    #[inline_proc(
        dependencies = ["proc-macro2", "quote", "syn"],
        strict_dependencies
    )]
    pub mod compiler;
}

pub use compiler::{first_macro, second_macro};
```

Each public function directly inside `src/compiler.rs` or
`src/compiler/mod.rs` becomes a function-like macro. Helper modules, types, and
functions remain ordinary implementation details. Without
`strict_dependencies`, all `[dev-dependencies]` are available to the compiler;
the explicit list adds dependencies from either `[dependencies]` or
`[dev-dependencies]`.

The function-like `proc_macro_module!` spelling is necessary because stable
rustc rejects a procedural attribute directly on an out-of-line `mod
compiler;` declaration before the attribute can expand.

## How it preserves spans

Before Cargo compiles the workspace, `cargo-inline-proc`:

1. scans every Cargo target for literal `#[inline_proc::proc_macro]`
   definitions and `inline_proc::proc_macro_module!` declarations;
2. extracts each definition into a private, genuine `proc-macro` crate under
   Cargo's target directory;
3. builds those crates for the host with the package's edition and selected
   compiler dependencies;
4. runs Cargo through a rustc/rustdoc wrapper that injects the native
   proc-macro artifacts; and
5. expands each source tag into a direct, visibility-preserving macro import.

There is no invocation proxy, string or JSON token transport, FFI macro
protocol, or span reconstruction. Rustc passes the original input
`TokenStream` directly to the extracted function and receives its output on
the native proc-macro bridge.

## Current boundary

The pre-driver only sees definitions written literally in source. A tagged
function created by `macro_rules!` expansion appears after rustc has already
started expansion, too late to build and register a new native proc macro.
Supporting that case generally requires a rustc hook that can suspend
expansion and register another macro crate. A declarative macro can freely call
an inline proc macro that was already defined.

The current release supports function-like macros only. Attribute and derive
entry points, renamed/re-exported tag spellings, transparent rust-analyzer
integration, and feature-dependent compiler-module builds are not yet
implemented.

## Validation

Run the focused acceptance suite and the complete 75-test Ascent 0.8 library
suite with:

```sh
./scripts/test.sh stable
./scripts/test.sh nightly
```

The acceptance suite covers same-crate expansion, custom Syn 2 parsing,
`quote!`, String and unit outputs, declarative-to-procedural invocation,
out-of-line module trees, empty-input call-site hygiene, exact diagnostic
spans, the missing-driver error, and the expansion-generated definition
boundary. The Ascent fixture keeps its runtime, macro compiler, examples, and
tests in one package, with no Ascent proc-macro subcrate.

## License

Licensed under either [Apache License 2.0](LICENSE-APACHE) or
[MIT](LICENSE-MIT), at your option. See [NOTICE](NOTICE) for fixture
attribution.

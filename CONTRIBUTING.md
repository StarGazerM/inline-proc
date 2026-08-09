# Contributing

Issues and focused pull requests are welcome. This project depends on details
of Cargo target discovery and rustc's proc-macro loading model, so changes
should include a regression in `tests/acceptance` and preserve the full Ascent
test result.

Before opening a pull request, run:

```sh
cargo fmt --all -- --check
cargo clippy -p inline-proc -p inline-proc-tag -p cargo-inline-proc --all-targets -- -D warnings
./scripts/test.sh stable
```

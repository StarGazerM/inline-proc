#!/usr/bin/env bash
set -euo pipefail

script_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
project_dir=$(cd -- "$script_dir/.." && pwd)
toolchain=${1:-stable}
driver="$project_dir/target/debug/cargo-inline-proc"

cd "$project_dir"
cargo "+$toolchain" build -p cargo-inline-proc

expect_failure() {
    local marker=$1
    shift
    local output
    if output=$("$@" 2>&1); then
        echo "expected command to fail: $*" >&2
        exit 1
    fi
    if [[ "$output" != *"$marker"* ]]; then
        echo "missing expected error marker: $marker" >&2
        echo "$output" >&2
        exit 1
    fi
}

expect_failure "require the Cargo pre-driver" \
    cargo "+$toolchain" check -p inline-proc-acceptance --lib
"$driver" "+$toolchain" test -p inline-proc-acceptance --all-targets
expect_failure "not visible to the pre-driver" \
    "$driver" "+$toolchain" check -p inline-proc-acceptance \
    --example dynamic_definition --features compile-fail
expect_failure "native-span-marker" \
    "$driver" "+$toolchain" check -p inline-proc-acceptance \
    --example diagnostic_span --features compile-fail
"$driver" "+$toolchain" test -p ascent --lib

#!/bin/sh
# Builds docs/playground/wear_playground.wasm: the compiler for the web playground.
# Needs: rustup target add wasm32-unknown-unknown
set -eu
cd "$(dirname "$0")/.."

export CARGO_PROFILE_RELEASE_OPT_LEVEL=s
export CARGO_PROFILE_RELEASE_LTO=fat
export CARGO_PROFILE_RELEASE_CODEGEN_UNITS=1
export CARGO_PROFILE_RELEASE_PANIC=abort
export CARGO_PROFILE_RELEASE_STRIP=true
cargo build --release --target wasm32-unknown-unknown -p wear-playground

out=docs/playground/wear_playground.wasm
built="${CARGO_TARGET_DIR:-target}/wasm32-unknown-unknown/release/wear_playground.wasm"
if command -v wasm-opt >/dev/null 2>&1; then
    wasm-opt -Os --enable-bulk-memory --enable-nontrapping-float-to-int --enable-sign-ext "$built" -o "$out"
else
    cp "$built" "$out"
fi
chmod 644 "$out"
printf '%s: %s bytes\n' "$out" "$(wc -c < "$out" | tr -d ' ')"

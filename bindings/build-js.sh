#!/bin/sh
set -eu
if [ "${1:-}" = --help ]; then
    cat <<'USAGE'
Usage: bindings/build-js.sh [web|nodejs] [output-directory]
Build the release WebAssembly module and matching JS/TypeScript package.
The default browser ES module and package are written to bindings/js/pkg.
Install the prerequisites with:
  rustup target add wasm32-unknown-unknown
  cargo install wasm-bindgen-cli --version 0.2.130 --locked
Set WASM_BINDGEN to use an existing matching executable.
For C, run cargo build --release --manifest-path bindings/Cargo.toml and link
against teleoperator_bindings using bindings/c/include/teleoperator.h.
USAGE
    exit
fi
binding_dir=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
mode=${1:-web}
out=${2:-"$binding_dir/js/pkg"}
case "$mode" in web) kind=module ;; nodejs) kind=commonjs ;; *) echo "Expected web or nodejs" >&2; exit 2 ;; esac
mkdir -p "$out"
out=$(CDPATH= cd -- "$out" && pwd)
target=${CARGO_TARGET_DIR:-"$binding_dir/target"}
cargo build --manifest-path "$binding_dir/Cargo.toml" --target-dir "$target" --release \
    --no-default-features --features wasm --target wasm32-unknown-unknown
"${WASM_BINDGEN:-wasm-bindgen}" --target "$mode" --out-dir "$out" "$target/wasm32-unknown-unknown/release/teleoperator_bindings.wasm"
for entry in client server; do
    case "$entry" in client) class=Client ;; server) class=Server ;; esac
    if [ "$mode" = web ]; then
        echo "export { default, initSync, $class } from './teleoperator_bindings.js';" > "$out/$entry.js"
    else
        echo "exports.$class = require('./teleoperator_bindings.js').$class;" > "$out/$entry.js"
    fi
    cp "$out/$entry.js" "$out/$entry.d.ts"
    if [ "$mode" = nodejs ]; then
        echo "export { $class } from './teleoperator_bindings.js';" > "$out/$entry.d.ts"
    fi
    echo "export type * from './teleoperator_bindings.js';" >> "$out/$entry.d.ts"
done
cat > "$out/package.json" <<JSON
{
  "name": "teleoperator-bindings",
  "version": "0.1.0",
  "type": "$kind",
  "main": "./teleoperator_bindings.js",
  "types": "./teleoperator_bindings.d.ts",
  "exports": {
    ".": { "types": "./teleoperator_bindings.d.ts", "default": "./teleoperator_bindings.js" },
    "./client": { "types": "./client.d.ts", "default": "./client.js" },
    "./server": { "types": "./server.d.ts", "default": "./server.js" }
  }
}
JSON

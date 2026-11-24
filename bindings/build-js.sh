#!/bin/sh
set -eu
binding_dir=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
exec node "$binding_dir/build-js.mjs" "$@"

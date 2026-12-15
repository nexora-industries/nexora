#!/bin/sh
set -eu
cd "$(dirname "$0")/.."
cargo run --locked --quiet --manifest-path server/Cargo.toml --bin openapi > contracts/openapi.json.tmp
mv contracts/openapi.json.tmp contracts/openapi.json
cd web
bun run generate

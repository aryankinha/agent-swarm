#!/bin/sh
set -eu

project_root=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
rustup_home="$project_root/.toolchains/rustup"
cargo_home="$project_root/.toolchains/cargo"

if [ ! -x "$cargo_home/bin/cargo" ]; then
  installer="${TMPDIR:-/tmp}/agentswarm-rustup-init.sh"
  curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs -o "$installer"
  RUSTUP_HOME="$rustup_home" CARGO_HOME="$cargo_home" \
    sh "$installer" -y --no-modify-path --profile minimal --default-toolchain stable
fi

npm ci --prefix "$project_root/tools" --ignore-scripts

CARGO_HOME="$cargo_home" RUSTUP_HOME="$rustup_home" \
  "$cargo_home/bin/cargo" build --manifest-path "$project_root/Cargo.toml"

echo "Bootstrap complete. Binary: $project_root/.build/rust/debug/agentswarm"

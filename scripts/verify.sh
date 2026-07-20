#!/bin/sh
set -eu

project_root=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
rustup_home="$project_root/.toolchains/rustup"
cargo_home="$project_root/.toolchains/cargo"
cargo="$cargo_home/bin/cargo"
swift_module_cache="$project_root/.build/swift-module-cache"
swiftpm_cache="$project_root/.build/swiftpm-cache"

if [ ! -x "$cargo" ]; then
  echo "Rust is not bootstrapped. Run scripts/bootstrap.sh first." >&2
  exit 1
fi

CARGO_HOME="$cargo_home" RUSTUP_HOME="$rustup_home" "$cargo" fmt --all -- --check
CARGO_HOME="$cargo_home" RUSTUP_HOME="$rustup_home" "$cargo" clippy --all-targets -- -D warnings
CARGO_HOME="$cargo_home" RUSTUP_HOME="$rustup_home" "$cargo" test --all-targets
mkdir -p "$swift_module_cache" "$swiftpm_cache"
CLANG_MODULE_CACHE_PATH="$swift_module_cache" \
  SWIFTPM_MODULECACHE_OVERRIDE="$swift_module_cache" \
  XDG_CACHE_HOME="$swiftpm_cache" \
  swift test --disable-sandbox --package-path "$project_root/apps/macos"

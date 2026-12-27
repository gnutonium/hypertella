#!/usr/bin/env bash
# Package one release binary on a matching runner.
set -euo pipefail
platform=${1:?expected os-architecture}
build=${2:?expected release directory}
case "$platform" in
  windows-x64|windows-arm64) binary=hypertella.exe ;;
  linux-x64|linux-arm64|macos-x64|macos-arm64) binary=hypertella ;;
  *) echo "Unknown platform $platform" >&2; exit 1 ;;
esac

version=$(awk -F '"' '/^version = / {print $2; exit}' Cargo.toml)
test "$("$build/$binary" --version | tr -d '\r')" = "hypertella $version"
mkdir -p dist
case "$platform" in
  windows-*) cp "$build/$binary" "dist/hypertella-$platform.exe" ;;
  linux-*) cp "$build/$binary" "dist/hypertella-$platform" ;;
  macos-*) tar -czf "dist/hypertella-$platform.tar.gz" CLI.md LICENSE -C "$build" "$binary" ;;
esac

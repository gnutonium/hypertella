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
stage=$(mktemp -d dist/package.XXXXXXXX)
trap 'rm -rf -- "$stage"' EXIT
cp "$build/$binary" CLI.md LICENSE "$stage/"
if [[ "$binary" == *.exe ]]; then
  export STAGE="$stage" ARCHIVE="dist/hypertella-$platform.zip"
  pwsh -NoProfile -Command 'Compress-Archive -Path "$env:STAGE/*" -DestinationPath $env:ARCHIVE -Force -ErrorAction Stop'
else
  tar -czf "dist/hypertella-$platform.tar.gz" -C "$stage" "$binary" CLI.md LICENSE
fi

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
  macos-*)
    stage=$(mktemp -d)
    app="$stage/Hypertella.app"
    mkdir -p "$app/Contents/MacOS"
    sed "s/@VERSION@/$version/g" scripts/Info.plist > "$app/Contents/Info.plist"
    cp "$build/$binary" "$app/Contents/MacOS/hypertella"
    ln -s Hypertella.app/Contents/MacOS/hypertella "$stage/hypertella"
    if [[ $(uname -s) == Darwin ]]; then
      plutil -lint "$app/Contents/Info.plist"
      codesign --force --sign - "$app"
      codesign --verify "$app"
    fi
    tar -czf "dist/hypertella-$platform.tar.gz" CLI.md LICENSE -C "$stage" Hypertella.app hypertella
    ;;
esac

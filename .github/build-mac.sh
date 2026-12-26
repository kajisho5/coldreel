#!/usr/bin/env bash
# AppleシリコンとIntelの両方で動く、1つの実行ファイルを作る。共通ワークフローから呼ばれる。
set -euo pipefail
version=1.101.0
rustup toolchain install $version --profile minimal --target aarch64-apple-darwin,x86_64-apple-darwin
for t in aarch64-apple-darwin x86_64-apple-darwin; do
  MACOSX_DEPLOYMENT_TARGET=11.0 cargo +$version build --release --locked --target $t
done
mkdir -p dist
lipo -create -output dist/coldreel target/{aarch64,x86_64}-apple-darwin/release/coldreel

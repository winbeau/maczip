#!/usr/bin/env bash
# 把 Rust 引擎编成 Swift 能链接的静态库，并生成 Swift 绑定。
#
# 产物都在 apple/Generated/（不入库）：
#   libmaczip_ffi.a      静态库，主程序和 Quick Look 扩展各链接一份
#   maczip_ffi.swift     UniFFI 生成的 Swift 接口
#   maczip_ffiFFI.h      C 头文件
#   module.modulemap     让 Swift 能 import maczip_ffiFFI（clang 只认这个文件名）
#
# 用法：scripts/build-core.sh [--universal]
#   默认只编本机架构。--universal 同时编 arm64 和 x86_64（要先 rustup target add 另一个架构）。
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"
[[ -x "$HOME/.cargo/bin/cargo" ]] && export PATH="$HOME/.cargo/bin:$PATH"
command -v cargo >/dev/null || { echo "build-core: 找不到 cargo，请先安装 Rust（https://rustup.rs）" >&2; exit 1; }

HOST="$(rustc -vV | sed -n 's/^host: //p')"
TRIPLES=("$HOST")
if [[ "${1:-}" == "--universal" ]]; then
  TRIPLES=(aarch64-apple-darwin x86_64-apple-darwin)
fi

# 部署目标要和 Xcode 工程一致，否则链接时会有版本警告
export MACOSX_DEPLOYMENT_TARGET=26.0
OUT="$ROOT/apple/Generated"
mkdir -p "$OUT"

LIBS=()
for triple in "${TRIPLES[@]}"; do
  echo "build-core: 编译 $triple"
  cargo build --release -p maczip-ffi --target "$triple"
  LIBS+=("$ROOT/target/$triple/release/libmaczip_ffi.a")
done

if [[ ${#LIBS[@]} -gt 1 ]]; then
  lipo -create "${LIBS[@]}" -output "$OUT/libmaczip_ffi.a"
else
  cp "${LIBS[0]}" "$OUT/libmaczip_ffi.a"
fi

# 绑定从动态库的符号表里读接口定义；用工作区里的 bindgen，保证和 uniffi 库版本一致
echo "build-core: 生成 Swift 绑定"
cargo run --release -q -p maczip-ffi --bin uniffi-bindgen -- generate \
  --library "$ROOT/target/${TRIPLES[0]}/release/libmaczip_ffi.dylib" \
  --language swift --out-dir "$OUT"
mv -f "$OUT/maczip_ffiFFI.modulemap" "$OUT/module.modulemap"

# 命令行工具也一起编出来，打包时放进应用里
cargo build --release -p maczip-cli --target "${TRIPLES[0]}"
cp "$ROOT/target/${TRIPLES[0]}/release/mz" "$OUT/mz"

echo "build-core: 完成 -> $OUT"
ls -lh "$OUT" | sed 1d

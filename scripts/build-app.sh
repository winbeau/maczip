#!/usr/bin/env bash
# 从头构建 MacZip.app：编译 Rust 引擎 → 生成 Xcode 工程 → 编译应用和两个扩展 → 放到 dist.noindex/。
#
# 构建目录都以 .noindex 结尾：这样的文件夹 Spotlight 不索引，系统里就只会搜到“应用程序”里的那一个 MacZip。
#
# 用法：scripts/build-app.sh [--install]
#   --install  构建后再拷贝到 /Applications 并登记到系统（访达扩展和快速预览要求应用在固定位置）
#
# 需要 Xcode、Rust 和 xcodegen（brew install xcodegen；或用环境变量 XCODEGEN 指定它的路径）。
# 没有 xcodegen 时使用仓库里已生成的 apple/MacZip.xcodeproj。
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

"$ROOT/scripts/build-core.sh"

XCODEGEN="${XCODEGEN:-$(command -v xcodegen || true)}"
if [[ -n "$XCODEGEN" ]]; then
  (cd apple && "$XCODEGEN" generate --spec project.yml --quiet)
else
  echo "build-app: 没找到 xcodegen，使用已有的 apple/MacZip.xcodeproj"
fi

echo "build-app: 编译应用"
xcodebuild -project apple/MacZip.xcodeproj -scheme MacZip -configuration Release \
  -derivedDataPath apple/build.noindex build 2>&1 \
  | grep -E '^(/.*(error|warning):|ld: |\*\* )' | grep -v 'Generated/maczip_ffi.swift' || true

BUILT="$(ls -d apple/build.noindex/Build/Products/Release/*.app | head -1)"
NAME="$(basename "$BUILT")"
[[ -x "$BUILT/Contents/MacOS/${NAME%.app}" ]] || { echo "build-app: 编译失败，没有产出 .app" >&2; exit 1; }

LSREGISTER=/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister
OUT=dist.noindex
mkdir -p "$OUT"
rm -rf "$OUT/$NAME"
ditto "$BUILT" "$OUT/$NAME"

# 压缩包文件的图标：用应用自己的绘制代码按默认预设生成，写进包里（之后一起签名）
"$OUT/$NAME/Contents/MacOS/${NAME%.app}" --selftest docicons build

# 把命令行工具 mz 放进应用包，再重新签名（没有开发者证书，用临时签名，只能在本机运行）
mkdir -p "$OUT/$NAME/Contents/Helpers"
cp apple/Generated/mz "$OUT/$NAME/Contents/Helpers/mz"
codesign --force --sign - --options runtime "$OUT/$NAME/Contents/Helpers/mz"
codesign --force --sign - --options runtime "$OUT/$NAME"
codesign --verify --deep --strict "$OUT/$NAME"
# Xcode 会把刚编译出来的应用登记到系统里。注销掉，免得“打开方式”里出现好几个 MacZip
"$LSREGISTER" -u "$ROOT/$BUILT" >/dev/null 2>&1 || true
"$LSREGISTER" -u "$ROOT/$OUT/$NAME" >/dev/null 2>&1 || true
echo "build-app: 完成 -> $ROOT/$OUT/$NAME"

if [[ "${1:-}" == "--install" ]]; then
  DEST="/Applications/$NAME"
  rm -rf "$DEST"
  ditto "$OUT/$NAME" "$DEST"
  "$LSREGISTER" -f "$DEST"
  echo "build-app: 已安装到 $DEST"
fi

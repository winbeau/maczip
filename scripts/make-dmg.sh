#!/bin/bash
# 把构建好的应用做成 DMG 安装包：打开后把 MacZip 拖进“应用程序”文件夹就装好了。
#
#   scripts/make-dmg.sh            用 dist.noindex/MacZip.app 生成 dist.noindex/MacZip-<版本>.dmg
#   scripts/make-dmg.sh --restyle  重新用访达摆一遍窗口（图标位置、背景），并更新 scripts/dmg/DS_Store
#
# 窗口的样子存在 scripts/dmg/DS_Store 里，平时直接拷进安装包，不需要访达参与，
# 所以在没有图形界面权限的机器（比如 CI）上也能生成一样的安装包。
# 只有改了窗口布局或背景图时才需要 --restyle（要在能控制访达的 Mac 上运行）。
set -euo pipefail
cd "$(dirname "$0")/.."

APP="dist.noindex/MacZip.app"
VOLUME="MacZip"
ASSETS="scripts/dmg"
RESTYLE=0
[[ "${1:-}" == "--restyle" ]] && RESTYLE=1

[[ -x "$APP/Contents/MacOS/MacZip" ]] || { echo "make-dmg: 没找到 $APP，先运行 scripts/build-app.sh" >&2; exit 1; }
VERSION="$(/usr/libexec/PlistBuddy -c 'Print :CFBundleShortVersionString' "$APP/Contents/Info.plist")"
OUT="dist.noindex/MacZip-$VERSION.dmg"

WORK="$(mktemp -d)"
MOUNT=""
cleanup() {
  [[ -n "$MOUNT" ]] && hdiutil detach "$MOUNT" -quiet -force 2>/dev/null || true
  rm -rf "$WORK"
}
trap cleanup EXIT

# 背景图：普通屏和高分屏各一张，合成一个文件
if [[ ! -f "$ASSETS/background.tiff" || "$RESTYLE" == 1 ]]; then
  swift scripts/make-dmg-background.swift "$WORK/bg"
  tiffutil -cathidpicheck "$WORK/bg/background.png" "$WORK/bg/background@2x.png" -out "$ASSETS/background.tiff" 2>/dev/null
fi

# 安装包里的内容
STAGE="$WORK/stage"
mkdir -p "$STAGE/.background"
ditto "$APP" "$STAGE/MacZip.app"
ln -s /Applications "$STAGE/Applications"
cp "$ASSETS/background.tiff" "$STAGE/.background/background.tiff"
cp "$APP/Contents/Resources/AppIcon.icns" "$STAGE/.VolumeIcon.icns"
if [[ "$RESTYLE" == 0 && -f "$ASSETS/DS_Store" ]]; then
  cp "$ASSETS/DS_Store" "$STAGE/.DS_Store"
fi

# 先做一个可写的镜像，摆好以后再压缩成只读的
RW="$WORK/rw.dmg"
hdiutil create -quiet -volname "$VOLUME" -srcfolder "$STAGE" -fs HFS+ -format UDRW -ov "$RW"
MOUNT="$(hdiutil attach "$RW" -nobrowse -noautoopen -readwrite | awk -F'\t' '/\/Volumes\//{print $NF}' | tail -1)"
[[ -d "$MOUNT" ]] || { echo "make-dmg: 挂载失败" >&2; exit 1; }

# 让卷用应用的图标
SetFile -a C "$MOUNT" 2>/dev/null || true

if [[ "$RESTYLE" == 1 ]]; then
  # 这里要让访达看到这个卷，所以重新挂一次（不带 -nobrowse）
  hdiutil detach "$MOUNT" -quiet
  MOUNT="$(hdiutil attach "$RW" -noautoopen -readwrite | awk -F'\t' '/\/Volumes\//{print $NF}' | tail -1)"
  DISK="$(basename "$MOUNT")"
  osascript <<APPLESCRIPT
with timeout of 60 seconds
  tell application "Finder"
    tell disk "$DISK"
      open
      set current view of container window to icon view
      set toolbar visible of container window to false
      set statusbar visible of container window to false
      set pathbar visible of container window to false
      set the bounds of container window to {200, 140, 840, 568}
      set opts to the icon view options of container window
      set arrangement of opts to not arranged
      set icon size of opts to 128
      set text size of opts to 13
      set background picture of opts to file ".background:background.tiff"
      set position of item "MacZip.app" of container window to {170, 190}
      set position of item "Applications" of container window to {470, 190}
      update without registering applications
      delay 2
      close
      -- 访达有时不记窗口大小，关掉重开再设一次才会写进 .DS_Store
      open
      delay 1
      set the bounds of container window to {200, 140, 840, 568}
      delay 2
      close
    end tell
  end tell
end timeout
APPLESCRIPT
  sync; sleep 2
  cp "$MOUNT/.DS_Store" "$ASSETS/DS_Store"
  echo "make-dmg: 已更新 $ASSETS/DS_Store"
fi

chmod -Rf go-w "$MOUNT" 2>/dev/null || true
sync
hdiutil detach "$MOUNT" -quiet
MOUNT=""

rm -f "$OUT"
hdiutil convert "$RW" -quiet -format UDZO -imagekey zlib-level=9 -o "$OUT"
codesign --force --sign - "$OUT"
echo "make-dmg: 完成 → $OUT（$(du -h "$OUT" | cut -f1 | tr -d ' ')）"

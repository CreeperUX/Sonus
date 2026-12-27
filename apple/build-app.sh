#!/bin/sh
# 开发用 .app；开发者 ID 签名与公证留给发布流程。
set -eu
root=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
config=${1:-debug}
case "$config" in debug|release) ;; *) printf '用法：sh apple/build-app.sh [debug|release]\n' >&2; exit 2 ;; esac
swift build --package-path "$root" -c "$config" --product SonusMac
bin=$(swift build --package-path "$root" -c "$config" --show-bin-path)
app="$root/.build/$config-app/Sonus.app"
icons="$root/.build/Sonus.iconset"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources" "$icons"
for size in 16 32 128 256; do cp "$root/../assets/icon-$size.png" "$icons/icon_${size}x${size}.png"; done
for size in 16 32 128; do cp "$root/../assets/icon-$((size * 2)).png" "$icons/icon_${size}x${size}@2x.png"; done
iconutil -c icns "$icons" -o "$app/Contents/Resources/Sonus.icns"
cp "$root/Info.plist" "$app/Contents/Info.plist"
mkdir -p "$app/Contents/Resources/Fonts"
cp "$root/../src/Sonus/Assets/Fonts/ChakraPetch-SemiBold.ttf" "$root/../src/Sonus/Assets/Fonts/OFL-Chakra-Petch.txt" "$app/Contents/Resources/Fonts/"
cp "$bin/SonusMac" "$app/Contents/MacOS/SonusMac"
sh "$root/tools/stamp-sdk.sh" "$app/Contents/MacOS/SonusMac"
codesign --force --sign - "$app"
printf '%s\n' "$app"

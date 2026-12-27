#!/bin/sh
# 给 build-app.sh 和 package-update.sh 用，在签名之前：让程序里记的 SDK 版本等于编译时用的那个。
# 用法：sh apple/tools/stamp-sdk.sh 可执行文件
# 只装了命令行工具、没有 Xcode 时，swift build 把它记成最低系统版本（14.0），macOS 就按旧程序对待，控件全是旧外观。
# 用 Xcode 构建时记得对，这里什么也不改。
set -eu
file=$1
recorded() { xcrun vtool -show-build "$file" | awk -v key="$1" '$1 == key { print $2; exit }'; }
sdk=$(xcrun --show-sdk-version)
[ "$(recorded sdk)" != "$sdk" ] || exit 0
xcrun vtool -set-build-version macos "$(recorded minos)" "$sdk" -replace -output "$file" "$file"
[ "$(recorded sdk)" = "$sdk" ] || { printf 'SDK 版本没有写对：%s，应为 %s\n' "$(recorded sdk)" "$sdk" >&2; exit 1; }

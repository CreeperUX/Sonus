#!/bin/sh
# See apple/docs/updates.md for prerequisites and the separate Apple notarization step.
set -eu
export LC_ALL=C
umask 022
fail() { printf '%s\n' "$*" >&2; exit 1; }
usage() { fail '用法：package-update.sh prepare arm64|x86_64 新输出目录；package-update.sh finish 已公证的准备包.pkg 新输出目录'; }
[ "$#" -eq 3 ] || usage
mode=$1
input=$2
out=$3
root=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
case "$out" in /*) ;; *) out="$PWD/$out" ;; esac
[ ! -e "$out" ] && [ ! -L "$out" ] || fail '输出目录须为新目录。'
: "${SONUS_TEAM_ID:?需要正式签名的 SONUS_TEAM_ID}"
case "$SONUS_TEAM_ID" in *[!A-Z0-9]*) fail 'Team ID 格式无效。' ;; esac
[ "${#SONUS_TEAM_ID}" -eq 10 ] || fail 'Team ID 必须为 10 位。'
id=com.creeperux.sonus.mac
version=$(/usr/bin/plutil -extract CFBundleShortVersionString raw -o - "$root/Info.plist")
build=$(/usr/bin/plutil -extract CFBundleVersion raw -o - "$root/Info.plist")
printf '%s\n' "$version" | /usr/bin/grep -Eq '^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)$' || fail '版本号须为 X.Y.Z。'
printf '%s\n' "$build" | /usr/bin/grep -Eq '^[1-9][0-9]*$' || fail '构建号须为正整数。'
[ "$(/usr/bin/plutil -extract CFBundleIdentifier raw -o - "$root/Info.plist")" = "$id" ] || fail '应用标识不符。'
work=$(/usr/bin/mktemp -d "${TMPDIR:-/tmp}/sonus-package.XXXXXXXX")
trap '/bin/rm -rf "$work"' EXIT
trap 'exit 1' HUP INT TERM
check_installer() {
    /usr/sbin/pkgutil --check-signature "$1" > "$work/signature"
    /usr/bin/grep -Eq "^[[:space:]]*1\. Developer ID Installer: .+ \($SONUS_TEAM_ID\)$" "$work/signature" || fail 'PKG 未使用指定团队的 Developer ID Installer 签名。'
}
case "$mode" in
prepare)
    arch=$input
    case "$arch" in arm64|x86_64) ;; *) usage ;; esac
    : "${SONUS_APPLICATION_IDENTITY:?需要 Developer ID Application 签名身份}"
    : "${SONUS_INSTALLER_IDENTITY:?需要 Developer ID Installer 签名身份}"
    case "$SONUS_APPLICATION_IDENTITY" in "Developer ID Application: "*" ($SONUS_TEAM_ID)") ;; *) fail 'Application 签名身份与 Team ID 不符。' ;; esac
    case "$SONUS_INSTALLER_IDENTITY" in "Developer ID Installer: "*" ($SONUS_TEAM_ID)") ;; *) fail 'Installer 签名身份与 Team ID 不符。' ;; esac
    # Use a clean staging root and scratch directory for each architecture.
    swift build --package-path "$root" --scratch-path "$work/build" -c release --arch "$arch" --product SonusMac
    bin=$(swift build --package-path "$root" --scratch-path "$work/build" -c release --arch "$arch" --show-bin-path)
    app="$work/root/Sonus.app"
    icons="$work/Sonus.iconset"
    mkdir -p "$app/Contents/Resources" "$app/Contents/MacOS" "$icons"
    cp "$root/Info.plist" "$app/Contents/Info.plist"
    mkdir -p "$app/Contents/Resources/Fonts"
    cp "$root/../src/Sonus/Assets/Fonts/ChakraPetch-SemiBold.ttf" "$root/../src/Sonus/Assets/Fonts/OFL-Chakra-Petch.txt" "$app/Contents/Resources/Fonts/"
    cp "$bin/SonusMac" "$app/Contents/MacOS/SonusMac"
    sh "$root/tools/stamp-sdk.sh" "$app/Contents/MacOS/SonusMac"
    [ "$(/usr/bin/lipo -archs "$app/Contents/MacOS/SonusMac")" = "$arch" ] || fail '实际构建架构不符。'
    for size in 16 32 128 256; do cp "$root/../assets/icon-$size.png" "$icons/icon_${size}x${size}.png"; done
    for size in 16 32 128; do cp "$root/../assets/icon-$((size * 2)).png" "$icons/icon_${size}x${size}@2x.png"; done
    /usr/bin/iconutil -c icns "$icons" -o "$app/Contents/Resources/Sonus.icns"
    /usr/bin/codesign --force --options runtime --timestamp --sign "$SONUS_APPLICATION_IDENTITY" "$app"
    requirement="anchor apple generic and identifier \"$id\" and certificate 1[field.1.2.840.113635.100.6.2.6] exists and certificate leaf[field.1.2.840.113635.100.6.1.13] exists and certificate leaf[subject.OU] = \"$SONUS_TEAM_ID\""
    /usr/bin/codesign --verify --deep --strict --all-architectures "-R=$requirement" "$app"
    name="Sonus-macOS-$version-$arch.pkg"
    /usr/bin/pkgbuild --analyze --root "$work/root" "$work/components.plist"
    /usr/bin/plutil -replace 0.BundleIsRelocatable -bool NO "$work/components.plist"
    /usr/bin/plutil -replace 0.BundleHasStrictIdentifier -bool YES "$work/components.plist"
    /usr/bin/plutil -replace 0.BundleIsVersionChecked -bool YES "$work/components.plist"
    /usr/bin/plutil -replace 0.BundleOverwriteAction -string upgrade "$work/components.plist"
    /usr/bin/pkgbuild --root "$work/root" --component-plist "$work/components.plist" --install-location /Applications \
        --identifier "$id.pkg" --version "$version" --ownership recommended --timestamp --sign "$SONUS_INSTALLER_IDENTITY" "$work/$name"
    check_installer "$work/$name"
    ;;
finish)
    name=$(basename -- "$input")
    case "$name" in "Sonus-macOS-$version-arm64.pkg"|"Sonus-macOS-$version-x86_64.pkg") ;; *) fail 'PKG 名称与当前版本或目标架构不符。' ;; esac
    cp "$input" "$work/$name"
    check_installer "$work/$name"
    /usr/bin/xcrun stapler staple "$work/$name"
    /usr/bin/xcrun stapler validate "$work/$name"
    /usr/sbin/spctl --assess --type install --ignore-cache --raw "$work/$name" > "$work/assessment" 2>&1 || fail 'Gatekeeper 未批准此 PKG。'
    [ "$(/usr/bin/plutil -extract 'assessment:verdict' raw -o - "$work/assessment")" = true ] || fail 'Gatekeeper 验证失败。'
    [ "$(/usr/bin/plutil -extract 'assessment:authority.assessment:authority:source' raw -o - "$work/assessment")" = 'Notarized Developer ID' ] || fail 'Gatekeeper 未确认公证。'
    check_installer "$work/$name"
    ;;
*) usage ;;
esac
mkdir "$out"
mv "$work/$name" "$out/$name"
if [ "$mode" = finish ]; then /usr/bin/shasum -a 256 "$out/$name"; else printf '待提交 Apple 公证的准备包：%s\n' "$out/$name"; fi

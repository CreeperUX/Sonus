#!/bin/sh
set -eu
root=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
# 独立 CLT 的 Swift Testing 宏不在默认插件目录；完整 Xcode 不需要这个参数。
tools=$(xcode-select -p)
if [ -f "$tools/usr/lib/swift/host/plugins/testing/libTestingMacros.dylib" ]; then
    set -- -Xswiftc -plugin-path -Xswiftc "$tools/usr/lib/swift/host/plugins/testing" "$@"
fi
if [ -z "${SONUS_TEST_NODE:-}" ] && command -v node >/dev/null 2>&1; then
    SONUS_TEST_NODE=$(command -v node); export SONUS_TEST_NODE
fi
exec swift test --package-path "$root" --disable-xctest "$@"

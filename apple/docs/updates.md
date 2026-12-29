# macOS 更新与发布包

启动入口是 `await MacUpdater.shared.checkIfDue()`，设置区嵌入 `MacUpdateSection()`（外层提供“软件更新”标题）。正式安装启动时按 Windows/Android 的约 1 天（23 小时）间隔检查；时钟倒退、上次发现新版本时重新检查，以免沿用已撤回的更新。可在设置关闭“启动时自动检查更新”；手动检查不受此开关或间隔限制。检查只读取版本和说明：不会下载或安装。裸 SwiftPM、开发签名、非正式安装位置和 `--visual-check` 不自动请求 GitHub。带版本号的开发 `.app` 可以手动查看说明，不能从应用内下载安装。

## Release 约定

* 使用 `CreeperUX/Sonus` 的公开 GitHub Releases，不使用登录凭据、音乐服务器、`latest` 或 release 正文中的下载链接。仅识别已发布、非预发布、标签精确为 `macos-vX.Y.Z` 的版本。按三个整数比较，跳过 Windows/Android、当前或更旧版本。说明以纯文本显示。
* 同一 release 可同时附 `Sonus-macOS-X.Y.Z-arm64.pkg` 和 `Sonus-macOS-X.Y.Z-x86_64.pkg`。每种架构只能有一个同名资产。Apple Silicon（包括 Rosetta）选择 arm64，Intel 选择 x86_64。不把 DMG、ZIP、通用二进制、不同架构或测试包作为后备。
* **测试版**（还没有 Developer ID 证书时）：标签 `macos-vX.Y.Z-test.N`，标为预发布，附 `build-app.sh release` 的产物打成的 `Sonus-macOS-X.Y.Z-arm64-test.zip`。它是临时签名、未公证的，要手动安装；任何版本的应用内更新都不会提示或下载它。发布时加 `--prerelease`，不要让它成为 GitHub 的 Latest（那是 Windows 版）：

  ```sh
  sh apple/build-app.sh release
  ditto -c -k --norsrc --keepParent apple/.build/release-app/Sonus.app Sonus-macOS-X.Y.Z-arm64-test.zip
  gh release create macos-vX.Y.Z-test.N Sonus-macOS-X.Y.Z-arm64-test.zip --prerelease --latest=false --notes-file docs/release-notes/macos-vX.Y.Z.md
  ```

  正式版的版本号和构建号都要比测试版高；装着测试版的人要自己下载安装。
* 只用 GitHub 资产 API 的整数 ID、大小和 `digest: sha256:<64 位小写十六进制>`。从官方 API 构造下载 URL，只允许 HTTPS 跳转到 GitHub 的已知资产主机。缺少 digest 即拒绝，不从说明或无签名旁文件补充；包大小上限 512 MiB。

## 客户端的信任边界

1. 信任起点是已经**从可信渠道安装**在 `/Applications/Sonus.app` 的正式版本，不是 GitHub 上的名称或哈希。验证运行中的代码及磁盘上的 bundle：Apple Developer ID Application 证书链、`com.creeperux.sonus.mac`，从有效运行签名读取 Team ID。开发版、被改写/搬移的 app，均不能作为起点。首次安装不是本流程，也不会自动接受团队迁移。
2. 下载到用户独有的临时目录；URLSession 使用磁盘下载任务。比较文件长度，并分块计算整个 PKG 的 SHA-256。然后使用系统 `pkgutil --check-signature` 确认安装包签名及**叶证书**为同一团队的 Developer ID Installer，再用 `spctl --assess --type install --ignore-cache --raw` 要求 Gatekeeper 明确返回批准和 `Notarized Developer ID`。普通 Developer ID、旧规则放行、用户覆盖或无法识别的结果均不接受。
3. 通过外层验证后才用系统 `pkgutil --expand-full` 展开（不运行脚本）。只接受单个不可重定位、没有安装脚本/Distribution 的扁平组件包，组件标识 `com.creeperux.sonus.mac.pkg`，安装位置 `/Applications`。载荷只能是一个没有符号链接的 `Sonus.app`。核对 `PackageInfo`、包内 Info.plist 的标识与版本，包内主程序的 Mach-O 架构，以及 bundle 的 Apple Developer ID Application 签名及 Team ID。发布版本和数字构建号都必须高于已安装版本。
4. 用户点击打开安装器并确认后，重新检查整个包、签名和已安装 app，然后将 PKG **交给 `/System/Library/CoreServices/Installer.app`**。没有 `sudo`、自解压执行、静默安装、自动退出或重启。系统处理授权，打开安装器不代表安装成功。失败清理本次临时包；交接成功后安装器仍需读取的文件留在用户临时目录。

## 构建正式 PKG

需要 macOS、当前工程可用的 Xcode/Swift 工具链、带私钥的 **Developer ID Application** 和 **Developer ID Installer** 两种身份（同一个 Apple Developer Team），以及已由发布者配置的 `notarytool` 钥匙串 profile。发布脚本不申请证书、不保存凭据、不创建 release、不向 GitHub 上传、不修改系统安装。`build-app.sh release` 产生的是 ad-hoc 开发 `.app`，不是正式发布包。若没有签名身份或公证权限，到此停止，使用下文的离线测试；不要去除签名检查。

在可信工作树根目录执行以下步骤。先在 `apple/Info.plist` 设定正式版本和递增的整数 `CFBundleVersion`。保持该工作树和源版本在 `prepare` 和 `finish` 之间不变。示例变量须替换为**已有真实身份**，各个输出目录必须尚不存在。

```sh
export SONUS_TEAM_ID='实际的10位TeamID'
export SONUS_APPLICATION_IDENTITY='Developer ID Application: 实际证书名称 (实际TeamID)'
export SONUS_INSTALLER_IDENTITY='Developer ID Installer: 实际证书名称 (实际TeamID)'
version=$(/usr/bin/plutil -extract CFBundleShortVersionString raw -o - apple/Info.plist)
arch=arm64  # Intel 资产另行使用 x86_64，从 prepare 开始重复全部步骤
name="Sonus-macOS-$version-$arch.pkg"
work=$(mktemp -d)
sh apple/tools/package-update.sh prepare "$arch" "$work/prepared"
```

`prepare` 从干净的临时目录构建指定架构，验证真实 Mach-O 架构，生成图标和 bundle，以 Hardened Runtime 及安全时间戳签 app，然后封装为无脚本、不可重定位的 `/Applications/Sonus.app` PKG 并签安装包。获取安全时间戳需要访问 Apple；**此时不能发布**。签名时间戳、签名和公证票据意味着输出不是跨运行逐字节相同的构建。

由有权发布的人员另行执行以下 **Apple 公证** 步骤（会把准备包提交给 Apple，并非发布到 GitHub）。最外层 PKG 的公证扫描同时覆盖包内签名的 app。必须看到 `status: Accepted`，拒绝或超时请检查公证日志，不要进入下一步。

```sh
xcrun notarytool submit "$work/prepared/$name" --keychain-profile '已有的公证Profile' --wait
sh apple/tools/package-update.sh finish "$work/prepared/$name" "$work/final"
```

`finish` 在副本上获取、附加并验证 Apple 的票据，再检查系统公证评估和安装包签名。须使用它输出的 **最终** PKG 和 SHA-256（附票之后哈希会变化）。未来经授权发布时，release tag、资产名、版本、架构须与上文完全一致；核对 GitHub 产生的资产 digest 与本地最终 SHA-256 一致。脚本本身不进行发布。

## 离线验证

```sh
sh apple/test.sh --filter MacUpdateTests
sh -n apple/tools/package-update.sh
```

测试使用注入的 feed、下载、验证、时钟、独立偏好域和 Installer 交接函数；不会请求 GitHub、提交 Apple 公证、打开 Installer 或写入 `/Applications`。测试同时覆盖真实 SHA-256 文件校验、PKG 元数据/包内版本/架构、拒绝错误团队或非公证结果、确认前不交接、确认前文件被替换即拒绝。模拟成功只验证状态机和接口，不是对任何正式签名/公证产物的证明。具备真实凭据后，还应在可还原、已安装旧正式版本的测试 Mac 上对每种支持架构做一次完整升级验收。

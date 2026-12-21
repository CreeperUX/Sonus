# Sonus · macOS 开发版

SwiftUI 原生 Mac 客户端，最低 macOS 14。`SonusMac` 负责窗口和桌面交互，`SonusCore` 是同时声明 macOS 14 / iOS 17 的库；目前没有 iOS App。将来 iOS target 只需依赖库产品，不引入 Mac 界面，再接入移动端导航、音频会话和后台策略。

## 构建与运行

在仓库根目录，用带 macOS SDK 的 Apple Swift 工具链构建。运行测试需要 Swift 6 或更新版本。

```bash
sh apple/build-app.sh release
```

```bash
open apple/.build/release-app/Sonus.app
```

产物针对当前机器的架构，使用本机临时签名，未公证，不是正式分发包。用 Xcode 开发时可以直接打开 `apple/Package.swift`，选择 `SonusMac`，目的地选「我的 Mac」。

支持用户名/密码（含应用专用密码），也可在支持设备授权的服务器上选择「在浏览器中登录」并核对短码。建议使用 HTTPS；本地演示填完整地址 `http://127.0.0.1:4533`。钥匙串保存 token 与 salt 或服务器签发的设备密钥，不保存密码。安装了 Node 后，可在仓库根目录独立启动演示服务，账号和密码均为 `demo`：

```bash
node tools/demo-server/demo-server.mjs
```

## 已对齐的行为

- **桌面布局：** 顶栏首页与全局搜索，左侧可筛选、搜索和排序的音乐库，中间页面，右侧播放/队列/设备面板，底部播放栏。窗口宽度低于 1100 点时默认收起右栏，低于 860 点时左栏变为封面列；窄窗仍可打开队列和设备。支持深色、浅色和跟随系统。
- **浏览与编辑：** 首页快捷入口与六组曲库推荐（根据真实数据展示）；搜索歌曲、艺人、专辑和歌单；支持收藏、歌单新建/改名/加歌/移除/删除以及按来源位置删除重复曲目。`⌘F` / `⌘K` 搜索，`⌘[` / `⌘]` 后退/前进，`⌘R` 刷新。离开窗口超过一分钟后返回会刷新曲库与收藏。
- **播放面板：** 播放顺序、播完停止、下一首优先、队列跳转和移除；优先读取同步歌词，点行定位，无时间戳则显示普通文本。设备栏显示出声设备、上次设备，支持设备音量与静音。Mac 系统媒体键和控制中心接入同一套播放操作，设置页可选择本机输出设备，不修改系统全局默认值。
- **队列重排：** 拖动行左侧手柄，可在手动/上下文组内或跨组调整；也可从菜单上移、下移、移至首尾。重复歌曲按条目而非歌曲标识处理。本机排序随后存档，Connect v2 只在服务器确认并广播后更新画面。
- **播放和计数：** 使用 AVQueuePlayer 提前准备下一首，正常结束时直接接管同一 AVPlayerItem，不重新打开或倒带；换设备、手动切歌、改队列和播完停止会撤销不再适用的预载。出声设备负责上报正在播放与计数（实际播放一半或四分钟，取较早者）。
- **音质与响度：** 可为 Wi-Fi/非计费网络与移动/计费网络分别选择自动、普通、高、极高、无损，或始终请求原文件。自动模式在持续缓冲时为下一首降档，连续两首顺畅后逐级恢复，手选档位不自动变化。能力按 `sonusRenditions` v1 协商；不支持的服务器仍能使用，解码失败时有一次 MP3 兼容重试。音量均衡按歌曲或专辑、使用 EBU R128 和真峰值，缺失时回退 ReplayGain。增益在每首独立的 PCM 处理级应用，不改用户/设备音量。[协议](../docs/protocol/renditions.md)
- **私有 R2 镜像（0.2.1）：** 封面和流媒体请求可主动使用镜像。只有服务器返回受限的 R2 签名重定向才会离开原站；HEAD 与 GET 分开请求、签名不复用。镜像流断开后先在同一时间点、同一档位回源，再按原规则处理解码失败。播放账号和曲库权限仍由 NAS 管理。[分阶段上线手册](../docs/r2-rollout.md)
- **软件更新：** 正式签名并安装在 `/Applications/Sonus.app` 的版本启动后按日检查，发现新版本会提示。可手动读发布说明，确认下载和交给 macOS 安装器；开发签名不能进入下载安装流程。[发布与验证说明](docs/updates.md)
- **Connect v2：** 读服务器的会话、队列和设备列表，播放、暂停、拖动、切歌、加队列都作用于当前出声设备。只有在设备列表切换时才交接音频；被接手的一端释放播放器。设备编号跨启动保持不变。
- **无 v2：** 本机队列，手动加入优先；正常顺序下，播放超过三秒的「上一首」回到本曲开头。用 `getPlayQueue` / `savePlayQueue` 恢复曲目与进度，恢复后先暂停，不自动出声。没有实现 Connect v1 遥控。

**0.2.0 的验收边界：** 音频测试使用真正的 WAV、FLAC、Ogg/Opus 与 MP3。验证了队列自然交接、解码后的首尾 PCM、增益、强 ETag 变化时不混拼以及实时转码的 `timeOffset`。这不是扬声器/DAC 回环录音，不能保证每种设备和编码组合都逐采样无缝。对不可寻址的流，每个播放项用单次 GET 和匿名临时文件供解码器重复读取（上限 512 MiB）；服务端不报长度且解码器需要长度时，启动可能等待该次转码完成。本轮没有 Windows/Android 真机互操作、蓝牙热切换或 iOS 构建实测。正式签名/公证后的安装升级需在持有发布凭据的环境另验，当前开发包不是正式更新包。

[1440 点宽窗：Web 与 Mac 并排](docs/parity-wide.jpg) · [820 点窄窗：Web 与 Mac 并排](docs/parity-narrow.jpg) · [Mac 遥控 Web 播放实拍](docs/web-handoff.jpg)。这些是同一演示曲库的真实截图；窄窗时 Mac 有意采用 Windows/Android 的断点，而不是复制 Web 的挤压布局。

## 验证

```bash
sh apple/test.sh
```

脚本自动寻找 `node`；也可以将 `SONUS_TEST_NODE` 指向 Node 的绝对路径。没有 Node 时会跳过演示服务集成测试；协议和队列单测仍运行。集成测试只启动临时的回环服务器，使用独立设备编号、静音的 AVPlayer，不读写个人钥匙串。覆盖分页曲库、两台设备真实播放/交接/暂停/加队列，以及不支持 v2 时的队列恢复和上一首。跨端行为基准见 [Connect 协议](../docs/protocol/connect.md) 和 [Windows 队列](../src/Sonus.Core/PlayQueue.cs)。

### 复现界面对照与 Web → Mac 交接

运行本地演示服务并构建 debug 版。在仓库根目录执行以下命令；`CHROMIUM` 指向本机 Chromium、Chrome 或 Edge 的可执行文件，`OUT` 指向一个新的输出目录。脚本使用临时浏览器配置和回环地址，不读写个人浏览器数据或钥匙串。不要指向自己的正式服务器。

```bash
swift build --package-path apple --product SonusMac
```

```bash
node apple/tools/capture-web.mjs "$CHROMIUM" 4533 "$OUT" "$(swift build --package-path apple --show-bin-path)/SonusMac"
```

在上述命令最后加 `--mirror-failure`，可用隔离浏览器的网络拦截模拟跨源 302 后对象存储返回 403。测试检查封面能从原站解码、歌曲继续播放且能转给 Mac；不访问真实 R2。

脚本截取两种宽度的 Web 首页，点击演示专辑播放，等待 HTML 音频时间开始推进；Mac 从演示账号读取远程会话、截取状态条、跳到 16 秒并接手。脚本检查 Mac 进度继续前进且 Web 的音频元素都已暂停。单独截取 Mac 首页可使用以下命令（输出文件不能已经存在）：

```bash
SONUS_DEMO_PORT=4533 SONUS_CAPTURE_WIDTH=1440 SONUS_CAPTURE_HEIGHT=860 SONUS_CAPTURE_PNG="$OUT/mac-wide.png" "$(swift build --package-path apple --show-bin-path)/SonusMac" --visual-check -SonusTheme dark
```

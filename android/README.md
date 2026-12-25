# Sonus 安卓版

Sonus 的安卓客户端：连接你自己的 Sonus 服务器（或别的支持 Subsonic API 的服务器），浏览音乐库，后台播放。该怎样做以[标准体验](../docs/experience/README.md)为准，做到了哪些见[对照表](../docs/experience/parity.md)；尺寸、动画和大部分界面移植自 Windows 版（`src/Sonus`、`src/Sonus.Core`）。

- **最低系统**：Android 13（API 33）。编译目标为 Android 17（API 37.2）。
- **设备**：手机和平板各有一套布局。
  - 手机：底部三个标签（首页、搜索、音乐库），迷你播放条，全屏播放器（封面、歌词、队列）。
  - 平板：和 Windows 窗口相同的布局：顶栏，左侧音乐库，中间页面，右侧"正在播放"面板，底部播放栏。
  - 窄平板（600–859 dp）：音乐库收成一列封面。宽度不到 1100 dp 时放不下右侧面板，顶栏的"右侧面板"和播放栏的"播放队列"把它叫到页面上面来；点旁边或返回就关上。
- **界面语言**：简体中文。代码注释为英文。

## 功能

| 部分 | 内容 |
|---|---|
| 登录 | 两种方式，和 Windows 版相同。<br>① 用户名和密码：只保存服务器给的登录凭证（md5 token 和 salt），**不保存密码**。<br>② 在浏览器中登录（`sonusDeviceLogin`）：服务器发给这台设备一个专用 API 密钥；退出登录时把密钥交还服务器。<br>两种凭证都用 **Android Keystore** 里的 AES-256-GCM 密钥加密保存，并且不进入系统备份。<br>填写互联网上的 `http://` 地址时会给出提醒。<br>服务器地址会跳转时（例如 `http://` 被 301 跳到 `https://`），App 改用跳转后的地址；POST 请求遇到跳转会原样重发，不会被改成 GET。只跟随同一主机上的跳转（可以从 `http://` 升到 `https://`）：跳到别的主机或从 `https://` 降到 `http://` 时，App 既不跟过去，也不改用那个地址，并给出提示。 |
| 音乐库 | 用 `search3`（空查询，每页 500 首，三页并发）同步整个音乐库，用 `getAlbumList2` 读专辑，再读歌单。<br>页面：首页（问候语、快捷入口、六个推荐栏）、音乐库（筛选、搜索、四种排序）、专辑、艺人（热门歌曲、唱片、简介、同流派艺人）、歌单、流派、搜索（最佳结果；歌曲、艺人、专辑、歌单）、设置。<br>歌单照服务器上的样子显示，同一首歌有两次就列两次；自己的能改名、删除、加歌、移除（可以撤销）和调整顺序，已经在里面的歌要点"仍要添加"才再加一次。智能歌单写明是"智能歌单"，它的规则在服务器的网页上改。<br>回到前台、离上次超过 1 分钟时读一次歌单和歌曲数。服务器会说"喜欢和播放记录变了"时（Connect 的 `marks`），别的设备上点的喜欢和新的播放马上看得到，不用重读音乐库。 |
| 播放 | 播放队列（`core` 的 `PlayQueue`）和服务器的会话队列规则完全一样：手动加入的歌优先，同一首歌在列表里出现两次也分得清；七种播放顺序（按顺序、列表循环、单曲循环、随机按歌曲／专辑／文件夹、每次随便抽一首）和"播完当前歌曲后停止"。队列里的歌可以拖动换位置，两段之间也行；长按一首歌、一张卡片或一行打开菜单。<br>"上一首"按钮和媒体键在歌曲播放超过 3 秒时回到本曲开头；手机全屏封面、迷你播放条与平板右侧面板大封面支持左右滑动跟手切歌（右滑直接切到上一首，无论本机或 Connect 远程模式）。<br>Media3 ExoPlayer 运行在 `MediaSessionService` 里，提供后台播放、通知栏和锁屏控件，以及耳机、蓝牙和车机按键；这些按键也走同一个队列逻辑。下一首会提前加载，实现无缝衔接。<br>放不了的歌跳过，连续 5 首就停。连不上服务器或者声音输出出错不算放不了：停在原位，播放键变成"重试"。 |
| 声音 | 服务器有播放库（`sonusRenditions`）时按设置选音质：自动（默认）、普通、高、极高、无损，Wi-Fi 和移动网络各选一个；"自动"在缓冲慢时从下一首起降档，顺畅后升回来。<br>音量均衡（关、安静 −18、正常 −14、大声 −11 LUFS）用服务器测的响度，按专辑或按歌曲，放大时不超过峰值；关着时用文件里的回放增益，只减不加。<br>手机解不了的格式（DSD、APE、WMA 等）由服务器转码。"始终用原文件"在高级设置里。规范见 `docs/protocol/renditions.md`。 |
| 封面 | 按屏幕实际像素向上取整到 64、128、256、512 或 1024 来请求，和 Windows 版相同；系统媒体控件用 512。<br>封面在内存缓存 64 MB，在磁盘缓存 256 MB。 |
| 歌词 | 优先使用 OpenSubsonic 的同步歌词，`offset` 为正数时歌词提前显示；没有时退回 `getLyrics`，按 LRC 解析。<br>当前行高亮并保持在上面三分之一处，点一行可以跳到那里；自己滚动之后停 5 秒再跟。连不上服务器时说"歌词载入失败"，不说没有歌词。 |
| 播放记录 | 歌曲真正开始播放时发送"正在播放"。**真的听了**一半或 4 分钟（取较短的）才算播放一次，拖过去的不算。服务器会算时（Connect 的 `counts`），App 只报每次播放响了多久，由服务器来算；不会算或没有 Connect 时，App 按同样的规则自己算（`core` 的 `Heard`）。 |
| 更新 | 和 Windows 版一样从 GitHub 上 Sonus 公开仓库的发布版更新，不用登录：启动后每天检查一次（有新版本时设置按钮上有个点，并提示一次），也可以在 设置 › 更新 里检查。安装时下载 APK，按 GitHub 记录的 SHA-256 校验，再确认它是这个 App（包名）、比已安装的新（versionCode）、签名和已安装的相同，然后交给系统安装：第一次需要允许 Sonus"安装未知应用"，系统还会请你确认。见下面的"更新和发布"。 |
| 接着听 | 没有 Connect 时用 `savePlayQueue` 保存队列：改动后 1.5 秒保存，暂停或换歌时立即保存，播放中每 30 秒保存一次。<br>启动时取回上次（或另一台设备）的队列，暂停在原来的位置，并提示"接着上次听"。 |

## 多设备同步（Sonus Connect v2）

服务器支持 Connect v2 时（`getOpenSubsonicExtensions` 里 `sonusConnect` 的版本包含 2），App 自动启用，规范见 `docs/protocol/connect.md`：

- **一个账号只有一个播放会话**，只有一台设备出声（"出声设备"）。所有设备都显示正在哪台设备上放什么，进度实时走。
- **命令都发给服务器**：在手机上点歌、加队列、切歌、拖进度、换播放顺序，都作用于出声设备。手机自己只在当前是出声设备时才出声，并把实际播放情况报告给服务器。
- **连接到设备**（和 Spotify、Windows 版右栏的设备面板一样）：手机在全屏播放器底部，平板在播放栏右侧，也可以点下面说的色条打开。正在出声的设备在最上面的卡片里，带它的音量条；其他设备各占一行，点一行就把播放切过去，原来的设备停下变成遥控器；行尾的喇叭按钮展开那台设备的音量条。
- **提示**：别的设备出声时，手机迷你播放条下面、平板播放栏下面出现一条强调色的色条"正在「书房电脑」上播放"（点它打开设备列表），全屏播放器和右侧面板也显示这句；都停下时显示"上次在「…」播放"。
- **掉线**：正在出声的手机不停，放完当前这首和已经载入的下一首；本机的播放、暂停、拖动照常。连上以后先告诉服务器这段时间放完了哪首、现在在哪里，不会把放完的歌再放一遍；这期间在手机上按过播放、暂停或拖动的，以手机上最后按的为准（只拖动过的，只告诉服务器位置；会话已经到了别的歌，就不说了）；没按过、而别的设备播放、暂停或拖动过的，照它的来（只是加了歌、换了顺序，不算）；别的设备真的在播放时，手机停下。发出去的话没有回应，10 秒里别的也什么都没来（慢的网按上一次回应用的时间的两倍等，最多 30 秒），就当连接已经断了，马上重连。没有回应的命令，3 秒内重新连上、会话还是按下时的样子，就再发一次；会话变了就不发：看得出已经做到的不说，看不出的提示"服务器没有回应。"；切歌其实已经做到、只是会话因为手机掉线停下了，而本机的旧歌还在响，就接着放那首；本机的暂停、拖动当场就做，播放最多等 3 秒，就自己先放，连上再告诉服务器；拔掉耳机、声音被别的应用拿走，和按下暂停一样算。切歌还没有回应就拖动的，等知道放的是哪首再发，已经换了歌就不发；后面按的不用等它。要等连接的命令最多等 3 秒，按按下的先后发出去，等不到就提示"正在重新连接服务器，稍后再试。"。连不上服务器或声音输出出错、音乐自己停在原位时，之前按的播放和切歌到此为止：连上以后没有人再按，就不会自己响起来；拖动过的位置仍然算数。这时在后台又连不上，10 分钟后不再重试，打开应用再连。
- **按下的算数**：播放和暂停在本机立刻生效；服务器还不知道的时候，路上先到的旧会话不会把它改回来。
- **后台久停之后**：暂停着在后台超过 1 分钟，App 就断开连接，会话不再归这台手机。这时在耳机或通知上按播放，先连接再播放；3 秒还连不上，手机自己先放起来。连上以后，听着的接着放：会话接到手机上，从正在放的地方继续，不管上次是哪台设备在放，也不管别的设备是不是把它暂停着；会话这期间换了歌，就放现在这首；只有别的设备真的在播放，手机才停下。连上之前按的下一首、另选的专辑，等会话接回来再办，从头放起；播放和暂停以最后按的为准。
- **放不了的歌**：跳到下一首，并提示"无法播放“歌名”，已跳到下一首。"；连续 5 首都放不了时停下。预先载入的下一首出错，不会算到正在播放的这首头上：这首照常放完，轮到那首时再报它。连不上服务器时停在原位，会话里是"已暂停"；在任何一台设备上按播放就再试一次。
- **旧服务器照常能用**：服务器在 `welcome` 的 `can` 里说会什么（排专辑和文件夹、从第几首开始、算播放次数、喜欢变了会说），没说的 App 自己做。
- **打开正在播放的专辑或歌单**时，页面直接定位到正在播放的那首（在视野中间）。

你在设计时选定的三项：

| 项目 | 做法 |
|---|---|
| 音量 | 这台手机的音量就是系统媒体音量：别的设备调手机音量，等于调手机的媒体音量；手机上按音量键，别的设备也看得到变化。 |
| 后台连接 | App 在前台时保持连接。退到后台后，只要会话还在某台设备上播放（手机自己在放，或者锁屏上有遥控控件）就保持连接；会话停下一分钟后断开，回到 App 立刻重连。 |
| 遥控通知 | 别的设备在放歌时，手机的通知栏和锁屏显示那台设备的歌和进度，暂停、上一首、下一首、拖进度都发给那台设备。这时手机的音量键调的是那台设备的音量，系统音量面板显示为「Sonus」的远程音量，共 15 档。 |

代码位置：

- `core/.../connect/`：协议客户端 `SessionClient`（OkHttp WebSocket），会话、队列、设备的数据结构，以及 `Follow`：播放器该怎样跟着会话走（不含播放器，所以能单独测）。
- `core` 的 `Heard`（每次播放响了多久）和 `MarksWatch`（什么时候问服务器哪些喜欢和播放记录变了）。
- `app/.../session/SessionLink.kt`：连接、命令、报告、音量和后台策略，对应 Windows 版的 `SessionService`。
- `LocalPlayback`：照 `Follow` 说的跟随会话，并报告实际发生的事。
- `QueuePlayer`：系统媒体控件的遥控模式。

服务器不支持 v2 时，App 照旧本机播放，并用 `savePlayQueue` 实现"接着上次听"。

## 目录

```
android/
  core/   纯 Kotlin：SubsonicClient、LibraryBuilder、PlayQueue、Heard、Menus、LyricsParser、Quality、DeviceLogin、Formats、
          HomeShelves、Updates 等（测试在电脑的 JVM 上运行，其中一组连接仓库里的演示服务器）
  app/    安卓 App：data（Keystore 加密保存登录、设置）、session（音乐库会话）、playback（Media3）、update（应用内更新）、
          ui（Compose 界面）
  tools/  kit-icons.mjs（从 Windows 版生成图标）、test-device.ps1（一键运行设备测试）、
          server-library.mjs（在本机搭一个带长歌测试曲库的 Sonus 服务器，给设备测试用）
```

## 开发环境（这台 Windows 11 ARM64 电脑）

全部装在用户文件夹，不需要管理员权限。

| 组件 | 位置 | 说明 |
|---|---|---|
| JDK 21 | `%LOCALAPPDATA%\Programs\jdk\jdk-21.0.13.1+2` | 微软 OpenJDK，ARM64 原生 |
| Android SDK | `%LOCALAPPDATA%\Android\Sdk` | 命令行工具、platform-tools、`platforms/android-37.2`、`build-tools/37.0.0` |
| 模拟器 | `%LOCALAPPDATA%\Android\Sdk\emulators\latest` | Google 官方 **预览版**（dev 渠道）ARM64 原生模拟器，需要 Windows 的"虚拟机监控程序平台"（WHPX，这台电脑已开启） |
| 系统镜像 | `system-images/android-37.0/default/arm64-v8a` | Android 17，AOSP 版（无 Google Play） |
| 虚拟设备 | `%USERPROFILE%\.android\avd\sonus-phone`、`sonus-tablet` | 手机 1080×2400、平板 2560×1600。配置文件是手写的：avdmanager 不认预览版模拟器 |

`android/local.properties`（不提交）写明 SDK 位置：

```
sdk.dir=C:/Users/<你>/AppData/Local/Android/Sdk
```

每个 PowerShell 窗口先设置一次环境变量：

```powershell
$env:JAVA_HOME = "$env:LOCALAPPDATA\Programs\jdk\jdk-21.0.13.1+2"; $env:ANDROID_HOME = "$env:LOCALAPPDATA\Android\Sdk"
```

## 构建

从 0.6.1 开始对外发布 `release`，应用名称 **Sonus**，包名 `com.creeperux.sonus`。CI 只构建和检查未签名 APK，发布者在自己的电脑上用独立的长期密钥签名。**0.7.0 换了签名密钥**，装了 0.6.1 的手机要先卸载再安装；此后的版本都用新密钥，可以直接更新。正式标签为 `android-vX.Y.Z`，附件为 `Sonus-Android-X.Y.Z.apk`，不勾选预发布。旧测试包不能原地更新为正式包，需单独安装并重新登录。服务器数据不受影响。

下列 `preview` 流程只用于维护历史测试渠道，**不用于正式发布**。在原测试版签名电脑上先配置 JDK、Android SDK 和 Node.js，再在仓库根目录执行：

```bash
node android/tools/prepare-preview.mjs
```

脚本构建 `preview`，用 SDK 的 `apksigner` 比对 0.6.0 测试版公开证书指纹，再核对包名、版本、不可调试标记。通过后只将 APK 复制到 `android/dist/` 并显示 SHA-256；不会发布，也不会上传签名文件。可传入已有 APK 的路径跳过构建。CI 生成的临时签名不能用于覆盖安装。

只做普通构建时，在 `android` 目录里：

```powershell
.\gradlew.bat :app:assemblePreview
```

**发出去的测试版**用 `preview` 构建：APK 在 `app\build\outputs\apk\preview\app-preview.apk`。

- 它和正式版的构建方式一样：R8 压缩优化、不可调试、带基线配置（`app/src/main/baseline-prof.txt`，加上各个库自带的配置），约 5 MB。
- 它用调试密钥签名，包名是 `com.creeperux.sonus.debug`，名字是"Sonus 测试版"，所以能覆盖安装已有的测试版，也可以和正式版同时安装，数据互不相干。
- Compose 在可调试的构建里明显更慢，所以不要把 `assembleDebug` 的 APK 发给人试用。

```powershell
.\gradlew.bat :app:assembleDebug
```

调试构建（`app\build\outputs\apk\debug\app-debug.apk`）包名和名字同上，给设备测试和调试用。

```powershell
.\gradlew.bat :app:assembleRelease
```

正式构建经过 R8 压缩，输出 `app/build/outputs/apk/release/app-release-unsigned.apk`。正式密钥不放入 Gradle、仓库或 CI，密码从文件读，不写在命令里：

```powershell
apksigner sign --ks <密钥.p12> --ks-pass file:<密码文件> --v4-signing-enabled false --out Sonus-Android-X.Y.Z.apk app-release-unsigned.apk
apksigner verify --verbose --print-certs Sonus-Android-X.Y.Z.apk
```

签名后核对证书的 SHA-256，从 0.7.0 起必须是下面这个，否则装了旧版的手机无法更新；再用 `aapt dump badging` 核对包名、版本、应用名及非调试状态。

`a2214d063e0c264233c6f6569d8aa3b9e7fa7161ff9bbd9a60b17401ae5bed74`

## 运行（模拟器 + 演示服务器）

1. 启动演示服务器（仓库根目录）：

```powershell
node tools\demo-server\demo-server.mjs 4633
```

2. 启动模拟器（无窗口、静音，不打扰你）。想看画面就去掉 `-no-window`：

```powershell
& "$env:ANDROID_HOME\emulators\latest\emulator.exe" -avd sonus-phone -no-window -no-audio
```

3. 把模拟器的 `127.0.0.1:4633` 转到电脑上。**预览版模拟器里的 App 连不到 `10.0.2.2`**，所以用 `adb reverse`；真手机也用同样的办法：

```powershell
& "$env:ANDROID_HOME\platform-tools\adb.exe" reverse tcp:4633 tcp:4633
```

4. 安装并打开：

```powershell
& "$env:ANDROID_HOME\platform-tools\adb.exe" install -r app\build\outputs\apk\debug\app-debug.apk
```

5. 登录：服务器地址填 `127.0.0.1:4633`，账号 `demo`，密码 `demo`。

截图：

```powershell
& "$env:ANDROID_HOME\platform-tools\adb.exe" exec-out screencap -p > shot.png
```

## 测试

都不需要人去点屏幕。

**电脑上（不需要设备）**：核心库测试和 App 单元测试。

```powershell
.\gradlew.bat :core:test :app:testDebugUnitTest
```

- `core`：
  - 从 Windows 版 `tests/Sonus.Core.Tests` 逐条移植的单元测试：地址规范化、token、队列、歌词、格式等；
  - 用 MockWebServer 测客户端；
  - `DemoServerTest` 用 node 启动 `tools/demo-server`，测登录、分页同步、歌单、同步歌词、封面、音频流、scrobble、保存队列，以及浏览器登录的批准、拒绝和撤销。
- `app`（Robolectric）：
  - 登录凭证加密保存，偏好文件里看不到 token 或密钥；
  - 导航和返回键；
  - 封面尺寸档位；
  - 登录页的明文 HTTP 提醒；
  - 拖动换位置、菜单、提示条、退出登录先问；
  - `SessionPlaybackTest`、`OwnPlaybackTest`、`LostConnectionTest`：真的 ExoPlayer 连着演示服务器放歌，声音按节奏送给一个不出声的输出（`PlayerDesk`），两边的时钟都快 16 倍（环境变量 `SONUS_TEST_SPEED` 改倍数；再快，电脑一停顿就会差出几秒）。测算不算播放一次、掉线前后、连接断了却没人知道、等数据和来电、拔耳机、后台久停、按下播放或暂停时路上还有别的会话、服务器没了再试、放不了的歌、没读到的新歌、旧服务器；还有一项随机按键的（环境变量 `SONUS_TEST_SEEDS`、`SONUS_TEST_SEED`：跑几个、从第几个开始）。没有 node 时跳过；
  - `MusicSessionTest`：另一台设备同时在改歌单时的增、删、移动和撤销，被服务器拒绝的喜欢。

**设备上**：端到端测试 `app/src/androidTest/.../DeviceTest.kt`。

```powershell
.\tools\test-device.ps1
```

脚本会：启动演示服务器；只用这个项目的模拟器（名字以 `sonus-` 开头）和连着的手机、平板；没有设备时无窗口、静音地启动模拟器；做 `adb reverse`；运行测试；把截图收集到 `android\screenshots\`（不提交）。测试内容：

- 登录，打开专辑并播放，确认服务器收到音频流请求和"正在播放"的 scrobble；
- 跳过歌曲的一半，确认不算播放一次；
- 回到桌面后音乐继续，系统媒体会话显示正确的歌名，通知栏出现媒体控件；
- 媒体键"下一首"和"暂停/继续"按队列执行；
- 同步歌词跟着走；
- 密码错误时给出提示（并提到二步验证时要用浏览器登录）；
- 浏览器登录拿到专用密钥（加密保存），退出登录后服务器立即拒绝这个密钥；
- 账号开启了二步验证时，密码登录被拒并给出提示，浏览器登录（服务器网页上输验证码）可以登录（只在 Sonus 服务器上测，只在手机上测）。

`PlaybackFixesTest` 测 0.2.0 修正的播放问题，同样让测试程序扮演"测试电脑"：

- 一首歌自己放完、无缝接上更长的下一首：播放条和会话里都是新歌自己的长度，两台设备的进度都能走过上一首的长度；
- 遥控端跟着出声设备走：自然换到更长的歌（那台设备报了过时的长度）、两边各拖一次进度、暂停和继续；
- 在一首歌 2 分半处把播放转到这台设备：从同一位置接着放（不是两倍的位置，也不跳到下一首）；
- 正在放的歌后面那首文件丢了：正在放的这首照常放完，不被报成放不了；丢了的那首被跳过，提示里写的是它的名字；
- 打开正在播放的专辑，页面定位到正在播放的那首。

模拟器有手机（`sonus-phone`）和平板（`sonus-tablet`）两台。同时开着时，测试会在两台上都跑一遍：手机用 `demo` 账号，平板用 `friend` 账号。原因是一个账号只有一个播放会话，两台同时测会互相干扰。

**Connect v2 的测试**需要支持 v2 的演示服务器：

- `core` 的 `ConnectVectorsTest` 用协议的测试向量（`docs/protocol/connect-vectors.json`）逐步重放安卓版的队列，结果必须和服务器的参考逻辑一模一样（标着 `server` 的例子也跑）；
- `ConnectDemoTest` 让两台设备连同一个演示服务器，测切歌、暂停、调对方音量、切换出声设备；
- 设备上的 `ConnectDeviceTest` 让测试程序扮演"测试电脑"：它放歌，App 显示并遥控它（App 按钮、系统媒体控件），它调 App 的音量，最后在设备列表里把播放切回 App。

这些测试默认用仓库自带的演示服务器和向量。要换用另一个检出里的演示服务器（比如正在改服务器的分支），设置 `SONUS_DEMO_REPO` 指向那个检出即可：

```powershell
$env:SONUS_DEMO_REPO = "<另一个检出的目录>"; .\gradlew.bat :core:test; .\tools\test-device.ps1
```

**对着真正的 Sonus 服务器跑设备测试**：用主干 `server/` 编译的 Rust 服务器，放在冻结的 Navidrome 前面，曲库是自己生成的 53 首长歌（2 分半到 9 分钟），用户都是一次性的。在 Windows ARM64 上编译服务器要加 `--no-default-features`（见 `server/README.md`）。

```powershell
cargo build --release --no-default-features --manifest-path ..\server\Cargo.toml --target-dir <目录>\target
node tools\server-library.mjs library <目录>
node tools\server-library.mjs start <目录> <目录>\target\release\sonus-server.exe <navidrome.exe> 4650
node tools\server-library.mjs users <目录> 4650
.\tools\test-device.ps1 -Avd sonus-phone,sonus-tablet -Server http://127.0.0.1:4650 -Credentials <目录>\credentials.json
node tools\server-library.mjs stop <目录>
```

`users` 建三个一次性用户（手机用、平板用、一个开了二步验证的），密码随机，只写在 `<目录>\credentials.json` 里，不打印；扫描完后删掉一首歌的文件，用来测"放不了的歌"。不要指向正在用的正式服务器：测试会播放、计播放次数、改会话。

## 在你自己的手机上试用

只在你同意的情况下做。装的是独立的测试版，不碰手机上的其他数据。

1. 手机上打开"开发者选项"里的"无线调试"，然后配对：

```powershell
& "$env:ANDROID_HOME\platform-tools\adb.exe" pair <手机显示的IP:端口>
```

2. 连接：

```powershell
& "$env:ANDROID_HOME\platform-tools\adb.exe" connect <IP:端口>
```

3. 安装测试版、做 `adb reverse`，步骤同上。手机就能通过 `127.0.0.1:4633` 用电脑上的演示服务器。
4. 卸载：

```powershell
& "$env:ANDROID_HOME\platform-tools\adb.exe" uninstall com.creeperux.sonus.debug
```

## 更新和发布

App 读 `https://api.github.com/repos/CreeperUX/Sonus/releases`（`core/.../Updates.kt`，和 Windows 版的 `GitHubUpdates.cs` 一样）。Windows 版的发布叫 `v0.6.2`，安卓版的叫 `android-v…`，互不干扰。

- **测试版**（`com.creeperux.sonus.debug`，「Sonus 测试版」，这台电脑的调试密钥签名）只接收**预发布**的 `android-vX.Y.Z-test.N`。
- **正式版**（`com.creeperux.sonus`，正式密钥签名）只接收**正式发布**的 `android-vX.Y.Z`。
- 两者包名和签名都不同，互相不能覆盖安装，所以不会串。
- 只比较版本号的数字：同一个 0.4.0 再发 `-test.2` 不会被当成新版本，发新版要升 `versionName` 和 `versionCode`。
- 每个发布带一个 `.apk` 附件（名字随意，比如 `Sonus-Android-0.4.0-test.apk`），GitHub 会自动记下它的 SHA-256。测试版发 `app/build/outputs/apk/preview/app-preview.apk`。
- 调试构建（设备测试用的那种）不会自己检查，只有点"检查更新"才查，所以测试不会碰到真的 GitHub。

在模拟器上试整个流程时，可以让测试版改读一个假的 GitHub：把地址写进 App 的外部文件夹（只有 adb 能写，其他 App 不能），只对测试版有效：

```powershell
& "$env:ANDROID_HOME\platform-tools\adb.exe" shell mkdir -p /sdcard/Android/data/com.creeperux.sonus.debug/files
& "$env:ANDROID_HOME\platform-tools\adb.exe" shell "echo http://127.0.0.1:4651/ > /sdcard/Android/data/com.creeperux.sonus.debug/files/github-api.txt"
```

不管指向哪里，下载的 APK 都要通过上面的检查，系统也只接受同一个签名的更新。

## 动效和手感

时长和缓动是各端共用的值（`SonusValues.Motion`，见下面的"颜色和尺寸"），`ui/Motion.kt` 给它们起了用处的名字。

- `ui/PlayerSheet.kt`：手机的播放器是一个跟手的面板。迷你播放条上拖打开，播放器下拖收起，预测性返回手势也跟手；封面是两处共享的元素，由同一个可拖动的过渡驱动，并与 `ui/TrackSwipe.kt` 共用一套方向锁定的手势检测（竖直开合面板，水平左右滑动切歌）。
- `ui/TrackSwipe.kt`：左右滑动切歌（手机全屏封面视图、迷你播放条和平板右侧"正在播放"面板大封面）：按方向锁定避免与面板开合、竖直滚动和系统返回冲突，跟手露出相邻封面，松手按速度衔接，到头阻尼回弹，关闭动画时直接切换。
- `ui/PageHost.kt`：页面前进、后退、换标签各有不同的切换动画；预测性返回时页面缩小；返回时保留上一页的状态（比如滚动位置）。
- `Modifier.entrance(i)`：平板上页面刚出现时，前几行和前几张卡片依次淡入上浮（手机的页面整页移动，规则 V4）；`Modifier.pressScale`：按压时缩小；`Haptics`：轻微振动。
- 系统"移除动画"或动画缩放为 0 时，Compose 的动画直接到终点，入场动画和电平条不再出现（`LocalMotion`）。设备测试本来就关掉了动画（`testOptions.animationsDisabled`）。

## 图标和字体

- **图标**：`app/.../ui/icons/KitIconData.kt` 由 `node android/tools/kit-icons.mjs` 从 Windows 版的 `src/Sonus/Controls/KitIcons.g.cs` 生成，来自 CreeperUX 设计套件的 77 个图标轮廓。不要手改。
- **字体**：标题字体 Chakra Petch SemiBold 和 Windows 版相同，依 SIL OFL 1.1 授权，许可证文本在 `app/src/main/assets/licenses/`。中文自动用系统字体，按粗体显示。
- **颜色和尺寸**：颜色、尺寸、间距、圆角、字号、动画和封面染色都来自 `ui/theme/SonusValues.kt`，由 `node tools/values/generate.mjs` 从 [`docs/experience/values.json`](../docs/experience/values.json) 生成，不要手改；`Theme.kt` 只是把它们接到 App 用的名字上。主题可以在设置里选：跟随系统（默认）、深色或浅色。染了封面颜色的页面和底栏、顶栏比面板暗，上面的次要文字用 `OnWindow { }` 里的那一套颜色；浅色主题里太暗的封面颜色先掺白。

## 已知限制

- 在 Connect v2 的通知栏里，系统输出切换标签仍写"This phone"。这是系统界面，App 改不了。
- 没有离线下载，没有音乐库本地缓存（每次启动都会从服务器读音乐库）。
- 历史测试版与正式版是两套独立的应用数据。CI（`.github/workflows/android.yml`）不签正式包，也不直接发布。
- 平板在竖屏和横屏下都能用，但只在模拟器上看过横屏截图。

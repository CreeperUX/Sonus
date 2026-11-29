# Sonus 安卓版 0.6.0（测试版）

这一版接上服务器的播放库（`sonusRenditions`）：手机和平板上可以按网络分别选择音质（Wi-Fi 默认无损，移动网络默认 Opus 160，也可两项均选无损以强制无损），新增基于 EBU R128 响度测量的音量均衡，并在播放器与平板播放栏上显示当前正在播放的音质档位。

## 下载

装着 0.4.x 或 0.5.x 的话，在 设置 › 更新 里就能更新到这一版。也可以下载附件里的 APK 直接覆盖安装：装上后叫「Sonus 测试版」（包名 `com.creeperux.sonus.debug`，版本 0.6.0 / `versionCode = 10`），需要 Android 13 及以上，登录不丢。

## 音质与音量

- **Wi-Fi 下的音质**（设置 › 音质与音量）：自动 / 普通 / 高 / 极高 / 无损，默认「自动」（= 无损，保留原采样率与位深）。
- **移动网络下的音质**（设置 › 音质与音量）：自动 / 普通 / 高 / 极高 / 无损，默认「自动」（= 高，Opus 160）。两项都选「无损」即为强制无损。
  - 按系统报告的网络类型（Wi-Fi / 计费移动网络）自动切换，换网络后从下一首起生效，不中断当前播放。
  - 网速跟不上导致持续缓冲时，仅在选了「自动」的情况下临时降一档，手动选定的档位不会自动降档。
  - 有损三档对应服务器播放库的极高 Opus 256、高 Opus 160、普通 Opus 96；在开启播放库的服务器上，DSF、APE、WV、TTA、TAK、DFF 等格式在播放版生成完成后以无损 FLAC 播放，生成完成前自动附带兼容转码参数由服务器实时转码兜底。
- **音量均衡与回放增益**（设置 › 音质与音量）：
  - **音量均衡**默认「关」，可选安静（−18 LUFS）/ 正常（−14 LUFS）/ 大声（−11 LUFS），开启时默认「按专辑」（可切「按歌曲」）。优先使用服务器播放库测得的 EBU R128 响度与真峰值数据（低于目标响度时用 `LoudnessEnhancer` 提升并按真峰值防削波；高于目标响度时平滑衰减）；连接未开启播放库的服务器时回退到曲目回放增益标签，缺少峰值数据时正向提升上限锁定为 1.0×。
  - **回放增益**入口从「播放」移至「音质与音量」，保持「按专辑」默认行为：音量均衡关闭时照常生效并可在设置中按「按专辑 / 按音轨 / 不使用」调整；开启音量均衡后自动隐藏并由音量均衡接管，关闭即恢复。
- **流式保护与实时转码跳转**：连接开启播放库（`sonusRenditions`）的服务器时，同一流地址记录到服务端强 ETag 后的后续 Range 请求自动附带 `If-Range: ETag`；若服务端版本更新返回 200 及新 ETag，拦截器保留旧 ETag 并通过自定义 `LoadErrorHandlingPolicy` 阻止 ExoPlayer 在旧字节偏移重试拼接，交由 `onPlayerError` 清理旧 ETag 后在当前进度干净重载（不重复记播放次数）。播放未生成完的实时转码流时，拖进度或从中间位置接手/恢复播放自动用 `timeOffset` 请求跳转；播放版生成完成后自动切回普通 Range 寻址。
- **始终用原文件**（设置 › 高级）：默认关闭；开启后对设备可直解的格式始终直接请求服务器原始文件（音质设置不生效），对设备无法直解的格式（如 DSF/APE/WMA）仍照旧请求服务器转码以便正常播放。
- **播放栏与全屏播放器音质徽标**：显示当前歌曲实际播放的格式与规格（例如 `无损 · 96 kHz/24 位`、`无损 · 44.1 kHz/16 位`、`Opus 160`），实时读取服务器返回的 `X-Sonus-*` 响应头。

## 测试情况

- 电脑端单元测试：
  - `:core:test`：**85 / 86 通过**（0 失败，1 项跳过：`RealGitHubTest`），含 `QualityPolicyTest`（档位解析、兼容格式回退与「始终用原文件」、仅自动降档与 `maxAutoDowngradeSteps` 计费网络步数上限、`timeOffset` 流地址、EBU R128 峰值保护与无峰值上限、未生成与已生成徽标格式、`getSonusRenditions` 协议解析）。
  - `:app:testDebugUnitTest`：**24 / 24 通过**（0 失败，0 跳过），含 `StreamRepresentationGuardTest`（`If-Range` 旧 ETag 保留、原因链识别与老服务器门控）与 `Settings` 持久化测试。
  - `:app:assembleDebug` 与 `:app:assemblePreview`（含 R8 压缩混淆）均构建通过。
- 模拟器完整设备测试（后台无窗口静音运行，显式指定 `ANDROID_SERIAL`，共 16 项，含 3 项真 ExoPlayer `StreamRepresentationChangeTest`）：
  - **演示服务器**：`sonus-phone`（`emulator-5554`，API 37）与 `sonus-tablet`（`emulator-5556`，API 37）均 **15 / 16 通过**（1 项跳过：演示服务器无两步验证用户；0 失败，含 `qualitySettingsLoudnessAndBadgeWork` 与真 ExoPlayer 中途换 ETag 防拼接重载及 `timeOffset` 回退测试）。
  - **开启播放库的本地 Rust 服务器**（`SONUS_RENDITIONS_ENABLED=true`，55 首曲库，未重启）：
    - `sonus-phone`（`emulator-5554`，API 37）：**16 / 16 全部通过**（0 失败，0 跳过，含两步验证、`PlaybackFixesTest`、`ConnectDeviceTest`、`qualitySettingsLoudnessAndBadgeWork` 与 3 项真 ExoPlayer `StreamRepresentationChangeTest`）。
    - `sonus-tablet`（`emulator-5556`，API 37）：**15 / 16 通过**（1 项手机专属两步验证跳过，0 失败）。
- **还没有验证的**：
  - 真手机上的真实蜂窝网络切换与物理蓝牙/有线耳机 `LoudnessEnhancer` 听感尚未实测。

## 已知限制

- 同 0.5.1：安装需经过系统确认；发新测试版需升版本号；正式版签名密钥尚未建立。
- 离线下载音质将在后续离线缓存功能中补充。

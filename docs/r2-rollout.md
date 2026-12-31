# Sonus 方案 A：私有 R2 镜像上线手册

NAS 保持权威源。登录、权限、曲库索引、歌单、Connect、扫描、转码都在 NAS。R2 保存原曲、封面、恢复清单和就绪的播放版（2026-12-31 起四档都存，见[设计](r2-mirror.md)开头）；数据库不出 NAS。R2 不能接替离线的 NAS，也不是版本化备份。

## 1. 切换前

- 发布包含本次修改的服务器镜像和相应客户端。记录运行中容器与模板的镜像摘要、挂载、端口和环境变量名。备份原模板、容器配置和两份 SQLite（用 SQLite `.backup`，不要只复制正在运行的 `.db`）。在 NAS 上只对管理员开放备份目录；配置可能含敏感值，不能贴到聊天或工单。
- 必须创建**独占、初始为空、Standard、非公开**的存储桶；不启用 `r2.dev` 和公共自定义域名。不要复用别的应用的桶：镜像进程会对账、标记和清理其管理的前缀。只对未完成的分片上传设置 86400 秒自动清理，不设置整桶到期。确认账单提醒已设置（原方案每月 5 美元）。
- 在 Cloudflare 为这个桶单独创建 **Object Read & Write** 的 S3 凭据，不使用全局 API Key 或 MCP OAuth 令牌。用户在受信任终端或管理面板填入；不把密钥、签名地址或配置转储交给开发工具。Secret 放在容器中只读挂载的文件，权限 `0600`，确保进程能读取。变量 `SONUS_R2_SECRET_ACCESS_KEY` 和 `SONUS_R2_SECRET_ACCESS_KEY_FILE` 不能同时设置。
- 每月费用以[官方价格页](https://developers.cloudflare.com/r2/pricing/)为准。免费额度按账户共享；每天 20 GB 是 Sonus 的本地保护，不是 R2 的限额。默认每秒 2 MB、夜间 7 小时的理论带宽为 50.4 GB/晚，日上限仍优先。113.46 GB 的音频在默认设置下至少需要 6 个上传日，另有封面、清单和失败重试。

**发布顺序。** 上传阶段不依赖客户端升级。先用候选提交构建并验证服务器镜像和 Web 0.1.1，固定实际镜像摘要；不能直接拉取指向旧提交的 `latest`。保留原容器、旧模板和数据库快照。浏览器重新载入后使用新 Web；Windows 0.8.1 要验证 x64 和 ARM64 的 MSI 与安装程序，Android 0.6.1 使用 `release` 正式包名和独立的长期签名（`versionCode=11`），不覆盖旧 `.debug` 包，需重新登录；禁止发布 CI 临时密钥签出的 APK，Mac 0.2.1 目前是开发包。旧客户端在启用 `away` 后依旧从 NAS 播放，无需同时强制切换。

在 Unraid 上运行[只读预检](../tools/server/r2-preflight.sh)，也可以把脚本通过 SSH 标准输入交给 NAS 上的 `bash -s -- Sonus before`。脚本要求 Docker、jq、SQLite CLI 及标准的 `/data`、`/music` 目录。它只检查本机容器、挂载、一个曲目样本和汇总数据，不会读取密钥文件、列出曲名、重启服务或访问 R2。`before` 模式遇到已有配置或账本就停止，避免重复初始化；不能把本机检查通过视为云端已就绪。

```bash
bash tools/server/r2-preflight.sh Sonus before
```

## 2. 第一阶段：只上传，禁止跳转

先在 Unraid 模板**显式设置 `SONUS_R2_REDIRECT=never`**。默认值 `away` 会在部分对象上传后就开始外网跳转，不符合分阶段上线要求。四项必需配置同时生效，否则启动会被拒绝。示例（不是可直接提交的密钥文件）：

```ini
SONUS_R2_ACCOUNT_ID=<账户 ID>
SONUS_R2_BUCKET=<专用私有桶>
SONUS_R2_ACCESS_KEY_ID=<此桶的 S3 Access Key ID>
SONUS_R2_SECRET_ACCESS_KEY_FILE=/run/secrets/sonus-r2
SONUS_R2_REDIRECT=never
SONUS_R2_UPLOAD_RATE=2MB
SONUS_R2_UPLOAD_HOURS=00:00-07:00
SONUS_R2_DAILY_UPLOAD=20GB
SONUS_R2_DELETE_BRAKE=10%
SONUS_R2_LINK_LIFETIME=1h
```

先创建**不启动**的候选容器，核对原有挂载源、端口、模板及备份，传入预期桶名运行以下检查。`candidate` 要求容器处于 `created` 状态、没有旧账本、桶名与预期吻合、使用默认 R2 端点和单独只读挂载的 `0600` 密钥文件，且保护参数符合上面的首轮设定。它不会读取密钥内容，也不能证明凭据权限或容器用户可读。`upload` 用于首次启动之后，不能替代切换前检查。

```bash
bash tools/server/r2-preflight.sh Sonus-next candidate "${EXPECTED_BUCKET:?请先设置预期桶名}"
```

- 复核容器内时区。保留原有 `SONUS_RENDITIONS_ENABLED=true`、挂载和旧 Web 入口；确认路由、数据备份和回滚镜像后才重建。未启用播放库时不会同步播放版（`lossless/`、`veryHigh/`、`high/`、`normal/`）。分片、清单与缩放封面的实际计费和传输量应查看 R2 控制台，不能只看 Sonus 日账本。
- 观察几天。检查服务启动、健康、挂载、原有库记录数、读写、客户端播放，以及 `never` 时带 `sonusMirror=1` 的请求仍从 NAS 返回。不要记录含查询参数的请求或完整响应头。运行下列只读命令查看同步情况（容器名和挂载按实际环境调整）：

```bash
bash tools/server/r2-preflight.sh Sonus upload "${EXPECTED_BUCKET:?请先设置预期桶名}"
```

- 核对 `health`、`manifest/`、`m/`、`a/`、`r/` 和四档播放版的前缀。确认至少一份新清单；在与正式曲库隔离的空目录试恢复并比对抽样原件，不能把播放副本当恢复原件。`never` 只禁止重定向，不是“禁删”模式；保留七天宽限期与批量删除保护，不自动解除刹车。

## 3. 第二阶段：仅外网直连

- 先确认代理只信任实际反向代理来源，并能正确识别客户端 IP。设 `SONUS_R2_HOME_NAME` 为服务器自己的外网域名：家里的设备从公网地址（尤其 IPv6）连来时才会算在家。默认私网范围含 `10.0.0.0/8`，经内网 VPN 接入可能始终走 NAS。不要为了测试把正式服设为 `always`。
- Web Audio、封面取色和拼图需要无凭据 CORS。首先将正式 Web 的完整来源（协议、主机和可选端口）加入桶的 GET/HEAD 白名单，允许 `Range`，暴露 `ETag`、`Content-Range`、`Accept-Ranges`、`Content-Length`。不要允许 PUT/DELETE 或带 Cookie 的跨域访问。跨域部署时若重定向的浏览器发送 `Origin: null`，优先用同源 Web；不满足 CORS 时应回源。CORS 不是访问授权，桶仍须保持私有。
- 在首轮同步和费用确认后，再单独批准 `SONUS_R2_REDIRECT=away`。真实外网验证：原件、缩放封面、任何一档 `sonusQuality` 已上传的版本应得到 302。GET 与 HEAD 分别签名，不交换用，带 Range 播放后可拖动。`sonusMirror=0`、旧客户端、内网、未上传、实时转码、权限不足均不得返回 R2 链接。检查过期/403、超时、切换设备时原站回退与播放计数。API 凭证、Cookie 和签名不要写入日志。其他音质不因启用镜像而强制改成高档。

## 4. 回退

只停跳转：恢复 `SONUS_R2_REDIRECT=never`，重建后核对根页、曲库、播放及 Connect。完全停用：移除桶、账户或 endpoint、访问密钥 ID 和 secret/secret 文件变量，恢复原模板和镜像；保留私有桶与本地账本并核对服务。不要清桶、删账本或覆盖线上数据库。完整停用不会立即撤销已签发的链接；如有泄露，在 Cloudflare 撤销对应专用凭据。

退回 2026-12-31 以前的镜像时（那时文件夹里的 `cover.jpg` 不上传）：旧版本会把这些封面一次全算成“不见了”，可能触发删除刹车，日志每天提醒一次。**不用理会，也不要运行 `r2-allow-deletions`**：歌曲和封面原图不会被删；这些封面的缩放图七天后会删掉，升回新版本后自动重做。

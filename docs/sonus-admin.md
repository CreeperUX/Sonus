# 阶段 6 设计：`/sonus/v1` 管理接口与新网页管理界面

2026-11-30 起草（路线图 `docs/server-roadmap.md` 阶段 6 第 0 步）。**先设计、后写代码**。第 10 节记录主人对待定事项的决定（2026-11-30 逐条定）。

- 2026-11-30 按协调会话的审查（`REVIEW-PHASE6-STEP0.md`）修订：
  - 防 CSRF 只认令牌；
  - 只在带了令牌时续期；
  - 五种高危操作要新验证码；
  - 扫描控制接口和阶段 7 统一成一份（第 4 节）；
  - 测试端口；
  - 写 Go 表的几处细节和不实之处。

文中引用的正式曲库基线来自 2026-11-29 对正式服务器的只读统计：1 个媒体库、2379 首歌曲、877 张专辑、610 位艺人、17 个歌单全部来自 `.m3u` 文件。

正式服务器虽然设了 `ND_SCANSCHEDULE=1m`，但冻结版 Go 不认这个名字（已改名 `Scanner.Schedule`，默认 `0`），日志写的是 `Periodic scan is DISABLED`。正式服务器**没有定时扫描**，新歌靠文件夹监视（watcher）发现。协调会话 2026-11-30 在 NAS 上只读核实过。

---

## 1. 目标与边界

### 1.1 目标

1. 在 Rust 服务器新增 Sonus 自己的管理接口 `/sonus/v1`（及管理员实时事件流 `/sonus/v1/events`），覆盖日常运维所需的管理能力。
2. 在现有网页版 `web/` 中补齐管理页面，并由 Rust 服务器同源提供网页版，使 Sonus 网页版能完全替代 Navidrome 自带的 React 旧界面。
3. 提供默认关闭的退役开关 `SONUS_RETIRE_LEGACY_UI`；待主人确认新界面足够好用且稳定后，再关闭 `/app/` 与 `/api` 转发给 Go。

### 1.2 遵守的路线图原则

- **按状态成组搬（原则 2）**：管理写操作在 Rust 内落库，不和 Go 对同一功能双轨分流。
- **Go 退役前表结构归 Go 管（原则 3）**：不改 Navidrome 现有表结构；所有写入 Navidrome 表的 SQL 逐列对齐 Go 写法，确保 Go 的 `/api` 与旧界面在过渡期内读回来完全一致。
- **兼容性靠测试（原则 4）**：每个管理写接口都有「Rust 写 → Go `/api` 读回对比」测试，以及「非管理员被拒绝」测试。
- **复用已有、不重做**：
  - `web/` 已实现的 **两步验证设置/恢复码/停用**、**应用专用密码**（`#/account`，`web/src/views/account.js`）、**在浏览器中登录批准页**（`#/device`，`web/src/views/device.js`）、**播放器外观与本地设置**（`#/settings`）、以及基于 Subsonic / Connect v2 的浏览与播放，全部保留，不重做。
  - 管理员对他人账号的两步验证查询、签发首登绑定码、重置两步验证，Rust 服务器已在 `/auth/2fa/users/{id}*` 实现；本阶段直接在新的「用户」管理页复用这些接口，不在 `/sonus/v1` 重复造一套。
  - 沿用 `web/vendor/creeperux-gui` 现有组件和样式体系，**不修改 `vendor/creeperux-gui`**。

### 1.3 并行协作边界

- **与 0.8.0 播放库（#59–#62）**：尽量不改动 `web/src/api/subsonic.js`、`web/src/api/quality.js`、`server/src/library/stream.rs`、`server/src/renditions/`。管理接口客户端全部放在 `web/src/api/sonus.js`（本就为 `/sonus/v1` 预留），页面放在 `web/src/views/admin/`。
- **与阶段 7（Rust 扫描器）**：通过 `server/src/scan.rs` 中的 `ScanController` trait 解耦（第 4 节）。对双方都会碰到的 `server/src/main.rs`、`server/src/routes.rs`、`server/Cargo.toml`、`server/README.md` 只做最小追加。

---

## 2. Navidrome 旧界面管理功能逐项调研

以下对照冻结版 Navidrome 0.64.2-sonus（`server/nativeapi/`、`server/events/`、`server/server.go`、`ui/src/`）逐项盘点旧界面可见的全部管理与账号操作，给出处置建议及路线图依据。

| # | 旧界面页面 / 入口 | 旧接口（`/api` 等） | 涉及数据库表 / 状态 | 处置建议 | 依据与说明 |
|---|---|---|---|---|---|
| 1 | 首次开服创建管理员（`CreateAdmin`） | `POST /auth/createAdmin`；`serve_index.go` 注入 `firstTime` | `user`、`user_library` | **补全网页入口** | 后端 `/auth/createAdmin` 已在 Rust 实现；网页版 `#/login` 需在 `GET /sonus/v1/bootstrap` 返回 `firstTime: true` 时提供创建首个管理员表单，建完后直接进入已有 2FA 设置流程。 |
| 2 | 用户管理列表与增删改（`#/user`） | `GET/POST/PUT/DELETE /api/user`、`GET /api/user/{id}` | `user`、`user_library`（及删除级联的 `annotation`、`player`、`playlist`、`playqueue`、`sonus_*` 等） | **搬** | 核心管理能力。落到 `/sonus/v1/users*`。并补上旧后端缺失的保护：禁止删自己、禁止删或降权最后一个管理员。 |
| 3 | 管理员管理他人两步验证（用户详情页卡片） | `GET /auth/2fa/users/{id}`、`POST .../enrolment-code`、`POST .../reset` | `sonus_two_factor`、`sonus_enrolment_code`、`sonus_recovery_code` | **复用已有接口** | 后端已在 Rust `/auth` 实现；新网页版「用户详情」直接调用它们，不再在 `/sonus/v1` 重复定义接口。 |
| 4 | 个人资料与修改自己的密码（`Personal` / `UserEdit`） | `PUT /api/user/{self}` | `user` | **改做法** | 拆分为 `GET/PATCH /sonus/v1/me` 与 `PUT /sonus/v1/me/password`，遵守 `EnableUserEditing`，改自己密码强制校验 `currentPassword` 并递增 `token_epoch`。界面并入已有 `#/account`。 |
| 5 | 个人两步验证、恢复码、应用密码、设备登录批准 | `/auth/2fa/*`、`/auth/app-passwords*`、`/auth/device/*` | `sonus_*`、内存等待队列 | **已有，不重做** | 已在 `web/src/views/account.js`（`#/account`）和 `device.js`（`#/device`）完成。 |
| 6 | 媒体库管理（`#/library`：增删改路径、改名、设默认库） | `GET/POST/PUT/DELETE /api/library` | `library`、`user_library` | **改做法（简化）** | 路线图**决定 4**：只管一个媒体库。砍掉新建、删除库、改路径和 `defaultNewUsers` 开关；仅保留 `GET/PATCH /sonus/v1/library` 查看单库统计与路径、修改库显示名称。 |
| 7 | 用户-媒体库授权矩阵（`UserEdit` 内勾选库） | `GET/PUT /api/user/{id}/library` | `user_library` | **砍** | 路线图**决定 4**（单媒体库）。新建管理员与普通用户时自动写入唯一的 `user_library` 关联即可，无需界面矩阵。 |
| 8 | 触发扫描与查看扫描进度（`LibraryScanButton`、`ActivityPanel`） | Subsonic `/rest/startScan`、`/rest/getScanStatus`（旧界面的扫描按钮调的就是 `startScan`：`ui/src/library/LibraryScanButton.jsx:35`、`ActivityPanel.jsx:100`；没有 `/api/library/{id}/scan`）、SSE `scanStatus` | 扫描器内存状态 + `library` | **搬** | `GET/POST /sonus/v1/scan`（支持增量/全量和指定文件夹）+ SSE `scanStatus`。经 `ScanController` trait 对接阶段 6 Go 代理与阶段 7 Rust 扫描器。 |
| 9 | 缺失文件列表与清理（`#/missing`） | `GET /api/missing`、`DELETE /api/missing`（按 id 列表或全部） | `media_file` + `SQLStore.GC` 清理表（`album`、`artist`、`library_artist`、`folder`、`annotation`、`bookmark`、`tag`、`playlist_tracks`、`playlist`、`artwork_queue`） | **搬** | 落到 `GET /sonus/v1/missing`、`DELETE /sonus/v1/missing/{id}`、`POST /sonus/v1/missing/delete`，删除后在 Rust 执行与 Go `SQLStore.GC` 等价的清理和统计刷新；CSV 导出由浏览器直接生成，不需后端接口。Navidrome 的 `RemapMissingFile` 仅在 CLI、旧界面本就没有，首版不做。 |
| 10 | 播放器列表、改名、删除与转码绑定（`#/player`） | `GET/PUT/DELETE /api/player` | `player` | **搬（不含改名）** | 落到 `/sonus/v1/players*`。管理员看全部、普通用户仅看/改/删自己的。转码设置只显示、有旧限制时给「清除」按钮（第 10 节决定 4）。旧界面还能改 `reportRealPath`（`ui/src/player/PlayerEdit.jsx:34`）：**搬**，就是一个开关（决定 1）。改名**不搬**（2026-12-01 定）：设备下次请求时，Go 和 Rust 自己的播放器登记（`server/src/library/player.rs`）都会把名字改回「客户端 [浏览器]」，改了也留不住。 |
| 11 | 歌单管理（`#/playlist`：跨用户查看、改同步开关、改拥有者、导出 M3U、删除） | `GET/POST/PUT/DELETE /api/playlist`、`GET /api/playlist/{id}/tracks` | `playlist`、`playlist_tracks`、`artwork_queue` | **改做法** | 日常听歌与自建歌单已走 Subsonic；管理区提供管理员歌单视图（`/sonus/v1/playlists*`），可跨用户查看所有歌单（含 `.m3u` 来源路径与 `sync` 状态——正式库 17 个歌单全部来自 `.m3u`，很实用）、改名称/备注/`public`/`sync`/`ownerId`、导出 M3U8、删除。智能歌单规则编辑器与 `.m3u` 上传延后。 |
| 12 | 正在播放监控（`NowPlayingPanel`） | Subsonic `getNowPlaying` + SSE `nowPlayingCount` | Rust 内存 `library/playing.rs` | **搬** | 状态本就在 Rust 内存中；新增 `GET /sonus/v1/now-playing` 并经 SSE 推变化，在管理「概览」页展示。 |
| 13 | 关于 / 生效配置查看（`AboutDialog`、`/api/config`） | `GET /api/config`（只在打开 `DevUIShowConfig` 时才有：`server/nativeapi/native_api.go:237`）、`GET /api/keepalive` | 内存配置与表计数 | **搬（白名单只读）** | 拆为 `GET /sonus/v1/system`（版本、运行时长、计数、内置格式、开关状态）与 `GET /sonus/v1/config`（白名单生效配置与来源，严格脱敏）。设置页只读（第 10 节决定 3）。 |
| 14 | 自定义转码命令模板（`#/transcoding`） | `GET/POST/PUT/DELETE /api/transcoding` | `transcoding` | **砍** | 路线图**阶段 5**与**砍掉清单**：只留内置 4 种格式，不再允许通过网页配置 ffmpeg 命令模板，顺带消除命令模板滥用风险。仅在系统信息中只读列出内置格式。 |
| 15 | 分享链接管理（`#/share`） | `GET/POST/PUT/DELETE /api/share` | `share` | **砍** | 路线图**决定 1**与**砍掉清单**：不搬分享链接。 |
| 16 | 网络电台管理（`#/radio`） | `GET/POST/PUT/DELETE /api/radio` | `radio` | **砍** | 路线图**决定 1**与**砍掉清单**：不搬电台。 |
| 17 | Last.fm / ListenBrainz 绑定与 `scrobbleFilter`（`Personal`） | `/api/lastfm/*`、`/api/listenbrainz/*`、`user.scrobble_filter` | `user_props`、`user` | **砍** | 路线图**决定 3**与**砍掉清单**：不做外发播放记录。写 `user` 表时保留既有 `scrobble_filter` 列值、新建写空字符串，保持 Go 兼容。 |
| 18 | 插件管理（`#/plugin`） | `GET/PUT /api/plugin*` | `plugin` | **砍** | 路线图**决定 3**与**砍掉清单**：不搬插件系统。 |
| 19 | Jellyfin QuickConnect 授权（`Personal`） | `/api/quickconnect/*` | 内存 | **砍** | 路线图**砍掉清单**：不搬 Jellyfin API。 |
| 20 | 匿名统计 / Insights（`GET /api/insights`） | `GET /api/insights` | 无 | **砍** | 路线图**砍掉清单**：不发遥测。 |
| 21 | 曲库浏览、播放队列、多语言包（`/api/song` 等） | `/api/song`, `/album`, `/artist`, `/genre`, `/tag`, `/scrobble`, `/queue`, `/translation` | 曲库各表 | **砍** | 已完全由 Subsonic API（阶段 3–5）与 Sonus 网页版自身多语言取代。 |
| 22 | 歌曲原始标签查看（`SongInfo` Raw Tags） | `GET /api/inspect` | 读音频文件 | **延后至阶段 7** | 阶段 7 纯 Rust 标签读取完成后再以只读接口提供，阶段 6 不引入额外文件解析逻辑。 |
| 23 | 手动上传艺人/歌单封面、触发外部元数据刷新 | `POST /api/artist/{id}/image`、`POST /api/playlist/{id}/image`、`/api/metadata/*` | 文件系统、外网元数据 | **延后（首版不做）** | 避免首版管理接口引入文件上传面与外部元数据依赖；路线图亦不强依赖外网刮削。 |

---

## 3. `/sonus/v1` 管理接口设计

### 3.1 总体约定

- **路径前缀**：`{base_path}/sonus/v1/...`（遵循 `BaseURL` 路径前缀，与 `/auth`、`/rest` 一致；严格字面大小写匹配，参考 `server/src/routes.rs`）。
- **未知路径与方法**：`{base_path}/sonus/v1` 及其下任意路径（含未知子路径）全部由 Rust 网关在本地接管，绝不透传给 Go，返回标准 JSON `404` / `405`。
- **能力声明**：在 `getOpenSubsonicExtensions` 中追加 `{ "name": "sonusAdmin", "versions": [1] }`（网关加在列表末尾：Go 不认识的扩展都加在末尾，`server/src/connect/extensions.rs`），网页版借此判断当前连接的服务器是否支持 `/sonus/v1`（连到普通 Navidrome 或其他 Subsonic 服务器时不展示管理入口）。
- **字段命名**：JSON 字段统一使用 `camelCase`，与 `/auth/*` 和 `web/` 现有约定一致；时间字段统一输出 RFC 3339（经 `gotime::stored_to_json` / `gotime::to_json` 转换，与 `server/src/auth/store.rs` 一致）。

### 3.2 鉴权、会话续期与安全边界

管理接口能建删用户、改权限、重设密码，是整个服务器安全风险最高的模块，遵循以下硬性规则：

1. **复用现有网页会话 JWT**：
   - 使用 `server/src/jwt.rs` 的 HS256 校验（只认 `HS256`，校验签名、`exp`、`iat`、`nbf`）。
   - `aud` 必须允许 `native`（明确拒绝 `sonus-2fa-setup`、`sonus-2fa-first-admin` 等受限令牌）。
2. **每请求实时查库，不信令牌里的旧权限**：
   - 每次通过 JWT 签名检查后，立即查询数据库：令牌带 `uid` 的按 `id = uid` 查，不带的按名字查（`WHERE user_name = ?1 COLLATE NOCASE ORDER BY id LIMIT 1`）。
     - 按 `uid` 查，管理员改了自己的用户名之后，改名前签发的令牌（例如慢请求带回来的续期）仍然认得他；之后再新建一个用旧名字的用户，也继承不了这个令牌。
     - `/auth` 认令牌里的用户也照此办理（Go 按名字查，改名前的令牌就谁也认不出了）。
   - 校验 `claims.user_id == row.id`（防同名新号继承旧令牌）与 `claims.epoch == row.token_epoch`（改密/开 2FA 立刻失效）。
   - **以数据库实时 `row.is_admin` 决定权限**，不采信 JWT payload 中签发时的 `adm` 字段：管理员一旦被降权或删号，下一次请求立即 `403` / `401`。
3. **防 CSRF：身份只来自请求头里的令牌**：
   - `/sonus/v1/*`（包括 SSE `/sonus/v1/events`）**只从请求头 `X-ND-Authorization: Bearer <token>` 读取令牌**，忽略 `Cookie: jwt=...` 和 URL 查询参数 `?jwt=...`。
   - **不接受**受信代理的用户头（ExtAuth）和 `DevAutoLoginUsername` 作为 `/sonus/v1` 的身份，见第 5 条。
   - 带正文的请求必须是 `Content-Type: application/json`（不带参数或 `; charset=utf-8`），否则 `415 unsupported_media_type`。跨站表单只能发 `text/plain` / `application/x-www-form-urlencoded` / `multipart/form-data`，被这一条再挡一道。
   - 不下发 `Access-Control-Allow-Credentials: true`。
   - 浏览器跨站表单、图片、iframe 或 `EventSource` 都带不上自定义头 `X-ND-Authorization`，令牌又只存在新网页版的内存里，所以跨站请求拿不到身份；同时杜绝 JWT 出现在代理访问日志和 `Referer` 中。
   - 跨域预检 `OPTIONS`（带 `Access-Control-Request-Method`）由 Rust 在 `/sonus/v1` 本地直接应答（允许 `GET, POST, PUT, PATCH, DELETE, OPTIONS` 与 `X-ND-Authorization, Content-Type, X-Sonus-OTP`，暴露 `X-ND-Authorization`），不依赖 Go 的 CORS 中间件，确保退役 `/api` 后照常工作。带 `Origin` 的正式应答（不只是预检）也带 `Access-Control-Allow-Origin` 和 `Access-Control-Expose-Headers`。
4. **滑动续期（替换 Go `/api` 的续期职责）**：
   - 现有 `/auth` 路由不续期 JWT（`server/SECURITY.md` 记录此前依赖 Go `/api` 续期）。
   - **只有请求本身带了验过的令牌才续期**（和 Go 的 `JWTRefresher` 一样，`navidrome/server/auth.go`）。
   - 续期签发新的 session JWT：
     - 有效期从当前时刻顺延 `SessionTimeout`，默认 48 小时；
     - 用鉴权时读到的 `row.user_name`、`row.is_admin` 与 `row.token_epoch`；
     - **保留原令牌的 `aud`**，不放宽也不收窄。
   - 新令牌写入响应头 `X-ND-Authorization`，并在 `Access-Control-Expose-Headers: X-ND-Authorization` 中暴露。
   - `web/src/api/sonus.js` 收到该响应头后自动更新内存里的会话 token。为免慢请求带回的旧令牌覆盖新令牌，按「纪元 → 签发时间」比较，只在新令牌更新时替换（令牌里的名字不影响：服务器按 `uid` 认人，下一次续期就带上新名字）。
   - 收到 `401` 时，只有回应的正是手上这张令牌，才清掉会话。账号页和管理页里，用同一账号已被替换的旧令牌发出的请求，用新令牌再发一次。
5. **`ExtAuth` 与 `DevAutoLoginUsername`**：
   - `/sonus/v1` **不接受**这两种身份。前面的代理如果用 Basic 认证或同站的会话 Cookie，别的网站发一个跨站 `text/plain` 表单也会带上代理的身份；`DevAutoLoginUsername` 则连凭据都不要。
   - 限制：
     - `/auth/login` 总是核对用户名和密码，ExtAuth 和自动登录只在 `/auth` 的已登录路由上认人，没有哪条路由会凭它们签发令牌。
     - 所以只靠代理登录、用户自己不知道密码的部署（Navidrome 给这类用户的是自动生成的密码），用不了 `/sonus/v1`。
     - Sonus 自己的部署是用密码（加两步验证）登录的，不受影响。
     - 真要支持这种部署，需要另加一条带自己防 CSRF 措施的「代理用户换令牌」路由，留待以后决定。
   - `server/SECURITY.md` 写明这一条。
   - 同类问题还在别处：`/auth` 和转给 Go 的 `/api` 仍接受代理身份（`/auth` 还接受 Cookie 和 `?jwt=`），也不查 `Content-Type`。前面有用 Basic 或同站 Cookie 登录的代理时，它们面临同样的跨站表单问题。`/api` 随旧界面退役一起解决；`/auth` 记为后续，交给退役前的独立安全审查。
6. **请求体上限与超时**：
   - 所有 JSON 写入请求体硬性限制 **64 KiB**（`http_body_util::Limited`，超限返回 `413 Payload Too Large`），读取超时 **10 秒**（超时返回 `408 Request Timeout`），防止大包或慢速连接耗尽内存。
7. **分层限流（基于 `trust.rs` 决定的客户端 IP，IPv6 按 `/64` 聚合）**：
   - 常规 `/sonus/v1` 读请求：每 IP 240 次/分钟；
   - 常规 `/sonus/v1` 写请求：每 IP 60 次/分钟；
   - `PUT /sonus/v1/me/password`（验证旧密码）：复用 `AuthRequestLimit` / `AuthWindowLength`（默认 5 次/20 秒，与登录同档）；
   - 要求管理员输入两步验证码的高危接口：共享 `Auth` 内全局「每账号每小时最多 10 次错误验证码」锁定窗口（`wrong_codes`），防止通过管理接口绕过爆破限制；
   - SSE 连接：每用户最多 **8** 条、全局最多 **64** 条，超出返回 `429`。
8. **高危用户管理操作要新的验证码（第 10 节决定 5，主人已定）**：
   - 五种操作要操作者本人的 6 位验证码（2026-12-01 追加：**删除缺失文件**，单个、按 id、全部都要，规则相同）：
     - **删除用户**；
     - **重设别人的密码**；
     - **把人升为管理员**（`PATCH {isAdmin:true}`）；
     - **新建管理员**（`POST /users {isAdmin:true}`）；
     - **新建时签绑定码**（`POST /users {issueEnrolmentCode:true}`）。
     - 2026-12-21 追加（/auth 安全审查后主人定）：**取消别的管理员的管理员身份**（`PATCH {isAdmin:false}`）、**给管理员改名**（含自己）。表单把每个字段都发回，值没变的字段不算改动。
   - 规则和已有的 `POST /auth/2fa/users/{id}/reset`（`own_code`）完全一样：
     - 操作者开了两步验证，就必须带对的码；
     - 操作者没开（两步验证为可选且他没开），就不要求；
     - 错码计入同一个「每账号每小时 10 次」的锁定窗口。
     - 验证码在其余检查都通过之后才核对：输入格式、目标是否存在、用户名是否重名。验证码是一次性的，免得被一个之后才被拒绝的请求白白用掉。
     - 两步验证为必须时，操作者没开两步验证的，这些操作一律拒绝（`403 two_factor_setup_required`）。
       - 这样的会话来自策略改成必须之前的登录，或者在他自己重置自己的两步验证之后仍然留着（重置自己的不结束发起重置的会话；2026-12-21 起，别人做的重置会结束被重置者的会话）。
       - 会话在使用中会不断续期，不拒绝的话它可以一直不用验证码。
       - `/auth` 自己要验证码的操作（应用专用密码、批准设备登录、重置别人的两步验证、签绑定码）2026-12-21 起（`/auth` 安全审查）也一律拒绝这样的账号，只留一条回头路：管理员给自己签绑定码、重置自己的两步验证（它也会给出绑定码），要输入账号密码，先于验证码核对（会话可能是被偷的，光凭会话不能给账号绑上别人的验证器），再到账号页设置。旧界面的 `/api` 退役之前这一条还不完整：偷来的会话可以经 `/api` 新建一个管理员。
   - 验证码放在请求头 `X-Sonus-OTP`，也兼容正文的 `code` 字段。`DELETE` 用请求头，避免代理丢弃 `DELETE` 的正文。
   - 缺码或错码时回 `403`，带 `code: "code_required"` / `"invalid_code"` 和 `"twoFactor": "code"`；超限回 `429 too_many_codes`。
     - 这里和 `/auth` 不同：`/auth` 回的是 401。网页版收到 `/sonus/v1` 的 401 会清掉会话，所以这里用 403。
   - 管理员给自己重设密码不走这条路由：`PUT /users/{自己的 id}/password` 回 `403 use_me_password`，改自己的密码用 `PUT /me/password`，要当前密码。这和 Go 的 `validatePasswordChange` 一致。
   - 限制：`/api` 还开着时，管理员在旧界面改任何人的密码都不用输码（`server/SECURITY.md:208`），这层保护要等旧界面退役才完整。
9. **统一响应安全头**：
   - 所有 `/sonus/v1` 响应固定带 `X-Content-Type-Options: nosniff`、`Cache-Control: no-store`、`X-Frame-Options`（遵循 `HTTPHeaders.FrameOptions`，默认 `DENY`）。

### 3.3 分页、排序与筛选约定

所有列表接口统一采用查询参数和包装体，不再使用 Navidrome 的 `X-Total-Count` 响应头（减少反向代理丢头风险，前端解析更直接）：

- **查询参数**：
  - `limit`：每页条数，默认 `50`，范围 `1..=200`（非法值或越界返回 `400`）。
  - `offset`：偏移量，默认 `0`，要求 `>= 0`（负数返回 `400`）。
  - `sort`：排序字段名，每个接口有**固定白名单**，映射到静态 SQL 列名常量（绝不将用户输入拼入 SQL）；未知值返回 `400`。
  - `order`：`asc` 或 `desc`（大小写不敏感，默认各接口自定；未知值返回 `400`）。
  - `q`：可选关键字筛选，一律作为绑定参数用于 `LIKE`（转义 `%`、`_`、`\`）。
- **统一列表响应结构**：
  ```json
  {
    "items": [],
    "total": 42,
    "limit": 50,
    "offset": 0
  }
  ```

### 3.4 统一错误格式

沿用 `/auth` 现有的 `error` 字符串字段，并追加稳定的机器可读错误码 `code`（以及按需附带 `field` 或 `twoFactor`）：

```json
{
  "error": "Admin privileges required",
  "code": "forbidden"
}
```

| HTTP 状态码 | `code` 示例 | 典型场景 |
|---|---|---|
| `400` | `invalid_request` / `validation_failed` | 非法 JSON、缺少必填字段、字段超长、非法分页/排序参数 |
| `401` | `unauthenticated` / `session_revoked` | 缺少 `X-ND-Authorization`、JWT 过期/伪造/被 `token_epoch` 撤销、使用 setup token、只带了 Cookie 或 `?jwt=` |
| `403` | `forbidden` / `user_editing_disabled` / `last_admin` / `cannot_delete_self` / `cannot_demote_self` / `use_me_password` / `code_required` / `invalid_code` | 非管理员访问管理接口、`EnableUserEditing=false` 时普通用户改资料、删自己或降自己、降/删最后一个管理员、用管理员路由改自己的密码、高危操作缺少或填错管理员 2FA 验证码（附 `"twoFactor": "code"`；`/auth` 对同样的情况回 401，这里回 403，因为网页版收到 401 会清掉会话） |
| `415` | `unsupported_media_type` | 带正文的请求不是 `application/json` |
| `404` | `not_found` | 资源 ID 不存在，或路径不存在 |
| `405` | `method_not_allowed` | 不支持的 HTTP 方法 |
| `408` | `request_timeout` | 请求体读取超过 10 秒 |
| `409` | `conflict` / `username_taken` / `scan_in_progress` / `scan_refused` | 用户名（忽略大小写）已存在、扫描正在进行时重复触发；没有 Navidrome 时音乐不在，或时区改过，这时扫描会把歌都当成丢失（原因在 `error` 里） |
| `413` | `payload_too_large` | 请求体超过 64 KiB |
| `429` | `rate_limited` / `too_many_codes` / `too_many_streams` | 触发 IP 限流、错码超限、SSE 连接数达上限 |
| `500` / `503` | `internal_error` / `upstream_unavailable` | 数据库异常、阶段 6 转发扫描时 Go 进程暂不可达 |

### 3.5 接口清单

权限级别定义：**公开**（无需登录）、**已登录**（任意有效网页会话用户）、**管理员**（数据库实时 `is_admin = 1`）。

#### A. 引导与个人账号

| 方法与路径 | 权限 | 请求 | 成功回复 | 说明 |
|---|---|---|---|---|
| `GET /sonus/v1/bootstrap` | 公开 | 无 | `{ firstTime, version, twoFactorMode, allowUserEditing, legacyRetired }` | `firstTime` 仅在 `user` 表行数为 0 时为 `true`；绝不暴露用户名、路径、曲库统计等敏感信息。 |
| `GET /sonus/v1/me` | 已登录 | 无 | `{ id, userName, name, email, isAdmin, lastLoginAt, lastAccessAt, createdAt, updatedAt, twoFactorEnabled, canEditProfile }` | 当前会话用户资料；`canEditProfile` 为 `isAdmin \|\| EnableUserEditing`。 |
| `PATCH /sonus/v1/me` | 已登录 | `{ name?, email? }` | 同 `GET /me` | 普通用户受 `EnableUserEditing` 约束；不允许自改 `userName` 或 `isAdmin`。 |
| `PUT /sonus/v1/me/password` | 已登录 | `{ currentPassword, newPassword }` | `{ token }`（同时在 `X-ND-Authorization` 响应头返回新 JWT） | 恒定时间核对 `currentPassword`，非空校验 `newPassword`，原子 `token_epoch + 1` 并立即续签当前会话。 |

#### B. 用户管理（6a 先行范围）

| 方法与路径 | 权限 | 请求 | 成功回复 | 说明 |
|---|---|---|---|---|
| `GET /sonus/v1/users` | 管理员 | `?limit&offset&sort(userName\|name\|isAdmin\|lastLoginAt\|lastAccessAt\|createdAt)&order&q` | 分页列表，每项 `{ id, userName, name, email, isAdmin, lastLoginAt, lastAccessAt, createdAt, updatedAt, twoFactorEnabled, hasPendingEnrolment, appPasswordCount, playerCount }` | 绝不返回 `password` 字段。 |
| `GET /sonus/v1/users/{id}` | 管理员 | 无 | 单项（字段同上，另含 `twoFactorEnabledAt`、`recoveryCodesLeft`、`enrolmentExpiresAt`） | 与已有 `/auth/2fa/users/{id}*` 数据口径完全一致。 |
| `POST /sonus/v1/users` | 管理员 | `{ userName, name?, email?, password, isAdmin?, issueEnrolmentCode?, code? }` | `201` `{ user, enrolmentCode?, enrolmentExpiresAt? }` | `name` 缺省时按 Go `cases.Title` 规则生成（复用 `auth/store.rs` `title_case`）。`isAdmin: true` 或 `issueEnrolmentCode: true` 时要操作者的验证码（决定 5）。`TwoFactor=required` 且 `issueEnrolmentCode=true` 时在同一事务里建用户并签发 7 天绑定码，仅返回这一次；签码失败则整个操作回滚并报错，不会建出一个没有绑定码的用户。 |
| `PATCH /sonus/v1/users/{id}` | 管理员 | `{ userName?, name?, email?, isAdmin?, code? }` | 更新后的用户对象 | 禁止取消自己的管理员身份；禁止降权最后一个管理员；把普通用户升为管理员、取消别的管理员的身份、给管理员改名时要操作者的验证码（决定 5，后两项 2026-12-21 追加）。 |
| `PUT /sonus/v1/users/{id}/password` | 管理员 | `{ newPassword, code? }` | `204 No Content`（响应头仍正常续期管理员自己的会话） | 只用于别人：目标是自己时回 `403 use_me_password`。要操作者的验证码（决定 5）。更新目标用户密文密码并原子 `token_epoch + 1`，使对方全部旧会话立即失效；向 SSE 推送 `sessionRevoked`。 |
| `DELETE /sonus/v1/users/{id}` | 管理员 | 无需请求体（验证码经请求头 `X-Sonus-OTP` 传入，兼容 JSON 体 `{ code? }`） | `204 No Content` | 要操作者的验证码（决定 5）。禁止自删；禁止删除最后一个管理员；同步断开该用户的 Connect 会话并推 `sessionRevoked`。网页版的确认框提示「他的歌单会一起删」，并提供「先把歌单转给别人」（决定 1，6c 做，做法见第 10 节第 9 条）。 |

用户名的规则（新建和改名）：
- 拒绝首尾空格、控制字符（Unicode `Cc`）、格式字符（`Cf`，如零宽空格 U+200B）、`Cf` 之外显示为空白的字符（组合用字形连接符 U+034F、变体选择符、蒙古文自由变体选择符、高棉文固有元音、韩文填充符、盲文空白 U+2800、行和段落分隔符），以及普通空格以外的空格（U+00A0、全角空格 U+3000 等，看上去和普通空格一样），回 `400 validation_failed`；不悄悄去掉，也不改写。
- 拒绝变体选择符的代价：带显示选择符的 emoji（`❤️` 是 U+2764 U+FE0F）和汉字异体字序列也不能用在用户名里。
- 不做 NFC 规范化，照原样保存，和 Go 一致。
- 按 `server/SECURITY.md`「A name the header cannot carry」，带这些字符的名字的请求会退回给 Go 自己核对密码，等于多出一道门。

审计日志：
- 每个管理写操作记一行 `info!`：操作者、目标、操作、改了哪些字段（只记字段名）。
- 不记令牌、密码、验证码、绑定码。

#### C. 媒体库与扫描

| 方法与路径 | 权限 | 请求 | 成功回复 | 说明 |
|---|---|---|---|---|
| `GET /sonus/v1/library` | 管理员 | 无 | `{ id, name, path, totalSongs, totalAlbums, totalArtists, totalFolders, totalFiles, totalMissingFiles, totalSize, totalDuration, lastScanAt, lastScanStartedAt, fullScanInProgress, updatedAt }` | 单媒体库（路线图决定 4）；读取 `library` 表唯一行。 |
| `PATCH /sonus/v1/library` | 管理员 | `{ name }` | 更新后的库对象 | 仅允许改显示名，不允许修改磁盘路径。 |
| `GET /sonus/v1/scan` | 管理员 | 无 | `ScanStatus`（见第 4 节） | 返回当前扫描状态。 |
| `POST /sonus/v1/scan` | 管理员 | `{ full?: bool, targets?: [{ libraryId, folderPath }] }` | `202 Accepted` + `ScanStatus` | 默认 `full: false`（增量扫描）、不带 `targets` 扫全部；`targets` 和 Subsonic `startScan` 的 `target=<libraryId>:<folderPath>` 同义（`folderPath` 为空即整个库）。正在扫描中返回 `409 scan_in_progress`。 |

#### D. 缺失文件

| 方法与路径 | 权限 | 请求 | 成功回复 | 说明 |
|---|---|---|---|---|
| `GET /sonus/v1/missing` | 管理员 | `?limit&offset&sort(path\|title\|album\|artist\|updatedAt\|size)&order&q` | 分页列表，每项 `{ id, path, title, album, artist, size, duration, suffix, bitRate, updatedAt }` | 仅查询 `media_file.missing = 1`。 |
| `DELETE /sonus/v1/missing/{id}` | 管理员 | 无（验证码经请求头 `X-Sonus-OTP`，兼容 JSON 体 `{ code? }`） | `204 No Content` | 删除单条缺失记录（仅当 `missing = 1`，否则 `404`，不耗验证码），并执行等价 `SQLStore.GC` 清理与统计刷新。要操作者的验证码（决定 5 的延伸，2026-12-01 定）。 |
| `POST /sonus/v1/missing/delete` | 管理员 | `{ all: true, code? }` 或 `{ ids: string[], code? }`（上限 500 个/次） | `{ deleted: i64 }` | 批量或清空全部 `missing = 1` 记录（用 `POST` 避免代理丢弃 `DELETE` 请求体），随后执行等价 `SQLStore.GC` 清理与统计刷新；推 `resourceChanged("missing")` 与 `libraryUpdated`。**要操作者的验证码**（决定 5 的延伸，2026-12-01 定，规则同 3.2 第 8 条）。`ids` 里没有一个是缺失文件时不算被拒绝：照样核对验证码、执行清理，回 `{ deleted: 0 }`。 |

扫描进行中，所有删除缺失文件的请求（单个、按 id、全部）都回 `409 scan_in_progress`（2026-12-01 定；扫描控制查不到状态时，比如 Go 正在重启，或者没有扫描控制，回 `503 upstream_unavailable`）：扫描先在一个阶段把文件标成缺失，下一阶段才把移动过的歌按旧 id 认回来，中间删掉会丢掉它们的播放记录和收藏。是否在扫描看两处：Go 内存里的状态，和媒体库表（Go 的 `ScanInProgress`：`last_scan_started_at` 不是 Go 的零时间；`ScanBegin` 写入、`ScanEnd` 清零）。扫描被中断（容器重启、扫描半途失败）后 Go 内存里显示空闲，但表里还记着，Go 下次启动会接着扫，这时也拒绝。删除的写事务里再看一次表，所以检查之后才开始的扫描要么在删除之前（删除被拒，验证码已用），要么在删除之后。

#### E. 播放器管理

| 方法与路径 | 权限 | 请求 | 成功回复 | 说明 |
|---|---|---|---|---|
| `GET /sonus/v1/players` | 已登录 | `?limit&offset&sort(name\|userName\|client\|lastSeen\|ip)&order&q&userId` | 分页列表，每项 `{ id, name, userId, userName, client, userAgent, ip, lastSeen, transcodingId, maxBitRate, reportRealPath, scrobbleEnabled }` | 管理员可见全部（可按 `userId` 筛选）；普通用户强制过滤 `user_id = 当前用户`，忽略或拒绝他人 `userId`。 |
| `PATCH /sonus/v1/players/{id}` | 已登录 | `{ reportRealPath?: bool, clearTranscoding?: bool }` | 更新后的播放器对象 | 普通用户仅可改自己的（存在但属他人返回 `403`，不存在返回 `404`）；`userId` 不可变；不能改名（见第 2 节第 10 行）。转码只显示，`clearTranscoding: true` 清掉旧限制（置空 `transcoding_id`、`max_bit_rate = 0`），不能新配转码（决定 4）。 |
| `DELETE /sonus/v1/players/{id}` | 已登录 | 无 | `204 No Content` | 普通用户仅可删自己的，管理员可删全部。 |

#### F. 歌单管理（管理员视图）

| 方法与路径 | 权限 | 请求 | 成功回复 | 说明 |
|---|---|---|---|---|
| `GET /sonus/v1/playlists` | 管理员 | `?limit&offset&sort(name\|ownerName\|songCount\|duration\|updatedAt\|public\|sync)&order&q&ownerId&synced` | 分页列表，每项 `{ id, name, comment, ownerId, ownerName, public, songCount, duration, size, path, sync, isSmart, createdAt, updatedAt }` | 管理员跨用户视图，方便排查 `.m3u` 同步歌单与权限归属。 |
| `PATCH /sonus/v1/playlists/{id}` | 管理员 | `{ name?, comment?, public?, sync?, ownerId? }` | 更新后的歌单对象 | `sync: true` 仅当 `path != ""` 允许；修改 `ownerId` 前校验目标用户存在。 |
| `DELETE /sonus/v1/playlists/{id}` | 管理员 | 无 | `204 No Content` | 删除歌单记录（级联删 `playlist_tracks`），和 Go 一样不动 `annotation` 和 `artwork_queue`（见 3.6 第 5 条）。 |
| `GET /sonus/v1/playlists/{id}/export` | 管理员 | 无 | `200` `audio/x-mpegurl; charset=utf-8` | 生成 Extended M3U8（含 `#EXTM3U`、`#PLAYLIST:`、`#EXTINF:` 与媒体库相对/绝对路径，逻辑对齐 Go 的 `ToM3U8`：`server/nativeapi/playlists.go:87–107`）。 |

#### G. 运行态、只读配置与事件流

| 方法与路径 | 权限 | 请求 | 成功回复 | 说明 |
|---|---|---|---|---|
| `GET /sonus/v1/now-playing` | 管理员 | 无 | `{ items: [{ playerId, playerName, client, userId, userName, songId, title, artist, album, albumId, duration, minutesAgo, startedAt }] }` | 直接读 Rust 内存 `server/src/library/playing.rs`（`NowPlaying`）。 |
| `GET /sonus/v1/system` | 管理员 | 无 | `{ version, uptimeSeconds, mode, legacyRetired, webServing, stats: { users, songs, albums, artists, playlists, missingFiles, players }, scan, transcodings, mirror: { enabled }, twoFactorMode }` | 系统概览；`transcodings` 仅列出内置 4 种格式（名称、目标格式、默认码率）。 |
| `GET /sonus/v1/config` | 管理员 | 无 | `{ groups: [{ id, label, items: [{ key, value, source, sensitive }] }] }` | 仅输出显式白名单的生效配置项（扫描、认证策略、会话超时、缓存上限、基础路径、R2 开关等），**绝不输出任何密钥**（`PasswordEncryptionKey`、`JWTSecret`、`JWTPublicSecret`、`SONUS_R2_*` 密钥、`upstream_user_header` 仅显示是否已设置或完全省略）。 |
| `GET /sonus/v1/events` | 管理员 | 无（头带 `X-ND-Authorization`） | `text/event-stream` | 实时事件通道，详见第 5 节。 |

---

### 3.6 写 Go 表的逐列一致性设计（原则 3）

所有写库操作继续复用 `server/src/db.rs` 的单写连接 + `BEGIN IMMEDIATE` 短事务模型、时间格式 `gotime::now_local()`（本地时区，与 Go `time.Now()` 落库格式完全相同）以及 22 字符随机 ID（`server/src/id.rs` `new_random()`）。对照冻结版 Navidrome 代码逐表约定如下：

1. **`user` 与 `user_library`（对照 `persistence/user_repository.go`）**：
   - **唯一性校验**：写入/改名 `user_name` 前在同一 `BEGIN IMMEDIATE` 事务内执行 `SELECT id FROM user WHERE user_name = ?1 COLLATE NOCASE`（Go 层面不区分 ASCII 大小写），重名返回 `409 username_taken`。
   - **密码加密**：复用 `server/src/secrets.rs` 的 `Keys::seal`（AES-256-GCM，密钥派生与 Go `initPasswordEncryptionKey` 及默认密钥完全一致，已在 `create_first_admin` 经真机验证）。
   - **新建用户**：写入全部与 Go `Put` 一致的列：
     `id, user_name, name, email, password, is_admin, last_login_at (NULL), last_access_at (NULL), created_at (now), updated_at (now), scrobble_filter (''), token_epoch (0)`。
     同事务写入 `user_library`：
     - 若 `is_admin = 1`：`INSERT OR IGNORE INTO user_library (user_id, library_id) SELECT ?1, id FROM library`；
     - 若 `is_admin = 0`：`INSERT OR IGNORE INTO user_library (user_id, library_id) SELECT ?1, id FROM library WHERE default_new_users = 1`，和 Go 完全一致。`default_new_users = 0` 时不退回关联唯一库：Go 不会写那一行，Rust 也不写。单库下这一列本来就是 `1`。
   - **更新用户资料/权限**：
     - 仅 `UPDATE` 变更列与 `updated_at = now`，**绝不覆盖 `created_at`、`last_login_at`、`last_access_at`、`password`、`scrobble_filter`、`token_epoch`**。
     - 当 `is_admin` 从 `0` 改为 `1` 时，补执行 `INSERT OR IGNORE INTO user_library (user_id, library_id) SELECT ?1, id FROM library`。
     - 当 `is_admin` 从 `1` 改为 `0` 时，同事务校验 `SELECT count(*) FROM user WHERE is_admin = 1 AND id != ?1`，若为 `0` 则回滚并返回 `403 last_admin`。
   - **改密码 / 重设密码**：
     - 在**单条 SQL**中同时写密文密码与递增纪元（照搬 Go `user_repository.go:137` 的防竞态写法）：
       `UPDATE user SET password = ?1, updated_at = ?2, token_epoch = token_epoch + 1 WHERE id = ?3 RETURNING token_epoch`。
     - 这样并发改密不会互相覆盖旧纪元；若被改的是自己，用返回的最新 `token_epoch` 签发新 JWT 返回。
     - 改自己的密码（`PUT /me/password`）：
       - 要当前密码。代理自动建的账号（密码带 `__NAVIDROME_AUTOGEN__` 前缀）不要，和 Go 一致（`persistence/user_repository.go:328`）。
       - 普通用户改资料和密码受 `EnableUserEditing` 约束（同文件 `:292`）。
       - 网页版改完自己的密码后，Subsonic 的 `md5(password+salt)` 也要用新密码重新算，否则之后所有 Subsonic 请求都报错 40。
   - **删除用户**：
     - 操作者的管理员身份在写事务里再查一次（请求进行中被降权或删掉的管理员不能完成这次写）。
     - 同事务检查 `id != current_user.id`（否则 `403 cannot_delete_self`）以及若目标为管理员则检查剩余管理员数 `>= 1`（否则 `403 last_admin`）。
     - 同事务执行 Go `Delete` 里不靠外键的 `cleanupPluginUserReferences`（`persistence/plugin_cleanup.go:10`）：从插件的用户列表里去掉这个用户，并停用按用户启用的插件，两条 UPDATE 照 Go 原样。
     - 执行 `DELETE FROM user WHERE id = ?1`；因为开启了 `PRAGMA foreign_keys = ON`，`user_library`、`player`、`playqueue`、`annotation`、`bookmark`、`scrobbles`、`playlist`、`sonus_two_factor`、`sonus_recovery_code`、`sonus_enrolment_code`、`sonus_app_password`、`sonus_connect_session` 均按外键级联删除（测试中逐表核验是否有未设外键的表残留并显式清理）。
     - 提交后通知内存里的 `Connect` 模块断开该用户全部 WebSocket 连接。

2. **`library`（对照 `persistence/library_repository.go`）**：
   - 仅支持改名：`UPDATE library SET name = ?1, updated_at = ?2 WHERE id = ?3`。
   - Go 进程内存里的 `libCache`（`persistence/library_repository.go:24`）只缓存 `library.Path`，不缓存 `name`，因此 Rust 改名后 Go `/api/library` 立即读到新名字，无缓存漂移问题。

3. **`media_file` 与缺失文件清理（对照 `core/maintenance.go` 与 `persistence/persistence.go` `GC`）**：
   - 删除条件**严格限定 `missing = 1`**（`DELETE FROM media_file WHERE missing = 1` 或 `WHERE missing = 1 AND id IN (...)`），绝不误删正常曲目。
   - 删除前先记录受影响的 `album_id` 列表。
   - 随后移植 Go `SQLStore.GC` 的全部清理步骤（对应 Go `persistence.go` 的子步骤，保留 GPL-3.0 版权注释）。和 Go 一样每步一个短事务，不包成一个大事务；Go 的 GC 还会删上传的艺人图片文件，也照做：
     1. 清理无曲目的 `album`（`purgeEmpty`）；
     2. 清理无关联的 `artist`（`purgeEmpty`）；
     3. 标记只剩缺失曲目的 `artist`（`markMissing`）；
     4. 清理空 `folder`（`purgeEmpty`）；
     5. 分别清理指向已删 `album` / `artist` / `media_file` / `playlist` 的孤儿 `annotation`；
     6. 清理指向已删 `media_file` 的 `bookmark`；
     7. 清理未被引用的 `tag`；
     8. 清理 `playlist_tracks` 中的孤儿引用，对受影响歌单重新编号 `id = 1..N`、更新 `playlist` 的 `song_count`/`duration`/`size`/`updated_at` 并按需向 `artwork_queue` 入队重绘封面。
   - 和 Go 一样只刷新艺人统计和受影响的专辑（`core/maintenance.go:292`），**不刷新 `library` 的汇总**，留给下次扫描；`album` / `artist` 的播放次数聚合也沿用 Go 的做法。

4. **`player`（对照 `persistence/player_repository.go`）**：
   - 非管理员更新/删除使用原子条件 `WHERE id = ?1 AND user_id = ?2`；若影响 0 行，再查该 `id` 是否存在以区分 `403`（他人播放器）和 `404`（不存在）。
   - 更新时**只改明确传入的列**（`name`、`report_real_path`，以及「清除旧转码」时的 `transcoding_id = ''`、`max_bit_rate = 0`），绝不覆写 `user_id`、`client`、`user_agent`、`ip`、`last_seen`、`scrobble_enabled`。

5. **`playlist`（对照 `core/playlists/rest_adapter.go`、`server/src/library/writes.rs`）**：
   - 仅切换 `public` 和/或 `sync` 且未改 `name`/`comment`/`owner_id` 时，严格遵循 Go `applyFlagsOnly` 行为：**不修改 `updated_at`**（避免让客户端封面缓存无谓失效）。
   - 修改 `name`/`comment`/`owner_id` 时更新 `updated_at = gotime::now_local()`。
   - 修改 `sync = 1` 前强制校验该歌单 `path != ''`（非文件导入歌单不能开 `sync`，返回 `400`）。
   - 删除歌单时只删除 `playlist`（级联删 `playlist_tracks`），和 Go（`core/playlists/playlists.go:155`）及 `server/src/library/writes.rs:567` 一样，不删 `annotation` 和 `artwork_queue`（留给 GC）。
   - 若该歌单有 `uploaded_image` 字段且文件存在，删除规范化后严格位于 `{DataFolder}/artwork/playlist/` 下的对应文件（目录名见 `model/image.go:16`，是单数）；路径不在这个目录下时不删文件，只记一条日志，歌单照常删除。

---

## 4. 扫描控制接口（与阶段 7 的约定）

> 本节为阶段 6 与阶段 7（`HANDOVER-GEMINI-PHASE7-SCANNER.md` 第 5 节）的共享代码契约。

### 4.1 位置与 trait 定义（阶段 6、7 共用的定稿）

定义在 `server/src/scan.rs`（在 `lib.rs` 中以 `pub mod scan;` 暴露）。

- 接口使用标准库 `Pin<Box<dyn Future + Send + '_>>` 保持 **dyn-compatible（对象安全）**，不引入 `async-trait` 新 crate。
- 这是阶段 6 与阶段 7 的共用约定：
  - 阶段 7 的 `docs/scanner.md` 引用这一份，不另外定义；
  - 定稿后形状不再改，要改须两边文档同时改。

```rust
use std::future::Future;
use std::pin::Pin;

use serde::{Deserialize, Serialize};
use tokio::sync::broadcast;

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// 扫描方式：增量（默认）或全量。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ScanKind {
    Quick,
    Full,
}

/// 要扫的一个媒体库文件夹：Navidrome 的 `model.ScanTarget`，Subsonic `startScan` 的
/// `target=<libraryId>:<folderPath>`；`folder_path` 为空即整个库。
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanTarget {
    pub library_id: i64,
    pub folder_path: String,
}

/// 一次扫描请求；`targets` 为空即扫全部媒体库。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanRequest {
    pub kind: ScanKind,
    pub targets: Vec<ScanTarget>,
    /// 谁发起的：已登录调用者的用户名（管理员：Subsonic `startScan` 只许管理员），服务器自己发起
    /// （文件夹监视、定时）时为 None。调用方在 `start` 之前核对此人能否访问每个目标的媒体库；
    /// GoScanController 把这个名字作为用户交给 Go，Go 会再核一次。
    pub requested_by: Option<String>,
}

/// 对外（/sonus/v1/scan、SSE scanStatus）与阶段 7 共享的扫描状态快照。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ScanStatus {
    pub scanning: bool,
    /// 本次（或上次完成）已扫描的曲目数。
    pub count: u64,
    /// 本次（或上次完成）已扫描的文件夹数。
    pub folder_count: u64,
    /// 最近一次扫描完成时间（RFC 3339），从未完成时为 None。
    pub last_scan: Option<String>,
    /// 当前或最近一次扫描的方式；Go 在外部触发时可能未知，允许 None。
    pub scan_type: Option<ScanKind>,
    /// 当前或最近一次扫描只扫了指定的文件夹（Go 的 "quick-selective" / "full-selective"）。
    pub selective: bool,
    /// 已耗时（毫秒）；空闲时为上次耗时或 0。
    pub elapsed_ms: u64,
    /// 阶段 7 可填更细的阶段名（如 "folders" / "missing" / "albums" / "playlists"），阶段 6 Go 实现填 None。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub phase: Option<String>,
    /// 阶段 7 可报本次读标签失败/跳过文件数，阶段 6 固定为 0。
    pub warnings: u64,
    /// 最近一次扫描失败的简要原因，正常时为 None。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScanError {
    /// 已有扫描正在进行（HTTP 409）。
    AlreadyRunning,
    /// 底层扫描器暂不可用（如阶段 6 时 Go 子进程未就绪，HTTP 503）。
    Unavailable(String),
    /// 内部错误（HTTP 500）。
    Internal(String),
    /// 目标解析不了（HTTP 400；Subsonic 错误 0 "Invalid target parameter"）。
    InvalidTarget(String),
    /// 没有这个媒体库，或调用者无权访问（HTTP 404；Subsonic 错误 70 "Library with ID n not found"）。
    UnknownLibrary(i64),
}

/// 扫描控制发出的事件。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScanEvent {
    /// 扫描开始、进度推进、结束或出错（只在变化时发，空闲期不刷屏）。
    Status(ScanStatus),
    /// 一次扫描结束后，曲库确实有歌曲新增、改动或删除；管理页据此刷新统计（SSE `libraryUpdated`）。
    LibraryChanged { library_ids: Vec<i64> },
}

/// 扫描控制抽象：阶段 6 由 GoScanController 实现，阶段 7 由 Rust 扫描器实现。
pub trait ScanController: Send + Sync {
    /// 查询当前扫描状态。
    fn status(&self) -> BoxFuture<'_, Result<ScanStatus, ScanError>>;

    /// 触发一次扫描并立即返回（不等扫描结束），和 Subsonic `startScan` 一样；返回触发后的最新状态。
    fn start(&self, request: ScanRequest) -> BoxFuture<'_, Result<ScanStatus, ScanError>>;

    /// 订阅扫描事件（供 /sonus/v1/events SSE 与 Subsonic 转发）。
    fn subscribe(&self) -> broadcast::Receiver<ScanEvent>;
}
```

和 Subsonic 衔接的三条约定（阶段 6、7 一样）：
- Subsonic 适配层解析 `target` 和 Go 的 `model.ParseTargets`（`navidrome/model/scanner.go:44`）完全一样：
  - 每项去掉首尾空白，空项跳过；
  - 在第一个冒号处切开，库 id 要能解析且大于 0；
  - 只有一个目标、路径为空、库也只有一个时，等于扫全部（同 `library_scanning.go`）。
- `getScanStatus` 的 `scanType` 照 Go 的字符串回：`quick` / `full`，`selective` 时加 `-selective`。
- `getScanStatus` 的 `elapsedTime` 是纳秒（Go 发的是 `int64(time.Duration)`），由 `elapsed_ms` 换算，所以只精确到毫秒。

### 4.2 阶段 6 实现：`GoScanController`

- **调用通道**：直接调冻结版 Go 的两个接口：
  - `http://127.0.0.1:<port>{base_path}/rest/startScan`，参数 `fullScan=true|false`，每个目标一个 `target=<libraryId>:<folderPath>`，外加 `f=json&v=1.16.1&c=sonus-admin`；
  - `/rest/getScanStatus`，参数 `f=json&v=1.16.1&c=sonus-admin`。
  - **为什么只走 `/rest`**：旧界面的扫描按钮本来就调 `startScan`（Go 没有 `/api/library/{id}/scan`），而且退役开关会阻断 `/api`，`/rest/*` 在阶段 7 之前一直保留。所以即使先退役旧界面，扫描按钮和进度显示照样可用。
  - **认证方式**：使用网关已经配置好的秘密内部头 `upstream_user_header`，仅网关进程在 `127.0.0.1` 回环上调用，绝不对外暴露。
    - `startScan`：填 `requested_by`；为 None 时填 id 最小的管理员。
    - 后台轮询 `getScanStatus`：没有发起人，一律填 id 最小的管理员。
  - **会多出播放器记录**：Go 对每个 Subsonic 请求都登记播放器（`getPlayer`，`navidrome/server/subsonic/api.go:180`），所以发起过扫描的管理员、以及用来轮询的那位管理员，各会多一条客户端为 `sonus-admin` 的播放器记录，最多一人一条（`FindMatch` 按用户和客户端复用）。这没法避免：管理区的播放器页不显示 `client = 'sonus-admin'` 的行，旧界面里看得到（等退役）。
  - **并发保护**：`start()` 前先读状态，若 `scanning == true` 直接返回 `Err(ScanError::AlreadyRunning)`。
- **进度驱动与防刷屏**：
  - 正式服务器**没有定时扫描**，新歌靠 Go 的文件夹监视触发增量扫描（见文首）；监视触发的扫描往往几秒就结束。
  - 维护一个内存 `broadcast::Sender<ScanEvent>`（容量 32）和最近一次 `ScanStatus` 快照。
  - **按需轮询**：仅当存在至少 1 个活跃订阅者（有管理员打开管理页），或刚触发过 `start()` 且仍在扫描时，后台任务才轮询 `getScanStatus`：扫描进行中每 **1 秒** 查一次，空闲时每 **15 秒** 查一次；无人打开管理页且空闲时**零轮询**。
  - **变化去抖**：仅在 `scanning` 切换，或扫描中 `count` / `folder_count` 发生变化时，才推送 `ScanEvent::Status`。
  - **曲库变化**：几秒就结束的扫描，15 秒一次的轮询看不到「扫描中 → 结束」，所以不靠这个切换来判断。改为每次轮询比较 `getScanStatus` 的 `lastScan`，并比较 `library` 表的 `last_scan_at` 和歌曲数。任一变了，且歌曲数或 `library.updated_at` 有变化，就发 `ScanEvent::LibraryChanged`。

### 4.3 阶段 7 替换方式

阶段 7 的 Rust 扫描器只需实现 `ScanController`：
- `start()` 唤醒 Rust 扫描器主循环（正在扫描则返回 `Err(ScanError::AlreadyRunning)`），按 `targets` 只扫指定文件夹；
- 扫描器各阶段（扫文件夹、处理缺失、刷新专辑、导入 `.m3u` 歌单）直接推送真实进度与 `phase` / `warnings`（零轮询）；扫描结束且有变化时推 `ScanEvent::LibraryChanged`；
- 网关启动时按阶段 7 的开关把 `Arc<dyn ScanController>` 换成 Rust 实现，Subsonic 的 `startScan` / `getScanStatus` 也调用同一实例；
- `/sonus/v1/scan`、SSE 和网页管理页面无需改动，因为曲库变化事件就在接口里，由每个实现自己发。

---


## 5. 实时事件通道设计

### 5.1 需要推送的事件

所有事件均为 JSON 载荷，经 `GET /sonus/v1/events` 下发给已鉴权的管理员页面：

| 事件名（SSE `event:`） | 触发时机 | 载荷示例 |
|---|---|---|
| `serverInfo` | 建连成功后立刻发送首帧 | `{ version, legacyRetired, scan: ScanStatus, nowPlayingCount }` |
| `scanStatus` | 扫描开始、进度推进、结束或出错 | `ScanStatus` |
| `libraryUpdated` | `ScanEvent::LibraryChanged`（扫描结束且曲库有变化，由扫描控制的实现发出，见 4.1）、库改名、清理缺失文件 | `{ totalSongs, totalAlbums, totalArtists, totalMissingFiles, updatedAt }` |
| `nowPlaying` | Rust `library/playing.rs` 活跃播放变化（节流合并，最多 1 次/秒） | `{ count }` |
| `resourceChanged` | 任意管理写操作成功（用户、播放器、歌单、缺失文件、库） | `{ resource: "users"\|"players"\|"playlists"\|"missing"\|"library", action: "created"\|"updated"\|"deleted", id? }` |
| `sessionRevoked` | 当前连接所属用户被删号、降权或重设密码 | `{ reason: "deleted"\|"demoted"\|"password_changed" }`（随后服务端主动关闭该流） |
| `resync` | 慢客户端触发 `broadcast::RecvError::Lagged` 丢消息 | `{ reason: "lagged" }`（前端重新拉取当前页数据） |
| 心跳注释 | 每 20 秒无事件时发送 `: keepalive\n\n` | 纯注释行，维持反向代理与浏览器连接存活 |

### 5.2 选型：SSE（不选 WebSocket）

选用 **SSE（`text/event-stream`）**，理由如下：

1. **单向推送契合场景**：管理页只需接收服务器状态推送，所有控制操作走标准 HTTP REST，本身不需要全双工协议。
2. **与 Sonus Connect v2 清晰隔离**：Connect v2 WebSocket 面向所有普通听歌设备、走 Subsonic 凭据且有独立心跳与房间状态；管理事件只面向打开管理区的管理员、走网页会话 JWT，拆开后安全边界最干净。
3. **零新增依赖**：复用 `server/Cargo.toml` 已有的 `hyper` + `http_body_util::StreamBody` + `tokio::sync::broadcast`，不需要再引入额外通道框架。
4. **反向代理友好**：纯 HTTP 流响应（附带 `Content-Type: text/event-stream; charset=utf-8`、`Cache-Control: no-cache, no-transform`、`X-Accel-Buffering: no`），在 Nginx / OpenResty / Cloudflare 与 HTTP/2 下无需特殊 Upgrade 透传配置。
5. **规避 `EventSource` 的 `?jwt=` 泄露缺陷**：浏览器的原生 `EventSource` 无法自定义请求头（Navidrome 旧界面因此被迫把 JWT 拼在 `/api/events?jwt=...` URL 里）。Sonus 网页版统一改用 **`fetch()` + `response.body.getReader()`** 解析 SSE 文本流（约 40 行纯 JS），将 JWT 放在 `X-ND-Authorization: Bearer <token>` 请求头中发送，彻底杜绝令牌泄露到 URL、代理日志与浏览器历史，并自带指数退避重连（1s → 2s → 4s → 最大 30s，收到 `401`/`403` 立即停连并提示重新解锁会话）。

### 5.3 阶段 7 之前的扫描进度来源与资源上限

- **阶段 7 之前**：由第 4.2 节的 `GoScanController` 经内部 `/rest/getScanStatus` 按需轮询驱动，写入同一个 `broadcast` 通道。
- **阶段 7 之后**：无缝切换为 Rust 扫描器直接推送。
- **连接和内存上限**：单用户最多 8 条并发 SSE 连接、全服最多 64 条；单条连接在发送端维护有界队列，客户端读取滞后时发 `resync` 而不堆积内存；每 60 秒复查一次该连接对应用户是否仍存在、仍为管理员且 `token_epoch` 未变，失效则推 `sessionRevoked` 后立刻断开。

---

## 6. 新网页界面管理页面设计

### 6.1 设计原则

- **复用现有版式与组件库**：全部沿用 `web/vendor/creeperux-gui`（`UI.createButton`、`createSwitch`、`createSelect`、`createSegmented`、`createSearchField`、`toast` 等）与现有 `.cm-settings` / `.cm-set` / `.cm-facts` / `.cm-login-form` 样式语言，**不修改 `vendor/creeperux-gui`**。
- **遵循 `web/README.md` 分层**：页面只调用 `web/src/api/sonus.js` 暴露的契约函数，不直接拼 `fetch` URL；新增中英文文案统一放进 `web/src/strings.js`。
- **不重做已有流程**：`#/account` 的两步验证与应用密码、`#/device` 的设备登录批准保持原样运行。

### 6.2 现有页面的最小增量补齐

1. **`#/login`（`web/src/views/login.js`）**：
   - 在已确定服务器地址（含同源部署 `same-origin`）时调用 `GET /sonus/v1/bootstrap`（失败静默降级，兼容非 Sonus 服务器）。
   - 若返回 `firstTime === true`，切换展示「初始化服务器：创建首个管理员」表单，提交 `POST /auth/createAdmin`，随后直接进入已有的首次管理员 2FA 绑定面板（使用返回的 `sonus-2fa-first-admin` setup token，无需绑定码）。
2. **`#/account`（`web/src/views/account.js`）**：
   - 保留已有的「两步验证」「应用专用密码」「在浏览器中登录」三个区块；
   - 新增「个人资料与密码」区块（调 `GET/PATCH /sonus/v1/me`、`PUT /sonus/v1/me/password`；`canEditProfile === false` 时显示只读提示）；
   - 新增「我的播放器」区块（调 `GET/PATCH/DELETE /sonus/v1/players`，让普通用户也能管理自己的设备）；
   - 当 `auth.session?.isAdmin === true` 时，在页面顶部展示「进入服务器管理」直达按钮（`#/admin/overview`）。
3. **`#/settings`（`web/src/views/settings.js`）**：
   - 在「账号」区块的「账号与安全」旁，仅当确认当前服务器支持 `sonusAdmin` 且当前用户为管理员时，显示「服务器管理」入口链接（`#/admin/overview`）。普通用户完全看不到该入口。
   - **如何获知当前用户是否为管理员**：已解锁网页会话时直接读 `auth.session.isAdmin`；页面刚刷新、尚未解锁网页会话时，通过只读 Subsonic `getUser`（当前用户的 `adminRole`）作为 UI 展示提示（零安全信任：即便普通用户手动输入 `#/admin/users`，解锁后会立即被 `/sonus/v1` 的 403 与前端守卫拦住，不展示任何管理内容）。

### 6.3 新增管理区页面与路由

在 `web/src/views/index.js` 注册 `admin` 路由，二级路径交给 `web/src/views/admin/shell.js` 分发（与 `#/album/:id` 现有 hash 路由机制完全兼容，无需改动主壳层）：

| 路由 | 模块文件 | 页面职责 | 关键操作 |
|---|---|---|---|
| `#/admin` / `#/admin/overview` | `views/admin/overview.js` | 概览、媒体库与扫描 | 曲库/用户/播放器计数卡、媒体库路径展示与改名、增量扫描/全量扫描按钮与实时进度条、当前正在播放列表 |
| `#/admin/users` | `views/admin/users.js` | 用户管理（**6a 先行**） | 搜索与分页列表；新建用户（可勾选同时生成 2FA 绑定码）；编辑用户名/显示名/邮箱/管理员开关；重设密码；删除用户；集成单用户 2FA 状态、签发绑定码与重置（调用 `/auth/2fa/users/{id}*`） |
| `#/admin/missing` | `views/admin/missing.js` | 缺失文件 | 按路径/标题搜索分页列表；勾选批量删除；一键清空全部缺失记录（带二次确认）；每次删除都要输入管理员的验证码（2026-12-01 定）；扫描进行中删除会回 409，要提示等扫描结束；前端导出 CSV |
| `#/admin/players` | `views/admin/players.js` | 播放器管理 | 全站播放器列表（按用户/客户端筛选）；`reportRealPath` 开关、删除（不能改名）；转码设置只显示，有旧限制时给「清除」按钮（决定 4）；不显示扫描用的 `sonus-admin` 播放器 |
| `#/admin/playlists` | `views/admin/playlists.js` | 歌单管理 | 全站歌单列表（突出 `.m3u` 文件路径与 `sync` 标识）；编辑名称/备注/`public`/`sync`/转让拥有者；导出 M3U8；删除 |
| `#/admin/settings` | `views/admin/settings.js` | 服务器设置 | 分组展示白名单生效配置与来源（默认 / 配置文件 / 环境变量），脱敏项只标「已配置」；只看不改（决定 3） |
| 公共外壳 | `views/admin/shell.js` | 管理区布局与会话门禁 | 复用 `sessionGate` 解锁网页会话 + 校验 `isAdmin`；渲染管理子导航与顶部实时扫描状态条；统一管理 `/sonus/v1/events` SSE 生命周期（切出 `#/admin/*` 自动断开，不常驻浪费连接） |

`web/src/api/sonus.js` 扩展 `createAdminApi(server)`，与 `createAuthApi(server)` 共享同一个内存 `sessions` Map：
- 任何 `/sonus/v1` 响应带有 `X-ND-Authorization` 头时自动更新内存 token；
- 收到 `401` 自动清空会话并通知外壳退回 `sessionGate`；
- 内置 `connectAdminEvents(server, { onEvent, onAuthError })`（基于 `fetch` + `ReadableStream`）。

### 6.4 手机宽度（`≤ 600px`）显示方案

沿用 `web/src/styles.css` 现有的 `--cm-phone` 窄屏断点（`≤ 600px`）：

- **子导航**：桌面端为管理页顶部标签栏（或左栏内联菜单）；手机宽度下变为顶部横向可滑动分段条（`overflow-x: auto; scrollbar-width: none; scroll-snap-type: x proximity`），不挤占内容宽度。
- **表格转卡片**：用户、缺失文件、播放器、歌单在宽屏用紧凑表格展示；在 `≤ 600px` 下用纯 CSS（`@media (max-width: 600px)`）切换为单列堆叠卡片——首行展示主标题与关键状态徽章（如「管理员」「2FA 已开」「已同步」），次行展示紧凑元数据，底部放全宽或等宽操作按钮（最小触控尺寸 44×44 px），不出现横向滚动条。
- **表单与确认区**：所有弹窗/内联编辑表单在窄屏下改为单列 100% 宽度，底部留足避开手机底栏（`cm-phone`）的安全边距。
- **扫描进度条**：吸顶精简单行条，扫描中显示进度数字与动画条，空闲自动收起。

---

## 7. 网页版由 Rust 服务器同源提供

### 7.1 打包与目录配置

- **现状**：`server/Dockerfile` 当前仅构建 Rust 二进制和拷贝 Navidrome 二进制（`.github/workflows/server.yml` 里构建上下文为 `server`），镜像内尚未包含 `web/`。
- **改造方案**：
  - 将镜像构建上下文改为仓库根目录 `.`（`dockerfile: server/Dockerfile`，`.dockerignore` 排除 `desktop/`、`android/`、`tools/fixtures/.work/` 等无关目录），最终运行阶段 `COPY web /app/web`。
  - 新增环境变量 `SONUS_WEB_DIR`（遵循网关自有配置 `SONUS_*` 约定）：
    - 显式设置时从该目录提供静态文件；
    - 未设置时自动检查 `/app/web` 是否存在 `index.html`，存在则启用，不存在则仅跑 API 网关（方便本地 `cargo test` 与开发期不带静态目录启动）。

### 7.2 路径方案与 `/app/` 过渡期并存

- **采用方案 A（主人 2026-11-30 定，第 10 节决定 2）：新界面直接挂在 `{base_path}/`（根路径），旧界面过渡期留在 `{base_path}/app/`**
  - `{base_path}/`、`{base_path}/index.html`、`{base_path}/config.js`、`{base_path}/src/*`、`{base_path}/assets/*`、`{base_path}/vendor/*` 由 Rust 直接提供（精确前缀匹配，不干扰 `/rest/*`、`/auth/*`、`/api/*`、`/sonus/v1/*`、`/share/*`、`/app/*`）。
  - 过渡期内（`SONUS_RETIRE_LEGACY_UI=false`），`{base_path}/app` 和 `{base_path}/app/*` 依然透传给 Go，主人可以随时打开 `/app/` 对照旧界面或应急操作；直接访问域名根路径则立刻打开新的 Sonus 网页版。
  - **备选方案（方案 B）**：过渡期新界面先挂 `{base_path}/web/`，根路径 `/` 保持 Navidrome 原来的 302 跳转到 `/app/`，等退役开关打开时再把 `/` 切到新界面。主人选了方案 A（决定 2），方案 B 不做。

### 7.3 动态 `config.js` 与 `verificationPath` 衔接

- **动态 `config.js`**：
  - `web/src/api/config.js` 已原生支持 `SONUS_CONFIG = { server: 'same-origin', base: '...' }`。
  - Rust 拦截 `{web_mount}/config.js`，按当前生效的 `base_path` 动态返回：
    ```js
    window.SONUS_CONFIG = { server: 'same-origin', base: '<JSON-escaped base_path>' };
    ```
  - 这样镜像里的 `web/config.js` 无需修改，也完美适配非根路径 `ND_BASEURL=/music` 部署。
- **`verificationPath` 衔接（重要细节）**：
  - 目前 `server/src/auth/mod.rs` 的 `device_start` 硬编码返回 `"{base_path}/app/#/device?code=..."`，且旧界面检查 `tools/contract/web-ui.check.mjs` 也校验 `/app/#/device`。
  - 主人定的（决定 2）：新网页一上线（6d），`verificationPath` 就指向 `{base_path}/#/device?code=...`，不等退役。新网页已有批准页，两套批准页调的是同一套 Rust `/auth/device/*` 接口。
  - 同一个 PR 里改掉还断言 `/app/#/device` 的测试：
    - Android 的 `DemoServerTest`、`RedirectTest`；
    - `tools/contract/web-ui.check.mjs`。

### 7.4 静态文件安全、缓存头与安全响应头

- **路径安全**：
  - 仅接受 `GET` 和 `HEAD`（其余返回 `405`）；
  - 仅放行固定前缀和文件（`/`、`index.html`、`config.js`、`src/**`、`assets/**`、`vendor/**`），禁止列目录，未知文件返回 `404`（因为路由在 `#/...` hash，绝不做盲目回退 `index.html`）；
  - 对 URL 路径先做字节级净化（拒绝 `..`、反斜杠 `\`、空字节 `\0`、控制字符、隐藏文件 `.` 开头），拼路径后再用 `std::fs::canonicalize` 校验结果严格位于规范化后的 `web_dir` 之下（阻断任何逃逸符号链接），且仅打开普通文件（`is_file()`）。
- **缓存头**：
  - `config.js`：`Cache-Control: no-store`（随环境变量变化）；
  - `index.html` 与 `src/**/*.js`、`src/**/*.css`：`Cache-Control: no-cache` + 强 `ETag`（文件大小 + 修改时间哈希，支持 `If-None-Match` → `304 Not Modified`）。因为 `web/` 是无构建工具的原生 ESM，不带文件名 hash，用 `no-cache` + `ETag` 既省带宽又避免升级容器后浏览器混用新旧模块；
  - `vendor/**`、`assets/**`：同样 `Cache-Control: no-cache` + `ETag`。这些文件名也不带哈希，缓存一天会让升级后新旧文件混用。
- **安全响应头**：
  - `X-Content-Type-Options: nosniff`；
  - `X-Frame-Options`（遵循 `HTTPHeaders.FrameOptions`，默认 `DENY`）；
  - `Referrer-Policy: no-referrer`；
  - `Content-Security-Policy`：`default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob: https://*.r2.cloudflarestorage.com; media-src 'self' blob: https:; connect-src 'self' ws: wss: https:; object-src 'none'; base-uri 'self'; frame-ancestors 'none'`（兼容 2FA 二维码 `data:image/png`、封面 `blob:`、R2 镜像外链音频与 Connect WebSocket）。

---

## 8. 退役旧界面的开关

新增环境变量 **`SONUS_RETIRE_LEGACY_UI`**（布尔值，解析规则与 `server/src/config.rs` 的 `parse_bool` 一致，**默认 `false`**）。

### 8.1 开关关闭与开启的行为对照

| 路径 / 能力 | `SONUS_RETIRE_LEGACY_UI=false`（默认，过渡期） | `SONUS_RETIRE_LEGACY_UI=true`（退役旧界面） |
|---|---|---|
| `{base_path}/api` 与 `{base_path}/api/*` | 透传给 Go（旧界面与旧契约测试照常工作） | **网关直接拦截返回 `404` JSON**（`{"error":"Legacy API retired","code":"not_found"}`），请求绝不到达 Go |
| `{base_path}/app` 与 `{base_path}/app/` | 透传给 Go（打开 React 旧界面） | 返回 `302 Found` 跳转到 `{base_path}/`（避免老书签失效） |
| `{base_path}/app/*`（旧界面静态资源与子路径） | 透传给 Go | 网关直接拦截返回 `404`（不达 Go） |
| `{base_path}/share` 与 `{base_path}/share/*`（分享页和它的资源、m3u、播放、下载，以及 `/share/img/` 公开图片） | 透传给 Go | **网关直接拦截返回 `404` JSON**（`{"error":"Sharing retired","code":"not_found"}`），不达 Go（2026-12-02 主人定，见 8.4） |
| `{base_path}/`（新网页版，方案 A） | 由 Rust 提供新网页版 | 由 Rust 提供新网页版 |
| `{base_path}/sonus/v1/*` | 正常提供 | 正常提供 |
| `{base_path}/auth/*` | 正常提供 | 正常提供 |
| `POST /auth/device/start` 的 `verificationPath` | 新网页上线起就指向 `{base_path}/#/device?code=…`（决定 2） | 指向 `{base_path}/#/device?code=…` |
| `{base_path}/rest/*`（未搬完的 Subsonic 兜底与 Go 扫描器） | 照常工作 | **照常工作**（直到阶段 7、阶段 8 完成） |
| 扫描控制（`GoScanController`） | 经内部 `/rest/startScan` 与 `/rest/getScanStatus` 工作 | **照常工作**（不依赖 `/api`） |
| `GET /sonus/v1/bootstrap` / `system` | `legacyRetired: false` | `legacyRetired: true` |

### 8.2 回退方法

开关不修改任何数据库表结构或数据。如退役后发现任何遗漏，只需在容器配置中将 `SONUS_RETIRE_LEGACY_UI` 设为 `false`（或移除该环境变量）并重启容器，旧界面 `/app/` 和 `/api` 立即恢复。

退役后，旧界面的 Service Worker（作用域 `/app/`）还留在浏览器里。它先走网络，`/app/` 的 302 照样有效，影响很小。

### 8.3 6d 的实现说明（2026-12-01）

第 7、8 节照做。下面是文档没写到、实现时定下的细节（都是技术细节，不是主人的决定）。代码在 `server/src/web.rs`，说明见 `server/README.md` 的 “The web client” 和 `server/SECURITY.md`。

- **图标**：网页引用的 `./assets/icon-*.png` 在仓库根目录的 `assets/`，不在 `web/` 里。
  - 镜像把它们复制到 `/app/web/assets/`。
  - 直接用仓库里的 `web/` 当 `SONUS_WEB_DIR` 时，用旁边的 `assets/`。但只有里面有 `icon.svg`（确实是图标文件夹）才用，免得把旁边别的 `assets/` 也放出去。
- **只伺服这些类型**：`html js css json svg png ico` 和字体。`vendor/` 里的 `README.md`、`.ts`、`VERSION` 等不对外。
- **没有斜杠的基础路径**：`{base_path}`（例如 `/music`）302 跳到 `{base_path}/`。
- **CSP 加了 `form-action 'self'`**：表单只能提交回本源。HSTS 不由网关发，交给前面的反向代理（HTTPS 本来就在那里）。
- **frame-ancestors 跟着 `HTTPHeaders.FrameOptions`**：`SAMEORIGIN` 对应 `'self'`，其他一律 `'none'`（包括浏览器不认的 `ALLOW-FROM`）。这样两个头不会互相打架，也不会比文档的规定更松。
- **退役开关也看规整后的路径**：除了 `/api`、`/app` 原样的写法，还会解码、合并 `//`、处理 `.` 和 `..` 再判断一次。所以 `//api/user`、`/%61pi/user`、`/rest/../api/song` 也挡住。规整后的读法 Navidrome 自己不用，这只是多一层保险。
  - 路径和基础路径都按三种读法认：原样的；只解码、`.` 和 `..` 原样留着的；解码并规整后的。
    - 第二种就是 Navidrome 的路由在请求按标准方式编码时的读法，例如把 `/m%C3%BAsica` 读成 `/música`。
    - 所以需要编码的 `BaseURL`（例如 `/música`），或把字母写成编码的 ASCII 基础路径（`/m%75sic`），都绕不过开关。
- **`SONUS_WEB_DIR` 设错时照常启动，只记错误（2026-12-02 主人定，「照常启动只记错」）**：
  - 开关关着时，`SONUS_WEB_DIR` 指的文件夹不存在或没有 `index.html`，启动时在日志里写清楚错误，服务器照常运行。
  - `/rest`、`/auth`、`/sonus/v1`、Connect、播放库和旧界面 `/app/` 都照常；新网页的路径一律回 404，写着「Web client not available」。
  - 开关开着而没有网页可伺服时，仍然拒绝启动：否则 `/app/` 会把浏览器送到 Navidrome 的 `/`，又被送回 `/app/`，来回跳。
- **批准链接**：
  - 伺服新网页时，`verificationPath` 是 `{base_path}/#/device?code=…`（决定 2）。
  - 没有伺服时（没设 `SONUS_WEB_DIR` 且镜像里没有，或者设错了），仍是旧界面的 `{base_path}/app/#/device?code=…`，批准照样能用。
  - 新网页的登录页拼这个链接时，不再把基础路径加两次（以前在 `BaseURL=/music` 下会变成 `/music/music/#/device…`）。
  - 登录页只认服务器自己源上的 http(s) 链接。服务器回的如果是别的网站、`javascript:` 或 `//别的主机`，就改用这台服务器上新网页的批准页 `{服务器}/#/device?code=…`。这对单独部署、连别人服务器的网页版有意义。
- **同源的影响（交给退役前的独立安全审查）**：
  - `/` 的新网页和 `/app/` 的旧界面是同一个源，Navidrome 的 `/share/…` 页面也是。
  - 所以其中任何一个页面上的脚本，都能读到另一个的 localStorage：新网页的 `sonus.login`（能用的 Subsonic token+salt 或 API 密钥），旧界面的管理员令牌。
  - 6d 之前，新网页在另一个源上，没有这个问题。新网页的 CSP 只管 `web.rs` 发出的页面，管不到旧界面和分享页。
  - 打开退役开关就去掉了旧界面和 `/share` 下的一切（8.4）。
- **测试**：
  - `server/tests/web.rs`（路径、缓存头、安全头、退役开关）；
  - `tools/contract/web-served.test.mjs`：在冻结的 Go 前面真的跑起来，用无头浏览器在同源下登录、播放、进管理区，确认没有 CSP 拦截；
  - 镜像的冒烟测试 `server/ci/smoke.sh`。

### 8.4 6d 留下的两个产品选择（2026-12-02 主人定）

- **旧界面不加去新网页的入口（「按建议定」）**：`/app/` 原样保留，网关不改写 Navidrome 的页面，不加横幅也不加链接。
- **`/share` 跟 `/app/` 一起关，全部关掉（主人在得知 `/share/img/` 是什么之后定的，「全部关掉」）**：
  - 开关打开时，`{base_path}/share` 和下面的一切都由网关回 404 JSON（`{"error":"Sharing retired","code":"not_found"}`），不到 Navidrome。包括分享页和它的资源、m3u、`/share/s/` 播放、`/share/d/` 下载，也包括 `/share/img/` 的公开图片。
  - 路径同样会解码、规整后再判断一次，和 `/api`、`/app/` 一样。开关关着时一切照旧。
  - 理由：分享在决定 1 里已经砍掉；分享页和新网页同一个源。（分享页的资源是 Navidrome 从 `/share/*` 自己提供的，不靠 `/app/`，所以只关 `/app/` 时分享页其实还能打开。）
  - 代价：`/share/img/` 是 Navidrome 的公开图片地址，Subsonic 接口里的 `artistImageUrl`（getArtists、getArtist、search3、getStarred2）以及 getArtistInfo*、getAlbumInfo* 的图片链接都指向它，Rust 曲库自己写的 `artistImageUrl` 也是（`server/src/library/links.rs`）。开关打开后这些链接一律 404，第三方 Subsonic 客户端拿不到歌手图。Sonus 自己的三个客户端不用这些链接。
  - 生成这些链接的代码不动（`links.rs` 和 Go 的 `core/publicurl`）。阶段 8 移植 `getArtistInfo2`（Deezer 图片）时再处理歌手图（`docs/server-roadmap.md`）。

---

## 9. 分步实施、安全与测试计划

### 9.1 叠放 PR 拆分

| 步骤 | 分支 | 范围 | 依赖 |
|---|---|---|---|
| **第 0 步（本 PR）** | `gemini/phase6-step0` | 本设计文档 `docs/sonus-admin.md`（无功能代码） | 无 |
| **第 1 步（6a）** | `gemini/phase6-step1` | `/sonus/v1` 骨架（路由、JWT 鉴权与实时查库、滑动续期、防 CSRF、限流、64 KiB 上限、错误格式、分页）、`bootstrap`/`me`/`me/password`、用户管理全部 CRUD 接口、网页「用户」页与 `#/account` 改密补齐、集成与安全测试、`server/SECURITY.md` 更新 | **第 0 步交回后即可开工**（不受待定事项影响） |
| **第 2 步（6b）** | `gemini/phase6-step2` | `server/src/scan.rs`（`ScanController` + `GoScanController`）、媒体库、扫描、缺失文件（含 `GC`）、播放器、歌单管理与导出、正在播放、系统概览、只读配置、SSE `/sonus/v1/events` | 第 1 步复审通过后（第 10 节已定） |
| **第 3 步（6c）** | `gemini/phase6-step3` | 网页其余管理页面（概览与扫描、缺失文件、播放器、歌单、设置）、管理外壳与 SSE 联动、`#/login` 首次建管理员、手机宽度样式与 `tools/check-web.mjs` 检查 | 依赖 6b |
| **第 4 步（6d）** | `gemini/phase6-step4` | Rust 同源静态托管（`SONUS_WEB_DIR`、动态 `config.js`、安全头与缓存头）、Dockerfile 调整、`SONUS_RETIRE_LEGACY_UI` 开关与契约测试、`server/SECURITY.md` 终稿更新 | 依赖 6c |

### 9.2 安全测试矩阵与 `server/SECURITY.md`

每个新增的 `/sonus/v1` 接口必须在 `server/tests/` 具备以下自动化用例，并同步更新 `server/SECURITY.md` 新增「`/sonus/v1` 管理接口与同源网页托管」章节：

- **认证拦截**：无令牌 `401`、伪造/过期/非 HS256 令牌 `401`、`sonus-2fa-setup` 与 `sonus-2fa-first-admin` setup token `401`、密码变更后旧 `token_epoch` `401`。
- **防 CSRF 拦截**：
  - 仅带 `Cookie: jwt=...` 或 `?jwt=...`（不带 `X-ND-Authorization`）必须返回 `401`；
  - 只带受信代理的用户头（ExtAuth），或打开 `DevAutoLoginUsername`、不带令牌，必须返回 `401`；
  - 带正文但 `Content-Type` 不是 `application/json`（如 `text/plain` 表单）必须返回 `415`；
  - 不带令牌的应答没有 `X-ND-Authorization` 续期头；续期出来的令牌保留原 `aud`。
- **非管理员拒绝（每管理接口必测）**：普通用户调任意管理员接口返回 `403`；原本是管理员但数据库中刚被降权（JWT 仍带旧 `adm: true`）立即返回 `403`；刚被删除的用户立即返回 `401`。
- **防越权与防锁死**：
  - 普通用户改/删他人播放器返回 `403`；
  - 尝试自删、降自己或降/删最后一个管理员返回 `403`；
  - 用管理员路由改自己的密码返回 `403 use_me_password`。
- **高危操作的验证码**：决定 5 的五种操作和删除缺失文件（2026-12-01 追加），在操作者开了两步验证时，缺码或错码都返回 `403` 并计入 `wrong_codes` 错码锁定，带对的码才执行；操作者没开两步验证时不要求。
- **输入与资源边界**：超过 64 KiB 请求体返回 `413`；非法 `sort`/`order`/`limit`/`offset` 返回 `400`；静态托管路径穿越（`../`、`%2e%2e`、符号链接逃逸）返回 `404`/`400`；退役开关开启时 `/api/*` 与 `/app/*` 绝不到达 Go。

### 9.3 兼容性与回归验证

每个代码 PR 交回前执行（测试服务器优先用系统分配的空闲端口，必须指定时只用 **5100–5149**；4700–4899 是协调会话演示服务器的随机端口范围，不碰。静默运行，不碰模拟器与 Windows 验收）：

- `cargo fmt --check`、`cargo clippy --no-default-features --all-targets -- -D warnings`、`cargo test --no-default-features --no-fail-fast`；
- 真实 Go 对比测试：Rust 写 `user`、`library`、`media_file`（清理缺失）、`player`、`playlist` 后，用冻结版 Go Navidrome 的 `/api` 读回并逐字段核对一致；
- 既有契约与安全测试零退步：`tools/contract/run.mjs --through-gateway`、`gateway.test.mjs`、`auth-routes.test.mjs`、`security/findings.test.mjs`、`security/hardening.test.mjs`、`web-ui.check.mjs`（退役开关关着时旧界面照常可用）；
- 网页检查：`node --test web/test/*.test.mjs` 与 `node tools/check-web.mjs --only=edge`（新增管理页检查项）；
- 许可证：凡参照 Navidrome 逻辑移植的 Rust 文件（如 `user`、`missing`/`GC`、`playlist`、`player`），文件头统一保留 Navidrome 的 GPL-3.0 版权说明。

---

## 10. 主人的决定（2026-11-30 逐条定）

6 条都选 A，协调会话审查补充的几条也一并采纳：

1. **第一版管理功能：按清单全做（A）。**
   - 删用户前提示「他的歌单会一起删」，并能先把歌单转给别人。
   - 播放器的 `reportRealPath`：搬，就是一个开关。
   - 播放器不能改名（2026-12-01 定）：设备下次请求时名字会被改回「客户端 [浏览器]」，改了也留不住。
2. **新网页放在根路径 `/`，旧界面留在 `/app/`（A）。**
   - App 用的「在浏览器中登录」批准链接一上线就指向新网页（`/#/device`，新网页已有批准页），不等退役。
   - 同时改 Android 的 `DemoServerTest` / `RedirectTest` 里对 `/app/#/device` 的断言。
3. **设置页只看不改（A）。**
4. **播放器的转码设置只显示，有旧限制时给「清除」按钮（A）。**
5. **高危操作再输一次验证码（A）。**
   - 适用于：删用户、重设别人密码、把人升为管理员，加上「新建管理员」和「新建时生成绑定码」。
   - 2026-12-01 追加：**删除缺失文件**（单个、按 id、全部）也要验证码，规则相同（验证码最后核对，在请求体、扫描和目标检查之后；两步验证为必须时，没开两步验证的管理员一律拒绝；错码和 `/auth` 的一起计数）。只给「全部」加码不够：偷来的会话可以分页列出缺失文件，再按 id 每次 500 个、每分钟 60 次地删光。按 id 删时，id 里没有一个是缺失文件也不算被拒绝：照样核对验证码、执行清理，回 `{ deleted: 0 }`（和 Go 的 `DELETE /api/missing?id=` 一样）；单个删除的目标不是缺失文件则回 `404`，不耗验证码。
   - 这层保护也要等旧界面退役才完整：`/api` 还开着时，Go 的 `DELETE /api/missing`（不带 id 就是删全部）不要验证码、也不看是否在扫描。
   - 扫描进行中，所有删除缺失文件的请求都回 `409 scan_in_progress`。
   - 规则见 3.2 第 8 条。
   - `/api` 还开着时，管理员在旧界面改任何人密码都不用输码（`server/SECURITY.md:208`），这层保护要等旧界面退役才完整。
6. **阶段 6 验收后由主人手动退役旧界面（A）。** 下面四条标准之外再加两条：
   - 独立安全审查通过；
   - 还在调 `/api/user` 的测试脚本先改掉（例如 `android/tools/server-library.mjs:248`）。

### 网页管理页面的界面选择（2026-12-01 主人定，「按建议定」）

第 6 节没定的 25 处界面选择，主人一并按建议定了，6c 照此实现。编号沿用提问时的编号。

沿用 6a 用户页的样式，以下几项不再另问：
- 子导航是管理区顶部的一排标签；
- 列表一行一项（主标题、徽章、一行小字），不用 6.4 说的表格；
- 编辑、确认、输验证码都在那一行下方展开的面板里，不弹窗。

A. 布局
- 2：标签依次是「概览 · 用户 · 缺失文件 · 播放器 · 歌单 · 设置」，`#/admin` 打开概览。
- 3：过渡期管理区顶部有「打开旧界面」链接，指向 `/app/`。`legacyRetired` 为真时不显示，所以 6d 的退役开关一开它就没了。

B. 概览
- 4：六张计数卡：歌曲、专辑、艺人、歌单、用户、缺失文件，播放器不单列。卡片下一行小字写曲库总大小和总时长。
- 5：服务器状态有五行：版本、运行时间、两步验证策略（可选 / 必须）、播放库开关、R2 镜像开关。内置的 4 种转码格式不显示。
- 6：「正在播放」每行依次是用户、歌曲（标题 — 艺人）、专辑、播放器、几分钟前。

C. 扫描
- 7：全量扫描先确认一次，文案见 J；快速扫描不确认。
- 8：第一版不做「只扫某个文件夹」。

D. 删除有歌单的用户
- 9：删除面板里写「{用户名} 有 N 个歌单，删除用户时会一起删除。可以先转给：」，下面一个接收人选择框，默认「不转，一起删除」。选了人就先把歌单全部转过去，再删用户。没有歌单的用户不显示这一段。
  - （实现说明）转歌单在删除之前，删除才核对验证码。所以没填验证码、或服务器要求两步验证而管理员没开时，一个也不转。
  - （实现说明）转了一部分后停下，面板里一直写着「已把 N 个歌单转给“X”，用户还没删除。」，并刷新剩下的歌单数。停下的原因可能是验证码错、每分钟 60 次的写入上限，或别的错误。
  - （实现说明）规则读不出来的智能歌单（`unreadable_rules`）转不了，先跳过并说明一次；再点「删除」，它们随用户一起删除。
  - （实现说明）超过 40 个歌单时，每个间隔 1.1 秒转，不碰写入上限。
  - （实现说明）转的过程中面板被关掉（取消、点「有更新」刷新、打开别的行）就停下，不删除用户，并提示「已把 N 个歌单转给“X”，用户没有删除。」。换过接收人时，每个接收人各转了几个都写出来。

E. 缺失文件
- 10：每行显示路径、标题、艺人、专辑、大小、最后更新。
- 11：CSV 导出全部缺失文件，不只是当前搜索结果。
  - 列：路径、标题、艺人、专辑、大小、最后更新、时长、格式。
  - 文件名：`sonus-缺失文件-YYYY-MM-DD.csv`。
  - （实现说明，不是主人的决定）以 `= + - @`、制表符或回车开头的值前面加一个 `'`，表格软件打开时当文字，不当公式；含 `;` 的值也加引号（有的地区用 `;` 分隔字段）。
- 12：只能勾当前这一页，翻页就清空；有「全选本页」。
- 14：扫描进行中，删除按钮变灰，旁边写「正在扫描。扫描结束后才能删除缺失文件。」。

F. 播放器
- 15：每行显示名称、用户、客户端、最后活跃、转码。IP 和 User-Agent 放在「详情」里。
- 16：「清除转码限制」不再确认。
- 17：默认最后活跃的在前。
- 18：`#/account` 的「我的播放器」和管理页一样，只是去掉用户列，详情里有自己的 IP 和 User-Agent。

G. 歌单
- 19：每行显示名称、拥有者、歌曲数、时长、公开、同步、更新时间。文件路径放在展开的面板里，智能歌单有徽章。
- 21：删除来自文件的歌单时，确认文字加一句「这个歌单来自文件 {路径}：文件还在的话，下次全量扫描会把它重新导入。」（Go 在全量扫描或该文件夹有变动时重新导入，`scanner/phase_4_playlists.go`）。不改成建议关掉同步。

H. 设置
- 22：默认列出全部，有「只看改过的」开关。
- 23：每项写中文名，旁边写原始变量名，方便对照 Unraid 模板。
  - Navidrome 的设置是 `ND_` 加大写、点换成下划线，例如 `ND_SCANNER_SCHEDULE`。
  - 网关自己的设置照原名，例如 `SONUS_R2_BUCKET`。
- 24：来源写「默认 / 配置文件 / 环境变量 / 命令行参数」，密钥项写「已配置 / 未配置」。

I. 实时更新
- 25：列表页（用户、缺失文件、播放器、歌单）在顶部出现「有更新，点此刷新」，不自动刷新，免得丢掉勾选或打开的面板。概览页自己刷新。
  - （实现说明，不是主人的决定）本页自己的修改带来的事件，在之后几秒里不触发这条提示：多数修改之后页面会自己刷新；播放器的开关和「清除转码限制」只在原地更新那一行。已经出现的提示不受影响，只有重新载入列表才收起它。

J. 文案：下面的草稿都照原样用。

| 场合 | 文案 |
|---|---|
| 全量扫描确认 | 全量扫描会重新读取所有歌曲的标签，曲库大时要很久。确定开始吗？［开始全量扫描］ |
| 扫描中不能删缺失文件 | 正在扫描。扫描结束后才能删除缺失文件。 |
| 输验证码 | 输入你的两步验证码（6 位）以确认。 |
| 删除一条缺失记录 | 从曲库中删除“{标题}”？文件已经不在了，删除后它的播放次数和收藏也会一起删除，无法恢复。 |
| 删除选中的缺失记录 | 删除选中的 {n} 条缺失记录？它们的播放次数和收藏会一起删除，无法恢复。 |
| 删除全部缺失记录 | 删除全部 {n} 条缺失记录？它们的播放次数和收藏会一起删除，无法恢复。 |
| 删除播放器 | 删除播放器“{名称}”？这台设备下次连接时会重新出现，设置会恢复默认。 |
| 清除转码限制 | 清除“{名称}”的旧转码限制？之后按客户端自己的音质设置播放。（不再确认，这句不显示） |
| 删除歌单 | 删除歌单“{名称}”？只删除歌单，曲库里的歌曲不受影响。 |
| 删除来自文件的歌单（追加一句） | 这个歌单来自文件 {路径}：文件还在的话，下次全量扫描会把它重新导入。 |
| 删除有歌单的用户 | {用户名} 有 {n} 个歌单，删除用户时会一起删除。可以先转给：［选择用户 ▾］ |
| 首次打开（没有任何账号） | 这台服务器还没有账号。先创建一个管理员账号。 |
| 设置页说明 | 这里只能查看。要修改，请在 Unraid 的容器设置（环境变量）或 navidrome.toml 里改，然后重启容器。 |

以下是当时提给主人的分析，留作记录：

### 决定 1：第一版管理功能的「搬 / 砍 / 延后」清单

- **背景**：第 2 节把旧界面 23 项功能分为了「搬/改做法」「已有不重做」「按路线图砍掉」和「延后（原始标签查看、手动上传封面、智能歌单规则编辑）」。其中特别值得注意的是**管理员歌单视图**（因为正式库 17 个歌单全部来自 `.m3u` 文件，能在管理页一眼看清路径、`sync` 开关、拥有者并导出 M3U8 很实用）。
- **选项**：
  - **A（建议）**：按第 2 节清单执行——首版包含：首次建管理员、个人资料与改密、用户管理（含集成 2FA）、单库信息与改名、扫描控制与实时进度、缺失文件清理、播放器管理、管理员歌单视图（含 M3U 导出与 `sync` 开关）、正在播放监控、系统概览与配置查看；砍掉多库矩阵、自定义转码命令、分享、电台、Last.fm/ListenBrainz、插件、QuickConnect、Insights；原始标签检查延后到阶段 7。
  - **B**：更精简——首版不做管理员歌单视图（歌单全留在听歌界面的 Subsonic 歌单页），其余同 A。
  - **C**：把某项被砍或延后的功能（如原始标签检查或上传歌单封面）提进阶段 6 首版。
- **建议与理由**：选 **A**。既严格执行路线图已定决定（零死灰复燃的旧包袱），又覆盖了正式服全部高频运维动作（尤其 17 个 `.m3u` 歌单的可视化排查）。

### 决定 2：新网页界面的挂载地址与过渡期方案

- **背景**：Rust 服务器同源提供 `web/` 后，新网页版需要一个访问地址，同时过渡期内还要给主人留着旧界面 `/app/` 备用。
- **选项**：
  - **A（建议）**：新网页版直接挂在根路径 `{base_path}/`；过渡期（退役开关关）旧界面继续保留在 `{base_path}/app/`（直接访问 `/app/` 仍进旧界面）；退役开关打开后 `/app/` 302 跳回 `/`；`verificationPath` 过渡期默认仍指 `/app/#/device`（保老契约测试），开关打开后指 `/#/device`（或如主人愿意，阶段 6d 即可直接指 `/#/device`）。
  - **B**：过渡期新网页版先挂在 `{base_path}/web/`，根路径 `/` 保持 Navidrome 原样 302 跳到 `/app/`；等以后打开退役开关时，再把 `/` 切到新网页版、`/web/` 跳 `/` 或保留。
- **建议与理由**：选 **A**。根路径 `/` 本就是新网页版的最终归宿，不需要先让主人记一个临时的 `/web/` 再迁移一次书签和 `verificationPath`；同时 `/app/` 完整保留，随时能点回旧界面对照。

### 决定 3：服务器「设置」页是只读展示，还是允许在网页修改？

- **背景**：Navidrome 的核心配置本来就通过容器环境变量（`ND_*`、`SONUS_*`）和 `navidrome.toml` 提供，Go 旧界面的 `/api/config` 也是纯只读的；容器重启后环境变量会覆盖文件值，如果网页改完还要写文件或另存数据库，容易和 Docker/Unraid 模板里的环境变量打架。
- **选项**：
  - **A（建议）**：首版「设置」页为**纯只读展示**——分组列出白名单生效配置，并清楚标注每项的来源（默认值 / 配置文件 / 环境变量）和脱敏状态；要改服务器配置仍通过 Unraid 容器环境变量或 `navidrome.toml`（单一事实来源，不打架）。
  - **B**：只读展示之外，允许在网页修改少数低风险、不需要重启的运行项（如界面默认选项或未来阶段 7 的扫描间隔），存入 `sonus_*` 独立配置表并声明覆盖环境变量。
- **建议与理由**：选 **A**。与当前 Unraid Docker 部署习惯完全契合，避免「网页改了、容器一更新或重拉又被环境变量顶掉」的困惑，也能把首版安全面降到最小；等阶段 7/8 独立出 Sonus 自己的配置体系时，再视需要考虑网页可写项。

### 决定 4：播放器页在 0.8.0 `sonusQuality` 之后，还要不要单播放器转码设置？

- **背景**：0.8.0 播放库上线后，Sonus 三端客户端都会按用户的音质档位（`sonusQuality`）走预生成的 FLAC / Opus 播放版，不再依赖 Navidrome 的「按播放器绑定转码器」；但如果主人偶尔还用第三方 Subsonic 客户端（如 DSub、Symfonium 等），数据库 `player` 表里可能还留着旧的 `transcoding_id` 和 `max_bit_rate`。
- **选项**：
  - **A（建议）**：播放器页保留列表、改名和删除；对 `transcodingId` / `maxBitRate` **只读展示**，并只在某台播放器确实有旧转码设置时提供一个「清除旧转码限制」按钮（置空 `transcoding_id` 和 `max_bit_rate = 0`），不再提供下拉框给播放器新配转码器。
  - **B**：保留「从内置 4 种格式里选转码格式 + 选码率上限」的下拉编辑框，方便单独约束某个老旧第三方客户端。
  - **C**：网页上完全隐藏转码字段，只保留播放器名称、客户端、IP、最后活跃时间与删除按钮（写库时保持原列不动）。
- **建议与理由**：选 **A**。既符合 0.8.0 之后由客户端控制音质的方向，不再诱导去配旧转码，又保留了排查和一键清理历史遗留转码限制的能力（防止某台设备被旧配置意外锁死在低码率）。

### 决定 5：高危用户管理操作是否要求管理员输入自己的两步验证码？

- **背景**：目前 Rust `/auth/2fa/users/{id}/reset` 在重置他人 2FA 时，要求已开 2FA 的管理员额外输入一次自己的 6 位验证码（防止被盗或忘锁的浏览器会话直接接管账号）。但删除用户、重设他人密码、把普通用户提权为管理员这三个操作风险不亚于重置 2FA。
- **选项**：
  - **A（建议）**：当操作管理员开启了 2FA 时，**删除用户**、**重设他人密码**、**将普通用户设为管理员** 这三项操作同样要求输入一次管理员的 6 位验证码（共用全局 10 次/小时错码锁定）；普通新建用户、改显示名/邮箱不需要验证码。
  - **B**：仅凭已解锁的管理员网页会话即可执行所有用户管理操作（因为进入管理区时本身已经输过一次密码 + 2FA），只有重置 2FA 沿用原有验证码要求。
- **建议与理由**：选 **A**。电脑离开座位忘锁会话或会话被窃时，能守住最高危的三道门，且这三类操作频率极低（一年也没几次），多输一次 6 位码几乎不影响体验，安全水位与 `/auth` 保持一致。

### 决定 6：退役旧界面（开启 `SONUS_RETIRE_LEGACY_UI=true`）的时机与标准

- **背景**：`SONUS_RETIRE_LEGACY_UI` 默认是关闭的（`false`），打开后 `/app/` 和 `/api` 不再转给 Go，但 `/rest/*` 和扫描器在阶段 7 之前仍可照常工作。
- **选项**：
  - **A（建议）**：按以下四条标准验收通过后，**阶段 6 结束即可由主人手动开启**（不必等到阶段 7/8）：
    1. 全部自动化测试通过（Rust 单元与集成测试、Go `/api` 读回一致测试、非管理员拒绝与防 CSRF 安全测试、网页检查、独立安全审查无高危未修项）；
    2. 正式服务器上新界面与旧界面并存试运行 **1–2 周**，主人日常用新界面完成所有管理动作（含查看曲库、手动触发扫描、检查播放器与歌单、测试建/改/删临时测试号）无卡壳；
    3. 确认手机宽度与桌面浏览器均正常；
    4. 演练过一次开启 `SONUS_RETIRE_LEGACY_UI=true` 后 `/api` 返回 404、`/app/` 跳转新界面、扫描仍正常，且确认关回 `false` 可秒级回退。
  - **B**：即使阶段 6 全部验收完，仍一直保持 `SONUS_RETIRE_LEGACY_UI=false`，等到阶段 7（Rust 扫描器）也上线后，在阶段 8 退掉 Go 进程时一次性一起下线。
- **建议与理由**：选 **A**。尽早把 `/api` 从公网攻击面里摘掉（少一整套 Go 的 REST 接口与 JWT 校验入口），且回退只需改一个环境变量重启容器，风险可控。

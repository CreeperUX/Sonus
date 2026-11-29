# 曲库扫描器与读标签设计（阶段 7）

> 对应路线图 `docs/server-roadmap.md` 阶段 7，基于冻结版 Navidrome（`0.64.2-sonus`，goose 迁移版本 `20260922230428`）与 Sonus 线上真实曲库统计（2026-11-29 只读核查）调研编写。

## 0. 目标、方向与红线

### 方向（2026-11-29 主人拍板）

- **参考 Navidrome，做一个更好的曲库系统**，而不是逐行照搬 Go 扫描器。Navidrome 是设计与比对基准；相对 Navidrome 可做得更好的点在第 6 节逐项展开，由主人在第 7 节逐条确认。
- **DFF（DSDIFF）收进曲库**（线上已有 45 个 `.dff` / 8.8 GB，现行 Navidrome 未收录）。
- **纯 Rust 读标签**（路线图决定 5）：以 `lofty` 为主，缺失格式（DFF、DSF、WMA/ASF、TAK）自写纯 Rust 解析器，不引入 C 库，不用 FFmpeg 读标签。

### 红线（绝对不可破）

无论做多少改进，**主人已有的全部数据一样都不能丢，也不能悄悄脱钩**。这些数据直接或间接挂在 `media_file.id`、`album.id`、`artist.id`、`playlist.id` 与文件路径上：

- **用户状态**：收藏（`annotation.starred`）、评分（`rating`）、播放次数与最近播放时间（`play_count` / `play_date`）、播放历史（`scrobbles` / `scrobble_buffer`）、书签（`bookmark`）、分享（`share`）；
- **歌单与播放态**：歌单与曲目顺序（`playlist` / `playlist_tracks`，线上 17 个歌单全部来自 `.m3u` 文件）、播放队列（`playqueue`）、Sonus Connect v2 会话（`sonus_connect_session`）；
- **衍生资产与外部存储**：0.8.0 播放库（`sonus-renditions.db` 及磁盘成品文件，每 15 分钟对照 `media_file` 的 `id` / `album_id` / `path` / `updated_at` / `size`）、R2 镜像账本与远端对象（`sonus-mirror.db` 及 Cloudflare R2 `m/<song_id>/<version>`）。

### 线上真实曲库基线（2026-11-29 只读统计）

正式环境运行在 Unraid Docker（镜像 `sonus-server:sha-06d9413`），`ND_MUSICFOLDER=/music`，`ND_SCANSCHEDULE=1m`（每分钟扫一次），`PID.*`、`Tags.*`、`Scanner.*` 全部为默认值。

| 维度 | 实测数据 | 对设计的直接约束 |
|---|---|---|
| 目录与文件总量 | 4172 文件（~100 GB），1314 目录，1 个媒体库 | 每分钟扫描一次，增量路径必须低开销、不拖慢 Unraid FUSE |
| 已入库曲目 | **2379 首**（无缺失），877 专辑，610 艺人 | mp3 1154（**46 首 `codec` 为空**）、flac 1037（最高 24bit/192kHz）、wav 109（24bit/48kHz）、dsf 60（DSD64）、ape 13（16bit/44.1kHz）、m4a 6（AAC） |
| 新增收录 | **dff 45 个（8.8 GB）** | 主人已定收录；需自写纯 Rust DSDIFF 解析器并补齐 Rust 网关 MIME 映射 |
| 明确不收录 | ncm 86（1.5 GB）、cue 10、iso 1、rar 1、txt 19、bak 3 等 | `.ncm`（加密专有）、`.cue`（首期不拆整轨）、`.iso`（光盘镜像）照旧不收，详见第 2.5 节与第 6 节 |
| 图片与歌单 | jpg 1568、png 36；**17 个 `.m3u`（覆盖全部 17 个歌单）** | `.m3u`/`.m3u8` 导入是必选项 |
| 标签特征 | **0 首带 MusicBrainz ID**；24 首多艺人；1 张多专辑艺人；0 合辑 | 线上所有曲目和专辑 ID 全部走默认规则的 `|` 后半段；仍需完整实现 MBID 与多艺人/合辑逻辑 |
| 路径特征 | 无符号链接、无 `.ndignore`、1 个隐藏文件、最长路径 331 字节（含中文） | 需正确处理 UTF-8 中文路径及 NFC/NFD 歌单路径匹配 |

---

## 1. Go 扫描器做的每一件事

冻结版 Navidrome（`scanner/`）由 `controller.go` 负责调度和并发控制，由 `scanner.go` 编排四个主阶段与四个顺序收尾步骤。

```mermaid
flowchart TD
    Trigger["触发入口: 启动 / 定时(@every) / Watcher / Subsonic startScan"] --> Lock["单飞行锁 (scanning 原子标记 + sync.Mutex)"]
    Lock --> P1["Phase 1: 遍历目录树 + 读标签 + 入库 folder/media_file/album/artist/tag"]
    P1 --> P1F["Phase 1 Finalize: 标记未访问目录与曲目 missing=1 + 图片变更封面入队"]
    P1F --> P2["Phase 2: 缺失曲目与新建曲目按 pid 匹配移动 + 按策略 purge 缺失"]
    P2 --> P3["Phase 3: 刷新受影响专辑聚合字段 + 刷新专辑/艺人播放统计"]
    P2 --> P4["Phase 4: 导入变动目录内的 .m3u/.m3u8/.nsp 歌单"]
    P3 --> GC["收尾 1: GC (仅 changesDetected 时清理空实体与孤儿记录)"]
    P4 --> GC
    GC --> Art["收尾 2: 为缺少 item_artwork 的专辑/艺人补入 artwork_queue"]
    Art --> Stats["收尾 3: 重算 library_artist.stats 与 library_tag 流派计数"]
    Stats --> LibEnd["收尾 4: 更新 library 统计/last_scan_at + 写 PID 属性 + 全量后 ANALYZE"]
```

### 1.1 调度、入口与运行模式

- **并发控制（`scanner/controller.go`）**：使用原子布尔与互斥锁保证全局同一时刻只跑一次扫描；若已有扫描在跑，新请求等待或返回当前状态（Subsonic `startScan` 会异步触发并在最多 3 秒内每 50ms 轮询等待 `scanning=true` 或快速完成，再返回 `getScanStatus` 结构）。
- **状态与事件**：扫描期间通过 `ScanStatus`（`scanning`、`count`、`folderCount`、`lastScan`、`error`、`scanType`、`elapsedTime`）上报进度；通过 SSE 广播 `ScanStatus`，结束后广播 `RefreshResource`。
- **迁移后强制全量**：若 `property.FullScanAfterMigration == "1"` 或 `PID.Track`/`PID.Album` 相对 `property` 中上次记录发生变化，自动升级为全量扫描。
- **全量后优化**：全量扫描成功完成后调用 `db.Optimize`（`ANALYZE`），并记录 `property.LastDBAnalyzeAt`。

### 1.2 四阶段流水线详解

#### Phase 1：目录遍历、读标签与入库（`phase_1_folders.go`、`walk_dir_tree.go`、`ignore_checker.go`、`folder_entry.go`）

1. **目录遍历（`walkDirTree`）**：
   - 深度优先**后序遍历**（先处理子目录再汇总父目录的 `numSubFolders` 与 `imagesUpdatedAt`）。
   - **硬编码忽略目录**：`$RECYCLE.BIN`、`#snapshot`、`@Recycle`、`@eaDir`、`@Recently-Snapshot`、`.git`、`.streams`、`lost+found`。
   - **点文件与点目录**：点开头的文件一律忽略；若 `Scanner.IgnoreDotFolders=true`（默认），忽略 `.` 开头目录，但**不忽略 `..` 开头目录**。
   - **`.ndignore` 规则栈**：支持逐层叠加的 gitignore 语法；**空 `.ndignore` 文件等价于 `**/*`**（忽略该目录及全部子树）。
   - **符号链接**：受 `Scanner.FollowSymlinks`（默认 `true`）控制，防环上限 40 跳（注：Navidrome 未阻止指向媒体库外的符号链接，Rust 侧需加固）。
   - **文件分类（`model/file_types.go` + `resources/mime_types.yaml`）**：
     - 音频：扩展名对应 `audio/*` 且不在排除表（`audio/mpegurl`、`audio/x-mpegurl`、`audio/x-scpls`）；
     - 图片：扩展名对应 `image/*`（jpg/jpeg/png/gif/webp/bmp/jxl/heic/heif）；
     - 歌单：`.m3u`、`.m3u8`、`.nsp`。
2. **目录哈希与跳过判定（`folder_entry.go:Hash()`）**：
   - 对以下要素按顺序做 MD5：`folder.ModTime.UTC()`、`len(playlistFiles)`、`numSubFolders`、`imagesUpdatedAt.UTC()`，以及按文件名排序后的每个音频/图片/歌单文件的 `(name, size, modTime.UTC())`。
   - 增量扫描时，若 `dbFolder.Hash == entry.Hash()` 且不是「上次全量中断恢复（`FullScanInProgress && folder.UpdatedAt < LastScanStartedAt`）」，直接跳过该目录不读标签不写库。
   - **关键性能事实**：Go 为了算目录哈希，即使 1 分钟内一首歌没动，**每轮增量扫描仍会对全部 1314 个目录做 `readdir` 并对全部 4172 个文件做 `stat`**。
3. **读标签与单写持久化**：
   - 读盘并发度为 `DevScannerThreads`（默认 5），每批最多 200 个音频文件交给 TagLib 批量提取；写库阶段固定单并发（concurrency = 1）。
   - 单个文件是否重读：`fullScan || isNew || fileModTime > dbTrack.UpdatedAt || dbTrack.Missing`。
   - 目录下在数据库存在、但磁盘已消失的曲目：标记 `missing = 1`，并把其所属 `album` 的 `imported_at` 置为当前时间以触发 Phase 3 重算。
   - 持久化顺序：`folder` → `tag` / `library_tag` → `artist` / `library_artist` → `album`（若曲目换了 `album_id`，尝试把原专辑 `annotation` 与 `created_at` 迁到新专辑）→ `media_file`（**必须原地 `UPDATE` 保留旧 `id` 和 `rowid`**）→ `media_file_artists` / `media_file_tags`。
   - **封面失效与入队**：
     - 被重新导入的曲目删除其旧 `item_artwork` 行（`item_kind = 'mf'`），避免旧内嵌封面残留；
     - 为涉及的专辑/艺人/有内嵌封面曲目写入 `artwork_queue`（全量扫描用 `EnqueueIfMissing`，增量扫描用 `Enqueue` 强制刷新）；
     - `imageChangeCollector` 记录图片列表或图片 `mtime` 发生变化的目录。
4. **Phase 1 Finalize**：
   - 将本轮未访问到的（且在本次扫描目标子树内的）目录标记 `missing = 1`；
   - 将属于 `missing = 1` 目录的曲目标记 `missing = 1`，调用 `Album.TouchByMissingFolder()` 触发这些专辑在 Phase 3 重算；
   - 执行 `imageChangeCollector.enqueue()`：找出图片变动目录对应的所有 `album_id` 入队刷新封面；若目录包含艺人图（`artist.*` 等），再找出该子树内唯一专辑艺人（`GetSoleAlbumArtistIDsInSubtrees`，排除 `[Unknown Artist]` 与 `Various Artists`）入队刷新艺人图。

#### Phase 2：缺失检测与文件移动识别（`phase_2_missing_tracks.go`）

- 收集所有 `missing = 1` 的曲目与本轮新建（`created_at > last_scan_started_at`）的曲目，按确定性 `media_file.pid` 分组（先同库匹配，多库时再跨库匹配）。
- 同一 `pid` 组内的移动匹配优先级：
  1. 文件特征哈希 `mf.Hash()` 完全一致；
  2. 该 `pid` 下恰好 1 条缺失对应 1 条新建；
  3. 去掉扩展名后的文件名（`utils.BaseName(path)`）一致。
- 命中移动后：**把新记录的 `id` 和 `created_at` 替换为缺失记录的旧值**，更新旧行到新路径和新元数据，删除临时新行；若 `album_id` 变动则迁移原专辑的 `annotation`。由此保证文件改名/挪目录不丢收藏、播放次数、歌单引用和播放库映射。
- **Phase 2 Finalize**：根据 `Scanner.PurgeMissing`（默认 `never`；可选 `full` / `always`）决定是否物理删除仍未匹配的缺失曲目。

#### Phase 3：专辑聚合刷新（`phase_3_refresh_albums.go`，与 Phase 4 并行）

- 查询 `imported_at > library.last_scan_at` 的受影响专辑；
- 对每张专辑加载其全部曲目，调用 `mfs.ToAlbum()` 聚合：`song_count`、`duration`、`size`、`min_year`/`max_year`、`min_original_year`/`max_original_year`、`date`/`original_date`/`release_date`、`discs` JSON（各碟副标题）、`compilation`、`explicit_status`、`genre`、`participants` JSON、`tags` JSON、`folder_ids` JSON、`embed_art_path`、`full_text`、`search_participants`、`search_normalized` 等；
- 用 `album.Equals(newAlbum)` 跳过无变化行，否则更新 `album` 并同步 `album_artists`、`album_tags`；
- **Phase 3 Finalize**：若本轮有变更（`changesDetected`），重算 `annotation` 表中 `item_type = 'album'` 与 `'artist'` 的聚合播放次数与播放日期。

#### Phase 4：歌单文件导入（`phase_4_playlists.go`、`core/playlists/import.go`、`parse_m3u.go`、`parse_nsp.go`，与 Phase 3 并行）

- 仅当 `AutoImportPlaylists = true`（默认）时执行；若系统尚无管理员用户，写 `property.PlaylistsImportPending = '1'` 延迟到下次有管理员时导入。
- 查询 `num_playlists > 0` 且 `updated_at > last_scan_at`（或 `PlaylistsImportPending = '1'`）的目录，按 `PlaylistsPath` glob 规则过滤（`InPath`）。
- 支持 `.m3u` / `.m3u8` 与 `.nsp`（Navidrome 智能歌单 JSON）：
  - 对文件字节计算 `imported_hash`，若数据库已存在同路径歌单且 `imported_hash` 未变则跳过；
  - 若歌单已存在且用户把 `sync` 设为 `0`，跳过不覆盖；
  - 若 `sync = 1`，保留用户已改过的 `name`、`comment`、`public`，仅更新曲目列表与统计；
  - `.m3u` 路径解析：支持相对路径与绝对路径、反斜杠转正斜杠、UTF-8 BOM 去除、`#EXTM3U`/`#PLAYLIST:`/`#EXTIMG:` 解析；查询 `media_file` 时做 NFC/NFD 规范化与大小写不敏感匹配（`FindByPaths`）；
  - 更新 `playlist_tracks`（`id` 从 1 连续编号）、刷新 `playlist` 的 `song_count`/`duration`/`size`，并向 `artwork_queue` 入队重建 2x2 封面。

#### 收尾四步（`scanner.go`，严格串行）

1. **垃圾回收 `GC`（仅 `changesDetected` 时执行）**：
   - 删除无曲目的空 `album`；
   - 删除无关联的空 `artist`（同时清理其已上传图片）；标记无非缺失曲目的艺人 `missing = 1`；
   - 删除无曲目无子目录的空 `folder`；
   - 清理指向已不存在实体的孤儿 `annotation`（4 种 `item_type`）与孤儿 `bookmark`；
   - 清理无引用的 `tag`；
   - 清理 `playlist_tracks` 中指向已删除曲目的行，并对受影响歌单执行两步重排（先 `id = -id`，再按 `ROW_NUMBER()` 重编 `1..N` 以满足 `(playlist_id, id)` 唯一约束）并刷新歌单计数与封面队列。
2. **`runEnqueueMissingArtwork`**：扫描缺失 `item_artwork` 记录的专辑与艺人，批量兜底入队 `artwork_queue`。
3. **`runRefreshStats`**：
   - `Artist.RefreshStats`：重算 `library_artist.stats` JSON（按角色统计 `{a: 专辑数, m: 曲目数, s: 字节数}` 及 `total`、`maincredit`），删除计数全为 0 的 `library_artist`；
   - `Tag.UpdateCounts`：更新 `library_tag` 中的流派计数。
4. **`runUpdateLibraries`**：
   - `Library.ScanEnd`：写 `last_scan_at = now`，清零 `full_scan_in_progress = false` 与 `last_scan_started_at = zero`；
   - 把当前生效的 `PID.Track` / `PID.Album` 写入 `property`（`PIDTrack` / `PIDAlbum`）；
   - 聚合刷新 `library` 表：`total_songs`、`total_albums`、`total_artists`、`total_folders`、`total_files`、`total_missing_files`、`total_size`、`total_duration`。

### 1.3 涉及的所有表、列、触发器与 FTS5

| 表名 | 扫描器读写动作 | 关键列与约束 |
|---|---|---|
| `library` | 读配置路径与扫描时间；写扫描态与汇总统计 | `id`, `path`, `last_scan_at`, `last_scan_started_at`, `full_scan_in_progress`, `total_songs/albums/artists/folders/files/missing_files/size/duration` |
| `folder` | 读/写/标缺/GC | `id`, `library_id`, `path`, `name`, `parent_id`, `num_audio_files`, `num_playlists`, `image_files` (JSON), `images_updated_at`, `hash`, `missing`, `updated_at` |
| `media_file` | 读/写/移动合并/标缺/清理 | `id`(**随机，严禁 `INSERT OR REPLACE`**), `pid`, `library_id`, `folder_id`, `path`, `title`, `album`, `artist_id`, `artist`, `album_artist_id`, `album_artist`, `album_id`, `has_cover_art`, `track_number`, `disc_number`, `disc_subtitle`, `year`, `date`, `original_year`, `original_date`, `release_year`, `release_date`, `size`, `suffix`, `codec`, `duration`, `bit_rate`, `sample_rate`, `bit_depth`(可空), `channels`, `genre`, `full_text`, `sort_*`, `order_*`, `compilation`, `comment`, `lyrics` (JSON), `bpm`(可空), `rg_*`, `mbz_*`, `catalog_num`, `explicit_status`, `participants` (JSON), `tags` (JSON), `search_participants`, `search_normalized`, `missing`, `birth_time`, `created_at`, `updated_at`。注：`track_number`/`disc_number`/`bpm` 须钳制在 int32 范围 `[0, 2147483647]`（迁移 `20260922230428`） |
| `album` | 写骨架 → Phase 3 全量聚合 → GC | `id`, `library_id`, `name`, `embed_art_path`, `album_artist_id`, `album_artist`, `min_year`, `max_year`, `min_original_year`, `max_original_year`, `date`, `original_date`, `release_date`, `compilation`, `comment`, `song_count`, `duration`, `size`, `genre`, `full_text`, `sort_*`, `order_*`, `mbz_album_id`, `mbz_release_group_id`, `catalog_num`, `discs` (JSON，键须钳制在 int32), `explicit_status`, `participants` (JSON), `tags` (JSON), `folder_ids` (JSON), `search_participants`, `search_normalized`, `missing`, `imported_at`, `created_at`, `updated_at` |
| `artist` | 写/标缺/GC | `id`, `name`, `sort_artist_name`, `order_artist_name`, `mbz_artist_id`, `full_text`, `search_normalized`, `missing`, `created_at`, `updated_at` |
| `tag` | 写/GC | `id`, `tag_name`, `tag_value` |
| `library_artist` | 写/刷新统计/GC | `library_id`, `artist_id`, `stats` (JSON: 按角色 `{a,m,s}` + `total`/`maincredit`) |
| `library_tag` | 写/刷新计数 | `library_id`, `tag_id`, `album_count`, `media_file_count` |
| `media_file_artists` / `album_artists` | 同步参与者关联 | `(media_file_id/album_id, artist_id, role, sub_role)`，外键 `ON DELETE CASCADE` |
| `media_file_tags` / `album_tags` | 同步流派标签索引 | `(media_file_id/album_id, tag_id)`，迁移 `20260811023338` 引入，只索引 `genre` |
| `playlist` / `playlist_tracks` | Phase 4 导入 + GC 去孤儿 | `playlist.path`, `sync`, `imported_hash`, `rules`, `song_count`, `duration`, `size`; `playlist_tracks(playlist_id, media_file_id, id)` |
| `annotation` / `bookmark` | Phase 1/2 迁移专辑注记；Phase 3 刷新聚合播放数；GC 清孤儿 | `annotation(user_id, item_id, item_type, play_count, play_date, rating, rated_at, starred, starred_at)` |
| `item_artwork` / `artwork_queue` | Phase 1 删曲目旧行与入队；Phase 4 与收尾入队 | `item_artwork(item_kind, item_id, image_type, ...)`, `artwork_queue(item_kind, item_id, image_type, priority, ...)` |
| `property` | 读写扫描与迁移标记 | `LastScanError`, `LastScanType`, `LastScanStartTime`, `FullScanAfterMigration`, `PlaylistsImportPending`, `PIDTrack`, `PIDAlbum`, `LastDBAnalyzeAt` |
| `media_file_fts` / `album_fts` / `artist_fts` | **由 SQLite 触发器自动维护** | contentless FTS5（`tokenize='unicode61 remove_diacritics 2'`） |

> **关键数据库约束（必须严格遵守）**：
> 1. **严禁对已有行使用 `INSERT OR REPLACE`**：SQLite 的 `INSERT OR REPLACE` 会先 `DELETE` 再 `INSERT`，不仅改变 `rowid` 导致 contentless FTS5 触发器异常，还会触发外键 `ON DELETE CASCADE`，**静默删光 `playlist_tracks`、`scrobbles`、`media_file_artists`、`media_file_tags`**！所有既有行必须原地 `UPDATE`。
> 2. **FTS5 同步机制**：三张 FTS5 表由迁移 `20260220173400` 建立的 `AFTER INSERT`/`AFTER UPDATE`/`AFTER DELETE` 触发器自动维护（`album_fts` 触发器还会展开 `json_each(NEW.tags, '$.albumversion')`）。Rust 扫描器只要按 Go 的 `str.SanitizeStrings` + `str.NormalizeForFTS` 正确写入 `full_text`、`search_participants`、`search_normalized`（复用 `server/src/library/search.rs` 已移植好的 `go_lower` 与 `accents`），触发器即自动保持全文检索一致。
> 3. **时间戳格式**：Go 写入的 RFC3339 带时区字符串须通过 `server/src/gotime.rs` 保持兼容，尤其是 `media_file.updated_at` 直接被 0.8.0 播放库与增量判变依赖。

### 1.4 文件夹监视器（`scanner/watcher.go`）

- 使用 `fsnotify` 递归监听所有非忽略子目录；收到事件后防抖 `Scanner.WatcherWait`（默认 `5s`），将变动路径合并为 `[]model.ScanTarget` 触发选择性增量扫描；对新建目录动态追加监听。
- **Unraid 环境的已知限制**：正式曲库位于 Unraid `/mnt/user`（shfs FUSE 层），容器内对 FUSE 挂载的 inotify 经常出现跨盘写入收不到事件或受 `fs.inotify.max_user_watches` 限制的问题，因此依赖定时增量扫描更稳妥。

### 1.5 全量扫描 vs 增量扫描 vs 选择性扫描

| 行为 | 全量扫描（`full=true`） | 增量扫描（`full=false`） | 选择性扫描（`ScanFolders`） |
|---|---|---|---|
| 目录遍历范围 | 全部媒体库全树 | 全部媒体库全树 | 仅指定 `library_id:folder_path` 子树 |
| 目录哈希未变时 | **不跳过**，强制重读所有音频标签 | 直接跳过该目录 | 未变则跳过（若 `full=true` 则不跳过） |
| 缺失目录/曲目标记 | 全库未访问目录标 `missing=1` | 全库未访问目录标 `missing=1` | 仅目标子树内未访问目录标 `missing=1` |
| Phase 2 缺失清理 | `PurgeMissing` 为 `full` 或 `always` 时清理 | 仅 `always` 时清理 | 仅 `always`（或 `full && fullScan`）时清理 |
| 封面入队策略 | `EnqueueIfMissing`（不重复刷已有封面） | `Enqueue`（变动曲目/专辑强制刷） | 同增量/全量 |
| 歌单导入 / GC / 统计 | 全部执行 | 有变更时执行 GC，始终刷新统计 | 执行目标相关阶段 + 统计 |
| 扫描后 `ANALYZE` | 成功完成后执行 | 不执行 | 不执行 |

---

## 2. 纯 Rust 读标签设计

按路线图决定 5，**全程纯 Rust**，不引入任何 C/C++ 库，不调用 FFmpeg 子进程读标签。复用工作区已有的 `lofty = "0.22"`（当前解析为 `0.22.4`，默认开启 `id3v2_compression_support`，底层为纯 Rust `flate2`/`miniz_oxide`），并对 `lofty` 缺失的格式补写纯 Rust 容器解析器。

### 2.1 通过源码审计发现的 `lofty 0.22.4` 关键坑点（架构决定）

逐行审计 `lofty 0.22.4` 源码后，发现**绝对不能只依赖 `Probe::read()` 返回的通用 `TaggedFile::primary_tag()`**，而必须按具体容器类型读取原生标签结构（`Id3v2Tag`、`Id3v1Tag`、`Ilst`、`VorbisComments`、`ApeTag`、`RiffInfoList`）：

1. **ID3v2 四字符 `TXXX` 被丢弃**：`lofty-0.22.4/src/id3/v2/tag.rs:1104` 中 `Id3v2Tag::split_tag()` 显式过滤 `description.len() != 4`，导致 `TXXX:MOOD`、`TXXX:WORK`、`TXXX:ISRC`、`TXXX:ASIN`、`TXXX:FBPM`、`TXXX:YEAR`、`TXXX:DATE`、`TXXX:DISC` 在转成通用 `Tag` 时**全部静默丢失**。直接遍历 `Id3v2Tag` 的 `Frame::UserText` 可彻底避开。
2. **MP4 多值与整数 Atom 被丢弃**：`lofty-0.22.4/src/mp4/ilst/mod.rs:673,723` 中 `Ilst::split_tag()` 只取 `data.first_mut()`（丢弃所有多值 MP4 标签，如多值 `©gen` / `----:com.apple.iTunes:ARTISTS`），且丢弃 `AtomData::SignedInteger`/`UnsignedInteger`（含 `tmpo` BPM）。直接遍历 `Ilst` 的 `Atom` 与其全部 `data()` 可完整读取。
3. **ID3v2 `SYLT`、`TMCL`、`TIPL` 未完整转换**：`lofty` 默认把 `SYLT` 保留为 `Frame::Binary`，需手动调用 `SynchronizedTextFrame::parse()`；`split_tag` 丢弃 `TMCL` 且只映射 `TIPL` 中 5 个角色。直接读 `Id3v2Tag` 的 `Frame::KeyValue` 反而比 TagLib 更准确（TagLib 会把 `TIPL` 键值对拼成空格字符串，Navidrome 再用正则回猜拆开）。
4. **Opus 采样率返回源采样率而非 48000**：`lofty-0.22.4/src/ogg/opus/properties.rs:32` 把 `FileProperties.sample_rate` 设为 `input_sample_rate`（可能是 44100 或 0），而 RFC 7845 与 TagLib 均固定返回 `48000`。解析 `OpusFile` 时必须固定输出 `48000`。
5. **MP3 无有效帧头时 `lofty` 直接报错**：`lofty-0.22.4/src/mpeg/read.rs:182-185` 找不到两个匹配 MPEG 帧头时即便在 `ParsingMode::Relaxed` 也会返回 `Err(FileDecoding)`，而 TagLib 会继续返回标签与空音频属性。适配层遇到此类错误需回退 `read_properties(false)` 保留标签并按内容探测排查错后缀容器。
6. **`read_cover_art(false)` 会丢失 `has_cover_art`**：在 `flac/read.rs:75`、`mp4/ilst/read.rs:46`、`id3/v2/frame/read.rs:59` 中，关闭 `read_cover_art` 会直接跳过图片块而不记录其是否存在。第 1 步先用 `read_cover_art(true)`（配合单条内存上限 20 MiB）保证 100% 准确；后续可加轻量级图片块存在性扫描优化内存。
7. **APEv2 多值与扩展名探测补齐**：`lofty` 的 `ApeItem::Text` 保留原始 `\0` 分隔符，提取时需按 `\0` 拆分以对齐 TagLib `toStringList()`；此外 `lofty::FileType::from_ext` 未映射 `.alac`（→ MP4）、`.oga`（按文件头探测 Vorbis/Opus/Ogg FLAC）、`.wvp`（→ WavPack），需显式映射。
8. **FLAC 36-bit `total_samples` 位移缺陷**：`lofty-0.22.4/src/flac/properties.rs:103` 写为 `read_u32()? | (info << 28)`（`u32` 左移 28 位而非 `u64` 左移 32 位），对超长（>2^32 采样点，如 192kHz > 6.2 小时）FLAC 会算错时长；普通曲目不受影响，读 STREAMINFO 时可由我们自己按 `u64` 解析这 18 字节以彻底根治。

### 2.2 按格式对照：TagLib（Go）vs `lofty 0.22.4` / 自写纯 Rust 解析器

> 优先级标注：**P0** = 线上真实曲库已有格式（含主人确认收录的 DFF）；**P1** = 路线图决定 5 明确要求补齐但线上目前为 0 个的格式；**P2** = `mime_types.yaml` 中其余 0 文件格式。

| 格式（扩展名） | 线上数量 | 优先级 | 解析方案 | 时长 / 码率 / 采样率 / 位深 / 声道差异 | 标签 / 多值 / 歌词 / 封面 / Codec 差异与对齐方案 |
|---|---|---|---|---|---|
| **MP3** (`.mp3`) | 1154 | P0 | `lofty::mpeg::MpegFile` | `lofty` 时长为 ms，对齐 TagLib `Round(10ms)`；有 Xing/VBRI 用帧数精确算，无则与 TagLib `ReadStyleFast` 同用首帧码率估算；位深 `None` → `NULL` | 直接读 `Id3v2Tag` > `ApeTag` > `Id3v1Tag`（合并缺失键）；`TXXX`、多值 `\0`（ID3v2.4）、`TCON` 编号流派、`TRCK`/`TPOS` `N/T` 拆分、`UFID:http://musicbrainz.org`、`USLT`/`SYLT`（格式 `[mm:ss.xx]text\n` + 3 字节语言码，缺失填 `xxx`）、`TIPL`/`TMCL` 原生键值对；`codec` 按 `layer()` 写 `MP1`/`MP2`/`MP3`（空 codec 见 2.3 节） |
| **FLAC** (`.flac`) | 1037 | P0 | `lofty::flac::FlacFile` | 时长从 STREAMINFO 36-bit `total_samples`（自解 u64 避开 lofty 溢出 bug）计算并按 10ms 舍入；`audio_bitrate` / `sample_rate` / `bit_depth` / `channels` 均直接取 STREAMINFO | 读 `VorbisComments` 全部 `(k, v)`（大小写不敏感、原生多值），若无 Vorbis 再回退头部 `Id3v2Tag`；封面检查 `FlacFile::pictures()` 与 `METADATA_BLOCK_PICTURE`；`LYRICS` 映射为 `lyrics:xxx`；`PERFORMER` 解析 `名字 (乐器)` 子角色；`codec` 同 TagLib 为 `""` |
| **WAV** (`.wav`) | 109 | P0 | `lofty::iff::wav::WavFile` | `fmt `（含 `WAVE_FORMAT_EXTENSIBLE`）与 `data` 算精确时长、采样率、位深、声道；`audio_bitrate` 与 TagLib 一致 | 合并 `Id3v2Tag`（`ID3 `/`id3 ` chunk）与 `RiffInfoList`（`INAM`/`IART`/`IPRD`/`IGNR`/`ICMT`/`ICRD`/`IPRT` 等，优先 ID3v2）；歌词/封面同 ID3v2；`codec` 同 TagLib 为 `""` |
| **DSF** (`.dsf`) | 60 | P0 | **自写纯 Rust + `lofty` ID3v2** | 读 28B `DSD ` 头 + 52B `fmt ` 块：`sample_rate`（如 2822400）、`bit_depth=1`、`channels`、`duration = sample_count / sample_rate`、`bit_rate = sample_rate * channels / 1000` | 若 `metadata_offset > 0` 跳转后直接调用 `lofty::id3::v2::read` 解析标准 ID3v2（含多值、歌词、APIC 封面）；`codec` 同 TagLib 为 `""` |
| **DFF** (`.dff`) | **45** | **P0（已定）** | **自写纯 Rust + `lofty` ID3v2** | 见 2.4.1 节：大端 `FRM8`/`DSD ` 容器，支持未压缩 `DSD ` 与压缩 `DST `（`FRTE`）时长计算；`bit_depth=1`、`sample_rate`、`channels` | 优先读常见工具附加的 `ID3 ` chunk（复用 `lofty` ID3v2），并回退 `DIIN`（`DIAR`/`DITI`）；`codec` 设 `""`（或 `DST` 时按需区分，不影响播放库 `is_dsd_source` 判别） |
| **APE** (`.ape`) | 13 | P0 | `lofty::ape::ApeFile` | 支持 MAC v3980+ 及旧版 `<3980`，时长/采样率/位深/声道/码率与 TagLib 一致 | 直接读 `ApeTag`（`ApeItem` 文本按 `\0` 拆多值），回退 `Id3v1Tag`；封面检查二进制 `Cover Art (Front)` 等 key；`codec` 为 `""` |
| **M4A / ALAC** (`.m4a`/`.m4b`/`.alac`) | 6 | P0 | `lofty::mp4::Mp4File` | 时长从 `mdhd` 计算；**位深差异**：ALAC 均报真实位深（16/24）；**AAC 下 TagLib 报 `16`，`lofty` 报 `None`（`NULL`）**（待主人在第 7 节确认对齐 16 还是更准确的 `NULL`）；`codec` 按 `Mp4Codec` 输出 `AAC` / `ALAC`（与 TagLib `extract_codec` 一致） | 直接读 `Ilst` 全部 `Atom` 与多值 `data()`：`©nam`/`©ART`/`aART`/`©alb`/`©day`/`©gen`/`gnre`/`©cmt`/`©lyr`/`trkn`/`disk`/`cpil`/`tmpo`/`rtng`/`covr` 及全部 `----:com.apple.iTunes:*` freeform 原子（ReplayGain、MBID、多艺人等） |
| **OGG Vorbis / Opus** (`.ogg`/`.oga`/`.opus`) | 0 | P1 | `lofty::ogg::{VorbisFile, OpusFile}` | Vorbis 与 TagLib 一致（位深 `NULL`）；**Opus 采样率必须固定写 `48000`** 覆盖 `lofty` 的 `input_sample_rate`（位深 `NULL`） | `VorbisComments` 原生多值 + `METADATA_BLOCK_PICTURE`；Opus 同步解析 `R128_TRACK_GAIN` / `R128_ALBUM_GAIN`（Q7.8 定点转 dB，加上 RFC 7845 5 dB 偏移对齐 `map_mediafile.go`）；`codec` 为 `""` |
| **AIFF** (`.aif`/`.aiff`) | 0 | P1 | `lofty::iff::aiff::AiffFile` | `COMM` 块 80-bit 浮点采样率、位深、声道、时长与 TagLib 一致 | 读内嵌 `ID3 ` chunk（`Id3v2Tag`）及 `NAME`/`AUTH`/`ANNO` 文本块；`codec` 为 `""` |
| **AAC ADTS / WavPack / MPC** (`.aac`/`.wv`/`.wvp`/`.mpc`) | 0 | P1 | `lofty` 对应 `File` 类型 | AAC ADTS 首帧估算；WavPack 读 `wvpk` 块（支持 DSD/多声道）；MPC 支持 SV7/SV8 | AAC `codec = "AAC"`；MPC 按版本写 `MPC7` / `MPC8`（对齐 TagLib）；WavPack/MPC 读 `ApeTag`（`\0` 拆多值）+ `Id3v1Tag` |
| **WMA / ASF** (`.wma`) | 0 | P1 | **自写纯 Rust ASF 解析器** | 见 2.4.3 节：解析 `File Properties` 与 `Stream Properties` 音频流 | 解析 `Content Description`、`Extended Content Description`（`WM/*`、`WM/Picture`）与 `Metadata Library`；`codec` 输出 `WMA1`/`WMA2`/`WMA9Pro`/`WMA9Lossless`（对齐 TagLib） |
| **TAK** (`.tak`) | 0 | P1 | **自写纯 Rust 头 + `lofty` APEv2** | 见 2.4.4 节：`tBaK` StreamInfo 位域解析时长/采样率/位深/声道 | 尾部复用 `lofty::ape` 读取 APEv2 标签；`codec` 为 `""` |
| **TTA / SHN / MKA / Ogg FLAC** | 0 | P2 | 按需小解析器 / 预留接口 | 线上 0 文件；第 1 步先保 P0+P1 全覆盖，P2 中 TTA（仅 22 字节头 + ID3v2/APEv2）可顺手补齐 | 若遇到未实现 P2 格式，记入扫描跳过报告而非静默丢弃或崩溃 |

#### 通用标签映射与派生字段（与 `resources/mappings.yaml` & `model/metadata/map_mediafile.go` 对齐）

无论标签来自 `lofty` 还是自写解析器，全部统一产出 `HashMap<String, Vec<String>>`（小写键）+ `AudioProperties` + `has_cover_art`，随后复用同一套纯 Rust 规范化管线：

- **标签别名与规范化**：完整移植 `resources/mappings.yaml`（别名表、大小写规则、日期截取、编号 `N/Total` 拆分、`Ignore` / `Split` / `MaxLength`）；
- **参与者解析**：完整移植 `map_participants.go`（`artist`/`artists`、`albumartist`/`albumartists`、合辑 `Various Artists` 回退、缺省 `[Unknown Artist]` 回退、10 个角色 + `performer:<subRole>` + MBID 同步）；
- **ReplayGain**：兼容 `replaygain_*` 与 Opus `R128_*_GAIN`；
- **排序与搜索文本**：`order_*` 去掉 `IgnoredArticles` 前缀并清洗重音；`full_text` / `search_participants` / `search_normalized` 严格复用 `server/src/library/search.rs` 的 `go_lower`（含土耳其 `İ -> i`）与 `accents` 映射表。

### 2.3 线上 46 首 MP3 `codec` 为空的根因查证

查阅冻结版 Navidrome 及底层 `deluan/go-taglib@v0.0.0-20260913142955-d55e0c9353cb/taglib.cpp:560-601` 的 `extract_codec()` 源码后，确认了以下两个确凿事实：

1. **TagLib 对各格式的 `codec` 行为**：`extract_codec()` **只对 5 类容器赋值**：MP4（`AAC`/`ALAC`）、ASF（`WMA1`/`WMA2`/`WMA9Pro`/`WMA9Lossless`）、MPEG（ADTS 为 `AAC`，其余按 `mpegProps->layer()` 写 `MP1`/`MP2`/`MP3`）、MPC（`MPC7`/`MPC8`）、Matroska（`codecName()`）。FLAC/WAV/AIFF/DSF/APE/WV/OGG/Opus **恒返回空串 `""`**。
2. **那 46 首 `.mp3` 为空的两个代码成因**：
   - **成因 A（历史行未重扫，最主要）**：Navidrome 迁移 `20260307175815_add_codec_and_update_transcodings.go` 新增 `codec VARCHAR(255) DEFAULT '' NOT NULL` 时**没有调用 `forceFullRescan()`**。因此升级前已入库、且之后所在目录哈希未变动过的 MP3，增量扫描直接跳过，其 `codec` 列一直保持默认值 `""`；而升级后新增或触发过重扫的 1108 首 MP3 则写入了 `MP3`。
   - **成因 B（极端坏帧或错扩展名容器）**：若文件 ID3v2 后存在超长填充/脏字节导致 `TagLib::MPEG::Properties::layer() == 0`，或实际内容是 RIFF-WAV 封装 MP3 / MP4 等非裸 MPEG 流却用了 `.mp3` 后缀，`extract_codec()` 也会返回空串。
3. **影响与处理建议**：
   - `codec` **不参与任何 ID 计算**；Navidrome 的 `MediaFile.AudioCodec()` 与 Sonus 0.8.0 的 `is_lossless_song()` 在 `codec == ""` 时均已回退到 `suffix`。
   - **第 1 步比对工具**在跑线上副本时会直接分辨出这 46 首属于成因 A（Rust 读出 `MP3`、旧库为 `""`）还是成因 B（文件头确实异常），并在报告中单列核实。
   - **正式切换后**：建议对成因 A 直接写入准确的 `MP3`（比历史空值更干净）；若存在成因 B（真正无法识别 MPEG layer 的文件），则同样写 `""` 并记录诊断告警。

### 2.4 自写纯 Rust 解析器字节级设计

#### 2.4.1 DFF / DSDIFF（P0，主人已定收录，45 文件 / 8.8 GB）

DSDIFF（Philips 1.5 规范）为大端（Big-Endian）变体 IFF 容器，顶层与子 chunk 头均为 **12 字节**（`[u8; 4]` ID + `u64` 大端数据长度，奇数长度后补 1 字节偶对齐填充）：

1. 校验前 4 字节为 `b"FRM8"`，读 `u64` 总长（校验不超文件大小），再校验 4 字节 form type 为 `b"DSD "`。
2. 顺序扫描顶层 chunk（设最大 chunk 数上限如 4096 防止畸形死循环）：
   - `PROP`：前 4 字节须为 `b"SND "`，递归遍历其子 chunk：
     - `FS  `（4B）：`u32` 采样率（DSD64 = `2_822_400`，DSD128 = `5_644_800`，DSD256 = `11_289_600`）；
     - `CHNL`：前 2 字节 `u16` 声道数；
     - `CMPR`：前 4 字节压缩标识，`b"DSD "` 为未压缩，`b"DST "` 为 DST 无损压缩。
   - `DSD `（未压缩音频数据块）：记录 `dsd_data_bytes = chunk_size`，`seek` 跳过不读音频本体。
     - `bit_depth = Some(1)`；
     - `duration_secs = (dsd_data_bytes as f64 * 8.0) / (channels as f64 * sample_rate as f64)`；
     - `bit_rate = ((sample_rate as u64 * channels as u64) / 1000) as u32`（kbps）。
   - `DST `（DST 压缩容器）：进入其子 chunk 找 `FRTE`（6 字节：`u32 num_frames` + `u16 frame_rate`，通常 75 fps），即可精确算出 `duration_secs = num_frames as f64 / frame_rate as f64` 与平均码率 `(dst_chunk_bytes * 8 / duration_secs / 1000)`，无需解码 DST 帧！
   - `DIIN`（可选原生编辑信息块）：提取 `DIAR`（艺人）和 `DITI`（标题）作为兜底标签。
   - `ID3 `（业内通用非标扩展，JRiver / foobar2000 / MP3Tag / TagLib 均支持，位于顶层或 `PROP` 之后）：读取上限受控的字节块，直接交给 `lofty::id3::v2::read` 解析全部 ID3v2 标签、歌词与内嵌封面（`has_cover_art`）。
3. **配合衔接点（无需现在修改 0.8.0 代码）**：
   - `server/src/renditions/mod.rs` 的 `is_dsd_source` 与 `transcode.rs` 在 0.8.0 中已经把 `dff` 当 DSD 转成 24-bit PCM FLAC；
   - **重要发现**：`server/src/library/entities.rs:291` 的 `content_type()` 目前没有 `"dff"` 映射，而 `songs_are_answerable()` 会因为 `content_type("dff") == None` 把含 DFF 曲目的响应回退给不认识 `.dff` 的 Navidrome！因此正式收录 DFF 时须在 `entities.rs` 同步补上 `"dff" => "audio/x-dff"`（仅 1 行）。

#### 2.4.2 DSF（P0，60 文件 / 11.0 GB）

小端（Little-Endian）固定结构：
1. `DSD ` chunk（28 字节）：校验 magic `b"DSD "`、`chunk_size == 28`，读取 `total_file_size: u64` 与 `metadata_offset: u64`。
2. `fmt ` chunk（52 字节）：校验 magic `b"fmt "`、`chunk_size >= 52`，读取 `format_version`（1）、`format_id`（0 = DSD raw）、`channel_num: u32`、`sample_freq: u32`、`bits_per_sample: u32`（1）、`sample_count: u64`（每声道 1-bit 采样数）。
   - `duration_secs = sample_count as f64 / sample_freq as f64`；
   - `bit_rate = ((sample_freq as u64 * channel_num as u64 * bits_per_sample as u64) / 1000) as u32`；
   - `bit_depth = Some(bits_per_sample as u8)`。
3. 若 `metadata_offset > 0 && metadata_offset < file_len`，`seek` 到 `metadata_offset`，校验 `b"ID3"` 头并限制读取长度后交给 `lofty` 解析 ID3v2 标签与封面。

#### 2.4.3 WMA / ASF（P1，决策 5 要求，线上 0 文件）

基于小端 16 字节 GUID + 8 字节长度（含 24 字节头）的对象树：
- 遍历 `Header Object`（`75B22630-668E-11CF-A6D9-00AA0062CE6C`）子对象：
  - `File Properties Object`：`play_duration`（100ns 单位）减去 `preroll`（ms）得精确时长；
  - `Stream Properties Object`（Audio Media GUID）：从 `WAVEFORMATEX` 读 `codec_id`（`0x0160 -> WMA1`、`0x0161 -> WMA2`、`0x0162 -> WMA9Pro`、`0x0163 -> WMA9Lossless`）、`channels`、`sample_rate`、`avg_bytes_per_sec`（换算 `bit_rate`）、`bits_per_sample`；
  - `Content Description Object`：UTF-16LE 的 `title`/`artist`/`copyright`/`comment`；
  - `Extended Content Description Object`：全部 `WM/*` 字符串/布尔/整数属性（如 `WM/AlbumTitle`、`WM/AlbumArtist`、`WM/TrackNumber`、`WM/PartOfSet`、`WM/Lyrics`、`WM/IsCompilation`、ReplayGain、`WM/Picture` 检测封面）；
  - `Header Extension Object` 内的 `Metadata Library Object`：补齐多值与超长属性（如多图/长歌词）。

#### 2.4.4 TAK（P1，决策 5 要求，线上 0 文件）

- 校验前 4 字节为 `b"tBaK"`，依次遍历元数据块（1 字节 type + 3 字节小端 size，遇 `0x00` 结束）：
  - `0x01`（StreamInfo，10 字节位域）：解出 `sample_rate`（`+ 6000` Hz）、`bit_depth`（`+ 8` bit）、`channels`（`+ 1`）、`sample_count`（35-bit），计算时长与音频码率；
- `seek` 到文件尾读取 APEv2 footer（`APETAGEX`），直接交给 `lofty::ape` 解析标签与内嵌图。

### 2.5 明确不收入库的文件格式

与现行 Navidrome 保持一致，以下格式**不收入曲库**：
- **`.ncm`**（线上 86 个 / 1.5 GB）：网易云音乐专有加密封装，非标准音频格式，不做破解/解密；
- **`.iso`**（线上 1 个）：SACD/光盘镜像文件，需外部工具解包；
- **`.cue`**（线上 10 个）：首期不拆分整轨镜像，理由见第 6.7 节。

### 2.6 安全与健壮性边界

- **防 OOM**：为 `lofty` 线程配置 `GlobalOptions::new().allocation_limit(20 * 1024 * 1024)`（对齐 `MaxImageSize = 20MB`）；自写解析器对任意单块元数据/ID3 载荷实施同样的 20 MiB 硬上限，超限跳过该块不崩溃。
- **防畸形文件 / 死循环 / Panic**：所有长度加法使用 `checked_add`，offset 必须单调递增且不超过文件实测长度；chunk/atom/frame 迭代计数设硬上限；解析层严禁 `unwrap()` 和未检查切片，所有异常以结构化 `TagReadError` 返回并继续扫描其余文件。
- **MP3 脏字节窗口**：`ParseOptions::new().parsing_mode(ParsingMode::Relaxed).max_junk_bytes(65_536)`，避免默认 1024 字节窗口过小导致带长 padding 的 MP3 漏读。

---

## 3. ID 规则与方案 A / B 深度分析

### 3.1 核心原语与六类实体的 Go 精确算法

> 以下所有公式均经阅读冻结版 Navidrome 源码（`model/id/id.go`、`model/metadata/persistent_ids.go`、`legacy_ids.go`、`persistence/mediafile_repository.go`）并对照 `server/src/library/entities.rs` 中 Navidrome `0.64.2-sonus.10` 真实夹具输出**逐字符验算通过**。

#### 公共哈希原语

- `encode(u128)`：将 128 位大端无符号整数编码为 **22 位左侧补 `'0'` 的 Base62 字符串**，字母表为 `0-9a-zA-Z`（与 `server/src/id.rs::encode` 完全一致）。
- `NewHash(parts...)`：按顺序把每个 `part` 的 UTF-8 字节加上零宽空格 `\u{200B}`（UTF-8 字节 `0xE2 0x80 0x8B`）送入 MD5，再调用 `encode`：
  $$\text{NewHash}(p_1, \dots, p_n) = \text{encode}\!\left(\text{MD5}\!\left(p_1 \Vert \text{ZWSP} \Vert \dots \Vert p_n \Vert \text{ZWSP}\right)\right)$$
- `go_lower(s)`：按 Go `strings.ToLower` 逐 rune 简单小写（注意 `İ` → `i`，已在 `server/src/library/search.rs::go_lower` 实现）。
- `clear(s)`：对应 `utils/str/str.go:Clear`，仅将 Unicode 引号（`‘’‛′` → `'`，`＂〃ˮײ᳓″‶˶ʺ“”˝‟` → `"`）与破折号（`‐–—−―` → `-`）规范化为 ASCII 字符（**不**去除重音、**不**压缩空白）。

#### 极容易误解的关键区分：`media_file.id` vs `media_file.pid`

| 字段 | 生成方式 | 作用与稳定性机制 |
|---|---|---|
| **`media_file.id`** | **随机 128-bit Base62**（`id.NewRandom()`），**不是哈希值！** | 对外唯一主键（收藏、评分、歌单、播放历史、播放队列、Connect、播放库、R2 镜像全部引用它）。重扫同 `(library_id, path)` 时通过 `putByMatch` 原地保留旧 `id`；文件移动改名时由 Phase 2 借 `pid` 匹配把旧 `id` 迁到新路径。 |
| **`media_file.pid`** | 确定性哈希（`trackPID`） | **仅用于扫描器内部 Phase 2 移动匹配**。数据库中没有任何外键、用户数据表、播放库、R2 镜像或客户端引用 `media_file.pid`。 |

#### 六类实体 ID 公式汇总

1. **艺人 `artist.id`（双重哈希陷阱！）**：
   - 源码 `persistent_ids.go:91-94`：`artistID(name)` 调用 `computePID(mf{AlbumArtist: name}, md, "albumartistid", false, id.NewHash)`。
   - `getPIDAttr("albumartistid")` 先算一次 `h1 = NewHash(clear(go_lower(name)))`，随后 `computePID` 末尾再对 `pid` 做一次 `NewHash(h1)`！
   - 因此实际公式为**双重哈希**（不带 `library_id`）：
     $$\text{artist.id} = \text{NewHash}\!\left(\text{NewHash}\!\left(\text{clear}(\text{go\_lower}(\text{name}))\right)\right)$$
   - **实测验算**（对照 `entities.rs` 夹具与 `consts.go`）：
     - `"Aurora Lane"` → `h1 = 6hhksW4pCnoE4sQEbXAw5y` → **`h2 = 1MNu0aqmjGxOZOiezuZPxB`**（与 `entities.rs:547` 逐字一致）；
     - `"Kenji Mori"` → `h1 = 6y3NHrvjEndzVj0bMFkyNg` → **`h2 = 6DKgjA3l1lUwZU5UWmtlID`**（与 `entities.rs:603` 逐字一致）；
     - `"Various Artists"` → `h1 = 746UnkTmvtNH4yRiXA1H4I` → **`h2 = 63sqASlAfjbGMuLP4JhnZU`**（与 `consts.VariousArtistsID` 逐字一致）；
     - **细节陷阱**：`consts.UnknownArtistID` 在 `consts.go:218` 写成单重哈希 `7lsE5pS09fPS1VuFqwXbia`，但扫描器经 `map_participants.go` 实际写入数据库的 `[Unknown Artist]` 走 `md.artistID()`，产出的是双重哈希 `6QiT23Pg8GAJHZop58uMKH`。

2. **专辑 `album.id`**：
   - 默认规则：`PID.Album = "musicbrainz_albumid|albumartistid,album,albumversion,releasedate"`，`prependLibId = true`。
   - 有 `musicbrainz_albumid` 时：`NewHash("{libID}\\{mbz_album_id}")`；
   - 无 `musicbrainz_albumid` 时（线上 100% 走此分支）：
     - `albumartistid` = **单重哈希** `h1 = NewHash(clear(go_lower(mf.AlbumArtist)))`（注意：用显示字段 `mf.AlbumArtist`，多专辑艺人时是 `"A • B"` 拼接串，且为**单重**哈希而非 `artist.id` 的双重哈希！）；
     - `album` = `clear(go_lower(md.String("album")))`（缺标签时为 `""`，**不是** `"[Unknown Album]"`）；
     - `albumversion` = `md.String("albumversion")`；
     - `releasedate` = 原始清洗后的 `releasedate` 标签（早于 `mapDates()` 回退逻辑）；
     - 拼接：`NewHash("{libID}\\{h1}\\{album}\\{albumversion}\\{releasedate}")`。
   - **实测验算**：`"Kenji Mori"` + `"Twin Discs"` + `albumversion=""` + `releasedate="2020-11-01"` + `libID=1` → **`1EBy5YqDoVDtVWGZVSvlnd`**（与 `entities.rs:600` 逐字一致）。

3. **曲目 `media_file.pid`（彻底查清 `discnumber`/`tracknumber` 疑点！）**：
   - 默认规则：`PID.Track = "musicbrainz_trackid|albumid,discnumber,tracknumber,title"`，`prependLibId = true`。
   - **疑点查证结论（源码实证，非猜测）**：
     - 在 `resources/mappings.yaml` 和 `model/tag.go` 中，曲号与碟号的规范标签键名（canonical key）分别是 **`"track"`** 和 **`"disc"`**，`tracknumber`/`discnumber` 只是别名，在 `metadata.New()` 清洗后不会以 `"tracknumber"`/`"discnumber"` 为键存进 `md.tags`。
     - `persistent_ids.go:61-80` 的 `getPIDAttr()` 只特殊处理了 `albumid`、`folder`、`albumartistid`、`title`、`album` 五个虚拟属性，其余一律直接查 `md.String(model.TagName(attr))`，也就是去查 `md.tags["discnumber"]` 和 `md.tags["tracknumber"]`。
     - **因此，除非用户通过自定义配置把这两个名字显式注册为独立自定义标签，否则这两个字段在 `trackPID` 里永远是空字符串 `""`！**（`persistent_ids_test.go` 之所以通过，是因为单元测试手工构造了 `md.tags["discnumber"]`，绕过了 `metadata.New()` 的别名归一流程。）
     - 对线上全部 2379 首无 `musicbrainz_trackid` 的曲目，`media_file.pid` 实际恒为：
       $$\text{media\_file.pid} = \text{NewHash}\!\left(\text{"\{libID\}\textbackslash\textbackslash\{albumID\}\textbackslash\textbackslash\textbackslash\textbackslash\textbackslash\textbackslash\{mf.Title\}"}\right)$$
       （`albumID` 与 `mf.Title` 之间连续三个反斜杠 `\\\`，对应两个空属性）。
     - **实际影响**：同专辑内若有两首同名曲目（例如 Disc 1 与 Disc 2 都有叫 `"Intro"` 的曲目），它们的 `pid` 会碰撞，仅影响文件移动改名时 Phase 2 的自动匹配精度；只要文件不移动，不影响 `media_file.id`。

4. **文件夹 `folder.id`**：
   - `NewHash(fmt.Sprintf("%d:%s", lib.ID, filepath.Clean(relPath)))`（根目录 `relPath = "."`）。
   - **跨平台注意**：Linux 线上固定使用正斜杠 `/`；在 Windows 本机跑对比工具时必须显式按目标库 OS 风格（默认 `/`）规范化路径，否则会因 `\` 导致 `folder.id` 全部失配。

5. **标签 `tag.id`**：
   - `NewHash(go_lower(tag_name), go_lower(tag_value))`（两段分别追加 `\u{200B}` 再 MD5）。

6. **媒体库 `library.id`**：
   - SQLite 自增整数主键，单库固定为 `1`。

#### 配置影响与 Legacy ID

- **影响 ID 的配置项**：`PID.Track`、`PID.Album`、`Scanner.ArtistJoiner`（影响多专辑艺人时的 `mf.AlbumArtist` 拼接串从而影响 `album.id`）、`Scanner.GroupAlbumReleases`（仅影响 `album_legacy`）、`Tags.*` 自定义标签拆分/别名配置（可能改变艺人列表或让 `discnumber`/`tracknumber` 有值）。线上均使用默认值。
- **Legacy ID（`track_legacy` / `album_legacy`，`legacy_ids.go`）**：仅当 `PID.Track` / `PID.Album` 显式设为这两个值时启用。算法使用裸 `md5.Sum`（**不加 `\u{200B}`**）再 `encode`，且 `library_id == 1` 时不加库号前缀；`album_legacy` 受 `Scanner.GroupAlbumReleases` 影响并使用 `mapDates()` 后的年份。Rust 侧实现成本极低（~40 行），建议保留兼容以通过 Go 金标准单测。

---

### 3.2 方案 A vs 方案 B 详细对比

#### 方案 A：沿用 Go 的既有 ID 规则（细分为 A1 与 A2）

- **A1（严格复现）**：所有 6 类 ID 连同 `artist.id` 双重哈希、`album.id` 单重 `albumartistid`、`media_file.pid` 中 `discnumber`/`tracknumber` 为空的怪处全部原样复现。
- **A2（保留全部对外 ID，仅修正内部 `media_file.pid`）**：`media_file.id`、`album.id`、`artist.id`、`folder.id`、`tag.id` 100% 沿用 Go 规则不动；仅在切到 Rust 扫描器后把 `media_file.pid` 修正为真正读取规范化后的 `disc` 与 `track`。
  - **为什么 A2 零破坏？** 因为 `media_file.pid` 没有任何外部表引用（既不在 `annotation`/`playlist_tracks`/`scrobbles`/`playqueue` 里，也不在 `sonus-renditions.db`、`sonus-mirror.db` 或客户端里），只在 Phase 2 移动识别时内部比对！切换时只需对现有 `media_file.pid` 做一次单列回填（且在首次运行 Phase 2 前先完成重算，或切换前保持 A1、切换稳定后再开启 A2）。

#### 方案 B：启用全新 ID 规则 + 全量数据迁移

假设换用全新、更整洁的 ID 规则（例如：单重 BLAKE3/SHA-256 或统一单重 MD5、修复 `artist.id` 双重哈希、让 `album.id` 直接引用 `artist.id`、修复 `trackPID` 并考虑内容指纹等）。若启用方案 B，**必须同步迁移以下 4 大存储域里的全部引用**：

1. **`navidrome.db` 主库（21 张表）**：
   - 实体主键与外键列：
     - `media_file`：`id`、`pid`、`artist_id`、`album_id`、`album_artist_id`、`folder_id`，以及 JSON 列 `participants`（内含 `artist.id`）和 `tags`（内含 `tag.id`）；
     - `album`：`id`、`album_artist_id`，以及 JSON 列 `participants`、`tags`、`folder_ids`；
     - `artist`：`id`，以及 JSON 列 `similar_artists`；
     - `folder`：`id`、`parent_id`；
     - `tag`：`id`；
     - 关联表：`library_artist(artist_id)`、`library_tag(tag_id)`、`media_file_artists(media_file_id, artist_id)`、`album_artists(album_id, artist_id)`、`media_file_tags(media_file_id, tag_id)`、`album_tags(album_id, tag_id)`；
   - 用户状态与播放记录：
     - `annotation`：`item_id`（按 `item_type` 分别对应 `media_file` / `album` / `artist` / `playlist`）；
     - `bookmark`：`item_id`（`media_file.id`）；
     - `playlist_tracks`：`media_file_id`；
     - `playlist`：`rules` JSON（智能歌单条件中若按 ID 过滤）；
     - `playqueue`：`items`（逗号分隔的 `media_file.id` 列表）与 `current`；
     - `scrobbles` 与 `scrobble_buffer`：`media_file_id`；
     - `share`：`resource_ids`（逗号分隔的实体 ID，按 `resource_type` 区分）；
   - 封面与 Sonus 扩展：
     - `item_artwork` 与 `artwork_queue`：`item_id`（按 `item_kind` 分别对应 `mf`/`al`/`ar`/`pl`）；
     - `sonus_connect_session`：`session` JSON 与 `lists` JSON 中嵌入的 `media_file.id`、`album.id`、`playlist.id`。
   - FTS5 重建：若 `rowid` 或文本有变，需对三张 FTS5 表执行 `rebuild`。
2. **`sonus-renditions.db`（0.8.0 播放库）与磁盘成品目录**：
   - 表列：`sonus_rendition(song_id, album_id)`、`sonus_track_loudness(song_id, album_id)`、`sonus_album_loudness(album_id)`、`sonus_rendition_orphan(song_id)`；
   - 磁盘文件：若改动 `media_file.id`，磁盘上 `<shard>/<song_id>_<version>_<tier>.<ext>` 全部要按新 shard 重命名搬移（否则触发整库 2379 首重新转码！）。
3. **`sonus-mirror.db` 与 Cloudflare R2 存储桶**：
   - 表列：`sonus_r2_object(key = "m/<song_id>/<version>", item = song_id)`；
   - 远端 R2 对象：若改动 `media_file.id`，R2 桶中上千个对象键全变，需要重新上传或服务端 copy+delete 并重建全部 manifest。
4. **三端客户端（Windows / Android / Web）**：
   - 客户端本地数据库/缓存按 `song.id`/`album.id`/`artist.id` 索引，换 ID 后缓存全部失效，需要全量重新同步与重下离线缓存。

#### 方案 B 的迁移核对与失败回滚机制（如主人选 B）

- **迁移前**：停止服务进入只读维护窗口 → 完整冷备 `navidrome.db`（含 checkpoint 后的 WAL）、`sonus-renditions.db`、`sonus-mirror.db` 到带时间戳的备份目录并记录 SHA-256。
- **离线副本执行**：所有 SQL 迁移仅在**副本文件**上执行，先构建完整映射表 `id_migration_map(kind, old_id, new_id)`，强制检查 `old_id <-> new_id` 严格 1 对 1 双射（0 丢失、0 冲突）。
- **迁移后自动核对清单**（全部通过才允许切换）：
  1. `PRAGMA integrity_check` 与 `PRAGMA foreign_key_check` 零错误；
  2. `media_file` / `album` / `artist` / `folder` / `tag` 行数守恒，按 `(library_id, path)` 100% 对齐；
  3. `annotation` 按 `(user_id, item_type)` 汇总：`starred` 总数、`rating` 总和、`play_count` 总和前后严格相等，且每一条记录通过路径/名称反查均指向同一实体；
  4. `scrobbles` 行数与 `(user_id, submission_time, path)` 集合 100% 相等；
  5. 17 条歌单的 `playlist_tracks` 逐条按位置 `(pos, path)` 100% 一致；
  6. `playqueue` 与 `sonus_connect_session` 中不存在任何失效 ID；
  7. `sonus-renditions.db` 中每条成品与响度记录均指向有效新 `song_id` / `album_id` 且磁盘文件存在；
  8. `sonus-mirror.db` 与 R2 账本无悬挂键。
- **失败回滚**：只要上述任一校验失败，直接丢弃迁移副本，恢复冷备数据库文件启动原服务；磁盘文件/R2 搬迁采用两阶段（先复制/硬链接，验证通过后才删旧），保证任意中断点均可秒级无损退回。

#### 方案 A vs 方案 B 总结与建议

| 对比维度 | 方案 A1（完全沿用 Go） | 方案 A2（对外 ID 沿用 Go，仅修内部 `pid`） | 方案 B（全新 ID + 全库迁移） |
|---|---|---|---|
| 用户数据丢失/脱钩风险 | **极低（零迁移）** | **极低（仅刷新内部 `pid` 列）** | **高**（横跨 3 个 DB + JSON 列 + 磁盘成品 + R2 + 三端缓存） |
| 过渡期与冻结版 Go 共存 | 完全兼容 | 切完 Rust 扫描后再开 A2，完全兼容 | **不可共存**（Go 仍按旧规则算 ID，必须等阶段 8 下线 Go 才能切） |
| 0.8.0 播放库与 R2 镜像影响 | 零影响，零重传 | 零影响，零重传 | 若改 `media_file.id` 需搬移本地成品并重写 R2 对象 |
| 客户端缓存影响 | 无感升级 | 无感升级 | 三端需全量重建本地缓存 |
| 收益 | 零风险平稳替换 | 零风险 + 修复同专辑同名歌移动匹配 | 仅消除「内部哈希不够优雅」（对用户完全不可见） |

> **我们的强烈建议**：选择 **方案 A（分两步：第 1 步和切换期用 A1 做到与 Go 零差异验证，切完确认稳定后再按需开启 A2 修正 `media_file.pid` 读 `disc`/`track`）**。
> 理由：对用户而言，22 位 Base62 ID 只是不透明主键，换新哈希公式几乎没有用户可感知收益，却要承担跨 3 个数据库、R2 存储桶和三端客户端的巨大迁移风险，且会卡死过渡期并行验证。用 A1 → A2 既守住「零数据丢失」红线，又能在不惊动任何外部引用的前提下把 `disc`/`track` 匹配缺陷修掉。

---

## 4. 只读比对工具设计（第 1 步交付）

第 1 步交付的比对工具既服务于本机夹具测试，也用于后续由 Claude（经主人同意）在 NAS 试运行容器里直接对照真实曲库（2379 首 + 45 DFF）做验证。

### 4.1 形态与发布方式

集成在主二进制 `sonus-server` 中作为独立 CLI 子命令（与现有的 `enrolment-code`、`r2-restore` 保持一致），自动随 `server/Dockerfile` 编译为静态 Linux musl 二进制 `/app/sonus-server`，无需额外工具镜像或外部依赖：

```bash
# 对照一份 Navidrome 数据库与音乐目录执行只读扫描比对
sonus-server scan-compare \
  --db /path/to/navidrome.db \
  --music /music \
  [--config /data/navidrome.toml] \
  [--id-mode go|proposed] \
  [--format text|json] \
  [--work-db /tmp/sonus-scan-compare.db] \
  [--max-samples 20]

# 单文件诊断：打印纯 Rust 读出的原始标签、规范化字段、音频属性与计算的 ID
sonus-server inspect-tags /music/path/to/song.dff
```

### 4.2 四重只读防线（绝不写输入 DB 与音乐目录）

1. **输入数据库强制只读**：SQLite 以 `SQLITE_OPEN_READ_ONLY` + `PRAGMA query_only = ON` 打开；默认使用只读 URI（不创建 `-wal`/`-shm`；若输入 DB 处于在线 WAL 模式，建议外部先拷贝快照副本传入，或通过 `--snapshot-to /tmp/...` 只读复制后再比对）。
2. **音乐目录绝对只读**：仅调用只读 `open`/`read_dir`/`symlink_metadata`，绝不写入、修改或删除音乐目录内任何文件。
3. **临时库完全隔离**：Rust 扫描器把结果写入独立的临时 SQLite（默认 `/tmp/sonus-compare-<pid>.db` 或内存库，可通过 `--work-db` 指定位置以便事后抽查），退出时自动清理临时文件。
4. **自动化只读断言**：集成测试在运行 `scan-compare` 前后校验输入 DB（含 `-wal`/`-shm`）和音乐目录树全部文件的 `mtime` 与 SHA-256，严格断言 0 字节写入。

### 4.3 比对策略（同时支持方案 A 与方案 B）

由于 `media_file.id` 在全新扫描时是随机值，比对工具不能直接按 `media_file.id` 做 join，而是按**自然业务键**对齐并逐列验证：

| 表 | 对齐键 | 方案 A（`--id-mode go`）验收口径 | 方案 B（`--id-mode proposed`）验收口径 |
|---|---|---|---|
| `folder` | `(library_id, path)` | `id`、`parent_id`、`num_audio_files`、`num_playlists`、`image_files`、`hash`（注：新增 DFF 目录的 `num_audio_files` 与 `hash` 标记为预期差异） | 验证 `old_id -> new_id` 严格 1-to-1 双射 |
| `media_file` | `(library_id, path)` | 确定性 **`pid`、`album_id`、`artist_id`、`album_artist_id`、`folder_id` 零差异**；其余所有标签列、音频属性列、`tags` JSON、`participants` JSON、`has_cover_art`、`full_text`、`search_normalized` 逐列比对 | 验证每条旧记录均有唯一对应新行，导出 `old_id -> new_id` 完整迁移映射表并检查无合并碰撞、无分裂 |
| `album` | 方案 A 按 `id`；方案 B 按聚合自然键 | `id` 零差异；逐列比对 `name`、`album_artist_id`、`song_count`、`duration`、`size`、`min/max_year`、`discs`、`tags`、`participants`、`folder_ids`、`full_text` | 验证所有旧 `album.id` 1-to-1 映射，统计受影响的外键行数 |
| `artist` | 方案 A 按 `id`；方案 B 按规范名 | `id` 零差异；比对 `name`、`sort_artist_name`、`order_artist_name`、`mbz_artist_id`、`full_text`、`search_normalized` | 验证旧 `artist.id` 1-to-1 映射 |
| `tag` / 关联表 | `(tag_name, tag_value)` 及展开集合 | `tag.id` 零差异；`media_file_artists`、`album_artists`、`media_file_tags`、`album_tags`、`library_artist.stats`、`library_tag` 集合严格一致 | 验证关联关系在映射后集合同构 |

### 4.4 差异分级输出

报告将所有差异按严重度分为三档，方便快速判断能否上线：
- **`FATAL`（阻断项）**：方案 A 下任意确定性 ID 差异；已有支持格式曲目漏扫或解析失败；`title`/`album`/`artist`/`album_artist`/`track_number`/`disc_number`/`year`/`genre`/`compilation`/ReplayGain/MBID/`participants`/`tags` 差异。
- **`EXPECTED`（可解释预期差异）**：新增收录的 `.dff` 文件（如线上 45 首）；历史未重扫 MP3 的空 `codec` 补齐为 `MP3`；M4A AAC `bit_depth`（若主人选择 `NULL` 而非 TagLib `16`）；`duration` ±0.01s 舍入误差；VBR/估算 `bit_rate` ±1 kbps 误差。
- **`INFO`（统计与诊断）**：总耗时、吞吐（首/秒）、峰值内存、按扩展名分布、跳过的不可读/不支持文件清单（`.ncm`/`.cue`/`.iso`/坏文件），以及前 `N` 个差异样例路径。

---

## 5. 切换、阶段 6 对接与表结构移交方案（仅方案设计，不执行）

### 5.1 关闭 Go 扫描器并接管扫描接口

待第 1 步比对通过、且阶段 7 后续写作步骤（7b–7e）完成并经主人同意开启切换开关（如 `SONUS_RUST_SCANNER=true`，开发期默认 `false`，正式稳定后反转默认 `true`）时：

1. **禁止 Go 启动扫描器**：`server/src/config.rs` 在构造内置 Navidrome 子进程环境变量时强制注入：
   - `ND_SCANNER_ENABLED=false`（关闭定时、启动与手动扫描调度）；
   - `ND_SCANNER_SCHEDULE=0`、`ND_SCANNER_WATCHERWAIT=0`（双重兜底关闭定时与监视器）。
2. **网关接管路由**：`server/src/routes.rs` 将 `/rest/startScan`、`/rest/startScan.view`、`/rest/getScanStatus`、`/rest/getScanStatus.view` 纳入本地处理（校验管理员权限与普通用户权限规则，对齐 `navidrome/server/subsonic/library_scanning.go`），不再透传给 Go。
   - **安全与权限**：`startScan` 沿用 Navidrome 语义（需已登录用户，若带 `target` 参数校验该用户对目标 `library_id` 有访问权；单库且空 path 时退化为全库扫描）；`getScanStatus` 返回与 Go 同字段的 Subsonic JSON/XML。
3. **确保 `media_file` 与 0.8.0 播放库兼容**：增量扫描未改动的文件严禁无故改写 `media_file.updated_at`、`size`、`path`，避免触发 `server/src/renditions/worker.rs` 每 15 分钟巡检时误判文件变化而重复转码。

### 5.2 过渡期双写边界与并发安全

在 Go 退役（阶段 8）之前，Rust 网关与冻结版 Navidrome 仍共存于同一容器并共享 `navidrome.db`（WAL 模式）：

- **不会出现扫描表双写**：只要 `ND_SCANNER_ENABLED=false` 生效，Go 进程完全不会写 `folder`、`media_file`、`album`、`artist`、`tag`、`library_artist`、`library_tag`、`media_file_artists`、`album_artists`、`media_file_tags`、`album_tags` 及扫描类 `property`，这些表由 Rust 扫描器**独占写入**。
- **共存共享表的写锁协调**：
  - `artwork_queue` / `item_artwork`：过渡期内 Go 的 `artwork.Worker` 仍负责拉取/落盘封面，Rust 扫描器仅按与 Go 完全一致的 SQL 格式做 `INSERT`/`DELETE` 入队和失效，彼此通过主键冲突语义与 CAS 字段兼容。
  - `annotation` / `playlist` / `playlist_tracks`：用户通过 Rust 写入模块（`server/src/library/writes.rs`）或 Go 原生 API 修改收藏、评分、播放、手动歌单；扫描器仅在 Phase 3 刷新 `album`/`artist` 聚合播放数及 Phase 4 更新 `sync = 1` 的文件歌单，全部遵循 `server/src/db.rs` 的 `BEGIN IMMEDIATE` + `_busy_timeout=15000` + **极短事务**，绝不在事务内做磁盘 IO 或读标签。

### 5.3 与阶段 6（Web 管理端）的扫描控制接口约定

因阶段 6 分支 `gemini/phase6-step0`（`docs/sonus-admin.md`）尚未合入 `main`，此处先定义 Rust 侧 `server/src/scanner/` 暴露的控制接口，待阶段 6 落地后直接对接同一 trait：

```rust
/// 扫描触发参数（兼容 Subsonic startScan 与阶段 6 管理接口）
pub struct ScanRequest {
    pub full: bool,
    pub targets: Vec<ScanTarget>, // 空表示全库；非空为 (library_id, rel_folder_path)
}

/// 扫描实时状态快照（直接映射 Subsonic getScanStatus 与 /sonus/v1 状态接口）
pub struct ScanStatus {
    pub scanning: bool,
    pub scan_type: String,           // "full" | "quick" | "selective" | ""
    pub count: u64,                  // 已处理曲目数
    pub folder_count: u64,           // 已处理目录数
    pub started_at: Option<String>,  // RFC3339
    pub elapsed_ms: u64,
    pub last_scan_at: Option<String>,
    pub last_error: String,
    pub issues_count: u64,           // 本轮坏文件/跳过文件计数（若启用）
}

/// 推送给阶段 6 SSE / WebSocket 的扫描进度事件
pub enum ScanEvent {
    Started { scan_type: String, full: bool },
    Progress { count: u64, folder_count: u64, elapsed_ms: u64 },
    Finished { status: ScanStatus },
    Failed { error: String },
}

/// 阶段 6 管理接口与 Subsonic startScan/getScanStatus 共用的控制抽象
pub trait ScannerControl: Send + Sync {
    fn status(&self) -> ScanStatus;
    fn start_scan(&self, req: ScanRequest) -> Result<ScanStatus, ScanTriggerError>;
    fn subscribe(&self) -> tokio::sync::broadcast::Receiver<ScanEvent>;
}
```

- 在阶段 6 合并前，阶段 7 同时提供自由函数入口（`scanner::start_scan`、`scanner::status`、`scanner::subscribe`），阶段 6 接入时实现 `ScannerControl` 零改造对接。
- 过渡期未启用 Rust 扫描器时，阶段 6 提供的「转发给 Go」实现继续工作；开启 Rust 扫描器后注入 `RustScannerHandle` 即可无缝切换。

### 5.4 表结构管理权从 goose（`20260922230428`）移交给 Rust

遵守路线图原则 3，分两段完成：

1. **阶段 7 过渡期（Go 仍在运行）**：
   - `navidrome.db` 中属于 Navidrome 的表结构**严格冻结在 goose `20260922230428`**，不动既有表 DDL（满足 `server/src/db.rs::SCHEMA_VERSION` 强校验与 Go 自身 ORM 期望）。
   - 阶段 7 若需额外持久化扫描器自有数据（例如坏文件清单 `sonus_scan_issue`、快速增量缓存 `sonus_scan_folder_state`），**仅新增 `sonus_*` 独立表**（与现有的 `sonus_connect_session` 做法完全一致），Go 完全不可见、零风险。
2. **阶段 8 下线 Go 时的移交步骤**：
   - 在 `server/src/db/migrations/` 引入嵌入式顺序迁移引擎与版本号表 `sonus_schema_version(version INTEGER PRIMARY KEY, applied_at TEXT NOT NULL)`；
   - **存量库接管**：启动时检查若 `sonus_schema_version` 不存在但 `goose_db_version` 最新成功版本等于 `20260922230428`，则验证关键表/触发器完整后直接写入基线版本 `version = 1`（对应冻结结构），不重复建表，并将 `goose_db_version` 保留为只读历史表不再写入；若 `goose_db_version` 低于 `20260922230428`，拒绝启动并提示先以旧版完成升级。
   - **全新空库建库**：若两张版本表均不存在，由 Rust 直接执行内嵌的完整基线 DDL（等价于 `20260922230428` 最终状态）并写入 `version = 1`，随后顺序应用后续 Rust 迁移（`version = 2, 3, ...`）。
   - 移交完成后，所有新增列、索引优化、历史冗余清理均由 Rust 单方演进。

---

## 6. 哪里能比 Navidrome 做得更好

以下每项均以冻结版 Navidrome 为基准，明确列出**好处、代价、风险、对主人已有数据的影响，以及过渡期（Go 退役前）能否直接放进现有表结构**。

### 6.1 收录 DFF（DSDIFF）（主人已定）

- **好处**：线上 45 个（8.8 GB）高品质 DSDIFF 音频正式进曲库并可播放（0.8.0 播放库已支持 DSD→24bit FLAC 转码）。
- **代价**：自写纯 Rust DSDIFF 容器解析器（~250 行）+ `server/src/library/entities.rs` 补 1 行 `"dff" => "audio/x-dff"`。
- **风险**：少数非标工具生成的 DFF 可能无 `ID3 ` 块，此时自动回退 `DIIN` 或文件名作为标题，不会失败。
- **对已有数据影响**：零影响（纯新增 45 首，不碰已有 2379 首 ID）。
- **过渡期可行性**：**过渡期即可落地**（完全放得进现有 `media_file` 表；只需补齐 `entities.rs` 的 MIME 映射，防止 Rust 网关把 DFF 请求回退给不认识 `.dff` 的 Navidrome）。

### 6.2 更省的 1 分钟增量扫描（面向 Unraid FUSE）

- **现状痛点**：正式环境每 1 分钟扫一次；Go 每次都要全盘 `readdir` 全部 1314 目录并 `stat` 全部 4172 文件，即便没有任何新增/修改，持续产生 FUSE 元数据 IO，甚至影响机械硬盘休眠。
- **改进方案**：
  - **两级增量策略**：默认「快速增量」优先对比目录 `mtime`（若目录自身 `mtime` 与上次记录一致且未在兜底周期内，直接跳过对该目录内文件逐个 `stat`，只扫目录树），同时每小时（可配置，如 `1h`）自动做一次完整文件级 `stat` 兜底巡检，捕捉只改文件内容/标签却未改父目录 `mtime` 的极少数情况；保留「严格模式」（每轮全量 `stat`，等价 Go）可配置切回。
  - **异步并发读标签 + 轻量封面检测**：读标签阶段并行利用多核（可配并发度），且避免不必要的数据拷贝。
- **好处**：无变动时的 1 分钟增量扫描系统调用次数从 ~5500 次降到 ~1314 次目录 stat（下降 ~75%），大幅减轻 Unraid `/mnt/user` shfs 压力。
- **代价**：需多维护一份轻量的目录快速状态（可存于内存 + additive 表 `sonus_scan_folder_state`）。
- **风险**：如果用户在 Unraid 上用外部标签工具就地修改单首歌标签（未新增/删除文件，文件系统的目录 `mtime` 不会变），最长延迟到下一次兜底巡检（如 1 小时）或手动点扫描才被发现。**对策**：兜底周期可配（例如 15m/1h），且在管理界面支持一键增量/全量扫描。
- **对已有数据影响**：零影响。
- **过渡期可行性**：**过渡期即可落地**（不需要改 Navidrome 既有表）。

### 6.3 读标签更准确

- **改进点**：
  1. 彻底补齐历史 46 首空 `codec` MP3（一次全量扫描补为 `MP3`）；
  2. ID3v2 `TIPL`/`TMCL` 原生按键值对解析，不再像 TagLib 那样拼成空格字符串再靠正则硬拆（避免艺人名含 `"engineer"`/`"producer"` 等词时被误拆）；
  3. 完整支持 ID3v2 四字符 `TXXX`、多值 MP4 原子、Opus 48000 Hz 规范采样率、FLAC 36-bit 采样数防溢出；
  4. 结合方案 A2，切完 Rust 扫描器后把 `media_file.pid` 修正为真正包含 `disc` 与 `track`，修复同专辑同名曲目移动匹配碰撞。
- **好处**：元数据、多角色贡献者与重命名追踪更准确。
- **代价**：自维护细粒度容器标签提取代码（第 1 步即完成）。
- **风险**：若某些极老曲目在 TagLib 下曾被错误拆出不同艺人，可能轻微改变次要参与者（`engineer`/`producer` 等），**不改变**主要 `album_artist`、`album.id` 与 `media_file.id`；第 1 步只读比对会在上线前逐首暴露全部差异。
- **对已有数据影响**：不改既有曲目/专辑/主艺人 ID（`codec` 补齐不会触发 0.8.0 播放库重转 MP3，因 `is_lossless_song` 对 MP3 恒为 false）。
- **过渡期可行性**：**过渡期即可落地**（完全放得进现有表结构）。

### 6.4 坏文件与跳过文件的可视化（管理界面可见）

- **现状痛点**：Go 扫描器遇到读标签失败、权限错误或不支持格式（如线上 86 个 `.ncm`、10 个 `.cue`、1 个 `.iso`）时只在滚动日志里打一条 WARN/DEBUG，主人无法直观知道「曲库里哪些文件没进库、为什么没进」。
- **改进方案**：新增独立 additive 表 `sonus_scan_issue(id, library_id, path, category, detail, file_size, file_mtime, detected_at, dismissed)`，按类别归档：
  - `corrupt_or_unreadable`（文件损坏、截断、权限不足、畸形标签）；
  - `unsupported_format`（`.ncm`、`.iso`、`.cue` 等，按扩展名聚合展示数量，避免刷屏）；
  - `symlink_blocked`（指向媒体库外的危险符号链接）；
  - `playlist_missing_track`（`.m3u` 歌单里找不到的失效曲目路径）。
  并接入阶段 6 管理界面展示，支持按类别折叠/忽略。
- **好处**：曲库完整性一目了然，排障再也不用翻容器日志。
- **代价**：新增一张小表与管理端查询接口。
- **风险**：极低；每次扫描结束自动清理已修复/已删除路径的旧记录。
- **对已有数据影响**：零影响。
- **过渡期可行性**：**过渡期即可落地**（`sonus_*` additive 独立表，不触碰 Navidrome 表）。

### 6.5 扫描期间不阻塞用户读写（短事务 + 写让步）

- **现状痛点**：Go 扫描大量文件或 Phase 3/GC 阶段在 SQLite 单写锁下容易产生数秒级写阻塞，导致播放上报（scrobble）、收藏、歌单编辑或 Connect v2 持久化撞锁变慢。
- **改进方案**：
  - 文件遍历与标签解析完全在无锁线程池执行，产出纯内存结构后再送入写通道；
  - 写通道按小批次（每目录或每 50 首为一个短事务）使用 `BEGIN IMMEDIATE` 写入，批间释放锁并按需短让步（如有前台写入等待优先放行）；
  - GC 与统计刷新拆为短小语句，避免长事务拖住 WAL checkpoint。
- **好处**：即便触发全量扫描，客户端点红心、切歌记录播放次数、改歌单仍维持毫秒级响应。
- **代价**：实现上需要清晰的「读阶段 / 写批次」管道边界（在 Rust 中反而更干净）。
- **风险**：极低（扫描中断后靠目录哈希和 `full_scan_in_progress` 标志自动续扫，与 Go 幂等模型一致）。
- **对已有数据影响**：零影响。
- **过渡期可行性**：**过渡期即可落地**。

### 6.6 安全与路径边界加固

- **改进点**：
  - 符号链接若开启跟随，必须校验 `canonicalize()` 后的真实路径仍严格位于 `library.path` 根目录之内，越界一律拦截并记入 `sonus_scan_issue`（防御软链逃逸读取 `/etc` 或其他宿主机卷）；
  - 读标签单块内存上限 20 MiB + chunk/frame 数量上限 + 全链路 `Result` 防 panic（并同步更新 `server/SECURITY.md`）。
- **好处**：消除恶意/坏文件导致服务 OOM、崩溃或路径穿越风险。
- **代价**：每次遇到符号链接多一次 `canonicalize` 系统调用（线上目前 0 个符号链接，实际开销为 0）。
- **风险**：如果未来故意用符号链接引用 `/music` 外部路径会被拦住（若真有该需求，可通过显式配置白名单放行）。
- **对已有数据影响**：零影响。
- **过渡期可行性**：**过渡期即可落地**。

### 6.7 整轨文件 + `.cue` 分轨评估（建议不进阶段 7，留作阶段 8 后可选）

- **现状**：线上曲库有 10 个 `.cue` 文件，现行 Navidrome 不解析 `.cue`。
- **好处**：若这 10 个 `.cue` 对应未拆分的整轨 WAV/FLAC/APE，支持分轨后可按单曲显示、跳转、收藏和入歌单。
- **代价与高风险**：
  1. **表结构不兼容（过渡期无法落地）**：现行 `media_file` 假设「1 首歌 = 1 个独立文件路径」，既没有 `cue_start_ms` / `cue_end_ms` / `cue_parent_path` 列，`(library_id, path)` 唯一性及流媒体接口（`stream.rs`）、0.8.0 播放库（`renditions/worker.rs` 按文件转码）、R2 镜像、Go 侧读取均不支持虚拟切片曲目；
  2. **容易产生重复曲目与 ID 变动**：很多抓轨目录里 `.cue` 只是 Exact Audio Copy 留下的日志伴随文件，实际音频已是分轨单曲；盲目解析 `.cue` 可能导致重复入库，且把已有整轨改成多首虚拟曲会让原整轨 ID 失效（丢失原整轨上的收藏/播放数）。
- **建议**：**阶段 7 不做 `.cue` 分轨**（10 个 `.cue` 可在 `sonus_scan_issue` 中透明归类为「忽略的辅助/分轨文件」；若主人确有整轨文件，离线用工具无损拆成单曲最稳妥，或待阶段 8 下线 Go、Rust 接管表结构后再单独评估设计）。

### 6.8 远期可选（阶段 8 之后）：扫描与播放库 / 封面引擎直连事件

- **现状**：0.8.0 播放库每 15 分钟轮询 `media_file`，Go 封面 worker 每 5 秒轮询 `artwork_queue`。
- **阶段 8 后改进**：扫描器入库新曲或变更曲目后直接通过进程内异步事件通知播放库与 Rust 封面引擎，新入库的歌几秒内就开始准备播放版与封面，无需等待轮询间隔。
- **过渡期限制**：阶段 7 保持零改动 `server/src/renditions/`，封面仍复用 `artwork_queue`，待阶段 8 后对接。

---

## 7. 要主人定的事

以下事项需要主人拍板后，我们再推进第 2 步及后续入库写作开发（第 1 步纯 Rust 读标签与只读比对工具不受影响，可先推进）。

### 决策 1：ID 规则选方案 A 还是方案 B？

- **选项**：
  - **A1**：所有 ID 100% 沿用 Go 现有规则（含 `artist.id` 双重哈希与 `media_file.pid` 中 `discnumber`/`tracknumber` 为空的怪处）。
  - **A2（推荐）**：所有对外 ID（`media_file.id`、`album.id`、`artist.id`、`folder.id`、`tag.id`）100% 沿用 Go 现有规则；**第 1 步比对与切换期用 A1 验证零差异，切换稳定后仅把扫描器内部 `media_file.pid` 修正为真正读 `disc`/`track`**（不改任何外部引用）。
  - **B**：启用全新 ID 规则，并执行一次涵盖 `navidrome.db`、`sonus-renditions.db`、`sonus-mirror.db`、本地成品文件与 R2 对象的全量离线迁移 + 校验。
- **建议与理由**：推荐 **A2**。零数据迁移风险、零 R2 重传、三端客户端零缓存失效、过渡期可与 Go 无缝共存，同时还能修复同专辑同名曲目改名匹配的隐患。

### 决策 2：增量扫描策略与默认定时周期

- **背景**：正式服务器目前配置 `ND_SCANSCHEDULE=1m`（每分钟一次），曲库在 Unraid `/mnt/user` FUSE 上。
- **选项**：
  - **A（推荐）**：继续读取用户配置的 `ND_SCANSCHEDULE`（兼容现有 `1m`），默认采用**「目录 mtime 快速增量 + 每 1 小时一次全文件 stat 兜底」**（并保留配置开关可切回每轮全文件 stat 严格模式）。
  - **B**：和 Go 一样每轮全盘 `stat` 全部 4172 文件，不跳过目录内文件 stat。
  - **C**：把默认定时扫描改为较长周期（如 `5m` 或 `15m`），需要立即入库时手动点扫描（仍尊重显式设置的 `ND_SCANSCHEDULE`）。
- **建议与理由**：推荐 **A**。既保留 1 分钟内发现新歌的体验，又能把无变动时的 Unraid FUSE 系统调用降 ~75%，并用定时兜底解决就地改标签的漏检问题。

### 决策 3：文件夹实时监视（`fsnotify` Watcher）要不要？

- **背景**：正式曲库挂在 Unraid `/mnt/user`（shfs FUSE），Docker 容器内对 FUSE 的 inotify 事件并不可靠且有 watch 数量上限。
- **选项**：
  - **A（推荐）**：默认关闭实时监视，以快速定时增量扫描为主；预留开关供非 FUSE 本地盘部署按需启用（阶段 7d 视需要决定是否实现）。
  - **B**：默认开启实时监视。
  - **C**：干脆不做实时监视，只保留定时扫描 + 手动触发扫描。
- **建议与理由**：推荐 **A**（若只考虑当前 Unraid 主力环境，**C** 更精简省维护；若希望通用化保留选项则选 **A**）。

### 决策 4：歌单文件导入细节（`.m3u`/`.m3u8` 必做，`.nsp` 要不要？）

- **背景**：线上 17 个歌单**全部**来自 17 个 `.m3u` 文件，`.m3u`/`.m3u8` 导入必做。
- **选项**：
  - **A（推荐）**：完整支持 `.m3u` / `.m3u8`，同时兼容读取 `.nsp`（Navidrome 智能歌单 JSON 导入，代码量很小，保留生态兼容）。
  - **B**：只做 `.m3u` / `.m3u8`，不做 `.nsp`（后续如需智能歌单再在 Sonus 自己设计）。
- **建议与理由**：推荐 **A**，成本极低且不丢 Navidrome 既有能力；如果主人明确不用 `.nsp` 也可直接选 **B**。

### 决策 5：坏文件与不支持格式（`.ncm`/`.cue`/`.iso`）的处理与展示

- **背景**：线上目前有 86 个 `.ncm`、10 个 `.cue`、1 个 `.iso`；未来还可能遇到截断/损坏的音频或失效歌单路径。
- **选项**：
  - **A（推荐）**：新增独立表 `sonus_scan_issue` 记录扫描问题，明确分为「坏文件/读取失败」「不支持的格式（按后缀汇总）」「歌单失效路径」「越界符号链接」四类，在阶段 6 管理界面展示并允许忽略/静音某类后缀。
  - **B**：只在服务器日志中记录，不落库、不在管理界面展示（与 Navidrome 现行一致）。
- **建议与理由**：推荐 **A**。新增独立 `sonus_*` 表不破坏过渡期表结构，同时让主人一眼看清曲库缺漏。

### 决策 6：第 6 节其余改进项逐条确认

| 编号 | 改进项 | 我们的建议 | 说明 |
|---|---|---|---|
| 6a | **M4A (AAC) `bit_depth` 字段**：写 `NULL`（准确）还是对齐 TagLib 写 `16`？ | 建议写 **`NULL`** | AAC 有损编码本身无 PCM 位深；`NULL` 更准确，第 1 步比对工具将此项标为预期差异（线上仅 6 首 M4A）。若追求与 TagLib 100% 字节级一致可选 `16` |
| 6b | **46 首历史空 `codec` MP3**：切换后全量扫是否自动补齐为 `MP3`？ | 建议**自动补齐** | 补齐后数据更一致，且不改变 ID、不触发播放库重转；第 1 步比对会先核实这 46 首是否全为历史未重扫导致 |
| 6c | **读标签精度改进**（ID3v2 `TIPL`/`TMCL` 原生键值对、四字符 `TXXX`、多值 MP4、Opus 48000 Hz、FLAC 36-bit 防溢出） | 建议**全部采纳** | 均不改动既有主 ID，且第 1 步只读比对会逐项列出与 TagLib 的差异供核查 |
| 6d | **扫描短事务 + 写让步**（不阻塞前台收藏/播放写入） | 建议**采纳** | 零表结构改动，直接改善扫描期交互延迟 |
| 6e | **安全加固**（禁止跟随指向媒体库外的符号链接 + 单标签 20 MiB 内存上限） | 建议**采纳** | 线上目前 0 符号链接，零副作用 |
| 6f | **`.cue` 整轨分轨** | 建议**阶段 7 不做** | 无法放进过渡期冻结表结构，且易与伴随单轨重复；有需要待阶段 8 后单立项 |
| 6g | **DFF 内 DST 压缩流（DSDIFF-DST）时长解析** | 建议**一并支持** | 解析 `FRTE` chunk 仅 ~20 行纯 Rust，避免线上 45 个 `.dff` 里万一含 DST 压缩文件时时长为 0 |

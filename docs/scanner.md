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
- **衍生资产与外部存储**：0.8.0 播放库（`sonus-renditions.db` 及磁盘成品文件，每 15 分钟读 `media_file` 的 `id`、`path`、`album_id`、`suffix`、`codec`、`bit_depth`、`bit_rate`、`probe_data`、`duration`、`channels`；成品的版本来自**音频文件自己的 stat**（`renditions/worker.rs::scan_library` 里的 `Stamp::of(&path)`），不看 `media_file.updated_at` / `size`）、R2 镜像账本与远端对象（`sonus-mirror.db` 及 Cloudflare R2 `m/<song_id>/<version>`）。

### 原则：Go 还在读库时，写的要和 Go 一样（ID 方案 A1）

路线图原则 3（`docs/server-roadmap.md`）和交接单都要求：在 Go 退役（阶段 8）之前，Go 自己和 Rust 的曲库读取（`server/src/library/`）读的是同一套表，所以 **Rust 扫描器写进 Go 的表的每一列，都必须和冻结版 Go 扫描同一批文件时写的一样**（ID 方案 A1，第 3 节）。

- 本文第 6 节里会让写出的值和 Go 不同的改进（AAC 位深写 `NULL`、46 首 MP3 的 `codec` 补成 `MP3`、自己解析 `TIPL`/`TMCL`、A2 修改 `pid`、坏文件不入库等），**一律等 Go 退役后再做**，或者由主人逐条明确接受（第 7 节）。
- 主人 2026-11-30 定了 A1（第 7 节决定 1）：所有会写库的步骤都按 Go 的规则来；第 1 步的比对工具按这个口径验收（第 4 节）。

### 线上真实曲库基线（2026-11-29 只读统计，2026-11-30 更正定时扫描）

正式环境运行在 Unraid Docker（镜像 `sonus-server:sha-06d9413`），`ND_MUSICFOLDER=/music`，`PID.*`、`Tags.*`、`Scanner.*` 全部为默认值。

- **正式服务器没有定时扫描**：容器里设了 `ND_SCANSCHEDULE=1m`，但冻结版 Go 不认这个名字（上游已改名为 `Scanner.Schedule`，没留别名，默认 `0`，`conf/configuration.go` 的 `scanner.schedule` 默认值），启动日志是 `Periodic scan is DISABLED`（协调会话 2026-11-30 在 NAS 上只读核实）。
- **新歌靠文件夹监视发现**：同一份日志里有 `Watcher started for library ... path=/music`（`Scanner.Enabled` 默认 `true`，所以 `startScanWatcher` 照常启动，`cmd/root.go`）。
- 另外，Go 每次启动都会跑 `runInitialScan`；`Scanner.ScanOnStartup` 默认 `true`，所以每次重启容器都有一次增量扫描。

| 维度 | 实测数据 | 对设计的直接约束 |
|---|---|---|
| 目录与文件总量 | 4172 文件（~100 GB），1314 目录，1 个媒体库 | 由监视触发的增量扫描和启动扫描要低开销、不拖慢 Unraid FUSE |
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
    Trigger["触发入口: 启动 / 定时(@every) / Watcher / Subsonic startScan / SIGUSR1 / 新建或修改媒体库（全部见 5.1 节）"] --> Lock["单飞行锁 (scanning 原子标记 + sync.Mutex)"]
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

- **并发控制（`scanner/controller.go`）**：原子布尔 `running` 加互斥锁 `scanMaintenanceMux` 保证全局同一时刻只跑一次扫描；**已有扫描在跑时，新请求直接返回 `ErrAlreadyScanning`，不等待**（`lockScan`）。Subsonic `startScan` 在后台触发扫描，然后最多 3 秒内每 50 ms 轮询一次，等 `scanning=true` 或扫描很快结束，再返回 `getScanStatus` 的结构。
- **维护任务避开扫描**：Go 的封面 worker（`worker.PauseWhile(scanner.IsScanning)`）、封面 prune/recheck（`outsideScan`）、定时 ANALYZE 检查（`scheduleDBAnalyzer`）都靠**进程内**的 `IsScanning()` / `LockForMaintenance()` 避开扫描（`cmd/root.go`）。Rust 在另一个进程里扫描时，这些判断都是「没在扫」，见 5.2 节。
- **状态与事件**：扫描期间通过 `ScanStatus`（`scanning`、`count`、`folderCount`、`lastScan`、`error`、`scanType`、`elapsedTime`）上报进度；通过 SSE 广播 `ScanStatus`，有变化时结束后广播 `RefreshResource`。
- **启动扫描（`cmd/root.go::runInitialScan`）**：Go 每次启动都会跑这个函数（**不看 `Scanner.Enabled`**）。下面任一条件成立就扫描：`Scanner.Enabled && Scanner.ScanOnStartup`；`library.full_scan_in_progress = 1`（上次扫描中断，例如 Rust 扫到一半崩溃）；`property.FullScanAfterMigration = "1"`；`property` 里的 `PIDTrack` / `PIDAlbum` 和 Go 当前配置不一致（**空值也算不一致**，所以 Rust 扫描结束时必须像 Go 一样写这两个属性）。后两种是全量扫描。
- **全量后 ANALYZE**：全量扫描成功后 Go 在**服务器进程里**调用 `db.Optimize`（`scanner/controller.go` 的注释写明了原因：外部扫描子进程里跑的 ANALYZE，服务器已经打开的连接看不到，要等进程重启）。所以 Rust 扫描器**不自己跑 ANALYZE**，而是像 `db.MarkOptimizePending` 一样写 `property.DBAnalyzePending = '1'`，由 Go 的定时检查（`EnableScheduledDBAnalyze`）在它自己的进程里做。

### 1.2 四阶段流水线详解

#### Phase 1：目录遍历、读标签与入库（`phase_1_folders.go`、`walk_dir_tree.go`、`ignore_checker.go`、`folder_entry.go`）

1. **目录遍历（`walkDirTree`）**：
   - 深度优先**后序遍历**（先处理子目录再汇总父目录的 `numSubFolders` 与 `imagesUpdatedAt`）。
   - **硬编码忽略目录**：`$RECYCLE.BIN`、`#snapshot`、`@Recycle`、`@eaDir`、`@Recently-Snapshot`、`.git`、`.streams`、`lost+found`。比较目录名时**不分大小写**（`walk_dir_tree.go::isDirIgnored` 用 `strings.EqualFold`）。
   - **点文件与点目录**：只有一个前导点的名字算隐藏（`isDotEntry`）；这样的文件一律忽略，这样的目录在 `Scanner.IgnoreDotFolders=true`（默认）时忽略。`..` 开头（两个及以上的点，如 `...Album`）的**文件和目录都不算隐藏**。
   - **`.ndignore` 规则**：gitignore 语法，由 go-gitignore（`sabhiram/go-gitignore`）匹配。Go 把从媒体库根到当前目录路上遇到的所有 `.ndignore` 规则**摊平成一个列表**，按**曲库相对路径**匹配（`ignore_checker.go`），不按各自所在目录重新定基；**空 `.ndignore` 文件等价于 `**/*`**（忽略该目录及全部子树）。
   - **符号链接**：受 `Scanner.FollowSymlinks`（默认 `true`）控制，防环上限 40 跳（注：Navidrome 未阻止指向媒体库外的符号链接，Rust 侧需加固）。链接到文件时：曲目的大小、修改时间、出生时间取链接指向的文件（`fs.Stat`），文件夹的哈希和修改时间却用目录项自己的 `Info()`，也就是链接本身（lstat）。
   - **文件分类（`model/file_types.go` + `resources/mime_types.yaml`）**：
     - Go 用 `mime.TypeByExtension` 判断类型。它先有 Go 自带的内置表（Go 1.27 `mime/type.go` 的 `builtinTypesLower`），再读**系统的 mime 表**（Linux 容器里是 `/etc/mime.types` 等，Windows 上是注册表 `HKCR\.<扩展名>\Content Type`），最后 Navidrome 用 `mime_types.yaml` 覆盖。内置表比 yaml 多出的：音频 `.weba`；图片 `.apng`、`.avif`、`.ico`、`.jfif`、`.pjp`、`.pjpeg`、`.svg`、`.tif`、`.tiff`、`.xbm`（冻结版 Go 实测都认，2.7 节）。容器里的系统表也可能让别的扩展名进库。Rust 的扩展名列表 = `mime_types.yaml` + Go 内置表 + `.dff`（主人已定），不读系统表；正式容器的系统表会多出哪些扩展名，要在 NAS 上只读核实（4.7 节；线上曲库里实际只有第 0 节表里的那些扩展名）。
     - 音频：扩展名对应 `audio/*` 且不在排除表（`audio/mpegurl`、`audio/x-mpegurl`、`audio/x-scpls`）；
     - 图片：扩展名对应 `image/*`（yaml 的 jpg/jpeg/png/gif/webp/bmp/jxl/heic/heif，加上内置表的 apng/avif/ico/jfif/pjp/pjpeg/svg/tif/tiff/xbm）；
     - 歌单：`.m3u`、`.m3u8`、`.nsp`。
2. **目录哈希与跳过判定（`folder_entry.go:Hash()`）**：
   - 对以下要素按顺序做 MD5：`folder.ModTime.UTC()`、`len(playlistFiles)`、`numSubFolders`、`imagesUpdatedAt.UTC()`，以及按文件名排序后的每个音频/图片/歌单文件的 `(name, size, modTime.UTC())`。
   - 增量扫描时，若 `dbFolder.Hash == entry.Hash()` 且不是「上次全量中断恢复（`FullScanInProgress && folder.UpdatedAt < LastScanStartedAt`）」，直接跳过该目录不读标签不写库。
   - **关键性能事实**：Go 为了算目录哈希，即使一首歌都没动，**每次全库增量扫描仍会对全部 1314 个目录做 `readdir` 并对全部 4172 个文件做 `stat`**（正式服务器上只有启动扫描和手动扫描是全库的；监视触发的扫描只扫变动的目录）。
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
   - 执行 `imageChangeCollector.enqueue()`：找出图片变动目录对应的所有 `album_id` 入队刷新封面；若目录包含艺人图（`artist.*` 等），再找出该子树内唯一专辑艺人（`GetSoleAlbumArtistIDsInSubtrees`）入队刷新艺人图。代码想排除 `[Unknown Artist]` 与 `Various Artists`，但排除 Unknown Artist 用的是只哈希一次的常量 `consts.UnknownArtistID`（`image_changes.go`），库里存的是哈希两次的值（3.1 节），所以**实际没排除掉**。A1 要连这个怪处一起照抄。

#### Phase 2：缺失检测与文件移动识别（`phase_2_missing_tracks.go`）

- 收集所有 `missing = 1` 的曲目与本轮新建（`created_at > last_scan_started_at`）的曲目，按确定性 `media_file.pid` 分组（先同库匹配，多库时再跨库匹配）。
- 同一 `pid` 组内的移动匹配优先级：
  1. 文件特征哈希 `mf.Hash()` 完全一致（`model/mediafile.go`：hashstructure 加 xxh3，跳过标了 `hash:"ignore"` 的字段，即 `id`、`path`、`folder_id`、各时间戳、`missing` 等；参与的是标签、音频属性和派生的 ID 列）。Rust 不必复刻这个哈希的字节，只要比较**同一组字段**（Go 结构里没标 `hash:"ignore"` 的那些）是否全部相等，结果就一样；第 7c 步开写前把字段清单逐个列出来；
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
  - 对文件字节计算 `imported_hash`。**只有 `.nsp` 智能歌单**在数据库已有同路径歌单且 `imported_hash` 没变时跳过；**`.m3u` / `.m3u8` 每次都重新导入**，这样后来入库的歌才能补进歌单（`core/playlists/import.go` 的注释原文：只有智能歌单在文件没变时跳过，M3U 必须重跑）。主人的 17 个歌单全是 `.m3u`，照「哈希没变就跳过」实现的话，以后入库的新歌永远补不进去；
  - 但 Phase 4 只看 `num_playlists > 0` 且 `updated_at > last_scan_at` 的目录（见上一条），所以「每次都重新导入」指的是这些目录里的 `.m3u`；
  - 若歌单已存在且用户把 `sync` 设为 `0`，跳过不覆盖；
  - 若 `sync = 1`，保留用户已改过的 `name`、`comment`、`public`，仅更新曲目列表与统计；
  - `.m3u` 路径解析：支持相对路径与绝对路径、反斜杠转正斜杠、UTF-8 BOM 去除、`#EXTM3U`/`#PLAYLIST:`/`#EXTIMG:` 解析；查询 `media_file` 时做 NFC/NFD 规范化与大小写不敏感匹配（`FindByPaths`）；
  - 更新 `playlist_tracks`（`id` 从 1 连续编号）、刷新 `playlist` 的 `song_count`/`duration`/`size`，并向 `artwork_queue` 入队重建 2x2 封面。

#### 收尾四步（`scanner.go`，严格串行）

1. **垃圾回收 `GC`（仅 `changesDetected` 时执行）**：
   - 删除无曲目的空 `album`；
   - 删除无关联的空 `artist`（同时清理其已上传图片）；标记无非缺失曲目的艺人 `missing = 1`；
   - 删除空 `folder`（`folderRepository.purgeEmpty`）：没有音频、图片、歌单文件，不是任何文件夹的父目录（`id not in (select parent_id from folder)`），也没有任何 `media_file` 行指向它（`id not in (select folder_id from media_file)`，缺失的曲目也算）。子查询只算一次，所以一串空文件夹每次只删最末一层；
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
| `media_file` | 读/写/移动合并/标缺/清理 | `id`(**随机，严禁 `INSERT OR REPLACE`**), `pid`, `library_id`, `folder_id`, `path`, `title`, `album`, `artist_id`, `artist`, `album_artist_id`, `album_artist`, `album_id`, `has_cover_art`, `track_number`, `disc_number`, `disc_subtitle`, `year`, `date`, `original_year`, `original_date`, `release_year`, `release_date`, `size`, `suffix`, `codec`, `duration`, `bit_rate`, `sample_rate`, `bit_depth`(可空), `channels`, `genre`, `full_text`, `sort_*`, `order_*`, `compilation`, `comment`, `lyrics` (JSON), `bpm`(可空), `rg_*`, `mbz_*`, `catalog_num`, `explicit_status`, `participants` (JSON), `tags` (JSON), `search_participants`, `search_normalized`, `probe_data`, `missing`, `birth_time`, `created_at`, `updated_at`。注：`track_number`/`disc_number`/`bpm` 须钳制在 int32 范围 `[0, 2147483647]`（迁移 `20260922230428`）；`probe_data` 在 Go 每次重新导入一首歌时被清成空串（`media_file` 整行 `put`，新读出的 `ProbeData` 为空），0.8.0 播放库靠它判断是否无损（`renditions/worker.rs::scan_library` → `is_lossless_song`），Rust 重导入时要照样清空 |
| `album` | 写骨架 → Phase 3 全量聚合 → GC | `id`, `library_id`, `name`, `embed_art_path`, `album_artist_id`, `album_artist`, `min_year`, `max_year`, `min_original_year`, `max_original_year`, `date`, `original_date`, `release_date`, `compilation`, `comment`, `song_count`, `duration`, `size`, `genre`, `full_text`, `sort_*`, `order_*`, `mbz_album_id`, `mbz_release_group_id`, `catalog_num`, `discs` (JSON，键须钳制在 int32), `explicit_status`, `participants` (JSON), `tags` (JSON), `folder_ids` (JSON), `search_participants`, `search_normalized`, `missing`, `imported_at`, `created_at`, `updated_at` |
| `artist` | 写/标缺/GC | 扫描器只写 `id`, `name`, `mbz_artist_id`, `sort_artist_name`, `order_artist_name`, `full_text`, `search_normalized`, `updated_at`（`phase_1_folders.go` 的 `artistRepo.Put(..., "name", "mbz_artist_id", "sort_artist_name", "order_artist_name", "full_text", "search_normalized", "updated_at")`，新行另有 `created_at`），GC 写 `missing`。外部信息列（`biography`、`*_image_url`、`similar_artists`、`external_url`、`external_info_updated_at`）由 Go 的 `UpdateExternalInfo` 写（`album` 也一样：`description`、`*_image_url`、`external_url`、`external_info_updated_at`），Rust 绝不能碰 |
| `tag` | 写/GC | `id`, `tag_name`, `tag_value` |
| `library_artist` | 写/刷新统计/GC | `library_id`, `artist_id`, `stats` (JSON: 按角色 `{a,m,s}` + `total`/`maincredit`) |
| `library_tag` | 写/刷新计数 | `library_id`, `tag_id`, `album_count`, `media_file_count` |
| `media_file_artists` / `album_artists` | 同步参与者关联 | `(media_file_id/album_id, artist_id, role, sub_role)`，外键 `ON DELETE CASCADE` |
| `media_file_tags` / `album_tags` | 同步流派标签索引 | `(media_file_id/album_id, tag_id)`，迁移 `20260811023338` 引入，只索引 `genre` |
| `playlist` / `playlist_tracks` | Phase 4 导入 + GC 去孤儿 | `playlist.path`, `sync`, `imported_hash`, `rules`, `song_count`, `duration`, `size`; `playlist_tracks(playlist_id, media_file_id, id)` |
| `annotation` / `bookmark` | Phase 1/2 迁移专辑注记；Phase 3 刷新聚合播放数；GC 清孤儿 | `annotation(user_id, item_id, item_type, play_count, play_date, rating, rated_at, starred, starred_at)` |
| `item_artwork` / `artwork_queue` | Phase 1 删曲目旧行与入队；Phase 4 与收尾入队 | `item_artwork(item_kind, item_id, image_type, ...)`, `artwork_queue(item_kind, item_id, image_type, priority, ...)` |
| `property` | 读写扫描与迁移标记 | `LastScanError`, `LastScanType`, `LastScanStartTime`, `FullScanAfterMigration`, `PlaylistsImportPending`, `PIDTrack`, `PIDAlbum`, `DBAnalyzePending`（Rust 只写这个，ANALYZE 由 Go 做，见 1.1 节）；`LastDBAnalyzeAt` 只由 Go 的 `db.Optimize` 写 |
| `media_file_fts` / `album_fts` / `artist_fts` | **由 SQLite 触发器自动维护** | contentless FTS5（`tokenize='unicode61 remove_diacritics 2'`） |

> **关键数据库约束（必须严格遵守）**：
> 1. **严禁对已有行使用 `INSERT OR REPLACE`**：SQLite 的 `INSERT OR REPLACE` 会先 `DELETE` 再 `INSERT`，不仅改变 `rowid` 导致 contentless FTS5 触发器异常，还会触发外键 `ON DELETE CASCADE`，**静默删光 `playlist_tracks`、`scrobbles`、`media_file_artists`、`media_file_tags`**！所有既有行必须原地 `UPDATE`。
> 2. **FTS5 同步机制**：三张 FTS5 表由迁移 `20260220173400` 建立的 `AFTER INSERT`/`AFTER UPDATE`/`AFTER DELETE` 触发器自动维护（`album_fts` 触发器还会展开 `json_each(NEW.tags, '$.albumversion')`）。Rust 扫描器只要按 Go 的 `str.SanitizeStrings` + `str.NormalizeForFTS` 正确写入 `full_text`、`search_participants`、`search_normalized`（复用 `server/src/library/search.rs` 已移植好的 `go_lower` 与 `accents`），触发器即自动保持全文检索一致。
> 3. **时间戳格式**：Go 写入的 RFC3339 带时区字符串须通过 `server/src/gotime.rs` 保持兼容，尤其是 `media_file.updated_at` 直接被 0.8.0 播放库与增量判变依赖。

### 1.4 文件夹监视器（`scanner/watcher.go`）

- 使用 `rjeczalik/notify` 递归监听整个曲库（不跟符号链接）；收到事件后防抖 `Scanner.WatcherWait`（默认 `5s`），将变动路径合并为 `[]model.ScanTarget` 触发选择性增量扫描；对新建目录动态追加监听。
- **正式服务器现在正是靠它发现新歌**（第 0 节）：没有定时扫描，日志里有 `Watcher started for library ... path=/music`。
- **Unraid 上的可靠性没有实测**：容器里看到的 `/music` 来自 Unraid 的 shfs（FUSE）；跨盘写入或在宿主机上直接改动时 inotify 会不会漏事件、`fs.inotify.max_user_watches` 够不够 1314 个目录，都要在 NAS 上只读核实。在核实之前，不能把「监视不可靠」当作关掉它的理由：关掉监视、又没有定时扫描兜底的话，新歌只会在重启容器（启动扫描）或手动扫描时才出现。

### 1.5 全量扫描 vs 增量扫描 vs 选择性扫描

| 行为 | 全量扫描（`full=true`） | 增量扫描（`full=false`） | 选择性扫描（`ScanFolders`） |
|---|---|---|---|
| 目录遍历范围 | 全部媒体库全树 | 全部媒体库全树 | 仅指定 `library_id:folder_path` 子树 |
| 目录哈希未变时 | **不跳过**，强制重读所有音频标签 | 直接跳过该目录 | 未变则跳过（若 `full=true` 则不跳过） |
| 缺失目录/曲目标记 | 全库未访问目录标 `missing=1` | 全库未访问目录标 `missing=1` | 仅目标子树内未访问目录标 `missing=1` |
| Phase 2 缺失清理 | `PurgeMissing` 为 `full` 或 `always` 时清理 | 仅 `always` 时清理 | 仅 `always`（或 `full && fullScan`）时清理 |
| 封面入队策略 | `EnqueueIfMissing`（不重复刷已有封面） | `Enqueue`（变动曲目/专辑强制刷） | 同增量/全量 |
| 歌单导入 / GC / 统计 | 全部执行 | GC、艺人统计和标签计数、媒体库统计都只在有变更（`changesDetected`）时执行，没有变化时跳过（`scanner.go::runRefreshStats`、`runUpdateLibraries`）；`ScanEnd` 和写 `PIDTrack`/`PIDAlbum` 每次都做 | 同增量 |
| 扫描后 `ANALYZE` | 成功完成后执行 | 不执行 | 不执行 |

---

## 2. 纯 Rust 读标签设计

按路线图决定 5，**全程纯 Rust**，不引入任何 C/C++ 库，不调用 FFmpeg 子进程读标签。复用工作区已有的 `lofty = "0.22"`（当前解析为 `0.22.4`，默认开启 `id3v2_compression_support`，底层为纯 Rust `flate2`/`miniz_oxide`），并对 `lofty` 缺失的格式补写纯 Rust 容器解析器。

### 2.1 通过源码审计发现的 `lofty 0.22.4` 关键坑点（架构决定）

逐行审计 `lofty 0.22.4` 源码后，发现**绝对不能只依赖 `Probe::read()` 返回的通用 `TaggedFile::primary_tag()`**，而必须按具体容器类型读取原生标签结构（`Id3v2Tag`、`Id3v1Tag`、`Ilst`、`VorbisComments`、`ApeTag`、`RiffInfoList`）：

1. **ID3v2 四字符 `TXXX` 被丢弃**：`lofty-0.22.4/src/id3/v2/tag.rs:1104` 中 `Id3v2Tag::split_tag()` 显式过滤 `description.len() != 4`，导致 `TXXX:MOOD`、`TXXX:WORK`、`TXXX:ISRC`、`TXXX:ASIN`、`TXXX:FBPM`、`TXXX:YEAR`、`TXXX:DATE`、`TXXX:DISC` 在转成通用 `Tag` 时**全部静默丢失**。直接遍历 `Id3v2Tag` 的 `Frame::UserText` 可彻底避开。
2. **MP4 多值与整数 Atom 被丢弃**：`lofty-0.22.4/src/mp4/ilst/mod.rs:673,723` 中 `Ilst::split_tag()` 只取 `data.first_mut()`（丢弃所有多值 MP4 标签，如多值 `©gen` / `----:com.apple.iTunes:ARTISTS`），且丢弃 `AtomData::SignedInteger`/`UnsignedInteger`（含 `tmpo` BPM）。直接遍历 `Ilst` 的 `Atom` 与其全部 `data()` 可完整读取。
3. **ID3v2 `SYLT`、`TMCL`、`TIPL` 未完整转换**：`lofty` 默认把 `SYLT` 保留为 `Frame::Binary`，需手动调用 `SynchronizedTextFrame::parse()`；`split_tag` 丢弃 `TMCL` 且只映射 `TIPL` 中 5 个角色。所以要直接读 `Id3v2Tag` 的 `Frame::KeyValue`。**但共存期（A1）必须和 Go 的结果一样**：TagLib 的 PropertyMap 把 `TIPL` 的已知角色映射成 `PRODUCER`、`ENGINEER` 等键（角色只认 ASCII、不分大小写；有一个未知角色如 `mastering` 就整帧丢掉），把 `TMCL` 映射成 `PERFORMER:<乐器>`；名字都按逗号拆、不去空格。TagLib 解析帧时先去掉空字段再两两配对，字段数为奇数就整帧丢掉。`lofty` 的键值对是它自己配好的，这些信息已经丢了，所以 Rust 从原始帧字节照 TagLib 的 `parseFields` 解出字段再配对（2.7 节实测）。更准的解析等 Go 退役后再做（第 6.3 节）。
4. **Opus 采样率返回源采样率而非 48000**：`lofty-0.22.4/src/ogg/opus/properties.rs:32` 把 `FileProperties.sample_rate` 设为 `input_sample_rate`（可能是 44100 或 0），而 RFC 7845 与 TagLib 均固定返回 `48000`。解析 `OpusFile` 时必须固定输出 `48000`。
5. **MP3 无有效帧头时 `lofty` 直接报错**：`lofty-0.22.4/src/mpeg/read.rs:182-185` 找不到两个匹配 MPEG 帧头时即便在 `ParsingMode::Relaxed` 也会返回 `Err(FileDecoding)`，而 TagLib 会继续返回标签与空音频属性。适配层遇到此类错误需回退 `read_properties(false)` 保留标签并按内容探测排查错后缀容器。
6. **`read_cover_art(false)` 会丢失 `has_cover_art`**：在 `flac/read.rs:75`、`mp4/ilst/read.rs:46`、`id3/v2/frame/read.rs:59` 中，关闭 `read_cover_art` 会直接跳过图片块而不记录其是否存在。第 1 步先用 `read_cover_art(true)`（配合单条内存上限 20 MiB）保证 100% 准确；后续可加轻量级图片块存在性扫描优化内存。
7. **APEv2 多值与扩展名探测补齐**：`lofty` 的 `ApeItem::Text` 保留原始 `\0` 分隔符，提取时需按 `\0` 拆分以对齐 TagLib `toStringList()`；此外 `lofty::FileType::from_ext` 未映射 `.alac`（→ MP4）、`.oga`（按文件头探测 Vorbis/Opus/Ogg FLAC）、`.wvp`（→ WavPack），需显式映射。
8. **FLAC 36-bit `total_samples` 位移缺陷**：`lofty-0.22.4/src/flac/properties.rs:103` 写为 `read_u32()? | (info << 28)`（`u32` 左移 28 位而非 `u64` 左移 32 位），对超长（>2^32 采样点，如 192kHz > 6.2 小时）FLAC 会算错时长；普通曲目不受影响，读 STREAMINFO 时可由我们自己按 `u64` 解析这 18 字节以彻底根治。
9. **ID3v2.3 标签里的 `TDRC` 被丢掉，流派名和 TagLib 不一样**（7b 的 NAS 实测，4.9 节）：`lofty-0.22.4/src/id3/v2/read.rs` 的 `construct_tdrc_from_v3` 先把所有 `TDRC`（`TYER` 升级来的和 ID3v2.4 的）取出来，第一个带月份就直接返回、不放回去：ID3v2.3 标签里只有 `TDRC 2002-12-16`、没有 `TYER` 时 `lofty` 没有日期，TagLib 的日期是 `2002-12-16`。所以 ID3v2.3 的日期从原始帧照 TagLib 算（`lofty_reader::taglib_v3_dates`）：`FrameFactory::updateFrame` 把 `TYER` 改成 `TDRC`、ID3v2.4 的 `TDRC` 留着；`rebuildAggregateFrames` 只在正好一个 `TDRC`（一个 4 字符的值）和正好一个 `TDAT`（DDMM）时拼成 `YYYY-MM-DD`，再有正好一个 `TIME` 加 `THH:MM`；`asProperties` 把第一个 `T` 换成空格。也照 TagLib 解析帧的方式：iTunes 在 ID3v2.3 标签里写的 ID3v2.2 帧（ID 第 4 个字节是 NUL 或空格）里的 `TYE`、`TRD` 也是 `TDRC`；ID 不是 A-Z、0-9 或者帧超出标签时 TagLib 停下、不再拼日期；大小为 0 的帧丢掉、接着读；压缩或加密的帧是未知帧（go-taglib 的 TagLib 不带 zlib），不出日期；编码字节 4 是 UTF-16LE，大于 4 是 Latin-1。标签空不空也按 TagLib 留下的帧数算（`lofty` 会丢掉它留下的帧，比如只有一个带月份的 `TDRC` 时）。帧循环也照 TagLib：扩展头（各版本都看这个标志）只跳过头 4 字节按 `SynchData::toUInt` 给的长度，所以 ID3v2.3 的扩展头让它落在帧前面、一帧都读不到；有 footer 时去掉最后 10 字节；剩下不到 11 字节就停；数据长度标志的帧不到 4 字节也停。TagLib 中途停下或读偏时，只用它留下的那些帧（照原样重新拼一个标签给 `lofty` 读），后面的帧 `lofty` 读得到也不要。ID3v2.2 的日期只有 `TYE`、`TRD`，从不拼接（`TDA`、`TIM` 被丢掉，不改名）。MP3、WAV、AIFF、FLAC 前的 ID3v2、DSF、DFF 都走这条路。`lofty` 的 ID3v1 流派表有 6 个名字和 TagLib 不同（29、81、90、125、132、133：TagLib 是 `Jazz-Funk`、`Folk Rock`、`Avant-garde`、`Dancehall`、`Britpop`、`Worldbeat`），MP4 的 `gnre` 只看低字节、转出的 `©gen` 排在所有原子之后，所以 Rust 用 TagLib 的表，MP4 用 `implicit_conversions(false)` 读、`gnre` 自己照 TagLib 转（2.2 节 M4A 一行）。

### 2.2 按格式对照：TagLib（Go）vs `lofty 0.22.4` / 自写纯 Rust 解析器

> 优先级标注：**P0** = 线上真实曲库已有格式（含主人确认收录的 DFF）；**P1** = 路线图决定 5 明确要求补齐但线上目前为 0 个的格式；**P2** = `mime_types.yaml` 中其余 0 文件格式。

| 格式（扩展名） | 线上数量 | 优先级 | 解析方案 | 时长 / 码率 / 采样率 / 位深 / 声道差异 | 标签 / 多值 / 歌词 / 封面 / Codec 差异与对齐方案 |
|---|---|---|---|---|---|
| **MP3** (`.mp3`) | 1154 | P0 | `lofty::mpeg::MpegFile` | `lofty` 时长为 ms，对齐 TagLib `Round(10ms)`；有 Xing/VBRI 用帧数精确算，无则与 TagLib `ReadStyleFast` 同用首帧码率估算；位深 `None` → `NULL` | 读 `Id3v2Tag` / `ApeTag` / `Id3v1Tag`，**取哪一个、合不合并，照 TagLib 的 PropertyMap 规则**（用 `navidrome.exe` 实扫核对，不逐字段合并）；`TXXX`、多值 `\0`（ID3v2.4）、`TCON` 编号流派（照 TagLib 的 `updateGenre` 和 `asProperties`：`(17)Rock` 是 `Rock`，`(255)`、`255` 没有流派，`RX`/`CR` 原样，不去空格）、ID3v2.3 的日期从原始帧照 TagLib 算（2.1 节第 9 条）、`TRCK`/`TPOS` `N/T` 拆分、`UFID:http://musicbrainz.org`、`USLT`/`SYLT`（格式 `[mm:ss.xx]text\n` + 3 字节语言码，缺失填 `xxx`）、`TIPL`/`TMCL` 从原始帧字节照 TagLib 的字段规则解析（2.1 节第 3 条）；ID3v2 超过 20 MiB 或被 `lofty` 整个拒读时逐帧读（2.6 节）；`codec` 按 `layer()` 写 `MP1`/`MP2`/`MP3`（空 codec 见 2.3 节）；只有一帧（读不到第二个帧头）时没有音频属性、codec 为空（实测） |
| **FLAC** (`.flac`) | 1037 | P0 | `lofty::flac::FlacFile` | 时长从 STREAMINFO 36-bit `total_samples`（自解 u64 避开 lofty 溢出 bug）计算并按 10ms 舍入；`sample_rate` / `bit_depth` / `channels` 取 STREAMINFO；码率是元数据块之后到文件尾的字节 ×8 ÷ 时长（实测，2.7 节） | 读 `VorbisComments` 全部 `(k, v)`（大小写不敏感、原生多值），Vorbis 为空才用头部 `Id3v2Tag`，再为空才用 ID3v1（只取第一个非空的标签）；头部 ID3v2 被 `lofty` 拒读（超过 20 MiB，或有它解不了的帧）时逐帧读它，`lofty` 只读后面的 FLAC 流（实测 Go 照样读，2.6 节）；封面只算 FLAC 的 PICTURE 块（`FlacFile::pictures()` 与 `METADATA_BLOCK_PICTURE`），ID3v2 里的 APIC 不算（实测，大图小图都不算）；`LYRICS` 映射为 `lyrics:xxx`；`PERFORMER` 解析 `名字 (乐器)` 子角色；`codec` 同 TagLib 为 `""` |
| **WAV** (`.wav`) | 109 | P0 | `lofty::iff::wav::WavFile` | `fmt `（含 `WAVE_FORMAT_EXTENSIBLE`）与 `data` 算精确时长、采样率、位深、声道；`audio_bitrate` 与 TagLib 一致 | 先读 `Id3v2Tag`（`ID3 `/`id3 ` chunk），为空才用 `RiffInfoList`，**从不合并**（实测；INFO 只取 TagLib 映射的 15 个块，如 `IPRT` 是曲号、`ITRK` 不是，2.7 节）；ID3 chunk 被 `lofty` 拒读（超过 20 MiB、有它解不了的帧）或没有 `fmt ` 块时，属性关掉标签读取再读、ID3 chunk 逐帧读（实测 Go 照样读；没有 `fmt ` 时属性为空）；不是 RIFF 文件的 `.wav` 没有标签（实测）；歌词/封面同 ID3v2；`codec` 同 TagLib 为 `""` |
| **DSF** (`.dsf`) | 60 | P0 | **自写纯 Rust + `lofty` ID3v2** | 读 28B `DSD ` 头 + 52B `fmt ` 块：`sample_rate`（如 2822400）、`bit_depth=1`、`channels`、`duration = sample_count / sample_rate`、`bit_rate = sample_rate * channels / 1000` | 若 `metadata_offset > 0` 跳转后读出 ID3v2 原始字节，交给 `lofty::mpeg::MpegFile::read_from`（`read_properties(false)`）解析，取它的 `id3v2()`（含多值、歌词、APIC 封面）；`codec` 同 TagLib 为 `""`。lofty 0.22.4 的 `lofty::id3::v2::read` 模块和 `parse_id3v2` 是 `pub(crate)`，调不到（`lofty-0.22.4/src/id3/v2/mod.rs`、`read.rs`），所以用这个办法绕开 |
| **DFF** (`.dff`) | **45** | **P0（已定）** | **自写纯 Rust + `lofty` ID3v2** | 见 2.4.1 节：大端 `FRM8`/`DSD ` 容器，支持未压缩 `DSD ` 与压缩 `DST `（`FRTE`）时长计算；`bit_depth=1`、`sample_rate`、`channels` | 照 TagLib 的 `DSDIFF::File::read`（2.4.1 节）：只读一个 ID3 块，根层的（最后一个）优先，没有才用 `PROP` 里的（第一个）；它有任何帧就只用它，否则才用 `DIIN`（`DIAR`/`DITI`），从不合并；`codec` 设 `""`（或 `DST` 时按需区分，不影响播放库 `is_dsd_source` 判别）。go-taglib 能读 DSDIFF（第 2.4.1 节），以它的输出做金标准 |
| **APE** (`.ape`) | 13 | P0 | `lofty::ape::ApeFile` | 支持 MAC v3980+ 及旧版 `<3980`，时长/采样率/位深/声道/码率与 TagLib 一致 | 直接读 `ApeTag`（`ApeItem` 文本按 `\0` 拆多值），回退 `Id3v1Tag`；封面检查二进制 `Cover Art (Front)` 等 key；`codec` 为 `""` |
| **M4A / ALAC** (`.m4a`/`.m4b`/`.alac`) | 6 | P0 | `lofty::mp4::Mp4File` | 时长从 `mdhd` 计算；**位深差异**：ALAC 均报真实位深（16/24）；**AAC 下 TagLib 报 `16`，`lofty` 报 `None`（`NULL`）**，共存期照 Go 写 `16`（写 `NULL` 是第 7 节决定 6 的 6a，等 Go 退役后再议）；码率照 TagLib 的算法（AAC 取 esds 的平均码率，`(平均 + 500) / 1000` 整数除；ALAC 从 `stsd/alac` 的 magic cookie 读；没有平均码率时 = 全部 `mdat` 原子连 8 字节头 ×8 ÷ 时长，整数除，后面有无效原子也照算）；`codec`：任何 `mp4a` 都是 `AAC`（里面装的是 MP3 也一样），能读的 `alac` 是 `ALAC`，其余（如 MP4 里的 FLAC）为 `""`；TagLib 读不了的 `alac` 项（`stsd` 不是 88 字节，ffmpeg `-f mp4` 写的是 108）只有时长，码率、声道、采样率、位深全是 0；其他采样项（FLAC、Opus）取 AudioSampleEntry 的声道、位深、采样率，码率按 `mdat` 算（都实测） | 直接读 `Ilst` 全部 `Atom` 与多值 `data()`：`©nam`/`©ART`/`aART`/`©alb`/`©day`/`©gen`/`gnre`（`gnre` 照 TagLib 的 `parseGnre` 转成 `©gen`，用 TagLib 的流派表；`MP4::Tag::addItem` 同名的只留第一个，所以 `gnre` 和 `©gen` 谁在前用谁；别的原子也是每个名字只留第一个，自由格式的按 `----:<mean>:<name>` 算，go-taglib 的原始原子也来自这张表）/`©cmt`/`©lyr`/`trkn`/`disk`/`cpil`/`tmpo`/`rtng`/`covr` 及全部 `----:com.apple.iTunes:*` freeform 原子（ReplayGain、MBID、多艺人等） |
| **OGG Vorbis / Opus** (`.ogg`/`.oga`/`.opus`) | 0 | P1 | `lofty::ogg::{VorbisFile, OpusFile}` | Vorbis 与 TagLib 一致（位深 `NULL`）；**Opus 采样率必须固定写 `48000`** 覆盖 `lofty` 的 `input_sample_rate`（位深 `NULL`） | `VorbisComments` 原生多值 + `METADATA_BLOCK_PICTURE`；Opus 同步解析 `R128_TRACK_GAIN` / `R128_ALBUM_GAIN`（Q7.8 定点转 dB，加上 RFC 7845 5 dB 偏移对齐 `map_mediafile.go`）；`codec` 为 `""` |
| **AIFF** (`.aif`/`.aiff`) | 0 | P1 | `lofty::iff::aiff::AiffFile` | `COMM` 块 80-bit 浮点采样率、位深、声道、时长与 TagLib 一致 | 只读内嵌 `ID3 ` chunk（`Id3v2Tag`）；TagLib 不读 `NAME`/`AUTH`/`ANNO` 文本块，Rust 也不读；`ID3 ` chunk 被 `lofty` 拒读或没有 `COMM` 块时同 WAV（实测）；`codec` 为 `""` |
| **AAC ADTS / WavPack / MPC** (`.aac`/`.wv`/`.wvp`/`.mpc`) | 0 | P1 | `lofty` 对应 `File` 类型 | AAC ADTS：TagLib 2 用 MPEG 读取器读 `.aac`，采样率、声道取第一个 ADTS 头（要有下一个头核对），码率 0、时长 0、位深 NULL（实测；`lofty` 的 AAC 读取器读不了 ffmpeg 写的 ADTS，不用它）；WavPack 读 `wvpk` 块（支持 DSD/多声道）；MPC 支持 SV7/SV8 | AAC `codec = "AAC"`（找不到 ADTS 头时为 `""`），标签照 MPEG：ID3v2 → APE → ID3v1；MPC 按版本写 `MPC7` / `MPC8`（对齐 TagLib）；WavPack/MPC 读文件尾的 APE 标签（`\0` 拆多值）和 ID3v1（都用自己的读取器，见表后） |
| **WMA / ASF** (`.wma`) | 0 | P1 | **自写纯 Rust ASF 解析器** | 见 2.4.3 节：解析 `File Properties` 与 `Stream Properties` 音频流；时长照 TagLib 四舍五入到毫秒 | 解析 `Content Description`、`Extended Content Description`（`WM/*`、`WM/Picture`）与 `Metadata Library`；`codec` 输出 `WMA1`/`WMA2`/`WMA9Pro`/`WMA9Lossless`（对齐 TagLib） |
| **TAK** (`.tak`) | 0 | P1 | **自写纯 Rust 头 + `lofty` APEv2** | 见 2.4.4 节：`tBaK` StreamInfo 位域解析时长/采样率/位深/声道 | 尾部用自写的 APEv2/ID3v1 读取器（`tags/mod.rs::read_trailing_ape_and_id3v1`）；`codec` 为 `""`。默认不入库（TagLib 打不开 `.tak`，第 7 节决定 8），只在 `--with-tak-tta` 时读 |
| **TTA / SHN / MKA / Ogg FLAC** | 0 | P2 | 按需小解析器 / 预留接口 | 线上 0 文件。lofty 不支持 TTA；第 1 步自写了 TTA（22 字节头 + ID3v2/APEv2）和 TAK 的小解析器。Go 的 `mime_types.yaml` 里**有 `.tak`、没有 `.tta`**：Go 把 `.tak` 计入文件夹的音频数和哈希，但 TagLib 打不开它，所以不入库（实测）；`.tta` Go 根本不遍历。主人 2026-11-30 定了和 Go 一样不收（第 7 节决定 8）：`.tak` 只计数、`.tta` 不管，只能用比对工具的 `--with-tak-tta` 打开 | 若遇到未实现 P2 格式，记入扫描跳过报告而非静默丢弃或崩溃 |

**ID3v1 和 APE 照 TagLib 读**（7c 审查之后，所有读取器同一套）：
- ID3v1：每种格式都照 TagLib 的 `Utils::findID3v1` 找：文件最后 128 字节以 `TAG` 开头；文件至少 131 字节时，倒数第 131 字节起的 8 个字节是 `APETAGEX` 就不算。再照 `ID3v1::Tag::parse` 读（`tags/mod.rs::taglib_id3v1`）：
  - 标题、艺人、专辑、年份按 Latin-1 读到第一个 NUL，再去首尾空白（只去制表、换行、换页、回车、空格）；
  - 年份是 `toInt()`：`0000` 没有日期，`0099` 是 99，`199x` 是 199，负数照写（`-5`，`String::number(int)`）；
  - ID3v1.1 的注释 28 字节、去空白，ID3v1.0 的注释 30 字节、不去空白；
  - 流派按名字，表外的没有。
  - `lofty` 的 `Id3v1Tag` 删掉每一个 NUL、年份按文字给，所以不再用它。
- APE：MPEG、APE、WavPack、MPC 都用自己的逐项读取器读文件尾的 APE 标签（`tags/mod.rs::read_trailing_ape`，二进制项从不读进内存），不用 `lofty` 的 `ApeTag`：它丢掉每一个空项，TagLib 却留着（空的 `COVER ART (FRONT)` 也是封面；空项也会盖掉同一个键前面的项）。
  - 同一个键（不分大小写）只留最后一项；
  - 只有文字项算属性，定位项（locator）不算；
  - 封面只看名字正是 `COVER ART (FRONT)`、`COVER ART (BACK)` 的二进制项，空的也算（`APE::Tag::complexProperties`）。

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
   - **共存期按 Go 的写法**：Rust 对一首 MP3 读出的 `codec` 和 Go 重扫它时写的一样（成因 A 的文件 Go 重扫也会写 `MP3`；成因 B 写 `""`）。区别只在「什么时候重扫」：增量扫描时 Go 不碰目录哈希没变的这 46 首，Rust 也不应碰。全量扫描或第一次切换时把它们补成 `MP3`，是第 7 节决定 6 的 6b，要主人明确接受。比对工具**不放过**这一类差异，`codec` 逐行严格比（第 7 节决定 9，原来的 `--allow-stale-codec` 开关和「Go 的行是旧数据」那条白名单已去掉）。对照正式曲库之前，先让冻结版 Go 在正式库的**副本**上做一次完整扫描：全量扫描不看修改时间，每个文件都重读（`scanner/phase_1_folders.go` 的 `|| p.state.fullScan`），成因 A 的行会被补成 `MP3`，成因 B 的仍为空；`scan-compare` 再拿这份副本逐列比（做法见 4.7 节）。重扫之后这 46 首各是什么值，也就说明了它们各属哪个成因。正式库不动。

### 2.4 自写纯 Rust 解析器字节级设计

#### 2.4.1 DFF / DSDIFF（P0，主人已定收录，45 文件 / 8.8 GB）

DSDIFF（Philips 1.5 规范）为大端（Big-Endian）变体 IFF 容器，顶层与子 chunk 头均为 **12 字节**（`[u8; 4]` ID + `u64` 大端数据长度，奇数长度后补 1 字节偶对齐填充）：

照 TagLib 2 的 `DSDIFF::File::read` 读（`taglib/dsdiff/dsdifffile.cpp`，go-taglib 带的 TagLib deadc29；`server/src/scanner/tags/dff.rs`）。7b 的 NAS 实测（4.9 节）之后照它逐条改过：

1. 前 4 字节须为 `FRM8`、form type 为 `DSD `（TagLib 不查，按扩展名打开；不是 DSDIFF 的 `.dff` 在下一步也会无效）。
2. 从第 16 字节起顺序读顶层 chunk，**一直读到文件尾，不看 `FRM8` 的长度**（`chunkFits(tell(), 12, fileLength)`）：
   - chunk ID 有不在 32..126 的字节，或者长度超出文件剩下的部分：TagLib 把文件标成无效，go-taglib 打不开，**Go 不收这个文件**；Rust 也拒读（`scan` 列出来，退出码 1）。所以文件尾有 12 字节以上不是 chunk 的东西（比如一串 0）的 DFF，Go 不收。
   - 奇数长度后面的那个字节是 0 才当填充跳过，不是 0 就从那里接着读。
   - `PROP`：跳过前 4 字节（不查是不是 `SND `），子 chunk 同样校验；`FS  `（`u32` 采样率）、`CHNL`（前 2 字节，声道数）各取最后一个。多个 `PROP` 的子 chunk 合在一起算；没有 `PROP` 的文件无效。
   - `DSD `：最后一个的长度是音频字节数，每声道采样数 = 长度 × 8 ÷ 声道数。
   - `DST `：子 chunk 同样校验，读到 `FRTE`（`u32` 帧数 + `u16` 帧率，通常 75）为止；采样数 = 帧数 × 采样率 ÷ 帧率，音频字节数是 `DST ` 的长度。
   - 时长 = 采样数 × 1000 ÷ 采样率 + 0.5 取整（采样率为 0 时是 0，文件照样有效；`DSDIFF::Properties` 的采样率是 `int`，2^31 以上成了负数，也没有时长）；码率 = 音频字节 × 8 × 采样率 ÷ 采样数 ÷ 1000，截断（DSD64 立体声 5644）；go-taglib 报的每一项都不小于 0。
   - 子块边找边处理、不收集；整个文件一共最多走 2^20 个块（TagLib 没有上限，一个 `DST ` 块每帧一个 `DSTF`，5 分钟约 22500 个），超过就拒读。`DIIN` 的字符串超过 20 MiB 也拒读（TagLib 照读）。
   - `DIIN`：子 chunk 同样校验；`DITI`（标题）、`DIAR`（艺人）是 4 字节长度（大于这个子 chunk 的长度就不读）加这么多字节，按 Latin-1 读到第一个 NUL，不去空格；各取最后一个。
3. **ID3v2 标签只有一个**：根层的 `ID3 `/`id3 ` chunk（有几个取最后一个）；根层没有时才用 `PROP` 里的第一个（后面的 TagLib 当重复的）。从 chunk 的数据开头按标签头自己的长度读，原始字节交给 `lofty`（`read_id3v2_capped`；不用 `lofty::id3::v2::read`：它在 0.22.4 里是 `pub(crate)`）。
4. **标签取哪个**（`TagUnion::properties`，ID3v2 在前）：ID3v2 标签有任何帧（`ID3v2::Tag::isEmpty` 只看帧列表：一个空的 `COMM`、一张图都算）就只用它；否则 `DIIN` 的标题或艺人不为空时用 `DIIN`；从不合并。封面只看这个 ID3v2 标签。**NAS 上的 45 个 DFF 就是这样**：`PROP` 里的 ID3 有标题、艺人、专辑、流派、日期，根层在 `DSD `、`DIIN`、`COMT` 之后还有一个只有空 `COMM`、空 `TCON` 和一张封面的 ID3。Go 用根层那个，没有文字标签（标题取文件名，`[Unknown Album]`、`[Unknown Artist]`，年份 0），只有封面；原来的 Rust 把两个 ID3 合起来读，有了一整串差异。
   - **金标准**：冻结版 Go 用的 go-taglib 已经能读 DSDIFF（它的 `taglib.cpp` 认 `.dff`），Navidrome 不收 DFF 只是因为 `resources/mime_types.yaml` 里没有 `.dff`。比对时可以用一个只加了这一行的 Go 构建扫 DFF，拿它的结果做 DFF 的金标准，要求 **ID 零差异**，不把 DFF 整行标成「预期差异」。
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
3. 若 `metadata_offset > 0 && metadata_offset < file_len`，`seek` 到 `metadata_offset`，校验 `b"ID3"` 头并限制读取长度后，把这段原始字节交给 `lofty::mpeg::MpegFile::read_from(read_properties(false))`，取 `id3v2()` 得到标签与封面（不用 `pub(crate)` 的 `lofty::id3::v2::read`）。

#### lofty 版本（DSF/DFF 读 ID3v2 的前提）

- **第 1 步用 lofty 0.22.4，不升级**（工作区本来就锁在这个版本，`Cargo.lock` 不动）。上面 DSF/DFF 的办法在 0.22.4 上就能用。
- lofty 0.25 修了 MP4 多值丢失、上游 main 加了 DSF 支持，但要求 Rust 1.89（`server/Cargo.toml` 写的是 1.85）。升级要单独开 PR、写明 MSRV 变化，并对 §2.1 的坑点重新审计；不在阶段 7 的范围里。

#### 2.4.3 WMA / ASF（P1，决策 5 要求，线上 0 文件）

基于小端 16 字节 GUID + 8 字节长度（含 24 字节头）的对象树：
- 遍历 `Header Object`（`75B22630-668E-11CF-A6D9-00AA0062CE6C`）子对象：
  - `File Properties Object`：时长 = `play_duration`（100ns 单位）÷ 10000 − `preroll`（ms），照 TagLib 四舍五入到毫秒（实测：6104.5 − 3100 得 3005 ms，Navidrome 再按 10 ms 舍入成 3.01 秒）；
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

- **防 OOM**：为 `lofty` 线程配置 `GlobalOptions::new().allocation_limit(20 * 1024 * 1024)`（对齐 `MaxImageSize = 20MB`）；自写解析器对任意单块元数据/ID3 载荷实施同样的 20 MiB 硬上限。**超限时跳过图片数据，而不是丢掉整个标签**（嵌了大封面的高解析或 DSD 文件要是整个标签都丢，标题变成文件名、专辑变成 `[Unknown Album]`，所有 ID 都会变），并且报警、计数。MP3、ADTS 和 FLAC 的头部 ID3v2 超过上限时逐帧读：放不下的图片跳过（MP3 照样算有封面；FLAC 的封面本来就只算 PICTURE 块）、其余帧保留，`lofty` 只读标签后面的流；只有一张大图的 ID3v2 也不算空，后面的 APE、ID3v1 照 TagLib 不读；只有标签、没有音频的 MP3 照样留下标签和封面（都实测）。WAV、AIFF 的 ID3 chunk 超过上限时，属性关掉 `lofty` 的标签读取再读，chunk 逐帧读（实测）。正式曲库里最大的内嵌图片和 ID3v2 有多大，第 2 步开工前还是要在 NAS 上只读量一次（4.7 节）。
- **不让一个坏文件拖垮一批**：每个文件的读取都包在 `catch_unwind` 里，崩溃的文件记为读失败并报出文件名；工作线程 `join` 失败绝不吞掉结果。崩溃单独计数，不管哪种退出策略都让比对失败（即使 Go 库里没有这一行）；各线程共用的警告列表在锁被崩溃毒化后照样读出。
- **版权说明**：照着 Navidrome 逻辑移植的 Rust 文件（映射、ID、遍历规则、统计 SQL、配置等）在文件头保留 `Ported from Navidrome (GPL-3.0), © the Navidrome authors`（交接单规则 8，与 `server/src/library/*.rs` 的惯例一致）。
- **防畸形文件 / 死循环 / Panic**：所有长度加法使用 `checked_add`，offset 必须单调递增且不超过文件实测长度；chunk/atom/frame 迭代计数设硬上限；解析层严禁 `unwrap()` 和未检查切片，所有异常以错误字符串（`Result<_, String>`）返回，记为该文件的读失败，继续扫描其余文件。
- **MP3 脏字节窗口**：`ParseOptions::new().parsing_mode(ParsingMode::Relaxed).max_junk_bytes(4 * 1024 * 1024)`（4 MiB），避免默认 1024 字节窗口过小导致带长 padding 的 MP3 漏读（实测：ID3v2 后有 3000 字节垃圾时 Go 照样读出属性，2.7 节）。
- **`lofty` 整个拒读的 ID3v2**：例如一个 UTF-16 字段没有字节序标记。TagLib 只把那个字段读成空串，`lofty` 却拒读整个标签，连音频属性也丢。Rust 遇到这种情况逐帧重读，只扔掉 `lofty` 单独也读不了的帧并报警；MP3、ADTS、FLAC、WAV、AIFF 都这样（实测：`TMCL` 的字段都没有字节序标记时 Go 丢掉这一帧，其余标签和属性照常）。`lofty` 扔掉的 `TIPL`/`TMCL` 照样从原始字节按 TagLib 的规则读。
- **读不了音频的文件**（TagLib 照样入库的那几种扩展名，2.7 节）：标签照 TagLib 对该扩展名的读法取第一个非空的，从不合并：`.mp3`/`.aac` 是头部 ID3v2、再 APE、再 ID3v1；`.ape`/`.wv`/`.wvp` 是 APE、再 ID3v1；不是 RIFF/FORM 文件的 `.wav`/`.aif`/`.aiff` 没有标签（都实测）。MPEG 找不到「下一帧对得上」的第一帧时没有音频属性，不管 `lofty` 读出了什么（实测）。
- **已知差异（未修）**：标签值超过 `maxLength`（默认 1024 字节）时 Go 按字节截断（`value[:maxLength]`），切口落在多字节字符中间时会把非法 UTF-8 写进库；Rust 的字符串存不了非法 UTF-8，只能截到字符边界。只有这种超长值会不同，比对时报 COLUMN_DIFF。日期另说：`parseDate` 也按字节切前 10 个字节，Rust 已照做（2.7 节）。
- **已知差异（不改）**：ID3v2 标签前面有一段零或杂数据的 MP3，Go 读不到标签（显示成未知歌手、未知专辑，没有封面；用两个构造的文件实测，2026-12-22），Rust 读得到。封面也按 Rust 扫描器的读法找。正式库演练时没有这样的文件。

### 2.7 第 1 步对照冻结版 Go 的实测（2026-11-30）

审查要求「凡是写着没核过的，用真的 Go 实扫核对」。做法：用 ffmpeg n7.1.5 和手写字节造一个难例曲库（约 100 个文件），用冻结版 `navidrome.exe`（0.64.2-sonus.10）在新数据目录里启动扫描（全量扫描加一次垃圾回收），再用 `scan-compare` 对比。另跑一遍「Go 认 `.dff`」的版本：在数据目录放 `resources/mime_types.yaml`，加一行 `.dff: audio/x-dff`（Navidrome 会用它覆盖内置的表，go-taglib 能读 DSDIFF），得到 DFF 的金标准。复审（第二轮）之后又造了 5 组共约 60 个难例，同样实扫（表的后半）。结论都已按 Go 改进 Rust，并有测试（`server/tests/scanner_review.rs`）。

注意：这些实测是在 Windows 上跑的冻结版 Go。Go 的 `mime.TypeByExtension` 在 Windows 上还读注册表 `HKCR\.<扩展名>\Content Type`，所以测出的扩展名表里可能混进本机注册表的类型。下表「Go 内置 MIME 表」一行的扩展名都在 Go 1.27 的内置表（`mime/type.go`）里，不是从注册表来的；正式容器（Linux）读的是 `/etc/mime.types` 等，见 4.7 节。

| 项目 | Go 写的值 | 第 1 步原来的 Rust | 现在 |
|---|---|---|---|
| Ogg Vorbis 码率（q4 / q0，5 秒） | 21 / 18 | 128 / 64（标称码率） | 21 / 18（文件字节减 3 个头包，除以按 granule 算的时长） |
| Opus 码率（96k、48k 单声道） | 109 / 60 | 一致 | 一致（公式同上，减 2 个头包和 pre-skip） |
| ALAC 码率（16/44.1 立体声、24/48、单声道） | 1411 / 2304 / 706 | 136 / 913 / 141 | 一致（读 `stsd` 里 `alac` 的 magic cookie） |
| AAC 码率、位深 | 128（esds 平均 127941）、65（64565）、测试曲库的 1（1378）；位深 16 | 127、64、2；位深 NULL | 一致（`(平均码率 + 500) / 1000` 整数除；位深取 sample entry 的 16） |
| MP3 VBR（Xing）码率 | 53 | 52 | 53（Xing 的字节数 ×8 ÷ 帧数算出的时长） |
| FLAC 码率（24/96、截断的 FLAC） | 722 / 1 | 721 / 0 | 一致（元数据块之后到文件尾的字节 ÷ 时长） |
| DSF / DFF / DST DFF 码率 | 5645 / 5644 / 625 | 5645 / 5645 / — | 一致（DSF 四舍五入，DSDIFF 截断） |
| APE（手写 v3990 头，16/44.1、24/96） | 266、3.01 秒 / 580、1.38 秒 | 一致 | 一致 |
| ID3v2（无流派）+ ID3v1（流派字节 0） | 没有流派、没有 ID3v1 的注释和曲号 | Blues、注释、曲号 7 | 一致：**只取第一个非空的标签，从不逐字段合并**（MPEG：ID3v2 → APE → ID3v1；FLAC：Vorbis → ID3v2 → ID3v1；WAV：ID3v2 → INFO；APE/WavPack/MPC：APE → ID3v1；DFF：ID3v2 → DIIN） |
| ID3v2 只有 TXXX + ID3v1 有标题 | 标题取文件名（ID3v2 不算空） | ID3v1 的标题 | 一致 |
| 只有描述的 COMM | 注释为空（键是 `comment:<描述>`） | 注释有值 | 一致 |
| TIPL / TMCL | 角色只认 ASCII、不分大小写；名字按逗号拆、不去空格（`Eng B, Eng C` 的第二个名字是 ` Eng C`，Navidrome 在参与者名里再去空格）；有未知角色（如 `mastering`）时整帧丢掉；先去掉空字段再配对（`producer, "", engineer, ""` 得到制作人「engineer」，`guitar, "", bass, ""` 得到吉他手「bass」），字段数为奇数时整帧丢掉（TMCL 也一样）；UTF-16 字段没有字节序标记时沿用第一个字段的，第一个也没有就是空串（TMCL 的乐器为空，整帧丢掉） | 自己解析 / 照 `lofty` 配好的键值对 | 一致：从原始帧字节照 TagLib 解析，MP3、FLAC、ADTS、WAV、AIFF 的 ID3v2 都一样 |
| 歌词 | FLAC 的 `LYRICS` 和 `LYRICS:ENG` 都保留（xxx、eng）；MP3 带描述的 USLT 得到 `lyrics:<描述>` 和 `lyrics:<语言>`；DSF 的 USLT 只得到 `lyrics:xxx` | 丢掉 `LYRICS` / 语言照搬 | 一致 |
| WAV 的 INFO 块 | `IPRT` 是曲号，`ITRK` 不是；`IENG` 成了编曲者（arranger）；`IPRO`、`IALB`、`IDIT`、`YEAR`、`TRCK` 等不进库 | `ITRK` 当曲号，未知块原样传下去 | 一致（只传 TagLib 映射的 15 个） |
| 坏文件 | 0 字节或乱码的 `.mp3/.aac/.aif/.aiff/.ape/.wav/.wv` 照样入库（属性为空、codec 为空）；只有标签的 MP3、改名成 `.mp3` 的 FLAC 也入库；`.flac/.ogg/.oga/.opus/.m4a/.m4b/.alac/.wma/.dsf/.shn/.mka/.tak` 不入库 | 一律拒收 | 一致。**例外**：乱码的 `.mpc` Go 会用乱码算出的属性入库（时长 97391 秒等），Rust 不模仿，比对时这两行仍报出来 |
| 超过 20 MiB 的封面 | DSF、MP3（21 MiB、30 MiB）：标签、封面、音频属性都在；ID3v2 里只有一张大图时也不算空，后面的 APE 不读（标题取文件名） | 整个标签丢掉（标题变文件名，所有 ID 变了） | 一致（逐帧读，跳过图片数据、保留其余帧，并报警；MP3 只让 `lofty` 读标签后面的音频）。7c 起 APE（逐项读、再不读图片读一遍）、M4A（去掉 `covr` 原子再读标签）也一致；Ogg 还读不了（4.10 节） |
| 空文件夹 | 全量扫描保存所有文件夹，随后垃圾回收删掉一次「没有文件、也不是别人父目录」的 | 跳过所有空叶子 | 同一结果，改成照 Go 的两步显式实现 |
| `.ndignore` | 所有层的规则摊平，按曲库相对路径匹配（`ign/.ndignore` 里的 `/sub` 不会忽略 `ign/sub`） | 按所在目录重新定基 | 一致（移植 go-gitignore 的正则转换） |
| `.tak` | 计入文件夹的音频数和哈希，但 TagLib 打不开，不入库 | 用 Rust 解析器入库 | 一致（默认不入库，`--with-tak-tta` 才入库） |
| 专辑 `created_at` | 第一个存进库的文件夹里那些曲目的最早出生时间（之后从不更新） | 整张专辑的最早出生时间 | Go 库里已有的专辑：沿用 Go 存的值（决策 9，Go 从不更新它）。Go 库里没有的专辑：一致。Go 的文件夹处理是并发的，哪个文件夹先存进库不固定；但 Go 在同一个事务里给那个文件夹的曲目写 `created_at`（`time.Now()`，事务一个接一个），所以「专辑里 `created_at` 最早的那首歌所在的文件夹」就是先存的那个；曲目的 `created_at` 沿用 Go 库里的值，按它取文件夹，不再需要「文件夹顺序」白名单（Go 已有的歌排在新歌前面；本次扫描新加的歌共用一个时刻，按遍历顺序（后序））。对 Go 已有的专辑也推算一遍作诊断，和沿用的值不同时单独列出（4.4 节） |
| ID3v2 后面 3000 字节的垃圾 | 照样读出 MP3 属性 | 读不出 | 一致（`lofty` 的垃圾窗口放宽到 4 MiB） |
| **第二轮** | | | |
| ADTS（`.aac`） | 采样率、声道取第一个 ADTS 头（单声道、立体声、5.1 得 1、2、6），码率 0、时长 0、位深 NULL、codec `AAC`；只有一帧时没有属性、codec 为空；没有 ID3v2 时读 APE 或 ID3v1 | `lofty` 读不了 ffmpeg 写的 ADTS，属性全空 | 一致（照 TagLib 2 的 MPEG 读取器） |
| MP4 的 codec | `mp4a` 里装 MP3 也写 `AAC`；MP4 里的 FLAC 为空（码率 99，和 Rust 一样） | 只认 AAC/ALAC 的 OTI | 一致 |
| MP4 没有平均码率 | 全部 `mdat` 连 8 字节头 ×8 ÷ 时长，整数除（48387 字节、10 ms 得 38709，100 ms 得 3870）；不看最大码率；`mdat` 后面接一个无效原子（长度 3）也不变 | 不含头 | 一致。复审以为无效原子会让码率变 0，实测不会，按实测 |
| WMA 时长 | 四舍五入到毫秒（播放时长 6104.5 ms 减 preroll 3100 得 3.01 秒，6104.4 ms 得 3.00 秒） | 截断 | 一致 |
| 只有一帧的 MP3 | 没有音频属性、codec 为空；第二帧被截短也算（MP3、128、0.05 秒） | 一帧就算 | 一致（要能读到第二个帧头） |
| 日期 | `2020-01😀` 得 `2020`（Go 按字节切 10 个字节，切开了表情符号）；全角、阿拉伯-印度数字不算年份 | `2020-01`；`\d` 认 Unicode 数字 | 一致 |
| 同步歌词（LRC）的判定 | 时间标签前面是竖制表符或全角空格时不算同步（RE2 的 `\s` 只有 `[\t\n\f\r ]`）；空格和制表符算 | 算同步 | 一致 |
| Go 内置 MIME 表 | `.weba` 算音频；`.svg`、`.avif`、`.tif`、`.ico`、`.apng`、`.jfif` 算图片 | 只认 yaml | 一致 |
| 参与者的顺序 | 曲目每个角色按标签里的顺序 | 按集合比 | 比对工具改为曲目按顺序比（演奏者、专辑仍按集合），全部难例一致 |
| 符号链接的文件 | 本机没法实测（Windows 上建符号链接要权限，报 EPERM） | — | 按源码：曲目取链接指向的文件，文件夹哈希用链接本身；测试在能建链接的机器上才跑，这里会打印「跳过」 |
| **第三轮** | | | |
| WAV、AIFF 的 ID3 chunk 被 `lofty` 拒读（没有 BOM 的 UTF-16 帧、21 MiB 的图） | 标签（不含那个 TMCL）、封面、属性都在 | 整个文件读不了：标题变文件名、属性全 0、所有 ID 都错 | 一致 |
| 没有 `fmt `/`COMM` 块的 WAV、AIFF | ID3 chunk 的标签照读，属性为 0 | 没有标签 | 一致 |
| FLAC 的头部 ID3v2 被 `lofty` 拒读 | 标签取 ID3v2（没有 Vorbis 时）、属性都在；有 Vorbis 时 Vorbis 优先；没有封面（ID3v2 的 APIC 不算，小图也不算） | 整个文件读失败（FATAL） | 一致 |
| 只有标签的 MP3（21 MiB 的图）、标签后是乱码的 MP3 | 标签、封面在，属性为空 | 标签丢掉 | 一致 |
| 读不了音频、末尾有 APE 和 ID3v1 | `.mp3`、`.ape`、`.wv`：只取 APE（ID3v1 的艺人不进来）；`.wav`：都不读 | ID3v1 补进 APE 缺的字段；`.wav` 也读 | 一致 |
| 44.1 kHz、48 kHz 帧交替的 MP3 | 没有音频属性、codec 为空 | 同（`lofty` 也读不出；防御性地照 TagLib 清空） | 一致 |
| MP4 里的 Opus；ffmpeg `-f mp4` 写的 ALAC（`stsd` 108 字节）、加长的 ALAC 项 | Opus：2 声道、16 位、48000 Hz、108 kbps（`mdat` 算）；ALAC：只有时长 | Opus 的声道等为 0；ALAC 有码率 | 一致 |
| WAV 的 ID3 小图 | 算封面 | 一致 | 一致 |

在 `tools/fixtures` 的测试曲库上，比对现在是**零差异**（严格模式，没有白名单项）；难例曲库上只剩那两个乱码 `.mpc` 文件及其连带的汇总差异，第二轮的 5 组难例全部严格零差异（只有一个跨文件夹专辑的 `created_at` 按「文件夹顺序」放过），第三轮的两组（21 个文件）也是。决策 9 之后（2026-12-01）用新的比对工具在同一批实测的冻结版 Go 库上重跑：第二轮 5 组、第三轮 2 组全部严格零差异，没有白名单项；那张跨文件夹的专辑（第二轮第 5 组，4 个文件夹）Go 先存的是 `created_at` 最早的那个文件夹，不是遍历顺序第一个，按 `created_at` 推算的值和 Go 存的逐字相等（「沿用的值和推算的不同」为 0）；第一轮两份库（不收 DFF、收 DFF）仍然只剩那两个乱码 `.mpc` 文件及其连带的汇总差异。比对前后输入库的哈希、音乐文件的内容和修改时间都不变。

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
     - `albumartistid` = **单重哈希** `h1 = NewHash(clear(go_lower(mf.AlbumArtist)))`（注意：用显示字段 `mf.AlbumArtist`，且为**单重**哈希而非 `artist.id` 的双重哈希！）。`mf.AlbumArtist` 按顺序回退（`map_participants.go::mapDisplayAlbumArtist`）：
       1. `albumartist` / `albumartists` 标签的原值（多值时用 `Scanner.ArtistJoiner`，默认 `" • "`，连起来，**不按分隔符拆**）；
       2. 参与者里的第一位专辑艺人（没有专辑艺人标签时就是拆分后的第一位曲目艺人）；
       3. 合辑（`compilation` 为真）用 `"Various Artists"`，否则 `"[Unknown Artist]"`；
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

- **影响 ID 的配置项**：`PID.Track`、`PID.Album`、`Scanner.ArtistJoiner`（影响多专辑艺人时的 `mf.AlbumArtist` 拼接串从而影响 `album.id`）、`Scanner.ArtistSplitExceptions`（本分支特有，`conf/configuration.go`：列在里面的艺人名永远不按分隔符拆，影响艺人列表，也就影响艺人 ID）、`Scanner.GroupAlbumReleases`（仅影响 `album_legacy`）、`Tags.*` 自定义标签拆分/别名配置（可能改变艺人列表或让 `discnumber`/`tracknumber` 有值）。线上均使用默认值。
- **读标签的键名也影响 ID**：Go 拿去匹配 `mappings.yaml` 的是 **TagLib 统一后的 PropertyMap 键名**（`adapters/gotaglib/gotaglib.go`），不是原始帧名或原子名（例如 ID3v2 的 `TPE2` 在 PropertyMap 里是 `ALBUMARTIST`，MP4 的 `aART` 也是 `ALBUMARTIST`，`TXXX:FOO` 是 `FOO`）。Rust 要按格式把原始键翻译成 TagLib 的 PropertyMap 键再走别名表，否则别名匹配不上，会悄悄改掉专辑和艺人 ID。第 1 步按格式各自翻译（`server/src/scanner/tags/`），用真实的 `navidrome.exe` 扫描核对。
- **TagLib 取哪个标签**：一个文件有多个标签（MP3 的 ID3v2 + APE + ID3v1、FLAC 的 Vorbis Comment + ID3v2 + ID3v1 等）时，TagLib 的 PropertyMap 只取**第一个非空的标签**，不逐字段合并（第 1 步实测，2.7 节）。
- **Legacy ID（`track_legacy` / `album_legacy`，`legacy_ids.go`）**：仅当 `PID.Track` / `PID.Album` 显式设为这两个值时启用。算法使用裸 `md5.Sum`（**不加 `\u{200B}`**）再 `encode`，且 `library_id == 1` 时不加库号前缀；`album_legacy` 受 `Scanner.GroupAlbumReleases` 影响并使用 `mapDates()` 后的年份。Rust 侧实现成本极低（~40 行），建议保留兼容以通过 Go 金标准单测。

---

### 3.2 方案 A vs 方案 B 详细对比

#### 方案 A：沿用 Go 的既有 ID 规则（细分为 A1 与 A2）

- **A1（严格复现）**：所有 6 类 ID 连同 `artist.id` 双重哈希、`album.id` 单重 `albumartistid`、`media_file.pid` 中 `discnumber`/`tracknumber` 为空的怪处全部原样复现。
- **A2（保留全部对外 ID，仅修正内部 `media_file.pid`）**：`media_file.id`、`album.id`、`artist.id`、`folder.id`、`tag.id` 100% 沿用 Go 规则不动；仅在切到 Rust 扫描器后把 `media_file.pid` 修正为真正读取规范化后的 `disc` 与 `track`。
  - **为什么 A2 零破坏？** 因为 `media_file.pid` 没有任何外部表引用（既不在 `annotation`/`playlist_tracks`/`scrobbles`/`playqueue` 里，也不在 `sonus-renditions.db`、`sonus-mirror.db` 或客户端里），只在 Phase 2 移动识别时内部比对！切换时只需对现有 `media_file.pid` 做一次单列回填（且在首次运行 Phase 2 前先完成重算，或切换前保持 A1、切换稳定后再开启 A2）。

#### 方案 B：启用全新 ID 规则 + 全量数据迁移

假设换用全新、更整洁的 ID 规则（例如：单重 BLAKE3/SHA-256 或统一单重 MD5、修复 `artist.id` 双重哈希、让 `album.id` 直接引用 `artist.id`、修复 `trackPID` 并考虑内容指纹等）。

**先更正 B 的范围**：`media_file.id` 本来就是随机生成后存下来的，不是按规则算的，换新规则**不需要动歌曲 ID**。B 实际只涉及**专辑、艺人、文件夹、标签**的 ID（和 `media_file.pid`）。所以下面第 2、3 条里「播放库文件按新 `song_id` 改名」「R2 对象键全变、重新上传」**不属于 B 的代价**（这些都挂在歌曲 ID 上）；B 真正碰到的播放库数据是 `album_id` 列（`sonus_rendition`、`sonus_track_loudness`、`sonus_album_loudness`）。

迁移以本分支已有的迁移为模板：`db/migrations/20260720015443_uniform_canonical_ids.go`（Go 侧，有 `idColumns`、`embeddedIDColumns` 两张清单，以及检查清单和表结构是否一致的测试 `uniform_canonical_ids_test.go`）。若启用方案 B，**必须同步迁移以下存储域里的全部引用**：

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
   - 表列：`sonus_rendition(song_id, album_id)`、`sonus_track_loudness(song_id, album_id)`、`sonus_album_loudness(album_id)`、`sonus_orphan_file`（`server/src/renditions/ledger.rs`）；
   - 磁盘文件：若改动 `media_file.id`，磁盘上 `<shard>/<song_id>_<version>_<tier>.<ext>` 全部要按新 shard 重命名搬移（否则触发整库 2379 首重新转码！）。
3. **`sonus-mirror.db` 与 Cloudflare R2 存储桶**：
   - 表列：`sonus_r2_object(key = "m/<song_id>/<version>", item = song_id)`；
   - 远端 R2 对象：若改动 `media_file.id`，R2 桶中上千个对象键全变，需要重新上传或服务端 copy+delete 并重建全部 manifest。
4. **三端客户端（Windows / Android / Web）**：
   - 客户端本地数据库/缓存按 `album.id`/`artist.id` 索引的部分会失效（歌曲 ID 不变，离线缓存的歌不受影响）；客户端封面缓存的键里带专辑 ID（`al-<id>_…`、`dc-<id>:n`），会整批重新下载。
5. **原清单漏掉的**：
   - `sonus_orphan_file`（播放库，`server/src/renditions/ledger.rs`）；
   - R2 镜像和播放库的「删除刹车」：大批 ID 同时消失会触发，迁移前要先想好怎么放行；
   - 内存里的 Connect 会话和「正在播放」（迁移时要停服，或在迁移后让它们失效）。
6. **合并和拆分**：新规则可能把旧的两张专辑合成一张，或把一张拆成两张，`old_id <-> new_id` 1:1 的检查会失败。要先定合并时收藏、评分、播放次数怎么合（取并集？相加？），拆分时归谁。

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
- **失败回滚**：只要上述任一校验失败，直接丢弃迁移副本，恢复冷备数据库文件启动原服务。
- **切换之后再回退**：恢复冷备会丢掉切换之后的全部收藏和播放记录。所以要保留 `id_migration_map`，以便反向迁移（新 ID 换回旧 ID），并定一个回退期限，过了期限才删映射表。

#### 方案 A vs 方案 B 总结与建议

| 对比维度 | 方案 A1（完全沿用 Go） | 方案 A2（对外 ID 沿用 Go，仅修内部 `pid`） | 方案 B（全新 ID + 全库迁移） |
|---|---|---|---|
| 用户数据丢失/脱钩风险 | **极低（零迁移）** | **极低（仅刷新内部 `pid` 列）** | **高**（横跨 3 个 DB + JSON 列 + 磁盘成品 + R2 + 三端缓存） |
| 过渡期与冻结版 Go 共存 | 完全兼容 | 切完 Rust 扫描后再开 A2，完全兼容 | **不可共存**（Go 仍按旧规则算 ID，必须等阶段 8 下线 Go 才能切） |
| 0.8.0 播放库与 R2 镜像影响 | 零影响，零重传 | 零影响，零重传 | 歌曲 ID 不变，成品文件和 R2 对象不动；只改播放库里的 `album_id` 列 |
| 客户端缓存影响 | 无感升级 | 无感升级 | 按专辑、艺人 ID 的缓存（含封面缓存）失效 |
| 收益 | 零风险平稳替换 | 零风险 + 修复同专辑同名歌移动匹配 | 仅消除「内部哈希不够优雅」（对用户完全不可见） |

> **已定（2026-11-30，第 7 节决定 1）：A1。** 当时各方的意见：
> - Gemini（第 0 步作者）推荐 A2：第 1 步和切换期用 A1 做到与 Go 零差异，切完稳定后再把 `media_file.pid` 改成真正读 `disc`/`track`。
> - 审查（`REVIEW-PHASE7-STEP0.md` 第 7 节）：共存期必须用 A1（路线图原则 3、交接单都要求照原样复现）；A2 的好处（同一张专辑里两首同名歌一起挪动时认得出）很少用得上，且 Phase 2 有内容比对和文件名两道兜底，A2 等 Go 退役后再议。B 不建议；真要做，也只换专辑和艺人 ID，不动歌曲 ID。
> - 两份都漏了的一个选项（审查提出）：Go 退役后把专辑和艺人 ID 也改成「存下来不再变」（像 `media_file.id` 一样），这样改标签后艺人和专辑的收藏不丢。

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
  [--json] \
  [--go-formats-only] \
  [--with-tak-tta] \
  [--go-reads-dff] \
  [--lenient] \
  [--keep-temp-db <新文件>]
# 默认严格：白名单（4.4 节，只剩新格式文件带来的差异）之外的任何差异都让退出码非零；读某个文件时崩溃也算失败
# 对照正式曲库时，--db 是冻结版 Go 刚完整重扫过的正式库副本（4.7 节）：codec 等每一列都严格比
# --go-formats-only：只遍历 Go 遍历的（不遍历 .dff、.tta；.tak 和 Go 一样只计数不入库），要求真正的零差异；不能和 --with-tak-tta、--go-reads-dff 同用
# --with-tak-tta：TAK/TTA 主人定了不收（第 7 节决定 8），这个开关只给比对用，默认关
# --go-reads-dff：对照的 Go 库来自认 .dff 的 Navidrome（数据目录里的 resources/mime_types.yaml 加 .dff），DFF 按 Go 的值严格比
# --lenient：旧行为，只有 ID 差异和缺行算错，列差异不影响退出码
# --keep-temp-db：只能是还不存在的新文件，且不能在输入数据库的目录或音乐目录里；Windows 上文件名不能含 `:`

# 单文件诊断：打印纯 Rust 读出的原始标签、规范化字段、音频属性与计算的 ID
sonus-server inspect-tags /music/path/to/song.dff
```

### 4.2 只读防线（绝不写输入 DB 与音乐目录）

1. **输入数据库强制只读**：没有 `-wal` 时以只读 URI（`mode=ro&immutable=1`）加 `SQLITE_OPEN_READ_ONLY` + `PRAGMA query_only = ON` 打开，不创建 `-wal`/`-shm`。
2. **有 `-wal` 时做快照**：把数据库和 `-wal` 复制进私有临时目录（**不复制 `-shm`**：那是正在用的共享内存索引，SQLite 会按 `-wal` 重建），复制前后各看一次两个文件的大小和修改时间、数据库头的修改计数和 `-wal` 头的 checkpoint 序号与两个 salt（第 12–24 字节；SQLite 重开日志时它们会变，大小和时间却可能不变），变了就重试、几次仍变就拒绝。`--db` 先解析成真实路径（跟随符号链接），在真实文件旁边找 `-wal`；快照打开后先跑 `PRAGMA quick_check`。最稳妥的做法仍然是先停 Navidrome，或者用 SQLite 的 `.backup` 做一份副本再交给工具。
3. **音乐目录绝对只读**：仅调用只读 `open`/`read_dir`/`symlink_metadata`，绝不写入、修改或删除音乐目录内任何文件。
4. **临时库完全隔离**：Rust 扫描结果写入独立的临时 SQLite，临时目录不能在输入数据库所在目录或音乐目录里面，退出时自动清理。（`scan-compare-copies` 也这样：输入有 `-wal` 要做快照时，它所在的文件夹就是临时目录或临时目录的上层，比对会拒绝，换个地方放输入即可。）
5. **唯一的写路径 `--keep-temp-db <路径>`**（把结果库留下来事后抽查）：以 `create_new` 打开，**文件已存在就报错，绝不删除或覆盖**；拒绝等于输入数据库或它的 `-wal`/`-shm`/`-journal`、位于输入数据库所在目录、或位于音乐目录下的路径；Windows 上拒绝文件名里有 `:` 的路径（`已有文件.db:流` 会写进已有文件的备用数据流）。所在目录先解析成真实路径（跟随 junction 和符号链接）再检查。
6. **自动化只读断言**：集成测试在运行 `scan-compare` 前后校验输入 DB（含 `-wal`/`-shm`）和音乐目录树全部文件的 SHA-256，断言 0 字节写入、不多出 `-wal`/`-shm`。

### 4.3 比对策略（同时支持方案 A 与方案 B）

由于 `media_file.id` 在全新扫描时是随机值，比对工具不能直接按 `media_file.id` 做 join，而是按**自然业务键**对齐并逐列验证：

| 表 | 对齐键 | 方案 A 验收口径（第 1 步已实现） | 方案 B 验收口径（选 B 时再做） |
|---|---|---|---|
| `folder` | `(library_id, path)` | `id`、`parent_id`、`num_audio_files`、`num_playlists`、`image_files`、`hash`（`hash` 必须比：哈希和 Go 不同的话，Go 下次扫描会把每个文件夹都当成变了、重新导入全部歌曲，`probe_data` 被清空） | 验证 `old_id -> new_id` 严格 1-to-1 双射 |
| `media_file` | `(library_id, path)` | 确定性 **`pid`、`album_id`、`artist_id`、`album_artist_id`、`folder_id` 零差异**；其余所有标签列、音频属性列、`tags` JSON、`participants` JSON（每个角色按顺序比，演奏者按集合比）、`has_cover_art`、`full_text`、`search_normalized` 逐列比对；时间戳见下 | 验证每条旧记录均有唯一对应新行，导出 `old_id -> new_id` 完整迁移映射表并检查无合并碰撞、无分裂 |
| `album` | 方案 A 按 `id`；方案 B 按聚合自然键 | `id` 零差异；逐列比对 `name`、`album_artist_id`、`song_count`、`duration`、`size`、`min/max_year`、`discs`、`tags`、`participants`（按集合：Go 合并曲目的顺序随并发变）、`folder_ids`、`full_text`、`created_at`、`updated_at` | 验证所有旧 `album.id` 1-to-1 映射，统计受影响的外键行数 |
| `artist` | 方案 A 按 `id`；方案 B 按规范名 | `id` 零差异；比对 `name`、`sort_artist_name`、`order_artist_name`、`mbz_artist_id`、`full_text`、`search_normalized` | 验证旧 `artist.id` 1-to-1 映射 |
| `tag` / 关联表 | `(tag_name, tag_value)` 及展开集合 | `tag.id` 零差异；`media_file_artists`、`album_artists`、`media_file_tags`、`album_tags`、`library_artist.stats`、`library_tag` 集合严格一致 | 验证关联关系在映射后集合同构 |

- **时间戳**：「最近添加」排序看 `album.created_at`、`media_file.birth_time` / `created_at`。
  - **入库时间沿用 Go 的值（第 7 节决策 9）**：Go 只在第一次插入一行时写 `birth_time` 和 `created_at`，之后**再不更新**（`persistence/sql_base_repository.go::selectUpdateColumns` 在每次 UPDATE 时去掉这两列）。它按 `(library_id, path)` 找到扫描的文件要更新的那一行（`mediaFileRepository.Put` → `putByMatch`，标成缺失的行也算），挪了位置的文件也沿用旧行的 id 和这两个值（`phase_2_missing_tracks.go::moveMatched`）。所以比对工具做第 2 步会做的事：Go 库里已有的歌（同样按 `(library_id, path)` 对上），这两列**原样沿用 Go 库里的文字**（连时区写法也不变，`tempdb.rs::go_insert_only_times`）；只有 Go 库里没有的歌才计算：`birth_time` 取文件自己的出生时间（文件没有出生时间时和 Go 一样取读文件的时刻），`created_at` 取这次扫描的时刻。两列因此和其余列一样**严格比**。Go 库里某一行的时间读不出来时不沿用，按新歌算，差异照常报出来（Go 那一行没有标成缺失时；缺失的行不逐列比），另有一条关于 Go 库的警告。对上靠的是路径：挪了位置、Go 还没扫到的文件，在比对里是一行缺、一行多（行差异），等 Go 扫过（它的第 2 阶段把旧行挪到新路径）才对得上；第 2 步自己认挪位置时也要把旧行的这两个值带过去（Go 是这样做的：`moveMatched` 显式保留 `created_at`，`birth_time` 则因为 UPDATE 从不写这一列而保留下来）。
  - **`album.created_at` 也沿用 Go 的值**：Go 在第一次插入专辑时写它，之后同样从不更新（`albumRepository.Put` 按 id 更新已有的行，缺失的也算；`selectUpdateColumns` 去掉 `created_at`）；别的写法只有专辑 ID 变了时的 `CopyAttributes` 和两个修补迁移。Rust 写进 Go 的库时也不会改它。所以 Go 库里已有的专辑（按 id 对上），比对工具原样沿用 Go 存的文字（`tempdb.rs::go_album_created_at`），严格比；读不出来的不沿用，按新专辑算，差异照常报出来，另有警告。
  - **只为 Go 库里没有的专辑推算**，照 Go 的算法：Go 在第一次存进含这张专辑的某个文件夹时写它，取那个文件夹里这张专辑曲目的最早出生时间（跳过 Go 的零时间，`model/mediafile.go::older`）；同一个事务里给这些曲目写 `created_at`（`time.Now()`），而各文件夹的事务一个接一个，所以专辑里 `created_at` 最早的那首歌所在的文件夹，就是 Go 先存的那个（2.7 节）。排序时 Go 已有的歌在前（新歌是现在才插入的），再按 `created_at`，最后按遍历顺序（后序；本次扫描新加的歌共用一个时刻，只靠它分先后）。原来的「文件夹顺序」白名单因此不再需要。
  - **推算照样对 Go 已有的专辑做一遍，作为诊断**：沿用的值和推算的不同时不算错，报告里单独计数并列出（`albums_created_at_stored_differs_from_derived`，文字报告里也有一节），这样推算对不对一直看得见。会不同的情况见 4.4 节。
  - 由文件决定的照常严格比：`media_file.updated_at`（文件的修改时间）、`album.updated_at`（专辑里最新的曲目修改时间，`model/mediafile.go::ToAlbum` 的 `newer`）。
  - 报告摘要列出沿用了 Go 值的曲目数（`times_carried_from_go`）、自己计算的曲目数（`times_computed`：Go 库里没有的，加上 Go 的时间读不出来的，后者另有警告），沿用和推算的专辑数（`albums_created_at_carried_from_go`、`albums_created_at_derived`），以及文件没有出生时间的曲目数（只作诊断，4.7 节第 3 项）。读 Go 库时的警告（时间读不出来）单列一节，原值截到 80 个字符。「Rust 读的出生时间对不对」由新歌和测试来验（`a_walked_birth_time_is_the_files_own`、`a_track_new_to_go_gets_its_files_own_birth_time`）。
- **重复的键**：Go 库里若有路径或 ID 重复的行（不该有），比对工具要报 FATAL，不能让后一行悄悄覆盖前一行。
- **比不了的列**：`album.imported_at`、`folder.updated_at`/`created_at` 都是扫描的时刻，全新扫描不可能一样，只读比对不比；它们留给 4.5 节的零变化运行。`probe_data` 由 0.8.0 播放库填写，不是扫描结果，也不比。
- **已知差异（不影响 ID）**：同一位艺人在不同曲目里写了不同的排序名或 MusicBrainz ID 时，Go 的 `artist` 行是「按文件夹处理顺序，最后写入的非空值」（处理是并发的，顺序不固定），Rust 取第一个非空值。比对工具会把这种行报成 `artist` 列差异，不藏起来。

### 4.4 差异分级与退出码

- **默认严格**：除了白名单里的项，任何差异都让退出码非零。读某个文件时崩溃（解析器的 bug）不管哪种模式都算失败，即使 Go 库里没有那一行。
- **`EXPECTED` 是显式白名单**，按「表 + 列 + 原因」逐条列出（`server/src/scanner/compare.rs::ALLOW_LIST`），每条原因都**逐行核实**才放过。决策 9 之后只剩 Go 不收的文件带来的两类：
  - 新格式（DFF；加 `--with-tak-tta` 时还有 TAK/TTA）带来的行；
  - 含新格式曲目的汇总列，去掉新格式曲目后必须正好等于 Go 的值。

  原来的入库时间三条（文件没有出生时间、入库后被替换、文件夹顺序）和空 `codec` 一条都已去掉（第 7 节决策 9）：入库时间沿用 Go 的值（4.3 节），`codec` 和冻结版 Go 完整重扫过的正式库副本比（4.7 节）。Go 已有的曲目，`media_file` 的任何一列都不在名单上（名单上和 `media_file` 有关的只有新格式文件的整行）；名单外的差异一律算错。报告里白名单项单独列出、计数，不藏起来。
- **DFF 所在的专辑**：DFF 是新收的，Go 库里没有这些曲目，所以含 DFF 的专辑只放过**汇总类的列**（`song_count`、`duration`、`size`、`discs` 等受新增曲目影响的列），`name`、ID、参与者等照常比。
- **只比 Go 支持的格式的模式**（`--go-formats-only`）：只遍历 Go 遍历的扩展名（不遍历 `.dff` 和 `.tta`；`.tak` 和 Go 一样计入文件夹、不入库），这样同一份 Go 库可以要求**真正的零差异**；它和 `--with-tak-tta`、`--go-reads-dff` 互斥。
- **统计与诊断**：总耗时和各阶段耗时；按扩展名分的音频文件数，和其余文件（不是音频、图片、歌单的，如 `.ncm`/`.cue`/`.iso`/`.txt`）按扩展名的个数（只计数，不列文件名）；读失败的文件名和原因、读时崩溃的个数；Go 计数但不入库的文件（`.tak`）；非 UTF-8 的文件名个数；以及前 `N` 个差异样例。
- **已知会报出来的差异**：乱码的 `.mpc`（2.7 节）；超长标签值的截断切开多字节字符（2.6 节）；文件名不是 UTF-8 的曲目（Go 按字节存，Rust 的遍历跳过这种名字并计数，比对把 Go 的行按有损解码报成缺行，不会中断）。
- **专辑 `created_at`：沿用的值和推算的不同（不算错，单独列出）**。Go 已有的专辑沿用 Go 存的值（4.3 节），但推算照样做一遍，下面几种情况两者会不同，报告里列出来、计数，不影响退出码：
  - Go 从别的专辑抄来的值：专辑 ID 变了（改了标签，或挪了位置的曲目算出的专辑 ID 和原来的不同）时，Go 用 `CopyAttributes` 把旧专辑的 `created_at` 抄给新专辑（`scanner/phase_1_folders.go::persistAlbum`、`phase_2_missing_tracks.go::moveMatched`；整张专辑挪了位置、ID 没变时不抄，算出来照样相等）；
  - 第一次存进库的那批曲目里最早出生的那首已经不在了（删了，或改名后 Go 没认出是同一首），或者后来加进那个文件夹的歌出生时间更早（例如用 `mv` 挪进来的文件保留原来的出生时间，或 Go 后来才收的格式）；
  - 专辑的一部分曲目挪到了别的文件夹：挪过去的曲目保留原来的 `created_at`，最早的那首可能落在一个 Go 从没从它建过这张专辑的文件夹里；
  - 迁移 `20260410201914_fix_zero_album_created_at` 修补过的专辑（原来是空值或零值的，改成这张专辑全部曲目、包括缺失曲目里的最早出生时间，没有的话用 `updated_at`）。

  推算的核对：开发机上**本来就有**的一份正式库只读副本（`tools/fixtures/.work/prod`，2026-11-25 取的；这次没有从 NAS 拿任何新数据）上按 4.3 节的算法算：877 张专辑里 863 张和 Go 存的值逐字相等，跨几个文件夹的 218 张里 213 张；没有一张专辑的最早 `created_at` 同时落在两个文件夹里（分不出先后的情况没有出现）；剩下 14 张的值都是同一个时间，是别的专辑一首歌的出生时间，属于上面第一种（Go 一路抄过来的）。对正式曲库跑比对时，预计这 14 张出现在「沿用的值和推算的不同」一节里，不算错。另在第 2、3 轮实测的冻结版 Go 库上重跑（2.7 节）：Go 先存的文件夹不是遍历顺序第一个的那张专辑，推算和 Go 存的值逐字相等。

### 4.5 在正式库副本上的零变化运行（第 2 步之后，切换前必须做）

上面的比对只把 Rust 扫进一个**全新的临时库**，验的是读标签和 ID 算得对不对；验不到真正的风险，也就是 Rust 往**已有的** Go 库里写的时候：

- 保住 `media_file.id` 和 rowid（FTS5 靠 rowid），不触发外键的级联删除；
- 歌单的 id 和曲目顺序不变，`annotation`、`scrobbles`、`playqueue`、`bookmark` 不动；
- FTS 和表内容一致。

所以第 2 步写入做好之后、切换之前，要加一种模式：

1. 用 SQLite backup API 从正式库做一份副本（不能直接拷 WAL 模式下的文件）；
2. 在副本上分别跑一次 Rust 的**全量扫描**和**增量扫描**（音乐目录只读）；
3. 前后对比：`media_file`/`album`/`artist`/`folder`/`tag` 的 id 集合和 rowid；`annotation`、`playlist_tracks`（逐行，含顺序）、`scrobbles`、`playqueue`、`bookmark`、`share` 的行数和内容；`probe_data`；各时间戳；FTS 的 `integrity-check`；
4. 要求**零变化**（白名单里主人接受的项除外）。

这一步由协调会话在 NAS 的试运行容器上、经主人同意后跑，不在开发机上用正式数据。

### 4.6 切换前的备份

- 切换前冷备 `navidrome.db`、`sonus-renditions.db`、`sonus-mirror.db`：用 SQLite backup API（或 `VACUUM INTO`），不能直接拷 WAL 模式下的文件；记下 SHA-256，并在备份上跑 `PRAGMA integrity_check`。
- 备份和切换步骤写进运维说明；回退就是停服、换回备份、关掉 Rust 扫描器的开关（切换之后写入的收藏和播放记录会丢，所以回退期限要短，见 3.2 节）。

### 4.7 第 2 步开工前在 NAS 上的只读核实

都只读，由协调会话经主人同意后在 NAS 上做：

1. 正式容器的系统 MIME 表（`/etc/mime.types` 等）有没有让别的扩展名算音频或图片（1.2 节）。
2. 曲库里最大的内嵌图片和 ID3v2 标签有多大：有没有超过 20 MiB 的，在哪些格式里（MP3、FLAC、WAV、AIFF、DSF、DFF 都已逐帧读、实测和 Go 一样，2.6 节；还是要知道线上有没有，以及是不是都落在这些已测过的路径上）。
3. shfs 上的文件有没有出生时间。比对已经不靠它（Go 库里已有的歌沿用 Go 的值，4.3 节），但第 2 步给新歌写 `birth_time` 时会用到：没有的话写的是读文件的时刻，和 Go 一样。比对报告里「没有出生时间的文件」数就是答案。
4. 曲库里有没有符号链接（1.2 节；Windows 开发机上测不了）。
5. 有没有文件名或文件夹名不是 UTF-8 的（Go 按字节存，Rust 的遍历跳过并计数，比对报成缺行，4.4 节）。

**对照正式曲库：先让冻结版 Go 完整重扫一份副本（第 7 节决策 9）。** 正式库里有 46 首 MP3 的 `codec` 是迁移前留下的空值（2.3 节），Go 自己的增量扫描不会再碰它们，Rust 读出的却是 Go 现在重读会写的值。比对工具不放过这种差异，而是换一份「Go 刚完整重扫过」的库来比，这样 `codec` 和其余各列一样逐字段严格比。这一步要在 NAS 上把整个曲库读一遍，**做之前再问主人**；由协调会话做，不在开发机上用正式数据：

1. 用 SQLite backup API 从正式库做一份副本（`sqlite3 navidrome.db ".backup 副本.db"`，不能直接拷 WAL 模式下的文件）。正式库和正式容器都不动。
2. 在试用容器（`Sonus-trial`）里，用和正式容器同一个镜像、同样的配置（`ND_MUSICFOLDER`、`PID.*`、`Tags.*` 等；`.dff` 是否已按决策 7 加进 `mime_types.yaml` 也要和副本来自的正式服务器一致），以这份副本为数据库、正式曲库**只读**挂载，让冻结版 Go 做一次**完整扫描**。试用容器里不能有东西拿这份副本往外写：R2 镜像和播放库要关掉，或指向试用专用的位置。
   - **先避开启动扫描**：容器一启动 Go 就跑一次启动扫描（`Scanner.ScanOnStartup` 默认开，`cmd/root.go::runInitialScan`），而用 `docker exec` 另跑的 `navidrome scan --full` 和服务进程自己的扫描之间**没有锁**（`lockScan` 只管同一个进程，6.1.1 节的 DFF 步骤里也写了）。所以三选一：试用容器以 `ND_SCANNER_SCANONSTARTUP=false` 启动；或者等启动扫描做完（日志里先有 `Executing initial scan`，再有 `Scanner: Finished scanning all libraries`）再跑；或者不用命令行，在管理界面点完整扫描（同一个进程，有锁）。
   - **怎么算做完**：命令行 `navidrome scan --full` 做完时日志是 `Finished full rescan`（`cmd/scan.go`）；管理界面触发的完整扫描是 `Scanner: Finished scanning all libraries`（`scanner/scanner.go`）。两种都要再看 `library.full_scan_in_progress` 回到 0。
3. 停掉试用容器里的 Go（或再用 `.backup` 取一份），然后跑 `sonus-server scan-compare --db 重扫后的副本 --music <曲库>`（默认严格；Go 已收 DFF 时加 `--go-reads-dff`）。完整扫描不改 `media_file.birth_time`、`created_at` 和 `album.created_at`，所以入库时间照样是正式库原来的值，比对工具原样沿用。
4. 记下重扫后那 46 首的 `codec`：变成 `MP3` 的是成因 A（只是从迁移之后没重扫过），仍为空的是成因 B（TagLib 真读不出）。原来要核实的迁移时间（`goose_db_version` 里 `20260307175815` 的 `tstamp`）和上一次全量扫描的时间（`property` 的 `LastScanType`、`LastScanStartTime`）都不用再查。

### 4.8 冻结版 Go 自己也不确定的地方

同一个库、同一批文件，冻结版 Go 跑两次完整扫描，下面这些会不一样（2026-12-01 实测：Go 在同一份库上重扫，和原来的库比就有这些差异）。Rust 照 Go 的遍历顺序和排好序的键写，结果固定；数据库对数据库的比对（4.9 节的 `scan-compare-copies`）对这几列按「无序」比，不算差异：

- `media_file.search_participants`、`album.search_participants`：Go 按它的 map（角色 → 艺人）的随机顺序把名字连起来。比对按词比（全文索引里只比这些词出现几次，不比位置）。
- 一首歌有好几段歌词（如 FLAC 的 `LYRICS` 和 `LYRICS:ENG`）时 `media_file.lyrics` 数组的先后：Go 从 map 里收集（实测 Go 两次扫描的顺序不同）。比对按无序数组比。
- `folder.image_files` 的先后：Go 从 map 里取文件名。比对按集合比。
- 一首歌（和它的专辑）的演奏者（`participants` 里的 `performer`，来自 `performer:<乐器>` 这些键）的先后：Go 从 map 里收集（实测 Go 两次扫描的顺序不同）。比对时只把 `performer` 排好序再比，其余角色照原顺序逐字比。
- 扫描时新插入的歌的 `media_file.id`（Go 随机生成，`id.NewRandom()`）和它在 `media_file_artists`、`media_file_tags` 里的 id：两边都必须是源库里没有的新 id。
- 「扫描的时刻」（Go 的 `time.Now()`）：`folder.updated_at`/`created_at`、`album.imported_at`、`artist.updated_at`/`created_at`、新歌的 `created_at`、标成缺失的歌的 `updated_at`（以及由它算出的专辑 `updated_at`）、`library.last_scan_at`/`updated_at`、`LastScanStartTime`、`artwork_queue` 的两个时间：每个格子要么和源库一样，要么是这一份副本自己扫描期间的时刻，两边必须同类。

另有几处 Go 结果取决于并发顺序（Phase 1 用 `DevScannerThreads`，默认 5 个线程处理文件夹，按完成的先后写库），测试曲库碰不到，Rust 取固定的一种，比对照常严格比、碰到会报出来：同一位艺人在不同文件夹的歌里写了不同的排序名或 MusicBrainz ID（Go 是最后处理的那个文件夹的值，Rust 是遍历顺序里最后一个）。`artist.full_text` 每次都按那个文件夹的排序名重写（空的也写，`dbArtist.PostMapArgs`），排序名却只在不为空时才写，所以两者可以来自不同的文件夹。**正式曲库碰到了**：7b 的 NAS 实测（4.9 节）里，读标签修正之后剩下 3 位艺人，1 位的 `sort_artist_name`、2 位的 `full_text`，都是全角字符的排序名，和 DFF 无关；同一张新专辑的曲目来自不同的旧专辑（Go 按随机的文件顺序记下第一个旧 ID，Rust 按路径顺序）；同一个 PID 下有好几首新歌、好几首缺失、又都不是内容一样或同名（谁配谁取决于新行的插入顺序）；一个文件夹的图片变了、要给子树里「只有一位专辑艺人」的专辑的艺人重新排封面时，看的是 Phase 1 刚结束时专辑的 `folder_ids`，而跨几个文件夹的专辑这时只记着最后存的那个文件夹（Phase 3 才合起来），所以算不算在子树里取决于 Go 先存哪个文件夹（实测：同一个改过的曲库，Go 两次完整扫描一次和 Rust 一样，一次少一行艺人的 `artwork_queue`；这一行只是让 Go 重新找一次艺人图片）；只差大小写的两个标签值（如流派 `Rock` 和 `rock`）`tag.id` 相同（ID 按小写算），`tag` 表里存的是先存进去的那个写法（Go 取决于文件夹顺序，Rust 按遍历顺序）；同一个文件夹里也有：Go 的 `AllArtists` 对每个艺人 ID 保留它随机顺序里碰到的第一份（`model/participants.go`），所以同一 ID 的艺人名字大小写、排序名取哪一份不固定（Rust 按路径、角色名顺序取第一份）；一个文件夹里一张旧专辑分成了两张新专辑时，收藏评分跟哪一张走取决于 `slice.Group` 的 map 顺序（Rust 按专辑 ID 顺序）；一张新的、跨几个文件夹的专辑，`created_at` 取 Go 先存的那个文件夹（Rust 按遍历的后序）。

比对工具比的是存的字节，不解析再写一遍：JSON 列（`participants`、`lyrics`、`image_files`）按原文切成元素，只有上面说的那些地方不论先后，每个元素逐字节比（转义、键的顺序都算）；「扫描时刻」除了要落在那份副本的扫描期间，两边的写法（数字、小数位、时差的值之外的形状：go-sqlite3 遇到整秒不写小数）也必须一样，时差必须是 Go 会写的：本进程时区在那个时刻给的时差（Go 用它所在时区的 `time.Now()`，跨过夏令时切换时差也跟着变，所以夏天写的 `+02:00` 和冬天重扫写的 `+01:00` 都对），或者一直保持的另一个时差（Go 按 UTC 写的列）（Go 按文字比这些列）。所以比对要在扫描用的时区里跑；全文索引比每个词的出现次数和每一行的 `_docsize`（各列的词数）。放宽的代价：`search_participants` 按词比，看不出同一角色里名字的先后、也看不出名字从哪里断开（参与者 JSON 是逐字节比的，能兜住）；扫描期间被改过的文件，修改时间也可能被当成扫描时刻。

Phase 3 和 Phase 4 在 Go 里并行跑（`scanner.go`），Phase 3 结束时只在「有改动」时刷新专辑的播放数（`RefreshPlayCounts`）。只有 Phase 4 有改动时（例如有了管理员后补做的歌单导入，文件夹都没变），刷不刷取决于两者谁先结束；Rust 先做完 Phase 3 再做 Phase 4，这时不刷。刷新只是按曲目的播放记录重算专辑的，结果只在扫描之外有了播放、专辑的数还没跟上时不同（没有管理员那组实测是 0 处差异）。

**全文索引的分词**：Rust 用的 rusqlite 自带 SQLite（3.53.2），冻结版 Go 的 go-sqlite3 是 3.53.4，两边 FTS5 `unicode61` 分词一样（无内容表靠触发器按同样的列写，实测索引逐词相同）。升级 rusqlite 时要再跑一次 `scan-compare-copies`，全文索引的差异会直接报出来。

**没有出生时间的文件系统**（NAS 上 Unraid 的 FUSE 共享很可能是）：Go 这时用读文件的时刻（`core/storage/local/local.go`），所以新歌的 `birth_time` 和新专辑的 `created_at` 也成了扫描时刻；比对工具已把这两列当作可以是时刻的列。

### 4.9 第 2 步（7b）：完整扫描写进 Go 数据库的副本

7b 做的是：Rust 把一次**完整扫描**写进冻结版 Go 数据库的一份**副本**，每张表、每一列、每个值都和冻结版 Go 自己的完整扫描（`navidrome scan --full`）写的一样（A1，第 0 节）。正式库不碰；服务器里没有任何地方会跑这个扫描，切换开关在 7e 才有，默认关。

**三个命令**（都在 `sonus-server` 里，`server/src/scanner/scancmd.rs`）：

```bash
# 1. 做一份副本（源库只读：有 -wal 时先拷一份私有快照；用 SQLite backup API 逐页拷，rowid 不变，全文索引照样对得上）
sonus-server scan-copy --from /path/to/navidrome.db --to /elsewhere/copy.db
# 2. 在副本上做 Go 的完整扫描（音乐目录只读）；Go 收 DFF 时（决策 7 的覆盖文件）加 --go-reads-dff
#    --music 必须是库里记的媒体库路径；--config 给 Go 的配置，不给时读 Navidrome 自己找到的那个（ND_CONFIGFILE，
#    否则当前目录的 navidrome.<扩展名>；只读 TOML），PID 设置要和库里记的一样；退出码 0 = 扫完，就是 Go 会写的；1 = 扫完了，
#    但结果可能不是 Go 的（原因列在报告里）；2 = 拒绝、失败，或库里有行的文件改过又读不了（见下面「退出码」）
sonus-server scan --db /elsewhere/copy.db --music /music --full [--go-reads-dff] [--config navidrome.toml] [--json]
#    （7c 起不加 --full 是快速扫描，--target 是指定文件夹扫描，4.10 节）
# 3. 两份副本逐表比（只读）：Go 完整重扫的一份对 Rust 扫的一份；或者扫描前对扫描后
sonus-server scan-compare-copies --source 源副本 --go Go扫过的副本 --rust Rust扫过的副本
sonus-server scan-compare-copies --before 扫描前 --after 扫描后
```

**防线：`scan` 只写 `scan-copy` 做出来的副本，绝不碰正式库**（`server/src/scanner/copydb.rs`）：

- `scan-copy` 只建新文件（已存在就报错，从不覆盖），不在源库所在的文件夹里，不在源库记的任何一个媒体库目录（音乐目录）里，文件名不能是 `navidrome.db`，不在 Windows 的网络路径上；源库记的媒体库目录在这台机器上找不到时拒绝（那样没法保证副本不落进音乐目录：要在音乐按库里记的路径挂着的地方做副本，比如试用容器里），读不出源库的媒体库路径也拒绝；做完快照后再按快照（含 `-wal` 里的改动）查一遍；源库有 `-wal` 时的私有快照放在临时目录（`TMPDIR`，Windows 上 `TEMP`），临时目录在音乐目录里时拒绝；在副本里加一张标记表 `sonus_scan_copy`，记下副本自己的完整路径。Navidrome 不读这张表（和本分支的其他 `sonus_*` 表一样），冻结版 Go 照样能在副本上启动。
- `scan` 在写任何东西之前拒绝：名字是 `navidrome.db` 的文件；环境变量（`ND_DBPATH`、`ND_DATAFOLDER`）指给 Navidrome 的那个库；旁边有 `-wal`、`-shm`、`-journal` 的库（有程序开着它，或者没正常关闭）；没有标记的库，或者标记里的路径不是它自己（拷走或恢复到别处的副本不算，要重新做一份）；表结构不是这个服务器认识的版本（`db::check_schema`）。检查标记时用只读、不加锁的方式打开（`immutable=1`），什么都不写。不给 `--config` 时 `scan` 读 Navidrome 自己会找到的配置文件（`ND_CONFIGFILE`，没有就按 Navidrome 的顺序找当前目录的 `navidrome.<扩展名>`，`json` 在前，和网关找的办法一样；不是 `.toml` 的拒绝，扫描只读 TOML），这样 `PurgeMissing`、`PlaylistsPath`、`FollowSymlinks`、PID 这些设置不会被漏掉；报告第一行写着用的是哪个文件。
- `scan` 还拒绝：放在 `--music` 里面的副本（它的 `-wal`、`-shm` 会改动音乐目录）；SQLite 自己的临时文件目录（`SQLITE_TMPDIR`、`TMPDIR`，Windows 上 `TEMP`）在 `--music` 里（排序、临时索引的文件会改动目录的修改时间，那是 Go 文件夹哈希的一部分）；`--music` 不是库里记的媒体库路径（扫错文件夹会把整个库标成缺失；确实是同一个库换了挂载点时加 `--allow-other-music`）；`PIDTrack`/`PIDAlbum` 和库里记的不一样（等于换 PID 设置，所有 ID 重算；真要这样才加 `--allow-pid-change`）；这个进程的时区和 Go 写上次扫描时间时用的不一样（Go 把时间按文字比，`album.imported_at > library.last_scan_at`，时区不同会比错，所以库里 `library.last_scan_at` 的时差必须等于本进程时区在那一刻的时差，夏令时也算进去）。
- 还拒绝：有不止一个名字的文件（硬链接，Unix 上查 `nlink`；Windows 的这个数字只有不稳定的接口能读，没查）；和环境、配置里正式库是同一个文件的（Unix 比设备号和 inode，所以别的名字、bind mount 指向同一个文件也拦得住；Windows 比解析后的路径）；和副本标记里记的源库是同一个文件的；旁边有 `navidrome.db` 的。正式库的位置照网关的办法找：`ND_DATAFOLDER`、`ND_DBPATH`、`ND_CONFIGFILE` 及其中的 `DataFolder`/`DbPath`，加上 `--config` 给的文件；配置文件里的 `DataFolder`/`DbPath` 也直接读一遍（网关的加载器因为别的设置报错、什么都不给时，它们照样算数）；相对的 `DbPath` 同时按当前目录和数据目录试（Go 按它自己的工作目录解析，这里不知道）。名字检查对给的路径和解析后的路径都做，旁边有没有 `navidrome.db` 不分大小写（列不出那个文件夹时拒绝）。Windows 的网络路径（UNC `\\server\share\…`，以及解析成 UNC 的映射网络驱动器）直接拒绝：SQLite 的锁在那里不可靠。Windows 上文件的「身份」是解析后的路径；SQLite 打开文件时不允许别人删除或改名（不带 `FILE_SHARE_DELETE`），所以扫描开着它的时候，别的文件占不了这个名字。
- 通过之后 `scan` 拿 SQLite 的**独占锁**（`locking_mode=EXCLUSIVE` + `BEGIN EXCLUSIVE`，以不跟随符号链接的方式打开）：别的 WAL 连接（Go 的连接池、网关）开着这个库时加锁失败、扫描被拒绝；扫描期间它们读写都打不开（测试 `while_a_scan_holds_a_wal_copy_nothing_else_reads_or_writes_it`）。拿到锁之后再查一次：还是同一个文件、标记不变、旁边没有别的 `-shm`/`-journal`。**但锁只是建议性的**：空闲的回滚日志连接、`immutable=1` 的只读打开、SMB/NFS 上的访问、Unraid 上 `/mnt/user` 和 `/mnt/cache-a` 这样的不同路径，它都拦不住。真正的屏障是名字和标记：正式库叫 `navidrome.db`、没有标记，而副本必须有标记、标记里是它自己的路径。按路径前缀做的检查（副本不在音乐目录里、不在源库的文件夹里）同样认不出 Unraid 的别名路径。

**和 Go 一样写的每一步**（`server/src/scanner/write.rs`，每一步一个函数，SQL 照抄 Go）：

1. `DBAnalyzePending = 1`（Go 的完整扫描开始前也这样写；`ANALYZE` 留给 Go 自己的进程做，1.1 节）、`LastScanType`、`LastScanStartTime`；没有进行中的扫描时 `ScanBegin`。
   - `ScanBegin`/`ScanEnd` 必须照 Go 写 `library.last_scan_started_at`（开始写当前时间，结束写 Go 的零时间 `0001-01-01 00:00:00+00:00`）：阶段 6 的 `/sonus/v1` 删除缺失文件前靠它判断扫描是否在进行或被中断（`server/src/admin/maintenance.rs` `scan_in_progress`）。
2. Phase 1：按遍历的后序，每个文件夹一个短事务（决策 6d）：文件夹（`created_at` 只在插入时写）、标签和 `library_tag`、艺人（排序名和 MusicBrainz ID 为空时不写）和 `library_artist`、专辑（专辑 ID 变了时照 Go 把旧专辑的收藏评分挪过来、`CopyAttributes` 把旧专辑的 `created_at` 抄过来，**包括抄到一张已经存在的专辑上**）、歌曲（按路径找到原来那一行**原地更新**，`id`、`rowid`、`birth_time`、`created_at` 不变，`probe_data` 清空，和 Go 重新导入一样）、这些歌的 `item_artwork` 作废、文件夹里消失的歌标成缺失、没有封面状态的专辑和艺人进 `artwork_queue`。之后：没遍历到的文件夹和其中的歌标成缺失，图片有变化的文件夹重新排封面。
3. Phase 2：缺失的歌和本次新插入的歌按 PID 配对（内容一样 → 同一个 PID 下正好一对 → 去掉扩展名的文件名相同），配上的旧行搬到新路径、换成新值，保留 `id` 和入库时间，新行删掉；专辑 ID 变了时同样挪收藏、抄 `created_at`。
4. Phase 3：本次碰过的专辑从它的全部歌曲（**按 Go 从库里读回来的样子**：参与者只有 ID 和名字、`genre` 取自标签、时间按 go-sqlite3 读回再写）重新汇总，和库里的不同（`Album.Equals` 比的那些字段）才写；然后刷新专辑和艺人的播放次数。
5. 收尾：垃圾回收（完整扫描总会跑，和 Go 的 11 步一样；被删艺人上传过的图片文件**只列出来不删**，它们在原服务器的数据目录里）、补排封面、艺人统计和流派计数、`ScanEnd`、`PIDTrack`/`PIDAlbum`、媒体库汇总、`LastScanError`。
6. JSON 列（`tags`、`participants`、`discs`、`folder_ids`、`image_files`、`lyrics`）按 Go 的 `encoding/json` 逐字节写：`<`、`>`、`&` 转义成反斜杠、`u` 加四位十六进制（`&` 是 `0026`），歌词的字段按 Go 结构体的顺序（`server/src/scanner/gojson.rs`）。这一条也改了第 1 步临时库的写法。

**退出码**：0 = 扫完，结果就是 Go 会写的；1 = 扫完了，但结果可能不是 Go 的，原因都列在报告里：读的时候崩溃；库里有行、这次读不了的文件（行原样留着）；不是 UTF-8 的名字（Go 读，这里跳过）；Go 会跟、这里没跟的符号链接（`FollowSymlinks` 开着时指向媒体库外的、目录绕回自己上层的；关着时 Windows 上的目录链接，它可能是 junction，Go 当文件夹走；断了的链接、互相绕圈的链接 Go 也跳过，不算）；`stat` 不了、读不出类型、打不开的条目（这里只跳过那一项，Go 跳过整个文件夹和它下面的，或把打不开的子文件夹当成文件算进上层的哈希）；读不了的新文件（TagLib 读得了时 Go 会插入），除非它所在文件夹在库里存的哈希是 **Go 写的**、而且就是现在的（哈希包含每个音频文件的名字、大小、修改时间：Go 上次处理这个文件夹时已经读过这个文件、没插入，这次也一样，只记一条警告）。哈希是不是 Go 写的，记在副本的标记里（`rust_scanned`：从 Go 自己的库做的副本是 0，Rust 扫过一次就变成 1，再从它拷的副本也是 1），所以同一份副本扫第二遍不会把 1 变成 0；符号链接的文件也不豁免（哈希里是链接自己的时间，不是指向的文件的）；2 = 被拒或失败，或者库里有行、读不了的文件和那一行的大小或修改时刻不一样了（按时刻比，不管那一行写的时候用的哪个时区；文件改过，TagLib 读得了时 Go 会写新值，这里的行成了旧的），或者那一行已经标成缺失（它的时间是标缺失那次扫描的时刻，看不出文件改没改），报告里每个文件写明是哪一种。所有拒绝都在写任何东西之前，包括副本标记里的 `rust_scanned`。**7g 切换时 1 和 2 都是硬停**：查清楚之前不切。

Go 在 Phase 1 出错时照样执行它延后的「图片变化排封面」（某个文件夹的事务失败、收尾的事务失败都一样），Rust 也一样。读标签：所有要扫的文件夹的标签先读完再开始写（7b 时如此；7c 起一批文件夹一批文件夹地读和写，4.10 节）。

**不在 7b**：歌单导入（Phase 4，7d）；设了 `PlaylistsPath`（Go 只在匹配的文件夹里算歌单，用 doublestar 匹配，这里没做，直接拒绝）；增量扫描和指定文件夹的扫描、`Scanner.PurgeMissing`（这两条 7c 已做，4.10 节）；删除上传的艺人图片文件；`ANALYZE`。

**跳过 Phase 4 不会自己补上**：Rust 扫完之后每个文件夹的 `updated_at` 都早于 `library.last_scan_at`，Go 之后的快速扫描只重新导入「`updated_at` 晚于上次扫描」的文件夹里的歌单，所以 `.m3u` 的改动不会再被 Go 导入。**7b 扫过的副本在 7d 之前绝不能拿去当正式库用**（7d 起 Rust 自己做 Phase 4，4.11 节）。（Go 自己有个 `PlaylistsImportPending` 属性，没有管理员时用它把歌单导入推迟到下次；写成 `1` 可以让 Go 下次全部重新导入，但这和 Go 的完整扫描写的不一样，只列为一个选项，没有做。）

**以后切换（7e/7g）时**：在正式库上做的扫描不经过 `scan-copy`，标记表 `sonus_scan_copy` 不会出现在正式库里；拿副本当正式库用（只有 7d 之后才可能）之前要先删掉这张表。**7c/7e 要注意**：「没有标记就说明文件夹哈希是 Go 写的」只在 Rust 还没写过正式库时成立；一旦 Rust 在正式库上扫描（7e），正式库没有标记、哈希却是 Rust 写的，从它做的副本会被当成「哈希是 Go 的」。到那时要换一种记法（比如在正式库里记下 Rust 扫过），或者不再用这个豁免。

**实测（2026-12-01，开发机，冻结版 `navidrome.exe` 0.64.2-sonus.10）**。每一份：从同一个源库做三份副本（源、Go、Rust），Go 用 `navidrome scan --full`（命令行；它在数据目录里找 `navidrome.db`，本分支不认 `ND_DBPATH`），Rust 用 `sonus-server scan --full`，然后逐表比：

| 曲库 | Go 对 Rust | Rust 扫描前对后 | Go 扫描前对后 |
|---|---|---|---|
| 测试曲库（`tools/fixtures`，27 首，有用户、收藏、歌单、播放队列；2026-11-25 那份和当天重建的一份） | 0 / 0 | 0 / 0 | 0 / 0 |
| 第 1 轮难例（不收 DFF / 收 DFF，`--go-reads-dff`；两个乱码 `.mpc` Go 收了、Rust 读不了，行原样留着，`scan` 退出码 1 并列出） | 0 / 0 | 0 / 0 | 0 / 0 |
| 第 2、3 轮难例（7 份） | 全部 0 | 全部 0 | 全部 0 |
| 改过的测试曲库（下面 8 种情况，跑了 6 次） | 4 次 0；2 次 1（Go 少一行艺人的 `artwork_queue`：Go 自己 6 次里 4 次有、2 次没有；2026-12-01 前后三批共 18 次，Go 9 次有、9 次没有，Rust 每次都有；Go 的两次互相比也正好差这一行，4.8 节） | 曲库变了：Rust 改了 342 处，Go 342 处（少那一行时 341）；#81 时（2026-12-01 晚）重跑是 338 / 338（337），两边一样 | （同左） |

改过的曲库（从测试曲库拷一份再改，Go 和 Rust 都对照测试曲库原来的库）：一张有评分的专辑改名（新专辑 ID，评分和 `created_at` 跟过去，旧专辑被回收）；一首歌改成另一位艺人的、专辑 ID 变成**一张已有专辑**的（`CopyAttributes` 把旧专辑的 `created_at` 抄到那张已有专辑上，Go 和 Rust 一样）；一首歌原样挪到别的文件夹（内容一样的配对，ID 不变）；一首歌挪走、改名、改注释（同一 PID 下唯一的一对）；删掉一个文件夹（文件夹、歌、专辑、艺人标成缺失）；一串空文件夹（只回收最末一层）；一个已有文件夹里新加 `artist.jpg`（专辑和艺人重新排封面）；一位新艺人的新专辑（带 MusicBrainz 专辑 ID，和原来的专辑合成一张，Go 也这样）。

两边数据库只有两类不同，都不算差异、单独列出：`ANALYZE` 的状态（Go 的命令行扫描完自己跑 `ANALYZE`，Rust 只写 `DBAnalyzePending = 1` 留给 Go 的进程）和 4.8 节那些 Go 自己就不固定的地方。比对前后源库（含 `-wal`、`-shm`）和音乐文件的哈希、修改时间都不变。

**冻结版 Go 读 Rust 写的库**：Go 以 Rust 扫过的测试曲库副本启动，契约测试 132 项全部不失败（2026-11-25 那份：123 过、9 跳过；重建的一份：124 过、8 跳过；都和 Go 在原库上一样）；Go 在同一份库上再做一次自己的快速扫描，所有文件夹的哈希都对得上、一个文件夹都没重读，只改了 `LastScanType`（`full` → `quick`）和扫描时刻。

**自动测试**（CI 没有 Go，`server/tests/scanner_write.rs`，用冻结版 Go 库的完整表结构 `server/src/schema/baseline.sql`）：防线的拒绝（文件名、解析后的名字、正式库的环境变量和相对 `DbPath`、旁边的 `-wal`/`-shm`/`-journal`、没有标记、拷走的副本、两行的标记、不认识的表结构、旁边有 `navidrome.db`、硬链接加别的连接开着、Unix 上的符号链接）、独占锁、音乐目录逐项不变（列表、目录和文件的修改时间、内容）；导入后再扫一次零变化；原地更新保留行和入库时间、清空 `probe_data`；挪动的歌保留 ID、时间和收藏；专辑 ID 变化带走 `created_at` 和评分、旧专辑被回收；跨两个文件夹的专辑；读不了的文件保留原行、命令退出码 1（行的时间换个时区写、时刻一样时还是 1），文件改过后退出码 2；读不了的新文件退出码 1，再扫一遍、再拷一份都还是 1，只有哈希是 Go 写的、文件夹没变时才是 0；配置文件不是 TOML 时拒绝；被拒的扫描（两个媒体库、`PlaylistsPath`、别的时区）连标记都不改；设了但为空的扫描变量被拒；时刻列跨夏令时切换（比对工具的单元测试）；空闲的 WAL 连接挡住扫描的锁；标记里的源库是它自己时被拒；`--config` 里 `DbPath` 指的库被拒；`scan-copy` 时临时目录在音乐目录里被拒；断了的符号链接退出码 0、指到媒体库外的退出码 1（能建链接的机器上）；Unix 上不是 UTF-8 的名字退出码 1；图片变化后专辑和艺人重新排封面；中断的扫描接着做；消失的文件夹；空文件夹一次只回收一层；`PlaylistsPath`（`--config` 给的和 `ND_CONFIGFILE` 给的）、别的音乐目录、别的 PID 设置、别的时区、音乐目录里的副本、音乐目录里的临时文件目录被拒；音乐目录不在本机的源库不做副本；`ND_CONFIGFILE` 里 `DbPath` 指的库被拒；Windows 网络路径的判断；比对工具查得出改动的格子、变了的 rowid 和全文索引。复现用的脚本在 `tools/scanner/`（`verify-7b.mjs` 跑一份对照，`craft-7b-edges.mjs` 做改过的曲库）。

**NAS 实测（2026-12-01 20:15 UTC，协调会话在 NAS 上跑）**：正式库的 SQLite `.backup` 快照经 `scan-copy` 做三份副本；正式镜像里的冻结版 Go（`0.64.2-sonus.12 (ffc63cad)`，sha-04b363e，带 DFF 覆盖文件）在一份上跑 `navidrome scan --full`，Rust（main 0118b9e）在另一份上跑 `scan --full --go-reads-dff`（退出码 0，1371 个文件夹、2424 首），再 `scan-compare-copies`。输入和正式库都没动；`TZ` 为空（UTC），没有扫描设置、没有配置文件。

- **Go 对 Rust 3117 处**（测试曲库和难例上都是 0）。`media_file` 的差异正好是三类文件，都是读标签的问题，已照 TagLib 改（各有测试，`server/tests/scanner_review.rs` 末尾一节）：
  - 45 个 DFF：两个 ID3 块（2.4.1 节第 3、4 条）。连带：专辑分组（Rust 多 15 张）、`media_file_artists`、`album_artists`、`album_tags`、全文索引、`artist.sort_artist_name`（16 位里 15 位）、`library_artist.stats`（18），以及 `library.total_duration`（613539.1846694946 对 613539.1837539673）：Go 和 Rust 是同一条 SQL（`SELECT ifnull(sum(duration),0) FROM album WHERE library_id=? AND missing=false`），专辑时长是歌曲时长的 float32 和，分组不同，末几位就不同。
  - 13 个 DSF：ID3v2.3 标签里的 `TDRC 2002-12-16`（没有 `TYER`），TagLib 读成日期（年份 2002），`lofty` 丢了（2.1 节第 9 条）。
  - 10 个 MP3：`TCON (255)`，TagLib 没有流派，Rust 写了 `(255)`（多一个流派标签）。
  - 和 DFF 无关、修正后会剩下的：3 位艺人（1 位的 `sort_artist_name`、2 位的 `full_text`，全角排序名）。它们在几个文件夹里的排序名不同，Go 取哪个看并发的先后（4.8 节），Rust 取遍历顺序里最后一个；证据里这 3 位不和任何一首 DFF 相连。
  - 其余是 7d 的预期差异：`playlist.updated_at`（17）、`size`（3），Go 歌单导入排进 `artwork_queue` 的 `'pl'` 行（17）。不认的 RIFF INFO 键让 Rust 改走后备读法的 WAV 没有差异。
  - 修正之后在开发机上核对（冻结版 `navidrome.exe` 0.64.2-sonus.10，Go 认 DFF）：`tools/scanner/craft-reader-edges.mjs` 造的难例曲库（48 个文件，全是手写字节和 ffmpeg 的 AAC，没有用正式曲库的文件：DFF 的 14 种块和标签情况、一个 TagLib 认为无效的 DFF、6 种格式里 ID3v2.3 的日期、13 种 `TCON`、6 个 ID3v1 流派、6 个带 `gnre`/`©gen` 的 M4A），Go 对 Rust **0 处**；无效的 DFF 两边都不收（Rust 列出来，退出码 1）。7b、7c 的对照批次全部重跑，见 PR。修正后的 NAS 对照由协调会话重跑。
- **修正之后重跑（2026-12-01 22:14 UTC，main c07ab12，做法同上，正式库不动，跑完删掉工作目录）**：Go 对 Rust 从 3117 处降到 **43 处**，全部有解释。
  - `media_file`、`album`、`album_artists`、`album_tags`、`media_file_artists`、`media_file_tags`、`tag`/`library_tag`、`library`、`library_artist` 和全部全文索引：**0**。45 个 DFF、那张 DSF 专辑、`(255)` 的 MP3 都对上了。
  - 37 处是预期的（Phase 4，7d）：`artwork_queue` 里 17 行 `'pl'`，`playlist` 20 格。
  - 6 处是 Go 碰运气的那一类（4.8 节）：5 位艺人的 `full_text`、1 位的 `sort_artist_name`（全角排序名）。上次是 1 + 2，这次 1 + 5：每次跑的顺序是随机的。
  - 对正式库的扫描前对后：Rust 3566 处、Go 3588 处。Rust 退出码 0；1371 个文件夹、2424 首；35 张专辑换了 ID；垃圾回收清掉 24 条收藏或播放记录（和 Go 一样）。
- **7d 之后重跑（2026-12-02 03:43 UTC，镜像 sha-155443f，主人同意，做法同上，正式库不动，跑完清理）**：Go 对 Rust **3 处**，全是 Go 碰运气的那一类（4.8 节）：3 位艺人的 `artist.full_text`（全角排序名）。
  - Phase 4 的 37 处预期差异没有了：歌单 17 个导入、17 个写入、0 个失败。
  - Rust 退出码 0，用了 10 秒；Go 用了 7 秒。
  - 对正式库的扫描前对后：Rust 3586 处，Go 3587 处。
  - 快照没变，音乐文件夹里 0 个条目变了。
- **Go 自己的完整重扫也会改正式库**：同一次运行里，冻结版 Go 的 `scan --full` 和正式库本身差 **3593 处**。正式库是早先的扫描留下的，分组和现在的 Go 算的不一样：专辑 877 → 842，**35 张专辑被删掉或重建**；**70 处专辑的收藏和播放次数（`annotation`）被挪走或合并**（只在正式库的 35 行、只在重扫后的 11 行、改了的 24 格）；`album_artists` 少 88 行、`album_tags` 少 46 行、`item_artwork` 少 373 行，`media_file` 846 格。**这是 7e/7g 切换必须计划的事实**：第一次完整扫描，不管是 Go 的还是 Rust 的，都会这样改写正式库、挪动或合并播放次数。切换前要让主人知道并决定怎么做（比如先由 Go 做一次完整扫描、确认结果，再切换），不能把它当成 Rust 的差异，也不能指望 Rust 的第一次扫描不改正式库。

**以后在 NAS 上跑**（要先问主人，由协调会话做）：试用容器里把正式的 appdata **只读**挂载；副本和工具都放在同一个路径下（别让同一个文件有两个路径）；**绝不在正式容器里跑 `scan`**（那里也有这个程序，而能挡住它的环境变量只有 `ND_DATAFOLDER=/data` 一个，靠的还是名字和标记）。正式曲库有 17 个 `.m3u` 歌单，Go 的完整扫描会把它们重新导入（Phase 4），Rust 的 7b 不导入（报告里有一条提醒），所以和 Go 重扫的副本比时 `playlist`、`playlist_tracks` 会有差异，要等 7d。在试用容器里，`scan-copy` 从正式库做副本，`scan --full` 写进副本（正式容器加了 DFF 覆盖文件就加 `--go-reads-dff`），再和冻结版 Go 完整重扫的另一份副本比（`scan-compare-copies`）。**试用容器的 `ND_*` 环境变量和配置文件必须和正式容器的一样**（扫描设置、PID、`TZ`）：`scan` 报告的第二行 `settings:` 列出它实际用的扫描设置，拿来和正式容器的设置逐项对；设了但为空的扫描变量（比如 `ND_PLAYLISTSPATH=""`）直接拒绝，因为 Navidrome 把空值当没设、用配置文件里的值。比对也在同一个时区里跑。`scan` 期间副本被独占，试用容器的 Go 不能同时开着它。

**对照批次的输入，以及怎么重建**（2026-12-21 补）：7b、7c 的批次除了黄金库和 `craft-7b-edges.mjs` 的改动曲库，还用第 1 步测出来的 9 份参照曲库：`music`（Go 的库是 `go-stock`，Go 认 DFF 时是 `go-dff`）和第 6 到 12 轮的 `music6`–`music12`（`go6`–`go12`）。原来只放在临时目录里，2026-12 被系统清理删掉了，现在配方在仓库里：`tools/scanner/reference/stock.mjs`、`tools/scanner/reference/rounds.mjs` 造曲库（ffmpeg 的正弦波和手写字节，没有用正式曲库的文件），`tools/scanner/reference-libraries.mjs <目录>` 造全部 9 份并让冻结版 Go 各启动一次、扫完存下它的库。整组对照：`tools/scanner/batch-7b7c.mjs --out <目录> [--reference <目录>] [--golden <目录>]... [--only <正则>]`（这几个工具都只往新文件夹里写，已经存在的文件夹一律拒绝，不清空、不往里加），跑 7b 的完整扫描（黄金库，`--golden` 可以给几份、旧的也比；9 份参照库；改动曲库 6 遍）和 7c 的增量、指定文件夹、清缺失扫描，每份一行写进 `summary.txt`，开头写明用的提交、两个程序的哈希和一共跑了几份。**退出码 0 才算通过**：每份都做完、Go 的日志里没有错误（Go 的 `scan` 命令扫描失败时退出码也是 0，只能看日志）、输入没有变、Rust 的报告里没有预期之外的疑点（只有 `go-stock`、`go-dff` 的完整扫描退出码是 1，而且必须正好是那两个坏的 `.mpc`）、除了上面表里 Go 偶尔少写的那一行艺人 `artwork_queue` 之外没有差异。ffmpeg 不同版本编码出的字节可能不同，所以重建的曲库和原来的不一定逐字节一样；比的始终是同一份曲库上 Go 和 Rust 的结果。**实测（2026-12-21，开发机）**：照这个配方从零重建 9 份、跑整组三次（这台机器建不了符号链接，第 6 轮的那个链接没造；Linux 上会造），每次 43 份（三份黄金库；一份时是 39 份）：Go 对 Rust 都是 0，只有改动曲库的完整扫描三次共 18 遍里有 3 遍差 1 处，就是 Go 偶尔少写的那一行。

---

### 4.10 第 3 步（7c）：增量扫描、指定文件夹扫描、清缺失、垃圾回收和统计

7c 在 7b 的基础上，把冻结版 Go 的另外两种扫描也照写进副本：**快速扫描**（Go 的 `full=false`，`navidrome scan`），和**指定文件夹扫描**（`ScanFolders`，`navidrome scan --target 1:<文件夹>`）；再加上 `Scanner.PurgeMissing`。还是只写 `scan-copy` 做的副本（4.9 节的防线不变），正式开关照旧关着（7e 才接）。

```bash
sonus-server scan --db <副本> --music <曲库> [--full] [--target <文件夹>]... [--go-reads-dff] [--config navidrome.toml] [--json]
#  不加 --full 是快速扫描；--target 可以给多个（曲库里的相对路径，或 --music 里面的绝对路径；"." 是整个曲库）
```

`--target` 照 Go 的取法：绝对路径按文字去掉库里记的媒体库路径（`libraryRelativePath` 的 `filepath.Rel`；加了 `--allow-other-music` 时也可以是 `--music`），所以已经删掉的文件夹照样能当目标，它和下面的文件夹会被标缺失；首尾的空白照 Go 的 `ParseTargets` 去掉，不是 UTF-8 的拒绝；相对路径 Go 原样拿去遍历、却在查库时先清理一遍，两边对不上，所以这里只接受干净的写法（`歌手/专辑`，没有 `.`、`..`、空段、结尾的 `/`、反斜杠；`.` 是整个曲库），别的直接拒绝，免得悄悄和 Go 扫得不一样。Go 会接着做、这里也拒绝的两种：空目标（Go 的 `filepath.Clean` 把它变成 `.`，整个曲库；这里更像是写错了）、带 `.` 或 `..` 的绝对路径（Go 先清理再用）。Windows 上相对路径只能是普通的名字：`C:foo`、`D:`（带盘符，却不算绝对路径）拒绝。目标经过链接指到曲库外时 Go 照样遍历，这里不跟（只在曲库里走），它下面存过的文件夹会标缺失，所以报告列出来、退出码 1。一次给几个互相包含的目标（`A` 和 `A/B`）时，这里在第一次写之前一起读出库里的行：写进去的值和 Go 一样，只有多出来的 `Enqueue` 时刻不同（Go 一个目标一个目标地做）。`Scanner.PurgeMissing` 不是 `never`、`always`、`full` 之一时拒绝（Go 遇到这种值不启动）。

**和 Go 一样的每一处不同**（`server/src/scanner/write.rs::scan`，照 `scanner/scanner.go`、`phase_1_folders.go`、`phase_2_missing_tracks.go`、`cmd/scan.go` 写）：

| 地方 | 完整扫描 | 快速扫描 | 指定文件夹扫描 |
|---|---|---|---|
| 读哪些文件夹 | 全部（`full_scan_in_progress`，文件夹的 `updated_at` 早于这次扫描开始时就重读） | 哈希变了的；**新的空文件夹不存**（Go：`Skipping new empty folder`） | 同左，但只走指定的文件夹和它们下面的（`.ndignore` 从曲库根一路叠到目标） |
| 文件夹里读哪些文件 | 全部 | 库里没有的、修改时间晚于库里那一行的（按目录项自己的时间，`af.Info()`）、标成缺失的 | 同左 |
| 封面排队 | `EnqueueIfMissing`（不重置已排的） | `Enqueue`（读过的专辑、艺人重新排，重试次数清零） | 同左 |
| 没见到的文件夹标缺失 | 整个曲库 | 整个曲库 | 只在目标范围里（`path = 目标 OR path LIKE '目标/%'`，和 Go 一样不转义 `_`、`%`，ASCII 不分大小写）；不存在的目标整个标缺失 |
| `LastScanType` | `full` | `quick` | 加 `-selective` |
| 中断的完整扫描 | 接着做 | 改成完整扫描接着做（`LastScanType` 写 `full`） | 同左 |
| 清缺失（`PurgeMissing`） | `full`、`always` 都清 | 只有 `always` 清 | 同左 |
| 垃圾回收、补排封面、艺人统计、流派计数、媒体库汇总、Phase 3 的播放次数 | 总是做 | **只在有改动时**（Go 的 `changesDetected`：存了文件夹、挪了歌、清了缺失、刷了专辑） | 同左 |
| 艺人统计 | 全部艺人 | 只有这次写过的（`updated_at > last_scan_at`，按文字比，和 Go 一样） | 同左 |
| `DBAnalyzePending` | 扫描前写 1 | 中断的完整扫描接着做时扫描前写 1；有改动时扫描后写 1（`cmd/scan.go`；Go 的命令行只在完整扫描后跑 `ANALYZE`） | 同左 |

`ScanBegin` 写开始时刻，`ScanEnd` 把 `last_scan_started_at` 写回 Go 的零时刻 `0001-01-01 00:00:00+00:00`（`gotime::ZERO`，阶段 6 删缺失文件时检查「有没有扫描在进行」用的就是同一个常量）。

**清缺失**：`PurgeMissing` 不再拒绝。先在冻结版 Go 上量过（命令行扫描的副本，缺失 3 首）：`always` 时快速扫描、完整扫描都删，`full` 时只有完整扫描删；删的是 `missing = 1` 的全部 `media_file` 行（`DeleteAllMissing`，和阶段 6 删缺失文件用的是同一段代码 `admin::maintenance::delete_missing_rows`），一个事务；之后的垃圾回收把指向它们的收藏、播放记录、书签、歌单里的歌（歌单重新编号、重算时长）和空专辑一并清掉。

**垃圾回收只有一份**：扫描和阶段 6 的「删缺失文件」用同一个 `admin::maintenance::gc_with`（Go 的 `SQLStore.GC`，11 步）。删缺失文件时每步一个短事务（Go 的维护服务也是这样）；扫描时 11 步在一个事务里（Go 的 `runGC` 也是这样），某一步失败时前面的一起撤回，结果和 Go 一样（有测试）。被删艺人上传的图片：服务器删文件，扫描进副本时只列出来。扫描时 GC 不按媒体库限定范围，Go 的指定文件夹扫描却限定（`runGC` 把目标的媒体库传给 `SQLStore.GC`）：限定只给「删空专辑」「删空文件夹」两步加上 `library_id IN (…)`，而库里只有一个媒体库（扫描在写任何东西之前拒绝不止一个的库，决策 4），所有专辑和文件夹都在它里面，删的行一样。

**边读边写**：Phase 1 一批文件夹一批文件夹地读标签再写（一批最多 100 个文件夹或 500 个文件），内存不随曲库变大。

**7c 一并做的遗留问题**：检查拒绝的地方都在写任何东西之前（包括「库里不止一个媒体库」，原来要到标记都改了之后才报）；比对工具要求本进程的时区就是各副本上次扫描写的时区（不然会把夏令时的时差当成错）；`ENV_KEYS` 覆盖 `apply_env` 读的每个变量（有测试）；只读的工具（`scan-compare`、`inspect-tags`）同样拒绝设了但为空的扫描变量；ID3v1 的年份照 TagLib 取整数（`0000` 没有日期，`0099` 写 `99`）；去掉没用到的 `media_file_path_to_id`；7a 比对工具文本报告里的几个列表也按 `--max-diffs` 截断，非文字的 `created_at` 照原样显示；重复路径的测试断言了那条重复。

**超过 20 MiB 的封面（APE、MP4、Ogg）**：冻结版 Go 用 TagLib 整个读进来，`has_cover_art` 写 1，其余照常。这里每块最多 20 MiB（决策 6e）。原来 APE 文件整个标签丢掉、音频属性是 0（悄悄写错，最糟），MP4、Ogg 整个读失败。现在：APE 的标签一项一项读：图片从来不读、只记下有图，文字读进来的加起来不超过上限，放不下的那项跳过；TagLib 不收的键（`isKeyValid`：2 到 255 个可打印 ASCII 字符，不是 `ID3`、`TAG`、`OGGS`、`MP+`）那一项跳过、也不算数（APE 标签只剩这种项时照 TagLib 改读 ID3v1）；`lofty` 拒绝时再读一遍、不读图片；MP4 从文件的 `ftyp`、`moov` 里拿掉 `covr` 原子（图片数据从不读，外层原子的大小改小；QuickTime 式的 `meta` 照 `lofty` 的判断）交给 `lofty` 读标签，音频属性照旧从文件自己读（我们自己的读取器读不出码率时，这种文件的码率是 0）。在 Go 上量过（造的 24 MiB 封面）：APE、M4A 两行和 Go 逐列一样。**Ogg Vorbis/Opus 还没做**（`lofty` 会先把整条注释读进内存；要自己写一个按页流式读注释的读取器）：这种文件照旧读失败，`scan` 列出来、退出码 1，不会悄悄写错。

**实测（2026-12-01，开发机，冻结版 `navidrome.exe` 0.64.2-sonus.10）**：每一份都是从同一个源库做三份副本，Go 用命令行扫描（`navidrome scan` 加相同的参数），Rust 用 `sonus-server scan`，再逐表比（`tools/scanner/verify-7b.mjs --quick / --target / --purge`）：

| 曲库和扫描 | Go 对 Rust | 扫描前对后（Rust / Go） |
|---|---|---|
| 没变的曲库快速扫描（测试曲库 2 份、第 1 轮难例 2 份、第 2、3 轮难例 7 份） | 全部 0 | 全部 1 / 1（`LastScanType` 从 `full` 变 `quick`，两边一样；没改动就不跑垃圾回收、统计、汇总） |
| 改过的测试曲库（4.9 节那 8 种情况）快速扫描，6 次 | 6 次都是 0 | 346 / 346 |
| 指定文件夹扫描：`Aurora Lane`、`Moved`、`Kenji Mori`（2 次） | 0 / 0 | 214 / 214 |
| 指定文件夹扫描：删掉了的 `İlkay Işık` 和新的空文件夹 `Empty` | 0 | 17 / 17 |
| 指定文件夹扫描：`.` | 0 | 346 / 346 |
| 清缺失：快速 + `always` / 快速 + `full` / 完整 + `full` | 0 / 0 / 0 | 418 / 346 / 410 |
| 超过 20 MiB 的封面（M4A、Ogg、Opus、APE 各一）完整扫描 | 27（全部来自 Ogg、Opus 两个文件：Rust 读不了，列出、退出码 1） | — |

源库和音乐文件每一份前后都没变（哈希、修改时间）。冻结版 Go 自己的快速扫描读回 Rust 写的库也照旧（4.9 节的读回检查）。

**自动测试**（`server/tests/scanner_write.rs`）：没变的曲库快速扫描什么都不改（文件夹、歌、专辑、艺人、`library_artist`、封面队列逐行比；不标 `ANALYZE`、不刷汇总）；快速扫描只读新的、更新的、缺失的文件（改了标签但时间没变的不重读，和 Go 一样）；库里存的路径不是 UTF-8 时快速扫描照样做完；不干净的 `--target`、无效的 `PurgeMissing` 被拒，绝对路径指向已删的文件夹时把它标缺失；新的空文件夹不存、它的上层随后被回收（完整扫描两层都存、回收最末一层）；快速扫描 `Enqueue`、完整扫描 `EnqueueIfMissing`；指定文件夹只看目标、不存在的目标整个标缺失；中断的完整扫描在快速扫描里接着做成完整的；快速扫描只刷写过的艺人的统计；`PurgeMissing` 的 `full`/`always`，连带清掉收藏、书签、歌单里的歌和空专辑；**Go 的封面 prune（`PurgeDanglingItems`、`PurgeDangling` 的 SQL）在另一个连接上不停地跑、同时 Rust 做一次完整扫描（专辑改名、挪文件、删文件），扫描前后都在的专辑和艺人一个都没丢封面状态**（5.2 节的承诺）。`server/tests/scanner_review.rs`：APE、MP3 尾部 APE 标签里超过上限的封面；有 ffmpeg 时 M4A 的。

**不在 7c**：歌单导入（Phase 4）和文件夹监视（7d）；`ScanController` 和各个入口（7e）；Ogg 里超过 20 MiB 的封面（上面）；多个媒体库（服务器只支持一个，决策 4；扫描时 GC 不按媒体库限定范围，单个媒体库时结果一样）。

**7e 接上正式库时要注意**（7c 的审查意见）：
- **目标匹配有丢数据的坑**：标缺失时照抄 Go 的 `LIKE`（`path = 目标 OR path LIKE '目标/%'`），ASCII 不分大小写，`_`、`%` 是通配符。目标的大小写写错、或者名字里有 `_`，会把根本没遍历的文件夹标成缺失；`PurgeMissing` 是 `always`、`full` 时，还会删掉它们的歌、播放记录和歌单里的条目。这和 Go 一样，现在也只动副本；但在正式库上是真会丢数据的。7e 建议：匹配到的文件夹多于字面路径下的、或者目标在库里和磁盘上都找不到时，先警告，或者拒绝。
- `write::scan` 是公开的入口，自己不做防线检查（和原来的 `full_scan` 一样）。7e 的任何调用方都必须先过防线（`copydb::open_for_scan` 那一套，或者 7e 为正式库定的那一套）。
- Rust 扫描器在正式库上跑时，`garbage_collect` 要传一个删除艺人图片文件的回调（`maintenance::remove_artist_image`，阶段 6 删缺失文件用的那个），不能再只列出来。

### 4.11 第 4 步（7d）：歌单导入（Phase 4）和文件夹监视

7d 补上冻结版 Go 扫描的最后一段 Phase 4：导入 `.m3u`、`.m3u8`、`.nsp` 歌单文件（决策 4）；再加上文件夹监视（决策 3，默认开）。扫描仍然只写 `scan-copy` 做的副本（4.9 节的防线不变），正式开关照旧关着（7e 才接）。

**Phase 4**（`server/src/scanner/playlists.rs`、`criteria.rs`，照 `scanner/phase_4_playlists.go`、`core/playlists/*`、`model/criteria/*` 写）：
- **什么时候做**：`AutoImportPlaylists` 开时（默认开）。歌单的主人是第一个管理员（`is_admin = 1`，按 `updated_at` 排第一个）。没有管理员时什么都不导入，只写 `property.PlaylistsImportPending = 1`；有了管理员之后，下一次扫描（哪怕没有文件夹变）把所有带歌单的文件夹都导入一遍，再删掉这个标记。
- **读哪些文件夹**：这次扫描写过的（`folder.updated_at > library.last_scan_at`），也就是完整扫描的全部、快速扫描里哈希变了的；有待导入的标记时是全部。文件按名字排序，跳过 `.` 开头的，扩展名是 `.m3u`、`.m3u8`、`.nsp`（不分大小写）。
- **读文件的边界**（Go 没有的防线，只影响 Go 读起来有危险的文件）：
  - 只读普通文件：链接照 Go 跟，但不跟出音乐文件夹（和遍历一样，决策 6e）；FIFO、设备、套接字不打开（Go 会去读，可能一直读不完、或者一直等着）。这两种都列出来，退出码 1。
  - `.nsp` 只读 Go 会读的那 100 KiB；`.m3u` 最多读 16 MiB（远超任何真的歌单），超过时只取里面完整的行，列出来，退出码 1。Unix 上以不阻塞的方式打开，打开后再查一次是不是普通文件。
  - 歌单所在的文件夹在 `--music` 下面读（`--allow-other-music` 时它和库里记的路径不同）：只认普通的名字，跟了链接还要在 `--music` 里面。存进 `playlist.path` 的、解析相对路径用的，仍是库里记的路径（Go 的）。
- **每个文件**：歌单名取文件名去掉扩展名（`.m3u` 里的 `#PLAYLIST:` 覆盖它），说明写 `Auto-imported from '<文件名>'`。照 Go 的 `UTF8Reader` 读：UTF-16 解码；没有 BOM 时每一段不合法的字节换成一个 U+FFFD（x/text 的解码器，W3C 的做法）；UTF-8 BOM 之后原样，不再解码（里面有不是 UTF-8 的字节时，Go 的名字和路径里留着它们，这里读成 U+FFFD：报告列出来，退出码 1）。指纹是读出来的字节的 xxh3-128（Go 经 `TeeReader` 算的也是这些）。一行 64 KiB 或更长时 Go 读到那里就停（`bufio.Scanner` 的上限，它的错误没人看），这里也停；但 Go 的指纹里还有它预读的部分，所以报告列出来，退出码 1。
  - `.m3u`：每次都重新导入。行的切法、`file://`、相对和绝对路径、找媒体库、`#EXTALBUMARTURL` 都照 Go；按 NFC、NFD 和 ASCII 不分大小写找歌（标了缺失的歌也算），找不到的行跳过；歌的顺序和重复照文件。
  - `.nsp`：内容（指纹）没变就跳过。规则写成 Go 写的 JSON：字段名、运算符、布尔字段、数字的写法、`refreshDelay`、`limitPercent` 截到 0–100、HTML 转义都照 Go；Go 写不出的规则（一个表达式两个字段）照 Go 失败、不写。
  - 已有的歌单：`sync = 0` 的不动；用户改过的名字、说明、主人、公开与否、上传的封面都保留，只换歌（和 Go 一样）。新的 `.m3u` 歌单按 `DefaultPlaylistPublicVisibility`，`.nsp` 按文件里的 `public`。
  - 写库：一个短事务（插入或更新 `playlist`，换掉 `playlist_tracks`，重算时长、大小、歌数，时长照 Go 读成 float32），之后把歌单的封面排队（`pl`，优先级 50）。导入过歌单就算「有改动」。
  - 数据库出错时：排封面失败、查歌失败照 Go 只记警告，接着做。和 Go 不同的一处：一个歌单在一个事务里写，中途失败时这里什么都不留，Go（`Put` 不在事务里）会留下写了一半的。
- **报告**：`playlists: N taken, M written, K failed`；导入失败的文件和原因列出来（Go 记日志后接着做）。

**比对工具**：歌单 id 每次导入都是随机的（Go 也是），所以 `scan-compare-copies` 按文件路径对歌单、歌单里的歌和歌单封面队列，id 当新 id 比；歌单里的每一首按歌单路径、位置和那首歌的路径对（两边都是新歌时 id 各不相同，只有路径说明指的是哪一首）；`playlist.created_at`、`updated_at` 按扫描的时间窗比。

**文件夹监视**（`server/src/scanner/watcher.rs`，照 `scanner/watcher.go`、`core/storage/local/watcher.go` 写）：
- **事件**：整个曲库递归（`notify` crate，Linux 上是 inotify，每个文件夹一个 watch，新建的或移进来的文件夹随即加上）。Go 要的是新建、删除、写、改名和属性变化；`notify` 另外还报打开和关闭（`Access`），Go 不要，这里丢掉，否则每次播放、每次扫描读文件都会再触发一次扫描。不跟符号链接（Go 的也不跟）。
- **每个变动的路径**：换成曲库里的相对路径；Go 的 `isIgnoredPath` 忽略的这里也忽略（在被忽略的或隐藏的文件夹里、隐藏的媒体文件、`.DS_Store`、被忽略的名字）；路径本身被 `.ndignore` 忽略的也忽略（在往上找文件夹之前查，已经删掉的文件夹也算）。要扫的文件夹是这条路径本身（它是文件夹时），否则是往上最近的、还在的文件夹（根是 `""`）；那个文件夹被 `.ndignore` 忽略时也忽略。
- **成批**：每个变动都让等待（`Scanner.WatcherWait`，默认 5 秒；0 关掉监视）重新开始；等满了没有新变动，攒下的文件夹一起扫（Go 的 `ScanFolders(ctx, false, targets)`：快速的指定文件夹扫描；`DevSelectiveWatcher` 关时扫整个曲库）。那时正在扫描的话，这一批等三倍的时间再问。
- **和 Go 不同的一处**：内核的事件队列满了（inotify 的 `IN_Q_OVERFLOW`）时，变动丢了，这里补一次整个曲库的快速扫描（只重读变了的文件夹），并重新监视整个曲库（丢事件期间新建的文件夹还没有 watch）；Go 不管，那些变动要等下次启动或手动扫描。`notify` 要的打开、关闭事件虽然随后丢掉，也要先经过内核的这个队列；丢事件时正在扫描的话，这一批照常推迟，所以扫描自己读文件不会一次接一次地触发扫描。
- 一个隐藏的 `.x.dff`：这里按隐藏的媒体文件忽略；没有决策 7 覆盖文件的 Go 不认 DFF，`IgnoreDotFolders` 关着时把它当文件夹、扫它的上层。正式服务器的 Go 认 DFF，两边一样。
- **设置**：`Scanner.WatcherWait`（TOML，或 `ND_SCANNER_WATCHERWAIT`；Go 的写法 `5s`，数字是纳秒，负数当默认值，Go 不认的写法这里拒绝）、`DevSelectiveWatcher`（`ND_DEVSELECTIVEWATCHER`，默认开）。
- 服务器里现在还没有东西启动它：7e 接 `ScanController` 时和 Rust 扫描器一起启动（决策 3：默认开）。现在可以用命令单独跑：

```bash
sonus-server watch --music <曲库> [--db <副本>] [--wait 2s] [--for 10m] [--json]
#  不加 --db：只报告，不扫描、不写任何东西（每个变动、它要扫哪个文件夹或者为什么忽略、每一批）
#  加 --db：每一批照 Go 的监视扫进这份副本（快速的指定文件夹扫描），检查和 scan 的一样
```

**实测（2026-12-01，开发机，冻结版 `navidrome.exe` 0.64.2-sonus.10）**：歌单难例曲库 `tools/scanner/craft-playlist-edges.mjs`，全是手写的字节：相对、绝对、缺失、不是音频、重复、两边有空白的行，CRLF，`#PLAYLIST`、`#EXTINF`、`#EXTALBUMARTURL`（本地的和 http 的），`file://` 加转义，UTF-8 BOM 加 NFD 的名字，UTF-16，大小写不同，大写的扩展名，没有 BOM 的 Windows-1252 字节（名字和指纹里的 U+FFFD），隐藏文件，名叫 `dir.m3u` 的文件夹，带注释和设置的 `.nsp`，Go 解析不了的和写不出规则的 `.nsp`，从嵌套文件夹往上两层。做法同 4.9、4.10 节（`verify-7b.mjs`）：

| 步骤 | Go 对 Rust | 扫描前对后（Rust / Go） |
|---|---|---|
| 第 1 步：测试曲库的源库指向这个曲库，完整扫描 | 0 | 185 / 185 |
| 第 2 步：从 Go 第 1 步的库，一个歌单关了同步、一个改了名字说明和公开（`prep-playlist-step2.mjs`）；`.m3u` 改了、缺的歌来了、新 `.nsp`（`limitPercent` 150）；完整扫描 | 0 | 34 / 34 |
| 同上，快速扫描 | 0 | 36 / 36 |
| 没有管理员（`prep-playlist-admin.mjs`）：完整扫描只写待导入的标记 | 0 | 163 / 163 |
| 接上一步，管理员回来，快速扫描：没有文件夹变，歌单全部导入，标记删掉 | 0 | 35 / 35 |

第 2 步里：关了同步的没动；没变的 `.nsp` 跳过（`updated_at` 没变）；改过名的保留用户的名字、说明和公开，只换了歌；`limitPercent` 截到 100。

监视：`sonus-server watch --db` 在第 2 步的曲库上看到一首新歌和一个改过的 `.m3u`，一批扫了 `Artists/B2`、`Nested/Deeper` 两个文件夹；从同一个源库让 Go 用 `navidrome scan --target` 扫同样两个文件夹，两份库逐表比 **0 处差异**。只报告的模式下：读文件没有事件；隐藏文件、`@eaDir` 里的、`.ndignore` 忽略的都忽略；删掉的文件夹落到还在的上层。

4.9 节重跑里那 37 处预期差异（`artwork_queue` 17 行 `pl`、`playlist` 20 格）正是 Phase 4 没做造成的；用 7d 的镜像在 NAS 上重跑（2026-12-02），它们都没有了（4.9 节）。

**自动测试**：`server/tests/scanner_write.rs`：第一个管理员名下导入 `.m3u`（自己的名字、相对和绝对路径、缺失的跳过、float32 的时长）和 `.nsp`（规则的 JSON、公开），封面排了队；再扫一次时 `.m3u` 重新导入，保留用户改的名字、说明和公开，只换歌，没变的 `.nsp` 跳过，关了同步的不动；没有管理员时只写标记，有了管理员后没变的曲库也全部导入；`AutoImportPlaylists` 关时什么都不做；两次导入（不同的随机 id）比对 0 处差异。`server/tests/scanner_watcher.rs`：每种路径要扫的文件夹或者忽略的理由（`.ndignore` 的三种情况，`IgnoreDotFolders` 关）；真实的监视：读文件没有事件、隐藏文件忽略、新文件夹被监视、一批两个文件夹、正在扫描时推迟一次；等待为 0 时不启动；`watch --db` 把一批扫进副本，拒绝不是副本的库。单元测试：Go 的忽略规则、成批和推迟、相对路径，`Scanner.WatcherWait` 的各种写法，`.nsp` 规则的写法。

**NAS 上的实测（决策 3：Unraid 上会不会漏事件）**：协调会话在主人同意后做，脚本是 `tools/scanner/nas-watch-measure.sh`（只用 ASCII，曲库路径从 `docker inspect` 读）。正式服务器的曲库是从池的路径挂进容器的（`/mnt/cache-a/<共享>/<文件夹>` → `/music`），不经过 shfs（`/mnt/user`）；Go 现在的监视就是这样看到新歌的。脚本量三件事：
1. 事实（只读）：inotify 的上限（`max_user_watches`、`max_user_instances`、`max_queued_events`）和现在用了多少 watch，曲库有多少文件夹，`Sonus` 容器的挂载，用户共享和池各是什么文件系统（「独占共享」时 `/mnt/user` 直接就是池）。
2. 在同一个共享里、曲库文件夹旁边建一个临时文件夹（不在曲库里面，正式服务器的监视看不到它；脚本退出时删掉），起两个只报告的监视容器（`--network none`、只读挂载，以一个没有进程在用的用户跑，默认 65534：inotify 的上限按用户算，正式服务器的监视不受影响）：一个经 `/mnt/user/<共享>/…`（shfs）看它，一个经 `/mnt/<池>/<共享>/…`（正式服务器的挂法）看它。然后分别经 shfs 和经池对这个文件夹做：新建、追加、改时间、改名、删除、新建文件夹再在里面写文件、复制一整个目录树进来、从外面移进一个目录树再在里面写文件、删一个目录树；可选：等待时主人从电脑经 SMB 拷一个文件进来（`SMB_WAIT=<秒>`）。报告每一项两个监视各自看到没有，每个监视的批次、重扫次数、错误。
3. 再起一个只报告的监视看整个真实曲库 20 秒（只读挂载，不扫描、不写；`max_user_watches` 不够宽裕时跳过）：watch 起不起得来，用了多久，起来后用了多少 watch。

协调会话的步骤：
1. 这个 PR 合并后，等 CI 出 `ghcr.io/creeperux/sonus-server:sha-<合并的提交>`（有 `watch` 命令）。
2. 主人同意后，用 7b 证据那次的办法把脚本经 ssh 送到 NAS（PowerShell 会加 BOM 和 CR，送之前去掉），以 `IMAGE=ghcr.io/creeperux/sonus-server:sha-<提交> bash -s` 运行；要测 SMB 时再加 `SMB_WAIT=120`，脚本提示后，主人从电脑往那个临时文件夹拷一个叫 `op11-smb.mp3` 的文件。脚本不碰正式容器、它的数据和数据库；临时文件夹和三个监视容器在脚本退出时删掉。
3. 结果在 NAS 的 `/tmp/sonus-watch-<时间>/report.txt`（原始日志在同一个文件夹），取回来写进这一节。

预期：经池看的监视（正式的挂法）两种写法都看得到：经 shfs 的写最后落在池的文件系统上，inotify 在那里触发。经 shfs 看的监视可能看不到直接写池的变动。如果经池看的监视也漏了，决策 3 要重新考虑（例如加定时扫描兜底，决策 2）。

**NAS 上的实测（2026-12-02 03:43 UTC，镜像 sha-155443f，主人同意；正式服务器不动，跑完清理）**：
- **事实**：
  - Unraid 7.4.1，内核 6.18.64-Unraid。
  - `max_user_watches` 524288，`max_user_instances` 128，`max_queued_events` 16384。
  - 测量前在用 2897 个 watch；音乐有 1371 个文件夹。
  - `findmnt` 对用户共享和池都报 btrfs：这个共享（`Document`）是 Unraid 的独占共享，`/mnt/user/Document` 不经过 shfs 的 FUSE 层。所以「经 shfs」那一组实际上也是直接对池操作。
- **两个监视都看到了全部 22 项改动**：
  - 一个经 `/mnt/user/Document/…`，一个经 `/mnt/cache-a/Document/…`。
  - 改动是 op01–op09，加上 op06b、op08b，每项经两种路径各做一次。
  - 每个监视 18 批、0 次重扫、0 个错误。
- **看整个音乐文件夹**：监视约 0.2 秒起来（含容器启动），之后在用的 watch 涨到 4271（离上限很远）。
- **结论**：这台 NAS 上，监视经用户共享路径、经池路径都不漏事件；这次没测 SMB。决策 3（默认开）不用改。
- **要重新测的情况**：哪天这个共享不再是独占共享（比如分到阵列盘上），`/mnt/user` 就会经过 shfs。

**不在 7d**：`ScanController` 和各个入口，监视在服务器里启动（7e）；`PlaylistsPath`（仍然拒绝，4.9 节）。

**7e 接上监视时要注意**（7d 的审查意见）：
- 监视触发的扫描在 Go 里经 `controller.ScanFolders`（`scanner/controller.go`）：只在等于完整扫描、或者从没扫过时标 `DBAnalyzePending`，有改动不标。7e 的 `ScanController` 照控制器的规则，不照命令行（`cmd/scan.go`）的。
- 事件通道现在不限长，`watch --db` 在同一个线程里扫完一批才接着收事件，扫得久时事件会堆起来。7e 用有界的通道，满了当作丢了事件（补一次整个曲库的快速扫描）。
- `.ndignore`：每个事件都把路径上的每个 `.ndignore` 重读一遍，经过符号链接的那一段也读。7e 每批缓存一次，不跟链接去读。

### 4.12 第 5 步（7e）：Rust 扫描器接管扫描控制和 Go 的每个扫描入口，开关默认关

7e 让服务器自己的扫描（不再是副本）由 Rust 做：实现阶段 6 的 `ScanController`（5.3 节），关掉 5.1 节里 Go 的每一个扫描入口。开关 `SONUS_SCANNER`，默认 `go`（一切照旧）；`rust` 才接管。只在服务器自己运行 Navidrome 时可用（设了 `SONUS_NAVIDROME_URL` 时拒绝启动：那时管不住它的扫描器）。切换（打开开关）是 7g 的事，要先问主人。

**打开以后**（`server/src/main.rs`、`config.rs`、`scanner/control.rs`、`scanner/live.rs`、`library/scanning.rs`、`gateway.rs`）：
1. Navidrome 的环境加上 `ND_SCANNER_ENABLED=false`、`ND_SCANNER_SCHEDULE=0`、`ND_SCANNER_SCANONSTARTUP=false`（环境变量盖过它的配置文件）：它的文件夹监视和定时扫描都只在 `Enabled` 时启动，所以都不启动。配置文件里写成 `ND_SCANNER_ENABLED` 这种环境变量名的键，Navidrome 会拿它盖过环境（`remapEnvVarKeysFromConfig`），打开开关时拒绝启动（和地址、端口那几个一样）。主人自己的 `Scanner.Enabled`、`ScanOnStartup`、`WatcherWait` 照旧由 Rust 这边读来用；这些扫描设置读不了时拒绝启动（用默认值扫会写出别的 PID，Navidrome 启动时又会为此全量扫描）。
2. Go 启动时有三种扫描不看 `Enabled`（`cmd/root.go::runInitialScan`）：迁移要求的完整扫描（`FullScanAfterMigration`）、PID 设置变了（完整扫描）、有扫描开始了没结束（`last_scan_started_at` 不是 Go 的零时刻，照常续扫；从没扫过的库的列默认值也算，和 Go 一样）。服务器**在启动 Navidrome 之前**先查这三种，有就由 Rust 先扫完（迁移标记照 Go 先删掉）。扫不了（音乐还没挂上、设置不接受、扫描失败、数据库还不存在或表结构不是这个服务器认识的）就记日志、退避重试（5 秒起翻倍，最多 5 分钟），**中断的扫描没了结之前绝不启动 Navidrome**（否则它会去扫）。这段时间网关已经在答，所有请求都是 503「正在启动」（Go 是边服务边续扫；这里续扫完才启动 Navidrome，中断的完整扫描续多久启动就卡多久）。出路：用 `SONUS_SCANNER=go` 启动一次（那次扫描或迁移交给 Navidrome），再切回来；第一次启动和 Navidrome 升级也是这样。
3. 扫描控制是 Rust 的（`RustScanController`）：`/sonus/v1/scan`、管理页的事件、Subsonic 的 `startScan`/`getScanStatus`、文件夹监视都用这一个。
4. Subsonic 的 `startScan`/`getScanStatus` 在这里回答，JSON、JSONP、XML 都是（别的方法 XML 交给 Navidrome；这两个不行，会启动 Go 的扫描器）。登录检查交给 Navidrome 的那两种也在这里答：用网页会话签的（`jwt`，这个 fork 的网页对开了两步验证的用户就这样调 `startScan`）照 Go 的 `validateCredentials` 核对（令牌、`u` 是它的主人、给 Subsonic 用的、没作废），不对是错误 40；可信代理用户头发来的按那个用户回答。照 Go：先登记播放器（`getPlayer`）；`startScan` 只给管理员（错误 50）；目标照 `ParseTargets` 解析（错误 0），媒体库要是这个用户能看的（错误 70）；只有唯一媒体库的根时是整库扫描；已经在扫描时回答正在进行的那次的状态（Go 在后台启动扫描，失败只记日志）。`scanStatus` 照 `responses.ScanStatus` 写：`lastScan` 总有（从没扫过是 Go 的零时刻），`error`、`scanType`、`elapsedTime`（纳秒）有值才写。
5. 网关拦下 Navidrome 自己 API 的扫描入口，403，不转给它（路径照最宽松的路由读：解百分号编码、不分大小写、去掉空段和 `.`、`..` 往回退）：`/api/library` 的写（新建、修改、删除媒体库都会触发扫描）、`/api/missing` 的删除（管理页有自己的删除缺失文件），`BaseURL` 下面的也算。读照旧。
6. 服务器起来以后，照 Go：`Scanner.Enabled` 开时，`ScanOnStartup`（默认开）一次快速扫描（Go 是两秒后；这里在第 9 条的 10 秒之后再两秒），文件夹监视（`WatcherWait` 不为 0，4.11 节）。设了 `Scanner.Schedule` 只警告（决策 2：不定时扫描）。
7. `SIGUSR1`（`docker kill -s USR1`，Navidrome 还是容器本身时它的「马上扫描」）：Rust 做一次快速扫描；Rust 的扫描控制还没起来（服务器正在启动）时丢掉，开关开着时绝不转给 Navidrome。**开关关着时行为也变了**：网关把它转给 Navidrome，Navidrome 做一次快速扫描（Navidrome 还是容器本身时就是这样）；7e 之前网关没接这个信号，收到就退出，容器重启。Navidrome 正在停或已经停了，信号就不转（不会发给一个可能已被重用的进程号）。
8. PID：Navidrome 拿到的 `ND_PID_TRACK`、`ND_PID_ALBUM` 是 Rust 解析出的那两个值（压过它的配置文件），两边算 ID 永远一致，Navidrome 启动时也看不到「PID 变了」；配置文件里写成环境变量名的 `ND_PID_TRACK`/`ND_PID_ALBUM` 和 `scanner.*` 一样拒绝。空的 PID 照 Go 读成默认值（`cmp.Or`），仍为空时扫描拒绝。Go 加载配置后只规整这两个扫描相关设置（`WatcherWait` 为负取默认、`PurgeMissing` 和 `PlaylistsPath` 不合法就拒绝，Rust 都已照做）。
9. Navidrome 的启动和它开始应答是同时的（`runInitialScan` 在另一个 goroutine 里读「有没有扫描在进行」），所以 Navidrome 应答后的 10 秒内不开始任何扫描：这期间要求的扫描答「暂不可用」，监视器的变动留到之后，启动时的快速扫描在这之后。

**扫描控制照 Go 的**（`scanner/controller.go`）：一次只一个扫描，第二个拒绝（`AlreadyRunning`）；`start` 在扫描开始后马上返回；扫描中的状态数遍历到的每个文件夹的文件和有文件的文件夹（`trackProgress`；Go 在判断文件夹变没变之前就报，所以快速扫描也数到整个曲库），类型是实际的（续一次中断的完整扫描时是完整的），空闲时是媒体库的汇总（`total_songs`、`total_folders`）、上次扫描的时间（`library.last_scan_at`）、类型（`LastScanType`）、用时（从 `LastScanStartTime` 到上次扫描的时间）、错误（`LastScanError`）；`phase` 填 `folders`/`missing`/`albums`/`playlists`/`finishing`；扫描失败时错误都记进 `LastScanError`，在扫描自己的步骤之前失败的（防线拒绝、媒体库文件夹不见了）也记；一次扫描结束时先发最后的状态和「曲库变了」，然后扫描控制才空出来（Go 也是发完最后的状态才放锁），每次扫描有自己的进度线程。`DBAnalyzePending` 照控制器的规则（`controller.ScanFolders`）：只在等于完整扫描（要求的，或续一次中断的完整扫描）或扫从没扫过的媒体库时标，有改动不标（那是命令行 `cmd/scan.go` 的规则，副本的扫描照旧用它）。Go 的控制器在完整扫描成功后在它自己的进程里马上 `ANALYZE`；这里做不了（在别的进程里 `ANALYZE`，Go 连接池里的统计要到重启才更新），留着标记给 Go 每半小时的检查（`scheduleDBAnalyzer`，`@every 30m`）。

**比 Go 多的防线**：
- 目标必须是干净的相对路径（`歌手/专辑`）。Go 的 `LIKE` 匹配（ASCII 不分大小写，`_`、`%` 是通配符）会扩到目标外面的文件夹时拒绝：选择性扫描会把它匹配到又没走到的文件夹标成缺失，`PurgeMissing` 时还会删掉那些歌（7c 审查里记的坑，4.10 节）。
- 监视的一批碰上刚开始的扫描时留到下次再试（Go 丢掉）；一批里有不能当目标的文件夹（`LIKE` 会扩出去、名字里有反斜杠）时改扫整个曲库；扫描线程 panic 也会让扫描控制空出来，下次照常。

**正式库的防线**（`scanner/live.rs`，只有服务器进程用；命令行的 `scan` 仍然只认 `scan-copy` 做的副本）：表结构、只有一个媒体库、`write::check_before_scan` 拒绝的设置（Go 不接受的 `PurgeMissing`、`PlaylistsPath`、时区）、媒体库文件夹要在、SQLite 的临时文件夹不能在音乐里、播放库的文件夹（`SONUS_RENDITIONS_DIR`，默认 `<数据目录>/sonus-renditions`）不能在音乐里（会被扫到的地方：隐藏文件夹、`.ndignore` 整个挡住的不算；同一个文件夹挂载两次、其中一处在音乐里时看不出来；不然几千个 FLAC、Opus 会当成新歌收进来。播放库自己也不在那里启动，用 Go 扫描时一样）、DFF（数据目录里 `resources/mime_types.yaml` 有 `.dff` 才读；库里有 DFF 而 Go 不读时拒绝，否则会被标缺失）。连接对别的写者（Go 的封面 worker、用户的收藏）等 30 秒。写入：Phase 1 每个文件夹一个事务（决策 6d），但 GC 的 11 步是一个事务、`PurgeMissing` 的删除也是一个事务，和 Go 一样；大库上它们可能比 Navidrome 连接的 15 秒忙等待还久，那时 Navidrome 的写入（收藏、播放数、封面 worker）会失败「database is locked」（Go 自己的扫描对它们也是这样）。切换前的 NAS 演练（7g，4.13 节）要量。2026-12-01 在 NAS 上用正式曲库的副本扫时，完整扫描约 10 秒，其中收尾（GC、统计）一共 43–56 毫秒。
- 垃圾回收删掉的艺人，在正式库上连同他们上传的图片一起删（`maintenance::remove_artist_image`，阶段 6 删缺失文件用的那个：只删 `artwork/artist` 里的普通文件名，不跟链接）；副本的扫描照旧只列出来。
- 文件夹哈希的豁免（「读不了的新文件、Go 上次扫这个文件夹也没收它」只算提醒）：第一次 Rust 扫描之前库里的哈希全是 Go 写的；从那以后不再是（之后 Go 再扫也只重写它读过的文件夹的哈希）。记在新表 `sonus_scan_state.rust_wrote_hashes`（新增的 `sonus_*` 表，Go 看不到，5.4 节）。

**7d 审查意见一并做了**：监视的事件队列有界（4096 个），满了当作丢了事件（补一次整个曲库的快速扫描、重新监视）；`.ndignore` 每批只读一次，不经过链接读（链接本身、经过链接的文件夹里的都当作没有）；`read_capped` 打开后核对是不是检查过的那个文件（设备号和 inode），加 `O_NOCTTY`，确认是普通文件后去掉 `O_NONBLOCK`（FUSE 在打开时就看到这个标志）。

**Go 的每一个扫描入口**（5.1 节的表）：

| 入口 | 打开 Rust 扫描器以后 | 测试 |
|---|---|---|
| 定时扫描、文件夹监视（`cmd/root.go`） | `ND_SCANNER_ENABLED=false`、`ND_SCANNER_SCHEDULE=0`，都不启动 | 配置的单元测试；`verify-7e.mjs`：Go 日志有 `Automatic Scanning is DISABLED`，没有任何扫描的日志 |
| 启动扫描（`runInitialScan`） | `ND_SCANNER_SCANONSTARTUP=false`；不看 `Enabled` 的三种由 Rust 在 Go 启动前扫完 | `scanner_control.rs`（三种条件）；`verify-7e.mjs`（迁移标记：Rust 先扫完整、标记删掉，Go 没扫） |
| `SIGUSR1` | 发给容器（网关）的变成 Rust 的快速扫描；直接发给 Navidrome 进程的代码挡不住，写进 `SECURITY.md` | — |
| 新建、修改、删除媒体库（`/api/library`） | 网关 403 | `library.rs`；`verify-7e.mjs` |
| Subsonic `startScan` | Rust 回答（网页会话的 `jwt`、可信代理的用户也是），扫描是 Rust 的 | `library.rs`（各种格式、错误、`jwt`、代理用户、不到 Go）；`verify-7e.mjs` |
| 缺失文件的删除（`/api/missing`） | 网关 403（管理页的删除是 Rust 的） | `library.rs`；`verify-7e.mjs` |
| `navidrome scan` 命令行 | 代码挡不住：写进 `SECURITY.md`，打开开关后不要在容器里运行 | — |
| 外部信息（`UpdateExternalInfo`） | 不是扫描，照旧 | — |

**实测（2026-12-02，开发机，冻结版 `navidrome.exe` 0.64.2-sonus.10）**：`tools/scanner/verify-7e.mjs` 用 `cargo run` 起 Rust 服务器（`SONUS_SCANNER=rust`），让它在黄金库的副本上运行冻结版 Navidrome，音乐复制到自己的文件夹，启动前在库里设 `FullScanAfterMigration=1`。15 项全部通过：启动前 Rust 先做了迁移要求的完整扫描，标记删掉；Navidrome 的日志说它的自动扫描关了；`getScanStatus`（JSON、XML）和 `startScan` 都是 Rust 回答的，`startScan` 要的那次扫描是 Rust 做的；`/api/library` 的 POST、PUT 和 `/api/missing` 的 DELETE 都是 403；放进音乐文件夹的新文件由 Rust 的监视扫进来（快速的选择性扫描）；整个过程里 Navidrome 的日志（info 级）没有任何扫描的痕迹。

**和真 Go 逐字节对比（2026-12-02，x64 开发机，冻结版 0.64.2-sonus.12）**：`tools/scanner/compare-7e-scan.mjs` 在两份新的黄金库副本上各起一次 Rust 服务器，一次 `SONUS_SCANNER=go`（Navidrome 回答、扫描），一次 `rust`，比较空闲时的 `getScanStatus`（JSON、XML，逐字节），以及一组依次等完的 `startScan`：`fullScan` 为 `on`、`t`、`TRUE`，`target` 为 `1:<库内绝对路径>`、`x`、`2:x`、`1:`，非管理员；每个比错误码和文字（或已开始）、留下的 `LastScanType` 和 `LastScanError`。**18 项全部一致**。同一天 `verify-7e.mjs` 16/16。保真审查的应修 1–4、小问题 6–8 都已照 Go 改（根目标规则只在 `startScan`；`fullScan` 照 `req.BoolOr`；空闲 `elapsedTime` 是带符号纳秒；库内绝对路径先转相对；启动前已扫过就不再做 `ScanOnStartup`；先发「曲库变了」再发最后状态；`jwt` 和代理用户的扫描读表单、代理要 `v`/`c`、按请求里的名字登记播放器、`jwt` 失败计入登录限流）。

**第二轮保真审查之后（2026-12-21，ARM64 开发机，合并 main 6da1946 之后）**：管理接口的根目标规则加上 Go 的条件，库里只有一个媒体库时根才是整库扫描（`len(allLibs) == 1`；两个媒体库时，第二个库的根是它自己的选择性扫描，不再变成扫全部）；开关打开时 Go 读不了的查询串或表单回 `ParseForm` 自己的错误原文（`invalid URL escape "%zz"`、分号、参数个数上限、`http: request body too large`），表单的先于查询串的，格式照 `URL.Query()` 宽松读出的 `f`；`Params::parse` 也照 Go 1.27 拒绝超过 10000 个参数。`compare-7e-scan.mjs` 加了一项：目录监视器看到库根目录下的改动（两边都把 `Scanner.WatcherWait` 设为 1s），Go 交给 `ScanFolders`，是选择性扫描；根目标规则还在扫描控制里时 Rust 这里会是 `quick`。脚本现在把一致项的值也打出来，Go 的监视器没扫就算失败。**19 项全部一致**（监视器那项两边都扫了，`quick-selective`）。

**自动测试**：`server/tests/scanner_control.rs`：一次扫描和它的状态（扫描中、空闲、类型、选择性、`lastScan`），`DBAnalyzePending` 的控制器规则（从没扫过的库标、有改动的快速扫描不标、完整扫描标），扫描控制把空目标当 `"."`（选择性扫描，和 `ScanFolders` 一样）、库内绝对路径转成相对；第二个扫描被拒、别的媒体库、不干净的目标、Go 的 `LIKE` 会扩出去的目标（拒绝，什么都没标缺失）；垃圾回收删掉被清掉的艺人的图片；Go 启动时会扫的三种条件（PID 不分大小写比）；表结构不对拒绝；DFF 要 Go 认才读；监视扫进新文件（快速的选择性扫描）；空闲时的 `elapsedTime`（带符号纳秒：毫秒以下的位数保留，开始晚于最后扫描时间是负的，从没扫过或没有开始时间是 0）。`server/tests/library.rs`：开关打开时 `getScanStatus`（JSON、XML）、`startScan`（只给管理员、媒体库权限、目标解析、唯一媒体库的根是整库扫描（`startScan` 和管理接口都照 Go；库里不止一个媒体库时，根还是那个库自己的选择性扫描，`admin.rs`）、`fullScan` 照 `BoolOr`、Rust 的拒绝、正在扫描时的状态；`jwt` 和代理用户的表单、代理要 `v`/`c`、播放器 cookie 照请求里的名字；Go 读不了的查询串或表单回 Go 自己的错误原文，表单的错误先于查询串的，格式照 Go 宽松读出的 `f`）都在这里回答，Navidrome 什么都没收到；`/api/library`、`/api/missing` 的写 403、读照旧给 Navidrome；开关关着时这些都还是 Navidrome 的。单元测试：`scanStatus` 的 JSON、JSONP、XML 写法（照 Go 的快照），`req.BoolOr`，`url.ParseQuery` 的错误原文（`strconv.Quote`、分号优先、10000 个参数的上限）和它宽松读出的参数，`libraryRelativePath`，干净的目标，`LIKE` 扩出去的判断，DFF 覆盖文件，配置开关（三个环境变量、主人自己的设置、`SONUS_NAVIDROME_URL` 时拒绝）。

**和 Go 还不一样的地方**（独立审查列的，没改）：
- Go 的维护任务（封面 worker 的 `PauseWhile(IsScanning)`、封面 prune/recheck、`ANALYZE` 的 `LockForMaintenance`）看不见 Rust 的扫描，会在 Rust 扫描时照跑（5.2 节）。它们等锁 15 秒，而 GC 和 `PurgeMissing` 的删除各是一个长事务（见上），切换前要在 NAS 上压一下。
- Navidrome 旧网页收不到 Rust 扫描的事件（扫描状态、扫完刷新）；新的管理页收得到（`/sonus/v1/events`）。
- 空闲时的用时不会是负数（Go 在扫描失败后可能是）。

**还要注意**：
- 打开开关后第一次完整扫描（启动时的三种条件之一，或者有人要的完整扫描）会像 Go 自己的完整重扫一样重写一些行（4.9 节：Go 自己重扫正式库也差 3593 处，35 张专辑换了 ID）。切换（7g）要先在正式库副本上做零变化运行（4.5 节）。
- 7f（表结构移交）合并前要单独问主人；7e 不动 Navidrome 的表结构，只加了 `sonus_scan_state`。

### 4.13 第 6 步（7g）：切换前的演练、切换、退回

**切换本身会做什么**：把 `SONUS_SCANNER` 设成 `rust` 再重建容器。没有迁移要求、PID 没变、没有中断的扫描时，服务器只做一次**快速扫描**，之后由文件夹监视收新歌。快速扫描只读变了的文件夹，所以切换不会触发 4.9 节那种大面积改写；那是第一次**完整扫描**的事（管理页或 `startScan` 有人要时），Go 的完整扫描也一样会改。两件事分开决定。

**演练**：`tools/scanner/nas-7g-rehearsal.sh`，在服务器所在的主机上用 root 跑，先问主人。正式容器不停、不改；它的数据库只用 SQLite 的在线备份读一次，其余都在副本上，音乐只读挂载，容器没有外网，工作文件夹（0700）最后删掉。

    IMAGE=ghcr.io/creeperux/sonus-server:sha-<提交> bash nas-7g-rehearsal.sh

它检查：
- **扫描**：Go 和 Rust 各做一次快速、一次完整扫描，互相比、各自前后比；第二次快速扫描之后数据库和第一次之后一样。
- **主人的数据**：快速和完整扫描前后，用户、歌单（名字、主人、规则、里面的歌和顺序）、播放队列、书签、播放记录、每首歌的收藏评分和次数、每首歌的 id 和 rowid 都不变；快速扫描、第一次运行、退回之后，专辑和歌手的收藏评分也不变；数据库和全文索引的结构完好（索引内容对不对由上一条的比对验证）。
- **专辑**：哪些专辑换了 id、歌去了哪张；专辑上的收藏和评分有没有跟着走。同一个人在新 id 上已经有记录时，`ReassignAnnotation` 用的是 `update or ignore`，旧专辑的那条不会合并，随后被垃圾回收删掉，所以旧专辑的收藏可能丢（Go 一样）。`album-marks-full.tsv` 按名字列出每一条。
- **整个服务器**：开关打开时能启动、做启动扫描、监视音乐文件夹，它的 Navidrome 不扫描；完整扫描的同时不停地收藏、取消、记播放（以可信代理的用户发出，由 Navidrome 自己写），另一个连接不停地抢写锁：都不能失败，最长等待要远小于 Navidrome 的 15 秒；开关关回去能启动、能扫描，数据不变。

退出码 0 是全部通过，1 是有检查没过，2 是没法跑（列出原因；比如播放库的文件夹在音乐里、容器用了配置文件或启动参数）。报告里有专辑名，不要放进公开仓库。CI 每次改到服务器时都会在一个小曲库上把这个脚本从头跑一遍（`server/ci/rehearsal.sh`）。

**实测（2026-12-22，NAS，正式曲库的副本，镜像 `sha-556357c`，一分半钟）**：2424 首、877 张专辑、17 个歌单、667 条收藏和播放记录。
- **快速扫描**（切换时只做这个）：约 0.4 秒；Go 和 Rust 0 处不同，前后 0 处变化。3 个没有音乐的文件夹每次都会先加进来再被回收，Go 也一样；脚本原来要求第二次「没有改动」，把这个报成了失败，已改成比较数据库。
- **完整扫描**：Go 12 秒，Rust 12–22 秒（容器的 CPU 优先级是低的）。Go 和 Rust 差 8 处，都在 4 位艺人的排序名和它的索引上：标签里的排序名各文件夹不同，Go 取最后处理完的那个（4.8 节）；其中 3 位 Rust 写的和正式库里现有的一样，Go 这次写的反而不同。
- **完整扫描改什么**：35 张专辑消失，没有新专辑，73 首歌换到同名的另一张专辑里。它们是同一张专辑因为早先的标签规则分成了两份，完整扫描把两份合成一份。这个库里专辑没有收藏也没有评分，所以没有东西会丢；歌的 id、收藏、评分、播放次数、歌单都不变。播放库和 R2 也不用重做：转换文件只认歌的 id 和文件本身。演练时发现、之后修好的：歌换了专辑时，播放库以前不更新响度表里的 `album_id`，也不重算两张专辑的响度，合并后的专辑会一直用只含一部分歌的响度；现在核对曲库时（最多 15 分钟后）按专辑现在的歌重算。
- **整个服务器**：开关打开后启动、快速扫描、监视都正常，Navidrome 不扫描。完整扫描期间 213 次收藏和播放全部成功，最慢 2.7 秒；另一个连接抢到写锁 394 次，最长等 1.5 秒（上限 15 秒）。开关关回去，Go 照常扫描，数据不变。

**已切换（2026-12-22 00:11 UTC，主人同意后）**：正式服务器换上 `sha-556357c` 并打开开关，3 秒起来，第一次快速扫描没有改动任何歌，歌曲、专辑、艺人、歌单、播放次数都和切换前一样。

**已做完整扫描（2026-12-22 00:49 UTC，主人要求）**：先换上带专辑响度修复的 `sha-88eea69`，再在 `property` 里写 `FullScanAfterMigration=1` 并重启容器，由 Rust 在 Navidrome 启动前扫完（不用管理员登录），连重启一共 12 秒。结果和演练一样：同样的 35 张专辑合并（877 → 842），73 首歌换到同名的专辑；用户、歌单、播放次数、每首歌的收藏评分和 id 都不变，数据库和全文索引的结构完好。播放库随后重算了 70 张专辑的响度，7376 个转换文件都没有动。

**切换步骤**（主人同意后）：
1. 演练用的镜像就是正式要用的镜像；演练通过，主人看过报告。
2. 冷备（4.6 节）。
3. 容器模板加 `SONUS_SCANNER=rust`，重建容器。
4. 日志里应有 `the folder watcher started` 和 `scan finished`（`scan_type=quick`），没有 `scan failed`；歌曲、专辑、歌单、收藏的数量和切换前一样；放一首新歌进去，几秒后能看到。
5. 之后不要在容器里跑 `navidrome scan`（5.1 节）。

**退回**：把 `SONUS_SCANNER` 改回 `go`（或删掉）再重建。不用换回备份，切换以后的收藏和播放记录都还在（演练的第 7 部分验证的就是这个）；只有数据真的坏了才换回冷备。

## 5. 切换、阶段 6 对接与表结构移交方案（仅方案设计，不执行）

### 5.1 关掉 Go 的每一个扫描入口

`ND_SCANNER_ENABLED=false` 只关掉了一部分。冻结版 Go 在下面这些地方仍会扫描或写扫描相关的表，每一个都要堵上或写明怎么处理，并在测试里证明：

| 入口 | 看不看 `Scanner.Enabled` | 处理办法 |
|---|---|---|
| 定时扫描 `schedulePeriodicScan`、文件夹监视 `startScanWatcher`（`cmd/root.go`） | 看（`Enabled=false` 时两者都不启动） | `ND_SCANNER_ENABLED=false`；再加 `ND_SCANNER_SCHEDULE=0` 双保险。监视由 Rust 接管（第 7 节决定 3） |
| 启动扫描 `runInitialScan`（`cmd/root.go`） | **只看一部分**：`Enabled && ScanOnStartup` 那一条看；`full_scan_in_progress=1`、`property.FullScanAfterMigration=1`、`PIDTrack`/`PIDAlbum` 与配置不一致这三条**不看**，照样全量扫描 | Rust 扫描器必须：扫描开始时像 Go 一样置 `full_scan_in_progress`，结束（含失败）后清零；每次扫描结束写 `PIDTrack`/`PIDAlbum`（和 Go 配置同值）；不留 `FullScanAfterMigration=1`。另外网关启动 Go 前检查这三条，有任何一条成立就先由 Rust 扫完再启动 Go，或者拒绝启动并报错 |
| `SIGUSR1`（`cmd/signaller_unix.go`） | 不看 | 网关从不向 Go 发这个信号；写进 `SECURITY.md`，容器里别的进程也不应发 |
| 新建、修改、删除媒体库（`core/library.go::triggerScan`，经原生 `/api/library`） | 不看 | 网关拦下 `/api/library` 的写操作（单库，决定 4），或者在阶段 6 退役 `/api` 后自然消失 |
| 直接打到 Go 的 `/rest/startScan`（`server/subsonic/library_scanning.go`） | 不看 | 网关接管 `startScan`/`getScanStatus`，不再透传给 Go；阶段 6 的 `GoScanController` 在 Rust 扫描器开启时换成 Rust 的实现 |
| 原生 API 的「缺失文件」删除和重新映射（`/api/missing`，`core/maintenance.go`） | 不看 | 它会删 `media_file`、跑 GC、刷新专辑和艺人统计。开启 Rust 扫描器时网关拦下，由 Rust 提供同样的功能（阶段 6 的缺失文件页） |
| `navidrome scan` 命令行（`cmd/scan.go`） | 不看 | 只有有人在容器里手动运行才会发生；写进运维说明：开启 Rust 扫描器后不要用 |
| 外部信息（`UpdateExternalInfo`，`persistence/artist_repository.go`、`album_repository.go`） | 不相关 | 这不是扫描，Go 一直会写 `artist`/`album` 的外部信息列；所以 Rust 写 `artist` 时**只写 Go 扫描器写的那几列**（1.3 节），扫描表谈不上「独占」 |

**7e 已做（2026-12-02）**：每一个入口打开 Rust 扫描器（`SONUS_SCANNER=rust`）后怎么处理、用什么测试证明，见 4.12 节的表。

### 5.2 共存期：两个进程写同一个库

在 Go 退役（阶段 8）之前，Rust 网关与冻结版 Navidrome 仍共存于同一容器并共享 `navidrome.db`（WAL 模式）：

- **写的值和 Go 一样**（第 0 节原则，ID 方案 A1）：Rust 写进 Go 表里的每一列，都和冻结版 Go 扫同一批文件时写的一样；改进等 Go 退役后再做。
- **Go 的维护任务看不见 Rust 在扫描**：Go 的封面 worker 暂停、封面 prune/recheck、ANALYZE 都靠进程内的 `IsScanning()` / `LockForMaintenance()` 避开扫描（1.1 节）；Rust 扫描时这些判断都是「没在扫」，任务照跑。处理：
  - Rust 的写入一律短事务（`server/src/db.rs`：`BEGIN IMMEDIATE`、`_busy_timeout`），和 Go 的封面 worker 抢锁时双方都能等到，不会失败；
  - 封面 prune/recheck 会删「找不到对应实体」的封面状态，扫描中途专辑可能暂时不存在：Rust 在一个事务里写完一张专辑和它的曲目，不留中间态，并在 7c 步用测试证明 prune 和 Rust 扫描并发时不会误删；
  - ANALYZE：Rust 不自己跑，写 `property.DBAnalyzePending = '1'`，由 Go 在它自己的进程里做（1.1 节）。
- **共享表的写入**：
  - `artwork_queue` / `item_artwork`：Go 的封面 worker 仍负责拉取和落盘封面，Rust 只按和 Go 完全一样的 SQL 入队和失效；
  - `annotation` / `playlist` / `playlist_tracks`：用户的收藏、评分、播放和手动歌单经 `server/src/library/writes.rs` 或 Go 写；扫描器只在 Phase 3 刷新专辑和艺人的聚合播放数、Phase 4 更新 `sync = 1` 的文件歌单，全部短事务，绝不在事务内做磁盘 IO 或读标签。
- **增量扫描不动没变的文件**：没变的文件不改 `media_file` 的任何列（包括 `updated_at`、`probe_data`）。
- **`birth_time`、`created_at` 首次插入后不再改**：Go 的 `selectUpdateColumns` 在 UPDATE 时去掉这两列，`album.created_at` 也只在专辑第一次存进库时写。文件被替换（临时文件加改名，出生时间变新）后重新导入时，Rust 也必须保留库里的旧值，否则「最近添加」的顺序会变。
- **垃圾回收照 Go 的三个条件**（1.2 节收尾第 1 步）：在已有的库上，「有 `media_file` 行指向它」要把缺失的曲目也算上。第 1 步的全新扫描里这一条恒成立，`walk.rs::purge_empty_folders` 已留好参数，第 2 步传入。

### 5.3 扫描控制接口：实现阶段 6 的 `ScanController`

阶段 7 **不定义自己的接口**，直接实现阶段 6 在 `server/src/scan.rs` 定的 `ScanController`。最终形状如下（阶段 6 的 `docs/sonus-admin.md` §4.1 写的是同一份，已在 main 上；字段类型和 `derive` 以那份为准）：

```rust
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;
#[serde(rename_all = "camelCase")] pub enum ScanKind { Quick, Full }
/// One library folder (Navidrome's model.ScanTarget; Subsonic startScan `target=<libraryId>:<folderPath>`, "" = whole library).
pub struct ScanTarget { pub library_id: i64, pub folder_path: String }

/// One scan request; `targets` empty = every library.
pub struct ScanRequest {
    pub kind: ScanKind,
    pub targets: Vec<ScanTarget>,
    /// Who asked: the signed-in caller's user name (an admin: Subsonic startScan is admin-only), None for the server
    /// itself (the folder watcher, a schedule). The caller checks that user's access to each target's library
    /// before `start`; GoScanController passes the name to Go as the user, and Go checks again.
    pub requested_by: Option<String>,
}

pub struct ScanStatus {
    scanning, count, folder_count, last_scan: Option<String>,
    scan_type: Option<ScanKind>,
    /// The current or last scan covered chosen folders only (Go's "quick-selective" / "full-selective").
    selective: bool,
    elapsed_ms, phase: Option<String>, warnings: u64, error: Option<String>,
}

pub enum ScanError {
    AlreadyRunning,          // 409
    Unavailable(String),     // 503
    Internal(String),        // 500
    /// A target that does not parse (400; Subsonic error 0 "Invalid target parameter").
    InvalidTarget(String),
    /// No such library, or not the caller's (404; Subsonic error 70 "Library with ID n not found").
    UnknownLibrary(i64),
}

pub enum ScanEvent {
    Status(ScanStatus),
    /// After a scan that added, changed or removed songs; the admin page refreshes its stats.
    LibraryChanged { library_ids: Vec<i64> },
}
pub trait ScanController: Send + Sync {
    fn status(&self) -> BoxFuture<'_, Result<ScanStatus, ScanError>>;
    /// Starts a scan and returns at once (does not wait for the scan), as Subsonic startScan does.
    fn start(&self, request: ScanRequest) -> BoxFuture<'_, Result<ScanStatus, ScanError>>;
    fn subscribe(&self) -> broadcast::Receiver<ScanEvent>;
}
```

- 阶段 6 先给它一个「转给 Go」的实现（`GoScanController`）；阶段 7 的 Rust 扫描器提供另一个实现，网关按阶段 7 的开关注入其中一个。Subsonic 的 `startScan`/`getScanStatus`、`/sonus/v1/scan` 和 SSE 都用同一个实例。
- **解析 `target`**：Subsonic 适配层解析 `target` 的方式和 Go 的 `model.ParseTargets`（`navidrome/model/scanner.go`）完全一样：每一项先去掉首尾空白，空项跳过；在第一个冒号处切开；媒体库 ID 必须能解析成整数且大于 0。只有一个媒体库时，单个路径为空的目标等于「扫描全部」（和 `server/subsonic/library_scanning.go` 一样）。解析失败是 `ScanError::InvalidTarget`；没有这个媒体库、或者调用者无权访问它，是 `ScanError::UnknownLibrary`。
- **给客户端的 `scanType`**：Subsonic `getScanStatus` 里的 `scanType` 是 Go 的字符串：`quick` / `full`，`selective` 为真时再加 `-selective`（`quick-selective`、`full-selective`）。
- **耗时**：`elapsedTime` 的单位是纳秒（Go 发送的是 `int64(time.Duration)`），所以适配层要把 `elapsed_ms` 换算过去。
- **谁发起的扫描**：`requested_by` 是登录调用者的用户名（Subsonic `startScan` 只允许管理员），服务器自己发起（文件夹监视、定时扫描）时为 `None`。调用方在 `start` 之前检查这个用户对每个目标媒体库的访问权；`GoScanController` 把用户名作为用户传给 Go，Go 再检查一次。Rust 实现照同样的规则检查。
- Rust 实现的要点：
  - 已经在扫描时 `start` 返回 `ScanError::AlreadyRunning`（和 Go 的 `ErrAlreadyScanning` 一样，不排队、不等待）；
  - `targets` 的语义和 Go 的 `ScanFolders` 一样：只扫这些子树，只在这些子树里标缺失，`ScanStatus.selective` 为真；
  - `phase` 填 `"folders"` / `"missing"` / `"albums"` / `"playlists"` 等，`warnings` 填本次读失败或跳过的文件数；
  - 有歌曲增加、变化或删除时，扫描结束发 `ScanEvent::LibraryChanged`。

### 5.4 表结构管理权从 goose（`20260922230428`）移交给 Rust

遵守路线图原则 3，分两段完成：

1. **阶段 7 过渡期（Go 仍在运行）**：
   - `navidrome.db` 中属于 Navidrome 的表结构**严格冻结在 goose `20260922230428`**，不动既有表 DDL（满足 `server/src/db.rs::SCHEMA_VERSION` 强校验与 Go 自身 ORM 期望）。
   - 阶段 7 若需额外持久化扫描器自有数据（例如坏文件清单 `sonus_scan_issue`、快速增量缓存 `sonus_scan_folder_state`），**仅新增 `sonus_*` 独立表**（与现有的 `sonus_connect_session` 做法完全一致），Go 完全不可见、零风险。
2. **移交的实现（7f，`server/src/schema`）**：代码写好、测过，阶段 8 去掉 Go 时才启用。

**基线**：`baseline.sql` 是冻结版 Go 第一次启动建出来的全部表、索引、触发器（129 条语句，按 `sqlite_master` 逐字导出；SQLite 自己建的和全文索引的影子表不算），`history.sql` 是 goose 的 132 行迁移记录。Go 每次建出来的结构一字不差，所以比对可以严格到每条语句（只忽略空白、大小写和名字的引号）。基线就是版本 1，永不修改；测试用的库也从它建。

**现在就生效的，只有两样，都不改库里的内容**（异常退出后留下的 `-wal`，会像平常打开库时那样并回去）：
- **更新的服务器改过的库拒绝打开**：**启动 Navidrome 之前**先看一眼 `sonus_server_schema` 里 `library` 这一行（`db::check_schema` 也看，以后还会拒绝没迁移完的旧版本）。没有（归 Navidrome）或是 1（接管了但还没改过）照常；更大就拒绝启动，说明要换回新服务器，或停服、删掉 `-wal` 和 `-shm`、再换回改之前的备份（不删的话，新服务器留下的 `-wal` 会盖到备份上）。库被别的程序锁住也拒绝：可能是新服务器正在改它。阶段 8 改过结构之后，旧镜像（还带 Go 的）不会误开那个库：goose 的版本没变，光看它分不出来。
- **`sonus-server schema-check [--db <文件>]`**：只读，服务器开着也能跑。比对结构和基线，列出每处不同，说明现在归谁管。退出码 0 一样、1 有不同、2 读不了。CI 每次都用它检查镜像里的 Navidrome 真正建出来的库。

**阶段 8 才启用的**（现在没有任何地方调用）：
- **接管现有的库**（`take_over`）：goose 在 `20260922230428`、只有一个媒体库、结构和基线逐条一致，才写一行 `library = 1`，别的什么都不动；有任何不同就列出来并拒绝，什么都不写。停在版本 1 时，带 Go 的服务器仍然能打开它，所以接管本身可以退回。`goose_db_version` 留着只读。
- **全新建库**（`create`）：给从没装过 Navidrome 的人。结构、goose 记录和 Go 迁移留下的初始数据（一个媒体库、四种默认转码、「要完整扫描」标记）都和 Go 建的一样；密钥和第一次启动的标记由调用的一方写。全部在一个事务里，要么完整，要么没有；只在没有库（或上次没建成留下的空文件）时建，已有的库绝不动。
- **以后的结构变化**（`migrate_file`）：一条条编号的迁移，从 2 开始，发布后不改。从备份到改完一直独占数据库，有别的程序开着就不动手。先确认 goose 的记录和结构正是当前版本该有的样子（接管后可能又用带 Go 的服务器跑过），再在库旁边做备份（`navidrome.db.before-structure-<版本>-<时间>`，权限和主人照原库，读回来检查过才用这个名字；什么都没改成就删掉，同一版本最多留最近 3 份，免得反复重启把硬盘写满）。每条迁移和它的版本号在同一个事务里，提交前检查：外键指向的表都在，没有新的指向空处的行；`media_file`、`album`、`artist` 的 rowid 没变、全文索引的触发器都在、每行都在索引里（索引只认 rowid，重建表时弄错，SQLite 自己的检查发现不了；索引里的词对不对不查，所以改这三张表的文字时触发器必须在）；结构和同一条迁移在空库上做出来的一样。任何一项不对，整条不算，停在前一个版本。

**和原来设计不同的一处**：不另建 `sonus_schema_version`，用服务器自己各部分早就在用的 `sonus_server_schema (part, version)`，加一行 `library`，版本只记在一个地方。

**和真 Go 对照**（`server/tests/schema.rs`，设了 `SONUS_TEST_NAVIDROME` 才跑；2026-12-22，冻结版 0.64.2-sonus.10，`db/` 和正式服务器的 .12 相同）：Rust 建的空库和 Go 建的结构逐字相同，每张表的行数和内容也一样（随机 id、时间、`ANALYZE` 的记录除外）；Go 打开 Rust 建的库、接管过的库，都没有要跑的迁移，能扫描、能搜索，扫完结构不变。对照时抓到一处遗漏并改好：媒体库的 `default_new_users` 要是 1，否则以后新建的用户看不到音乐。

---

## 6. 哪里能比 Navidrome 做得更好

以下每项均以冻结版 Navidrome 为基准，明确列出**好处、代价、风险、对主人已有数据的影响，以及过渡期（Go 退役前）能否直接放进现有表结构**。

### 6.1 收录 DFF（DSDIFF）（主人已定）

- **好处**：线上 45 个（8.8 GB）高品质 DSDIFF 音频正式进曲库并可播放（0.8.0 播放库已支持 DSD→24bit FLAC 转码）。
- **代价**：自写纯 Rust DSDIFF 容器解析器（~250 行）+ `server/src/library/entities.rs` 补 1 行 `"dff" => "audio/x-dff"`。
- **风险**：少数非标工具生成的 DFF 可能无 `ID3 ` 块，此时自动回退 `DIIN` 或文件名作为标题，不会失败。
- **怎么进库**：主人 2026-11-30 定了现在就在冻结版 Go 的 `mime_types.yaml` 里加 `.dff` 由 Go 读（第 7 节决定 7），先在试用容器上做。做法、核对和回滚见 6.1.1。
- **对已有数据影响**：新增 45 首，已有 2379 首的行不变。例外是 Go 的移动检测：一个新的 DFF 和某个缺失行 PID 相同，又满足内容哈希相同、双方各只有一个、或去掉扩展名后文件名相同三者之一时，它继承那一行的 ID、入库时间和收藏播放（6.1.1）。DFF 加入的已有专辑会重算专辑响度。
- **过渡期可行性**：**过渡期即可落地**（完全放得进现有 `media_file` 表；只需补齐 `entities.rs` 的 MIME 映射，防止 Rust 网关把 DFF 请求回退给不认识 `.dff` 的 Navidrome）。

### 6.1.1 冻结版 Go 收 DFF 的做法（决定 7）

下面「实测」都是 2026-11-30 在本机用冻结版 `navidrome.exe`（0.64.2-sonus.10）对一个小曲库（FLAC、DSF、三种放法的 DFF、一个 m3u 歌单）做的，脚本在会话草稿目录 `overlay-meas/`；容器是 Linux，读的是同一段 Go 代码。

**Go 怎么读覆盖文件**

- `conf/mime/mime_types.go` 在配置加载完的钩子里（`conf.AddHook`）打开 `resources.FS()` 里的 `mime_types.yaml`，**只在进程启动时读一次**：放好文件后必须重启 Navidrome（也就是重启容器）。
- `resources.FS()`（`resources/embed.go`）是 `merge.FS`：先找 `<DataFolder>/resources/mime_types.yaml`（容器里是 `/data/resources/mime_types.yaml`，`ND_DATAFOLDER=/data`），有就用它，没有才用编进程序的那份。
- **整份替换，不是逐条合并**（`utils/merge/merge_fs.go` 的 `Open`：覆盖层里有同名文件就直接用它）。随后对文件里每一条 `types` 调 `mime.AddExtensionType`，`lossless` 列表也整份换掉。Go 自带的内置表（`.flac .m4a .mp3 .oga .ogg .opus .wav .weba` 等）还在，但 `.aac .ape .dsf .wv .wvp .mpc .shn .tak .wma .alac .m4b .mka .aif .aiff` 和图片 `.jxl .heic .heif` 只靠 yaml。所以**覆盖文件必须是自带文件的完整副本再加 `.dff`**。实测：只写一行 `.dff` 的覆盖文件，下一次扫描就把 DSF 标成缺失（`missing=1`）。
- 覆盖文件读不到（比如权限不对）时 `merge.FS` 静默退回自带文件：DFF 照样不进库，日志里也没有错误。yaml 写错时 Navidrome 直接退出（`level=fatal msg="Fatal error parsing mime_types.yaml"`，实测），容器起不来。
- 文件分类：`model.IsAudioFile` 用 `mime.TypeByExtension`，`audio/*`（`audio/x-mpegurl`、`audio/x-scpls`、`audio/mpegurl` 除外）就是音频；`.dff` 由 go-taglib 读（TagLib 认 DSDIFF），实测 DSD64 的码率 5644、`codec` 为空，和 2.7 节一致。

**仓库里的文件**：`server/navidrome-overlay/resources/mime_types.yaml`，是冻结版自带文件（0.64.2，上游 #5998 之后没改过）逐条照抄，只加两行：`types` 里的 `.dff: audio/x-dff`，`lossless` 里的 `- .dff`（和 `.dsf` 一样；`lossless` 只给旧网页界面的 `losslessFormats` 用）。`server/tests/navidrome_overlay.rs` 检查它正好是「自带文件 + `.dff`」（旁边有 `navidrome` 检出时再和那份真文件比一次），并检查网关的 `entities::content_type()` 对其中每一条给出相同的类型。实测 Go 对 DFF 歌曲的 `getSong` 回 `contentType: audio/x-dff`，网关也一样。

**加了之后 Go 做什么（实测）**

- 重启后的启动扫描（`Scanner.ScanOnStartup` 默认开）是增量扫描。文件夹哈希里有音频文件的名字（`scanner/folder_entry.go` 的 `hash()`），含 `.dff` 的文件夹哈希变了，所以只重读这些文件夹，而且只导入库里还没有的文件。三种文件夹（DFF 和别的音频在一起、只有 DFF、DFF 加封面）都进了库；其余歌曲的 `id`、`updated_at`、`missing` 一个都没变。启动扫描也可能是全量的：上次扫描没跑完（`library.full_scan_in_progress=1`，日志 `Resuming interrupted scan`）、迁移要求（`Full scan required after migration`）或 PID 设置变了（`PID config changed`），这时会重读所有文件，所以动手前先看 `full_scan_in_progress`。
- **移动检测**（`scanner/phase_2_missing_tracks.go` 的 `processMissingTracks`）：Go 把标成缺失的行和新文件按 PID 分组，组里一个缺失行按顺序找配对：内容哈希完全相同的新文件（`MediaFile.Equals`）；组里正好一个缺失、一个新文件时直接配；或者去掉扩展名后文件名相同的新文件（`IsEquivalent`，`model/mediafile.go`）。第一种和第三种不管组里有几个。配上了就当成「文件搬了家」，新文件继承那一行的 ID、入库时间、收藏和播放次数。比如以前用 DFF 的转录换掉了一张 FLAC 专辑，`01 X.flac`（缺失）会把 ID 和收藏交给 `01 X.dff`，同一首有好几份拷贝也一样。所以动手前先数缺失行（`missing = 1`），之后列出 ID 在备份里已有的 DFF 行：那是移动检测，不是损坏。没有缺失行时不会发生。
- `media_file.id` 在首次导入时随机生成（3.1 节）。同一批 DFF 从同一份库各导入一次，得到的 ID 不同（实测）。所以试用容器里 DFF 的 ID，以及按 ID 存放的播放库文件和 R2 对象（`m/<id>/<version>`），到正式服务器都用不上：正式服务器会自己再导入一次、再转码一遍、再上传一遍。
- 和 DFF 同名的已有专辑会多出歌曲：`song_count`、时长、`updated_at` 会变，专辑 ID 不变。
- **m3u 歌单不会自己补上 DFF**。Go 只重新导入**这次扫描碰过的文件夹**里的歌单（`scanner/phase_4_playlists.go` 的 `GetTouchedWithPlaylists`），而以前导入时 `.dff` 那几行被跳过了（`core/playlists/parse_m3u.go` 只收音频文件）。歌单所在的文件夹没变，增量扫描就不碰它（实测：重启后的增量扫描、再跑一次 `navidrome scan`，歌单都还是原样）。关掉了同步（`sync`）的歌单无论怎么扫都不更新（`core/playlists/import.go`）。要补上，有两个办法，都实测过（歌单补上了 DFF，歌曲行一个不变）：
  - 定向全量扫描歌单所在的文件夹：`navidrome scan --full -t "1:<曲库里的相对路径>"`。它是**递归**的：那个文件夹下面所有子文件夹的音频都会被重读（`scanner/walk_dir_tree.go`），歌单在曲库根目录时 `-t 1:.` 就是整库全量扫描，正式库里那 46 首 `codec` 为空的 MP3 会被改写（2.3 节、决定 9）。所以先确认这 46 首没有一首在目标文件夹下面。全量扫描中途被打断时 `library.full_scan_in_progress` 留在 1，下一次扫描（包括启动扫描）会变成整库全量扫描。
  - 只改歌单文件的修改时间（`touch`，内容不变）：文件夹哈希里有歌单文件的大小和修改时间（`folder_entry.go`），下一次增量扫描就碰这个文件夹、重新导入它的歌单，别的文件不重读。但这改了主人音乐目录里的文件（时间戳），要主人同意。
- 网关：播放库按 `media_file` 发现新歌（行数或最新的 `updated_at` 变了就马上对账），每首 DFF 做 4 档（88.2 kHz / 24 位 FLAC，加 3 档 Opus；和 DSF 同一条路，`server/tests/renditions.rs` 的 `real_ffmpeg_makes_a_dff_songs_renditions_as_a_dsf_songs` 用同一段 DSD 数据比过两种容器，FLAC 逐样本相同），会多占几 GB。DFF 加入的已有专辑会重算专辑响度，那些专辑里已有歌曲的专辑增益随之变化。R2 镜像如果开着，会上传每个 DFF 原文件（`audio/x-dff`），45 个约 8.8 GB，按 `SONUS_R2_UPLOAD_HOURS`（默认 00:00–07:00）、`SONUS_R2_DAILY_UPLOAD`（默认每天 20 GB）、`SONUS_R2_UPLOAD_RATE`（默认 2 MB/s，一晚最多约 50 GB）传。

**步骤**（容器名、宿主机路径按实际）

0. 确认网关是认 `dff` 的版本：日志里 `Sonus server starting version=0.1.0 (<提交>)`，这个提交是 04b363e（#72 的合并）或它之后的（`git merge-base --is-ancestor 04b363e <提交>` 成功）。旧网关会把 DFF 交回 Go，内容类型照样是 `audio/x-dff`，从外面看不出来。
1. 只读确认：`docker inspect` 看 `/data` 映射到宿主机哪个目录、容器进程以哪个用户跑（`.Config.User`）、`ND_SCANNER_ENABLED` 和 `ND_SCANNER_SCANONSTARTUP`、`ND_SCANNER_PURGEMISSING`（还有 `navidrome.toml` 里的 `Scanner.PurgeMissing`，如果有这个文件）、R2 开没开以及是哪个桶（`SONUS_R2_BUCKET`，只看名字，不看密钥）；`<data>/resources/` 在不在；`.m3u` 里有没有 `.dff` 行、这些歌单在哪个文件夹，46 首 `codec` 为空的 MP3 在哪些文件夹。`PurgeMissing` 默认 `never`；是 `always` 时每次扫描、是 `full` 时每次全量扫描（定向的也算）都会把**整个库**里标成缺失的行删掉（`scanner/phase_2_missing_tracks.go`，`DeleteAllMissing` 不分文件夹），下面第 5 步和回滚都要按这个调整；`full` 时迁移或 PID 变化触发的自动全量扫描也会删。再看 `library.full_scan_in_progress` 是 0、缺失行有多少。
2. 备份数据库：`sqlite3 <库文件> ".backup '<库文件>.before-dff-<日期>'"`（在线备份，不用停容器；在 Unraid 宿主机上跑，镜像里不一定有 `sqlite3`）。`<库文件>`：设了 `ND_DBPATH` 就是它（它是 DSN，`?` 和后面的都去掉，再换成宿主机路径），没设就是 `<data>/navidrome.db`。宿主机没有 `sqlite3` 时：停容器，复制库文件和它的 `-wal`、`-shm`，再启动。
3. 放文件：`<data>/resources/mime_types.yaml`，内容和仓库文件逐字节相同（放好后比 sha256），属主、权限和同目录的 `navidrome.db` 一样，`resources` 目录容器进程要能进（读不到时 Go 静默不用它）。
4. 重启容器。日志里不能有 `Fatal error parsing mime_types.yaml`，要有 `Executing initial scan` 和 `Scan completed`。关了扫描的容器（`ND_SCANNER_ENABLED=false` 或 `ND_SCANNER_SCANONSTARTUP=false`）不会自己扫：用 `docker exec --user <容器进程的用户> <容器> /app/navidrome scan`（增量扫描，用容器自己的环境变量；网关给 Navidrome 子进程另设的只有监听地址、端口和认证相关的变量，不影响扫描；容器命令行如果给 Navidrome 带了参数，`docker inspect` 的 `.Args`，要一并带上）。
5. 有歌单含 `.dff` 行时，按上面两个办法之一补歌单。定向全量扫描：`docker exec --user <同上> <容器> /app/navidrome scan --full -t "1:<歌单所在文件夹>"`，前提是 `PurgeMissing` 不是 `always` 或 `full`、目标下面没有那 46 首 MP3。

   在容器里另跑的 `navidrome scan` 和服务进程自己的扫描（启动扫描、定时扫描 `ND_SCANNER_SCHEDULE`、文件夹监视）之间没有锁（`scanner/controller.go` 的 `lockScan` 只管同一个进程），所以只在日志出现 `Scan completed`、没有扫描在跑的时候跑。
6. 核对（下一段）。

**核对**

- `SELECT count(*) FROM media_file WHERE suffix = 'dff' AND missing = 0`：等于磁盘上的 DFF 数（正式曲库 45）；`bit_rate`、`sample_rate`、`duration` 有值。
- 已有的歌：`ATTACH` 第 2 步的备份，比 `media_file` 的 `id`、`pid`、`path`、`updated_at`、`missing`，除了新加的 DFF 行一行都不差；专辑、艺人的已有 ID 都在；缺失行数 = 之前的减去被 DFF 继承的。ID 在备份里已有的 DFF 行，按移动检测解释。
- 网关：`getSong` 的 `contentType` 是 `audio/x-dff`；`stream?format=raw` 回原文件；渲染好之后 `sonusQuality=lossless` 是 88.2 kHz / 24 位 FLAC；播放库健康页没有失败。
- R2：只往主人同意的桶里传。试用容器不能用正式桶：DFF 的 ID 和正式服务器的不同，传上去的对象正式服务器用不上，试用容器的清单（manifest）和删除还会动到正式桶里的东西。

**回滚**：删掉 `<data>/resources/mime_types.yaml`（`resources` 目录里没有别的文件就整个删掉），重启。下一次扫描把 DFF 行标成缺失（实测 `missing=1`，行还在，收藏、播放次数这些也还在；这是 `PurgeMissing` 为默认 `never` 时。是 `always` 时这些行会被删掉，它们的收藏等随后也被当成孤儿清掉，那就直接用第 2 步的备份）；播放库在宽限期后释放它们的渲染文件。R2 的删除刹车（`SONUS_R2_DELETE_BRAKE`，默认 10%）挡不住这 45 个（约 2424 个里的 2%），它们会被删，这正是回滚要的。`never` 时回滚之后再放回覆盖文件，DFF 拿回原来的 ID（Go 按路径找到原来的行，`putByMatch`）。

要完全回到加之前，用第 2 步的备份：
1. 删掉覆盖文件 `<data>/resources/mime_types.yaml`。不删的话，下一次扫描会把 45 个 DFF 当新文件再导入一遍，拿到新的随机 ID（`persistence/sql_base_repository.go` 的 `id.NewRandom()`）。
2. 停容器。
3. 把库文件（第 2 步说的 `<库文件>`）和它的 `-wal`、`-shm` 挪到一边（别删）。
4. 把备份复制成库文件，属主和权限照挪开的那个。宿主机没有 `sqlite3`、第 2 步是停容器后复制的三个文件时：放回复制的库文件，有 `-wal` 也一起放回（停得不干净时，已经提交的内容还在 `-wal` 里），`-shm` 不用放（SQLite 会重建）。
5. 启动。

会丢掉备份之后在这台服务器上的播放、收藏、评分和歌单编辑；网关的播放库账本和 R2 账本按库里的歌自己对上，不用管。

**试用容器实测（2026-11-30，`Sonus-trial`，正式曲库只读挂载，网关 `04b363e`）**

- 试用容器设了 `ND_SCANNER_SCANONSTARTUP=false`，所以重启后在容器里跑了一次 `navidrome scan`（增量；那次扫描的日志 `Scanner: Finished scanning all libraries duration=318.7ms`）。前：2379 首、缺失 0、DFF 0；后：2424 首、缺失 0、DFF 45。
- 45 首都是 DSD64（2822400 Hz、5644 kbps），时长 157–494 秒。和备份比，已有歌曲的 `id`、`pid`、`path`、`updated_at`、`missing`、`album_id` 0 行变化、0 首消失；没有 DFF 继承旧 ID（之前没有缺失行）；专辑、艺人一个没少一个没多；`annotation`（收藏、评分、播放次数）642 行、播放队列 1 行都没变。
- 没有任何 `.m3u`/`.m3u8` 含 `.dff` 行（预检），所以没有补歌单这一步。
- Go 没从这 45 个 DFF 读到任何文字标签（`tags` 为 `{}`，标题取文件名），只读到了内嵌封面（`has_cover_art = 1`）；没用 Rust 的读标签工具另外核对。它们全部进了已有的「[Unknown Album]」（艺人「[Unknown Artist]」，原来 6 首，现在 51 首）。按文件大小分组是 15 种大小、每种正好 3 个文件，但 45 个标题有 24 种（同一组里文件名不同，比如 `Canon.dff` 和 `13 - Angel Romero, Guitar - Canon.dff`）。只比了大小，没比内容：删任何文件之前要先比内容哈希（在 NAS 上只读算哈希也要主人同意一次 SSH）。补标签、去重是主人自己的事，和这一步无关。
- 播放库：扫描后约 40 秒对账（`added=180`），7 分钟内 180 个渲染（45 首 × 4 档）全部就绪，0 失败；无损档全是 88.2 kHz / 24 位 / 2 声道；45 首都测了响度；一共约 4.2 GB（FLAC 3.24 GB、Opus 0.91 GB）。「[Unknown Album]」的专辑响度随之重算。
- R2：试用容器和正式容器都没开镜像，这一项测不了。
- 试用容器现在带着覆盖文件（`/mnt/user/appdata/sonus-trial/resources/`），正式服务器还没有。在试用容器上按 4.7 节重扫正式库副本（决策 9）之前，要让两边一致：先拿掉试用容器的覆盖文件，或者等正式服务器也加上。

**以后**：Rust 扫描器（7b 起）按 `--go-reads-dff` 口径对照，DFF 行就是普通的行。Go 退役后这份覆盖文件就不要了。冻结版的自带 `mime_types.yaml` 要是改了，覆盖文件得跟着改：`navidrome_overlay.rs` 只在旁边有 `navidrome` 检出（`creeperux` 分支）的机器上发现这件事（`FORK_BLOB`）；CI 没有那份检出，只核对覆盖文件和钉住的文本哈希（`FORK_NORMALIZED_SHA1`）一致，也就是覆盖文件自己没被改坏。

### 6.2 更省的增量扫描（面向 Unraid FUSE）

- **现状**（按 2026-11-30 更正的事实）：正式服务器**没有定时扫描**；新歌由文件夹监视发现，监视触发的是**只扫变动目录**的选择性增量扫描（`ScanFolders`），本来就很省。全库的增量扫描只在容器启动（`runInitialScan`）和手动扫描时发生，这时 Go 要 `readdir` 全部 1314 个目录、`stat` 全部 4172 个文件。原稿「每分钟一次全库 stat、影响硬盘休眠」的前提不成立。
- **改进方案**：全库增量扫描时先比目录自身的 `mtime`，没变的目录跳过逐个文件的 `stat`；保留「严格模式」（等价 Go，每个文件都 `stat`）可切回。若主人以后打开定时扫描（第 7 节决定 2），这一项的收益才明显。
- **前提要在 NAS 上实测**：Unraid 的 shfs 把多块盘上的同名目录合成一个；新文件落到另一块盘时，合并后目录的 `mtime` 会不会变，要实测。正式曲库在 `/mnt/cache-a` 单一池上（只有一块「盘」），这时目录 `mtime` 由底层文件系统维护，应当可靠，但要把这个前提写进配置说明。另外，就地改标签（不增删文件）不会改目录 `mtime`，快速模式会漏掉，要靠严格模式的兜底周期或手动扫描。
- **代价**：多维护一份目录状态（内存，或 additive 表 `sonus_scan_folder_state`）。
- **对已有数据影响**：零影响（只影响「什么时候发现变化」，写的值不变）。
- **过渡期可行性**：可以落地，不改 Navidrome 的表。

### 6.3 读标签更准确（**等 Go 退役后**，或主人逐条接受）

下面几项都会让 Rust 写出的值和 Go 不同，违反第 0 节的原则（共存期写的要和 Go 一样），所以**共存期一律按 Go 的写法**，等 Go 退役后再做，或者由主人逐条明确接受（第 7 节决定 6）：

1. 46 首历史空 `codec` 的 MP3 补成 `MP3`（6b）。注意：Go 自己做一次全量扫描也会写 `MP3`（这些行只是从迁移之后没重扫过）；问题在于增量扫描时 Go 不会碰它们，Rust 也不应碰；
2. ID3v2 `TIPL`/`TMCL` 原生按键值对解析（6c）：会让少数歌的「制作人、工程师」名单变化，也就改变参与者和艺人行；
3. M4A（AAC）的 `bit_depth` 写 `NULL`（6a）：Go 写 `16`；
4. 方案 A2：修改 `media_file.pid`。

下面几项**不是改进，而是「和 TagLib 读得一样」所必需的**，共存期就要做：ID3v2 四字符 `TXXX`、多值 MP4 原子、Opus 的采样率（TagLib 报 48000）、FLAC 36-bit 采样数。它们是否和 Go 一致，用 `navidrome.exe` 实扫核对（第 1 步的测量记录）。

- **对已有数据影响**：上面 1–4 项会改写已有的行（`codec`、参与者、`bit_depth`、`pid`），所以要主人点头；改 `codec` 不会触发 0.8.0 播放库重转 MP3（`is_lossless_song` 对 MP3 恒为 false）。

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
- **过渡期可行性**：**过渡期即可落地**（`sonus_*` additive 独立表，不触碰 Navidrome 表）。但「展示」不改变「哪些文件进库」：共存期 Go 会导入的文件（包括读不出时长、只剩文件名的坏文件）Rust 也照样导入，只是另外记一条问题。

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
- **风险**：如果未来故意用符号链接引用 `/music` 外部路径会被拦住（若真有该需求，可通过显式配置白名单放行）。这一条和 Go 不同（Go 会跟着链接走出根目录）；正式曲库没有符号链接，所以共存期没有实际差别，比对工具会把这类行报成缺行，不藏起来。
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

## 7. 主人的决定

每条写了 Gemini（第 0 步作者）的建议和审查（`REVIEW-PHASE7-STEP0.md` 第 7 节、`REVIEW-PHASE7-STEP1.md`）的意见，以及主人的决定。

已定（2026-11-29）：DFF 进库；参考 Navidrome 做一个更好的曲库系统，不逐行照搬。

**2026-11-30 主人逐条定了下面 10 项**（第 1–8、10 项都按建议；第 9 项选了比白名单更干净的做法）：

| 决策 | 定了什么 |
|---|---|
| 1 | ID 用 **A1**，全部照 Go。Go 退役后再考虑把专辑和艺人 ID 存下来不再变 |
| 2 | **不定时扫描**，和现在一样，靠文件夹监视加启动扫描 |
| 3 | **Rust 也做文件夹监视，默认开** |
| 4 | **同时支持 `.nsp`**（文件没变时跳过，和 Go 一样） |
| 5 | **坏文件在管理页列出来**（`sonus_scan_issue`）；进不进库仍然和 Go 一样 |
| 6 | 6a、6b、6c **等 Go 退役后再改**，到时逐条再问；6d、6e、6g 照做；6f 不在阶段 7 做 |
| 7 | **现在就让冻结版 Go 收 DFF**（`mime_types.yaml` 加 `.dff`，网关补 `dff` 的 content type）；先在试用容器上做，正式服务器那一步再问主人 |
| 8 | TAK、TTA **和 Go 一样不收** |
| 9 | **两条规则都不靠放过**：入库时间沿用 Go 库里的值；46 首空 `codec` 先让 Go 在正式库副本上完整重扫再比（见决策 9） |
| 10 | **按 7b → 7g 的顺序做**；7f 合并前单独再问主人 |

### 决策 1：ID 用 A1、A2 还是 B

- **选项**：A1（全部照 Go，连同怪处）；A2（对外 ID 照 Go，Go 退役后只改内部的 `media_file.pid`）；B（新规则加一次迁移；只涉及专辑、艺人、文件夹、标签 ID，见 3.2 节）。
- **Gemini**：推荐 A2。
- **审查**：共存期必须用 A1；A2 的好处很少用得上，等 Go 退役后再议；B 不建议，真要做也只换专辑和艺人 ID。另有一个两份都没列的选项：Go 退役后把专辑和艺人 ID 改成「存下来不再变」，改标签后收藏不丢。
- **已定（2026-11-30）**：A1。「存下来不再变」的专辑和艺人 ID 等 Go 退役后再议。

### 决策 2：定时扫描

- **事实**：正式服务器现在**没有定时扫描**（`ND_SCANSCHEDULE=1m` 没生效，第 0 节），靠文件夹监视。
- **选项**：(a) 和现在一样不定时扫描，靠监视加启动扫描；(b) 打开一个定时增量扫描兜底（周期待定），配合 6.2 节的目录 `mtime` 快速模式（前提是 Unraid 上目录 `mtime` 可靠，要在 NAS 实测）；(c) 定时扫描用严格模式（每个文件都 `stat`，和 Go 一样）。
- **审查**：按更正后的事实重新考虑；默认值要么照现状（不定时），要么明确告诉主人会多出哪些 IO。
- **已定（2026-11-30）**：(a)，不定时扫描，和现在一样。

### 决策 3：文件夹监视

- **事实**：正式服务器现在正是靠监视发现新歌。监视在 Unraid shfs 上是否漏事件没有实测（1.4 节）。
- **选项**：(a) Rust 实现监视，默认开（和现状一样）；(b) 默认关，靠定时扫描（必须同时打开决策 2 的定时扫描，否则新歌只在重启或手动扫描时出现）；(c) 不做监视。
- **审查**：关掉会改变新歌出现的时机，只有在有定时扫描兜底时才能关。
- **已定（2026-11-30）**：(a)，Rust 实现监视，默认开。在 Unraid shfs 上会不会漏事件，7d 里在 NAS 上实测。
- **7d 已做（2026-12-01）**：监视照 Go 的写好（`scanner/watcher.rs`，`sonus-server watch`），7e 和 Rust 扫描器一起启动；NAS 上的实测脚本和步骤在 4.11 节，由协调会话在主人同意后跑。

### 决策 4：`.nsp` 智能歌单文件

- **事实**：`.m3u`/`.m3u8` 必做（主人的 17 个歌单全靠它），而且每次都要重新导入（1.2 节 Phase 4）。
- **选项**：(a) 同时支持 `.nsp`（文件没变时跳过，和 Go 一样）；(b) 只做 `.m3u`/`.m3u8`。
- **Gemini**：(a)。**审查**：同意支持，风险很低。
- **已定（2026-11-30）**：(a)，同时支持 `.nsp`。
- **7d 已做（2026-12-01）**：`.m3u`/`.m3u8` 每次重新导入，`.nsp` 文件没变时跳过，和冻结版 Go 逐表一致（4.11 节）。

### 决策 5：坏文件在管理页展示

- **选项**：(a) 新表 `sonus_scan_issue`，管理页展示坏文件、不支持的格式、歌单里找不到的歌、越界的符号链接（6.4 节）；(b) 只写日志，和 Navidrome 一样。
- **Gemini**：(a)。**审查**：同意。注意：展示不改变「哪些文件进库」——共存期 Go 会导入的文件（包括读不出时长的坏文件）Rust 也要导入。
- **已定（2026-11-30）**：(a)，管理页列出来。

### 决策 6：第 6 节的其余改进（6a–6g）

| 编号 | 改进项 | Gemini | 审查 |
|---|---|---|---|
| 6a | M4A（AAC）`bit_depth` 写 `NULL` 还是像 TagLib 写 `16` | `NULL` | 共存期照 Go 写 `16`，Go 退役后再改 |
| 6b | 46 首历史空 `codec` 的 MP3 补成 `MP3` | 自动补齐 | 无害，但和 Go 增量扫描的结果不一致，要主人一句话明确接受 |
| 6c | 读标签精度：`TIPL`/`TMCL` 原生解析等（6.3 节第 2 项） | 全部采纳 | 推到 Go 退役后（会让少数歌的「制作人、工程师」名单变化） |
| 6d | 扫描短事务 + 写让步 | 采纳 | 同意 |
| 6e | 安全加固：不跟随指出媒体库的符号链接、单块 20 MiB 上限 | 采纳 | 同意（Go 会跟着链接走出根目录，这一条和 Go 不同；正式曲库没有符号链接，所以没有实际差别） |
| 6f | `.cue` 整轨分轨 | 阶段 7 不做 | 同意 |
| 6g | DFF 里 DST 压缩流的时长 | 一并支持 | 同意 |

**已定（2026-11-30）**：按审查。6a、6b、6c 等 Go 退役后再改，到时逐条再问主人；6d、6e、6g 照做；6f 不在阶段 7 做。

### 决策 7：DFF 怎么进库

- **选项**：
  - (a) 在冻结版 Go 的 `resources/mime_types.yaml` 里加一行 `.dff`：很快就能进库，由 Go 自己（go-taglib 能读 DSDIFF）读，ID 零风险；
  - (b) 等 Rust 扫描器做好再进。
- 两种都会让 R2 镜像多上传约 8.8 GB。网关的 `server/src/library/entities.rs::content_type()` 都要补 `"dff"`（2.4.1 节）。
- **已定（2026-11-30）**：(a)，现在就让冻结版 Go 收。顺序：网关补 `dff` 的 content type 和播放库对 DFF 的测试 → 试用容器（`Sonus-trial`）上加 `.dff` 实测（入库、ID、转码、R2）→ 正式服务器那一步单独再问主人。之后 Rust 扫描器按 `--go-reads-dff` 的口径对照。
- **做法**：覆盖文件 `server/navidrome-overlay/resources/mime_types.yaml`，步骤、核对和回滚在 6.1.1。

### 决策 8：TAK、TTA 进不进曲库

- **事实**：Go 的 `mime_types.yaml` 里有 `.tak`、没有 `.tta`；TagLib 能读 TTA、不能读 TAK。所以冻结版 Go 不收 TTA；TAK 计入文件夹的音频数，但不入库（第 1 步实测，2.7 节）。正式曲库里两种都没有。
- **选项**：(a) 和 Go 一样不收（第 1 步已写好的 TAK/TTA 解析器只在比对工具里用开关打开）；(b) 收进曲库（和 Go 不同，Go 退役前没有影响，因为正式曲库里没有这两种文件）。
- 第 1 步的默认：不收，开关默认关。
- **已定（2026-11-30）**：(a)，和 Go 一样不收。

### 决策 9：比对工具的 EXPECTED 白名单

- **事实（决定之前）**：比对工具默认严格，只有白名单里「表 + 列 + 原因」的差异不算错，每条原因都逐行核实（4.4 节）。白名单列在比对工具的代码里（`server/src/scanner/compare.rs::ALLOW_LIST`），报告里逐条计数。复审后：`codec` 为空的旧行（46 首 MP3）默认**不放过**，只在加 `--allow-stale-codec` 时放过；新增一条「入库后被替换的文件」（`media_file.birth_time` 和 `album.created_at`，Go 从不更新这两列；默认放过，个数单独报出来）。第三轮：`codec` 这一条在 Go 迁移后做过全量扫描、或重读过那个文件夹时，加了 `--allow-stale-codec` 也不放过。
- **要主人定的（决定之前）**：白名单里每一条是否接受，以及 `--allow-stale-codec` 要不要默认打开。尤其是「Go 的值是旧数据、Rust 的值是 Go 现在重扫会写的值」这一类（例如 46 首 MP3 的 `codec`），接受就意味着第 2 步写入后这些行会变。
- **已定（2026-11-30）**：主人选了比白名单更干净的做法，两条都不再靠「放过」：
  - **入库时间（`media_file.birth_time`、`created_at`，以及 `album.created_at`）**：Go 只在第一次入库时写、之后从不更新，Rust 接管后也一样（5.2 节）。所以比对工具对 Go 库里已有的歌和专辑直接沿用这些值，只为新歌、新专辑计算，比的正是第 2 步会写的结果。ReplacedSinceImport 和 BirthTimeUnknown 两条规则随之去掉；「Rust 读出生时间对不对」改由新歌和 `a_walked_birth_time_is_the_files_own` 这类测试来验。
  - **46 首空 `codec` 的 MP3**：不放过。先在正式库的**副本**上让冻结版 Go 做一次完整扫描（Go 会把它能读的编码补上，TagLib 真读不出的仍是空），再拿 Rust 和这份副本逐字段比。StaleCodec 规则和 `--allow-stale-codec` 开关去掉。正式库不动；这一步要在 NAS 上读一遍整个曲库，做之前再问主人。
  - 比对工具的这两处修改在 7b 之前做（7a 的收尾）。
- **已做（2026-11-30，7a 的收尾）**：
  - 比对工具按 `(library_id, path)` 找到 Go 库里已有的歌，原样沿用它的 `birth_time`、`created_at`，只为新歌计算；`media_file` 的这两列和 `codec` 都严格比。
  - `album.created_at`（2026-12-01 补上）：按 id 找到 Go 库里已有的专辑，原样沿用 Go 存的值，严格比；只为新专辑照 Go 的算法推算（4.3 节）。对已有的专辑也推算一遍，和沿用的值不同时不算错，单独计数、列出，推算对不对一直看得见（4.4 节）。最初的版本是对所有专辑都推算，那样正式库上 Go 从别的专辑抄来值的 14 张会一直报错，而第 2 步写库时根本不会动它们。
  - 白名单只剩新格式文件带来的两类（4.4 节）：ReplacedSinceImport、BirthTimeUnknown、StaleCodec 三条规则、「入库后被替换」的计数和 `--allow-stale-codec` 开关都去掉了（再用这个开关会直接报错，不会悄悄比别的）。
  - **FolderOrder 也去掉了**：它原本是因为 Go 的文件夹处理是并发的，比对工具不知道 Go 先存了哪个文件夹。沿用 Go 的 `created_at` 之后就知道了：Go 给先存的文件夹里的曲目写的 `created_at` 最早（同一个事务里写，各事务一个接一个），所以按它取文件夹，就是 Go 取的那个，不再需要放过（2.7 节、4.3 节）。证据：第二轮实测里那张靠「文件夹顺序」放过的专辑，用新工具重跑，推算值和 Go 存的逐字相等（2.7 节）；开发机上已有的那份正式库只读副本上，跨几个文件夹的 218 张专辑里 213 张逐字相等，剩下的是 Go 从别的专辑抄来的值（4.4 节）。测试曲库（`tools/fixtures`）上那张跨两个文件夹的专辑（Twin Discs）也对上了，不过它先存的文件夹恰好也是遍历顺序里的第一个，分不出新旧两种算法。
  - 46 首空 `codec` 的做法写在 4.7 节：冻结版 Go 先在正式库副本上完整重扫，再比；NAS 那一步还没做，做之前再问主人。

### 决策 10：阶段 7 的拆分（7a–7g）

- 7a：读标签和只读比对工具（第 1 步，已做）；
- 7b：扫描写入，先写进一份数据库副本，正式开关默认关；
- 7c：增量扫描、缺失文件、垃圾回收、统计；
- 7d：监视和歌单导入（看决策 3、4）；
- 7e：实现阶段 6 的 `ScanController`，接管 `startScan`/`getScanStatus` 和 5.1 节的每个入口，开关默认关；
- 7f：表结构移交的实现（5.4 节），等主人同意再合；
- 7g：切换：正式库副本上的零变化运行（4.5 节）、冷备（4.6 节）、打开开关。
- **要主人定的**：按这个顺序做，还是调整（例如 7d 的监视提前，或 7f 推到阶段 8）。
- **已定（2026-11-30）**：按这个顺序；7f 合并前单独再问主人。
- **7b 已做（2026-12-01）**：完整扫描写进数据库副本，和冻结版 Go 的完整扫描逐表一致，做法、防线和实测见 4.9 节。
- **7c 已做（2026-12-01）**：快速扫描、指定文件夹扫描、`PurgeMissing`、只在有改动时的垃圾回收和统计，和冻结版 Go 逐表一致；垃圾回收和删缺失文件与阶段 6 共用一份；做法和实测见 4.10 节。
- **7d 已做（2026-12-01）**：歌单导入（Phase 4）和冻结版 Go 逐表一致，文件夹监视照 Go 写好；做法和实测见 4.11 节。NAS 上的两件事 2026-12-02 做了：监视不漏事件（4.11 节），用 7d 的镜像重跑真实曲库，那 37 处预期差异没有了（4.9 节）。
- **7f 已做（2026-12-22，经主人同意合并）**：表结构移交，做法见 5.4 节；接管、建库、迁移都要到阶段 8 才启用（`docs/navidrome-retirement.md`），现在只多了「更新的服务器改过的库拒绝打开」和只读的 `schema-check`。合并后只读核对了正式库：结构和基线逐字相同，132 条迁移记录齐全，只多了 Sonus 自己的 4 张 `sonus_*` 表。
- **7g 已做（2026-12-22）**：演练、切换、第一次完整扫描，见 4.13 节。
- **7e 已做（2026-12-02）**：Rust 扫描器实现 `ScanController`，接管 `startScan`/`getScanStatus` 和 5.1 节 Go 的每一个扫描入口，开关 `SONUS_SCANNER` 默认 `go`（关）；做法、每个入口的测试和实测见 4.12 节。7f 合并前单独问主人。


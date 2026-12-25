# v1vid organize 路径移动与元数据迁移审计

- 日期：2026-12-24
- 范围：`crates/v1vid-core/src/organize.rs`、`db/organize.rs`、`db/tracks.rs`、`engine/handlers/organize.rs`、`engine/handlers/library.rs`
- 目的：审计分类整理/专辑拆分的文件移动、路径与元数据更新、journal 回滚、library 快照一致性
- 原则：先记录缺陷与边界，不把“有 journal”当成事务原子性保证

## 1. 结论

- SQLite 内部**单次路径迁移事务是原子的**：`tracks.path/media_path/album/cover_path/library_rev`、`track_vocal.path`、`playlist_items.path`、`library_deletions` tombstone 和 revision 分配在同一事务内提交。
- **端到端移动不是原子的**：文件系统移动 → DB 事务 → 播放器路径同步 → 空目录清理 → journal 状态更新分属多个阶段，靠 journal 做补偿；崩溃、断电、并发扫描或外部修改都可能留下不一致。
- **快照并非在所有路径上原子**：
  - `library_sync` 在 daemon 单连接锁内读取 revision/delta/tombstone，对 daemon 内部写入基本一致；
  - `library.snapshot` 的 revision 来自内存 `Db::library_revision()`，快照数据来自随后一次 DB 读取，二者存在竞态；
  - library、vocal、playlist、cover 是分开的 API，不是同一版本快照；
  - 文件系统移动与 DB 元数据更新、播放器内存队列不在同一事务。
- **元数据移动会增加风险**：当前 `TrackPathMove` 记录 `old/new_album`、`old/new_cover`，但 apply 和 rollback 都没有 compare-and-swap 校验；回滚可能静默覆盖移动后产生的元数据。

## 2. 原子性分层结论

| 层 | 是否原子 | 说明 |
| --- | --- | --- |
| 单次 `relocate_paths` / `relocate_album_paths` 的 SQLite 事务 | 是 | 路径、vocal path、歌单、tombstone、revision、album/cover 字段同事务提交；FK 延迟检查 |
| DB 事务 + 内存 `Db::library_revision` | 否 | commit 与内存 revision 更新分离；读取方不持有写锁 |
| `library.snapshot` 的 revision + payload | 否 | `Engine::snapshot_cache` 先读内存 revision，再读 DB snapshot；并发 commit 会产生旧 revision 标签配新数据 |
| `library.sync` 的 revision + rows + tombstones | 基本是 | 同一 `conn.lock()` 内读取；仅对 daemon 内部写入成立，不防外部直接写 SQLite |
| library + vocal + playlist + cover 跨 API 快照 | 否 | 各自独立 revision/读取；UI 可能短暂混用不同版本 |
| 文件系统 + SQLite + journal | 否 | 文件逐个 move/copy，DB 单独事务，journal 是尽力补偿日志；无全局原子提交 |
| journal 写盘 | 否 | temp + rename，无 file/parent-dir fsync，无校验和/版本恢复协议 |
| 回滚元数据 | 否 | 未校验当前 `album` / `cover_path` 是否仍等于 apply 后的值，直接写回旧值 |

## 3. 现场故障证据

2026-12-24 的 `data_dir/organize/1798103224693-198225.json` 在回滚后停在 `rolling_back`：

- journal 记录 161 个专辑目录移动（`kind: "album"`）
- 回滚失败时：21 个目录已在 source，135 个仍在 target，5 个 source/target 都不存在
- 报错：`回滚失败：文件缺失：.../音乐/周杰伦/单曲及未收录发行/等你下课 / .../人声/周杰伦/单曲及未收录发行/等你下课`

原因是多个 journal 对同一路径做过重叠移动/回滚，旧 journal 仍假设文件位于它记录的绝对 source/target 路径。`restore_files` 只接受 “source 存在 xor target 存在”，遇到两边缺失或两边都存在就终止，没有路径版本链、依赖图或自动收敛机制。

## 4. 缺陷清单

### P0-1 文件系统与 DB/日志跨系统，无崩溃恢复

`run_apply` 顺序：

1. 写 journal `applying`
2. 逐文件 `move_file` / `copy_file`
3. 单事务更新 DB 路径与元数据
4. `rewrite_player_paths` 更新播放器内存队列
5. `cleanup_dirs` 删空源目录
6. 写 journal `applied`

窗口期后果：

- 文件已移动、DB 仍旧路径；
- DB 已提交、journal 仍为 `applying`；
- DB 已提交、播放器队列仍旧路径；
- `write_journal(applied)` 失败时操作已完成但 UI/状态报错；
- 启动时没有自动检测并恢复 `applying` / `rolling_back` journal。

### P0-2 journal 不保证持久性与完整性

- `write_journal` 写临时文件后直接 rename，没有 `sync_all` 临时文件，也没有 fsync 父目录；
- 没有 schema version / checksum / magic；
- `scan_journals` 解析失败只打 warning 并跳过；
- `prune_journals` 只保留最近 50 份；旧 journal 被裁剪后无法回滚更早移动；
- 关键状态变化（applying/applied/rolling_back/rolled_back）与文件系统操作之间可能掉电失配。

### P0-3 跨设备 move fallback 不可重试、可能卡死回滚

`move_file` 在 `CrossesDevices` 时执行：

`copy -> temp -> rename(temp,target) -> remove(source)`

- 若 rename 成功但 remove source 失败：source 和 target 同时存在，`restore_files` 报“源和目标同时存在”；
- `copy_dir_tree` 静默跳过 symlink 等非普通文件，跨设备移动目录可能丢文件；
- 临时 `.v1vid-tmp-*` 文件没有启动清理或回收；
- 复制过程没有 fsync，断电可能留下截断目标。

### P0-4 多 journal 路径链不可回滚

- 每个 journal 保存绝对路径的 `source/target`，回滚不验证路径当前归属；
- 后续 journal、手工移动、扫描或外部工具改动路径后，旧 journal 回滚会失败或误移；
- 无 per-path generation / operation id / 归属检查；
- 旧 journal 的 source/target 缺失与“已恢复”无法区分，`restore_files` 对 `source_exists && !target_exists` 直接视为已恢复；
- 实际故障见第 3 节：重叠 journal 导致 5 个目录两边都不存在，回滚卡住。

### P1-1 元数据更新在 DB 内原子，但回滚是盲目覆盖

`relocate_paths` / `relocate_album_paths` 更新：

```sql
SET path = ?, media_path = ?,
    album = COALESCE(?, album),
    cover_path = COALESCE(?, cover_path)
```

`TrackPathMove` 有 `old_album/new_album/old_cover/new_cover`，但回滚更新只按 `path` 定位，没有：

- `WHERE album = ?` / `WHERE cover_path = ?` 的 CAS 校验；
- 冲突检测和 warning；
- 与 `album_vocal` 回滚类似的“元数据已被修改，保留当前值”处理。

结果：apply 后如果扫描器、外部元数据脚本或用户改了 album/cover，旧 journal 回滚会静默写回旧值。

### P1-2 同路径纯元数据移动会误清空 `media_path`

当 `old_path == new_path`、仅改 `album`（例如已在 `(Instrumental)` 目录但需修专辑名）时：

- planner 生成 `new_media = None`；
- `relocate_paths` 无条件执行 `media_path = ?2`；
- CUE span 原有的 `media_path` 会被更新成 `NULL`，破坏 CUE 绑定。

`media_path` 应使用 `COALESCE(?2, media_path)` 或仅在真实媒体路径变化时更新。

### P1-3 DB 元数据与音频标签/扫描结果分离

当前 organizer 只改：

- 目录和文件路径；
- DB `tracks.album`、`tracks.cover_path`；
- 目录名 `(Instrumental)` 约定可由扫描器在重扫时补回。

不改音频标签，也不改 mtime/size。后果：

- UI/DB 与文件标签短期不一致；
- 外部元数据脚本或重扫可能把 `tracks.album` 写回旧值（目录 `(Instrumental)` 约定只覆盖这一种命名）；
- `album_lufs`、`album_lufs_peak`、`replaygain_album_gain/peak` 等按专辑聚合字段仍携带旧专辑语义，拆分后两个新专辑都继承旧值；
- `album_vocal` legacy 行在 split 路径不更新，但 `allocate_album_revision` 仍 bump revision，旧客户端若读取会看到旧 key。

### P1-4 快照 revision 与 payload 竞态

`Engine::snapshot_cache`：

1. `let revision = self.db.library_revision();`（内存原子值）
2. 读缓存未命中后 `let snapshot = self.db.library_snapshot()?;`
3. `LibrarySnapshotCache::build(revision, &snapshot)`

写方 DB commit 后更新内存 revision；读方可能在步骤 1 读取旧 revision，在步骤 2 读到新 DB snapshot，从而返回“旧 revision + 新数据”的缓存。`library.sync` 的 `since_revision=0` 分支也走这个缓存。后续增量同步会出现 revision 语义漂移、重复回放或 UI 版本状态不一致。

### P1-5 library / vocal / playlist / cover 不是同一快照

- `library.snapshot`、`vocal.snapshot`、playlist、cover 分别读取，各自 revision 不绑定；
- 文件移动/元数据改名与 vocal path 更新虽然在同一次 DB 事务中，但 UI 通过多个后台任务读取，可能短暂混用新旧版本；
- 播放器队列是内存状态，未与 DB 事务同事务，失败/崩溃后的恢复依赖 `rewrite_player_paths` 和 journal。

### P1-6 plan token 不是文件身份校验，存在 TOCTOU

`plan_token` 哈希的是 entry 字段、tracks 数、bytes 总数、companions 等，不包含：

- 每个源文件的 size/mtime/inode/hash；
- 预览时 `album`/`cover_path` 的具体值；
- 目标路径当前是否仍为空。

apply 时重建 plan 比对 token 后，后台线程才移动文件。期间外部创建目标文件时，Unix 上 `fs::rename` / `fs::copy` 可直接覆盖目标；元数据漂移通常也不会让 token 失配，用户确认的计划和实际写入的 `new_album` 可能不同。

### P1-7 共享封面 copy 的回滚按路径删除，未验证内容

`copy=true` 的封面副本：

- apply 用 `fs::copy` 直接写目标，非原子；
- rollback 只要目标存在就 `remove_file`，不检查 source/内容/hash；
- 如果用户/外部工具在 apply 与 rollback 间替换目标封面，回滚会删掉用户的新封面；
- 目标已丢失时 copy 回滚直接跳过并视为成功，无法发现封面丢失；
- 共享是物理复制而不是硬链接/引用计数，还带来空间占用与副本漂移问题。

### P1-8 并发任务没有全局文件系统锁

`OrganizeJob` 只串行化自己的 apply/rollback；以下可同时运行：

- `library.scan`
- `library.vocal.analyze` / `analysis`
- 外部元数据脚本

可能出现：

- 扫描器在文件已移动、DB 未提交窗口索引新路径，随后 organizer DB 事务按旧 path 更新失败或产生重复/缺失；
- `remove_missing` 删除正在迁移的 tracks；
- vocal job 读取已移动/删空目录；
- 外部标签更新改变 `tracks.album`/`mtime/size` 与 token/回滚假设。

### P2-1 空目录清理不记日志

`cleanup_dirs` / `rollback_cleanup_dirs` 只在成功后尽力 `remove_empty_dir_tree`：

- 清理失败被忽略；
- 清理不记录到 journal；
- 回滚只靠 `move_file` 重建文件父目录，原空子目录结构丢失；
- 原目录中的非索引隐藏文件/额外文件会使清理失败，界面无提示。

### P2-2 歌单/CUE/路径边界

- split 路径走 `journal.albums.is_empty()` 的 `relocate_paths` 分支，不执行 `rewrite_playlist_dir`；指向旧专辑目录的缺失歌单条目不会重写；
- 同路径元数据变更的 `media_path` 清空见 P1-2；
- 路径比较基于原始字符串，未统一大小写/分隔符/Unicode 规范化；跨平台 journal 不可直接回滚；Windows 大小写不敏感冲突可能漏检；
- `rename_playlist_path` 的去重语义与“missing path preserved”需要明确测试边界。

### P2-3 `start_*` 启动失败留下的状态

- `start_apply` 写 journal `applying` 后若线程 spawn 失败，留下空/未执行 journal；
- `start_rollback` 先写 `rolling_back` 再 spawn，spawn 失败留下 `rolling_back`；
- 没有一次性清理或自动重试协议。

## 5. 建议修复顺序

1. **先修直接数据 bug**
   - `media_path` 更新改为 `COALESCE(?new_media, media_path)`，同路径元数据移动不得清空 CUE media_path；
   - 元数据回滚加 CAS：更新前检查当前 `album` / `cover_path` 是否等于 apply 后值，否则记录 conflict/warning，不覆盖；
   - split 后处理/失效 `album_lufs`、`album_vocal` 等旧聚合字段。

2. **修快照 revision 原子性**
   - 让一次 DB 读取同时返回 `(revision, rows, deletions)`，快照缓存直接用 DB 返回的 revision；
   - 移除/统一 `Db::library_revision()` 内存影子与 DB revision 的分离；
   - 同一 library revision 下返回一致的 library + vocal + playlist 元数据，或 UI 检查多快照 revision 后统一重载；
   - 保留 `library_sync` 在锁内的一致性，并防止外部直接写 DB。

3. **文件操作改为可恢复状态机**
   - journal 增加格式版本/校验和；写入 temp 后 fsync 文件与父目录；
   - 每文件记录 `planned/moved/verified` 状态，记录源/目标 inode/size/mtime/hash；
   - 启动时自动恢复未完成的 `applying` / `rolling_back`，或至少给出明确人工恢复清单；
   - 使用 no-clobber rename/exclusive copy，目标存在即失败，不覆盖；
   - 跨设备复制保留 symlink 或显式拒绝，临时文件可回收。

4. **消灭 journal 路径链冲突**
   - 每路径记录 generation/owner journal，回滚前校验路径当前归属；
   - 发现后续 journal/外部移动时提供映射或拒绝，不要继续猜测；
   - 或一次只允许一个未收敛 journal，新 plan 前先强制完成/取消历史操作。

5. **全局操作锁与元数据边界**
   - organize 期间禁止 scan/vocal/analysis 写库或移动文件；外部 metadata 工具更新标签需明确协议；
   - organizer 若改 `album`，明确标签/扫描/外部脚本的优先级，扫描不能无条件用旧标签覆盖新状态；
   - 文档与 UI 明确：路径移动、元数据改名、音频标签改写是三层不同能力。

## 6. 回归测试清单

- [x] 跨设备复制中断/源删除失败后可恢复、无残留 temp、无 source/target 双存在死锁
  （确定性 temp 清理、独占复制+fsync、源删除失败撤销目标、重复副本内容校验恢复）
- [x] crash 在文件移动中/DB 提交后/journal applied 写前，启动自动恢复或明确冲突报告
  （v2 journal 启动自动回滚；旧版 journal 保持人工处理）
- [x] 三个以上重叠 journal 的顺序回滚、跳级回滚、后续 journal 已改动路径的回滚
  （较新未回滚 journal 路径重叠时拒绝旧 journal 回滚）
- [x] 元数据 CAS：apply 后修改 album/cover 再 rollback，不覆盖用户新值且有 warning
- [x] 同路径纯 album 改名保留 CUE `media_path`
- [x] `library.snapshot` / `library_sync` 并发写时 revision 与 payload 一致（多线程压力测试）
- [ ] library + vocal + playlist 在 split 后同一 revision 一致
- [x] 外部在 plan/apply 间创建目标文件时 apply 拒绝覆盖
  （无覆盖 rename/copy，目标存在即失败）
- [x] 共享封面被替换/删除后 rollback 不误删、不丢失
  （journal 记录副本内容指纹，替换则保留并 warning，缺失记录 warning）
- [x] 扫描与 organize 并发运行被拒绝或安全串行化
  （Engine operation gate 串行化启动并双向拒绝）
- [x] split 后 `album_lufs` / legacy `album_vocal` 状态一致
  （清空两侧 album 聚合字段；旧 album_vocal 行 journal 记录删除/回滚恢复）

## 7. 分阶段实施进度（2026-12-25）

- **阶段 1：DB 数据正确性与元数据 CAS**
  - `media_path = COALESCE(new_media, media_path)`，同路径 album/cover 改名不再清空 CUE 绑定。
  - `tracks.album` / `cover_path` 更新改为 compare-and-swap：当前值与计划预期旧值不符时保留当前值并写入 warning。
  - split 的歌曲记录 `reset_album_aggregates`，apply 清空 `album_lufs`、`album_lufs_peak`、`rg_album_gain`、`rg_album_peak`。
  - split 失效的 legacy `album_vocal` 行纳入 journal（`AlbumKeyDelete`），apply 删除、rollback CAS 恢复。
- **阶段 2：快照 revision 原子性**
  - 移除 `Db::library_revision` 的内存原子影子；`library_revision()` 从 SQLite 读取。
  - 新增 `Db::library_snapshot_with_revision()`，在同一连接锁内读取 revision 与 rows。
  - `Engine::snapshot_cache` 使用配对返回值构建缓存，消除“旧 revision + 新数据”竞态；新增多线程压力测试。
- **阶段 3：文件操作与 journal 状态机**
  - journal v2：`format`、`version`、FNV-1a `checksum`、`phase`、每文件 `state`/source size/mtime/content hash；旧版无 envelope journal 仍可读取但不自动恢复。
  - journal 写入使用独占临时文件 + `sync_all` + rename + 父目录 fsync；损坏/篡改校验失败拒绝加载。
  - 启动时 `OrganizeJob::start_recovery` 自动回滚 v2 的 `applying`/`rolling_back` 日志（先清理确定性 `.v1vid-tmp`）。
  - move/copy 不覆盖既有目标：Linux 使用 `renameat2(RENAME_NOREPLACE)`，其他平台先存在性检查再 rename；复制用 `create_new` 临时文件 + fsync + rename。
  - 跨设备目录复制保留/复制 symlink，遇到不支持的特殊文件显式报错；删除源失败时撤销目标，恢复时对 source/target 同内容重复做内容校验。
  - shared-cover 回滚校验内容指纹，用户替换的封面保留并 warning，副本缺失记录 warning。
  - `prune_journals` 不裁剪 `applying`/`rolling_back`。
- **阶段 4：journal 路径链与启动失败**
  - 回滚前检查是否存在更新的、未 `rolled_back` 且路径重叠的 journal；存在则拒绝并要求先回滚较新的操作。
  - `start_apply` 拒绝存在未完成 v2 journal 的新操作；`start_apply` spawn 失败清理新 journal，`start_rollback` spawn 失败恢复原 journal 状态。
- **阶段 5：全局操作门与元数据边界**
  - `Engine` 增加 operation gate：扫描、响度分析、人声分类、`vocal.set`、organize apply/rollback 的启动与检查串行化；organize 运行时拒绝扫描/分析/分类，后台任务运行时拒绝 organize。
  - 播放器内存队列同步更新 `path`、`media_path`、`album`、`cover_path`，不再只改路径。
  - plan token 纳入源文件 size/mtime、planned files/track moves/album moves/album deletes，文件被外部改动会让 token 失效。

### 仍保留的边界

- library / vocal / playlist / cover 仍是多个独立 IPC 快照，尚未合并成同一个全局版本（UI 仍可能短暂混用不同版本）。
- 旧版（v1）未完成 journal 不自动恢复；现有 `rolling_back` 历史日志继续保留人工处理，避免自动覆盖旧操作。
- 外部标签工具（非 daemon 进程）无法被 operation gate 拦截；音频标签改写仍与 organiser 路径迁移分层处理。
- split 路径的缺失歌单目录条目、路径 Unicode/大小写归一化尚未改动。
- 外部跨设备挂载未在当前环境实测；相关恢复逻辑通过单元测试覆盖。

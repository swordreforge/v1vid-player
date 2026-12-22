# Library `since_revision` 增量同步计划

生成日期：2026-12-22

## 目标

在现有 `library.snapshot` + rkyv 路径上增加增量同步，避免扫描完成或手动刷新时反复发送整个曲库：

- 客户端保存上次收到的 `revision`；
- 版本一致时返回空变更；
- 客户端版本仍可增量时，只返回变化的 `LibraryTrack` 和删除的路径；
- 客户端版本过旧、未知或高于当前版本时，自动回退完整快照；
- 老客户端继续无参数调用 `library.snapshot`，响应保持原 `LibrarySnapshot` 形状；
- 不新增依赖，沿用现有 `V1RK` 帧和 `Reply::typed`/`Reply::typed`/raw 机制。

## 协议形状

不新增方法名，复用 `library.snapshot`：

```json
{"id": 1, "method": "library.snapshot", "params": {"since_revision": 7, "format": "rkyv"}}
```

- **没有 `since_revision` 参数**：保持当前行为，payload 是
  `LibrarySnapshot`（二进制 format id 1 / JSON），完全兼容旧客户端。
- **有 `since_revision` 参数**：payload 改为 `LibrarySync`，rkyv 使用新的
  format id 4：

```rust
pub struct LibrarySync {
    pub revision: u64,
    pub full: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot: Option<LibrarySnapshot>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub removed: Vec<String>,
}
```

语义：

- `full = true`：`snapshot = Some(完整库)`，`removed` 为空；客户端替换本地快照。
- `full = false`，`snapshot = Some(变更行)`：只增量更新这些路径，同时删除 `removed` 中的路径。
- `full = false`，`snapshot = None` 且 `removed` 为空：没有变化。
- 客户端 `since_revision == 0`、`since_revision > current`、或未来设置保留下限后低于下限：返回 `full = true` 和当前 `revision`。
- 当前没有增量需求时，也可新增独立 `library.sync` 方法；计划采用复用
  `library.snapshot` 的方式，因为旧 daemon 会忽略未知参数并返回旧
  `LibrarySnapshot`，客户端能直接当完整回退处理。

新增常量（`ipc/protocol.rs`）：

```rust
BINARY_FORMAT_SYNC_RKYV: u8 = 4;
BINARY_SCHEMA_SYNC: u16 = 1;
```

`LibrarySync` 增加 `to_rkyv`/`from_rkyv`，沿用现有 `V1RK` 帧头；错误响应仍为 JSON。

## 持久化 revision 与变更追踪

当前 `Db::library_revision` 只是进程内 `AtomicU64`，daemon 重启会回到 1，可能把旧客户端
误判为“版本相同”。增量同步需要持久化版本和删除记录。

### Schema 改动

`crates/v1vid-core/src/db/schema.rs`：

1. `tracks` 增加列：

```sql
library_rev INTEGER NOT NULL DEFAULT 1
```

2. 新增状态表和删除墓碑表：

```sql
CREATE TABLE IF NOT EXISTS library_state (
    id       INTEGER PRIMARY KEY CHECK (id = 1),
    revision INTEGER NOT NULL
);
INSERT OR IGNORE INTO library_state (id, revision) VALUES (1, 1);

CREATE TABLE IF NOT EXISTS library_deletions (
    path     TEXT PRIMARY KEY,
    revision INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_library_deletions_revision
    ON library_deletions(revision);
```

3. `Db::migrate` 的 `migrations` 数组增加 `library_rev`；新表由
   `CREATE TABLE IF NOT EXISTS` 创建，旧库已有行默认 `library_rev = 1`，
   `library_state.revision = 1`。补迁移回归测试（旧 schema 打开后新列/表存在、已有行
   能参与全量快照）。

### 写入与递增

`crates/v1vid-core/src/db/tracks.rs`：

- `UPSERT` 增加 `library_rev` 列和 `excluded.library_rev` 更新；`upsert_row` 接收 revision。
- `upsert_track` / `upsert_tracks` 在一个事务内：
  1. 从 `library_state` 分配新 revision（`UPDATE ... SET revision = revision + 1 RETURNING revision`）；
  2. 写入行并设置 `library_rev = new_revision`；
  3. 对成功路径 `DELETE FROM library_deletions WHERE path = ?`（重新添加覆盖墓碑）；
  4. 提交后更新 `Db.library_revision` 的内存镜像。
  - 批量 upsert 一次事务只递增一次；若整批全部失败则回滚，不推进 revision。
- `remove_track_by_path` / `remove_tracks_by_paths` 在一个事务内：
  1. 删除实际存在的行；
  2. 有删除时分配新 revision；
  3. 写入/更新 `library_deletions(path, revision)`；
  4. 提交后更新内存镜像。
- 仅更新响度（`set_loudness`/`set_album_loudness`）仍不推进 revision，因为当前快照不
  包含这些字段；以后若快照增加字段需同步推进。
- `Db::open` 在 `migrate` 后从 `library_state` 读取 revision 初始化内存镜像；
  `library_revision()` 继续供 Engine 缓存使用，读写用 `Acquire`/`Release`。
- 墓碑默认不自动清理（每个删除路径一行，规模受曾经删除的文件数限制）。若以后要
  清理，在 `library_state` 存 `retention_floor`，`since < floor` 强制全量。

### 查询 API

`crates/v1vid-core/src/db/tracks.rs` 新增：

```rust
pub(crate) struct LibrarySyncData {
    pub revision: u64,
    pub full: bool,
    pub snapshot: LibrarySnapshot,
    pub removed: Vec<String>,
}

impl Db {
    pub fn library_sync(&self, since: u64) -> Result<LibrarySyncData>;
}
```

- 整个查询在一次 `self.lock()` 内完成，读取 `library_state.revision` 和行数据，避免
  revision 与数据跨锁不一致。
- `since == 0 || since > current`：查询全表构造 `LibrarySnapshot`，`full = true`。
- `since == current`：直接返回空 delta。
- 否则：
  - `SELECT <snapshot columns> FROM tracks WHERE library_rev > ?1 ORDER BY ...`；
  - `SELECT path FROM library_deletions WHERE revision > ?1 ORDER BY revision, path`。
- 复用现有 `SnapshotInterner`，可把 `Db::library_snapshot` 的行解析/构建逻辑抽成
  内部 helper，避免两份列映射漂移。
- 增量 changed 行和 full 行都用同一 `LibrarySnapshot` 字符串表格式；删除路径单独放
  `removed`，客户端按 path 处理。

## 服务端 handler 与缓存

`crates/v1vid-core/src/engine/handlers/library.rs`：

- `library_snapshot` 检查 `params`：
  - 没有 `since_revision`：保持当前 `snapshot_cache().reply(&params)`，旧客户端不变。
  - 有 `since_revision`：解析为 `u64`（缺省/非法按 0 全量），调用 `db.library_sync(since)`，
    构造 `LibrarySync`：
    - 若 `full`，`snapshot = Some(snapshot)`；
    - 若空 delta，`snapshot = None`；
    - `removed` 原样带入；
    - 请求 `format = "rkyv"` 返回 `Reply::binary(BINARY_FORMAT_SYNC_RKYV,
      BINARY_SCHEMA_SYNC, LibrarySync::to_rkyv())`，否则 `Reply::typed(&sync)`。
- `LibrarySnapshotCache` 可扩展同时缓存 full `LibrarySync` 的 JSON/rkyv payload，
  避免 `since_revision=0` 或重置时重复编码完整库；缓存仍按 `Db::library_revision` 失效。
- delta 结果不长期缓存（只查 `library_rev > since`，通常很小），但每次都在 DB 锁内
  取得与 revision 一致的结果。
- `library.snapshot` 无参数路径和 `library.list` 完全不变。

## 客户端 API 与回退

`crates/v1vid-core/src/api/client.rs`：

```rust
pub fn library_sync(since_revision: u64) -> Result<LibrarySync>;
```

- 发送 `library.snapshot`，参数：

```json
{"since_revision": since_revision, "format": "rkyv"}
```

- 响应解析：
  1. binary format 4 + schema 1 → `LibrarySync::from_rkyv`；
  2. 旧 rkyv daemon 返回的 binary format 1 + schema 1
     `LibrarySnapshot` → 转为 `LibrarySync { revision: 0, full: true,
     snapshot: Some(snapshot), removed: [] }`；
  3. 旧 JSON daemon 返回的 `LibrarySnapshot` → 同 2 的回退；
  4. 若新 daemon 返回 JSON `LibrarySync`（未协商 rkyv 时）也支持解析；
  5. 格式/schema 错误明确报“曲库增量快照版本不一致/格式不支持”。
- 保留 `library_snapshot()` 作为强制完整请求接口。
- `LibrarySnapshot::merge_delta(&mut self, update: LibrarySnapshot,
  removed: &[String])` 放 `api/dto.rs`：
  - 复用/扩展字符串表（新增字符串 append 到现有表，重映射 update 的字符串下标）；
  - 按 `path` 删除 `removed` 行；
  - 按 `path` 替换变更行，新增路径追加；
  - 处理同一路径先删除后重加时 update 优先，以及空 delta。
  - 先实现并单测 DTO 合并，再做 UI 接入。
- 需要 `LibrarySnapshot` 可区分“当前完整快照”与“增量 update”；合并后 UI 依赖的分组
  顺序由 `wall_groups`/专辑排序产生，新增行追加不改变已有行的 path 语义。若未来要求
  合并后与全量快照字节顺序完全一致，可在客户端按相同 comparator 排序后再重建索引。

## UI 接入

`crates/v1vid-ui`：

- `App` 增加 `library_revision: u64`（默认 0）。
- `Message::LibraryLoaded(Result<LibrarySync, String>)`。
- `refresh_library` 在后台调用 `api::library_sync(self.library_revision)`；
  参考 queue poll 加 in-flight/pending 保护，避免并发同步乱序。
- `apply_library`：
  - 记住当前选中曲目的 `path`（如果存在）；
  - `full`：替换 `Arc<LibrarySnapshot>`；
  - 非 full 且 `snapshot` 非空：`Arc::make_mut(&mut self.tracks)` 合并 delta 和
    removed（若 Arc 仍被共享则复制一次）；空 delta 只更新时间/状态或跳过；
  - 更新 `library_revision = sync.revision`；
  - 重建 quality/duration labels、`wall_groups`、说明文字、清理 `variant_choices`；
  - 按 path 重新定位 `selected`，已删除则回退到 0/None；若 `wall_album` 指向已删除专辑，
    清掉打开的专辑状态或让页面显示不存在；
  - 复用现有 `wall_groups`/`refresh_wall_view` 逻辑。
- `lib.rs` 的 album/queue/drawer 继续使用 `LibraryRow`，无需感知增量细节。
- 若旧 daemon 返回 revision 0 全量：`library_revision` 保持 0 或按 sync 更新为 0；
  下次仍全量请求，行为安全。

## lite 接入

`crates/v1vid-lite`：

- IPC worker 在 `run_ipc` 中持有 `library_revision: u64`；
- `send_library(events, since_revision)` 调用 `api::library_sync(since)`，成功时从
  `LibrarySync.revision` 更新 worker 的 revision，并通过
  `Event::Library(Result<LibrarySync, String>)` 发给 UI；
- 初次连接 `since = 0`；失败冷启动重试和 `IpcCommand::RefreshLibrary` 使用当前
  worker revision；
- `LiteApp.apply_library(sync)`：
  - 保存/合并 `Arc<LibrarySnapshot>`（与主 UI 共用 `merge_delta`）；
  - 重建 `row_meta`、`visible`；
  - 若当前列表项被删除，`play_index` 后续会通过 `tracks.row(index)` 安全检查；
  - `Event::Library` 不再传 `Arc<LibrarySnapshot>` 而是 `LibrarySync`。

## 测试与验证

- DB/DTO：
  - schema migration：旧库新增 `library_rev`/`library_state`/`library_deletions`；
  - 单条/批量 upsert、单条/批量 remove 的 revision 单调递增与事务失败不递增；
  - `library_sync(0)` 全量、`library_sync(current)` 空 delta、
    `library_sync(中间版本)` 只返回变化行和墓碑删除；
  - 删除后重加覆盖墓碑；批量操作一次 revision；重开 DB 后 revision 持久；
  - `LibrarySnapshot::merge_delta` 新增/更新/删除/重加/空 delta，客户端合并后集合与
    全量快照后等价；
  - `LibrarySync` JSON/rkyv 往返和损坏字节拒绝。
- 服务端/客户端：
  - `library.snapshot` 无 `since_revision` 时旧 shape 不变；
  - 有 `since_revision` 时 format 4 二进制、JSON 两种路径；
  - 旧 rkyv format 1 和旧 JSON `LibrarySnapshot` 回退；
  - 格式/schema 不匹配、非法 `since_revision`、未来 revision 强制 full；
  - Engine snapshot cache 仍在版本一致时复用、版本变化后刷新。
- UI/lite：
  - 首次全量、后续增量新增/删除/修改后可见列表与标签正确；
  - 选中曲目/手动变体选择在 delta 后按 path 保留；
  - 删除当前专辑/曲目、旧 daemon 回退；
  - 现有 queue/playlist/library 全量测试保持通过。
- 完整验证：
  - `cargo fmt --all --check`
  - `cargo clippy --workspace --all-targets -- -D warnings`
  - `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps -p v1vid-core -p v1vid-ui`
  - `RUSTDOCFLAGS="-D warnings" cargo test --workspace --doc`
  - `cargo test --workspace`
  - `cargo check -p v1vid-core --target x86_64-pc-windows-gnu`
  - `python3 scripts/third-party.py --check`
  - `cargo deny check`
  - `cargo machete --skip vendor`

## 实施顺序

1. schema migration、持久化 revision、tracks upsert/remove 事务和墓碑 + DB 测试；
2. `LibrarySyncData`/delta 查询、`LibrarySync` DTO、rkyv/JSON、`merge_delta` + 单测；
3. protocol format id 4 + handler `since_revision` 分支 + 缓存 full sync payload；
4. `api::library_sync` 与旧 daemon 回退 + 客户端测试；
5. UI `App` revision/merge/选中保留 + 测试；
6. lite worker/UI 接入 + 测试；
7. 文档（AGENTS、`docs/ipc-slimming.md`、本计划状态）与全套验证。


## 落地状态（2026-12-22）

已按上述 7 步完成：

- `db/schema.rs` 增加 `tracks.library_rev`、`library_state`、`library_deletions`
  与索引迁移；`Db::open` 载入持久 revision。
- `db/tracks.rs` 的 upsert/remove 改为事务内分配 revision、维护行版本和墓碑；
  `Db::library_sync(since)` 在同一连接锁内返回 full/empty/delta 数据。
- `api::dto::LibrarySync`（JSON/rkyv）与 `LibrarySnapshot::merge_delta` 已实现，
  包含字符串表重映射、按 path 增删改与 update 优先。
- `library.snapshot` 带 `since_revision` 时返回 `LibrarySync`（rkyv format id 4 /
  schema 1），不带时保持旧 `LibrarySnapshot`；缓存复用全量 sync payload；
  `api::library_sync` 支持旧 format 1 与旧 JSON 回退。
- UI `App` 保存 `library_revision`、合并增量并保留选中项/变体选择、清理已删除
  专辑；刷新请求带 in-flight/pending 合并。lite worker 持有 revision，UI 复用
  `merge_delta`。
- 单测覆盖迁移、持久化、失败回滚、墓碑/重加、full/empty/delta、DTO 合并、
  客户端/服务端格式协商与回退、UI/lite 增量合并且全套验证通过。

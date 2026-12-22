# IPC 载荷瘦身与去 `Value` 中转

生成日期：2026-12-22

本文记录 `v1vid` 控制通道（Unix socket / Windows named pipe）大响应优化的第二阶段设计方案。第一阶段的 `MAX_MESSAGE = 16 MiB`、`Track` 省略未设置可选字段和 `Error::MessageTooLarge` 已于同日落地。

## 目标

- `library.list` 等列表响应不再为每个字段构建 `serde_json::Value` 树。
- 客户端直接把响应结果反序列化成目标类型，不再走
  `from_str::<Response>` → `Value` → `from_value`。
- 为 UI/lite 增加更小的曲库快照 DTO，字段只保留界面、排序、搜索和音质判断实际使用的值。
- 保持现有 JSON 线格式、方法分发表和旧客户端兼容路径；不引入新依赖。

## 当前链路

一次 `library.list` 在改造前经过：

1. `Engine::dispatch` → handler 返回 `Value`（`serde_json::to_value`）
2. `Response { result: Value }` 再次遍历编码
3. 客户端 `Response` 反序列化出 `Value`
4. `serde_json::from_value::<T>` 从 `Value` 构造目标类型

小请求影响不大，但 1510 首曲库的完整 `library.list` 约 1.15 MB，经过 16 MiB 上限和字段省略后仍约 0.77 MB。

## 第一阶段：`Reply` + `RawValue`

### 服务端

- `crates/v1vid-core/Cargo.toml` 为 `serde_json` 启用 `raw_value` feature。
- `ipc/protocol.rs` 增加 `Reply`：
  - `Reply::Raw(Box<RawValue>)`：typed 结果直接序列化为原始 JSON，外层 `Response` 原样嵌入，不构造值树。
  - `Reply::Value(Value)`：暂供未迁移的小 handler 使用。
  - `Reply::Null`：错误响应的 `result: null`。
- `Response.result` 从 `Value` 改为 `Reply`，线格式保持
  `{"id":..,"ok":..,"result":..,"error":..}`。
- `ipc/unix.rs`、`ipc/windows.rs`、`ipc/stub.rs` 的 `serve` handler 返回 `Result<Reply>`。
- `Engine::dispatch` 返回 `Result<Reply>`；暂未迁移的 `handle_*` 用 `.map(Reply::from)` 包装。

优先迁移：

- `library.list` / 新增 `library.snapshot` 直接 `Reply::typed(&...)`
- 后续按需迁移 `player.queue`、`player.state`、`lyrics.get`、`playlist.get`、`output.sinks`、`dac.*`

### 客户端

- `ipc::request_with_timeout` 改为泛型
  `T: serde::de::DeserializeOwned`。
- 响应信封只借用 `&RawValue` 定位 `result`，随后直接
  `serde_json::from_str::<T>(raw.get())`，不构建 `Value` 树、不复制结果字符串。
- `api::client::get<T>` 直接调用泛型请求；`send` 用 `IgnoredAny` 跳过结果。
- `api::client::call` 只保留给极少数读取动态结构的小接口。
- `daemon::open` 继续使用返回 `Value` 的 `ipc::request` 包装，行为不变。

## 第二阶段：`library.snapshot` 字段与结构瘦身

### 方法兼容策略

旧版 `/usr/bin/v1vid` 仍期望 `library.list` 返回 `Vec<Track>`。为避免新旧二进制混用时出现解析错误：

- `library.list` 保留原响应形状，继续服务 `ctl list` 和旧客户端；
- 新增 `library.snapshot` 给 UI/lite 使用；
- `library.list` 自身也改为 `Reply::typed(&Vec<Track>)`，旧客户端仍能读到同样的 JSON 数组。

### 快照结构

`api/dto.rs` 新增：

```rust
LibrarySnapshot {
  strings: Vec<String>,
  tracks: Vec<LibraryTrack>,
}
```

`LibraryTrack` 行内保存唯一路径和标题，重复文本用 `u32` 下标引用 `strings`：

- 保留字段：`path`、`title`、`artist`、`album`、`album_artist`、`track_no`、`disc_no`、`duration_ms`、`bitrate`、`sample_rate`、`channels`、`codec`、`cover_path`、`size`、`media_path`
- 省略字段：`id`、`year`、`genre`、`mtime`、`replaygain_*`、`lufs*`、`album_lufs*`、`cue_start_ms`、`cue_end_ms`

`size` 保留是因为 `variant.rs::quality_rank` 用作音质排序的 tie-break；`media_path` 保留是因为 UI 搜索需要匹配 CUE 媒体文件名。

### 转换位置

- `LibrarySnapshot::from_tracks(Vec<Track>)`：收集字符串表并生成行。
- `LibraryRow<'a>` / `LibrarySnapshot::row`/`rows`：UI/lite 持有 `Arc<LibrarySnapshot>`，按需借用行并解析字符串表下标，不再构造 `Vec<Track>`（原 `into_tracks()` 已删除）。
- `engine/handlers/library.rs::library_snapshot`：数据库 `list_tracks()` → 快照 → `Reply::typed`。
- `api/client.rs::library_snapshot`：泛型请求直接解析快照。
- `ui/src/app/services/library.rs::refresh_library` 与 `lite/src/worker.rs::send_library` 改调新接口。

后续可选优化：

1. ~~`Db` 直接查询 `LibraryTrack` 行~~（已落地：`Db::library_snapshot` 直接查询快照列并在遍历时填字符串表；`Engine` 按 `Db::library_revision` 缓存 JSON/rkyv 编码结果，upsert/remove 递增 revision，仅响度更新不失效缓存）；
2. ~~UI/lite 改为持有摘要类型/共享字符串表~~（已落地：`App.tracks`/`LiteApp.tracks` 为 `Arc<LibrarySnapshot>`，通过 `LibraryRow` 借用读取，删除 `into_tracks()`）；
3. 若解析耗时仍是瓶颈，再把大响应帧切换为长度前缀的 MessagePack/postcard（rkyv 已完成试点并接入 `library.snapshot`）。

## 验证

- 协议单元测试：`Reply::Raw` 不被二次转义、错误响应 `result: null`、
  客户端能解析 typed 结果和 null 结果。
- DTO 单测：重复字符串只入表一次、空值省略、`LibraryRow` 解析 UI 所需字段。
- 既有测试：`cargo fmt --all --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo doc --no-deps`、`cargo test --workspace`、Windows 目标 `cargo check -p v1vid-core --target x86_64-pc-windows-gnu`。


## 落地结果（2026-12-22）

- 已按上述方案落地 `Reply`/`RawValue`、泛型客户端解析、`LibrarySnapshot` 与
  `library.snapshot`；`library.list` 保留完整的 `Vec<Track>` 形状。
- 当前 1510 首曲库上，原始 `library.list` 约 1.15 MB，省略未设置字段后约
  0.77 MB，新的 `library.snapshot` 约 0.57 MiB（597 KB 左右）。
- 已通过 fmt、clippy（`-D warnings`）、rustdoc（`-D warnings`）、workspace
  全量测试（core 395 passed / 7 ignored，UI 413 passed / 2 ignored，
  lite 13 passed，stage_headless 37 passed）与 Windows 目标 `cargo check`。


## rkyv 试点数据（2026-12-22）

试点位于临时目录 `/tmp/opencode/rkyv-pilot`，使用真实曲库生成的 1510 首
`LibrarySnapshot`（1922 条 interned strings，JSON 597,443 字节），`rkyv 0.8.18`
release 构建，200 次中位数。

显式格式特性：

```toml
rkyv = { version = "0.8", default-features = false, features = [
    "std", "bytecheck", "little_endian", "pointer_width_32", "unaligned",
] }
```

### 体积

| 编码 | 字节数 | 相对 JSON |
|------|--------|-----------|
| 当前 JSON | 597,443 | 100% |
| rkyv `aligned` | 494,944 | 82.8% |
| rkyv `unaligned` | 445,110 | 74.5% |

`unaligned` 版本根对齐为 1，可直接校验/访问从 socket/pipe 读到的普通字节缓冲，
不需要再复制到 `AlignedVec`；IPC 场景建议选它。注意格式特性会改变字节布局，
生产代码必须固定 `rkyv` 版本和这些 feature，不能依赖 workspace 其他 crate 的默认值。

### 耗时（毫秒，中位数）

| 操作 | JSON | rkyv |
|------|------|------|
| 编码 | 0.658 | 0.101（约 6.5× 快） |
| 反序列化为 owned 结构 | 1.583 | `access` 校验 0.303 + owned 反序列化 0.200 |
| 校验后零拷贝扫描 | — | 0.309（含校验，约 5.1× 快于 JSON 解码） |
| 解码并还原成 UI owned 行（含字符串查找/克隆） | 1.858 | 0.769（校验 + 反序列化 + 还原，约 2.4× 快） |

试点的 `into_owned` 模拟旧版 `into_tracks` 的字符串表还原：索引还原成
`String` 并构造 owned 行。当前 UI/lite 已改为持有 `Arc<LibrarySnapshot>` 并用
`LibraryRow` 借用读取，不再走 `Vec<Track>` 还原；若未来进一步直接消费 rkyv
archived 行或长期持有 archived buffer，可再拿到额外的零拷贝收益。

### 接入时还需要什么

1. **帧格式**：rkyv 字节可能含换行，不能继续用 `
` 分隔；需要长度前缀帧，例如
   `[u32 len][u8 format/version][payload]`，并保留 `MAX_MESSAGE` 上限。
2. **版本握手/格式标记**：rkyv 不是自描述格式，必须加协议版本或格式字节；版本不匹配
   时明确报错，不能把字节交给错误布局解码。保留 JSON 给 `ctl`/调试/旧客户端更稳妥。
3. **校验**：接收侧先 `rkyv::access::<Archived... , Error>(&bytes)`（`bytecheck`），
   不直接 `access_unchecked`；本地 socket 仍按不可信输入处理。
4. **DTO 派生**：给 `LibrarySnapshot`/`LibraryTrack` 加 rkyv derive，或维护独立
   archived mirror；当前字段里 `Vec`、`String`、`Option<u32>`、`u64` 都原生支持。
5. **真实 UI 零拷贝**：当前 UI/lite 已持有 `Arc<LibrarySnapshot>` 并借用
   `LibraryRow`；若进一步持有 rkyv archived buffer 或借用切片，可省掉 owned
   `LibrarySnapshot` 反序列化，但分组/排序仍会分配 `SongKey`。
6. **依赖登记**：新增 `rkyv` 后更新 `THIRD_PARTY_NOTICES.md`/`deny.toml` 依赖策略。

### 试点结论

rkyv 是三者里最符合当前 Rust-only、无外部 schema 编译器路线的选择：体积约少
25%，编码快约 6.5×，校验 + 零拷贝读取约 5×，并且 `unaligned` 适合现有字节流。
但它需要把传输帧从换行 JSON 改成带长度/版本前缀的二进制帧，且真正零拷贝还要 UI
配合持有归档缓冲。若只是想让当前 `library.snapshot` 从 0.57 MiB 再小一点，收益不足以
抵消协议帧改动；若要把大响应做成长期零拷贝 IPC，则 rkyv 是合适方向，建议只在
`library.snapshot` 这类大响应上试点，保留 JSON 控制面与回退路径。

完整接入计划（帧格式、协商/回退、各文件改动和测试清单）见 `docs/rkyv-ipc-plan.md`，第一版已于 2026-12-22 落地（`library.snapshot` 的 `format = "rkyv"` 二进制帧路径）。


## 扩展：`player.queue` 与 `playlist.get`（2026-12-22）

- `player.queue`：
  - 请求 `{"format":"rkyv"}` 时返回 format id 2 的二进制帧，payload 为
    rkyv 编码的 `LibrarySnapshot`（与 `library.snapshot` 同一紧凑行结构）。
  - 缺省请求继续返回旧客户端的 `Vec<Track>` JSON，由 `Reply::typed` 直接序列化。
  - 新客户端 `api::player_queue()` 请求 rkyv；旧 daemon 返回 JSON 时解析为
    `Vec<Track>` 并转成 `LibrarySnapshot` 回退。
- `playlist.get`：
  - 请求 `{"format":"rkyv"}` 时返回 format id 3 的二进制帧，payload 为
    `PlaylistSnapshot`：内嵌 `LibrarySnapshot` 保存存在曲目的摘要行，`entries`
    按歌单顺序保存 `path` 与可选 `LibraryTrack` 下标（缺失文件保留 `path`、下标为空）。
  - 缺省请求继续返回旧 `Vec<PlaylistEntry>` JSON。
  - 新客户端 `api::playlist_get(id)` 请求 rkyv；旧 daemon 返回 JSON 时解析
    `Vec<PlaylistEntry>` 并转成 `PlaylistSnapshot` 回退。
- UI/lite：
  - `App.queue` / `LiteApp.queue` 改为 `Arc<LibrarySnapshot>`；
    `open_playlist_entries` / `playlist_entries` 改为 `Arc<PlaylistSnapshot>`。
  - 队列和歌单视图改用 `LibraryRow` / `PlaylistRow` 借用读取，缺失文件路径
    保持为空 track 的 `PlaylistRow`。
- 测试覆盖 queue/playlist 的 rkyv 往返、legacy JSON 回退、格式不匹配报错和
  缺失文件条目；覆盖 UI/lite 队列与歌单渲染/交互路径。


## 扩展：`since_revision` 增量同步（2026-12-22）

- **协议**：仍复用 `library.snapshot`。不带 `since_revision` 时响应保持
  `LibrarySnapshot`（独立 JSON / format id 1），旧客户端不变；带
  `since_revision` 时响应改为 `LibrarySync`，rkyv 使用 format id 4 / schema 1：
  ```rust
  struct LibrarySync {
      revision: u64,
      full: bool,
      snapshot: Option<LibrarySnapshot>, // 全量或仅变更行
      removed: Vec<String>,              // 删除路径墓碑
  }
  ```
  `full = true` 返回完整库；`full = false, snapshot = Some(rows)` 返回增量行；
  空增量 `snapshot = None, removed = []`；仅删除时 `snapshot = None` 且
  `removed` 非空。`since_revision = 0`、非法/未来 revision 按全量。
- **持久化 revision**：SQLite 新增 `tracks.library_rev`、`library_state(id=1,
  revision)` 与 `library_deletions(path, revision)`。`upsert_track` /
  `upsert_tracks` 和 `remove_track_by_path` / `remove_tracks_by_paths` 在事务内
  分配一次新 revision、写行 revision 和维护墓碑；批量全失败回滚且不推进
  revision；重新添加路径清除墓碑；响度字段更新不推进 revision。
- **查询与缓存**：`Db::library_sync(since)` 在同一连接锁内读取当前 revision、
  过滤 `library_rev > since` 的行和 `revision > since` 的墓碑；`Engine` 的
  `LibrarySnapshotCache` 同时缓存全量快照和全量 `LibrarySync` 的 JSON/rkyv
  payload，`since_revision = 0` 直接复用。
- **客户端/UI/lite**：`api::library_sync(since)` 解析 format 4；旧 daemon
  返回的 format 1 rkyv 或 JSON `LibrarySnapshot` 转为
  `full = true, revision = 0` 回退。`LibrarySnapshot::merge_delta` 扩展字符串表
  并按 path 删除/原位替换/追加，update 优先于同路径删除。UI 的 `App` 保存
  `library_revision`，刷新请求带 in-flight/pending 保护；应用增量后重建缓存标签、
  `wall_groups`、可见索引，按 path 保留选中项和手动变体选择，清理已删除专辑的
  展开状态。lite worker 持有 revision，`LiteApp` 用同一 `merge_delta` 合并。
- **测试**：覆盖旧库迁移、revision 持久化/批量一次递增/失败回滚、删除墓碑与
  重新添加清理、full/empty/delta/未来版本查询、`LibrarySync` JSON/rkyv 往返与
  损坏字节、`merge_delta` 字符串重映射/增删改/update 优先、handler 协商与缓存、
  客户端旧格式回退、UI/lite 增量合并与选中/变体保留。


## 后续优化：rkyv 缓冲复用、fuzz 与 UI 后台派生（2026-12-22）

- **编码缓冲复用**：`LibrarySnapshot` / `PlaylistSnapshot` / `LibrarySync`
  新增 `to_rkyv_into(&mut Vec<u8>)`，先 `clear` 再调用
  `rkyv::api::high::to_bytes_in`，保留调用方容量并去掉 `rkyv::to_bytes`
  的 `AlignedVec` 临时分配与 `into_vec()` 二次复制；`to_rkyv()` 复用同一路径。
- **响应/传输少复制**：`Reply::Binary` payload 改为 `Arc<Vec<u8>>`，新编码
  的 `Vec` 直接移入 `Arc` 而不是复制成 `Arc<[u8]>`；Unix socket / Windows
  named pipe 的 `write_response` 直接写 11 字节栈头 + payload 切片，不再构造
  整帧 `Vec` 复制大响应。线格式仍是 `V1RK` 头 + rkyv payload，完全兼容。
- **fuzz**：新增 `rkyv_ipc` libFuzzer target，对任意输入尝试三类 DTO 的
  `from_rkyv`，成功时经复用缓冲重编码往返、遍历行字符串表并对 `LibrarySync`
  做 `merge_delta` 的越界下标/重复路径/墓碑合并，结果再次编码校验；
  `fuzz/corpus/rkyv_ipc/` 提供有效 snapshot/sync/playlist seeds。
- **UI 后台派生数据**：`services/library.rs` 新增 `LibraryPrepared` /
  `LibraryDerived`。曲库刷新在 worker pool 内完成 `api::library_sync`、
  delta 合并（在后台克隆当前快照，不修改 UI 正在用的 Arc）、
  `quality_labels`、`duration_labels`、`wall_groups` 和 summary 构建；
  `Message::LibraryLoaded` 返回准备好的数据，UI 线程只交换结果、按 path
  恢复选中、清理已删除的 variant/album 状态并刷新可见布局。若刷新期间切换
  了 `WallFacet`，apply 只对已分好的组调用 `sort_wall_groups` 重排；
  切换 facet 本身也复用现有组而非重新分组。

# v1vid 模块拆分与解耦方案

- 状态：已完成（阶段 1–5 全部收口；最终功能回归通过）
- 日期：2026-11-14 创建，2026-11-15 收口
- 基线提交：`e407917`（方案创建；代码基线 `5cf8e9a`）
- 代码收口提交：`05a8966`（阶段 5 文档收口；实际以 `git log -1` 为准）
- 适用范围：`crates/v1vid-core`、`crates/v1vid-ui`、`crates/v1vid`

本文描述职责边界、目标模块结构和迁移顺序。截至收口，阶段 1–5 的核心拆分均已完成，功能回归确认无影响；剩余项只作为可选优化。每一步都保持可编译、可测试、可回滚。

## 0. 执行进展（2026-11-15）

已提交的纯移动/拆分：

| 提交 | 内容 | 结果 |
|---|---|---|
| `9b2350e` | `QueueState` → `player/queue.rs` | 队列状态与测试独立 |
| `7a7b2a8` | 混音/ring 辅助 → `player/mix.rs` | 淡化与阻塞推入独立 |
| `c78042b` | 专辑分组 → `ui/library.rs` | `app.rs` 减少约 96 行 |
| `230c736` | 封面提取 → `scan/cover.rs` | `scan.rs` 607 → 444 行 |
| `29f7372` | 取色/毛玻璃 → `app/theme.rs` | 主题状态独立 |
| `45e6430` | 设备页 → `app/view/device.rs` | 展示与动作开始分离 |
| `1fa509e` | 播放页 → `app/view/player.rs` | 歌词面板独立 |
| `0bdbda7` | 曲库入口/专辑页 → `app/view/album.rs` | 专辑视图独立 |
| `2c645be` | 封面墙 → `app/view/wall.rs` | 墙布局/交互独立 |
| `84c4656` | 队列抽屉 → `app/view/drawer.rs` | 抽屉与歌单界面独立 |
| `3b5abf8` | 消息路由 → `app/update.rs` | 顶层 `match` 独立 |
| `eb245f2` | 窗口外壳 → `app/view/shell.rs` | 顶/底栏、搜索、页面组装独立 |
| `1757919` | 设备动作 → `app/services/device.rs` | DAC 动作独立 |
| `f91bd21` | 队列/歌单动作 → `app/services/playlists.rs` | 歌单动作独立 |
| `913f7c9` | 播放控制 → `app/services/playback.rs` | 传输动作独立 |
| `c1422ae` | 曲库动作 → `app/services/library.rs` | 刷新/筛选/专辑播放独立 |
| `de8eaf3` | `Message`/歌单 DTO → `app/message.rs` | 消息与 DTO 独立 |
| `f3d7325` | 统一刷新 → `app/services/session.rs` | 轮询与主题刷新独立 |
| `f71c368` | UI prefs → `app/prefs.rs` | `ui.json` 读写独立 |
| `b4c9d62` | 格式化 → `app/format.rs` | 模式字符串与 `format_ms` 独立 |
| `e363bd7` | 共享枚举 → `app/types.rs` | `View`/`BarSide`/`DacField`/`DrawerTab` 独立 |
| `cd1cd5e` | 订阅 → `app/subscription.rs` | 定时器/窗口事件独立 |
| `35ebe2f` | 新增 `core/src/api` | 类型化 DTO + client |
| `8fccab3` | UI 使用 core 歌单 DTO | 删除本地重复结构 |
| `ba23d81` | UI services 改走 typed client | 服务层无方法名 |
| `b954ac5` | update/lyrics 改走 typed client；删除 UI ipc 包装 | UI 无方法名 |
| `0a073fa` | `ctl` 改走 typed client | CLI 无方法名 |
| `fef4680` | PCM 输出/CPU 亲和 → `player/{output,cpu}.rs` | 回调与 pinning 独立 |
| `d89dc15` | 解码器 → `player/decode.rs` | Reader/Decoder/响度分析独立 |
| `223fe74` | `Shared` → `player/state.rs` | 播放状态结构独立 |
| `141fd77` | 解码循环/gapless → `player/playback.rs` | run_decoder/play_file 独立 |
| `ae63aa4` | native DSD → `player/native_dsd.rs` | profile/passthrough 独立 |
| `4b00fed` | `engine.rs` → `engine/handlers/*` | dispatch 只剩路由，engine 56 行 |
| `042189b` | `db.rs` → `db/{schema,tracks,playlists,settings}.rs` | 迁移/领域 SQL 分离 |
| `0f6710a` | `main.rs` → `main/daemon/ctl` | 角色入口与 CLI 分离 |

当前行数：

| 文件 | 拆分前 | 当前 |
|---|---:|---:|
| `crates/v1vid-ui/src/app.rs` | 3056 | 155 |
| `crates/v1vid-core/src/player.rs` | 3025 | 454 |
| `crates/v1vid-core/src/engine.rs` | 669 | 56 |
| `crates/v1vid-core/src/db.rs` | 767 | 327（含测试） |
| `crates/v1vid-core/src/scan.rs` | 607 | 444 |
| `crates/v1vid/src/main.rs` | 340 | 30（daemon 95 / ctl 284） |

剩余大文件：`player/native_dsd.rs` 约 940 行、`view/shell.rs` 约 525 行、`player/playback.rs` 约 582 行；它们已经是单一职责，进一步拆分收益递减。

## 1. 目标与非目标

### 目标

1. 把 crate 内部的「上帝模块」拆成职责单一、依赖方向清晰的模块。
2. 降低 UI 与 IPC 协议之间的字符串耦合，建立类型化边界。
3. 让纯逻辑（队列、淡化、分组、DSP 参数计算）可以脱离线程和硬件单独测试。
4. 保持现有功能、IPC 方法名、CLI 行为和用户数据格式不变。
5. 让新功能只需要改一个领域模块，而不是同时改 `app.rs` / `engine.rs` / `player.rs`。

### 非目标

- 不重写播放引擎，不更换 PipeWire/Symphonia/SQLite。
- 不为「解耦」引入大量 trait、泛型或依赖注入框架。
- 不改变 IPC 传输格式（仍是一行一个 JSON）。
- 不改变数据库 schema（除非另有迁移任务）。
- 不追求把所有文件压到相同的行数。

## 2. 拆分前耦合诊断

> 以下行数是方案创建时（`5cf8e9a`）的快照，用于说明问题来源；当前行数见第 0 节。

| 文件 | 行数 | 现有职责 | 耦合表现 |
|---|---:|---|---|
| `crates/v1vid-ui/src/app.rs` | 3056 | `App` 状态、`Message`、`update`、播放/曲库/设备三页、抽屉、搜索、主题、专辑分组 | 33 处直接调用 `ipc::get/request`；35 处 `json!` 字面量；视图、状态变更和协议名混在一起 |
| `crates/v1vid-core/src/player.rs` | 3025 | 播放门面、队列、解码、重采样、gapless/淡化、PipeWire 输出、DSP 回调、native DSD、响度分析入口 | 20+ 个 `Arc<Atomic*>`/`Arc<Mutex<_>>` 平铺在 `Player` 与 `Shared`；解码线程和音频线程共享同一大结构 |
| `crates/v1vid-core/src/engine.rs` | 669 | 一个 `dispatch` 混合曲库、播放、歌单、歌词、DAC | 每个领域的参数校验、持久化、副作用都堆在同一函数 |
| `crates/v1vid-core/src/db.rs` | 767 | tracks、playlists、settings、迁移、行映射 | 一个 `Mutex<Connection>` 承载多种领域方法 |
| `crates/v1vid-core/src/scan.rs` | 607 | 遍历、标签读取、封面提取、DSF 元数据、sidecar 封面 | 扫描流程与标签/封面细节混杂 |
| `crates/v1vid/src/main.rs` | 340 | 角色分发、daemon 组装、`frontend.set`、`ctl` 参数解析 | 进程编排、托盘/监督器接线与 CLI 协议混在一起 |

crate 级依赖方向本身是清楚的：`v1vid` → `v1vid-ui` → `v1vid-core`。问题主要在 crate 内部，以及 UI 直接依赖 IPC 方法名字符串。

### 2.1 具体症状

- `app.rs` 的 `update()` 同时承担消息路由、IPC 调用、状态回写和错误提示；`view()` 同时承担布局、主题和领域分组。
- `player.rs` 中 `Shared` 同时包含播放状态、队列镜像、控制参数和 flush 握手，任何一处改动都要理解全部字段。
- `engine.rs` 的 `dispatch` 是唯一协议入口，新增领域会继续拉长同一个 `match`。
- `db.rs` 的迁移、track 读写、歌单事务、settings 共用一个连接和同一套私有辅助函数。
- UI 本地定义了 `PlaylistSummary`、`PlaylistEntry`、`CreatedPlaylist` 等 DTO，与 core 的响应结构靠约定保持一致，容易漂移。

## 3. 设计原则

1. **先分职责，再谈抽象**：优先用模块和具体类型表达边界，trait 只在真实接缝处引入。
2. **依赖方向单向**：`ui/ctl` → `core::api` → services → domain/adapters；domain 不反向依赖 UI 或进程编排。
3. **稳定外观层**：`Player` 的公开方法、`Engine::dispatch` 的协议名在拆分期间保持不变。
4. **纯逻辑与 IO 分离**：队列、淡化混合、专辑分组、响度计算保持纯函数/纯结构；PipeWire、SQLite、USB、`pw-cli` 是 adapter。
5. **一个模块一个变化原因**：目标单文件 300–800 行；不要为了「小」拆成大量不足 100 行的碎片。
6. **边界用类型**：UI 不直接写 `"player.state"`、`"playlist.add_item"` 这类字符串。
7. **保持公共 API 稳定**：移动代码时通过 `pub use` 重导出，减少下游 import 改动。
8. **每一步可独立回滚**：一次提交只做一类移动或一个领域的拆分。

## 4. 目标结构

### 4.1 `v1vid-core`

> 注（2026-11-24）：下面的树是阶段 4 时的目标结构。之后又做了两处调整，以 `AGENTS.md` 为准：解码层从 `player/decode.rs` 提到 crate 根 `decode/`（含 `aac` / `ape` / `dsd` / `dst` / `wavpack` / `mmap`），根级 `output.rs`（sink 发现与系统默认切换）改名为 `sink.rs`，以免与 `player/output.rs`（音频回调）同名。

```text
src/
  api/                  # 类型化 IPC 边界
    mod.rs
    dto.rs              # 歌单 DTO
    client.rs           # 类型化请求函数

  engine.rs             # Engine 组装 + 薄 dispatch（56 行）
  engine/handlers/
    library.rs
    player.rs
    playlist.rs
    lyrics.rs
    device.rs

  player.rs             # Player 门面、PlayerCommand、Drop
  player/
    state.rs            # Shared
    queue.rs            # QueueState、循环与前进
    mix.rs              # crossfade_mix、push_pcm、pending_frames
    decode.rs           # Reader / Decoder / 响度分析
    playback.rs         # run_decoder、play_file、process_pcm、seek
    output.rs           # run_audio、PipeWire 流、音频回调、DSP 链
    native_dsd.rs       # profile 切换、pw-cli/pactl、DSD 流、端口 link
    cpu.rs              # isolated CPU 亲和

  db.rs                 # Db、open/lock、行映射、测试
  db/
    schema.rs           # SCHEMA + migrate
    tracks.rs
    playlists.rs
    settings.rs

  scan.rs               # scan_roots / ScanReport / 标签读取
  scan/cover.rs         # embedded / sidecar / save / magic
```

依赖约束：

- `player::queue`、`player::mix`、`player::state` 不依赖 PipeWire、Symphonia。
- `decode`（crate 根）不依赖 `player`；`player` 和 `analysis` 都向下依赖它。
- `player::output` 不依赖解码器。
- `player::native_dsd` 只依赖 `dsd`、`hardware_volume` 和外部命令封装。
- `db::tracks/playlists/settings` 只依赖 `Db` 的连接和 `model`，互不直接调用。
- `engine::handlers` 可以依赖服务，服务之间不要循环依赖。

### 4.2 `v1vid-ui`

当前实际结构（`0f6710a`）：

```text
src/
  app.rs                # App 字段、Default、run、模块重导出
  app/
    message.rs          # Message + 歌单 DTO
    update.rs           # 顶层 match，按领域转调
    subscription.rs     # 定时器、窗口大小、拖动事件
    prefs.rs            # ui.json 读写、上次页面
    format.rs           # 模式字符串、format_ms
    types.rs            # View/BarSide/DacField/DrawerTab
    theme.rs            # ensure_palette、accent/background/muted、frost_layer
    services/
      device.rs         # DAC 读取/写入/平衡
      library.rs        # 刷新、扫描、缩略图、过滤、专辑播放
      playback.rs       # 传输、模式切换、seek
      playlists.rs      # 队列与歌单动作
      session.rs        # 统一 poll（播放状态/歌词/主题）
    view/
      shell.rs          # 页面组装、顶/底栏、mini-search
      player.rs
      wall.rs
      album.rs
      device.rs
      drawer.rs
  library.rs            # AlbumGroup、album_groups、wall_groups、wrap
  widgets/              # canvas/frost/glass/palette/icons/wall
```

说明：

- `App` 定义在 `app.rs`（模块根），子模块通过 `impl App` 添加方法。子模块可以访问父模块的私有字段，不需要把字段改成 `pub`。如果以后把 `App` 移到 `app/state.rs`，它就成了兄弟模块，字段需要批量改成 `pub(crate)`；当前不做。
- `Message` 在 `app/message.rs`；歌单 DTO 已下沉到 `core::api::dto`，`app.rs` 只做重导出。`app.rs` 通过 `pub(crate) use` 保持现有导入路径。
- `view/*` 只负责渲染与布局；`services/*` 负责 IPC 调用和状态变更；`update.rs` 只做消息路由。
- 专辑分组和墙排序属于展示逻辑，放在 UI 的 `library.rs`，不下沉到 core。

### 4.3 `v1vid` 二进制

```text
src/
  main.rs               # 只做角色分发和错误映射
  daemon.rs             # Engine + supervisor + tray + frontend.set
  ctl.rs                # CLI 参数 → core::api 调用
  tray.rs               # ksni 菜单
```

### 4.4 依赖方向

```text
v1vid (daemon/ctl/tray)
        │
        ▼
v1vid-ui (app/views/widgets)
        │
        ▼
v1vid-core::api  (typed client + DTO)
        │
        ▼
v1vid-core::engine / player / db / scan
        │
        ▼
adapters: PipeWire, SQLite, ALSA/nusb, filesystem
```

禁止：core 依赖 ui；db 依赖 player；player 依赖 engine；UI 直接依赖 `player` 的内部状态类型。

## 5. 边界契约

### 5.1 稳定外观层

以下接口在拆分期间保持不变：

- `Player` 的全部 `pub fn`：`new/state/load/play_queue/queue/jump_to/next/previous/seek/set_*/play/pause/resume/stop`。
- `Engine::dispatch(method, params)` 的方法名和参数/返回 JSON 形状。
- `v1vid ctl` 的现有子命令。
- 数据库表和文件路径。

### 5.2 新增的类型化 API

在 `v1vid-core/src/api/` 中集中：

```rust
// dto.rs
pub struct PlaylistSummary { pub id: i64, pub name: String, pub count: usize }
pub struct PlaylistEntry { pub path: String, pub track: Option<Track> }
pub struct CreatedPlaylist { pub id: i64 }
pub struct ScanReport { /* 复用现有类型 */ }

// client.rs
pub fn player_state() -> Result<PlayerState>;
pub fn player_play(path: &str) -> Result<()>;
pub fn player_seek(position_ms: u64) -> Result<()>;
pub fn library_list() -> Result<Vec<Track>>;
pub fn playlist_list() -> Result<Vec<PlaylistSummary>>;
pub fn playlist_create(name: &str) -> Result<CreatedPlaylist>;
pub fn playlist_add_item(id: i64, path: &str) -> Result<bool>;
pub fn playlist_play(id: i64, index: usize) -> Result<()>;
pub fn dac_status() -> Result<DacStatus>;
```

实现只是对 `ipc::request` 的薄封装。方法名以常量或函数名集中在一处，UI 和 `ctl` 不再各自拼字符串。返回空结果的写操作统一返回 `Result<()>`。

### 5.3 trait 的使用范围

暂不引入通用 trait。只有满足以下条件才考虑：

- 需要在不启动 PipeWire 的情况下测试音频回调行为（`AudioOutput`）。
- 需要在不打开真实 SQLite 的情况下测试服务编排（`TrackStore`）。
- 出现两个以上真实实现，而不只是「为了 mock」。

如果引入，必须保持音频回调路径无堆分配、无动态分发开销；宁可让回调持有具体类型，也不要为了测试把热路径改成 `dyn`。

## 6. 分阶段计划

### 阶段 1：纯逻辑外移（低风险）——已完成（部分项延后）

已完成：

- `QueueState` → `player/queue.rs`（`9b2350e`）。
- `crossfade_mix`、`pending_frames`、`push_blocking` → `player/mix.rs`（`7a7b2a8`）。
- `AlbumGroup`、`album_groups`、`track_artist`、`wall_groups`、`wrap` → `ui/library.rs`（`c78042b`）。
- `scan.rs` 的封面函数与 sidecar 测试 → `scan/cover.rs`（`230c736`）。

延后：

- ~~`analyze_loudness` / `analyze_loudness_blocks`~~：已完成。把解码层从 `player/decode.rs` 提到 crate 根 `decode.rs`，两个函数移入 `analysis.rs`，`player` 不再再导出它们。现在 `analysis` 和 `player` 是同级，都向下依赖 `decode`，不再有 `analysis → player` 的反向依赖。
- `scan/read.rs`：标签和 DSF 读取仍留在 `scan.rs`，留待后续按需拆分。

验收结果：

- `cargo test -p v1vid-core`（56）与 `cargo test -p v1vid-ui`（9）持续通过。
- 只发生移动，函数逻辑未变；`pub use`/模块可见性保持调用路径。
- 每个主题单独提交。

### 阶段 2：拆 `app.rs`（低风险）——已完成

已完成：

1. `theme.rs`：`ensure_palette`、`palette`、`frost_layer`、`accent/background/muted/text_color`、`theme`（`29f7372`）。
2. `library.rs`：专辑分组、墙排序、过滤（`c78042b`，后续筛选移入 `services/library.rs`）。
3. `view/`：`device`、`player`、`album`、`wall`、`drawer`、`shell`（`45e6430`–`eb245f2`）。
4. `update.rs`、`message.rs`：消息路由与消息/DTO（`3b5abf8`、`de8eaf3`）。
5. `services/`：`device`、`playlists`、`playback`、`library`、`session`（`1757919`–`f3d7325`）。
6. `prefs.rs`、`format.rs`、`types.rs`、`subscription.rs`（`f71c368`–`cd1cd5e`）。

剩余：

- 无。`app.rs` 只保留 `App` 字段与 `Default`、`run` 和模块重导出；App 保持根模块是有意为之（见 4.2）。

验收结果：

- `app.rs` 从 3056 行降到 155 行，低于 400 行目标。
- `Message` 枚举和现有交互不变。
- 由于未做真实桌面冒烟，视图行为目前由现有 9 个 UI 测试和编译检查兜底；阶段 3 前补一次手动冒烟。

### 阶段 3：类型化 API（中低风险）——已完成（待冒烟）

已完成：

- 新增 `core/src/api/{mod,dto,client}.rs`。
  - DTO：`PlaylistSummary`、`PlaylistEntry`、`CreatedPlaylist`；`ScanReport`/`AnalysisStatus` 补 `Deserialize`。
  - client：`player_*`、`library_*`、`playlist_*`、`dac_*`、`lyrics_*`、`frontend_set`、`app_quit`。
- 模式枚举新增 `as_str()`，服务层不再维护 `loop_mode_str` 等字符串函数。
- UI 的所有 IPC 调用改走 `core::api`，删除 `crates/v1vid-ui/src/ipc.rs` 和本地歌单 DTO。
- `ctl` 的所有命令改走同一套 client；`ipc::request` 仅保留在 client 内部。

验收结果：

- UI 与 `ctl` 中不再出现 `"player.*"` / `"playlist.*"` / `"library.*"` / `"dac.*"` 方法名字符串（错误文本除外）。
- `cargo build -p v1vid` 通过；core 56、ui 9 测试通过。
- 尚未做真实 daemon 的 `ctl status/list/play/seek/dac` 冒烟；下一步补。

### 阶段 4：拆 `player.rs`（高风险）——核心拆分完成（待播放回归）

实际顺序（每步一个 commit）：

1. `cpu.rs` + `output.rs`：`isolated_cpus`/`pin_current_thread`、`run_audio`、`OutputData`、`AudioControl`（`fef4680`）。
2. `decode.rs`：`Reader`、`Decoder`、`new_opus_decoder`、`resample_decoded`、`to_stereo`、`DecodedAudio`、`analyze_loudness*`；旧路径通过 `pub use` 保留（`d89dc15`）。
3. `state.rs`：`Shared` 整体移出，字段/方法保持原样（`223fe74`）。
4. `playback.rs`：`run_decoder`、`play_file`、`process_pcm`、`push_pcm`、`seek_to`、`decode_head`、`Flow`、`Pending`、`PlaybackContext`（`141fd77`）。
5. `native_dsd.rs`：`NativeAudioGuard`、`NativeSetup`、`NativeDsdState`、`play_native_dsd`、`native_play`、`setup_native_stream`、`native_tick`、`native_setup`、`find_dsd_sink*`、`sink_card_info`、`set_card_profile`、`build_dsd_format`、`set_port_config`、`link_ports`、`pw_dump`、`pcm_stream_present` 等（`ae63aa4`）。

结果：

- `player.rs` 3025 → 454 行，只保留 `Player` 门面、`PlayerCommand`、控制方法、线程启动和 `Drop`。
- `player/` 下现有 `cpu`、`decode`、`mix`、`output`、`playback`、`queue`、`state`、`native_dsd`。
- `Player` 的公开 API 未变，`Engine` 未改动；core 56、ui 9 测试通过。

未完成/延后：

- `Shared` 没有拆成 `TransportState`/`Controls`/`FlushHandshake` 三组；字段仍平铺。改同步语义收益低、风险高，暂缓。
- `native_dsd.rs` 仍有约 940 行；后续可把 `pw-dump`/端口/link 辅助再拆一层。
- 尚未做真实播放回归：FLAC/MP3/Opus/AAC/DSF、seek、gapless、crossfade、EQ/RG/crossfeed、DSD auto/native。拆的是纯移动，但仍需要一次实际播放确认。
- 解码 smoke test 尚未补；`testdata/` 有 MP3/FLAC 样本可用。

### 阶段 5：拆 `engine.rs` / `db.rs` / `main.rs`（中风险）——已完成

实际完成：

- `engine.rs` 669 → 56 行；`engine/handlers/{library,player,playlist,lyrics,device}.rs` 各自 `impl Engine`，`dispatch` 只按前缀路由。
- 歌单的 `playable_from` 及三个测试移到 `handlers/playlist.rs`；歌词缓存/在线查询移到 `handlers/lyrics.rs`；`resolve_track`/`resolve_paths` 移到 `handlers/player.rs`。
- `db.rs` 767 → 327 行（含测试）；`db/{schema,tracks,playlists,settings}.rs` 分离。迁移仍只有 `Db::migrate` 一个入口，`Db` 与连接仍唯一。
- `main.rs` 340 → 30 行；`daemon.rs`（Engine + IPC + tray + supervisor）和 `ctl.rs`（类型化客户端 + 参数解析）分离，`tray.rs` 不变。

验收结果：

- `cargo build -p v1vid` 通过；core 56、ui 9 测试通过。
- 最终功能回归已通过：UI 页面、播放/DSD、`ctl` 命令均无行为变化。
- `db` 的 9 个歌单/迁移测试随模块移动后全部通过。

## 7. 回归清单

自动：

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets
cargo test -p v1vid-core
cargo test -p v1vid-ui
cargo build
cargo build --release
```

手动（按阶段取用）：

- 扫描、搜索、列表/墙、专辑页。
- FLAC/MP3/Opus/AAC/DSF 播放、seek、上一首/下一首、循环、gapless、crossfade。
- 暂停/继续/停止、PCM 音量、native DSD 硬件音量。
- EQ/ReplayGain/crossfeed 开关与 config 持久化。
- 歌词加载、歌词层 overlay/background、tray 开关。
- 队列抽屉、保存队列、新建/删除歌单、加入/移除、播放缺失文件。
- 设备页读取、停止状态下的 DAC 写入与回读。
- `ctl quit` 干净退出。

## 8. 风险与对策

| 风险 | 对策 |
|---|---|
| 大范围移动造成 review 困难和冲突 | 每次只移动一个主题；纯移动与逻辑改动分开提交 |
| 音频线程共享状态拆分后出现时序/可见性问题 | 保持原有 `Arc` 与原子序不变；先分组字段，不改同步语义；逐字段对照 |
| 回调路径引入分配或动态分发 | `output.rs` 保持具体类型；DSP 仍在回调内直接调用；禁止 `Box<dyn>` |
| UI 子模块访问私有字段导致隐私边界模糊 | 字段保持私有；只在 `app` 子模块内 `impl App`；跨 crate 只走 `api` |
| 类型化 API 变成新的 god module | client 按领域分组；DTO 与 client 分文件；不把业务逻辑放进 client |
| 测试覆盖不足，拆分后回归靠手测 | 阶段 1/2 依赖现有测试；阶段 4 前补解码 smoke test；阶段 5 逐方法冒烟 |
| 过早抽象导致代码更复杂 | 阶段 1–3 不引入新 trait；只有出现第二个真实实现时才抽象 |

## 9. 待决问题

1. UI 轮询是否合并为一次批量请求（`player.state` + `player.queue` + `lyrics.get`）？这会改变 IPC 形状，需要在阶段 3 前决定。
2. `Shared` 拆成三组结构后，是否值得把控制参数也收进一个 `Controls` 原子组，还是保持独立原子字段？
3. 是否为 `output` 引入 `AudioOutput` trait 以便无 PipeWire 测试？当前建议：暂不引入，先补纯逻辑测试。
4. 专辑分组是否未来需要 core 侧复用（例如 MPRIS 或 CLI 列表）？当前结论：留在 UI；出现第二个调用方再下沉。（已在 `ui/library.rs` 实现）
5. 阶段 4 是否需要 `testdata` 增加 Opus/AAC/DSF 样本，以覆盖解码分支？

## 10. 收口状态

阶段 1–5 已全部完成并收口：`app.rs` 3056 → 155 行，`player.rs` 3025 → 454 行，`engine.rs` 669 → 56 行，`db.rs` 767 → 327 行（含测试），`main.rs` 340 → 30 行。最终功能回归确认无影响；`cargo fmt --check`、`cargo clippy --workspace --all-targets`、core 56、ui 9、`cargo build -p v1vid` 全部通过。

可选后续（非收口阻塞项）：

1. 拆 `native_dsd.rs` 的 `pw-dump`/端口/link 辅助。
2. 补解码 smoke test（`testdata/` 有 MP3/FLAC 样本）。
3. 评估 `Shared` 字段分组。
4. 功能层面回到 `docs/PROGRESS.md` 第 7 节候选（歌词格式、MPRIS、FTS5 等）。

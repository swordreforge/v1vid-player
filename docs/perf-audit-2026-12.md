# v1vid 性能审计：易优化的性能点

- 日期：2026-12-02
- 范围：`crates/v1vid-core`、`crates/v1vid-ui`
- 目的：找出改动小、收益明确的性能点，先记录，再按顺序实施
- 原则：只做低风险的局部优化，不改架构、不加依赖

## 1. 测量方法

- 用 release 构建，临时测试内计时后移除，不进入仓库。
- 封面墙：5000 首曲目、500 张专辑，`wall_groups` 与 `album_groups` 各调用 100 次取平均。
- 响度曲线：161 个对数频率点，模拟 `draw_loudness` 的逐点调用，100 轮取平均。
- 其余点位为静态分析（调用频率、内层循环、提交语义）。

实测结果：

| 操作 | 实测（release） |
|---|---|
| `wall_groups` / `album_groups`（5000 首，500 专辑） | 0.48 ms / 次 |
| `EqualLoudness::response_db` × 161（逐点重新设计滤波器） | 0.025 ms / 次 |

## 2. 性能点排行

### 2.1 封面墙与专辑页每次重绘都重新分组（优先）

- `view/wall.rs::wall_canvas` 每次渲染调用 `wall_groups(&self.tracks)`。
- `view/album.rs::album_page` 每帧调用 `album_tracks(key)`，内部再次 `album_groups(&self.tracks)` 遍历全库。
- `album_groups` 每首歌克隆专辑名与 key；排序比较器内对每对元素调用 `to_lowercase()`，产生 O(g log g) 次分配。
- 触发频率：每帧重绘一次；鼠标在封面墙移动时约 60 次/秒。
- 估算：5000 首约 0.48 ms/次，即约 3% 单核；2 万首约 2 ms/次，会明显卡顿。
- 修法：把分组结果缓存在 `App`，`apply_library` 时重建；排序键预先小写一次；`album_tracks` 改为查缓存。
- 风险：低。只影响缓存失效时机，不改分组语义。

### 2.2 扫描时每首歌一次 SQLite 自动提交

- `scan.rs` 对每个文件调用 `db.upsert_track`，每次都独立自动提交。
- `schema.rs` 只开了 WAL，`synchronous` 保持默认 FULL，等于每首歌一次 fsync。
- 影响：首次扫描与重扫；1 万首即 1 万次提交。播放不受影响。
- 修法：按批（如 256 首）包一个事务，保持逐文件的错误统计与进度粒度。
- 风险：低。事务期间持有 DB 锁，批次要足够小，避免拖慢 IPC。

### 2.3 响度曲线逐点重新设计滤波器

- `draw_loudness` 对 160 个点各调用 `EqualLoudness::response_db`，每次重新设计两只 shelf，共 322 次含 `powf`/`tan` 的设计。
- 实测 0.025 ms/次，不影响流畅度，但改动极小。
- 修法：每次重绘设计一次，逐点只算幅频。
- 风险：极低。

### 2.4 crossfeed 每采样一次整数取模

- `crossfeed.rs::process` 每采样执行 `(position + MAX_DELAY - delay) % MAX_DELAY`。
- 192 kHz 立体声约 38 万次整数除法/秒。
- 修法：改为条件减法（`position + MAX_DELAY - delay` 恒小于 2×`MAX_DELAY`）。
- 风险：极低。

### 2.5 `player.spectrum` 为取当前曲目复制整个状态

- `engine/handlers/player.rs` 用 `self.player.state().track`，`state()` 会克隆整个 `PlayerState`。
- 修法：增加只读 `current_track()` 访问器。
- 风险：极低。

## 3. 检查过、确认没有问题的

- 频谱 FFT 是预计算旋转因子的 radix-2，不是朴素 DFT；分析在后台线程并带内存缓存。
- 音频回调路径（EQ、动态段、响度补偿、交叉馈送）是无分配内层循环，控制率计算每 32 帧一次。
- 毛玻璃底图落盘缓存；`.wv` / `.ape` 走 mmap；DB 有路径/专辑/艺术家索引并开启 WAL。
- IPC 每次新建连接成本在几十微秒量级，不值得做连接池。

## 4. 明确不做

- UI 的 IPC 改为异步队列：改动面大，正常路径已是亚毫秒级。
- 列表虚拟化：需要更换 iced 控件模型，属于重构。
- 解码并行化：瓶颈在 I/O 与重采样，收益不确定。

## 5. 执行记录

| 日期 | 步骤 | 提交 |
|---|---|---|
| 2026-12-02 | 审计文档 | 本提交 |
| 2026-12-02 | 2.1 封面墙分组缓存 | 待填 |
| 2026-12-02 | 2.2 扫描批量提交 | 待填 |

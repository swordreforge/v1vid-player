# IPC rkyv 缓冲复用 / fuzz / UI 后台派生数据计划

生成日期：2026-12-22

## 目标

接在 `rkyv` 大响应、曲库增量和 `player.queue` / `playlist.get` 迁移之后，补齐三项后续：

1. **rkyv 缓冲复用与零拷贝写出**：去掉 `AlignedVec -> Vec -> Arc<[u8]> -> 帧缓冲`
   的多重复制，提供可复用编码缓冲入口。
2. **fuzz 覆盖**：给 rkyv DTO 解码、重编码和 `merge_delta` 增加 libFuzzer 目标，
   让畸形二进制不能 panic / OOM / 破坏不变量。
3. **UI 后台派生数据**：把曲库刷新后的标签、专辑/歌曲分组等派生工作放到后台
   工作线程，UI 线程只做交换与状态收尾。

不新增依赖，不改变现有 JSON/旧客户端兼容路径。

## 1. rkyv 缓冲复用

### 编码侧

`crates/v1vid-core/src/api/dto.rs` 中 `LibrarySnapshot`、`PlaylistSnapshot`、
`LibrarySync` 的 `to_rkyv` 目前走 `rkyv::to_bytes`，返回 `AlignedVec` 后再
`into_vec()`（`AlignedVec::into_vec` 会重新分配并复制整份字节）。

- 新增 `to_rkyv_into(&self, buffer: &mut Vec<u8>) -> Result<()>`：
  - `buffer.clear()` 后使用 `rkyv::to_bytes_in::<_, Error>(self, &mut *buffer)`；
  - 保留调用方容量，不产生 `AlignedVec` 中间物；
  - `to_rkyv()` 改为新建 `Vec` 并调用 `to_rkyv_into`。
- 测试：填充/预分配一个缓冲后连续编码不同 DTO，验证内容被整体替换、容量复用、
  `to_rkyv` 与 `to_rkyv_into` 字节一致、解码往返等价。

### 协议与传输

- `Reply::Binary` 的 payload 从 `Arc<[u8]>` 改为 `Arc<Vec<u8>>`：
  - `Reply::binary` 接受 `impl Into<Arc<Vec<u8>>>`；`Vec` 直接移动进 `Arc`，
    不再复制字节到新的 `Arc<[u8]>` 分配；
  - `Engine` 快照缓存持有 `Arc<Vec<u8>>`，每次响应只克隆 `Arc`。
- `ipc/protocol.rs` 新增 `encode_binary_header(format, schema, payload_len)`
  复用原有长度上限/`u32` 检查；`encode_binary_frame` 保留并复用它（供单测/工具）。
- Unix 与 Windows 的 `write_response` 对 Binary 响应：
  - 先写 11 字节栈头，再直接写 payload 切片，不再构造整帧 `Vec` 并复制大 payload；
  - JSON 路径保持原有序列化 + 换行；
  - 错误行为不变，错误信封仍为 JSON。
- 兼容性：帧线格式不变（`V1RK` + format + schema + length + payload），旧客户端
  和旧 daemon 无需改动。

## 2. fuzz 覆盖

新增 libFuzzer target **`rkyv_ipc`**（`fuzz/fuzz_targets/rkyv_ipc.rs`）：

- 输入任意字节，分别尝试：
  - `LibrarySnapshot::from_rkyv`
  - `LibrarySync::from_rkyv`
  - `PlaylistSnapshot::from_rkyv`
- 解码成功时：
  - 用 `to_rkyv_into` 重编码到复用缓冲，再解码验证基本信息/字节稳定；
  - 遍历 `LibrarySnapshot::rows` / `PlaylistSnapshot::rows`，确保字符串表越界不 panic；
  - `LibrarySync` 的 `snapshot` 作为 delta 和 `removed` 合并到空/自身快照，
    合并结果再次编码/解码，验证 `merge_delta` 对恶意下标、重复路径和墓碑是全域函数。
- 在 `fuzz/Cargo.toml` 注册 `[[bin]] rkyv_ipc`，加入 `scripts/fuzz.sh` 目标列表与
  `fuzz/README.md` 说明。
- 增加小型有效 seed corpus（`fuzz/corpus/rkyv_ipc/`），避免随机字节永远进不了
  校验成功分支。
- 不依赖网络/文件；不需要额外 crate。

## 3. UI 后台派生数据

`crates/v1vid-ui` 当前在 UI 线程的 `apply_library` 内重建：

- `quality_labels`（每首 `quality_label` 格式化）；
- `duration_labels`（每首 `format_ms`）；
- `wall_groups`（按专辑聚合、按歌曲分组、排序与小写键）；
- `library_summary`。

### 后台准备

`app/services/library.rs` 新增：

```rust
pub(crate) struct LibraryDerived {
    pub(crate) quality_labels: HashMap<String, String>,
    pub(crate) duration_labels: HashMap<String, String>,
    pub(crate) wall_groups: Vec<AlbumGroup>,
    pub(crate) facet: WallFacet,
    pub(crate) summary: String,
}

pub(crate) struct LibraryPrepared {
    pub(crate) revision: u64,
    pub(crate) tracks: Option<Arc<LibrarySnapshot>>,
    pub(crate) derived: Option<LibraryDerived>,
}
```

- `refresh_library` 捕获当前 `Arc<LibrarySnapshot>`、revision、`wall_facet`，在
  `background::task` 中调用 `api::library_sync` 后执行 `prepare_library`：
  - full：直接使用返回快照；
  - delta：在后台 `(*current).clone()` 后 `merge_delta`（不阻塞 UI，也不修改 UI
    正在使用的快照）；
  - 空 delta：`tracks = None, derived = None`，只更新 revision；
  - 有变化：构建标签、`wall_groups` 与 summary 后随消息返回。
- `Message::LibraryLoaded` 改为携带 `Result<LibraryPrepared, String>`。
- UI `apply_library` 只做：
  - 换入新 `Arc<LibrarySnapshot>`（若有）；
  - 换入后台算好的标签/分组/summary（若 facet 已变化，仅对现有组 `sort_wall_groups`
    重排，不重新分组）；
  - 按 path 恢复 `selected`，清理 `variant_choices`（空 map 时跳过路径集合扫描）
    和已删除专辑的打开状态；
  - `refresh_wall_view` 并更新状态文字。
- `library.rs` 把 `wall_groups` 拆为 `album_groups` + `sort_wall_groups`，`AlbumGroup`/
  `AlbumSongGroup` 派生 `Debug, Clone`；切换 `wall_facet` 直接重排已有分组，不重做
  歌曲分组。
- 所有现有测试保留并适配 `prepare_library`；新增测试验证派生数据在后台结果中
  正确生成、delta 准备不修改当前快照、空 delta 不重建派生数据、facet 在结果返回
  前变化时 apply 仍得到正确分组。

## 4. 验证

- `cargo fmt --all --check`
- `cargo clippy --workspace --all-targets -- -D warnings`
- `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps -p v1vid-core -p v1vid-ui`
- `RUSTDOCFLAGS="-D warnings" cargo test --workspace --doc`
- `cargo test --workspace`
- `cargo check -p v1vid-core --target x86_64-pc-windows-gnu`
- `python3 scripts/third-party.py --check`
- `cargo deny check`
- `cargo machete --skip vendor`
- `cargo check --manifest-path fuzz/Cargo.toml --bin rkyv_ipc`（若环境有 libFuzzer 依赖）
- 更新 `AGENTS.md`、`docs/ipc-slimming.md`、`docs/rkyv-ipc-plan.md`、`docs/PROGRESS.md`
  与本计划状态。


## 落地状态（2026-12-22）

已完成三项：

- `LibrarySnapshot`/`PlaylistSnapshot`/`LibrarySync::to_rkyv_into` + `to_rkyv`
  复用调用方 `Vec` 容量；`Reply::Binary` payload 改 `Arc<Vec<u8>>`，传输层
  直接写帧头与 payload；新增缓冲复用与传输往返测试。
- 新增 `rkyv_ipc` fuzz target、`fuzz/Cargo.toml` 注册、`scripts/fuzz.sh`
  列表、README 说明和有效 seed corpus；`cargo check --manifest-path
  fuzz/Cargo.toml --bin rkyv_ipc` 已通过。
- UI 曲库刷新在后台 `prepare_library` 中合并 delta 并派生
  `quality_labels`/`duration_labels`/`wall_groups`/summary，`LibraryLoaded`
  携带 `LibraryPrepared`；apply 做交换与选中/变体保留，facet 在途变更时
  `sort_wall_groups` 重排；`set_wall_facet` 也复用已分组数据。现有测试与新增
  派生/增量/facet 测试通过。

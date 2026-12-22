# rkyv 大响应试点接入计划

生成日期：2026-12-22

## 目标与边界

把已验证的 rkyv 试点接到 `library.snapshot` 这一条大响应上：

- 控制面、参数和小响应继续使用现有换行分隔 JSON。
- 只有显式请求 `format: "rkyv"` 的 `library.snapshot` 返回长度前缀二进制帧。
- 旧 daemon 忽略未知 `format` 参数、仍返回 JSON 快照；新客户端兼容 JSON 回退。
- 旧客户端（包括 `/usr/bin/v1vid`、`ctl list`）完全不感知新路径。
- 第一版客户端拿到二进制后仍反序列化为 `LibrarySnapshot` 再还原
  `Vec<Track>`；不立即改 UI 持有 archived 缓冲，后续再评估零拷贝 UI 路径。

试点数据见 `docs/ipc-slimming.md`：当前 1510 首曲库 JSON 597,443 B，rkyv
`unaligned` 445,110 B；编码约 6.5×、校验 + 零拷贝读取约 5.1×、校验 +
反序列化 + owned 还原约 2.4×。

## 1. 二进制响应帧

只有响应体为二进制时使用以下帧，其他响应保持原 JSON 行格式：

```text
magic        4 bytes   "V1RK"
format       1 byte    1 = rkyv LibrarySnapshot
schema       2 bytes   u16 little-endian，当前 1
length       4 bytes   u32 little-endian，payload 字节数
payload      length    rkyv::to_bytes 输出（unaligned 格式）
```

约定：

- `length` 不超过现有 `MAX_MESSAGE`（16 MiB）；超限返回 `Error::MessageTooLarge`。
- JSON 响应首字节是 `{`，二进制帧首字节是 `V`，客户端可先读首字节分流。
- 错误响应仍走 JSON 错误信封；客户端即使请求 rkyv，也能读到 JSON 错误。
- `schema` 与 rkyv 格式特性版本绑定：变更 DTO 布局、`rkyv` 格式 feature 或
  `format` 值时递增，不兼容时给出“快照格式版本不匹配，请更新 v1vid”的明确提示。
- 不新增 `Response.id` 到二进制头：当前每个连接一问一答，响应帧已由请求上下文确定；
  若后续支持连接复用再在帧头补 id。

## 2. 协商与兼容矩阵

请求示例：

```json
{"id":1,"method":"library.snapshot","params":{"format":"rkyv"}}
```

| client \ daemon | 新 daemon | 旧 daemon |
|---|---|---|
| 旧 client | 继续调用 `library.list` 或无 `format` 的 `library.snapshot`，得到原 JSON | 原行为 |
| 新 client | 请求 `format=rkyv`，收到 `V1RK` 帧并校验 | 旧 daemon 忽略 `format`，返回 JSON 信封；客户端检测首字节 `{` 后按 JSON 解析 |

客户端解析逻辑：

1. 收到首字节 `{`：走现有 `ResponseView` + `LibrarySnapshot` JSON 路径。
2. 收到 `V1RK`：解析并校验帧头，检查 `format`/`schema`；校验 `length` 上限后
   交给 `rkyv::access`（`bytecheck`）并转换为 `LibrarySnapshot`。
3. 其他前缀、截断、超限、版本不匹配：返回明确的 `Error::Ipc`，不尝试盲解。

## 3. 改动清单

### 3.1 依赖与许可

- `crates/v1vid-core/Cargo.toml`
  ```toml
  rkyv = { version = "0.8", default-features = false, features = [
      "std", "bytecheck", "little_endian", "pointer_width_32", "unaligned",
  ] }
  ```
  固定 `default-features = false` 和格式 feature，避免 workspace 依赖合并改变布局；
  `Cargo.lock` 更新。
- 依赖变更后重新生成 `THIRD_PARTY_NOTICES.md` / `crates/v1vid-ui/src/dependencies.rs`，
  检查 `deny.toml`（rkyv 及 `rancor`、`bytecheck`、`ptr_meta`、`rend`、`munge`
  等传递依赖的 SPDX 与告警策略）。
- 验证 `cargo deny check`、`cargo machete --skip vendor`。

### 3.2 DTO 与 rkyv 编解码

- `crates/v1vid-core/src/api/dto.rs`
  - 给 `LibrarySnapshot`、`LibraryTrack` 派生
    `rkyv::Archive`、`rkyv::Serialize`、`rkyv::Deserialize`（与 serde derive 用别名区分）。
  - 增加内部编码辅助：
    - `LibrarySnapshot::to_rkyv(&self) -> Result<Vec<u8>>`：`rkyv::to_bytes`。
    - `LibrarySnapshot::from_rkyv(bytes: &[u8]) -> Result<Self>`：先
      `rkyv::access::<rkyv::Archived<LibrarySnapshot>, Error>(bytes)`，再
      `rkyv::deserialize::<LibrarySnapshot, Error>`。
  - 若后续做零拷贝 UI，再暴露借用 archived 行的访问器；第一版不公开 archived 类型。
  - 新增单测：
    - `from_tracks -> to_rkyv -> from_rkyv -> into_tracks` 字段等价；
    - 空快照、空 strings、超长字符串；
    - 截断、随机字节、改坏长度字段均被校验拒绝；
    - JSON 与 rkyv 两条路径还原结果一致。

### 3.3 IPC 协议层

- `crates/v1vid-core/src/ipc/protocol.rs`
  - 常量：`BINARY_MAGIC`、`BINARY_HEADER_LEN`、`BINARY_FORMAT_SNAPSHOT_RKYV = 1`、
    `BINARY_SCHEMA_SNAPSHOT = 1`。
  - `Reply` 增加 `Binary(BinaryReply)`（或等价字段：
    `format: u8, schema: u16, payload: Vec<u8>`）。
  - `Reply::binary(format, schema, payload)` 构造器；JSON 序列化路径遇到 Binary
    不应误写成 `null`（服务端写响应前分流）。
  - 帧编解码共用函数（Unix/Windows 共用）：
    - `encode_binary_frame(format, schema, payload) -> Result<Vec<u8>>`；
    - `decode_binary_header(&[u8; 11]) -> Result<(u8, u16, usize)>`，检查长度上限。
  - 扩展客户端响应解析：
    - 保留现有 `decode_response<T>` 给 JSON 方法；
    - 新增 `RawResponse::{Json(Box<RawValue>), Binary { format, schema, payload }}`
      解析入口，供 rkyv 请求使用（JSON 分支可直接解析错误或回退结果）。
  - 单测：帧头字节布局、长度上限、格式/schema、截断与坏 magic。

### 3.4 Unix socket 传输

- `crates/v1vid-core/src/ipc/unix.rs`、`crates/v1vid-core/src/ipc/mod.rs`
  - `serve` handler 仍返回 `Result<Reply>`；`write_response` 在结果错误或
    `Reply` 非 Binary 时走原 JSON 行，遇到 `Reply::Binary` 时写二进制帧。
  - 新增 `request_raw_with_timeout(method, params, timeout) -> Result<RawResponse>`：
    - 发送请求的代码复用现有 `Request` 构造；
    - 用 `BufReader::fill_buf` 窥探首字节，不消费：
      - `{`：走现有 `read_line_limited` + JSON 响应解析；
      - `V`：`read_exact` 读 11 字节头，校验 magic/format/schema/length，
        再精确读 payload；长度上限用 `MAX_MESSAGE`；
      - EOF/其他：返回明确 Ipc 错误。
  - 现有 `request_with_timeout<T>` 保持 JSON 行为不变；`request()` 包装不变。
  - 客户端 API 需要的二进制入口可以只在 `mod.rs` 导出受控函数，不暴露给 UI 细节。

### 3.5 Windows named pipe 传输

- `crates/v1vid-core/src/ipc/windows.rs`、`crates/v1vid-core/src/ipc/stub.rs`
  - `write_response` 同样在 `Reply::Binary` 时写帧；`FlushFileBuffers` 保留。
  - 读取侧不能继续只按 `\n` 切：新增与 Unix 对等的
    `request_raw_with_timeout` / `read_raw_response`：
    - `PeekNamedPipe` + `ReadFile` 读首字节；
    - JSON：继续读到换行并套现有 `read_line` 上限；
    - Binary：精确读 11 字节头 + `length` 字节 payload；
    - 超时、管道关闭、短读返回明确错误。
  - stub 只保证编译签名对齐（继续返回未实现错误）。
  - Windows 目标需 `cargo check -p v1vid-core --target x86_64-pc-windows-gnu`。

### 3.6 服务端 handler

- `crates/v1vid-core/src/engine/handlers/library.rs`
  - `Engine::library_snapshot` 改为读取 `params`：
    - `format == Some("rkyv")`：`LibrarySnapshot::from_tracks(list_tracks()?)`
      → `to_rkyv()` → `Reply::binary(BINARY_FORMAT_SNAPSHOT_RKYV, BINARY_SCHEMA_SNAPSHOT, bytes)`；
    - 其他/缺省：`Reply::typed(&snapshot)`，线格式与当前完全一致。
  - rkyv 序列化错误映射到 `Error::Other` 或新增专用错误，不让 daemon panic。
  - 仍保留 `library.list`（完整 `Vec<Track>`）给 `ctl` 和旧客户端。

### 3.7 API client 与 UI/lite

- `crates/v1vid-core/src/api/client.rs`
  - `library_snapshot()` 改为发送 `{"format":"rkyv"}` 并调用 `request_raw_with_timeout`：
    - Binary：校验 `format`/`schema`，`LibrarySnapshot::from_rkyv(&payload)`；
    - JSON：按当前 `LibrarySnapshot` 反序列化（旧 daemon 回退）。
  - 保留 `library_list()` 完全不变。
- `crates/v1vid-ui/src/app/services/library.rs`、`crates/v1vid-lite/src/worker.rs`
  - 第一版代码无需改：仍调用 `api::library_snapshot()` 后 `into_tracks()`。
- 可选第二阶段（不在本次范围）：
  - `App`/`LiteApp` 持有 archived buffer，墙体/列表按借用行读取；
  - `wall_groups`/`quality_rank` 等改为借用访问，省掉 `Vec<Track>` 构造。

## 4. 测试清单

- 单元：
  - `protocol`：二进制帧编码/头解析/坏 magic/超限/截断；
  - `dto`：rkyv 与 JSON 往返一致，`from_rkyv` 拒绝损坏输入；
  - `unix`：用内存/Cursor 或本地临时 socket 测试 JSON 与 Binary 两种响应读取；
  - handler：`library.snapshot` 带/不带 `format` 分别返回 Binary/JSON。
- 回归：
  - 现有 core/UI/lite/stage_headless 测试全部通过；
  - 旧 `ctl list`、旧 `library.list`、`library.snapshot` 无 format 路径不变。
- 手工/基准：
  - 用当前 1510 首真实库跑一次 release 快照大小与耗时，确认与试点接近；
  - 在隔离 `XDG_DATA_HOME`/`XDG_RUNTIME_DIR` 启动新 daemon，验证新 client 二进制路径
    和强制旧 JSON 回退路径。
- 命令：
  - `cargo fmt --all --check`
  - `cargo clippy --workspace --all-targets -- -D warnings`
  - `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps -p v1vid-core -p v1vid-ui`
  - `RUSTDOCFLAGS="-D warnings" cargo test --workspace --doc`
  - `cargo test --workspace`
  - `cargo check -p v1vid-core --target x86_64-pc-windows-gnu`
  - `cargo deny check`、`cargo machete --skip vendor`

## 5. 实施顺序

1. 依赖与 DTO rkyv derive/编码辅助 + 单测。
2. 协议帧常量、`Reply::Binary`、帧编解码 + 单测。
3. Linux Unix socket 写/读双路径 + handler `format` 协商。
4. `api::library_snapshot` 切换并验证旧 daemon JSON 回退。
5. Windows 同名传输路径与 stub 签名，交叉 check。
6. 依赖文档（notices/dependencies/deny）、更新 `docs/ipc-slimming.md` 与 `AGENTS.md`。
7. 全套验证和真实曲库基准复测。


## 落地状态（2026-12-22）

已按本计划完成第一版：

- `rkyv 0.8` 依赖与固定格式 feature 已加入 `crates/v1vid-core/Cargo.toml`，
  `Cargo.lock`、`crates/v1vid-ui/src/dependencies.rs` 与 `THIRD_PARTY_NOTICES.md`
  计数已同步，`python3 scripts/third-party.py --check`、`cargo deny check`、
  `cargo machete --skip vendor` 通过。
- `LibrarySnapshot`/`LibraryTrack` 已派生 rkyv 并提供 `to_rkyv`/`from_rkyv`；
  `library.snapshot` 支持 `format = "rkyv"`，默认仍返回 JSON；帧头、`Reply::Binary`、
  Unix/Windows/stub 读写与 `api::library_snapshot` 的 JSON 回退均已接入。
- 测试覆盖 rkyv 往返与损坏字节、帧头/超限/坏 magic、Unix JSON+Binary raw 读取、
  handler 格式协商、client JSON 回退与格式/schema 不匹配。
- 第一版仍由 `library_snapshot()` 反序列化为 `LibrarySnapshot`，UI/lite 继续
  `into_tracks()`；零拷贝 UI 留给后续阶段。


## 后续迭代（2026-12-22）

UI/lite 已改为持有 `Arc<LibrarySnapshot>` 并通过借用 `LibraryRow` 读取字段，
原先的 `LibrarySnapshot::into_tracks()` 已删除；`wall_groups`、专辑/曲库视图、
搜索、音质标签和 lite 列表都直接消费摘要行，不再为整库重建 `Vec<Track>`。


## 扩展落地（2026-12-22）

`player.queue`（format id 2，payload `LibrarySnapshot`）与 `playlist.get`
（format id 3，payload `PlaylistSnapshot`）已按同一协商/回退模式迁移到 typed/rkyv；
缺省 JSON 仍保持旧 `Vec<Track>` / `Vec<PlaylistEntry>` 形状，UI/lite 队列和歌单
直接使用 `Arc<LibrarySnapshot>` / `Arc<PlaylistSnapshot>` 与借用行。


## 增量同步扩展（2026-12-22）

`library.snapshot` 在带 `since_revision` 参数时返回 `LibrarySync`（format id 4，
`BINARY_SCHEMA_SYNC = 1`）：全量快照或仅变更 `LibraryTrack` 行 + 删除路径，
旧客户端不带该参数仍收到格式不变的 `LibrarySnapshot`（format id 1 / JSON）。
客户端 `api::library_sync` 同时接受 format 4、旧 format 1 与旧 JSON 快照，
后两者按 `full = true, revision = 0` 回退。


## 缓冲复用与 fuzz 跟进（2026-12-22）

- DTO 新增 `to_rkyv_into(&mut Vec<u8>)`，避免 `AlignedVec` 中间分配与
  `into_vec()` 复制；`to_rkyv()` 走同一实现。
- `Reply::Binary` 的 payload 改为 `Arc<Vec<u8>>`，Unix/Windows 写响应直接写
  帧头 + payload，不再复制整帧。
- 新增 `fuzz/fuzz_targets/rkyv_ipc.rs`（`rkyv_ipc` target）及有效 seed corpus，
  覆盖 `from_rkyv`、复用缓冲重编码与 `merge_delta` 的恶意输入。

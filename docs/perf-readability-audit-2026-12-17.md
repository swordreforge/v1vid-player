# v1vid 性能与可读性审计（2026-12-17）

- 日期：2026-12-17
- 审计文档文件名：`docs/perf-readability-audit-2026-12-17.md`
- 范围：`crates/v1vid-core`、`crates/v1vid-ui`、`crates/v1vid`
- 参考文档：
  - `~/模板/Pragmatic Rust Guidelines_microsoft.pdf`
  - `~/模板/The Rust Performance Book.pdf`
  - 既有审计：`docs/perf-audit-2026-12.md`、`docs/code-audit-2026-12.md`
- 工作方式：按模块分块审计，每块记录「问题点—证据—优先级—建议动作」，确认后再改代码。

## 参考标准摘要

- 性能：只优化热路径；避免热循环/每帧分配；复用集合；已知规模时预分配容量；避免先 `collect` 再遍历；注意锁、I/O 与重复查询。
- 可读性：模块规模与职责平衡；魔数和阈值命名并说明；注释解释为什么；避免无意义重复工作。

## 分块计划

| 块 | 范围 | 状态 |
|---|---|---|
| 1 | 曲库数据与逻辑歌曲层：`core/variant.rs`、`db/*`、`engine/handlers/{library,player,playlist}.rs`、UI `app/services/library.rs`、`view/album.rs`、`drawer.rs`、`shell.rs` 相关控件 | 已审计 |
| 2 | 扫描/标签/元数据层：`scan.rs`、`scan/cover.rs`、`cue.rs`、`model.rs`、`config.rs`、`analysis.rs`、`spectrum.rs`、`lyrics*` | 已审计 |
| 3 | 解码与容器解析：`decode/*` | 已审计 |
| 4 | 音频播放与 DSP 热路径：`player.rs`、`player/*`、`eq/*`、`equal_loudness.rs`、`crossfeed.rs`、`resample.rs`、`simd.rs`、`sink.rs`、`dac.rs`、`platform/*` | 已审计 |
| 5 | 引擎/IPC/守护进程/平台：`engine.rs`、`engine/*`、`ipc/*`、`api/*`、`supervisor.rs`、`crates/v1vid/src/*` | 已审计 |
| 6 | UI 状态/服务/视图：`app.rs`、`services/*`、`prefs.rs`、`message.rs`、`view/*`、`stage/*`、`shader_edit.rs` | 已审计 |

## 第 1 块：曲库数据与逻辑歌曲层

### 高优先级

- **P1-1 专辑页每帧重建逻辑歌曲分组**
  - 证据：`ui/src/app/view/album.rs:24` → `app/services/library.rs:239-269` 每帧重新排序、建立 `HashMap<SongKey, Vec<&Track>>` 并对每首歌执行 `SongKey::from_track`；`selected_variant` (`273-284`) 每行还会再次构造 `SongKey`。
  - 建议：在 `library::album_groups`/`AlbumGroup` 构建缓存中同时缓存逻辑歌曲分组和 `SongKey`；专辑页只查询缓存，不在每帧创建 `HashMap` 或小写字符串。
  - 参考：`M-HOTPATH`、`M-MEM-REUSE`；Performance Book "Reuse Collections"、"Avoid computing things unless necessary"。

- **P1-2 `SongKey::normalize` 存在重复临时分配**
  - 证据：`core/src/variant.rs:35-41` 连续执行 `to_lowercase()`、`collect::<Vec<_>>()`、`join(" ")`，每次归一化产生多次临时分配；扫描、歌单读写/清理、专辑渲染都会触发。
  - 建议：单次遍历 `split_whitespace()`，用 `String::with_capacity(value.len())` 直接写小写字符与单空格，去掉 `Vec` 和 `join`；`dedupe_tracks` (`226-247`) 为 `Vec`/`HashMap` 预分配容量；`quality_label` (`250-264`) 避免 `format!("{}k")` 临时字符串。
  - 参考：Performance Book "Heap Allocations / String / Vec Growth"；`M-MEM-REUSE`、`M-INITIAL-CAPACITY`。

### 中优先级

- **P1-3 启动迁移重复执行 `PRAGMA table_info(tracks)`**
  - 证据：`core/src/db/schema.rs:85-159` 对列迁移多次循环查询同一张表结构。
  - 建议：迁移开始时一次性读取已有列集合，后续 `ALTER TABLE` 只维护集合，减少重复查询并提高可读性。

- **P1-4 歌单读取/清理的 N+1 查询和二次收集**
  - 证据：`core/src/db/playlists.rs:16-79` 的 `dedupe_playlist_variants` 每个 playlist item 都调用 `track_by_path_on`，重复项还再次查询并 clone path；`playlist_items` (`264-293`) 先把行收进 `items` 再写入 `result`；`append_playlist_item` 逐项查询 track。
  - 建议：清理时用 `playlist_items` + `tracks` 的 JOIN 一次取回必需列，必要时跳过无重复的清理；`playlist_items` 直接流式写入结果 Vec；大歌单收益明显，小歌单主要是可读性与减少无效分配。

- **P1-5 队列去重后索引回查重复构造 `SongKey`**
  - 证据：`core/src/engine/handlers/player.rs:103-115` 去重后为找索引又线性遍历并逐个调用 `SongKey::from_track`。
  - 建议：`dedupe_tracks` 返回目标歌曲的新索引映射，或在一次遍历中记录选中索引，避免再次归一化整条队列。

### 低优先级 / 可读性

- **P1-6 音质标签每帧重复分配**：`view/album.rs:119,157`、`view/drawer.rs:248,390` 每次构造视图都调用 `quality_label(track) -> String`；可随缓存的分组一起缓存标签。
- **P1-7 魔数命名**：`core/src/variant.rs:77` 的 `500` kbps 阈值按 `M-DOCUMENTED-MAGIC` 提取为有名字的常量（如 `MP4_LOSSLESS_HINT_KBPS`）。
- **P1-8 模块体量提示**：`view/settings.rs` 约 1425 行、`view/shell.rs` 约 1033 行，按 `M-BALANCED-MODULES` 记录，留到 UI 视图块统一评估拆分。

### 本块已确认无问题的点

- `wall_groups` 已缓存到 `App`，封面墙不再每帧重新分组。
- 扫描入库已按批次事务写入。
- 音质排序、歌单去重与队列去重行为已有测试覆盖；本次审计未修改代码。

## 第 2 块：扫描/标签/元数据层

### 高优先级

- **P2-1 `Track.bitrate` 单位与 MP4 无损阈值/标签不一致**
  - 证据：`scan.rs::read_track` 直接写 `properties.audio_bitrate()`，lofty 文档注明单位是 kbps；`dsd_track` 也按 `sample_rate / 1000 * channels` 得到 kbps。第 1 块却把 MP4 阈值改成 `500_000`，且 `quality_label` 写 `bitrate / 1000`，真实扫描值 320/1014 kbps 会显示成 `0k`，MP4 ALAC 阈值也几乎永不命中。
  - 建议：在 `model.rs` 标注 `Track.bitrate` 单位；阈值恢复为 kbps（命名 `MP4_LOSSLESS_HINT_KBPS = 500`）；标签直接输出 `{bitrate}k`；测试数据使用真实 kbps。

- **P2-2 扫描路径无条件 `canonicalize`，扩展名判断逐文件分配小写字符串**
  - 证据：`scan.rs::scan_roots` 对每个音频执行 `covered.contains(&identity(path))`，即使库中没有任何 CUE 也会为每个文件做一次 canonicalize 系统调用；`remove_missing` 对每条 DB 行同样调用；`is_audio`/`is_cue`/`scan/cover.rs::uses_apev2`/`cover_extension`/`sidecar_cover` 都用 `to_ascii_lowercase()` 生成临时 `String`。
  - 建议：`extension_is` 做大小写不敏感比较而不分配；`covered` 为空时跳过音频 loop 的 canonicalize，`None` 行仅在已有覆盖集合时检查 identity；cover 路径同样去掉逐条目小写分配。

### 中优先级

- **P2-3 `is_dsd` 只识别 `.dsf`，漏掉 `.dff`**
  - 证据：`scan.rs::is_dsd` 只检查 `dsf`，但 `read_track`/`read_dff_track` 与 `is_dsd` 注释都把 DSDIFF 算作 DSD；CUE 指向 `.dff` 时 `cue_spans` 会错误地展开 span，与“DSD 只整文件播放”的约定不符。
  - 建议：统一用 `extension_is(path, &["dsf", "dff"])`，并加回归断言。

- **P2-4 CUE 媒体名回退扫描整目录并分配 Vec/字符串**
  - 证据：`cue.rs::resolve_media` 在 `FILE` 直接路径不存在时，把目录中所有音频路径收集进 `Vec<PathBuf>`，同时每次 `name.replace('\', "/")` 分配；大目录或缺少 FILE 名的旧 sheet 会多做一遍目录遍历与分配。
  - 建议：单次流式遍历 `read_dir`，命中同 stem 直接返回，只记录是否恰好一个音频作为回退；反斜杠替换仅在包含 `\` 时用 `Cow`。

- **P2-5 宽松封面策略每首歌重扫同一目录，sidecar 分配多次小写**
  - 证据：`scan/cover.rs::sidecar_cover` 每次 `read_dir(parent)` 并生成小写扩展名/stem；`scan_roots` 在 `strict_covers = false` 时对专辑内每首无内嵌图封面曲目重复扫描同一目录。通用图片候选还收集完整 `Vec<String>` 只为判断数量是否为 1。
  - 建议：在一次 `scan_roots` 内按目录共享 `SidecarCache`；侧车扫描单次遍历、只保留一个通用候选和计数；`cover_extension` 用 `eq_ignore_ascii_case` 链避免为 mime 生成小写副本。

- **P2-6 响度分析分组重复哈希/克隆，CUE 媒体 key 重新分配，专辑响度逐条事务**
  - 证据：`analysis.rs::group_tracks` 先 `contains_key` 再 `entry`、首次出现克隆 `GroupKey` 到 `order`，最后 `remove` 取回；`run_analysis` 为每个 CUE span `to_string()` 媒体路径构造 `HashSet<String>`；`db/tracks.rs::set_album_loudness` 对每个 id 单条 `execute`（autocommit 每个一事务）。同类问题还有 `scan.rs::remove_missing` 每个缺失文件一次 `remove_track_by_path` autocommit。
  - 建议：`group_tracks` 用 `HashMap<GroupKey, usize>` + 有序 `Vec<Vec<Track>>`，一次 entry 查找、无 key 克隆/二次移除；`measured` 借用 `HashSet<&str>`；专辑响度与缺失清理分别用单事务批量写入（`set_album_loudness` 事务、`remove_tracks_by_paths`）。

- **P2-7 频谱分析每次重建 FFT plan/Hann window，畸形时长可溢出**
  - 证据：`spectrum.rs::Accumulator::new` 每次分析重新计算 8192 个 cos/sin 旋转因子、位反转表与 16K Hann 窗（大小固定为 `FFT_SIZE`）；`sample_starts` 的 `duration * 95` 与 `(last - first) * index` 在畸形巨大时长下会溢出。
  - 建议：用 `OnceLock` 共享只读 `Fft` 与 Hann 窗；百分比与窗口偏移用 `u128` 中间计算，保证整个 `u64` 范围定义良好；加边界测试。

### 低优先级 / 可读性

- **P2-8 歌词解析/分 token 的逐行/逐时间戳分配**
  - 证据：`lyrics/mod.rs::parse_timestamp` 每次 `value.split(':').collect::<Vec<_>>()`；`parse_lrc` 每行新建 `timestamps: Vec`；`parse_words` 把 `word_text` clone 一份进 `words` 同时 `push_str` 到行文本；`lyrics/tokens.rs::build_tokens` 为 enhanced LRC 先 `collect::<String>()` 再 `strip_suffix`。在线缓存写入也非原子，进程被杀可能留下半截 JSON。
  - 建议：`parse_timestamp` 改用 `split` 迭代器；`timestamps` 提到循环外复用；`word_text` 移动进 word 列表；`build_tokens` 从尾部逐个 `strip_suffix`；缓存写临时文件后 rename。

- **P2-9 `Config::load` 读失败会覆盖用户配置**
  - 证据：`config.rs::load` 把所有 `std::fs::read_to_string` 错误（不仅是 NotFound）都当作首次启动并 `save()` 默认配置；解析失败也静默回落默认值。权限/瞬时 I/O 错误会破坏已有 `config.json`。
  - 建议：仅 NotFound 时写入默认文件；读取失败与解析失败保留原文件并 warn；拆出 `load_from`/`save_to` 便于单测。

- **P2-10 `scan.rs` 单文件职责过多（约 1022 行）**
  - 证据：`scan.rs` 同时包含线程任务、目录遍历、CUE 展开、清理和全部标签/DSD 元数据提取；DSD 的 replaygain 还每项独立遍历 tag frames 四次。
  - 建议：把单文件元数据提取拆到 `scan/track.rs`（保留 `pub use read_track`）；DSD replaygain 一次遍历收集四值并分别用 `parse_gain_db`/`parse_peak`。

### 低优先级补充优化（原记录项，已补做）

- **P2-11 `ape_picture` 跳过非目标 APEv2 item 改为 seek**
  - 证据：`scan/cover.rs::ape_picture` 用 `std::io::copy` 把非目标/旧优先级 item 读到 sink；歌词、Cuesheet 等大 item 要完整穿过缓冲区。
  - 修改：显式跟踪 APEv2 区域剩余字节，`skip_exact` 用 `SeekFrom::Current` 直接跳过，仍校验越界 EOF；新增 64 KB 非图片 item 后接封面的测试。

- **P2-12 歌词内存缓存增加容量上限**
  - 证据：`lyrics_lookup.rs::Slots` 的 `Found` 文档随播放曲目无限增长；磁盘缓存已有，可回收内存。
  - 修改：`SlotCache` 以 `VecDeque` 记录 `Found` 项 FIFO 顺序，超过 `MAX_CACHED_DOCS = 32` 淘汰最旧文档；`Pending`/`Missing` 小状态保留以维持重试策略；新增 33 个文档的淘汰顺序测试。

- **P2-13 CUE 解析去掉逐行大写关键字分配**
  - 证据：`cue.rs::parse_str` 与 `apply_rem` 每行 `to_ascii_uppercase()` 生成临时 `String`；`parse_year` 也先收集 digits 字符串再 parse。
  - 修改：关键字用 `eq_ignore_ascii_case` 守卫匹配，`parse_year` 直接切片解析；新增混合大小写关键字单测。

- **P2-14 `paths_under_root` 改为路径索引范围查询**
  - 证据：`db/tracks.rs::paths_under_root` 每个 root 都 `SELECT path, media_path FROM tracks` 全表加载后再按 `Path::starts_with` 过滤。
  - 修改：按 root 去尾部分隔符计算 `[prefix, prefix_upper_bound)` 区间走 `idx_tracks_path` 索引，仍用 `Path::starts_with` 做组件级精确过滤（保留 `/music` 不吞 `/music2`、尾部斜杠与 Windows 反斜杠语义）；根目录/空路径回退全表；新增带尾部斜杠与相似兄弟目录的单测。

## 第 3 块：解码与容器解析

### 高优先级

- **P3-1 `Pipeline::convert` 对已持有的立体声 PCM 仍整块复制**
  - 证据：`decode/mod.rs` 的 `convert` 先调用 `to_stereo(&decoded.samples, decoded.channels)`；`to_stereo` 对双声道执行 `samples.to_vec()`，每个解码块都复制一次，随后 `Pipeline` 在目标采样率相同时直接返回这段拷贝。单声道/多声道还用 `flat_map` 且未预分配容量。Opus 等每个包都会经过这个路径。
  - 建议：`convert` 直接接管 `DecodedAudio.samples`，双声道零拷贝移动；单声道和多声道按精确输出帧数预分配并直接写入。

- **P3-2 Opus 每包重建临时最大帧缓冲并二次复制**
  - 证据：`decode/mod.rs` 的 `Decoder::Opus` 每个 packet 执行 `vec![0.0f32; MAX_FRAMES * channels]`（5760 帧 × 声道）交给 `OpusDecoder::decode`，随后又把 `samples[begin..end].to_vec()` 复制成返回值；即使几十毫秒包也要两次分配/复制。
  - 建议：在 `Decoder::Opus` 中保存 `scratch: Vec<f32>`，只在创建时按最大帧数分配一次；每包解码到复用缓冲，再只分配/复制实际裁切后的结果。

- **P3-3 DST 解码每帧清零整个输出、分配 `Vec<Chan>`、先清系数再全覆盖**
  - 证据：`decode/dst.rs::DstDecoder::decode_frame` 每次先 `out[..frame_len * channels].fill(0)`，但成功路径（`copy_raw_frame`、`reconstruct`、`reconstruct_slow`）会写满全部 `frame_len * channels` 字节，且调用方在 `false` 时自行填 `DSD_SILENCE`；`reconstruct` 每帧用 `(0..channels).map(|_| Chan::new()).collect::<Vec<_>>()` 分配；`read_coefficients` 对每个滤波器先 `coef[..order].fill(0)` 后两个分支都完整覆盖 `0..order`；`read_probability_tables` 也先清整张 `len` 再在 `len > 1` 时逐项重写。
  - 建议：去掉成功路径必然覆盖的整帧清零和系数表预清零；`Chan` 改为固定 `[Chan; MAX_CH]` 栈数组（`array::from_fn`）避免每帧堆分配；概率表只对 `len == 1` 写回 128。

- **P3-4 DSD 转换热路径的逐块临时分配、调制器重复查找与 EOF 尾部处理**
  - 证据：`decode/dsd_convert.rs::Converter::push` 每块分配每声道 `bytes`、`decoded: Vec<Vec<f32>>`、交织 `pcm`，且 `ChannelFilter::process` 再分配过滤结果；`Modulator::push` 每帧每 clock 在声道循环里重复 `samples.get(channel).copied().unwrap_or(0.0)` 并跨声道切换量化器状态，另分配声道主序 `bytes` 后 `regroup` 再复制一份；`ConvertedSource::next_block` 用 `pending.drain(..take).collect()` 复制整块输出；当 EOF 时只剩不足一个 4 字节组（如 DSD128→DSD64 单组 4 字节尾）会返回 `Some(vec![])` 并反复循环。
  - 建议：`ChannelFilter` 增加 `process_into` 复用输出缓冲；`Converter` 持有 `channel_bytes`、`channel_pcm`、`pcm` 工作区；`Modulator` 按声道外层推进并复用 channel-major 缓冲；`ConvertedSource` 用 `split_off` 移出整组并丢弃 EOF 不足一组的尾巴，避免空块循环。
  - 补充测试：保留现有质量门限测试，新增调制器位序/布局对照测试与转换源 EOF 尾部测试。

- **P3-5 毫秒→帧换算在多个读取器中先转 `u64` 再 `min`，超大位置会截断**
  - 证据：`decode/ape.rs::ApeReader::seek`、`decode/wavpack.rs::WavpackReader::seek`、`decode/dsd.rs` 的 `DsfReader`/`DsfRawReader`/`DffReader`/`DffRawReader::seek` 都写 `(position_ms as u128 * sample_rate as u128 / 1000) as u64`，然后 `.min(total)`；当乘除结果超过 `u64` 时 `as u64` 会截断，极大 `position_ms` 可能跳回中间位置而不是末尾。
  - 建议：抽取 `decode::ms_to_frames(ms, rate)`，用 `u128` 中间值再 `u64::try_from(...).unwrap_or(u64::MAX)` 饱和；各读取器统一调用，保留各自的总长 clamp 与 DSD 四字节对齐；新增饱和单测。

### 中优先级

- **P3-6 DSF/DSDIFF 读取器每块/每帧重新分配输入和声道工作缓冲**
  - 证据：`DsfReader::next_pcm` 每块 `vec![0u8; block_bytes]` 并 `Vec::with_capacity(channels)` 收集过滤结果；`DsfRawReader::next_block` 每块分配输入 `block`；`DffReader::next_pcm` 原始路径每块分配 `raw` 与每声道 `bytes`/`channels`，DST 路径每帧分配 `input`、`decoded`、`bytes` 与 `channel_data`；`DffRawReader` 同样每块分配 `raw`、每帧分配 `input`/`decoded`。DSD 块只有数毫秒音频（高采样率下更小），这些分配在持续播放时反复发生。
  - 建议：在各读取器中缓存输入块、每声道去交织缓冲和 `ChannelFilter` 输出缓冲；复用 `process_into` 与共享 `interleave`，仅在返回时分配最终输出 Vec；DST 状态缓存压缩帧/解码帧缓冲。

- **P3-7 DSD 原始源打开时重复解析文件头（DST 还需重复扫描帧表）**
  - 证据：`dsd_convert::open_converted` 先 `read_layout(path)` 又 `open_raw(path)`；`DopReader::open` 也是 `read_layout` + `open_raw`；`native_dsd::play_native_dsd` 先 `read_layout` 后 `open_native_source`/`open_raw`。DSDIFF `DffHeader::read` 走 `scan_chunks` 并构建 DST `dst_frames` Vec，因此一次打开可能完整扫描两次甚至三次。
  - 建议：新增 `dsd::open_raw_with_layout(path)` 一次解析头并返回 `(source, layout)`，`open_raw` 复用它；`dsd_convert` 增加 `convert_source(source, layout, target)` 供已打开源复用；`DopReader` 与 `native_dsd` 直接使用该入口，保留原有错误/回退语义。

- **P3-8 WavPack 块长度算术可溢出，缓存命中前多做一次 `bytes()` 校验**
  - 证据：`decode/wavpack.rs::audio_region_end` 用 `8 + header.ck_size as usize`、`offset + length`、`offset + HEADER_LEN` 直接算术；恶意/32 位环境中的巨大 `ck_size` 可能回绕（release）或产生错误循环边界。`scan_cached` 在查缓存前无条件 `map.bytes()?`，即使索引缓存命中也要重新 `fstat` 一次（真正扫描时才需要 bytes）。
  - 建议：用 `checked_add`/`usize::try_from` 计算块长并统一报 "block length overflows"/"truncated block"；仅在缓存未命中需要 `scan_stream` 时调用 `map.bytes()`；新增超大 `ck_size` 单测。

### 低优先级 / 可读性

- **P3-9 打开路径的小分配与无效分支**
  - 证据：`decode/mod.rs::Reader::open` 每次把扩展名 `to_ascii_lowercase()` 生成 `String`，再二次取 `path.extension()` 填 Symphonia `Hint`；`output_bits` 对同一个 `default_track`/`codec_params`/`audio` 链查两次；`decode/aac.rs::decode` 在 `sample_rate().max(1)` 与 `num_channels().max(1)` 之后仍判断 `if rate > 0`、`if channels > 0`，分支恒真。
  - 建议：直接用 `eq_ignore_ascii_case` 匹配扩展名并复用同一次借用的 `&str`；`output_bits` 先取一次 `audio` 再 `bits_per_sample.or(bits_per_coded_sample)`；AAC 删除恒真分支，直接写回 `self.sample_rate/self.channels`。

- **P3-10 `decode/dsd.rs` 约 2000 行，容器解析、读取器、滤波器与测试混在一个文件；DSDIFF 文档注释挂错位置**
  - 证据：`decode/dsd.rs` 同时承载 DSF/DSDIFF 头解析、原始/DoP/PCM 读取器、CIC+FIR 滤波器与 600+ 行测试；`DffChunks` 前的“Adds a file-supplied chunk length...”注释实际描述下方 `checked_end`，导致结构体没有自己的说明。
  - 建议：拆为 `decode/dsd/{mod,dsf,dff,readers,filter,tests}.rs`，经 `dsd/mod.rs` 保持原有 `crate::decode::dsd::*` 全部公开路径不变；把偏移相加防溢出的注释移回 `checked_end`，为 `DffChunks` 补正确说明；拆分后各实现文件约 270–480 行（测试 636 行独立）。

### 补充：冷启动封面墙预读（P6-16）

- **P6-16 冷启动封面墙先显示占位字母，再等待缩略图线程**
  - 证据：`App::default` 的 `wall_thumbs` 从空表开始；`Message::LibraryLoaded` 到达后只调用 `apply_library`，要等下一次 500 ms `Tick` 才 `request_thumbs`。即使缩略图文件已存在于 `thumbs-v2`，`wall::make_thumb` 每次仍用 `image::open` 解码 JPEG 再跑 `palette::from_image` 提取 accent，然后才回传 `ThumbReady`；专辑多时冷启动会持续从占位字母逐张补齐。`wall::spawn` 还把整个专辑候选列表按 worker 各克隆一份。
  - 建议：库到达且当前在曲库页时立刻调用 `request_thumbs`，不再等 tick。为每张缓存缩略图在旁保存极小 `*.accent` 色值 sidecar（`#rrggbb`，临时文件+rename）；`cached_thumb_for` 校验缩略图/accent/可选 tone 文件存在后直接同步填入 `wall_thumbs`，冷启动首帧即有图；未命中或首次生成仍交给 worker。`make_thumb` 命中完整缓存时跳过 JPEG 解码与调色板提取（tone 缺失或 sidecar 不存在时才解码并补写 sidecar）。`wall::spawn` 用 `Arc<Vec<_>>` 共享候选列表，worker 只克隆输出 key。新增 sidecar 往返与缓存命中单测。

### 本块已确认无问题 / 有意保留

- `decode/mmap.rs::MappedFile::bytes` 每次读取前重新 `metadata()` 是为文件被截断时把 `SIGBUS` 变成普通错误的安全保证（模块文档已说明窗口残余），不按性能问题删改；`decode/wavpack.rs`/`ape.rs` 的映射整数转换同理保留。
- `WavpackReader::decode_block` 整数路径仍先把块解码为 `Vec<i32>` 再转换 `Vec<f32>`：`oxideav-wavpack` 公开 API 只返回整数 PCM（`decode_samples_f32` 只接受浮点块），避免 `unsafe` 重解释内存；当前保留安全转换。
- `ApeReader::next_pcm` 每帧重建 `ApeDecoder` 并克隆 `FileInfo`：crate 的 `ApeDecoder<'a>` 借用整段映射字节，安全存储需自引用结构；APE 一帧最长约 294,912 采样（约 6.7 秒），克隆成本被帧解码摊销，暂不引入 `unsafe` 自引用。
- `decode/dst.rs` 的预测/算术解码主循环已是按参考解码器移植的手写热路径，本次只清理外围重复工作，不改写位级算法。
- `decode/dsd_convert.rs` 转换质量单测与忽略的计时单测保持原阈值与用途；新位序测试只验证布局，不改变既有质量门限。

## 第 4 块：音频播放与 DSP 热路径

### 高优先级

- **P4-1 `Processor::process` 每帧分支，且 bit-perfect/DoP 仍做乘法与 clamp**
  - 证据：`player/output/process.rs::Processor::process` 在 `for frame in 0..frames` 内逐帧判断 `paused`、`eq_enabled`、`crossfeed_mode`、`loudness_enabled`、`effects_enabled`；`bypass` 时 `gain = 1.0` 但末尾仍走 `(left * gain).clamp(-1.0, 1.0)`，超出 ±1 的样本会被修改，与“bit-perfect/DoP 不触碰样本”的注释矛盾；暂停时也逐帧进入同一循环。
  - 建议：暂停整块直接写零并返回；DoP/bit-perfect 单独循环原样写样本，仅做峰值测量（DoP 不测量）；普通链先判断是否需要效果，减少逐帧分支并保留 bit-exact。补充超出 ±1 样本不变单测。

- **P4-2 解码线程逐样本查询环形缓冲并 `push`，且两套 push 循环重复**
  - 证据：`player/mix.rs::push_blocking` 和 `player/playback.rs::push_pcm` 对每个 f32 都调用 `used_samples`（一次原子读）和 `producer.push`，一个 4096 帧块要做 8192 次容量检查与 push；两处还各自实现了相同的软上限等待/命令处理。
  - 建议：抽出 `push_limited`，用 `rtrb::Producer::push_partial_slice` 一次性复制当前软上限允许的切片并返回 remainder；`push_blocking` 与 `push_pcm` 只在外层处理命令/睡眠。补切片上限与 remainder 测试。

- **P4-3 ReplayGain 每解码块重算 `powf`，并用 `Cow::Owned` 分配整块副本**
  - 证据：`player/playback.rs::process_pcm` 每个解码块都调用 `replaygain::gain_for_track`（内部 `10f32.powf`），增益不为 1 时 `pcm.iter().map(...).collect()` 分配整块 Vec；`crossfade_head` 另行重复计算一次。
  - 建议：在 `PlaybackContext` 缓存 `(mode, target)` 与线性增益，仅模式或目标变化时重算；`process_pcm` 接收 `&mut [f32]` 原位乘增益，去掉 `Cow` 与逐块分配；`decode_head` 按目标帧数预留容量。补充 ReplayGain 缩放单测。

- **P4-4 EQ 渐变与响度平滑每声道重复设计双二阶系数，且每控制周期重复算 `exp`**
  - 证据：`eq/dsp.rs::apply_ramp_step` 对左右声道各调用一次 `Biquad::retune`，同一组参数触发两套 `sin`/`tan` 系数计算；`equal_loudness.rs::retune` 对 low/high 两个声道同样各设计一次；`EqualLoudness::update_gains` 每 32 帧重复计算 `1 - exp(-dt/40ms)`；`LoudnessResponse::new` 在判断 flat 之前仍设计两个滤波器。
  - 建议：`Biquad::coefficients`/`set_coefficients` 分离设计与状态更新，`EqProcessor` 与 `EqualLoudness` 每次只设计一次并应用到左右声道；样本率变化时缓存 `smoothing_alpha`；`LoudnessResponse` 目标为零时直接返回 identity。

- **P4-5 Crossfeed 固定按 48 kHz 设计，`follow` 在 44.1/96/192 kHz 下延迟和截止频率错误**
  - 证据：`crossfeed.rs` 使用常量 `SAMPLE_RATE = 48_000.0` 和固定 `delay: 14/18`；`Processor` 只把实际 `sample_rate` 传给 EQ 和响度控制，没有传给 `Crossfeed`；`MAX_DELAY = 64` 也不足以容纳 384 kHz 下按时间缩放的延迟。
  - 建议：保留 48 kHz 参考设置，增加 `Crossfeed::set_sample_rate` 按实际速率缩放延迟与 one-pole 系数，并用 `MAX_DELAY = 160` 覆盖 384 kHz；`Processor::process` 传入流速率。补充 96 kHz 延迟与 384 kHz 边界测试。

### 中优先级

- **P4-6 `EqProcessor` 每样本处理所有 band（包括 identity 与关闭的 band）**
  - 证据：`eq/dsp.rs::EqProcessor::process` 遍历 `0..applied_count` 并执行 `left[index].process` / `right[index].process`；关闭的 band 被写成 `Biquad::identity()` 仍参与运算；`EqPreset::flat()` 有 16 个 0 dB peaking band，用户打开 EQ 后会逐样本跑 16 级无意义 biquad；动态 band 是否激活也通过 `dynamic[index].active` 每样本分支。
  - 建议：维护只包含当前有效静态/动态 band 的压缩索引 `chain`，`apply_target_structurally` 与 `apply_ramp_step` 后重建；0 dB 的 peaking/shelf 视为静态 identity 不进入链，返回 identity 时重置状态避免下次 ramp up 带出陈旧状态；`DynamicBand::is_active` 暴露给 eq 模块。既有 EQ/动态/渐变单测全部保持通过。

- **P4-7 每条音轨重建重采样相位表，passthrough 仍复制块**
  - 证据：`resample.rs::Polyphase::new` 每建一个 `StreamResampler` 都执行 `phase_table`：`TAPS * phases`（44.1→48 为 128×160）次 `sin`/`bessel_i0` 计算和一次大 Vec 分配；`decode/mod.rs::Pipeline` 每轨新建一个重采样器；重采样器失败为 passthrough 时 `StreamResampler::push` 仍 `stereo.to_vec()` 复制；`flush` 里还有只服务于 `debug_assert` 的 `rows` 计算。
  - 建议：按 `(source_rate, target_rate)` 缓存最多 16 张 `Arc<[f32]>` 相位表，重采样器共享只读表；`Pipeline` 使用 `push_owned` 让 passthrough 直接移动 Vec；`push_frames` 预留 pending 容量；删除 `rows` 死变量。补充两个重采样器共享同一表指针的测试。

- **P4-8 EQ 响应计算重复三角函数、文档注释断裂，`auto_preamp` 内层重复设计动态 bell**
  - 证据：`eq/mod.rs` 中 `EqResponse` 的文档注释被留下并挂到下方私有 `token_after`，`eq/response.rs` 开头只剩半句 `/// trigonometric calls while zooming or dragging.`；`EqResponse::new` 把关闭的 band 也设计为 identity 并在每个频点对每个 band 调用 `magnitude_db`；`Biquad::magnitude_db` 每 band 做 `w.sin()/w.cos()/2w.sin_cos()`，`EqResponse::response_db` 对同一点的每个 band 重复 trig；`EqPreset::auto_preamp` 在 301 个频点循环内对每个动态 boost band 重新 `Biquad::design`。
  - 建议：把完整文档移回 `EqResponse` 并给 `token_after` 正确说明；`EqResponse` 只保存启用的静态 filter 并增加 `with_dynamic_boost` 预构建动态 boost 上限响应；`magnitude_db_at(sin1, cos1)` 用二倍角公式，`EqResponse::response_db` 每频点只算一次 `sin_cos`。既有响应/auto_preamp 单测保持通过。

- **P4-9 输出设备排序每比较一次分配小写字符串，虚拟设备名匹配也分配**
  - 证据：`sink.rs::list_sinks` 比较器内 `left.description.to_lowercase().cmp(&right.description.to_lowercase())` 每次比较产生两个 String；`is_virtual_name` 每次 `node_name.to_ascii_lowercase()` 分配 String，而 hotplug 每秒、每个 sink 都会调用。
  - 建议：用 `sort_by_cached_key` 一次计算 `(非默认, 虚拟, 小写描述)`；`is_virtual_name` 用 ASCII 大小写不敏感窗口匹配检查三个固定后缀，零分配；补大小写虚拟名测试。

### 低优先级 / 可读性

- **P4-10 Linux/Windows 输出回调逐帧乘 stride 并切片，Windows 帧写入缺少内联提示**
  - 证据：`player/output/linux.rs` 的 PipeWire 回调和 `player/output/windows.rs::fill` 在每个 `process` 回调里都计算 `offset = frame * stride` 再 `&mut slice[offset..offset + stride]`；`platform/format.rs::write_stereo_frame`/`quantize` 被 Windows 每帧调用却位于另一模块且无 `#[inline]`。
  - 建议：回调使用 `chunks_exact_mut(stride)` 迭代器顺序取帧，去掉乘法与重复切片边界；给 `write_stereo_frame`/`quantize` 增加 `#[inline]`（纯提示，不改字节格式）。

- **P4-11 Linux hotplug 监控每秒克隆全部 sink 快照**
  - 证据：`player/hotplug/linux.rs` 的 1 秒 timer 每 tick 执行 `timer_sinks.borrow().values().cloned().collect::<Vec<SinkNode>>()`，每个 sink 的 name/card/description String 都要复制一份。
  - 建议：timer 回调期间直接借用 `RefCell<HashMap<u32, SinkNode>>` 的 values 进行 `usable`/偏好匹配/描述查询，不创建 Vec；回调内不重入触发 registry 回调，借用安全。

- **P4-12 isolated CPU 列表在每个 native DSD/输出线程启动时重新读取 sysfs**
  - 证据：`player/cpu.rs::isolated_cpus` 每次调用 `read_to_string("/sys/devices/system/cpu/isolated")` 并解析；`output/linux.rs::run_audio` 与 `player/native_dsd.rs::native_play`（每首 native DSD）都重新调用。
  - 建议：用 `OnceLock<Vec<usize>>` 缓存解析结果，返回 `&'static [usize]`；调用点直接传切片。

- **P4-13 `Player::resume` 双重加锁，`Player::state` 重复读取速率原子量**
  - 证据：`player.rs::resume` 先锁 `state` 读 `output_notice`，再锁一次读 `status`；`state` 中 `stream_rate.load` 在算 position 和填 `output_rate` 时各读一次。
  - 建议：`resume` 一次加锁取出两个字段的元组；`state` 复用一个局部 `stream_rate`。

- **P4-14 Windows 控制通道名称每次重新查询 token/SID**
  - 证据：`platform/windows/identity.rs::scope` 每次 `pipe_name`/`daemon_mutex_name` 调用都会 `OpenProcessToken`、`GetTokenInformation` 和 `ConvertSidToStringSidW` 并分配 String；IPC 每次连接都会构造 pipe 名。
  - 建议：`OnceLock<String>` 只解析一次当前用户 SID/回退用户名，`scope` 返回 `&'static str`。

- **P4-15 `Shared::begin` / `begin_native` 状态写入完全重复**
  - 证据：`player/state.rs` 两个函数除 `begin` 先 `flush()` 外逐行相同（重置 position/pending/finish、paused、pending_track、state 字段）。
  - 建议：抽取私有 `begin_track_state`，`begin` 先 flush 再调用，`begin_native` 直接调用，避免两处状态初始化漂移。

### 本块已确认无问题 / 有意保留

- `simd.rs::dot` 的 AVX2+FMA/NEON 显式多累加器与标量回退保持现状；`std::arch::is_x86_feature_detected!` 自身有缓存，改成函数指针会阻止内联，反而更慢，故保留每次内联派发。
- `player/native_dsd.rs` 的实时回调只做 `try_lock`（拿不到锁直接返回）和通道块 memcpy；读盘与转换已在 `spawn_source` 独立线程，回调没有额外 DSP/分配转换，保留。
- `player/dac.rs` 仅被 DAC 设置页的状态/写入命令调用，不在音频回调或高频轮询路径；USB 控制传输延迟由设备协议决定，保留。
- `platform/windows/{audio,notify,policy,volume}.rs` 与 `player/hotplug/windows.rs` 的 COM apartment、通知合并（容量 1 channel）和 MTA 生命周期已按平台约束处理，无实时回调改动，保留。
- `player/queue.rs`、`player/hotplug/watch.rs` 是纯队列/声明策略状态机，`equal_loudness::configure` 每回调只做一次目标计算（不在样本循环内），保留。

## 第 6 块：UI 状态/服务/视图

### 高优先级

- **P6-1 每条消息都同步 `stat` 封面文件，路径也重复克隆**
  - 证据：`app/update.rs::update` 在每条消息后都调用 `state.ensure_palette()`；`app/theme.rs::ensure_palette` 先 `cover.clone()`，再无条件 `cover_stamp(&cover)`（`std::fs::metadata`），即使 `palette_for`/`art_requested` 的路径和顶栏 blur 都已匹配。stage 每帧、鼠标移动、滚轮和 EQ 60 ms 预览都会触发一次磁盘元数据查询。
  - 建议：先用内存里的封面路径与 `bar_blur` 判断是否已知；只有已知且距上次检查不足 1 秒时直接返回。路径/blur 变化或超过间隔才 `stat`，并把检查时间记在 `App.art_checked_at`；补时间可控的回归测试。

- **P6-2 封面墙每次重绘和鼠标移动都重新过滤、收集计数并执行加权布局**
  - 证据：`view/wall.rs::wall_canvas` 每帧调用 `visible_groups()`（重建 `Vec`、`to_lowercase`）、构造 `counts: Vec<(&str, usize)>` 并 `wall::pack`；`wall_tile_at` 在每次 `WallHover` 时再次做同样工作。搜索面板 `view/shell/header.rs::search_overlay` 为显示匹配数还调用 `visible_groups().len()`，分配完整结果 Vec。`wall::pack` 同时分配 `items`、`placed` 与 `order`，再把 `placed` 按索引拷回 `order`。
  - 建议：`App` 缓存 `query_lower`、命中的 `visible_indices`、`wall_placements`/`wall_total_height`/`wall_layout_width`；仅在库、query、facet、窗口宽度变化时刷新。`wall_canvas`/`wall_tile_at` 直接按缓存索引和布局遍历，搜索面板只读 `visible_group_count()`。`wall::pack` 的 `divide` 直接写入按输入索引排列的 `&mut [Placement]`，去掉中间 `placed` Vec。

- **P6-3 搜索匹配对每首歌、每个字段都分配小写字符串，query 也反复小写**
  - 证据：`services/library.rs::track_matches` 对 `title`/`artist`/`path`/`media_path` 各执行 `to_lowercase()` 分配；`track_matches_query` 每次调用都重新 `query.trim().to_lowercase()`；专辑页行高亮和 `variants_match_query` 会按行、按变体多次触发。
  - 建议：按搜索/库变化缓存 `query_lower`；新增 `contains_lower`，ASCII 字段用字节窗口 `eq_ignore_ascii_case`，无大写字符的 Unicode 字段直接 `contains`，只有确实含大写的 Unicode 字段才分配小写副本。新增 ASCII/CJK 大小写匹配测试。

- **P6-4 stage 每帧克隆完整 `ShaderSpec`（含 WGSL 字符串）并重新解析所有通道**
  - 证据：`view/stage.rs::stage_page` 每帧调用本地 `resolve_channels` 为 image 和每个 buffer 重新创建 `ChannelSpec`/`PathBuf`；随后 `program.clone().with_pass_channels(...)` 每次都深度克隆 `ShaderSpec.buffers`、各 `PassSpec.wgsl: Arc<String>` 所在结构，并无条件 `combine_key`。`ShaderBuffer::pass()` 还会为裸路径 buffer 克隆 source `String` 来读取通道/深度。
  - 建议：`StageState` 增加场景 `revision`；`App` 保存按 `(revision, cover)` 缓存的 `StageChannelsCache`，由 `update` 在消息处理后刷新，view 只借用。`BackgroundShader::with_pass_channels_ref` 在 image/buffer 通道完全一致时直接返回 `self`，只有变化时才克隆 `ShaderSpec` 并重算 key；`ShaderBuffer::channels()`/`depth()` 直接借字段。

- **P6-5 stage 画布每帧重建布局数组、克隆 token/提示文本，普通文本每帧重新测宽**
  - 证据：`stage/render.rs::StageProgram::draw` 每帧构造 `spaced: Vec<bool>` 与 `row_widths: Vec<f32>`，并对每个已绘制 token `token.text.clone()`；`TextProgram::draw` 的 `State = ()`，每帧调用 `text_content` 克隆文本并执行 `measure`；`LineTimeline::text()` 每次重建整行 `String`；`HintProgram`/`draw_hint` 把提示文本 clone 成 String。另外布局缓存键只含时间与 token 数，歌词文本变了但时间和数量相同可能复用旧布局。
  - 建议：`LineTimeline` 构建时预计算合并文本和 token 文本/间距哈希；`StageProgram` 把 `row_widths` 存入状态、仅布局失效时重建，token 内容用 `Cow::Borrowed`；`TextProgram` 用 `RefCell<TextLayoutCache>` 缓存内容/字号/字体对应宽度；`HintProgram` 借用提示文本。布局键包含内容哈希，补文本变化失效哈希单测。

### 中优先级

- **P6-6 专辑页每帧为每首歌分配变体 `Vec`、重复选最佳音质并克隆行标题**
  - 证据：`view/album.rs::album_page` 通过 `album_song_views` 构造 `Vec<(&SongKey, Vec<&Track>)>`，随后再收集 `tracks`，循环里又调用一次 `selected_variant`、`variants_match_query`；`text(selected.title.clone())` 和标题/按钮文案每帧克隆 String。
  - 建议：直接遍历缓存 `AlbumGroup::songs`，用 `selected_song_track` 一次选中，用索引迭代读取变体 chip；累计时长、艺术家、匹配数在一次遍历中完成；文本借用 `&str`，不再构造逐歌 `Vec<&Track>` 或重复选音质。保留 `album_song_views` 仅给单测使用。

- **P6-7 500 ms 轮询克隆曲目路径、每次线性扫描曲库，缺歌词时反复重置 stage**
  - 证据：`services/session.rs::poll` 每 tick 克隆当前 path、赋新 `player` 后第二次克隆 path；无论曲目是否变化都 `self.tracks.iter().position(...)` 线性扫描整个曲库；`lyrics_missing` 每次重新请求后仍无条件 `self.stage.sync(...)`，同一首歌长期无歌词时每 500 ms 清空/重置舞台展示。
  - 建议：用 `std::mem::replace` 移出旧 `PlayerState`，前后路径都借用比较；仅当当前 `selected` 路径与播放曲目不一致时才扫描曲库；记录请求结果是否改变了歌词存在性，只有换曲或歌词状态变化时才 `stage.sync`，避免无歌词时反复重置。

- **P6-8 播放页每帧克隆歌曲元数据、可见歌词和翻译并 `format!` 副标题**
  - 证据：`view/player.rs::now_playing` 每帧 `title/artist/album.clone()`，可见歌词行 `line.text.clone()`、翻译 `translation.to_string()`，并用 `format!("{artist} · {album}")` 构造副标题。
  - 建议：元数据、歌词和翻译都借用 `&str`；艺术家/专辑用 `row![text(artist), text(" · "), text(album)]` 组合，去掉逐帧 String 分配。

- **P6-9 抽屉队列/歌单行每帧拼接编号标题并克隆歌单条目标题**
  - 证据：`view/drawer.rs::queue_list` 对每行执行 `format!("{:>3}  {}", index + 1, track.title)`；`playlist_detail` 对每条 `track.title.clone()`/`entry.path.clone()` 取标题；`text(title)` 马上消费再用。
  - 建议：队列行拆为编号与借用标题两个文本（编号只格式化短数字），歌单行标题借用 `track.title.as_str()`/`entry.path.as_str()`；路径仍按消息需要保留所有权。

- **P6-10 Shader 工作台每次重绘重建行号文本并整篇复制编辑器文本计字符；路径折叠收全部字符**
  - 证据：`view/shader_edit.rs::shader_editor_body` 每帧 `(1..=line_count).map(|n| n.to_string()).collect().join("\n")`，并调用 `editor.content.text().chars().count()`（复制整份 shader 再逐字符计数）；`elide_middle` 先把整个路径 `collect::<Vec<char>>()` 再切片。
  - 建议：`ShaderEditor` 缓存 `line_numbers`/位数/行数/字符数，在 `sync`、切换 pass、删除 pass、`revert`、`reconcile` 时更新，view 只借用；`elide_middle` 用 `char_indices()` 按字节边界切片，不分配 `Vec<char>`；补 Unicode 折叠测试。

### 低优先级 / 可读性

- **P6-11 Shader 场景重载时重新读取所有 pass 文件**
  - 证据：`app/shader_edit.rs::ShaderEditor::reconcile` 先 `Self::new(scene)` 把每个 pass 文件都读一遍，再按 `(pass, path)` 用旧草稿替换；Apply 一个 pass 会触发整组磁盘读取。
  - 建议：解析 scene 得到期望的 `(pass, source, keep_missing)` 列表；已有 `(pass, path)` 直接保留草稿，只有新增/路径变化的 pass 才 `read_draft`。保留删除 pass、缺失 image 创建、未应用草稿跨重载存活等既有测试并全部通过。

- **P6-12 曲库刷新清理手动音质选择时克隆全部路径**
  - 证据：`services/library.rs::apply_library` 用 `HashSet<String> = tracks.iter().map(|track| track.path.clone()).collect()`，再 `variant_choices.retain` 检查。
  - 建议：用 `HashSet<&str>` 借用已加载 `tracks` 的路径，在移动 `tracks` 到 `self.tracks` 前完成 `retain`，消除一次性整库路径克隆。

- **P6-13 `ui.json` 直接覆盖写，写入失败/中断可能留下半截文件**
  - 证据：`prefs.rs::write_prefs` 直接 `std::fs::write(path, ...)` 且忽略错误；进程被杀或写入失败会破坏原有偏好文件。
  - 建议：写入同目录带 pid 后缀的临时文件后 `rename` 覆盖，失败时清理临时文件并输出警告；保留全部 round-trip 测试。

- **P6-14 启动时重复打开并解析同一份 `ui.json` 二十余次，启动页面判断使用旧保存模式**
  - 证据：`App::default` 逐个调用 `load_font_family`/`load_last_cover`/`load_stage_scene`/`load_ui_theme`/`load_watermark`/`load_bar_blur`/`load_shader_scale`...，每个函数都独立 `read_to_string` + `serde_json::from_str`；`startup_view()` 还额外读数次，并只按保存的 `window_mode` 而不是实际启动模式校验 `View::Wallpaper`。
  - 建议：新增 `PrefsSnapshot` 一次读取解析后的 `Value`，所有字段通过借用方法读取；`App::default`、`resolve_idle_palette` 与 `launch_window_mode` 共用该快照。`startup_view(window_mode)` 按实际启动模式决定是否允许壁纸页，同时保留独立公开包装函数及测试。

- **P6-15 `wall::pack` 额外的中间布局 Vec 与拷回**
  - 证据：`wall::pack` 分配 `items`、`placed: Vec<(usize, Placement)>` 和 `order: Vec<Placement>`，再把 `placed` 逐项回填进 `order`。
  - 建议：`divide` 直接接收 `&mut [Placement]` 并以输入索引写入，`pack` 只保留 `items` 和目标布局 Vec；补/保留面积、无重叠、窗口缩放和稳定性测试（已全部通过）。

### 本块已确认无问题 / 有意保留

- `app/message.rs` 的枚举通过 feature area 分组，需要跨 iced 回调拥有数据的消息（文件名、查询串、路径）保持 owned；未发现可在不改变架构下削减的高频负载。
- `services/device.rs` 的 DAC/输出列表查询已在 worker 线程执行并做 `device_refreshing` 去重；`services/settings.rs`、`services/playlists.rs`、`services/eq/*` 的 IPC 调用均为用户操作或已做 60 ms 防抖/刷新节流，保留同步本地 IPC 的现有交互模型。
- `view/eq/curve.rs` 的静态曲线继续使用 `canvas::Cache`，实时层只画响度/读数；`view/settings/*` 与 `view/about.rs` 的过滤/表单构造只在对应页面可见和输入时执行，当前数据规模（依赖表约 189 项、滑条表单有限）不构成热路径，保留。
- `stage/scene_edit.rs` 的每次编辑都 `Scene::load` + typed sanitize + validate + pretty write，属于低频用户操作且是磁盘 JSON 的类型安全边界，保留。
- `wall::spawn` 缩略图仍按 worker 线程处理真实图片解码/编码，`view/wall.rs` 的瓦片本身仍是 iced 即时树模型；本块只去掉可缓存的重分组、重布局与文本克隆。

## 第 5 块：引擎/IPC/守护进程/平台

### 高优先级

- **P5-1 IPC 服务端每个连接新建一条 OS 线程**
  - 证据：`ipc/unix.rs::serve` 和 `ipc/windows.rs::serve` 每接受一个连接就 `std::thread::spawn`，然后工作结束线程退出。协议是一连接一请求，stage 播放时 `player.level` 每 40 ms 请求一次，UI 状态也持续轮询，持续产生线程创建/销毁；同时并发连接没有上限，突发客户端可以无限创建线程。
  - 建议：新增共享的固定 worker pool（`ipc/pool.rs`），启动有界的常驻工作线程队列；accept 循环只投递连接，队列满时阻塞 accept 把压力留给内核 backlog，池销毁时唤醒并 join 工作线程。Unix socket 与 Windows named pipe 共用，补 worker 数量上界与全部任务完成单测。

- **P5-2 Unix IPC 读取请求行没有长度上限，与 Windows 不一致**
  - 证据：`ipc/unix.rs::handle_connection` 直接 `read_line` 到无限增长 `String`；Windows 实现已有 `MAX_MESSAGE = 1 MiB`。Unix 只靠 socket 权限保护，异常/损坏客户端仍可能让 daemon 分配巨量内存。另外只做连通性探测的客户端连接后立刻 EOF，会走 JSON 解析失败并尝试写回坏请求，产生无意义 warning。
  - 建议：把 `MAX_MESSAGE` 提到 `ipc/protocol.rs` 供两端共用；Unix 客户端与服务端用 `take(MAX_MESSAGE + 1)` 限制读取并返回 `message is too large`；服务端对干净 EOF 静默返回。补超限与非超限读取单测。

- **P5-3 Windows IPC 服务端遇到一次创建 pipe 实例失败就整体退出**
  - 证据：`ipc/windows.rs::serve` 每轮 `let handle = create_instance(&wide)?;`，资源压力/瞬时错误会从 serve 返回，daemon 的 IPC 线程结束而音频进程仍在运行，之后所有 UI/ctl 请求都连不上；连接错误却只是 warn 后继续。
  - 建议：创建 pipe 实例失败时记录 warning 并短暂 sleep 后重试，连接错误仍清理句柄重试；投递连接也改走固定 worker pool（见 P5-1），不再每连接建线程。

- **P5-4 播放队列解析逐路径锁库/准备查询，并对每首普通曲目再查一次 CUE span**
  - 证据：`engine/handlers/player.rs::resolve_paths` 对每条 path 调用 `get_track_by_path`（每次加锁 + 准备 SQL），随后即使普通文件没有 CUE 也调用 `spans_for_media`；未索引文件 `scan::read_track` 时每条都重新读配置，一次 `upsert_track` 后还 `get_track(id)` 二次查询。`resolve_track_path` 同样在 upsert 后重读 DB 行。
  - 建议：`Db::tracks_by_paths` 在一个连接/一条 prepared statement 里批量查找现有路径；`Db::spans_for_media_many` 一次查询多个媒体路径（去重空结果省略）；`resolve_paths` 先批量解析再统一展开 CUE span，扫描配置只读一次；未索引文件直接复用扫描出来的 `Track` 并写回 upsert 返回的 id，不再二次查询。补批量查询与 CUE 分组单测。

### 中优先级

- **P5-5 output/lyrics/library IPC 处理器吞掉 config 锁中毒，可能报告保存成功却没写**
  - 证据：`engine/handlers/output.rs` 与 `lyrics.rs` 多处 `if let Ok(mut config) = self.config.lock()`，锁中毒时跳过 `config.save()` 仍返回 `{ok:true}`；读取路径用 `.lock().ok()` 静默回退默认。`player.rs` 已经修过同一类问题并说明「吞锁会谎报成功」，但其他 handler 与 `library.rs` 的 `music_roots`/`scan_options` 仍在重复旧模式。
  - 建议：把 `Engine::config_lock` 提到 `handlers/mod.rs`，统一返回 `Result<MutexGuard<Config>>`；output/lyrics/library 所有读写改用它并向上传播锁错误；`music_roots()`/`scan_options()` 改为 `Result`，调用方 `?`；保留无需锁的轻量参数解析。

- **P5-6 保存队列为歌单时克隆完整 `Track` 元数据只为取路径**
  - 证据：`playlist_save_queue` 调用 `self.player.queue().into_iter().map(|track| track.path).collect()`；`Player::queue()` 先克隆整个队列里每个 `Track` 的标题、专辑、封面等全部字段。
  - 建议：在 `Player` 增加 `queue_paths()`，在同一 `queue_tracks` 锁下只克隆路径字符串；歌单保存改用该方法。

- **P5-7 Windows tray 每秒通过 `Engine::dispatch` + JSON 编解码轮询播放状态**
  - 证据：`tray/windows.rs::now_playing` 每秒 `engine.dispatch("player.state", json!({}))`，`Engine` 已把 `PlayerState` 序列化成 `serde_json::Value`，tray 再从 Value 逐字段取 status/title/artist；托盘线程本来就持有 `Arc<Engine>`，这是纯编码/解码和分配开销。
  - 建议：直接调用 `engine.player.state()`，用 `PlaybackStatus::as_str()` 和借用 `Track` 字段生成 tooltip；保留 `dispatch` 仅给用户点击动作，移除 tray 中不再需要的 `Value` 导入。

- **P5-8 `state.json` 保存使用固定 `.json.tmp` 临时文件**
  - 证据：`supervisor.rs::save_state` 固定写 `path.with_extension("json.tmp")` 后 rename；daemon 启动前 `v1vid open` 与 daemon/另一个 `open` 进程可能并发写同一临时文件，导致内容交叉或被对方 rename 走。失败路径也没有清理临时文件。
  - 建议：临时文件名带进程 id（同目录保证 rename 原子），写入/rename 失败时删除临时文件；写错误继续通过 `Result` 返回。

### 低优先级 / 可读性

- **P5-9 `ctl.rs` 的 `analyze` 分支保留不可达的 `loudness` 条件，`lyric` 多余克隆路径**
  - 证据：`ctl.rs` 前面已有 `if command == "loudness" { ... return Ok(()); }` 覆盖全部子命令，后面 `if command == "analyze" || command == "loudness"` 的 `loudness` 永远不可达；`lyric` 命令为调用 `api::lyrics_get` 克隆 `track.path`，调用期间 `state` 仍存活，可以借用。
  - 建议：删除不可达条件，`lyric` 命令直接借用 `path.as_str()`；其余 CLI 解析/输出逻辑保持不变。

### 本块已确认无问题 / 有意保留

- `daemon.rs` 的单实例守卫（Unix socket 探测 / Windows daemon mutex）、信号 shutdown 标志、首次扫描线程和 `frontend.set` 对 `DesiredState` 的锁+落盘：`frontend.set` 与 supervisor/tray 共享同一状态锁，落盘必须在锁内串行化，保留当前顺序。
- `api/client.rs` 的请求超时原子配置、`WouldBlock`/`TimedOut` 转中文提示和 typed 反序列化没有额外复制；`lyrics_get` 只在 UI 缺少歌词时按 500 ms 重试，未找到后由 daemon 内存缓存阻止重复网络请求。
- `supervisor.rs` 每 500 ms tick 克隆的 `DesiredState` 只有布尔/代数字段，无堆分配；子进程 spawn/reap/stop 与失败重试语义保留。
- `tray/linux.rs` 每次构建菜单读取 `Config::load()` 仅发生在菜单导出/点击时，图标 pixmap 直接来自嵌入的静态像素；`tray/status.rs` 的 tooltip 截断和 `play_pause_method` 纯函数保留。
- `ipc/windows.rs` 继续用同步 PeekNamedPipe 轮询实现超时，不引入 overlapped I/O；`platform/windows/*` 的 COM apartment、`IAudioEndpointVolume` 每次打开以留在调用者 MTA、`IPolicyConfig` 探测和通知合并按 P4 保留项保持现状。
- `engine.rs` 按方法前缀分派到 handler 表、PLAYER/LIBRARY/PLAYLIST/DEVICE 路由表查找规模很小（≤34 项）；`message.rs` 与 UI 的 IPC 调用参数由 iced 回调生成，保留。

## 补充：动态分配点治理（D1–D15）

- **D1 工具栏每帧格式化标签**
  - `app/format.rs` 新增 `format_ms_into` 与 `TransportLabels` 缓存；`App::sync_transport_labels` 在每条消息处理后按数值是否变化更新播放时间/总时长/队列计数，view 直接借用。`controls.rs` 去掉 `format_ms` 每帧双分配、`queue_text` 每帧 `format!`；`crossfade_label` 对 0/2000/5000 返回 `&'static str`；`volume_label` 改为静态文本或 `row!` 片段，硬件设备名仅在需要时分配/截断。补 `TransportLabels` 更新单测。
- **D2 顶栏与搜索面板每帧格式化**
  - `App` 缓存 `library_summary`（库加载时更新）和 `search_summary`（过滤结果刷新时更新）；`status_tail` 借用缓存计数，搜索面板借用摘要。`shorten` 返回 `Cow<'a, str>`，未超宽直接借用；曲库页分组按钮改为静态文案匹配，不再 `format!`。
- **D3 专辑页逐行分配与消息克隆**
  - `AlbumSongGroup` 缓存 `number_label`；`App` 缓存 `duration_labels` 并新增 `duration_label()`（与 `quality_label` 同样按路径借用）。专辑页的播放按钮改用 `Message::PlayAlbumAt(position)`，音质 chip 改用 `Message::SelectVariant(index)` 并新增 `select_variant_index`，避免每帧克隆专辑 key/路径；标题摘要用一次 `String` + `format_ms_into` 构造。删除 `WallFacet::label` 的未用文案方法。补时长缓存与序号缓存单测。
- **D4 EQ 预览双重克隆与预设名每帧收集**
  - `services/eq/mod.rs::send_eq` 预览直接借用 `eq_editor.draft`，`solo_preset` 仅在 solo 激活时构造单 band 临时 preset；`record_eq_sent(persist)` 仅在持久化路径克隆整份 preset 写入配置，预览不再整份 clone。`EqEditor` 缓存 `saved_names`，在 `apply_config` 与 `merge_saved` 后刷新；EQ 页 `pick_list` 借用缓存切片，预设标签拆成两段文本。补 `saved_names` 单测。
- **D5 Shader 工作台每帧路径/状态/通道选项**
  - `App` 缓存 `data_dir`；工作台 pass 列表一次计算 workspace，`draft_file_label_at`/`draft_path_label`/`relative_to_data_dir`/`elide_cow` 改为借用 `Cow`，常见工作区文件路径不再折叠分配。`status_line` 返回 `Cow`；`ShaderEditor` 缓存 `cursor_label`/`character_label`，修正 `refresh_text_stats` 在行数相同时未比较旧值导致行号不更新的问题；`channel_options` 缓存为 `Arc<[ChannelSource]>` 并在 view 中借用切片，移除 4 次 `options.clone()`；iChannel 标签改为静态表；pass 标题与 scene name 不再每帧拼接 `String`。新增光标/字符标签与行号刷新测试。

- **D6 歌词浮层每 200 ms 解析 `ui.json` 并克隆显示文本**
  - 证据：`crates/v1vid-ui/src/lyrics.rs::poll` 每 200 ms 调 `load_font_family()`（内部读整份 `ui.json` 并 `serde_json` 解析），`view()` 每个 tick 克隆当前行、翻译、下一行三个 `String`，`poll` 还每 tick 克隆曲目 path。
  - 修改：`prefs::ui_stamp()` 返回 `(mtime, len)` 指纹；浮层最多每 1 秒检查一次指纹，仅在变化时重新读取字体/字号；`poll` 借用 path 比较，只在换曲时保存 `lyrics_for`；`view` 直接借用 `LyricDoc` 的 `&str` 行/翻译/下一行。补 `ui_stamp` 单测。

- **D8 DB 每次查询 `format!` 生成固定 SQL**
  - 证据：`db/tracks.rs` 的 `list_tracks`/`search`/`get_track`/`get_track_by_path`/`tracks_by_paths`/`spans_for_media`/`spans_for_media_many`/`track_by_path_on` 以及 `db/playlists.rs` 的清理/读取查询每次用 `format!("SELECT {TRACK_COLS}...")` 分配 SQL 字符串。
  - 修改：用 `track_cols!`/`playlist_track_columns!` 宏配合 `concat!` 定义 `LIST_TRACKS_SQL`、`SEARCH_TRACKS_SQL`、`GET_TRACK_SQL`、`TRACK_BY_PATH_SQL`、`SPANS_FOR_MEDIA_SQL`、`DEDUPE_PLAYLIST_ITEMS_SQL`、`PLAYLIST_ITEMS_SQL` 静态常量，查询直接 `prepare`/`query_row` 常量，不再逐次分配 SQL。

- **D9 队列/播放切歌时深拷贝 `Track`（并每首歌镜像整条队列）**
  - 证据：`player/queue.rs` 每个 `jump`/`next`/`previous`/`advance_on_eof` 返回 `current().cloned()` 克隆整份 `Track`；`player/playback.rs` 的 `Flow::Load`/`PlayQueue`/idle 命令还会再次克隆；`Shared::mirror_queue` 每首歌开始都把整条 `Vec<Track>` 深拷贝进共享队列，长队列切歌是 O(队列长度) 的字段/字符串克隆。
  - 修改：`QueueState.tracks` 改为 `Arc<[Arc<Track>]>`，切歌/跳转只克隆 `Arc`；`Pending.track` 改为 `Arc<Track>`，`Flow::Load`/命令处理只 `Arc::new` 一次；共享 `queue_tracks` 改为 `Arc<Mutex<Arc<[Arc<Track>]>>>`，`mirror_queue` 只替换一个 `Arc`（O(1)）；`Player::queue()` 仍只在 IPC 读取时把 `Arc<Track>` 展开为 owned `Vec<Track>`，`queue_paths` 不受影响。补队列前进复用同一 Track 分配的指针单测。

- **D7 Linux 输出热插拔每秒克隆默认设备名、偏好与节点**
  - 证据：`player/hotplug/linux.rs` 的 1 秒 timer 每 tick `timer_default.borrow().clone()` 克隆默认 sink 名，`watch.preferred.clone()` 克隆含三个字符串的 `OutputPreference`，`sinks.values().find(...).cloned()` 克隆 `SinkNode`；随后又克隆 `node.name`/`node.description` 构造 `effective`/`preferred_effective` 并每次写 `watch.watched`。
  - 修改：整个 tick 借用 `default`/`sinks` 的 `RefCell`，比较与选择都使用 `&str`；仅在 `seen_default`、`watched`、`preferred_name` 真的变化时 clone；`watch.preferred.take()` 临时取出偏好供 `claim_step` 可变借用后原样放回，不再克隆；匹配的 `SinkNode` 直接借用，`effective`/`preferred_effective` 保持借用，`output_recovered` 接收借用描述。

- **D10 歌词查找缓存命中克隆整份 `LyricDoc` 并重复分配路径**
  - 证据：`lyrics_lookup.rs` 的 `Slot::Found(LyricDoc)` 导致 `slot()` 每次 `.cloned()` 克隆整份文档（所有行、词、翻译），`get()` 返回时又克隆一次；本地命中 `Slot::Found(doc.clone())` 还先克隆再返回；`put`/`enqueue` 对同一路径 `to_string()` 两次。
  - 修改：缓存值改为 `Arc<LyricDoc>`，`get()` 返回 `Option<Arc<LyricDoc>>`；`HashMap`/`VecDeque` 键和 worker 队列共用 `Arc<str>`，enqueue 先检查 `Pending` 再分配 key，worker 直接复用收到的 key；本地命中只 `Arc::new` 一次并同时存入缓存和返回；IPC handler 序列化 `doc.as_deref()`。补缓存命中 `Arc::ptr_eq` 测试。

- **D11 响度分析对 blocks 收集两次中间 Vec**
  - 证据：`loudness.rs::integrated_from_blocks` 先 `collect` 出绝对门限 `Vec<f64>`，再消费它过滤生成相对门限 `Vec<f64>`，长曲可产生数万项临时分配。
  - 修改：改为两遍遍历 blocks，用和与计数计算平均能量；第二遍保持 `energy > absolute_gate && energy > relative_gate` 的严格判定，结果与旧过滤语义一致。补对照参考实现的双门限单测。

- **D12 配置/状态写入先序列化到整块 `String`/`Vec`**
  - 证据：`prefs::write_prefs` 用 `prefs.to_string()` 生成整份 JSON String 再写；`config.rs::save_to` 与 `supervisor.rs::save_state` 用 `serde_json::to_vec_pretty` 生成完整 `Vec<u8>` 再写。
  - 修改：三处都改为创建临时文件后 `serde_json::to_writer_pretty(BufWriter::new(file), ...)`、`flush` 后 `rename`，失败删除临时文件；原子替换与临时文件命名策略保持不变。

- **D13 「关于」页每帧过滤、排序、分组、统计**
  - 证据：`app/view/about.rs::about_page` 每帧调用 `filtered`（collect + sort + 生成嵌套 groups Vec），`texts_for` 每个许可组都 `split` 并 `collect::<Vec<&str>>()`，`NOTICES_FILE.lines().count()` 与依赖总数/许可种数每帧扫描计算。
  - 修改：`App` 新增 `about_groups` 缓存，`groups_for_query(query.trim())` 仅在初始化与 `Message::AboutQuery` 时重算；`texts_for` 返回无分配迭代器，`declaration_names` 按 SPDX token 边界匹配；依赖摘要和声明行数用 `OnceLock` 缓存。补许可 token 边界测试。

- **D14 封面缩略图任务的专辑 key/候选列表克隆**
  - 证据：`services/library.rs::request_thumbs` 为每个专辑构造 `Vec<String>` 候选并 clone `group.key` 到 requested/thumbs/pending；`wall::spawn` 返回 String key，每条消息再克隆 key。
  - 修改：`request_thumbs` 每个专辑只分配一个 `Arc<str>` key，在 `wall_requested`/`wall_thumbs`/pending/`ThumbReady` 间共享；候选列表一次构造后转为 `Arc<[String]>` 交给 worker；`wall::spawn` 接受/返回 `Arc<str>` key，worker 发送结果只克隆 Arc；`wall_thumbs`/`wall_requested` 改以 `Arc<str>` 为键，视图借用 `&str` 查找。

- **D15 `PlayerState` 轮询整体克隆完整 `Track`**
  - 证据：`PlayerState.track` 是 `Option<Track>`，`Player::state()` 每次克隆整个状态（UI 每 500 ms、Windows tray 每秒），其中 Track 含几十个字符串/可选字段；`PlayerCommand::Load`/`PlayQueue`、`Shared.pending_track`、`Shared::begin`/`advance_to`、`Flow` 与 `native_dsd` 状态也各自持有/克隆 `Track`。
  - 修改：`PlayerState.track` 改为 `Option<Arc<Track>>`（启用 serde `rc` 特性，IPC JSON 形状不变）；`PlayerCommand::Load` 传 `Arc<Track>`、`PlayQueue` 传 `Vec<Arc<Track>>`，`Flow` 同步；`Player::load`/`play_queue` 只 `Arc::new` 一次并在状态与命令间共享；`PendingTrack` 类型别名保存 `(Arc<Track>, u64)`；`Shared::begin`/`begin_native`/`advance_to`、`PlaybackContext`、`play_file`/`start_context`、`native_dsd` 的 `NativeDsdState.track` 全部携带 `Arc<Track>`。`state()` 快照中的曲目与队列/待提升状态共享同一分配，UI/托盘轮询只增引用计数。

## 执行记录

| 日期 | 项目 | 状态 | 说明 |
|---|---|---|---|
| 2026-12-17 | P1-1 | 已修复 | `AlbumGroup` 在 `album_groups` 时缓存逻辑歌曲分组与 `SongKey`；专辑页改用 `album_song_views`/缓存 key，不再每帧创建 `HashMap` 或重新归一化元数据。 |
| 2026-12-17 | P1-2 | 已修复 | `SongKey::normalize` 改为单次写入预分配 `String`；`dedupe_tracks` 为 `Vec`/`HashMap` 预分配；`quality_label` 单缓冲构造并避免逐个 `format!`/codec 大写临时分配。 |
| 2026-12-17 | P1-3 | 已修复 | `db/schema.rs::migrate` 通过 `table_columns` 一次读取 `PRAGMA table_info(tracks)`，迁移列统一列表处理，去掉 12 次重复 PRAGMA。 |
| 2026-12-17 | P1-4 | 已修复 | 歌单清理改为 `playlist_items LEFT JOIN tracks` 一次性取回行并在内存保留质量等级，去掉逐项 `track_by_path_on` 与重复查询；`append_playlist_item`/`set_playlist_items` 只查 tag 三列构造 `SongKey` 并预分配集合；`playlist_items` 流式写入结果不再二次收集。 |
| 2026-12-17 | P1-5 | 已修复 | `variant::dedupe_tracks_with_index` 在一次去重中记录选中歌曲并映射到新队列位置，移除 `player.play_queue` 去重后对整条队列逐个重建 `SongKey` 的线性回查。 |
| 2026-12-17 | P1-6 | 已修复 | `App` 持有按路径预格式化的 `quality_labels` 缓存（`apply_library` 时重建），`App::quality_label` 返回 `Cow` 借用缓存；专辑页/抽屉/歌单不再每帧调用 `quality_label` 分配；`track_artist` 改为返回 `&str`，抽屉副标题用多段 `text` 代替逐帧 `format!`；补充缓存单测。 |
| 2026-12-17 | P1-7 | 已修复（第 2 块复核纠正） | 原审计把头文件里的 `500` 当成 bps 改成 `500_000` 是误判：`lofty::AudioProperties::audio_bitrate()` 与 DSD 扫描路径存的都是 kbps。第 2 块改为 `MP4_LOSSLESS_HINT_KBPS = 500`，并同步修正 `quality_label` 的 `/ 1000` 与测试数据。 |
| 2026-12-17 | P1-8 | 已修复 | `view/settings.rs`（1425 行）拆为 `view/settings/{mod,form,window,appearance,audio,themes,lyrics}.rs`；`view/shell.rs`（1033 行）拆为 `view/shell/{mod,header,chrome,controls}.rs`，纯移动保持渲染顺序与行为不变。 |
| 2026-12-17 | P2-1 | 已修复 | `model.rs` 标注 `Track.bitrate` 为 kbps；`variant.rs` 用 `MP4_LOSSLESS_HINT_KBPS = 500`，`quality_label` 直接写 `{bitrate}k`；variant 与 UI library 测试改用真实 kbps 数据；同时修正第 1 块 P1-7 的错误记录。 |
| 2026-12-17 | P2-2 | 已修复 | `scan.rs` 新增无分配 `extension_is`，`is_audio`/`is_cue`/`is_dsd` 与 `scan/cover.rs` 的 evp2/sidecar/cover_extension 判断复用它；`scan_roots` 仅 `covered` 非空时 canonicalize，`remove_missing` 对空覆盖跳过 identity。 |
| 2026-12-17 | P2-3 | 已修复 | `scan::is_dsd` 同时识别 `dsf`/`dff`，补充单测；CUE 不再为 DSDIFF 展开 span。 |
| 2026-12-17 | P2-4 | 已修复 | `cue::resolve_media` 改为单次流式 `read_dir`，命中同 stem 立即返回，只记录唯一音频回退；反斜杠路径用 `Cow` 按需替换；新增回退/歧义单测。 |
| 2026-12-17 | P2-5 | 已修复 | `scan/cover.rs` 新增按目录缓存的 `SidecarCache` 并贯穿 `scan_roots`/`cue_spans`/`read_track_cached`；`sidecar_cover` 单遍扫描、通用图只记计数与单个候选、去掉小写分配；`cover_extension` 无分配。 |
| 2026-12-17 | P2-6 | 已修复 | `analysis::group_tracks` 改为单次 entry 查找 + 有序 Vec 建组；`measured` 改为借用 `HashSet<&str>`；`db::set_album_loudness` 与新增 `db::remove_tracks_by_paths` 使用单事务；`scan::remove_missing` 批量清理；新增分组顺序单测。 |
| 2026-12-17 | P2-7 | 已修复 | `spectrum.rs` 用 `OnceLock` 共享 `Fft` 与 Hann 窗；`sample_starts` 用 u128 百分比/偏移计算，新增 `u64::MAX` 时长回归测试。 |
| 2026-12-17 | P2-8 | 已修复 | `lyrics/mod.rs` 的 `parse_timestamp` 去 Vec、复用行时间戳缓冲、`parse_words` 移动 word 文本；`lyrics/tokens.rs` 后向 `strip_suffix` 避免拼接 `covered`；`lyrics_lookup.rs` 缓存写临时文件再 rename。 |
| 2026-12-17 | P2-9 | 已修复 | `config.rs` 拆出 `load_from`/`save_to`，仅 NotFound 写默认配置，解析/读取失败保留原文件并 warn；默认值复用 `default_dsd_max`/`default_true`；新增畸形配置不覆盖与缺失配置创建单测。 |
| 2026-12-17 | P2-10 | 已修复 | `scan.rs`（1022 行）拆出 `scan/track.rs`（元数据/DSD 提取与测试），保留 `pub use read_track`；`scan.rs` 约 694 行；DSD replaygain 合并为单次帧遍历并对 peak 使用 `parse_peak`，新增单测。 |
| 2026-12-17 | P2-11 | 已修复 | `scan/cover.rs` 的 `ape_picture` 改为 BufReader + 显式剩余字节，`skip_exact` 用 seek 跳过（越界报 EOF），`read_ape_key` 同步受剩余字节限制；新增 64 KB 非图片 item 后读取封面的测试。 |
| 2026-12-17 | P2-12 | 已修复 | `lyrics_lookup.rs` 用 `SlotCache { entries, found_order }` 实现 `Found` 文档 FIFO 上限 32，超限淘汰最旧项，磁盘缓存兜底；新增有界缓存测试。 |
| 2026-12-17 | P2-13 | 已修复 | `cue.rs::parse_str`/`apply_rem` 改用 `eq_ignore_ascii_case` 匹配关键字（不再逐行大写分配），`parse_year` 直接切片解析；新增混合大小写单测。 |
| 2026-12-17 | P2-14 | 已修复 | `db/tracks.rs::paths_under_root` 使用 `path >= ?1 AND path < ?2` 范围查询走索引，再用 `Path::starts_with` 组件精确过滤；根目录/空前缀回退全表；新增尾部斜杠与相似兄弟目录单测。 |
| 2026-12-17 | P3-1 | 已修复 | `decode/mod.rs` 去掉 `to_stereo` 的立体声 `to_vec()` 和 `flat_map` 无容量收集，改为 `into_stereo` 接管所有权：双声道零拷贝移动，单声道/多声道精确预分配；新增缓冲区指针复用与声道折叠单测。 |
| 2026-12-17 | P3-2 | 已修复 | `decode/mod.rs::Decoder::Opus` 增加 `scratch: Vec<f32>`，按 `OPUS_MAX_FRAMES * channels` 只分配一次；每包解码复用该缓冲，仅复制裁切后的有效切片。 |
| 2026-12-17 | P3-3 | 已修复 | `decode/dst.rs` 去掉 `decode_frame` 成功路径前对整块输出的 `fill(0)`（文档注明失败输出由调用方替换 `DSD_SILENCE`）；`reconstruct` 用固定 `[Chan; MAX_CH]` 栈数组替代每帧 `Vec<Chan>`；去掉 `read_coefficients` 的重复系数清零；概率表只在 `len == 1` 写入 128。 |
| 2026-12-17 | P3-4 | 已修复 | `ChannelFilter` 新增 `process_into` 供复用缓冲；`Converter` 持有 `channel_bytes`/`channel_pcm`/`pcm` 工作区；`Modulator` 按声道外层遍历、单缓冲写入并复用 scratch；`ConvertedSource::next_block` 用 `split_off` 移出整组、EOF 丢弃不足一组尾部并返回 `None`；新增调制器位序布局与 EOF 尾部单测。 |
| 2026-12-17 | P3-5 | 已修复 | `decode/mod.rs` 新增 `ms_to_frames`（`u128` 中间值，`u64::try_from().unwrap_or(u64::MAX)`），`ape`/`wavpack`/DSF/DSDIFF PCM 与原始读取器的 `seek` 全部改用；新增饱和单测。 |
| 2026-12-17 | P3-6 | 已修复 | `DsfReader`/`DsfRawReader`/`DffReader`/`DffRawReader` 缓存输入块、去交织缓冲、每声道过滤输出与 DST 压缩/解码帧缓冲，复用 `process_into` 和共享 `interleave`；仅在返回时分配最终输出 Vec。 |
| 2026-12-17 | P3-7 | 已修复 | `dsd::open_raw_with_layout` 一次解析 DSF/DSDIFF 头并返回 source+layout；`open_raw` 复用；`dsd_convert::convert_source` 供已打开源复用；`DopReader`、`open_converted` 与 `native_dsd` 改用该入口，消除重复头解析/DST 帧表扫描。 |
| 2026-12-17 | P3-8 | 已修复 | `wavpack::audio_region_end` 用 `usize::try_from`/`checked_add` 校验块长度和偏移，越界分别报 overflows/truncated；`scan_cached` 仅在缓存未命中时才调用 `map.bytes()`；新增超大 `ck_size` 单测。 |
| 2026-12-17 | P3-9 | 已修复 | `Reader::open` 直接用 `eq_ignore_ascii_case` 匹配扩展名并复用同一 `&str` 填 `Hint`；`output_bits` 单次解析 `AudioParameters`；`AacDecoder::decode` 删除 `.max(1)` 后的恒真分支；新增大写扩展名分派单测。 |
| 2026-12-17 | P3-10 | 已修复 | 原 `decode/dsd.rs`（约 2000 行）拆为 `decode/dsd/{mod,dsf,dff,readers,filter,tests}.rs` 并保持公开路径/行为不变；DSDIFF 溢出注释移回 `checked_end`，为 `DffChunks` 补说明；拆分后实现文件 272–480 行，测试独立 636 行。 |
| 2026-12-17 | P4-1 | 已修复 | `player/output/process.rs::Processor::process` 拆出 pause 全零、bit-perfect/DoP 原样输出和普通效果链分支；bypass 不再乘 `gain` 或 `clamp`（新增超 ±1 样本保持不变测试），暂停提前返回并清零 level。 |
| 2026-12-17 | P4-2 | 已修复 | `player/mix.rs` 新增 `push_limited` 使用 `push_partial_slice` 按软上限整段复制，`push_blocking`/`push_pcm` 改为外层命令与等待循环（`playback.rs` 不再逐样本查询）；新增软上限与 remainder 单测。 |
| 2026-12-17 | P4-3 | 已修复 | `playback.rs::PlaybackContext` 缓存 ReplayGain mode/target/线性增益，`process_pcm` 改为 `&mut [f32]` 原位缩放并去掉 `Cow::Owned` 每块分配，`crossfade_head` 复用缓存；`decode_head` 预分配；新增 ReplayGain 原位缩放端到端测试。 |
| 2026-12-17 | P4-4 | 已修复 | `eq/mod.rs` 暴露 `Biquad::coefficients`/`set_coefficients`，`EqProcessor::apply_ramp_step` 与 `EqualLoudness::retune` 左右声道共享一次系数设计；`EqualLoudness` 缓存 `smoothing_alpha`；`LoudnessResponse::new` 在 flat 时跳过滤波器设计。 |
| 2026-12-17 | P4-5 | 已修复 | `crossfeed.rs` 增加 `set_sample_rate`：延迟按 48 kHz 参考值随流速率缩放，one-pole cutoff 用实际速率计算，`MAX_DELAY` 扩到 160 覆盖 384 kHz；`Processor::process` 传入实际速率；新增 96 kHz/384 kHz 测试。 |
| 2026-12-17 | P4-6 | 已修复 | `eq/dsp.rs::EqProcessor` 维护有效 band 索引链 `chain`，跳过关闭、0 dB peaking/shelf 静态 biquad 与未激活 dynamic；`apply_ramp_step` 在 identity 切换点重置滤波器状态，避免 ramp 回来带陈旧状态；`DynamicBand::is_active` 供链重建使用。 |
| 2026-12-17 | P4-7 | 已修复 | `resample.rs` 按 `(source_rate, target_rate)` 缓存最多 16 张 `Arc<[f32]>` 相位表并共享给各 `Polyphase`，删除 `flush` 的 `rows` 死变量，`push_frames` 预留 pending 容量；`decode::Pipeline` 使用 `push_owned` 避免校准失败 passthrough 复制；新增共享表指针测试。 |
| 2026-12-17 | P4-8 | 已修复 | 修正 `eq/mod.rs` 与 `eq/response.rs` 被拆断的 `EqResponse` 注释；`EqResponse` 只保留启用 filter，新增 `with_dynamic_boost` 供 `auto_preamp` 预构建动态 boost 响应；`magnitude_db_at` 用双角公式，`response_db` 每点只算一次 `sin_cos`。 |
| 2026-12-17 | P4-9 | 已修复 | `sink.rs::list_sinks` 改用 `sort_by_cached_key`；`is_virtual_name` 改成 ASCII 不区分大小的窗口匹配不再分配小写 String；新增大小写虚拟名测试。 |
| 2026-12-17 | P4-10 | 已修复 | Linux PipeWire 回调与 Windows `fill` 改用 `chunks_exact_mut(stride)` 顺序取帧，去掉每帧 `frame * stride` 与重复切片；`platform/format.rs::write_stereo_frame`/`quantize` 增加 `#[inline]`。 |
| 2026-12-17 | P4-11 | 已修复 | `player/hotplug/linux.rs` timer 改为直接借用 sink map values，不再每秒 clone 全部 `SinkNode`。 |
| 2026-12-17 | P4-12 | 已修复 | `player/cpu.rs::isolated_cpus` 用 `OnceLock<Vec<usize>>` 缓存 `/sys/devices/system/cpu/isolated` 解析结果并返回静态切片；Linux 输出与 native DSD 调用点同步。 |
| 2026-12-17 | P4-13 | 已修复 | `player.rs::Player::resume` 单次锁读取 `(output_notice, status)`；`Player::state` 复用一次读取的 `stream_rate`。 |
| 2026-12-17 | P4-14 | 已修复 | `platform/windows/identity.rs::scope` 用 `OnceLock<String>` 缓存 token SID/用户名的解析结果，`pipe_name`/`daemon_mutex_name` 不再重复 COM 安全查询。 |
| 2026-12-17 | P4-15 | 已修复 | `player/state.rs` 抽取 `begin_track_state`，`begin`/`begin_native` 共用状态初始化，仅 `begin` 先 `flush`。 |
| 2026-12-17 | P6-1 | 已修复 | `app/theme.rs` 新增 `COVER_CHECK_INTERVAL=1s` 与 `ensure_palette_at` 测试入口；`App.art_checked_at` 记录上次 stat 时间，路径/blur 已知时 1 秒内不再访问封面元数据，路径或 blur 变化立即检查；新增删除文件验证节流的单测。 |
| 2026-12-17 | P6-2 | 已修复 | `App` 缓存 `query_lower`/`visible_indices`/`wall_placements`/`wall_total_height`/`wall_layout_width`，在库、facet、query、resize、hover 宽度变化时刷新；`view/wall.rs` 不再重过滤/repack，`view/shell/header.rs` 用 `visible_group_count()`；`wall::pack::divide` 直接写入输入索引数组，去掉 `placed` 中间 Vec；新增墙体缓存刷新单测。 |
| 2026-12-17 | P6-3 | 已修复 | `services/library.rs` 用缓存 `query_lower` 与 `contains_lower`：ASCII 走零分配窗口 `eq_ignore_ascii_case`，无大写 Unicode 直接 `contains`，有需要才小写分配；`track_matches_query`/`song_matches_query` 复用缓存 query；新增 ASCII/CJK/德语大小写匹配测试。 |
| 2026-12-17 | P6-4 | 已修复 | `StageState` 增加 `revision`；`App` 新增 `stage_channels: StageChannelsCache` 缓存 `(revision, cover)` 的 image/buffer 通道，由 `update`/`App::default` 刷新，view 只借用；`BackgroundShader::with_pass_channels_ref` 通道未变时直接返回 self 并新增 `Arc::ptr_eq` 单测；`ShaderBuffer::channels/depth` 不再经 `pass()` 克隆。 |
| 2026-12-17 | P6-5 | 已修复 | `LineTimeline` 预计算合并文本与 token 布局哈希；`StageProgram` 状态缓存 `row_widths` 且仅在布局键（含内容哈希）变化时重建，token 用 `Cow::Borrowed`；`TextProgram` 用 `RefCell<TextLayoutCache>` 缓存测宽；`HintProgram`/`draw_hint` 借用提示；新增文本变化使哈希变化的单测。 |
| 2026-12-17 | P6-6 | 已修复 | `view/album.rs` 直接遍历 `AlbumGroup::songs`，单次遍历累计时长/艺术家/匹配数，用 `selected_song_track` 选中并用索引迭代变体 chips，借用标题等文本；不再为每首歌分配显示用 `Vec<&Track>` 或重复选音质。 |
| 2026-12-17 | P6-7 | 已修复 | `services/session.rs::poll` 用 `mem::replace` 移出旧 `PlayerState` 并借用前后路径；仅当 `selected` 不指向播放曲目时才扫描曲库；歌词请求仅在换曲或歌词存在性变化时调用 `stage.sync`，避免无歌词轮询反复重置舞台。 |
| 2026-12-17 | P6-8 | 已修复 | `view/player.rs` 借用歌曲标题/艺术家/专辑、可见歌词与翻译；副标题改为三段 `row!` 文本，去掉每帧 String 克隆与 `format!`。 |
| 2026-12-17 | P6-9 | 已修复 | `view/drawer.rs` 队列行拆为短编号与借用标题，歌单详情标题改为借用 `&str`，去掉每行标题/编号组合 String 克隆。 |
| 2026-12-17 | P6-10 | 已修复 | `ShaderEditor` 缓存 `line_numbers`、位数、行数与字符数并在编辑/切换/删除/还原/重载时刷新；view 不再重建行号字符串或复制整篇文本计字符；`elide_middle` 改用 `char_indices()` 切片，新增 Unicode 路径折叠断言。 |
| 2026-12-17 | P6-11 | 已修复 | `ShaderEditor::reconcile` 按 scene 声明逐个匹配 `(pass, path)`，保留旧草稿，只对新增/变化的 pass 调用 `read_draft`，不再 Apply 一个 pass 时重读全部 shader 文件；全部既有 reload/revert/delete 单测通过。 |
| 2026-12-17 | P6-12 | 已修复 | `services/library.rs::apply_library` 用借用路径的 `HashSet<&str>` 清理 `variant_choices`，消除整库路径 String 克隆。 |
| 2026-12-17 | P6-13 | 已修复 | `prefs::write_prefs` 改为同目录临时文件 + rename，失败清理临时文件并输出警告；不覆盖损坏原文件，既有读写 round-trip 测试通过。 |
| 2026-12-17 | P6-14 | 已修复 | `prefs.rs` 新增 `PrefsSnapshot`，`App::default` 单次读取解析 `ui.json` 并驱动 `resolve_idle_palette` 与各启动字段；`startup_view(window_mode)` 使用实际启动模式判定壁纸页；保留原独立包装函数与测试。 |
| 2026-12-17 | P6-15 | 已修复 | `wall::pack` 让 `divide` 直接写入按输入索引排列的 `&mut [Placement]`，删除中间 `placed` Vec 和回填循环；面积/无重叠/缩放/稳定性测试全部通过。 |
| 2026-12-17 | P6-16 | 已修复 | `wall.rs` 新增缩略图 accent sidecar（`#rrggbb`，临时文件+rename）、`cached_thumb`/`cached_thumb_for` 无解码快速命中；`make_thumb` 命中缩略图+accent(+tone) 时跳过 JPEG 解码和调色板提取，旧缓存首次补写 sidecar；`wall::spawn` 用 `Arc` 共享候选列表，避免每 worker 克隆；`services/library.rs::request_thumbs` 同步预填磁盘缓存缩略图并只把未命中项交给 worker；`update.rs` 的 `LibraryLoaded` 在曲库页立即触发 `request_thumbs`，不再等 500 ms tick；新增 sidecar/缓存命中单测。 |
| 2026-12-17 | D1 | 已修复 | 工具栏时间/队列标签改由 `TransportLabels` 按数值变化缓存，`format_ms_into` 复用缓冲；`crossfade_label` 常值返回 `Cow::Borrowed`；`volume_label` 改为元素片段避免字符串拼接。 |
| 2026-12-17 | D2 | 已修复 | `App` 缓存 `library_summary`/`search_summary`；顶栏计数、分组按钮、搜索摘要不再每帧 `format!`；`shorten` 未截断返回 `Cow::Borrowed`。 |
| 2026-12-17 | D3 | 已修复 | `AlbumSongGroup.number_label` 与 `App.duration_labels` 缓存；专辑行使用 `PlayAlbumAt`/`SelectVariant(index)` 避免 key/路径每帧克隆；标题摘要单次构造。 |
| 2026-12-17 | D4 | 已修复 | `send_eq` 预览借用 draft、`solo_preset` 仅 solo 时克隆；`record_eq_sent(false)` 不克隆整份 preset；`EqEditor.saved_names` 缓存并在配置合并后刷新，EQ 页 pick_list 借用切片。 |
| 2026-12-17 | D5 | 已修复 | `App.data_dir` 缓存；Shader 工作台路径/状态/文件名返回 `Cow`，workspace 每次 pass 列表计算一次；`cursor_label`/`character_label` 缓存并修复行号刷新比较；`channel_options` 缓存为 `Arc<[ChannelSource]>` 供 4 个 pick_list 借用，静态 iChannel 标签。 |
| 2026-12-17 | D6 | 已修复 | 新增 `prefs::ui_stamp()` 文件指纹；歌词浮层改为每秒最多检查一次指纹，仅变更时重新读取字体/字号，`poll` 不再每 tick 克隆 track path，`view` 借用 `LyricDoc` 行/翻译/下一行；补 `ui_stamp` 单测。 |
| 2026-12-17 | D8 | 已修复 | `db/tracks.rs` 与 `db/playlists.rs` 用列宏 + `concat!` 生成静态 SQL 常量，消除每次查询的 `format!` SQL 分配。 |
| 2026-12-17 | D9 | 已修复 | `QueueState`/`Pending`/共享镜像队列改用 `Arc<Track>`/`Arc<[Arc<Track>]>`，切歌与 `mirror_queue` 只增减 Arc 计数，不再深拷贝整份 Track 或整条队列；`Player::queue()` 仅在 IPC 输出时展开 owned Vec；补 Arc 复用单测。 |
| 2026-12-17 | D7 | 已修复 | `player/hotplug/linux.rs` timer 全程借用 `default`/`sinks` 的 `RefCell`，比较与选择使用 `&str`；仅在 `seen_default`/`watched`/`preferred_name` 变化时 clone，`preferred` 临时取出后原样放回，匹配的 `SinkNode` 与 `effective` 只借用，消除每秒默认名/偏好/节点/名称克隆。 |
| 2026-12-17 | D10 | 已修复 | `lyrics_lookup.rs` 缓存值改 `Arc<LyricDoc>` 并让 `get()` 返回共享引用；缓存键、FIFO 与 worker 队列共用 `Arc<str>`，enqueue 先检查 `Pending` 再分配；本地命中只包装一次并共享给缓存/调用方；engine handler 序列化 `doc.as_deref()`；补缓存 `Arc::ptr_eq` 测试。 |
| 2026-12-17 | D11 | 已修复 | `loudness::integrated_from_blocks` 改为两遍累加/计数，删除绝对门限与相对门限两个中间 `Vec<f64>`，保持原有严格双门限判定；补对照参考实现测试。 |
| 2026-12-17 | D12 | 已修复 | `prefs::write_prefs`/`config::save_to`/`supervisor::save_state` 改为临时文件 + `BufWriter` + `serde_json::to_writer_pretty` + flush + rename，失败清理临时文件，不再生成整份 JSON String/Vec 副本。 |
| 2026-12-17 | D13 | 已修复 | `App` 缓存 `about_groups`，仅在 `AboutQuery` 变化时重算过滤/排序/分组；`texts_for` 改无分配迭代器并按 SPDX token 边界匹配；依赖摘要与声明行数用 `OnceLock` 缓存；补 token 边界测试。 |
| 2026-12-17 | D14 | 已修复 | `request_thumbs` 每个专辑共享一个 `Arc<str>` key，候选列表转 `Arc<[String]>` 交给 `wall::spawn`；`wall::spawn`/`ThumbReady`/`wall_thumbs`/`wall_requested` 使用 `Arc<str>` 键，视图借用 `&str` 查找，消除每专辑 key 与 worker 结果克隆。 |
| 2026-12-17 | D15 | 已修复 | `PlayerState.track` 改 `Option<Arc<Track>>`，`PlayerCommand`/`Flow`/`PendingTrack`/`Shared::begin`/`advance_to`/`PlaybackContext`/`native_dsd` 全链路共享 `Arc<Track>`；`load`/`play_queue` 只包装一次，状态快照与待提升曲目共享同一分配，IPC JSON 不变；`QueueState` 与共享镜像队列沿用 D9 的 Arc 结构。 |
| 2026-12-17 | P5-1 | 已修复 | 新增 `ipc/pool.rs` 固定 worker pool（有界队列 64、进程可用并行度 clamp 2–8、Drop 唤醒并 join），Unix socket 与 Windows named pipe 的 `serve` 改为投递连接到常驻 worker，不再每连接创建线程；新增并发上界与全任务完成单测。 |
| 2026-12-17 | P5-2 | 已修复 | IPC `MAX_MESSAGE` 提到 `protocol.rs`；Unix 客户端/服务端通过受限 `take(MAX_MESSAGE + 1)` 读取并拒绝超限消息，服务端对空连接 EOF 静默返回，不再把仅探测连接记成坏请求；Windows 同步使用共享上限和统一错误文案；新增超限与正常行单测。 |
| 2026-12-17 | P5-3 | 已修复 | `ipc/windows.rs::serve` 对 `create_instance` 失败改为 warning + 100 ms 退避重试，连接错误继续清理句柄重试；实例通过固定 worker pool 处理，Windows 交叉 `cargo check` 通过。 |
| 2026-12-17 | P5-4 | 已修复 | `db/tracks.rs` 新增 `tracks_by_paths` 与 `spans_for_media_many`（单连接/单 prepared statement，媒体路径去重）；`engine/handlers/player.rs::resolve_paths` 改为批量查找现有路径、一次读取扫描选项、批量展开 CUE span；未索引文件 upsert 后直接复用扫描 Track，`resolve_track_path` 不再二次 `get_track`；新增 DB 批量/CUE 分组单测。 |
| 2026-12-17 | P5-5 | 已修复 | `Engine::config_lock` 移到 `engine/handlers/mod.rs` 统一返回 `Result<MutexGuard<Config>>`；output/lyrics/library handler 的读写全部使用并传播锁错误，删除吞咽中毒锁的 `if let Ok`；`music_roots`/`scan_options` 返回 `Result` 并更新调用点。 |
| 2026-12-17 | P5-6 | 已修复 | `Player` 新增 `queue_paths()`，只在队列锁内克隆路径字符串；`playlist.save_queue` 改用该方法，不再克隆完整 `Track` 元数据。 |
| 2026-12-17 | P5-7 | 已修复 | `tray/windows.rs::now_playing` 直接读取 `engine.player.state()` 的 `PlaybackStatus::as_str()` 与借用 Track 标题/艺术家，去掉每秒 `dispatch("player.state")` 的 JSON 序列化/解析和 `serde_json::Value` 字段查找。 |
| 2026-12-17 | P5-8 | 已修复 | `supervisor::save_state` 临时文件名加进程 id，写入或 rename 失败时清理临时文件，避免多个启动进程争用固定 `state.json.tmp`。 |
| 2026-12-17 | P5-9 | 已修复 | `ctl.rs` 删除 `analyze` 分支不可达的 `|| command == "loudness"` 条件（前面的 loudness 分支总是返回），`lyric` 命令改为借用 `state.track.path.as_str()`，不再克隆路径。 |

# 技术债务

按问题记录尚未修复的已知债务、复现范围、影响和验收条件。

## 1. 分类任务：15 首 4 声道 Opus 解码失败

- 记录日期：2026-12-24
- 状态：已修复（2026-12-25）。升级 `rusty-opus 1.2.1`，按 OpusHead 使用
  `OpusMSDecoder`，多声道 Opus 按 Vorbis 顺序下混为 stereo；新增 quad/5.1
  夹具测试。真实曲库重启后重跑分类确认验收结果
- 来源：MusicNN 人声/纯音乐分类任务，`已处理 2205/2205`，
  `分析 2190`，`错误 15`，曲库分类卡片显示 `未分类 15`
- 共同错误：

  ```text
  audio: opus decoder: invalid number of channels
  ```

- 共同特征：全部为 `Opus`、`channels = 4`、`48000 Hz`，位于同一个 5.1 DTS-CD
  转 Opus 目录：
  `/home/swordreforge/音乐/Carpenters/Carpenters - Now And Then/DTS-CD (5.1 FLAC)/`

### 失败清单（15 首，均无 `track_vocal` 行）

| # | 路径 | 标题 | 专辑 | 声道 | 采样率 | 大小 |
|---|---|---|---|---|---|---|
| 1 | `.../DTS-CD (5.1 FLAC)/01 - Sing.opus` | Sing | Now & Then (DTS-CD) | 4 | 48000 | 7,405,777 |
| 2 | `.../DTS-CD (5.1 FLAC)/02 - This Masquerade.opus` | This Masquerade | Now & Then (DTS-CD) | 4 | 48000 | 10,987,916 |
| 3 | `.../DTS-CD (5.1 FLAC)/03 - Heather.opus` | Heather | Now & Then (DTS-CD) | 4 | 48000 | 6,733,564 |
| 4 | `.../DTS-CD (5.1 FLAC)/04 - Jambalaya (On The Bayou).opus` | Jambalaya (On The Bayou) | Now & Then (DTS-CD) | 4 | 48000 | 8,219,926 |
| 5 | `.../DTS-CD (5.1 FLAC)/05 - I Can't Make Music.opus` | I Can't Make Music | Now & Then (DTS-CD) | 4 | 48000 | 7,757,490 |
| 6 | `.../DTS-CD (5.1 FLAC)/06 - Yesterday Once More.opus` | Yesterday Once More | Now & Then (DTS-CD) | 4 | 48000 | 8,393,085 |
| 7 | `.../DTS-CD (5.1 FLAC)/07 - Fun, Fun, Fun.opus` | Fun, Fun, Fun | Now & Then (DTS-CD) | 4 | 48000 | 3,944,471 |
| 8 | `.../DTS-CD (5.1 FLAC)/08 - The End Of The World.opus` | The End Of The World | Now & Then (DTS-CD) | 4 | 48000 | 5,798,845 |
| 9 | `.../DTS-CD (5.1 FLAC)/09 - Da Doo Ron Ron.opus` | Da Doo Ron Ron | Now & Then (DTS-CD) | 4 | 48000 | 4,081,008 |
| 10 | `.../DTS-CD (5.1 FLAC)/10 - Deadman's Curve.opus` | Deadman's Curve | Now & Then (DTS-CD) | 4 | 48000 | 3,995,377 |
| 11 | `.../DTS-CD (5.1 FLAC)/11 - Johnny Angel.opus` | Johnny Angel | Now & Then (DTS-CD) | 4 | 48000 | 3,622,460 |
| 12 | `.../DTS-CD (5.1 FLAC)/12 - The Night Has A Thousand Eyes.opus` | The Night Has A Thousand Eyes | Now & Then (DTS-CD) | 4 | 48000 | 5,146,059 |
| 13 | `.../DTS-CD (5.1 FLAC)/13 - Our Day Will Come.opus` | Our Day Will Come | Now & Then (DTS-CD) | 4 | 48000 | 4,756,725 |
| 14 | `.../DTS-CD (5.1 FLAC)/14 - One Fine Day.opus` | One Fine Day | Now & Then (DTS-CD) | 4 | 48000 | 3,949,320 |
| 15 | `.../DTS-CD (5.1 FLAC)/15 - Yesterday Once More (Reprise).opus` | Yesterday Once More (Reprise) | Now & Then (DTS-CD) | 4 | 48000 | 2,582,372 |

完整路径前缀：`/home/swordreforge/音乐/Carpenters/Carpenters - Now And Then/`。

### 初步定位

- `decode/mod.rs` 的 Opus 路径把 Symphonia 报告的 `channels` 直接交给
  `rusty_opus::OpusDecoder::new(SAMPLE_RATE, channels)`。
- 当前 MediaNN 分类只要求 16 kHz 单声道，但 Opus reader 在打开文件时即因
  4 声道构造失败，窗口解码全部报错。
- 这些曲目未写入 `track_vocal`，分类 UI 显示 `未分类 15`，整理计划会把它们
  视为 unknown，不影响其他曲目但无法自动分类/移动。
- 分类任务状态只保留总 `errors` 和最后一条 `last_error`，没有持久化逐曲失败
  列表；这份清单由数据库缺失 `track_vocal` 行反查得到。

### 影响

- 该专辑（15 首，4 声道 Opus）无法分类、无法参与按分类整理和 `(Instrumental)`
  拆分。
- 若后续其他多声道 Opus（4/6 声道）进入曲库，也会重复失败。
- 播放解码路径同样依赖 `rusty_opus::OpusDecoder`，需要确认是否是编解码器
  声道支持限制而非仅分类读取路径问题。

### 已实施修复（2026-12-25）

1. `rusty-opus` 从 `1.0.2` 升级到 `1.2.1`，使用 `ChannelLayout::from_opus_head`
   解析 Symphonia 放进 `extra_data` 的完整 OpusHead；`1–2` 声道继续走
   `OpusDecoder`，多声道走 `OpusMSDecoder`，reset/seek 按保存的 layout 重建。
2. 多声道 family 1 在 Decoder 输出阶段按标准 Vorbis 声道顺序下混为 stereo
   （与 ffmpeg `-ac 2` 默认系数一致：前置 1.0、中置/环绕 0.707、丢弃 LFE，
   4.0/5.1/7.1 均覆盖）；family 255 无固定声道语义时取前两个 mapped 声道。
3. 新增 `tests/fixtures/opus_quad.opus`（4 声道 4.0）与
   `opus_5_1.opus`（6 声道 5.1）回归夹具，覆盖打开、16 kHz 分类窗口重采样、
   seek 后重建、stereo 下混；另有 Vorbis 声道顺序/系数单测。
4. 逐曲失败列表持久化尚未单独实现；当前失败日志的 `last_error` 已包含路径，
   可按需再增加有限长度列表。

### 验收

- 上述 15 首均能成功 `ctl vocal analyze`（或 UI 重新分析）并生成 `track_vocal` 行。
- `已处理 2205/2205` 时 `analyzed = 2205`、`errors = 0`、`未分类 = 0`。
- 4 声道 Opus 的播放与 16 kHz 单声道分类窗口都可工作，且不引入 2 声道回归。

## 2. 按分类整理仍不写 `(Instrumental)` 音频标签

- 记录日期：2026-12-25；设计确认/实现：2026-12-26
- 状态：已实现。`organize` 的 `mode: album` 保持原有拆分规则，并在器乐侧/整张器乐专辑
  apply 时把实际音频标签 Album 写为 `原专辑名 (Instrumental)`（复用
  `metadata/write.rs` 临时副本+原子替换+读回校验），记录在 organizer journal v3 的
  `tags` 中，带写前 hash CAS、写后 hash 与外部修改冲突保护；失败/回滚按逆序恢复标签、
  移动文件与 DB/封面。计划阶段会探测实际标签：已带后缀则跳过写入；不支持的格式/不可读
  标签在计划阶段报 conflict（不能只改目录/DB 假装成功）。
- 分类边界：`track_vocal` 已删除 `mtime/size` stale 判定、`library.vocal.cleanup` 与
  UI 过期/清理；元数据写入/重扫/标签改写对歌曲分类零副作用（不删除、不改判、不标过期，
  不保存音频指纹）。只有显式 `vocal analyze force` 或人工 `library.vocal.set` 改分类。
- 验收（已测）：拆分后的器乐文件探针读回 Album 带 `(Instrumental)`，DB/目录/UI 分组一致；
  CUE 全部人工判定为器乐时写整张媒体标签；重扫不合并；rollback 恢复原音频标签/目录/DB/
  封面；标签写入失败自动回滚已写标签与移动/DB；apply 后外部改标签回滚报冲突并保留文件；
  journal v2 仍可加载；元数据补全 apply/rollback 后 `track_vocal` class/source/score 不变。

# v1vid-tool

`v1vid` 的纯 Rust 逻辑层库，当前只包含人声 / 纯音乐分类（`vocal`）。
不产生新二进制、不依赖 `v1vid-core`、不做解码、SQLite、IPC、UI 或文件移动。

## 结构

```text
src/lib.rs
src/vocal/
  mod.rs       VocalConfig / TrackVocalResult / classify_pcm_16k
  window.rs    16 kHz 单声道 PCM 的 3 秒窗口采样
  mel.rs       MusicNN 的 96-bin Slaney log-mel（187 x 96）
  musicnn.rs   safetensors 解析 + 纯 Rust MusicNN MTT 推理
  score.rs     tag 映射、top25/mean/p90/max/median 聚合、三态阈值
  error.rs     VocalError
assets/
  musicnn-mtt.safetensors   内置权重（约 3.1 MB）
LICENSES/
  MusicNN.txt               版权与 ISC 风格许可
```

## 对外 API

```rust
use v1vid_tool::vocal::{MusicnnMtt, VocalConfig, classify_pcm_16k};

let model = MusicnnMtt::bundled()?;
let config = VocalConfig::default(); // low=0.52, high=0.60, 3s window, top25
let result = classify_pcm_16k(&samples_16k_mono, &model, &config)?;
println!("{} {}", result.class.as_str(), result.score);
```

输入必须是 16 kHz 单声道 `f32` 采样；解码、重采样、CUE span 选择和任务/存储留在
`v1vid-core`。空窗口返回 `VocalError::EmptyWindow`；全静音 PCM 返回
`VocalClass::Unknown` 和 0 分。

## 验证

```bash
cargo test -p v1vid-tool --release
```

- `mel`、`tag_score`、窗口采样、聚合和阈值有单元测试。
- `bundled_model_matches_the_python_golden_on_deterministic_noise` 对齐 Python 原型
  的 log-mel 和 MusicNN 输出（误差 < 1e-3）。
- 额外用真实曲目抽查过：周杰伦《晴天》Python 报告 `0.7816487`，Rust `classify_pcm_16k`
  得到 `0.7816487`、`vocal`、23 个窗口，结果一致。
- release 下单窗口约 0.2 秒；23 个窗口用线程并行约 1.5 秒（当前测试机）。

## 边界

- 权重许可证见 `LICENSES/MusicNN.txt`；生产分发时并入 `THIRD_PARTY_NOTICES.md`。
- 模型只判“有人声参与”，不判歌词语义；无词吟唱/合唱仍可能判 vocal，由上层保留
  `unknown` 和手动标记兜底。
- 暂不接 `v1vid-core`；下一步是 core 的 `VocalJob`、`track_vocal` 表和
  `library.vocal.*`。

//! Pure-Rust MusicNN MTT inference.
//!
//! The embedded weights are the 3.1 MB `model.safetensors` from
//! `oriyonay/musicnn-pytorch`; see `LICENSES/MusicNN.txt`.

use std::collections::HashMap;

use serde_json::Value;

use crate::vocal::error::VocalError;
use crate::vocal::mel::{N_MELS, PATCH_FRAMES, log_mel_patch};
use crate::vocal::score::tag_score;
use crate::vocal::simd;

#[derive(Debug, Clone)]
struct Tensor {
    shape: Vec<usize>,
    data: Vec<f32>,
}

#[derive(Debug, Clone)]
struct Weights {
    tensors: HashMap<String, Tensor>,
}

impl Weights {
    fn parse(bytes: &[u8]) -> Result<Self, VocalError> {
        if bytes.len() < 8 {
            return Err(VocalError::InvalidModel("model file is too short".into()));
        }
        let header_len = u64::from_le_bytes(
            bytes[..8]
                .try_into()
                .map_err(|_| VocalError::InvalidModel("bad model header".into()))?,
        ) as usize;
        let data_start = 8usize
            .checked_add(header_len)
            .filter(|&end| end <= bytes.len())
            .ok_or_else(|| VocalError::InvalidModel("bad model header length".into()))?;
        let header: Value = serde_json::from_slice(&bytes[8..data_start])
            .map_err(|error| VocalError::InvalidModel(format!("bad model header: {error}")))?;
        let object = header
            .as_object()
            .ok_or_else(|| VocalError::InvalidModel("model header is not an object".into()))?;
        let payload = &bytes[data_start..];
        let mut tensors = HashMap::with_capacity(object.len());
        for (name, info) in object {
            let dtype = info
                .get("dtype")
                .and_then(Value::as_str)
                .unwrap_or_default();
            if dtype != "F32" {
                continue;
            }
            let shape: Vec<usize> = info
                .get("shape")
                .and_then(Value::as_array)
                .ok_or_else(|| VocalError::InvalidModel(format!("{name}: missing shape")))?
                .iter()
                .map(|value| value.as_u64().map(|value| value as usize))
                .collect::<Option<Vec<_>>>()
                .ok_or_else(|| VocalError::InvalidModel(format!("{name}: bad shape")))?;
            let offsets = info
                .get("data_offsets")
                .and_then(Value::as_array)
                .ok_or_else(|| VocalError::InvalidModel(format!("{name}: missing offsets")))?;
            if offsets.len() != 2 {
                return Err(VocalError::InvalidModel(format!("{name}: bad offsets")));
            }
            let start = offsets[0]
                .as_u64()
                .ok_or_else(|| VocalError::InvalidModel(format!("{name}: bad offset")))?
                as usize;
            let end = offsets[1]
                .as_u64()
                .ok_or_else(|| VocalError::InvalidModel(format!("{name}: bad offset")))?
                as usize;
            if end > payload.len() || end < start {
                return Err(VocalError::InvalidModel(format!(
                    "{name}: offset out of range"
                )));
            }
            let count: usize = shape.iter().product();
            if end - start != count * 4 {
                return Err(VocalError::InvalidModel(format!(
                    "{name}: byte length does not match shape"
                )));
            }
            let data = payload[start..end]
                .as_chunks::<4>()
                .0
                .iter()
                .map(|chunk| f32::from_le_bytes(*chunk))
                .collect();
            tensors.insert(name.clone(), Tensor { shape, data });
        }
        Ok(Self { tensors })
    }

    fn tensor(&self, name: &str) -> Result<&Tensor, VocalError> {
        self.tensors
            .get(name)
            .ok_or_else(|| VocalError::InvalidModel(format!("missing tensor: {name}")))
    }

    fn vector(&self, name: &str, expected_len: usize) -> Result<Vec<f32>, VocalError> {
        let tensor = self.tensor(name)?;
        if tensor.data.len() != expected_len {
            return Err(VocalError::InvalidModel(format!(
                "{name}: expected {expected_len} values, got {}",
                tensor.data.len()
            )));
        }
        Ok(tensor.data.clone())
    }
}

#[derive(Debug, Clone)]
struct BatchNorm {
    scale: Vec<f32>,
    shift: Vec<f32>,
}

impl BatchNorm {
    fn from_weights(weights: &Weights, prefix: &str, channels: usize) -> Result<Self, VocalError> {
        const EPS: f32 = 0.001;
        let weight = weights.vector(&format!("{prefix}.weight"), channels)?;
        let bias = weights.vector(&format!("{prefix}.bias"), channels)?;
        let mean = weights.vector(&format!("{prefix}.running_mean"), channels)?;
        let variance = weights.vector(&format!("{prefix}.running_var"), channels)?;
        let scale: Vec<f32> = weight
            .iter()
            .zip(variance.iter())
            .map(|(&weight, &variance)| weight / (variance + EPS).sqrt())
            .collect();
        let shift: Vec<f32> = bias
            .iter()
            .zip(mean.iter())
            .zip(scale.iter())
            .map(|((&bias, &mean), &scale)| bias - mean * scale)
            .collect();
        Ok(Self { scale, shift })
    }

    fn apply(&self, values: &mut [f32]) {
        if self.scale.len() == 1 {
            let scale = self.scale[0];
            let shift = self.shift[0];
            for value in values {
                *value = *value * scale + shift;
            }
        } else {
            for (value, (&scale, &shift)) in values
                .iter_mut()
                .zip(self.scale.iter().zip(self.shift.iter()))
            {
                *value = *value * scale + shift;
            }
        }
    }
}

#[derive(Debug, Clone)]
struct TimbralLayer {
    out_ch: usize,
    kh: usize,
    kw: usize,
    weight: Vec<f32>,
    conv_bias: Vec<f32>,
    bn: BatchNorm,
}

impl TimbralLayer {
    fn load(weights: &Weights, prefix: &str, mel_bins: usize) -> Result<Self, VocalError> {
        let weight_tensor = weights.tensor(&format!("{prefix}.conv_block.conv.weight"))?;
        if weight_tensor.shape.len() != 4
            || weight_tensor.shape[1] != 1
            || weight_tensor.shape[3] != mel_bins
        {
            return Err(VocalError::InvalidModel(format!(
                "{prefix}: bad conv shape"
            )));
        }
        let out_ch = weight_tensor.shape[0];
        let kh = weight_tensor.shape[2];
        Ok(Self {
            out_ch,
            kh,
            kw: mel_bins,
            weight: weight_tensor.data.clone(),
            conv_bias: weights.vector(&format!("{prefix}.conv_block.conv.bias"), out_ch)?,
            bn: BatchNorm::from_weights(weights, &format!("{prefix}.conv_block.bn"), out_ch)?,
        })
    }
}

#[derive(Debug, Clone)]
struct TemporalLayer {
    out_ch: usize,
    kernel: usize,
    weight: Vec<f32>,
    conv_bias: Vec<f32>,
    bn: BatchNorm,
}

impl TemporalLayer {
    fn load(weights: &Weights, prefix: &str, kernel: usize) -> Result<Self, VocalError> {
        let out_ch = 51;
        let weight =
            weights.vector(&format!("{prefix}.conv_block.conv.weight"), out_ch * kernel)?;
        Ok(Self {
            out_ch,
            kernel,
            weight,
            conv_bias: weights.vector(&format!("{prefix}.conv_block.conv.bias"), out_ch)?,
            bn: BatchNorm::from_weights(weights, &format!("{prefix}.conv_block.bn"), out_ch)?,
        })
    }
}

#[derive(Debug, Clone)]
struct MidConvLayer {
    out_ch: usize,
    kernel: usize,
    in_ch: usize,
    weight: Vec<f32>,
    conv_bias: Vec<f32>,
    bn: BatchNorm,
}

impl MidConvLayer {
    fn load(weights: &Weights, prefix: &str) -> Result<Self, VocalError> {
        let weight_tensor = weights.tensor(&format!("{prefix}.weight"))?;
        if weight_tensor.shape.len() != 4 || weight_tensor.shape[1] != 1 {
            return Err(VocalError::InvalidModel(format!(
                "{prefix}: bad conv shape"
            )));
        }
        let out_ch = weight_tensor.shape[0];
        let kernel = weight_tensor.shape[2];
        let in_ch = weight_tensor.shape[3];
        let bn_prefix = prefix.trim_end_matches("_conv");
        let bn_name = match bn_prefix {
            "midend.c1" => "midend.c1_bn",
            "midend.c2" => "midend.c2_bn",
            "midend.c3" => "midend.c3_bn",
            other => {
                return Err(VocalError::InvalidModel(format!(
                    "unexpected midend prefix: {other}"
                )));
            }
        };
        Ok(Self {
            out_ch,
            kernel,
            in_ch,
            weight: weight_tensor.data.clone(),
            conv_bias: weights.vector(&format!("{prefix}.bias"), out_ch)?,
            bn: BatchNorm::from_weights(weights, bn_name, out_ch)?,
        })
    }
}

/// Pure-Rust MusicNN MTT model.
#[derive(Debug, Clone)]
pub struct MusicnnMtt {
    bn_input: BatchNorm,
    timbral_1: TimbralLayer,
    timbral_2: TimbralLayer,
    temp_1: TemporalLayer,
    temp_2: TemporalLayer,
    temp_3: TemporalLayer,
    mid_c1: MidConvLayer,
    mid_c2: MidConvLayer,
    mid_c3: MidConvLayer,
    backend_bn_in: BatchNorm,
    backend_fc1_weight: Vec<f32>,
    backend_fc1_bias: Vec<f32>,
    backend_bn_fc1: BatchNorm,
    backend_fc2_weight: Vec<f32>,
    backend_fc2_bias: Vec<f32>,
}

impl MusicnnMtt {
    /// Load the embedded production-candidate weights.
    pub fn bundled() -> Result<Self, VocalError> {
        Self::from_safetensors(include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/assets/musicnn-mtt.safetensors"
        )))
    }

    /// Parse the Hugging Face safetensors file and construct the network.
    pub fn from_safetensors(bytes: &[u8]) -> Result<Self, VocalError> {
        let weights = Weights::parse(bytes)?;
        let bn_input = BatchNorm::from_weights(&weights, "bn_input", 1)?;
        let timbral_1 = TimbralLayer::load(&weights, "timbral_1", 38)?;
        let timbral_2 = TimbralLayer::load(&weights, "timbral_2", 67)?;
        let temp_1 = TemporalLayer::load(&weights, "temp_1", 128)?;
        let temp_2 = TemporalLayer::load(&weights, "temp_2", 64)?;
        let temp_3 = TemporalLayer::load(&weights, "temp_3", 32)?;
        let mid_c1 = MidConvLayer::load(&weights, "midend.c1_conv")?;
        let mid_c2 = MidConvLayer::load(&weights, "midend.c2_conv")?;
        let mid_c3 = MidConvLayer::load(&weights, "midend.c3_conv")?;
        let backend_bn_in = BatchNorm::from_weights(&weights, "backend.bn_in", 1506)?;
        let backend_fc1_weight = weights.vector("backend.fc1.weight", 200 * 1506)?;
        let backend_fc1_bias = weights.vector("backend.fc1.bias", 200)?;
        let backend_bn_fc1 = BatchNorm::from_weights(&weights, "backend.bn_fc1", 200)?;
        let backend_fc2_weight = weights.vector("backend.fc2.weight", 50 * 200)?;
        let backend_fc2_bias = weights.vector("backend.fc2.bias", 50)?;
        Ok(Self {
            bn_input,
            timbral_1,
            timbral_2,
            temp_1,
            temp_2,
            temp_3,
            mid_c1,
            mid_c2,
            mid_c3,
            backend_bn_in,
            backend_fc1_weight,
            backend_fc1_bias,
            backend_bn_fc1,
            backend_fc2_weight,
            backend_fc2_bias,
        })
    }

    /// Score one 16 kHz mono window.
    pub fn score_window(&self, samples: &[f32]) -> Result<f32, VocalError> {
        let patch = log_mel_patch(samples)?;
        let probabilities = self.tag_probabilities_patch(&patch);
        tag_score(&probabilities)
    }

    /// Score several 16 kHz mono windows with the same model instance.
    ///
    /// Windows are independent, so larger batches fan out over available cores
    /// with scoped threads and preserve input order.
    pub fn score_windows(&self, windows: &[&[f32]]) -> Result<Vec<f32>, VocalError> {
        let threads = std::thread::available_parallelism()
            .map(|value| value.get())
            .unwrap_or(1)
            .min(windows.len());
        if threads <= 1 {
            return windows
                .iter()
                .map(|window| self.score_window(window))
                .collect();
        }
        if windows.len() <= threads.saturating_mul(2) {
            let results: Vec<Result<f32, VocalError>> = std::thread::scope(|scope| {
                let handles: Vec<_> = windows
                    .iter()
                    .map(|window| scope.spawn(move || self.score_window(window)))
                    .collect();
                handles
                    .into_iter()
                    .map(|handle| match handle.join() {
                        Ok(result) => result,
                        Err(_) => Err(VocalError::InvalidInput(
                            "vocal scoring worker panicked".into(),
                        )),
                    })
                    .collect()
            });
            return results.into_iter().collect();
        }
        let chunk_size = windows.len().div_ceil(threads);
        let results: Vec<Result<Vec<f32>, VocalError>> = std::thread::scope(|scope| {
            let handles: Vec<_> = windows
                .chunks(chunk_size)
                .map(|chunk| {
                    scope.spawn(move || {
                        chunk
                            .iter()
                            .map(|window| self.score_window(window))
                            .collect::<Result<Vec<f32>, VocalError>>()
                    })
                })
                .collect();
            handles
                .into_iter()
                .map(|handle| match handle.join() {
                    Ok(result) => result,
                    Err(_) => Err(VocalError::InvalidInput(
                        "vocal scoring worker panicked".into(),
                    )),
                })
                .collect()
        });
        let mut output = Vec::with_capacity(windows.len());
        for chunk in results {
            output.extend(chunk?);
        }
        Ok(output)
    }

    fn tag_probabilities_patch(&self, patch: &[f32]) -> Vec<f32> {
        debug_assert_eq!(patch.len(), PATCH_FRAMES * N_MELS);
        let mut input = patch.to_vec();
        self.bn_input.apply(&mut input);

        let timbral_1 = timbral_forward(&input, PATCH_FRAMES, N_MELS, &self.timbral_1);
        let timbral_2 = timbral_forward(&input, PATCH_FRAMES, N_MELS, &self.timbral_2);
        let temp_1 = temporal_forward(&input, PATCH_FRAMES, N_MELS, &self.temp_1);
        let temp_2 = temporal_forward(&input, PATCH_FRAMES, N_MELS, &self.temp_2);
        let temp_3 = temporal_forward(&input, PATCH_FRAMES, N_MELS, &self.temp_3);

        let frontend_width =
            timbral_1.len() / PATCH_FRAMES + timbral_2.len() / PATCH_FRAMES + 3 * 51;
        debug_assert_eq!(frontend_width, 561);
        let mut frontend = vec![0.0_f32; PATCH_FRAMES * frontend_width];
        for time in 0..PATCH_FRAMES {
            let mut offset = time * frontend_width;
            let copy_into =
                |source: &[f32], width: usize, target: &mut [f32], offset: &mut usize| {
                    target[*offset..*offset + width]
                        .copy_from_slice(&source[time * width..(time + 1) * width]);
                    *offset += width;
                };
            copy_into(&timbral_1, 204, &mut frontend, &mut offset);
            copy_into(&timbral_2, 204, &mut frontend, &mut offset);
            copy_into(&temp_1, 51, &mut frontend, &mut offset);
            copy_into(&temp_2, 51, &mut frontend, &mut offset);
            copy_into(&temp_3, 51, &mut frontend, &mut offset);
        }

        let c1 = mid_conv_forward(&frontend, PATCH_FRAMES, &self.mid_c1, None);
        let c2 = mid_conv_forward(&c1, PATCH_FRAMES, &self.mid_c2, Some(&c1));
        let c3 = mid_conv_forward(&c2, PATCH_FRAMES, &self.mid_c3, Some(&c2));

        let width = frontend_width + 3 * 64;
        debug_assert_eq!(width, 753);
        let mut max_pool = vec![f32::NEG_INFINITY; width];
        let mut mean_pool = vec![0.0_f32; width];
        for time in 0..PATCH_FRAMES {
            let front_base = time * frontend_width;
            for feature in 0..frontend_width {
                let value = frontend[front_base + feature];
                if value > max_pool[feature] {
                    max_pool[feature] = value;
                }
                mean_pool[feature] += value;
            }
            for branch in 0..3 {
                let source = match branch {
                    0 => &c1,
                    1 => &c2,
                    _ => &c3,
                };
                let feature_base = frontend_width + branch * 64;
                for feature in 0..64 {
                    let value = source[time * 64 + feature];
                    let index = feature_base + feature;
                    if value > max_pool[index] {
                        max_pool[index] = value;
                    }
                    mean_pool[index] += value;
                }
            }
        }
        let mut z = vec![0.0_f32; width * 2];
        for feature in 0..width {
            mean_pool[feature] /= PATCH_FRAMES as f32;
            z[feature * 2] = max_pool[feature];
            z[feature * 2 + 1] = mean_pool[feature];
        }
        self.backend_bn_in.apply(&mut z);

        let mut hidden = vec![0.0_f32; 200];
        for output in 0..200 {
            let row = &self.backend_fc1_weight[output * 1506..(output + 1) * 1506];
            let sum = self.backend_fc1_bias[output] + simd::dot(row, &z);
            hidden[output] = sum.max(0.0);
        }
        self.backend_bn_fc1.apply(&mut hidden);

        let mut logits = vec![0.0_f32; 50];
        for output in 0..50 {
            let row = &self.backend_fc2_weight[output * 200..(output + 1) * 200];
            let sum = self.backend_fc2_bias[output] + simd::dot(row, &hidden);
            logits[output] = 1.0 / (1.0 + (-sum).exp());
        }
        logits
    }
}

fn timbral_forward(input: &[f32], height: usize, width: usize, layer: &TimbralLayer) -> Vec<f32> {
    let mut result = vec![0.0_f32; height * layer.out_ch];
    simd::timbral_conv(
        input,
        height,
        width,
        layer.out_ch,
        layer.kh,
        layer.kw,
        &layer.weight,
        &layer.conv_bias,
        &layer.bn.scale,
        &layer.bn.shift,
        &mut result,
    );
    result
}

fn temporal_forward(input: &[f32], frames: usize, width: usize, layer: &TemporalLayer) -> Vec<f32> {
    let pad_left = (layer.kernel - 1) / 2;
    let mut result = vec![0.0_f32; frames * layer.out_ch];
    let mut sums = vec![0.0_f32; width];
    for channel in 0..layer.out_ch {
        let weights = &layer.weight[channel * layer.kernel..(channel + 1) * layer.kernel];
        let bias = layer.conv_bias[channel];
        let scale = layer.bn.scale[channel];
        let shift = layer.bn.shift[channel];
        for out_frame in 0..frames {
            simd::temporal_accumulate(
                &mut sums, input, width, weights, pad_left, out_frame, frames,
            );
            let maximum = sums
                .iter()
                .map(|&sum| (sum + bias).max(0.0) * scale + shift)
                .fold(f32::NEG_INFINITY, f32::max);
            result[out_frame * layer.out_ch + channel] = maximum;
        }
    }
    result
}

fn mid_conv_forward(
    input: &[f32],
    frames: usize,
    layer: &MidConvLayer,
    residual: Option<&[f32]>,
) -> Vec<f32> {
    let mut result = vec![0.0_f32; frames * layer.out_ch];
    simd::mid_conv(
        input,
        frames,
        layer.in_ch,
        layer.out_ch,
        layer.kernel,
        &layer.weight,
        &layer.conv_bias,
        &layer.bn.scale,
        &layer.bn.shift,
        residual,
        &mut result,
    );
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn deterministic_noise() -> Vec<f32> {
        let mut state = 0x1234_5678_u32;
        (0..48_000)
            .map(|_| {
                state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let value = (state >> 8) as f32 / 8_388_608.0 - 1.0;
                value * 0.15
            })
            .collect()
    }

    #[test]
    fn bundled_model_matches_the_python_golden_on_deterministic_noise() {
        let samples = deterministic_noise();
        let patch = log_mel_patch(&samples).unwrap();
        assert!((patch[0] - 0.805_414_7).abs() < 1e-3);
        assert!((patch[100 * 96 + 50] - 2.553_765_5).abs() < 1e-3);
        assert!((patch[186 * 96 + 95] - 2.846_379_5).abs() < 1e-3);

        let model = MusicnnMtt::bundled().unwrap();
        let probabilities = model.tag_probabilities_patch(&patch);
        assert!((probabilities[8] - 0.353_490_32).abs() < 1e-3);
        assert!((probabilities[23] - 0.201_205_54).abs() < 1e-3);
        let score = tag_score(&probabilities).unwrap();
        assert!((score - 0.449_422_32).abs() < 1e-3, "score was {score}");
    }
}

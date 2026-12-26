//! Compiled shader runtime model, channels, globals and cache keys.

use super::*;

/// Uniforms handed to one pass each frame.
#[derive(Debug, Clone, Copy)]
pub struct Globals {
    pub resolution: [f32; 2],
    pub time: f32,
    /// `iFrame`, an `int` on Shadertoy: sources use it in integer contexts.
    pub frame: i32,
    pub level: f32,
    /// 1.0 on the screen pass, which flips `fragCoord` to Shadertoy's
    /// bottom-left origin. Buffers leave it at 0.
    pub flip: f32,
    /// Slice a volume buffer pass is writing, as `iSlice`. 0 elsewhere.
    pub slice: f32,
    /// `iChannelResolution[0..4]`, each `(width, height, slices, 0)`.
    pub channels: [[f32; 4]; 4],
    /// Seconds since the previous redraw. 0 on the first frame or when the
    /// clock did not advance (a paused shader still redraws on UI events).
    pub time_delta: f32,
    /// `1 / time_delta`, or 0 when nothing elapsed.
    pub frame_rate: f32,
    /// `iDate`: UTC year, zero-based month, day of month, seconds of day.
    pub date: [f32; 4],
    /// `iChannelTime[0..4]`. There are no audio channels, so each entry is
    /// `iTime`.
    pub channel_time: [f32; 4],
    /// `iSampleRate`. A constant: no channel carries audio samples yet.
    pub sample_rate: f32,
}

impl Default for Globals {
    fn default() -> Self {
        Self {
            resolution: [0.0; 2],
            time: 0.0,
            frame: 0,
            level: 0.0,
            flip: 0.0,
            slice: 0.0,
            channels: [[0.0; 4]; 4],
            time_delta: 0.0,
            frame_rate: 0.0,
            date: utc_date(),
            channel_time: [0.0; 4],
            sample_rate: 44_100.0,
        }
    }
}

impl Globals {
    pub(super) fn bytes(&self) -> [u8; GLOBALS_BYTES] {
        // std140: vec3 at 0, floats at 12/16/20/24/28, vec4 at 32,
        // vec4[4] at 48, vec4 at 112, vec4 at 128, floats at 144/148/152
        // and four bytes of tail padding.
        let mut values = [0.0f32; GLOBALS_BYTES / 4];
        values[0] = self.resolution[0];
        values[1] = self.resolution[1];
        values[2] = 1.0;
        values[3] = self.time;
        values[5] = self.level;
        values[6] = self.flip;
        values[7] = self.slice;
        for (index, channel) in self.channels.iter().enumerate() {
            values[12 + index * 4..16 + index * 4].copy_from_slice(channel);
        }
        values[28..32].copy_from_slice(&self.date);
        values[32..36].copy_from_slice(&self.channel_time);
        values[36] = self.time_delta;
        values[37] = self.frame_rate;
        values[38] = self.sample_rate;

        let mut bytes = [0u8; GLOBALS_BYTES];
        for (index, value) in values.iter().enumerate() {
            bytes[index * 4..index * 4 + 4].copy_from_slice(&value.to_le_bytes());
        }
        // `iFrame` is an `int`, so its slot cannot go through the f32 array.
        // It sits at offset 16: after `vec3 iResolution` and `float iTime`.
        bytes[16..20].copy_from_slice(&self.frame.to_le_bytes());
        bytes
    }
}

/// Seconds between two shader clock readings, and the rate they imply.
pub(super) fn clock_delta(previous: Option<f32>, now: f32) -> (f32, f32) {
    let delta = match previous {
        Some(previous) if now > previous => now - previous,
        _ => 0.0,
    };
    (delta, if delta > 0.0 { 1.0 / delta } else { 0.0 })
}

/// `iDate` in UTC: year, zero-based month, day of month, seconds of day.
///
/// Shadertoy fills this from the browser's local date. The UI has no time-zone
/// database, so this is UTC; for a background effect the difference is the
/// hour.
pub(super) fn utc_date() -> [f32; 4] {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    let total = now.as_secs();
    let (year, month, day) = civil_from_days((total / 86_400) as i64);
    [
        year as f32,
        month as f32,
        day as f32,
        (total % 86_400) as f32 + now.subsec_nanos() as f32 / 1_000_000_000.0,
    ]
}

/// Proleptic Gregorian date for a day count since 1970-01-01, month zero-based.
///
/// Howard Hinnant's `civil_from_days`; `chrono` is not a dependency for the one
/// value a shader needs.
pub(super) fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let days = days + 719_468;
    let era = if days >= 0 { days } else { days - 146_096 } / 146_097;
    let day_of_era = days - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_index = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_index + 2) / 5 + 1;
    let month = if month_index < 10 {
        month_index + 3
    } else {
        month_index - 9
    };
    let year = if month <= 2 { year + 1 } else { year };
    (year, (month - 1) as u32, day as u32)
}

/// What a channel samples.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ChannelKey {
    None,
    /// An image file, decoded when the key changes.
    File(PathBuf),
    /// The built-in deterministic noise texture.
    Noise,
    /// The output of an earlier buffer pass.
    Buffer(usize),
}

/// One channel and how it is sampled.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ChannelSpec {
    pub key: ChannelKey,
    pub repeat: bool,
    pub linear: bool,
    /// Slices in the file. `1` is an ordinary 2D texture; more than one makes
    /// the channel a volume, sampled with `texture(iChannelN, vec3)`.
    pub depth: u32,
}

impl ChannelSpec {
    pub fn none() -> Self {
        Self {
            key: ChannelKey::None,
            repeat: true,
            linear: true,
            depth: 1,
        }
    }

    pub fn file(path: impl Into<PathBuf>) -> Self {
        Self {
            key: ChannelKey::File(path.into()),
            repeat: true,
            linear: true,
            depth: 1,
        }
    }

    pub fn buffer(slot: usize) -> Self {
        Self {
            key: ChannelKey::Buffer(slot),
            repeat: false,
            linear: true,
            depth: 1,
        }
    }

    pub fn with_depth(mut self, depth: u32) -> Self {
        self.depth = depth.max(1);
        self
    }

    pub fn with_sampling(mut self, repeat: bool, linear: bool) -> Self {
        self.repeat = repeat;
        self.linear = linear;
        self
    }
}

/// The most slices a volume pass renders. Each one is a draw call, so this is
/// a guard against a typo turning into thousands of them per frame.
pub const MAX_VOLUME_SLICES: u32 = 128;

/// The four channels, defaulting to empty.
pub type Channels = [ChannelSpec; 4];

pub fn empty_channels() -> Channels {
    [
        ChannelSpec::none(),
        ChannelSpec::none(),
        ChannelSpec::none(),
        ChannelSpec::none(),
    ]
}

/// A compiled offscreen pass.
#[derive(Debug, Clone)]
pub struct BufferPass {
    pub wgsl: String,
    pub channels: Channels,
    /// Slices the pass renders into. More than one makes the target a volume
    /// that channels sample with `texture(iChannelN, vec3)`.
    pub depth: u32,
}

impl BufferPass {
    /// A 2D pass, which is what a buffer is unless the scene says otherwise.
    pub fn flat(wgsl: String) -> Self {
        Self {
            wgsl,
            channels: empty_channels(),
            depth: 1,
        }
    }
}

/// Which changing inputs a pass actually reads.
///
/// A pass that never reads `iTime`-family globals or `iLevel` produces the
/// same pixels for the lifetime of an [`Entry`], so the frame loop can skip
/// its render pass instead of recomputing a static background every vsync.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct PassDeps {
    /// Reads `iTime`, `iFrame`, `iTimeDelta`, `iFrameRate`, `iDate` or
    /// `iChannelTime`.
    pub(super) clock: bool,
    /// Reads `iLevel`.
    pub(super) level: bool,
}

impl PassDeps {
    pub(super) fn merge(&mut self, other: Self) {
        self.clock |= other.clock;
        self.level |= other.level;
    }
}

/// One compiled pass: its WGSL, a cache key, its channels and its inputs.
#[derive(Debug, Clone)]
pub(super) struct PassSpec {
    pub(super) wgsl: Arc<String>,
    pub(super) key: u64,
    pub(super) channels: Channels,
    pub(super) deps: PassDeps,
}

impl PassSpec {
    pub(super) fn new(wgsl: String, channels: Channels) -> Self {
        let key = fnv1a(wgsl.as_bytes());
        let deps = pass_deps(&wgsl);
        Self {
            wgsl: Arc::new(wgsl),
            key,
            channels,
            deps,
        }
    }

    pub(super) fn with_channels(&self, channels: Channels) -> Self {
        Self {
            wgsl: self.wgsl.clone(),
            key: self.key,
            channels,
            deps: self.deps,
        }
    }
}

/// Maps every WGSL function to its body. Naga output has no strings or
/// preprocessor text, so a small brace scanner is enough; comments are
/// skipped so a hand-written test shader cannot spoof a dependency.
pub(super) fn wgsl_functions(wgsl: &str) -> HashMap<&str, &str> {
    let bytes = wgsl.as_bytes();
    let mut functions = HashMap::new();
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'/' && bytes.get(index + 1) == Some(&b'/') {
            index += 2;
            while index < bytes.len() && bytes[index] != b'\n' {
                index += 1;
            }
            continue;
        }
        if bytes[index] == b'/' && bytes.get(index + 1) == Some(&b'*') {
            index += 2;
            while index < bytes.len() {
                if bytes[index] == b'*' && bytes.get(index + 1) == Some(&b'/') {
                    index += 2;
                    break;
                }
                index += 1;
            }
            continue;
        }
        if !(bytes[index].is_ascii_alphabetic() || bytes[index] == b'_') {
            index += 1;
            continue;
        }
        let start = index;
        index += 1;
        while index < bytes.len() && (bytes[index].is_ascii_alphanumeric() || bytes[index] == b'_')
        {
            index += 1;
        }
        if &wgsl[start..index] != "fn" {
            continue;
        }
        while index < bytes.len() && bytes[index].is_ascii_whitespace() {
            index += 1;
        }
        if index >= bytes.len() || !(bytes[index].is_ascii_alphabetic() || bytes[index] == b'_') {
            continue;
        }
        let name_start = index;
        index += 1;
        while index < bytes.len() && (bytes[index].is_ascii_alphanumeric() || bytes[index] == b'_')
        {
            index += 1;
        }
        let name = &wgsl[name_start..index];
        let Some(open) = wgsl[index..].find('{') else {
            continue;
        };
        let body_start = index + open + 1;
        let mut depth = 1usize;
        let mut cursor = body_start;
        while cursor < bytes.len() && depth > 0 {
            match bytes[cursor] {
                b'{' => depth += 1,
                b'}' => depth -= 1,
                _ => {}
            }
            cursor += 1;
        }
        if depth == 0 {
            functions.insert(name, &wgsl[body_start..cursor - 1]);
            index = cursor;
        }
    }
    functions
}

/// Identifiers in a WGSL body, with whether a call follows (`name(`).
pub(super) fn wgsl_identifiers(body: &str) -> Vec<(&str, bool)> {
    let bytes = body.as_bytes();
    let mut identifiers = Vec::new();
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'/' && bytes.get(index + 1) == Some(&b'/') {
            index += 2;
            while index < bytes.len() && bytes[index] != b'\n' {
                index += 1;
            }
            continue;
        }
        if bytes[index] == b'/' && bytes.get(index + 1) == Some(&b'*') {
            index += 2;
            while index < bytes.len() {
                if bytes[index] == b'*' && bytes.get(index + 1) == Some(&b'/') {
                    index += 2;
                    break;
                }
                index += 1;
            }
            continue;
        }
        if !(bytes[index].is_ascii_alphabetic() || bytes[index] == b'_') {
            index += 1;
            continue;
        }
        let start = index;
        index += 1;
        while index < bytes.len() && (bytes[index].is_ascii_alphanumeric() || bytes[index] == b'_')
        {
            index += 1;
        }
        let mut lookahead = index;
        while lookahead < bytes.len() && bytes[lookahead].is_ascii_whitespace() {
            lookahead += 1;
        }
        identifiers.push((&body[start..index], bytes.get(lookahead) == Some(&b'(')));
    }
    identifiers
}

/// Reads the clock/level dependencies reachable from `mainImage`.
///
/// The generated wrapper calls `mainImage` and always unpacks the clock
/// globals, so starting from `mainImage` (rather than scanning every
/// function) keeps those wrapper-only reads out. A hand-written WGSL test
/// without `mainImage` is treated conservatively as depending on everything.
pub(super) fn pass_deps(wgsl: &str) -> PassDeps {
    let functions = wgsl_functions(wgsl);
    let Some(root) = functions.get("mainImage").copied() else {
        return PassDeps {
            clock: true,
            level: true,
        };
    };

    let mut deps = PassDeps::default();
    let mut seen = std::collections::HashSet::new();
    let mut stack = vec![root];
    while let Some(body) = stack.pop() {
        for (identifier, is_call) in wgsl_identifiers(body) {
            match identifier {
                "iTime" | "iFrame" | "iTimeDelta" | "iFrameRate" | "iDate" | "iChannelTime"
                | "v1vid_channel_time" => deps.clock = true,
                "iLevel" => deps.level = true,
                _ => {}
            }
            if is_call
                && seen.insert(identifier)
                && let Some(callee) = functions.get(identifier).copied()
            {
                stack.push(callee);
            }
        }
    }
    deps
}

/// Resolves buffer dependencies across passes and marks feedback cycles as
/// frame-driven. Image and buffer passes inherit the inputs of every buffer
/// they sample, so a static image over a clock-driven buffer still redraws.
pub(super) fn effective_deps(spec: &ShaderSpec) -> ([PassDeps; 4], PassDeps) {
    let mut own = [PassDeps::default(); 4];
    for (slot, pass) in spec.buffers.iter().enumerate() {
        if let Some(pass) = pass {
            own[slot] = pass.deps;
        }
    }

    let mut reaches = [[false; 4]; 4];
    for (slot, pass) in spec.buffers.iter().enumerate() {
        let Some(pass) = pass else { continue };
        for channel in &pass.channels {
            if let ChannelKey::Buffer(sampled) = channel.key
                && sampled < 4
            {
                reaches[slot][sampled] = true;
            }
        }
    }
    let mut image_reaches = [false; 4];
    for channel in &spec.image.channels {
        if let ChannelKey::Buffer(sampled) = channel.key
            && sampled < 4
        {
            image_reaches[sampled] = true;
        }
    }

    for middle in 0..4 {
        for start in 0..4 {
            if !reaches[start][middle] {
                continue;
            }
            for end in 0..4 {
                if reaches[middle][end] {
                    reaches[start][end] = true;
                }
            }
        }
    }
    for middle in 0..4 {
        if !image_reaches[middle] {
            continue;
        }
        for end in 0..4 {
            if reaches[middle][end] {
                image_reaches[end] = true;
            }
        }
    }

    // A pass sampling itself or a cycle of passes evolves frame by frame even
    // when it never reads iTime; keep that feedback trail running exactly as
    // before when the stage clock advances.
    for (slot, row) in reaches.iter().enumerate() {
        if row[slot] {
            own[slot].clock = true;
        }
    }

    let mut resolved = [PassDeps::default(); 4];
    for (slot, deps) in resolved.iter_mut().enumerate() {
        let mut merged = own[slot];
        for (other, other_deps) in own.iter().enumerate() {
            if other == slot || reaches[slot][other] {
                merged.merge(*other_deps);
            }
        }
        *deps = merged;
    }

    let mut image_deps = spec.image.deps;
    for (slot, deps) in own.iter().enumerate() {
        if image_reaches[slot] {
            image_deps.merge(*deps);
        }
    }
    (resolved, image_deps)
}

pub(super) fn pass_runs(
    valid: bool,
    deps: PassDeps,
    time_changed: bool,
    level_changed: bool,
) -> bool {
    !valid || (deps.clock && time_changed) || (deps.level && level_changed)
}

#[derive(Debug, Clone)]
pub(super) struct ShaderSpec {
    pub(super) key: u64,
    pub(super) image: PassSpec,
    /// A → D; `None` skips the pass.
    pub(super) buffers: [Option<PassSpec>; 4],
    /// Slices each buffer renders into; 1 is a plain 2D target.
    pub(super) buffer_depths: [u32; 4],
    /// Offscreen passes render at this fraction of the window. They are
    /// sampled back at full size, so a heavy raymarch can run below native
    /// resolution without changing the image pass.
    pub(super) buffer_scale: f32,
    /// The image pass renders at this fraction and is upscaled with a linear
    /// blit. 1.0 draws straight to the surface, as before.
    pub(super) image_scale: f32,
}

/// Reads and compiles a Shadertoy-style GLSL file.
pub fn load(source: &Path) -> Result<BackgroundShader, String> {
    let text = std::fs::read_to_string(source)
        .map_err(|error| format!("{}: {error}", source.display()))?;
    let wgsl = compile(&text).map_err(|error| format!("{}: {error}", source.display()))?;
    Ok(BackgroundShader::new(wgsl))
}

/// A compiled background shader, ready to be used as an iced shader program.
#[derive(Debug, Clone)]
pub struct BackgroundShader {
    pub(super) spec: Arc<ShaderSpec>,
    /// Playback seconds and loudness, frozen while paused.
    pub(super) time: f32,
    pub(super) level: f32,
}

impl BackgroundShader {
    pub fn new(wgsl: String) -> Self {
        let image = PassSpec::new(wgsl, empty_channels());
        Self {
            spec: Arc::new(ShaderSpec {
                key: image.key,
                image,
                buffers: [None, None, None, None],
                buffer_depths: [1; 4],
                buffer_scale: 1.0,
                image_scale: 1.0,
            }),
            time: 0.0,
            level: 0.0,
        }
    }

    pub fn wgsl(&self) -> &str {
        &self.spec.image.wgsl
    }

    /// Sets the image pass's channels; unused slots are `ChannelSpec::none()`.
    pub fn with_channels(self, channels: Channels) -> Self {
        let mut spec = (*self.spec).clone();
        spec.image = PassSpec::new(spec.image.wgsl.as_ref().clone(), channels);
        spec.key = combine_key(&spec);
        Self {
            spec: Arc::new(spec),
            ..self
        }
    }

    /// Adds the offscreen passes. `None` skips that slot.
    pub fn with_buffers(self, buffers: [Option<BufferPass>; 4]) -> Self {
        let mut spec = (*self.spec).clone();
        let mut depths = [1; 4];
        for (slot, pass) in buffers.into_iter().enumerate() {
            let Some(pass) = pass else { continue };
            depths[slot] = pass.depth.clamp(1, MAX_VOLUME_SLICES);
            spec.buffers[slot] = Some(PassSpec::new(pass.wgsl, pass.channels));
        }
        spec.buffer_depths = depths;
        spec.key = combine_key(&spec);
        Self {
            spec: Arc::new(spec),
            ..self
        }
    }

    /// Sets how much of the window the offscreen passes render at.
    ///
    /// The image pass stays at window resolution; only A–D shrink. The value
    /// is part of the cache key, so a change rebuilds the targets instead of
    /// reusing textures of the wrong size.
    pub fn with_buffer_scale(self, scale: f32) -> Self {
        let scale = scale.clamp(0.25, 1.0);
        if (self.spec.buffer_scale - scale).abs() < f32::EPSILON {
            return self;
        }

        let mut spec = (*self.spec).clone();
        spec.buffer_scale = scale;
        spec.key = combine_key(&spec);
        Self {
            spec: Arc::new(spec),
            ..self
        }
    }

    /// Sets how much of the window the image pass renders at. Below 1.0 the
    /// pass renders offscreen at that size and is upscaled with a linear blit;
    /// 1.0 keeps the direct path, unless the image has no clock/level
    /// dependencies, in which case it is still cached offscreen and only
    /// blitted on later frames.
    pub fn with_image_scale(self, scale: f32) -> Self {
        let scale = scale.clamp(MIN_IMAGE_SCALE, 1.0);
        if (self.spec.image_scale - scale).abs() < f32::EPSILON {
            return self;
        }

        let mut spec = (*self.spec).clone();
        spec.image_scale = scale;
        spec.key = combine_key(&spec);
        Self {
            spec: Arc::new(spec),
            ..self
        }
    }

    /// Sets the playback time and loudness handed to every pass.
    pub fn with_clock(mut self, time: f32, level: f32) -> Self {
        self.time = time;
        self.level = level;
        self
    }

    /// Replaces the channels of every pass without recompiling. The scene's
    /// channel declarations are fixed, but the cover they may point at changes
    /// with the track.
    pub fn with_pass_channels(self, image: Channels, buffers: [Option<Channels>; 4]) -> Self {
        self.with_pass_channels_ref(&image, &buffers)
    }

    /// Borrowing form used by the stage view every frame. When every pass
    /// already has these channels this returns `self` without cloning the
    /// compiled `ShaderSpec` (and its WGSL strings) or recomputing the key.
    pub fn with_pass_channels_ref(self, image: &Channels, buffers: &[Option<Channels>; 4]) -> Self {
        let image_same = self.spec.image.channels == *image;
        let buffers_same = self
            .spec
            .buffers
            .iter()
            .zip(buffers)
            .all(|(pass, incoming)| match (pass, incoming) {
                (None, None) => true,
                (Some(pass), Some(channels)) => pass.channels == *channels,
                _ => false,
            });
        if image_same && buffers_same {
            return self;
        }

        let mut spec = (*self.spec).clone();
        if !image_same {
            spec.image = spec.image.with_channels(image.clone());
        }
        for (slot, incoming) in buffers.iter().enumerate() {
            let same = matches!(
                (&spec.buffers[slot], incoming),
                (Some(pass), Some(channels)) if pass.channels == *channels
            );
            if !same && let (Some(pass), Some(channels)) = (&mut spec.buffers[slot], incoming) {
                *pass = pass.with_channels(channels.clone());
            }
        }
        spec.key = combine_key(&spec);
        Self {
            spec: Arc::new(spec),
            ..self
        }
    }
}

pub(super) fn combine_key(spec: &ShaderSpec) -> u64 {
    let mut key = spec.image.key
        ^ u64::from(spec.buffer_scale.to_bits()).rotate_left(7)
        ^ u64::from(spec.image_scale.to_bits()).rotate_left(29);
    for (slot, pass) in spec.buffers.iter().enumerate() {
        key = key.rotate_left(13) ^ u64::from(spec.buffer_depths[slot]).rotate_left(3);
        if let Some(pass) = pass {
            key = key.rotate_left(7) ^ pass.key;
        }
    }
    key
}

impl<Message> shader::Program<Message> for BackgroundShader {
    type State = ();
    type Primitive = BackgroundPrimitive;

    fn draw(
        &self,
        _state: &Self::State,
        _cursor: iced::mouse::Cursor,
        _bounds: Rectangle,
    ) -> Self::Primitive {
        BackgroundPrimitive {
            spec: self.spec.clone(),
            globals: Globals {
                time: self.time,
                level: self.level,
                ..Globals::default()
            },
        }
    }
}

/// The smallest image scale the workbench offers.
pub const MIN_IMAGE_SCALE: f32 = 0.25;

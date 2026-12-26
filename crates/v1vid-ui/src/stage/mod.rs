//! Lyrics stage: scene runtime, layout and rendering.
//!
//! This module is a leaf. It knows about `v1vid_core` lyrics and iced types,
//! not about `App`, so the main window and the `lyrics` process can both host
//! it. See `docs/lyrics-stage.md`.

pub mod animate;
pub mod effect;
pub mod glsl_fix;
pub mod render;
pub mod scene;
pub mod scene_edit;
pub mod shader;
pub mod spring;
pub mod timeline;

use std::path::Path;
use std::time::{Duration, Instant};

use iced::Size;
use iced::widget::image::Handle;
use v1vid_core::lyrics::LyricDoc;

use animate::Animator;
use scene::{Background, ChannelBuiltin, Element, Motion, Scene, TextBind};
use shader::{BackgroundShader, BufferPass, empty_channels};
use spring::{Property, Spring, SpringState};
use timeline::{Cursor, LineTimeline, Timeline};

/// A position jump larger than this is a seek, not a frame of playback.
const SEEK_JUMP_MS: i64 = 500;

/// The daemon reports the position every 500 ms; between polls the stage
/// extrapolates, but not forever if the daemon stops answering.
const MAX_EXTRAPOLATION_MS: u64 = 1_000;

/// A scene image, loaded once so a frame never touches the file system.
#[derive(Debug, Clone)]
pub struct ImageAsset {
    pub handle: Handle,
    pub size: Size,
}

/// Everything the stage keeps between frames.
pub struct StageState {
    scene: Scene,
    timeline: Timeline,
    camera: SpringState,
    camera_spring: Spring,
    line_motion: Animator,
    token_rise: Animator,
    /// One animator per text element, in scene order. The entrance is tied to
    /// the line, like the tokens.
    text_motions: Vec<Animator>,
    /// One entry per image element, in scene order. `None` when the file could
    /// not be read.
    images: Vec<Option<ImageAsset>>,
    /// Static GPU instance data per contiguous effect run, rebuilt with the
    /// scene so the view never recomputes or re-uploads effect instances per
    /// frame.
    effect_batches: Vec<crate::stage::effect::EffectBatch>,
    current_line: Option<usize>,
    current_token: Option<usize>,
    last_position: Option<i64>,
    playing: bool,
    /// Last position reported by the daemon, and when it was reported.
    anchor: Option<(i64, Instant)>,
    position_ms: i64,
    last_frame: Option<Instant>,
    /// Playback time the effect elements animate with. Paused stages hold it,
    /// and a lyrics re-sync does not restart it: the UI asks again every poll
    /// while a track has no lyrics, which would turn a shader into a short
    /// loop.
    clock: Duration,
    /// Bumped whenever the scene is replaced, so the app knows when cached
    /// channel bindings must be resolved again.
    revision: u64,
}

/// Loads the configured scene, falling back to the built-in one with a
/// message the page can show when the file is broken.
pub fn load_scene(path: Option<&Path>) -> (StageState, Option<String>) {
    let Some(path) = path else {
        return (StageState::default(), None);
    };

    match Scene::load(path) {
        Ok(scene) => (StageState::with_scene(scene), None),
        Err(error) => {
            eprintln!("v1vid: lyrics stage scene: {error}");
            (
                StageState::default(),
                Some(format!("演出场景加载失败：{error}")),
            )
        }
    }
}

/// Compiles the shader background a scene asks for, if any.
///
/// The image pass is compiled first: when it fails, the buffer errors are not
/// reported on top of it, because the image is what the user has to fix
/// before the buffers can matter. The returned WGSL is already wrapped and
/// needs no further processing by the caller.
pub fn compile_background(scene: &Scene) -> Result<Option<BackgroundShader>, String> {
    let Background::Shader {
        source,
        channels,
        buffers,
        common,
        ..
    } = &scene.background
    else {
        return Ok(None);
    };

    let common = read_common(common.as_deref())?;
    let compile = |source: &str, depths: &[u32; 4]| -> Result<String, String> {
        let path = Scene::resolve_path(Path::new(source));
        let text = std::fs::read_to_string(&path)
            .map_err(|error| format!("{}: {error}", path.display()))?;
        shader::compile_with_common_depths(common.as_deref(), &text, depths)
            .map_err(|error| format!("{}: {error}", path.display()))
    };

    // A volume channel changes the header, so each pass compiles against the
    // dimensions it will be bound with.
    let background = &scene.background;
    let image = compile(source, &scene::pass_channel_depths(background, channels))?;
    let mut compiled: [Option<BufferPass>; 4] = [None, None, None, None];
    for (slot, buffer) in buffers.iter().iter().enumerate() {
        let Some(buffer) = buffer else { continue };
        compiled[slot] = Some(BufferPass {
            wgsl: compile(
                buffer.source(),
                &scene::pass_channel_depths(background, &buffer.pass().channels),
            )?,
            channels: empty_channels(),
            depth: buffer.pass().depth.clamp(1, shader::MAX_VOLUME_SLICES),
        });
    }

    Ok(Some(BackgroundShader::new(image).with_buffers(compiled)))
}

/// The scene's Common source, read from its file. `None` when it declares
/// none.
pub fn read_common(common: Option<&str>) -> Result<Option<String>, String> {
    let Some(source) = common else {
        return Ok(None);
    };
    let path = Scene::resolve_path(Path::new(source));
    std::fs::read_to_string(&path)
        .map(Some)
        .map_err(|error| format!("{}: {error}", path.display()))
}

/// How much a `StageIssue` matters.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StageIssueLevel {
    /// The element or pass will not draw.
    Error,
    /// It draws, but not with what the author probably meant.
    Warning,
}

/// One problem with a scene, found by the check behind the picker's button.
///
/// A scene can fail in ways serde accepts: a missing image, an `exit` motion
/// the runtime does not draw, a token index the current lyrics never reach, or
/// a shader pass that does not compile. All of them end up here so the panel
/// lists them in one place.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StageIssue {
    pub level: StageIssueLevel,
    /// `scene`, `layer 2`, `image`, `buffer a` … `common`.
    pub label: String,
    /// Resolved file the problem belongs to, so the picker can say which one
    /// to edit.
    pub path: std::path::PathBuf,
    pub message: String,
}

const BUFFER_NAMES: [&str; 4] = ["buffer a", "buffer b", "buffer c", "buffer d"];

/// Compiles every pass of a scene and reports all failures, not just the
/// first one. `compile_background` stops at the first error because it only
/// needs to know whether the background can draw; this is for the check
/// button, where seeing every broken file at once is the point.
///
/// `cover` is the artwork a `cover` channel would bind right now. Passing
/// `None` means the channel would fall back to the 1x1 placeholder, which is
/// worth a warning even though the shader itself is fine.
pub fn check_background(scene: &Scene, cover: Option<&Path>) -> Vec<StageIssue> {
    let Background::Shader {
        source,
        channels,
        buffers,
        common,
    } = &scene.background
    else {
        return Vec::new();
    };

    let mut issues = Vec::new();
    check_volumes("image", channels, &mut issues);
    for (slot, buffer) in buffers.iter().iter().enumerate() {
        let Some(buffer) = buffer else { continue };
        check_volumes(BUFFER_NAMES[slot], &buffer.pass().channels, &mut issues);
    }

    // Common is checked once, against the image pass's channels: a pass that
    // binds different dimensions still gets the same helpers, and the error
    // would be reported again per pass.
    let common_text = check_common(
        common.as_deref(),
        &scene::pass_channel_depths(&scene.background, channels),
        &mut issues,
    );
    let common_text = common_text.as_deref();
    check_pass(
        "image",
        source,
        channels,
        &scene::pass_channel_depths(&scene.background, channels),
        cover,
        common_text,
        &mut issues,
    );
    for (slot, buffer) in buffers.iter().iter().enumerate() {
        let Some(buffer) = buffer else { continue };
        let pass_spec = buffer.pass();
        check_pass(
            BUFFER_NAMES[slot],
            buffer.source(),
            &pass_spec.channels,
            &scene::pass_channel_depths(&scene.background, &pass_spec.channels),
            cover,
            common_text,
            &mut issues,
        );
    }
    issues
}

/// Checks a scene file on disk without compiling anything: parse errors,
/// missing or unreadable images, and motions the renderer accepts but does not
/// draw. Cheap enough to run whenever a scene is applied.
pub fn check_scene_file(scene_path: &Path, max_tokens: Option<usize>) -> Vec<StageIssue> {
    let resolved = Scene::resolve_path(scene_path);
    match Scene::load(scene_path) {
        Ok(scene) => scene_file_issues(&scene, &resolved, max_tokens),
        Err(message) => vec![StageIssue {
            level: StageIssueLevel::Error,
            label: "scene".into(),
            path: resolved,
            message,
        }],
    }
}

/// The full check behind the panel's button: the file checks plus compiling
/// every shader pass. A scene that fails to parse reports only that, because
/// nothing else in the file can be trusted until it loads.
pub fn check_scene(
    scene_path: &Path,
    cover: Option<&Path>,
    max_tokens: Option<usize>,
) -> Vec<StageIssue> {
    let resolved = Scene::resolve_path(scene_path);
    let scene = match Scene::load(scene_path) {
        Ok(scene) => scene,
        Err(message) => {
            return vec![StageIssue {
                level: StageIssueLevel::Error,
                label: "scene".into(),
                path: resolved,
                message,
            }];
        }
    };

    let mut issues = scene_file_issues(&scene, &resolved, max_tokens);
    issues.extend(check_background(&scene, cover));
    issues
}

/// The checks that need no compiler. Kept public so applying a scene can reuse
/// the `Scene` it already parsed instead of reading the file again.
pub fn scene_file_issues(
    scene: &Scene,
    scene_path: &Path,
    max_tokens: Option<usize>,
) -> Vec<StageIssue> {
    let mut issues = Vec::new();

    if scene.layers.len() > 4 {
        issues.push(StageIssue {
            level: StageIssueLevel::Warning,
            label: "scene".into(),
            path: scene_path.to_path_buf(),
            message: format!(
                "场景有 {} 层；每层/每个元素都是独立 canvas，建议不超过 4 层",
                scene.layers.len()
            ),
        });
    }

    for (layer_index, layer) in scene.layers.iter().enumerate() {
        let label = format!("layer {layer_index}");
        for element in &layer.elements {
            match element {
                Element::Image(image) => {
                    let path = Scene::resolve_path(Path::new(&image.source));
                    match image::image_dimensions(&path) {
                        Ok((width, height)) if width > 0 && height > 0 => {}
                        Ok(_) => issues.push(StageIssue {
                            level: StageIssueLevel::Error,
                            label: label.clone(),
                            path,
                            message: "图片尺寸为 0，元素不会被绘制".into(),
                        }),
                        Err(error) => issues.push(StageIssue {
                            level: StageIssueLevel::Error,
                            label: label.clone(),
                            path,
                            message: format!("图片无法读取：{error}"),
                        }),
                    }
                }
                Element::Text(text) => {
                    if !matches!(text.exit, Motion::None) {
                        issues.push(StageIssue {
                            level: StageIssueLevel::Warning,
                            label: label.clone(),
                            path: scene_path.to_path_buf(),
                            message: "exit 动画尚未绘制，只有进入动画会运行".into(),
                        });
                    }
                    // A token index past the end of every line can never draw.
                    // Per-line counts vary, so only the document's maximum is
                    // a safe bound here; the rest is a runtime condition.
                    if let TextBind::Token { index } = text.bind
                        && let Some(max) = max_tokens
                        && max > 0
                        && index >= max
                    {
                        issues.push(StageIssue {
                            level: StageIssueLevel::Warning,
                            label: label.clone(),
                            path: scene_path.to_path_buf(),
                            message: format!(
                                "token 索引 {index} 超过当前歌词每行最多的 {max} 个 token，这一行不会显示文字"
                            ),
                        });
                    }
                }
                Element::Tokens(tokens) => {
                    if !matches!(tokens.exit, Motion::None) {
                        issues.push(StageIssue {
                            level: StageIssueLevel::Warning,
                            label: label.clone(),
                            path: scene_path.to_path_buf(),
                            message: "exit 动画尚未绘制，只有进入动画会运行".into(),
                        });
                    }
                }
                Element::Effect(_) => {}
            }
        }
    }

    issues
}

/// Checks the Common source on its own and returns its text, so the passes
/// are checked with the same helpers the runtime will see.
fn check_common(
    common: Option<&str>,
    depths: &[u32; 4],
    issues: &mut Vec<StageIssue>,
) -> Option<String> {
    let source = common?;
    let path = Scene::resolve_path(Path::new(source));
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) => {
            issues.push(StageIssue {
                level: StageIssueLevel::Error,
                label: "common".into(),
                path,
                message: error.to_string(),
            });
            return None;
        }
    };

    if let Err(message) = shader::compile_common_depths(&text, depths) {
        issues.push(StageIssue {
            level: StageIssueLevel::Error,
            label: "common".into(),
            path,
            message,
        });
    }
    Some(text)
}

/// A volume channel stacks its slices in one image, so the height has to
/// divide evenly. A mismatch would upload a 1x1 placeholder and the pass would
/// sample black, which is worth an error rather than silence.
fn check_volumes(pass: &str, channels: &[scene::ShaderChannel], issues: &mut Vec<StageIssue>) {
    for (index, channel) in channels.iter().enumerate() {
        let depth = scene::channel_depth(channel);
        let Some(source) = channel.source.as_deref() else {
            continue;
        };
        if depth <= 1 {
            continue;
        }
        let path = Scene::resolve_path(Path::new(source));
        let label = format!("{pass} iChannel{index}");
        match image::image_dimensions(&path) {
            Ok((_, height)) if height % depth == 0 && height / depth > 0 => {}
            Ok((_, height)) => issues.push(StageIssue {
                level: StageIssueLevel::Error,
                label,
                path,
                message: format!("{height} 行不能均分成 {depth} 片"),
            }),
            Err(error) => issues.push(StageIssue {
                level: StageIssueLevel::Error,
                label,
                path,
                message: error.to_string(),
            }),
        }
    }
}

fn check_pass(
    pass: &'static str,
    source: &str,
    declared: &[scene::ShaderChannel],
    depths: &[u32; 4],
    cover: Option<&Path>,
    common: Option<&str>,
    issues: &mut Vec<StageIssue>,
) {
    let path = Scene::resolve_path(Path::new(source));
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) => {
            issues.push(StageIssue {
                level: StageIssueLevel::Error,
                label: pass.into(),
                path,
                message: error.to_string(),
            });
            return;
        }
    };

    if let Err(message) = shader::compile_with_common_depths(common, &text, depths) {
        issues.push(StageIssue {
            level: StageIssueLevel::Error,
            label: pass.into(),
            path,
            message,
        });
        return;
    }

    // A pass that compiles can still sample something it was never given.
    // This mirrors `resolve_channels` in the stage page: an empty declaration
    // list still means channel 0 is the cover.
    if let Some(used) = glsl_fix::referenced_channels(&text) {
        for (index, used) in used.iter().enumerate() {
            if !used {
                continue;
            }

            let message = match channel_state(declared, index, cover.is_some()) {
                ChannelState::Ready => continue,
                ChannelState::Undeclared => {
                    format!("使用了 iChannel{index}，但场景没有声明它；未声明的通道是 1×1 占位纹理")
                }
                ChannelState::MissingCover => format!(
                    "iChannel{index} 声明为 cover，但当前没有可用的封面；它会绑 1×1 占位纹理"
                ),
            };

            issues.push(StageIssue {
                level: StageIssueLevel::Warning,
                label: pass.into(),
                path: path.clone(),
                message,
            });
        }
    }
}

enum ChannelState {
    Ready,
    Undeclared,
    MissingCover,
}

/// What the runtime would bind for one channel. Mirrors `resolve_channels` in
/// the stage page: an empty declaration list still means channel 0 is the
/// cover.
fn channel_state(
    declared: &[scene::ShaderChannel],
    index: usize,
    cover_available: bool,
) -> ChannelState {
    if declared.is_empty() {
        return if index == 0 {
            if cover_available {
                ChannelState::Ready
            } else {
                ChannelState::MissingCover
            }
        } else {
            ChannelState::Undeclared
        };
    }

    let Some(channel) = declared.get(index) else {
        return ChannelState::Undeclared;
    };

    if channel.source.is_some() {
        return ChannelState::Ready;
    }

    match channel.builtin {
        Some(ChannelBuiltin::Cover) if !cover_available => ChannelState::MissingCover,
        Some(_) => ChannelState::Ready,
        None => ChannelState::Undeclared,
    }
}

impl Default for StageState {
    fn default() -> Self {
        Self::with_scene(Scene::default())
    }
}

impl StageState {
    pub fn with_scene(scene: Scene) -> Self {
        let mut state = Self {
            camera: SpringState::new(Property::new(0.0, 1.0)),
            camera_spring: Spring::new(170.0, 26.0, 1.0),
            line_motion: Animator::new(Motion::None),
            token_rise: Animator::new(Motion::None),
            text_motions: Vec::new(),
            images: Vec::new(),
            effect_batches: Vec::new(),
            scene,
            timeline: Timeline::default(),
            current_line: None,
            current_token: None,
            last_position: None,
            playing: false,
            anchor: None,
            position_ms: 0,
            last_frame: None,
            clock: Duration::ZERO,
            revision: 0,
        };
        state.rebuild_scene();
        state
    }

    /// Replaces the scene and rebuilds the animators that depend on it.
    pub fn set_scene(&mut self, scene: Scene) {
        self.scene = scene.sanitized();
        self.revision = self.revision.wrapping_add(1);
        self.rebuild_scene();
    }

    pub fn scene(&self) -> &Scene {
        &self.scene
    }

    /// Generation of the current scene, for caches derived from it.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Static effect batches for the current scene, in view order.
    pub fn effect_batches(&self) -> &[crate::stage::effect::EffectBatch] {
        &self.effect_batches
    }

    /// Rebuilds the token timeline and clears the presentation. Called when the
    /// lyric document changes, not per frame.
    pub fn sync(&mut self, doc: Option<&LyricDoc>) {
        self.timeline = doc.map(Timeline::new).unwrap_or_default();
        self.reset();
    }

    pub fn is_empty(&self) -> bool {
        self.timeline.is_empty()
    }

    /// Whether the daemon has reported a position since the last sync.
    pub fn has_position(&self) -> bool {
        self.anchor.is_some()
    }

    /// The playback position to draw, extrapolated between daemon polls.
    pub fn position_ms(&self) -> i64 {
        self.position_ms
    }

    pub fn cursor(&self) -> Option<Cursor> {
        self.cursor_at(self.position_ms)
    }

    /// The cursor at a position the caller supplies. The page uses this when
    /// paused, where the position comes straight from the daemon.
    pub fn cursor_at(&self, position_ms: i64) -> Option<Cursor> {
        self.timeline.at(position_ms)
    }

    pub fn line(&self, index: usize) -> Option<&LineTimeline> {
        self.timeline.line(index)
    }

    /// The most tokens any line of the current document has. `None` while no
    /// lyrics are loaded, where a fixed token index says nothing about the
    /// next song.
    pub fn max_tokens(&self) -> Option<usize> {
        (!self.timeline.is_empty()).then(|| self.timeline.max_tokens())
    }

    /// Advances the stage by one frame.
    ///
    /// `daemon_ms` is the position reported by the player; `now` is the frame
    /// time. While playing, the position between polls is estimated from the
    /// last report, so the sweep moves every frame instead of every 500 ms.
    pub fn advance(&mut self, now: Instant, daemon_ms: i64, playing: bool) {
        let dt = self
            .last_frame
            .map(|last| now.saturating_duration_since(last))
            .unwrap_or_default();
        self.last_frame = Some(now);

        if self.anchor.map(|(position, _)| position) != Some(daemon_ms) || self.anchor.is_none() {
            self.anchor = Some((daemon_ms, now));
        }

        self.playing = playing;
        if playing {
            self.clock += dt;
        }

        let Some((anchor_ms, anchor_at)) = self.anchor else {
            return;
        };

        if !playing {
            self.position_ms = daemon_ms;
            return;
        }

        let elapsed = now.saturating_duration_since(anchor_at).as_millis() as u64;
        self.position_ms = anchor_ms + elapsed.min(MAX_EXTRAPOLATION_MS) as i64;

        let Some(cursor) = self.timeline.at(self.position_ms) else {
            self.reset_presentation();
            self.last_position = Some(self.position_ms);
            return;
        };

        let jumped = self
            .last_position
            .is_some_and(|last| self.position_ms < last || self.position_ms - last > SEEK_JUMP_MS);

        if jumped {
            // Land on the new line instead of replaying its entrance.
            self.camera.snap_to(Property::new(0.0, 1.0));
            self.line_motion.snap_to_rest();
            self.token_rise.snap_to_rest();
            for motion in &mut self.text_motions {
                motion.snap_to_rest();
            }
        } else if self.current_line != Some(cursor.line_index) {
            // The new line arrives from below; the camera springs it to rest.
            self.camera
                .snap_to(Property::new(self.scene.line_advance, 1.0));
            self.line_motion.enter();
            self.token_rise.enter();
            for motion in &mut self.text_motions {
                motion.enter();
            }
        } else if self.current_token != Some(cursor.token_index) {
            self.token_rise.enter();
        }

        self.current_line = Some(cursor.line_index);
        self.current_token = Some(cursor.token_index);

        self.step(dt);
        self.last_position = Some(self.position_ms);
    }

    /// Whether a spring or tween still has work left. Used by tests and by the
    /// paused case; playback keeps the frame subscription alive for the sweep.
    pub fn is_animating(&self) -> bool {
        !self.camera.is_settled()
            || self.line_motion.is_animating()
            || self.token_rise.is_animating()
            || self.text_motions.iter().any(Animator::is_animating)
    }

    /// Seconds of playback, for time-driven effects.
    pub fn clock(&self) -> f32 {
        self.clock.as_secs_f32()
    }

    pub fn camera(&self) -> f32 {
        self.camera.value.dy
    }

    pub fn line_motion(&self) -> Property {
        self.line_motion.value()
    }

    pub fn token_rise(&self) -> f32 {
        self.token_rise.value().dy
    }

    pub fn playing(&self) -> bool {
        self.playing
    }

    fn step(&mut self, dt: std::time::Duration) {
        self.camera_spring
            .step(&mut self.camera, Property::new(0.0, 1.0), dt);
        self.line_motion.step(dt);
        self.token_rise.step(dt);
        for motion in &mut self.text_motions {
            motion.step(dt);
        }
    }

    fn reset(&mut self) {
        self.anchor = None;
        self.position_ms = 0;
        self.last_frame = None;
        self.last_position = None;
        self.current_line = None;
        self.current_token = None;
        self.camera.snap_to(Property::new(0.0, 1.0));
        self.line_motion.snap_to_rest();
        self.token_rise.snap_to_rest();
        for motion in &mut self.text_motions {
            motion.snap_to_rest();
        }
    }

    fn reset_presentation(&mut self) {
        self.current_line = None;
        self.current_token = None;
        self.camera.snap_to(Property::new(0.0, 1.0));
        self.line_motion.snap_to_rest();
        self.token_rise.snap_to_rest();
        for motion in &mut self.text_motions {
            motion.snap_to_rest();
        }
    }

    fn rebuild_scene(&mut self) {
        let element = self.scene.tokens_element();
        self.line_motion = Animator::new(element.map_or(Motion::None, |element| element.enter));
        self.token_rise = Animator::new(element.map_or(Motion::None, |element| element.rise));
        self.text_motions = self
            .scene
            .layers
            .iter()
            .flat_map(|layer| layer.elements.iter())
            .filter_map(|element| match element {
                Element::Text(text) => Some(Animator::new(text.enter)),
                _ => None,
            })
            .collect();
        self.images = self
            .scene
            .layers
            .iter()
            .flat_map(|layer| layer.elements.iter())
            .filter_map(|element| match element {
                Element::Image(image) => Some(load_image(&image.source)),
                _ => None,
            })
            .collect();
        self.effect_batches =
            crate::stage::effect::EffectBatch::for_scene(&self.scene, self.revision);
    }

    /// The entrance value of the `index`-th text element.
    pub fn text_motion(&self, index: usize) -> Property {
        self.text_motions
            .get(index)
            .map_or(Property::REST, |animator| animator.value())
    }

    /// The `index`-th image element, if it loaded.
    pub fn image(&self, index: usize) -> Option<&ImageAsset> {
        self.images.get(index).and_then(Option::as_ref)
    }
}

/// Reads an image's size and builds a handle. A missing file is reported and
/// skipped rather than failing the scene.
fn load_image(source: &str) -> Option<ImageAsset> {
    let path = Scene::resolve_path(Path::new(source));
    match image::image_dimensions(&path) {
        Ok((width, height)) if width > 0 && height > 0 => Some(ImageAsset {
            handle: Handle::from_path(&path),
            size: Size::new(width as f32, height as f32),
        }),
        Ok(_) => None,
        Err(error) => {
            eprintln!("v1vid: stage image {}: {error}", path.display());
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    use v1vid_core::lyrics::parse_lrc;

    const FRAME: Duration = Duration::from_millis(16);

    fn doc() -> LyricDoc {
        parse_lrc(
            "[00:01.00]First line\n[00:03.00]Second line\n[00:05.00]Third line\n",
            "test",
        )
    }

    fn state() -> StageState {
        let mut state = StageState::default();
        state.sync(Some(&doc()));
        state
    }

    /// Plays from `from_ms` to `to_ms` in display frames, re-reporting the
    /// position each frame as a healthy daemon would.
    fn play(stage: &mut StageState, start: Instant, from_ms: i64, to_ms: i64) {
        let mut now = start;
        let mut position = from_ms;
        stage.advance(now, position, true);

        while position < to_ms {
            now += FRAME;
            position = (position + 16).min(to_ms);
            stage.advance(now, position, true);
        }
    }

    #[test]
    fn no_scene_path_uses_the_default_without_a_notice() {
        let (state, notice) = load_scene(None);

        assert!(notice.is_none());
        assert_eq!(state.scene().line_advance, Scene::default().line_advance);
    }

    #[test]
    fn a_broken_scene_falls_back_and_reports() {
        let missing = std::env::temp_dir().join("v1vid-missing-scene.json");
        let (state, notice) = load_scene(Some(missing.as_path()));

        assert!(notice.is_some());
        assert_eq!(state.scene().line_advance, Scene::default().line_advance);
    }

    #[test]
    fn replacing_the_scene_updates_what_the_page_reads() {
        let scene = Scene {
            line_advance: 42.0,
            ..Scene::default()
        };
        let mut state = StageState::default();

        state.set_scene(scene);

        assert_eq!(state.scene().line_advance, 42.0);
    }

    #[test]
    fn an_image_element_loads_its_intrinsic_size() {
        let path =
            std::env::temp_dir().join(format!("v1vid-stage-image-{}.png", std::process::id()));
        image::RgbaImage::new(4, 2).save(&path).unwrap();
        let scene = Scene {
            layers: vec![scene::Layer {
                parallax: 0.0,
                elements: vec![Element::Image(scene::ImageElement {
                    source: path.to_string_lossy().into_owned(),
                    ..scene::ImageElement::default()
                })],
            }],
            ..Scene::default()
        };

        let state = StageState::with_scene(scene);
        let _ = std::fs::remove_file(&path);

        let asset = state.image(0).expect("the image loads");
        assert_eq!(asset.size, Size::new(4.0, 2.0));
        assert!(state.image(1).is_none());
    }

    #[test]
    fn a_missing_image_is_skipped() {
        let scene = Scene {
            layers: vec![scene::Layer {
                parallax: 0.0,
                elements: vec![Element::Image(scene::ImageElement {
                    source: "/v1vid/never/here.png".into(),
                    ..scene::ImageElement::default()
                })],
            }],
            ..Scene::default()
        };

        let state = StageState::with_scene(scene);

        assert!(state.image(0).is_none());
    }

    #[test]
    fn a_new_stage_has_nothing_to_draw() {
        let stage = StageState::default();

        assert!(stage.is_empty());
        assert_eq!(stage.cursor(), None);
        assert!(stage.line(0).is_none());
        assert!(!stage.has_position());
    }

    #[test]
    fn syncing_a_document_builds_the_timeline() {
        let mut stage = StageState::default();
        stage.sync(Some(&doc()));
        stage.advance(Instant::now(), 1_500, true);

        let cursor = stage.cursor().unwrap();
        assert_eq!(cursor.line_index, 0);
        assert!(stage.line(0).is_some());

        stage.sync(None);
        assert!(stage.is_empty());
    }

    #[test]
    fn position_is_extrapolated_between_polls() {
        let mut stage = state();
        let start = Instant::now();

        stage.advance(start, 1_000, true);
        assert_eq!(stage.position_ms(), 1_000);

        stage.advance(start + Duration::from_millis(100), 1_000, true);
        assert_eq!(stage.position_ms(), 1_100);

        stage.advance(start + Duration::from_millis(500), 1_500, true);
        assert_eq!(stage.position_ms(), 1_500);
    }

    #[test]
    fn a_paused_stage_uses_the_reported_position() {
        let mut stage = state();
        let start = Instant::now();

        stage.advance(start, 1_000, true);
        stage.advance(start + Duration::from_millis(100), 1_000, false);

        assert_eq!(stage.position_ms(), 1_000);
    }

    #[test]
    fn a_new_line_starts_below_and_settles() {
        let mut stage = state();
        let start = Instant::now();
        play(&mut stage, start, 1_000, 3_000);

        assert!(stage.camera() > 0.0, "{}", stage.camera());

        let mut now = start + Duration::from_secs(3);
        for _ in 0..90 {
            now += FRAME;
            stage.advance(now, 3_000, true);
        }
        assert!(stage.camera().abs() < 1.0, "{}", stage.camera());
    }

    #[test]
    fn a_seek_snaps_instead_of_animating() {
        let mut stage = state();
        let start = Instant::now();
        play(&mut stage, start, 1_000, 3_000);
        assert!(stage.is_animating());

        // Backwards jump: a seek.
        stage.advance(start + Duration::from_secs(2) + FRAME, 1_000, true);

        assert_eq!(stage.camera(), 0.0);
        assert_eq!(stage.line_motion(), Property::REST);
        assert!(!stage.is_animating());
    }

    #[test]
    fn a_new_token_restarts_the_lift() {
        let mut stage = state();
        let start = Instant::now();
        play(&mut stage, start, 1_000, 1_100);
        assert_eq!(stage.current_token, Some(0));

        // "First line" splits into two tokens; the first ends near 2.1 s.
        play(&mut stage, start + Duration::from_millis(100), 1_100, 2_200);

        assert_eq!(stage.current_token, Some(1));
    }

    #[test]
    fn a_lyrics_resync_does_not_restart_the_effect_clock() {
        let mut stage = state();
        let start = Instant::now();
        stage.advance(start, 0, true);
        stage.advance(start + Duration::from_millis(300), 300, true);

        let elapsed = stage.clock();
        assert!(elapsed >= 0.25, "{elapsed}");

        // A track without lyrics is asked again on every poll, and each answer
        // re-syncs the stage; the shader clock has to survive that.
        stage.sync(None);
        assert_eq!(stage.clock(), elapsed);
    }

    #[test]
    fn the_check_reports_a_broken_common_on_its_own_and_through_a_pass() {
        let directory =
            std::env::temp_dir().join(format!("v1vid-common-check-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).unwrap();
        let common = directory.join("common.glsl");
        std::fs::write(&common, "float broken(float x) { return missing_name; }\n").unwrap();
        let image = directory.join("image.glsl");
        std::fs::write(
            &image,
            "void mainImage(out vec4 fragColor, in vec2 fragCoord) { fragColor = vec4(1.0); }\n",
        )
        .unwrap();
        let scene = Scene {
            background: scene::Background::Shader {
                source: image.to_string_lossy().into_owned(),
                channels: Vec::new(),
                buffers: scene::ShaderBuffers::default(),
                common: Some(common.to_string_lossy().into_owned()),
            },
            ..Scene::default()
        };

        let issues = check_background(&scene, None);

        assert!(
            issues
                .iter()
                .any(|issue| issue.label == "common" && issue.level == StageIssueLevel::Error)
        );
        assert!(
            issues
                .iter()
                .any(|issue| issue.label == "image" && issue.message.contains("Common line 1:"))
        );
        std::fs::remove_dir_all(&directory).unwrap();
    }

    fn check_dir(name: &str) -> std::path::PathBuf {
        let directory =
            std::env::temp_dir().join(format!("v1vid-scene-check-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).unwrap();
        directory
    }

    #[test]
    fn a_scene_with_many_layers_is_warned_about() {
        let mut scene = Scene::default();
        scene.layers = vec![scene.layers[0].clone(); 5];

        let issues = scene_file_issues(&scene, Path::new("scene.json"), None);

        assert!(
            issues
                .iter()
                .any(|issue| issue.level == StageIssueLevel::Warning
                    && issue.message.contains("5 层")),
            "{issues:?}"
        );
    }

    #[test]
    fn the_scene_check_reports_files_and_motions_the_loader_accepts() {
        let directory = check_dir("issues");
        let scene_path = directory.join("scene.json");
        std::fs::write(
            &scene_path,
            r#"{
                "layers": [{
                    "parallax": 1.0,
                    "elements": [
                        { "kind": "image", "source": "/nonexistent/v1vid-stage-missing.png" },
                        {
                            "kind": "text",
                            "bind": { "token": { "index": 4 } },
                            "exit": { "kind": "tween", "ms": 200 }
                        }
                    ]
                }]
            }"#,
        )
        .unwrap();

        let issues = check_scene_file(&scene_path, Some(2));
        let errors: Vec<_> = issues
            .iter()
            .filter(|issue| issue.level == StageIssueLevel::Error)
            .collect();

        assert_eq!(errors.len(), 1, "{issues:?}");
        assert!(errors[0].message.contains("图片"), "{issues:?}");
        assert!(
            issues.iter().any(|issue| issue.message.contains("exit")),
            "{issues:?}"
        );
        assert!(
            issues
                .iter()
                .any(|issue| issue.message.contains("token 索引 4")),
            "{issues:?}"
        );
        std::fs::remove_dir_all(&directory).unwrap();
    }

    #[test]
    fn a_broken_scene_is_reported_as_one_scene_issue() {
        let directory = check_dir("broken");
        let scene_path = directory.join("scene.json");
        std::fs::write(&scene_path, "{ not json").unwrap();

        let issues = check_scene_file(&scene_path, None);

        assert_eq!(issues.len(), 1, "{issues:?}");
        assert_eq!(issues[0].level, StageIssueLevel::Error);
        assert_eq!(issues[0].label, "scene");
        std::fs::remove_dir_all(&directory).unwrap();
    }

    #[test]
    fn a_clean_scene_has_no_issues() {
        let directory = check_dir("clean");
        let scene_path = directory.join("scene.json");
        std::fs::write(
            &scene_path,
            serde_json::to_string_pretty(&Scene::default()).unwrap(),
        )
        .unwrap();

        let issues = check_scene_file(&scene_path, Some(2));

        assert!(issues.is_empty(), "{issues:?}");
        std::fs::remove_dir_all(&directory).unwrap();
    }

    #[test]
    fn the_checked_token_bound_comes_from_the_documents_maximum() {
        let state = state();

        assert_eq!(state.max_tokens(), Some(2));
        assert_eq!(StageState::default().max_tokens(), None);
    }
}

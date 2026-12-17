//! Frame stepping, loudness sampling and scene selection for the lyrics stage.

use std::borrow::Cow;
use std::path::{Path, PathBuf};
use std::time::Instant;

use v1vid_core::api;
use v1vid_core::model::PlaybackStatus;

use crate::app::types::{StageChannelsCache, StageFileEdit, StageUndo};
use crate::app::{App, StageMessage};
use crate::stage::scene::{
    Background, ChannelBuiltin, ChannelFilter, ChannelWrap, Scene, ShaderBuffers,
};
use crate::stage::scene_edit::{self, BackgroundKind, ElementKind, StageNumber};
use crate::stage::shader::{ChannelKey, ChannelSpec, Channels, empty_channels};

/// How many panel edits the undo stack keeps.
const MAX_STAGE_UNDO: usize = 32;

fn read_optional(path: &Path) -> Result<Option<String>, String> {
    match std::fs::read_to_string(path) {
        Ok(text) => Ok(Some(text)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(format!("{}: {error}", path.display())),
    }
}

/// Whether every file in the entry is still in the state the edit left it.
/// A shader edit and a scene edit are checked the same way.
fn stage_entry_matches(entry: &StageUndo) -> bool {
    entry.edits.iter().all(|edit| {
        read_optional(&edit.path).is_ok_and(|current| current.as_ref() == edit.after.as_ref())
    })
}

fn restore_stage_entry(entry: &StageUndo, redo: bool) -> Result<(), String> {
    // Verify every file before touching any of them, so a conflicting file
    // cannot leave a half-restored edit.
    for edit in &entry.edits {
        let expected = if redo { &edit.before } else { &edit.after };
        let current = read_optional(&edit.path)?;
        if current.as_ref() != expected.as_ref() {
            return Err(if redo {
                "文件在撤销后又被修改，未重做；先按「重新加载」".into()
            } else {
                "文件在编辑后又被修改，未撤销；先按「重新加载」".into()
            });
        }
    }

    for edit in &entry.edits {
        let target = if redo { &edit.after } else { &edit.before };
        match target {
            Some(text) => std::fs::write(&edit.path, text)
                .map_err(|error| format!("{}: {error}", edit.path.display()))?,
            None => match std::fs::remove_file(&edit.path) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(format!("{}: {error}", edit.path.display())),
            },
        }
    }
    Ok(())
}

/// Restores the `before` side of an entry.
pub(crate) fn restore_stage_undo(entry: &StageUndo) -> Result<(), String> {
    restore_stage_entry(entry, false)
}

/// Restores the `after` side of an entry.
pub(crate) fn restore_stage_redo(entry: &StageUndo) -> Result<(), String> {
    restore_stage_entry(entry, true)
}

/// Switches a scene to a shader background. `image` is `source` already
/// resolved, because the scene stores a path relative to the data directory
/// and the switch has to create that file.
///
/// The template is reported as an edit even though only the scene changed:
/// `before` is `None` when the file did not exist, so undoing the switch
/// deletes it instead of leaving an orphan pass behind.
fn switch_to_shader(
    scene_path: &Path,
    source: &str,
    image: &Path,
) -> Result<Vec<StageFileEdit>, String> {
    let before = read_optional(image).ok().flatten();
    scene_edit::set_background_kind(scene_path, BackgroundKind::Shader, Some(source))?;
    let after = read_optional(image).ok().flatten();
    Ok(vec![StageFileEdit {
        path: image.to_path_buf(),
        before,
        after,
    }])
}

/// One step of the loudness follower: a fast attack so the orb jumps on a hit,
/// and a slower release so it does not flicker between samples.
fn follow_loudness(current: f32, target: f32) -> f32 {
    let rate = if target > current { 0.55 } else { 0.12 };
    current + (target - current) * rate
}

/// Resolves declared channels against the current cover. With no channels
/// declared, channel 0 stays the album cover, which is what scenes written
/// before the channel system expect.
fn resolve_channels(
    declared: &[crate::stage::scene::ShaderChannel],
    cover: Option<&Path>,
    buffers: &ShaderBuffers,
) -> Channels {
    let mut channels = empty_channels();

    if declared.is_empty() {
        if let Some(path) = cover {
            channels[0] = ChannelSpec::file(path.to_path_buf());
        }
        return channels;
    }

    for (index, channel) in declared.iter().take(4).enumerate() {
        let spec = if let Some(source) = &channel.source {
            ChannelSpec::file(Scene::resolve_path(Path::new(source)))
        } else {
            match channel.builtin {
                Some(ChannelBuiltin::Noise) => ChannelSpec {
                    key: ChannelKey::Noise,
                    ..ChannelSpec::none()
                },
                Some(ChannelBuiltin::Cover) => cover
                    .map(|path| ChannelSpec::file(path.to_path_buf()))
                    .unwrap_or_else(ChannelSpec::none),
                Some(ChannelBuiltin::BufferA) => ChannelSpec::buffer(0),
                Some(ChannelBuiltin::BufferB) => ChannelSpec::buffer(1),
                Some(ChannelBuiltin::BufferC) => ChannelSpec::buffer(2),
                Some(ChannelBuiltin::BufferD) => ChannelSpec::buffer(3),
                None => ChannelSpec::none(),
            }
        };

        // A channel sampling a buffer takes the buffer's slice count: that
        // is what the target actually holds.
        let depth = crate::stage::scene::buffer_slot(channel.builtin)
            .and_then(|slot| buffers.iter()[slot])
            .map_or_else(
                || crate::stage::scene::channel_depth(channel),
                |buffer| {
                    buffer
                        .depth()
                        .clamp(1, crate::stage::shader::MAX_VOLUME_SLICES)
                },
            );
        channels[index] = spec
            .with_sampling(
                matches!(channel.wrap, ChannelWrap::Repeat),
                matches!(channel.filter, ChannelFilter::Linear),
            )
            .with_depth(depth);
    }

    channels
}

fn resolve_stage_channels(
    scene: &Scene,
    revision: u64,
    cover: Option<&Path>,
) -> StageChannelsCache {
    let mut cache = StageChannelsCache {
        revision,
        cover: cover.map(Path::to_path_buf),
        image: empty_channels(),
        buffers: [None, None, None, None],
    };
    if let Background::Shader {
        channels, buffers, ..
    } = &scene.background
    {
        cache.image = resolve_channels(channels, cover, buffers);
        for (slot, buffer) in buffers.iter().iter().enumerate() {
            if let Some(buffer) = buffer {
                cache.buffers[slot] = Some(resolve_channels(buffer.channels(), cover, buffers));
            }
        }
    }
    cache
}

pub(crate) fn resolve_stage_channels_for_view(
    scene: &Scene,
    revision: u64,
    cover: Option<&Path>,
) -> StageChannelsCache {
    resolve_stage_channels(scene, revision, cover)
}

impl App {
    /// Re-resolves shader channels only when the scene revision or cover path
    /// changed. Runs from `update`; the view then reuses the cached arrays.
    pub(crate) fn refresh_stage_channels(&mut self) {
        let revision = self.stage.revision();
        let cover = self.stage_cover_ref();
        if self
            .stage_channels
            .as_ref()
            .is_some_and(|cache| cache.revision == revision && cache.cover.as_deref() == cover)
        {
            return;
        }
        self.stage_channels = if matches!(self.stage.scene().background, Background::Shader { .. })
        {
            Some(resolve_stage_channels(self.stage.scene(), revision, cover))
        } else {
            None
        };
    }

    pub(crate) fn stage_frame(&mut self) {
        let now = Instant::now();
        self.adapt_stage_scale(now);
        self.stage.advance(
            now,
            self.display_position() as i64,
            self.player.status == PlaybackStatus::Playing,
        );
    }

    /// Auto DRS: lowers the buffer scale while frames run long and gives it
    /// back when they run short. It only reads the redraw interval, which on a
    /// vsync'd window is the frame time, and never raises the scale above the
    /// value the user chose. Steps are coarse and at least 1.2 s apart, because
    /// a step recreates the offscreen textures.
    fn adapt_stage_scale(&mut self, now: Instant) {
        if !self.auto_scale {
            self.stage_auto_scale = self.shader_scale;
            self.stage_last_frame = None;
            self.stage_frame_ema = 0.0;
            return;
        }

        let Some(last) = self.stage_last_frame.replace(now) else {
            return;
        };
        let delta = now.duration_since(last).as_secs_f32() * 1000.0;
        // A pause, a scene load or a seek leaves a gap that says nothing about
        // the frame cost.
        if delta > 1_000.0 {
            self.stage_frame_ema = 0.0;
            return;
        }
        self.stage_frame_ema = if self.stage_frame_ema == 0.0 {
            delta
        } else {
            self.stage_frame_ema * 0.9 + delta * 0.1
        };

        let Some(changed) = self.stage_scale_changed else {
            self.stage_scale_changed = Some(now);
            return;
        };
        let elapsed = now.duration_since(changed);
        let min = crate::app::prefs::MIN_SHADER_SCALE;
        let ceiling = self.stage_scale_ceiling.min(self.shader_scale);

        if self.stage_frame_ema > 22.0
            && self.stage_auto_scale > min
            && elapsed.as_millis() >= 1_200
        {
            let reduced = (self.stage_auto_scale * 0.75).max(min);
            // A raise that did not hold says the level before it was already
            // the limit; do not climb back to the failed value.
            let after_raise = self
                .stage_last_raise
                .is_some_and(|raised| now.duration_since(raised).as_secs() < 3);
            if after_raise {
                self.stage_scale_ceiling = reduced;
            }
            self.stage_auto_scale = reduced;
            self.stage_scale_changed = Some(now);
        } else if self.stage_frame_ema < 10.0
            && self.stage_auto_scale < ceiling
            && elapsed.as_secs() >= 5
        {
            self.stage_auto_scale = (self.stage_auto_scale * 1.33).min(ceiling);
            self.stage_last_raise = Some(now);
            self.stage_scale_changed = Some(now);
        }
    }

    /// Samples the output peak. Fast attack, slower release, so the orb
    /// follows hits instead of hovering at an average.
    pub(crate) fn stage_level(&mut self) {
        self.stage_level_from(api::player_level().ok());
    }

    /// Applies one sampled level. `None` means the daemon did not answer, which
    /// is silence rather than stale data. Kept separate so the follower can be
    /// tested without a running daemon.
    fn stage_level_from(&mut self, sample: Option<f32>) {
        if self.player.status != PlaybackStatus::Playing {
            self.loudness = 0.0;
            return;
        }

        let target = sample.unwrap_or(0.0).clamp(0.0, 1.0);
        self.loudness = follow_loudness(self.loudness, target);
    }

    pub(crate) fn update_stage(&mut self, message: StageMessage) {
        match message {
            StageMessage::Frame => self.stage_frame(),
            StageMessage::Level => self.stage_level(),
            StageMessage::ToggleEditor => self.toggle_stage_editor(),
            StageMessage::SceneSelected(path) => self.apply_stage_scene(&path),
            StageMessage::SceneReload => {
                let path = self.stage_scene.clone();
                if let Some(path) = path {
                    self.stage_undo.clear();
                    self.stage_redo.clear();
                    self.apply_stage_scene(&path);
                }
            }
            StageMessage::ScenesRefresh => self.refresh_stage_scenes(),
            StageMessage::SceneDelete(path) => self.delete_stage_scene(path),
            StageMessage::NewSceneName(name) => self.stage_new_scene = name,
            StageMessage::SceneCreate => self.create_stage_scene(),
            StageMessage::LayerParallax { layer, parallax } => {
                self.edit_stage_scene(|path| scene_edit::set_parallax(path, layer, parallax));
            }
            StageMessage::LayerMove { from, to } => {
                self.edit_stage_scene(|path| scene_edit::move_layer(path, from, to));
            }
            StageMessage::BackgroundKind(kind) => self.choose_background_kind(kind),
            StageMessage::BackgroundParallax(parallax) => {
                self.edit_stage_scene(|path| scene_edit::set_background_parallax(path, parallax));
            }
            StageMessage::BackgroundPreview(draft) => {
                self.stage_background_draft = Some(draft);
            }
            StageMessage::BackgroundCommit => self.commit_stage_background(),
            StageMessage::NumberInput(draft) => self.stage_number = Some(draft),
            StageMessage::NumberCommit(number) => self.commit_stage_number(number),
            StageMessage::ElementAdd { layer, kind } => {
                self.edit_stage_scene(|path| scene_edit::add_element(path, layer, kind, None));
            }
            StageMessage::ImageDraft { layer, text } => {
                self.stage_image_draft = Some(crate::app::types::StageImageDraft { layer, text });
            }
            StageMessage::ImageAdd { layer } => self.add_stage_image(layer),
            StageMessage::ImageDraftCancel => self.stage_image_draft = None,
            StageMessage::LayerAdd => {
                self.edit_stage_scene(|path| scene_edit::add_layer(path).map(|_| ()));
            }
            StageMessage::Undo => self.undo_stage_scene(),
            StageMessage::Redo => self.redo_stage_scene(),
            StageMessage::ElementEdit {
                layer,
                element,
                edit,
            } => {
                self.edit_stage_scene(|path| scene_edit::edit_element(path, layer, element, &edit));
            }
            StageMessage::ElementMove { layer, from, to } => {
                self.edit_stage_scene(|path| scene_edit::move_element(path, layer, from, to));
            }
            StageMessage::ElementDelete { layer, element } => {
                self.delete_stage_element(layer, element);
            }
            StageMessage::CheckScene => self.check_stage_scene(),
        }
    }

    /// Switches the background kind. Shader creates its image pass in the
    /// scene's workspace (`shaders/<scene>/image.glsl`) from a template, so the
    /// switch shows a working shader straight away.
    fn choose_background_kind(&mut self, kind: BackgroundKind) {
        if BackgroundKind::of(&self.stage.scene().background) == kind {
            return;
        }
        if kind == BackgroundKind::Shader {
            self.edit_stage_scene_files(|path| {
                let source = scene_edit::default_shader_source(path)?;
                switch_to_shader(path, &source, &Scene::resolve_path(Path::new(&source)))
            });
            return;
        }
        self.edit_stage_scene(|path| scene_edit::set_background_kind(path, kind, None));
    }

    /// Writes the slider preview once the user lets go. A no-op release does
    /// not rewrite the scene.
    fn commit_stage_background(&mut self) {
        let Some(draft) = self.stage_background_draft.take() else {
            return;
        };
        let background = self.stage.scene().background.clone();
        if !draft.differs_from(&background) {
            return;
        }
        self.edit_stage_scene(|path| match background {
            Background::Frost { .. } => scene_edit::set_background_dim(path, draft.dim),
            Background::Cover { .. } => {
                scene_edit::set_background_cover(path, draft.dim, draft.zoom)
            }
            Background::Color { .. } => scene_edit::set_background_color(path, draft.rgba),
            Background::Shader { .. } => Ok(()),
        });
    }

    /// Restores the newest panel snapshot. The file must still match what the
    /// edit wrote; otherwise an external change is in the way and the undo is
    /// refused rather than overwriting it.
    fn undo_stage_scene(&mut self) {
        let Some(entry) = self.stage_undo.last().cloned() else {
            return;
        };
        if self.stage_scene.as_deref() != Some(entry.scene.as_path()) {
            self.stage_undo.clear();
            self.stage_redo.clear();
            return;
        }
        match restore_stage_undo(&entry) {
            Ok(()) => {
                self.stage_undo.pop();
                if self.stage_redo.len() == MAX_STAGE_UNDO {
                    self.stage_redo.remove(0);
                }
                self.stage_redo.push(entry.clone());
                self.apply_stage_scene(&entry.scene);
            }
            Err(error) => self.stage_editor_error = Some(error),
        }
    }

    fn redo_stage_scene(&mut self) {
        let Some(entry) = self.stage_redo.last().cloned() else {
            return;
        };
        if self.stage_scene.as_deref() != Some(entry.scene.as_path()) {
            self.stage_undo.clear();
            self.stage_redo.clear();
            return;
        }
        match restore_stage_redo(&entry) {
            Ok(()) => {
                self.stage_redo.pop();
                if self.stage_undo.len() == MAX_STAGE_UNDO {
                    self.stage_undo.remove(0);
                }
                self.stage_undo.push(entry.clone());
                self.apply_stage_scene(&entry.scene);
            }
            Err(error) => self.stage_editor_error = Some(error),
        }
    }

    /// Records one edit and clears the redo side. Files whose two sides are
    /// equal are dropped, so a no-op write is not an undo step.
    pub(crate) fn remember_stage_files(&mut self, scene: &Path, edits: Vec<StageFileEdit>) {
        let edits: Vec<StageFileEdit> = edits
            .into_iter()
            .filter(|edit| edit.before != edit.after)
            .collect();
        if edits.is_empty() {
            return;
        }
        if self.stage_undo.len() == MAX_STAGE_UNDO {
            self.stage_undo.remove(0);
        }
        self.stage_undo.push(StageUndo {
            scene: scene.to_path_buf(),
            edits,
        });
        self.stage_redo.clear();
    }

    /// Adds the image element whose path is in the draft. The draft stays on
    /// failure so the path can be corrected.
    fn add_stage_image(&mut self, layer: usize) {
        let Some((draft_layer, text)) = self
            .stage_image_draft
            .as_ref()
            .map(|draft| (draft.layer, draft.text.clone()))
        else {
            return;
        };
        if draft_layer != layer {
            return;
        }
        let source = text.trim().to_string();
        if source.is_empty() {
            self.stage_editor_error = Some("先填图片路径（相对数据目录或绝对路径）".into());
            return;
        }
        self.edit_stage_scene(|path| {
            scene_edit::add_element(path, layer, ElementKind::Image, Some(&source))
        });
    }

    /// Parses and writes one numeric field. A parse error keeps the draft so
    /// the text can be corrected; a successful write reloads the scene.
    fn commit_stage_number(&mut self, number: StageNumber) {
        let Some(draft) = self.stage_number.as_ref() else {
            return;
        };
        if draft.number != number {
            return;
        }
        let text = draft.text.trim().to_string();
        let Ok(value) = text.parse::<f32>() else {
            self.stage_editor_error = Some(format!("「{text}」不是数字"));
            return;
        };
        self.stage_number = None;
        self.edit_stage_scene(|path| scene_edit::set_number(path, number, value));
    }

    /// The background the stage should paint, with a slider preview applied.
    /// Borrows the scene's value when there is no draft, so a shader scene does
    /// not clone its channels and buffers on every frame.
    pub(crate) fn preview_background<'a>(&self, background: &'a Background) -> Cow<'a, Background> {
        let Some(draft) = self.stage_background_draft else {
            return Cow::Borrowed(background);
        };
        let mut background = background.clone();
        match &mut background {
            Background::Frost { dim } => *dim = draft.dim,
            Background::Cover { dim, zoom } => {
                *dim = draft.dim;
                *zoom = draft.zoom;
            }
            Background::Color { rgba } => *rgba = draft.rgba,
            Background::Shader { .. } => {}
        }
        Cow::Owned(background)
    }

    fn check_stage_scene(&mut self) {
        let cover = self.stage_cover();
        let max_tokens = self.stage.max_tokens();
        let Some(path) = self.stage_scene.clone() else {
            // No scene file: the built-in default is what is on screen, and it
            // has no shader to compile. Checking it still responds to the
            // button instead of doing nothing.
            let issues = crate::stage::scene_file_issues(
                self.stage.scene(),
                Path::new("<built-in>"),
                max_tokens,
            );
            self.stage_issues = Some(issues);
            return;
        };
        self.stage_issues = Some(crate::stage::check_scene(
            &path,
            cover.as_deref(),
            max_tokens,
        ));
    }

    fn toggle_stage_editor(&mut self) {
        self.stage_editor = !self.stage_editor;
        if !self.stage_editor {
            self.stage_background_draft = None;
            self.stage_number = None;
            self.stage_image_draft = None;
        }
        if self.stage_editor {
            // A stale error from a previous session of the picker would be
            // confusing; the list is re-read for the same reason.
            self.stage_editor_error = None;
            self.stage_scene_delete = None;
            self.refresh_stage_scenes();
        }
    }

    /// Creates a default scene from the picker's name field and switches to
    /// it. A name that cannot be written leaves the current scene up and puts
    /// the reason in the panel.
    fn create_stage_scene(&mut self) {
        match scene_edit::create_scene(&self.stage_new_scene) {
            Ok(path) => {
                self.stage_new_scene.clear();
                self.apply_stage_scene(&path);
            }
            Err(error) => self.stage_editor_error = Some(error),
        }
    }

    /// Writes one scene edit and reloads. A failed write leaves the stage on
    /// the current scene and shows the reason in the panel.
    fn edit_stage_scene(&mut self, edit: impl FnOnce(&Path) -> Result<(), String>) {
        self.edit_stage_scene_files(|path| edit(path).map(|()| Vec::new()));
    }

    /// `edit_stage_scene` for an edit that also touches another file, such as
    /// the image pass a switch to a shader background creates. The extra files
    /// go into the same undo entry, so undoing the edit removes them again.
    fn edit_stage_scene_files(
        &mut self,
        edit: impl FnOnce(&Path) -> Result<Vec<StageFileEdit>, String>,
    ) {
        let Some(path) = self.stage_scene.clone() else {
            self.stage_editor_error = Some("当前是内置默认场景，先新建或选择一个场景文件".into());
            return;
        };
        let before = read_optional(&path).ok().flatten();
        if let (Some(loaded), Some(current)) =
            (self.stage_loaded_text.as_deref(), before.as_deref())
            && loaded != current
        {
            self.stage_editor_error = Some("场景文件已被外部修改，先按「重新加载」再编辑".into());
            return;
        }

        match edit(&path) {
            Ok(extra) => {
                let after = read_optional(&path).ok().flatten();
                // A panel edit only ever rewrites the scene, so a missing
                // `after` means the read failed; do not record an undo that
                // would delete the file.
                if after.is_some() {
                    let mut edits = vec![StageFileEdit {
                        path: path.clone(),
                        before,
                        after,
                    }];
                    edits.extend(extra);
                    self.remember_stage_files(&path, edits);
                }
                self.apply_stage_scene(&path);
            }
            Err(error) => self.stage_editor_error = Some(error),
        }
    }

    /// Removes one element from the current scene. Two presses, like the other
    /// deletes in the panel.
    fn delete_stage_element(&mut self, layer: usize, element: usize) {
        if self.stage_element_delete != Some((layer, element)) {
            self.stage_element_delete = Some((layer, element));
            return;
        }
        self.stage_element_delete = None;
        self.edit_stage_scene(|path| scene_edit::remove_element(path, layer, element));
    }

    /// Deletes a scene file from the picker. The first press arms the row and
    /// the second deletes it. The active scene is refused, since the stage is
    /// drawing it. Shader files are left alone: they may be shared, and the
    /// workbench's pass delete is where a shader is removed.
    fn delete_stage_scene(&mut self, path: PathBuf) {
        let path = Scene::resolve_path(&path);
        if self.stage_scene.as_deref() == Some(path.as_path()) {
            self.stage_scene_delete = None;
            self.stage_editor_error = Some("当前场景不能删除，先切换到别的场景".into());
            return;
        }

        if self.stage_scene_delete.as_deref() != Some(path.as_path()) {
            self.stage_scene_delete = Some(path);
            return;
        }

        self.stage_scene_delete = None;
        self.stage_editor_error = std::fs::remove_file(&path)
            .err()
            .map(|error| format!("删除失败：{}: {error}", path.display()));
        self.refresh_stage_scenes();
    }

    /// Re-reads the scene list. The active file is appended when it lives
    /// outside `scenes/` (an absolute `stage_scene`), so it stays visible and
    /// can still be reloaded.
    fn refresh_stage_scenes(&mut self) {
        let mut files = scene_edit::scene_files();
        let missing = self
            .stage_scene
            .as_ref()
            .filter(|active| !files.contains(*active));
        if let Some(active) = missing {
            files.push(active.clone());
        }
        self.stage_scenes = files;
    }

    /// Loads a scene, compiles its shader and remembers it as the choice.
    ///
    /// A scene that fails to parse is *not* applied: the stage keeps drawing
    /// the previous one, and the error goes to the picker instead of a blank
    /// page. A scene that parses but whose shader fails is applied, because the
    /// layers and backdrop are still usable without it.
    pub(crate) fn apply_stage_scene(&mut self, path: &Path) {
        let path = Scene::resolve_path(path);
        if self.stage_scene.as_deref() != Some(path.as_path()) {
            self.stage_undo.clear();
            self.stage_redo.clear();
        }
        // The report describes the scene that was checked, not the one about
        // to be loaded.
        self.stage_issues = None;
        self.stage_background_draft = None;
        self.stage_number = None;
        self.stage_image_draft = None;
        self.stage_scene_delete = None;
        self.stage_element_delete = None;
        let scene = match Scene::load(&path) {
            Ok(scene) => scene,
            Err(error) => {
                self.stage_editor_error = Some(format!("场景加载失败：{error}"));
                return;
            }
        };

        // Report the problems serde accepts right away; compiling the
        // shader is left to the panel's check so applying a scene stays fast.
        let issues = crate::stage::scene_file_issues(&scene, &path, self.stage.max_tokens());
        self.stage_issues = (!issues.is_empty()).then_some(issues);
        self.stage.set_scene(scene);
        self.reconcile_shader_edit();
        match crate::stage::compile_background(self.stage.scene()) {
            Ok(shader) => {
                self.shader = shader;
                self.stage_editor_error = None;
                self.stage_notice = None;
            }
            Err(error) => {
                eprintln!("v1vid: stage shader: {error}");
                self.shader = None;
                self.stage_editor_error = Some(format!("着色器编译失败：{error}"));
                self.stage_notice = Some(format!("着色器加载失败：{error}"));
            }
        }

        let loaded_text = std::fs::read_to_string(&path).ok();
        // An edit made outside the recorded actions leaves the newest
        // snapshot's files stale; drop both histories rather than offer an
        // undo/redo that would refuse.
        if self
            .stage_undo
            .last()
            .is_some_and(|entry| !stage_entry_matches(entry))
        {
            self.stage_undo.clear();
            self.stage_redo.clear();
        }
        self.stage_loaded_text = loaded_text;
        self.stage_scene = Some(path.clone());
        crate::app::prefs::save_stage_scene(Some(&path));
        self.refresh_stage_scenes();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    /// A stale entry is what tells `apply_stage_scene` to drop the undo
    /// history: a file that no longer holds the entry's `after` cannot be
    /// restored from it.
    #[test]
    fn an_entry_matches_only_while_its_files_still_hold_the_new_text() {
        let directory = std::env::temp_dir().join(format!("v1vid-match-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).unwrap();
        let path = directory.join("scene.json");
        std::fs::write(&path, "after").unwrap();

        let entry = StageUndo {
            scene: path.clone(),
            edits: vec![StageFileEdit {
                path: path.clone(),
                before: Some("before".into()),
                after: Some("after".into()),
            }],
        };
        assert!(stage_entry_matches(&entry));

        std::fs::write(&path, "elsewhere").unwrap();
        assert!(
            !stage_entry_matches(&entry),
            "an outside edit makes it stale"
        );

        std::fs::remove_file(&path).unwrap();
        assert!(!stage_entry_matches(&entry), "a missing file is stale too");

        std::fs::remove_dir_all(&directory).unwrap();
    }

    /// Only a missing file is "no text". Any other read error has to surface,
    /// or the panel would treat an unreadable scene as an empty one and write
    /// over it.
    #[test]
    fn only_a_missing_file_reads_as_absent() {
        let directory = std::env::temp_dir().join(format!("v1vid-read-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).unwrap();

        assert_eq!(read_optional(&directory.join("nope")).unwrap(), None);
        assert!(
            read_optional(&directory).is_err(),
            "a directory is not a missing file"
        );

        std::fs::remove_dir_all(&directory).unwrap();
    }

    /// The verification runs before anything is written, so a creation whose
    /// file was already removed is refused rather than silently skipped: the
    /// file was changed underneath, which is exactly what the check is for.
    #[test]
    fn undoing_a_creation_whose_file_is_gone_is_refused() {
        let directory = std::env::temp_dir().join(format!("v1vid-gone-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).unwrap();
        let scene = directory.join("scene.json");
        std::fs::write(&scene, "scene").unwrap();
        let created = directory.join("gone.glsl");

        let entry = StageUndo {
            scene,
            edits: vec![StageFileEdit {
                path: created.clone(),
                before: None,
                after: Some("text".into()),
            }],
        };

        assert!(!created.exists());
        assert!(
            restore_stage_undo(&entry).is_err(),
            "the file changed underneath, so the undo is refused"
        );

        std::fs::remove_dir_all(&directory).unwrap();
    }

    #[test]
    fn undo_refuses_when_the_file_changed_after_the_edit() {
        let directory = std::env::temp_dir().join(format!("v1vid-undo-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).unwrap();
        let path = directory.join("scene.json");
        std::fs::write(&path, "after").unwrap();

        let entry = StageUndo {
            scene: path.clone(),
            edits: vec![StageFileEdit {
                path: path.clone(),
                before: Some("before".into()),
                after: Some("after".into()),
            }],
        };
        restore_stage_undo(&entry).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "before");
        restore_stage_redo(&entry).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "after");

        std::fs::write(&path, "external").unwrap();
        assert!(restore_stage_undo(&entry).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "external");
        std::fs::remove_dir_all(&directory).unwrap();
    }

    fn temp_scene(name: &str) -> (std::path::PathBuf, std::path::PathBuf) {
        let directory = std::env::temp_dir().join(format!("v1vid-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).unwrap();
        let scene = directory.join("scene.json");
        let text = serde_json::to_string_pretty(&Scene::default()).unwrap();
        std::fs::write(&scene, text).unwrap();
        (directory, scene)
    }

    /// The switch itself creates the image pass. It has to ride in the same
    /// entry as the scene edit, or undo restores the background and leaves an
    /// orphan `image.glsl` behind.
    #[test]
    fn undoing_a_switch_to_shader_removes_the_template_it_created() {
        let (directory, scene) = temp_scene("undo-switch");
        // An absolute source keeps `resolve_path` on the temporary file while
        // storing the same string; the relative form is the production case.
        let image = directory.join("shaders").join("demo").join("image.glsl");
        let source = image.display().to_string();

        let edits = switch_to_shader(&scene, &source, &image).unwrap();
        assert!(image.exists(), "the template is written");
        assert_eq!(edits.len(), 1);
        assert!(edits[0].before.is_none(), "the file was not there before");
        assert!(
            edits[0]
                .after
                .as_deref()
                .is_some_and(|text| text.contains("mainImage"))
        );

        let mut app = App::default();
        app.remember_stage_files(&scene, edits);
        assert_eq!(app.stage_undo.len(), 1);

        let entry = app.stage_undo[0].clone();
        restore_stage_undo(&entry).unwrap();
        assert!(!image.exists(), "undo removes the template again");
        restore_stage_redo(&entry).unwrap();
        assert!(image.exists(), "redo puts it back");

        std::fs::remove_dir_all(&directory).unwrap();
    }

    /// Switching when the file is already there changes only the scene, so the
    /// file must not become part of the entry (undo would delete the work).
    #[test]
    fn switching_to_shader_keeps_an_existing_file_out_of_the_undo_entry() {
        let (directory, scene) = temp_scene("undo-switch-existing");
        let image = directory.join("shaders").join("demo").join("image.glsl");
        std::fs::create_dir_all(image.parent().unwrap()).unwrap();
        std::fs::write(&image, "// mine\n").unwrap();
        let source = image.display().to_string();

        let edits = switch_to_shader(&scene, &source, &image).unwrap();
        assert_eq!(std::fs::read_to_string(&image).unwrap(), "// mine\n");

        let mut app = App::default();
        app.remember_stage_files(&scene, edits);
        assert!(
            app.stage_undo.is_empty(),
            "an unchanged file is not an undo target"
        );

        std::fs::remove_dir_all(&directory).unwrap();
    }

    #[test]
    fn undo_deletes_a_created_shader_and_redo_recreates_it() {
        let directory =
            std::env::temp_dir().join(format!("v1vid-undo-file-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).unwrap();
        let scene = directory.join("scene.json");
        let shader = directory.join("a.glsl");
        std::fs::write(&scene, "scene").unwrap();
        std::fs::write(&shader, "new").unwrap();

        let entry = StageUndo {
            scene,
            edits: vec![StageFileEdit {
                path: shader.clone(),
                before: None,
                after: Some("new".into()),
            }],
        };
        restore_stage_undo(&entry).unwrap();
        assert!(!shader.exists());
        restore_stage_redo(&entry).unwrap();
        assert_eq!(std::fs::read_to_string(&shader).unwrap(), "new");
        std::fs::remove_dir_all(&directory).unwrap();
    }

    fn auto_scale_app(scale: f32, ceiling: f32) -> App {
        App {
            auto_scale: true,
            shader_scale: scale,
            stage_auto_scale: scale,
            stage_scale_ceiling: ceiling,
            ..App::default()
        }
    }

    /// Feed `frames` frames `step` apart, starting at `origin`, and return the
    /// last instant fed.
    fn feed(
        app: &mut App,
        origin: std::time::Instant,
        step: Duration,
        frames: u32,
    ) -> std::time::Instant {
        let mut now = origin;
        for _ in 0..frames {
            now += step;
            app.adapt_stage_scale(now);
        }
        now
    }

    #[test]
    fn the_loudness_follower_attacks_fast_and_releases_slowly() {
        // From silence the orb reaches ~55% in one sample, and falls ~12% per
        // sample, so a hit is visible immediately but does not flicker.
        assert!((follow_loudness(0.0, 1.0) - 0.55).abs() < 1e-6);
        assert!((follow_loudness(1.0, 0.0) - 0.88).abs() < 1e-6);
        assert!((follow_loudness(0.4, 0.4) - 0.4).abs() < 1e-6);
    }

    #[test]
    fn the_loudness_follower_is_silent_when_not_playing() {
        let mut app = App {
            loudness: 0.5,
            ..App::default()
        };
        app.player.status = PlaybackStatus::Paused;

        app.stage_level();

        assert_eq!(app.loudness, 0.0, "paused means quiet, not a slow decay");
    }

    /// With no daemon the sample is `None`, so a playing app decays to silence.
    #[test]
    fn a_missing_level_sample_decays_toward_silence() {
        let mut app = App {
            loudness: 1.0,
            ..App::default()
        };
        app.player.status = PlaybackStatus::Playing;

        app.stage_level_from(None);

        assert!((app.loudness - 0.88).abs() < 1e-6, "got {}", app.loudness);
    }

    #[test]
    fn a_sampled_level_is_followed() {
        let mut app = App {
            loudness: 0.0,
            ..App::default()
        };
        app.player.status = PlaybackStatus::Playing;

        app.stage_level_from(Some(2.0));

        // Clamped to 1.0, then the attack step from silence.
        assert!((app.loudness - 0.55).abs() < 1e-6, "got {}", app.loudness);
    }

    #[test]
    fn auto_scale_off_follows_the_chosen_scale() {
        let mut app = auto_scale_app(0.75, 1.0);
        app.auto_scale = false;
        app.stage_auto_scale = 0.25;
        app.stage_frame_ema = 40.0;

        app.adapt_stage_scale(std::time::Instant::now());

        assert_eq!(app.stage_auto_scale, 0.75, "the chosen scale wins");
        assert_eq!(app.stage_frame_ema, 0.0, "the average is cleared");
        assert!(app.stage_last_frame.is_none(), "the next frame starts over");
    }

    #[test]
    fn auto_scale_lowers_the_buffer_while_frames_run_long() {
        let mut app = auto_scale_app(1.0, 1.0);
        let start = std::time::Instant::now();
        app.adapt_stage_scale(start);

        // 40 ms frames for two seconds: well over the 22 ms budget and past the
        // 1.2 s window a step needs.
        feed(&mut app, start, Duration::from_millis(40), 50);

        assert!(
            app.stage_auto_scale < 1.0,
            "slow frames should lower the buffer, got {}",
            app.stage_auto_scale
        );
        assert!(
            app.stage_auto_scale >= crate::app::prefs::MIN_SHADER_SCALE,
            "it never drops below the floor"
        );
    }

    #[test]
    fn auto_scale_raises_the_buffer_but_not_past_the_chosen_scale() {
        let mut app = auto_scale_app(1.0, 1.0);
        app.stage_auto_scale = 0.5;
        let start = std::time::Instant::now();
        app.adapt_stage_scale(start);

        // 5 ms frames for six seconds: fast enough to climb, and long enough
        // for more than one raise.
        feed(&mut app, start, Duration::from_millis(5), 1_200);

        assert!(
            app.stage_auto_scale > 0.5,
            "fast frames should raise the buffer, got {}",
            app.stage_auto_scale
        );
        assert!(
            app.stage_auto_scale <= app.shader_scale,
            "never above what the user chose"
        );
    }

    #[test]
    fn the_frame_average_weights_the_latest_sample_by_a_tenth() {
        let mut app = auto_scale_app(1.0, 1.0);
        let start = std::time::Instant::now();

        app.adapt_stage_scale(start);
        app.adapt_stage_scale(start + Duration::from_millis(100));
        assert!(
            (app.stage_frame_ema - 100.0).abs() < 0.001,
            "first sample is the average"
        );

        app.adapt_stage_scale(start + Duration::from_millis(120));
        assert!(
            (app.stage_frame_ema - 92.0).abs() < 0.001,
            "100 * 0.9 + 20 * 0.1, got {}",
            app.stage_frame_ema
        );
    }

    #[test]
    fn a_step_waits_for_the_one_point_two_second_window() {
        let mut app = auto_scale_app(1.0, 1.0);
        let start = std::time::Instant::now();
        app.adapt_stage_scale(start);
        // The second frame opens the window; 40 ms frames are over budget.
        app.adapt_stage_scale(start + Duration::from_millis(40));

        // Exactly 1.2 s later: the step is due on this very frame, not the next.
        feed(
            &mut app,
            start + Duration::from_millis(40),
            Duration::from_millis(40),
            30,
        );

        assert!(
            app.stage_auto_scale < 1.0,
            "a step is due at exactly 1.2 s, got {}",
            app.stage_auto_scale
        );
    }

    #[test]
    fn a_frame_exactly_on_budget_does_not_step() {
        let mut app = auto_scale_app(1.0, 1.0);
        let start = std::time::Instant::now();
        app.adapt_stage_scale(start);

        // The budget is 22 ms: 22.0 is not "over".
        feed(&mut app, start, Duration::from_millis(22), 60);

        assert_eq!(app.stage_auto_scale, 1.0, "on budget is fine");
    }

    #[test]
    fn a_raise_waits_five_seconds_and_multiplies_by_1_33() {
        let mut app = auto_scale_app(1.0, 1.0);
        app.stage_auto_scale = 0.5;
        let start = std::time::Instant::now();
        app.adapt_stage_scale(start);

        // One second of fast frames: not long enough to raise.
        let after_one_second = feed(&mut app, start, Duration::from_millis(5), 200);
        assert_eq!(app.stage_auto_scale, 0.5, "no raise inside five seconds");

        // Six more seconds: exactly one raise, by 33%.
        feed(&mut app, after_one_second, Duration::from_millis(5), 1_200);
        assert!(
            (app.stage_auto_scale - 0.665).abs() < 0.001,
            "0.5 * 1.33, got {}",
            app.stage_auto_scale
        );
    }

    #[test]
    fn a_long_pause_clears_the_frame_average() {
        let mut app = auto_scale_app(1.0, 1.0);
        let start = std::time::Instant::now();
        app.adapt_stage_scale(start);
        app.adapt_stage_scale(start + Duration::from_millis(40));
        assert!(app.stage_frame_ema > 0.0);

        // A pause says nothing about the frame cost, so it is not an average.
        app.adapt_stage_scale(start + Duration::from_millis(40) + Duration::from_secs(2));
        assert_eq!(app.stage_frame_ema, 0.0);
        assert_eq!(app.stage_auto_scale, 1.0, "no step from a pause");
    }

    #[test]
    fn auto_scale_drops_when_frames_run_long() {
        let mut app = App {
            auto_scale: true,
            shader_scale: 0.75,
            stage_auto_scale: 0.75,
            stage_scale_ceiling: 0.75,
            ..App::default()
        };

        let now = Instant::now();
        app.stage_last_frame = Some(now - Duration::from_millis(40));
        app.stage_scale_changed = Some(now - Duration::from_secs(2));
        app.adapt_stage_scale(now);

        assert!(app.stage_auto_scale < 0.75, "{}", app.stage_auto_scale);
    }

    #[test]
    fn a_failed_raise_lowers_the_ceiling() {
        let mut app = App {
            auto_scale: true,
            shader_scale: 1.0,
            stage_auto_scale: 0.5,
            stage_scale_ceiling: 1.0,
            ..App::default()
        };

        let now = Instant::now();
        app.stage_last_raise = Some(now - Duration::from_secs(1));
        app.stage_last_frame = Some(now - Duration::from_millis(40));
        app.stage_scale_changed = Some(now - Duration::from_secs(2));
        app.adapt_stage_scale(now);

        assert_eq!(app.stage_scale_ceiling, app.stage_auto_scale);
        assert!(app.stage_auto_scale < 0.5);
    }

    #[test]
    fn turning_auto_off_restores_the_chosen_scale() {
        let mut app = App {
            auto_scale: false,
            shader_scale: 0.75,
            stage_auto_scale: 0.25,
            ..App::default()
        };

        app.adapt_stage_scale(Instant::now());

        assert_eq!(app.stage_auto_scale, 0.75);
    }
}

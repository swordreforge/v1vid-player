//! Frame stepping, loudness sampling and scene selection for the lyrics stage.

use std::borrow::Cow;
use std::path::{Path, PathBuf};
use std::time::Instant;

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
            StageMessage::LevelSample(sample) => self.stage_level_from(sample),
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
mod tests;

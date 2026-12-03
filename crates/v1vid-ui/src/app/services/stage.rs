//! Frame stepping, loudness sampling and scene selection for the lyrics stage.

use std::path::{Path, PathBuf};
use std::time::Instant;

use v1vid_core::api;
use v1vid_core::model::PlaybackStatus;

use super::super::{App, StageMessage};
use crate::stage::scene::Scene;
use crate::stage::scene_edit;

impl App {
    pub(crate) fn stage_frame(&mut self) {
        self.stage.advance(
            Instant::now(),
            self.display_position() as i64,
            self.player.status == PlaybackStatus::Playing,
        );
    }

    /// Samples the output peak. Fast attack, slower release, so the orb
    /// follows hits instead of hovering at an average.
    pub(crate) fn stage_level(&mut self) {
        if self.player.status != PlaybackStatus::Playing {
            self.loudness = 0.0;
            return;
        }

        let target = api::player_level().unwrap_or(0.0).clamp(0.0, 1.0);
        let rate = if target > self.loudness { 0.55 } else { 0.12 };
        self.loudness += (target - self.loudness) * rate;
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
            StageMessage::ElementEdit {
                layer,
                element,
                edit,
            } => {
                self.edit_stage_scene(|path| scene_edit::edit_element(path, layer, element, &edit));
            }
            StageMessage::ElementDelete { layer, element } => {
                self.delete_stage_element(layer, element);
            }
            StageMessage::CheckShaders => self.check_stage_shaders(),
        }
    }

    fn check_stage_shaders(&mut self) {
        let cover = self.stage_cover();
        self.stage_shader_issues = Some(crate::stage::check_background(
            self.stage.scene(),
            cover.as_deref(),
        ));
    }

    fn toggle_stage_editor(&mut self) {
        self.stage_editor = !self.stage_editor;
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
        let Some(path) = self.stage_scene.clone() else {
            return;
        };
        match edit(&path) {
            Ok(()) => self.apply_stage_scene(&path),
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
        // The report describes the scene that was checked, not the one about
        // to be loaded.
        self.stage_shader_issues = None;
        self.stage_scene_delete = None;
        self.stage_element_delete = None;
        let scene = match Scene::load(&path) {
            Ok(scene) => scene,
            Err(error) => {
                self.stage_editor_error = Some(format!("场景加载失败：{error}"));
                return;
            }
        };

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

        self.stage_scene = Some(path.clone());
        crate::app::prefs::save_stage_scene(Some(&path));
        self.refresh_stage_scenes();
    }
}

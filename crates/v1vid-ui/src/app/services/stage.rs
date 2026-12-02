//! Frame stepping, loudness sampling and scene selection for the lyrics stage.

use std::path::{Path, PathBuf};
use std::time::Instant;

use v1vid_core::api;
use v1vid_core::model::PlaybackStatus;

use super::super::{App, StageMessage};
use crate::stage::scene::Scene;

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
            self.refresh_stage_scenes();
        }
    }

    /// Re-reads the scene list. The active file is appended when it lives
    /// outside `scenes/` (an absolute `stage_scene`), so it stays visible and
    /// can still be reloaded.
    fn refresh_stage_scenes(&mut self) {
        let mut files = scene_files();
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
        let scene = match Scene::load(&path) {
            Ok(scene) => scene,
            Err(error) => {
                self.stage_editor_error = Some(format!("场景加载失败：{error}"));
                return;
            }
        };

        self.stage.set_scene(scene);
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

/// Scene files under the data directory, sorted by name so the picker does
/// not reshuffle between opens.
fn scene_files() -> Vec<PathBuf> {
    scene_files_in(&v1vid_core::paths::data_dir().join("scenes"))
}

fn scene_files_in(directory: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(directory) else {
        return Vec::new();
    };

    let mut files: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| {
            path.is_file()
                && path
                    .extension()
                    .is_some_and(|extension| extension.eq_ignore_ascii_case("json"))
        })
        .collect();
    files.sort();

    files
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_picker_lists_json_files_sorted() {
        let directory = std::env::temp_dir().join(format!("v1vid-scenes-{}", std::process::id()));
        std::fs::create_dir_all(&directory).unwrap();
        for name in ["night.json", "Aurora.JSON", "notes.txt", "broken.json"] {
            std::fs::write(directory.join(name), "{}").unwrap();
        }
        std::fs::create_dir_all(directory.join("nested.json")).unwrap();

        let files = scene_files_in(&directory);
        let names: Vec<String> = files
            .iter()
            .map(|path| path.file_name().unwrap().to_string_lossy().into_owned())
            .collect();

        assert_eq!(names, ["Aurora.JSON", "broken.json", "night.json"]);
        std::fs::remove_dir_all(&directory).unwrap();
    }

    #[test]
    fn a_missing_directory_is_an_empty_list() {
        let missing = std::env::temp_dir().join("v1vid-no-such-scenes");
        assert!(scene_files_in(&missing).is_empty());
    }
}

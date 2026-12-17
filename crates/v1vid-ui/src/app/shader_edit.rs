//! In-window shader workbench.
//!
//! One tab per pass of the current scene, a text editor over the GLSL file,
//! and a compile loop: compiling never writes, applying compiles, writes the
//! file and reloads the scene so the stage picks it up without a restart.
//!
//! The editor is a draft, not a second source of truth: the file on disk stays
//! authoritative, and `还原` re-reads it.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use iced::widget::text_editor;

use crate::app::types::StageFileEdit;
use crate::app::{App, Message, ShaderEditMessage};
use crate::stage::scene::{Background, ChannelBuiltin, Scene, ShaderBuffer, ShaderChannel};
use crate::stage::scene_edit::{self, ChannelSource};
use crate::stage::shader;
use crate::typography;

/// Line height factor shared by the code editor and the line-number gutter.
pub(crate) const CODE_LINE_HEIGHT: f32 = 1.3;
/// Vertical padding inside the editor; the gutter adds the same top inset so
/// the numbers sit on the code's baselines.
pub(crate) const CODE_PADDING: f32 = 10.0;
/// Id of the scrollable that wraps the gutter and the editor.
pub(crate) const EDITOR_SCROLL_ID: &str = "v1vid-shader-editor";

/// One pass of the background shader, or the Common source they share.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShaderPass {
    Image,
    /// 0 = Buffer A.
    Buffer(usize),
    Common,
}

impl ShaderPass {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Image => "Image",
            Self::Common => "Common",
            Self::Buffer(0) => "Buffer A",
            Self::Buffer(1) => "Buffer B",
            Self::Buffer(2) => "Buffer C",
            Self::Buffer(_) => "Buffer D",
        }
    }
}

pub(crate) struct ShaderDraft {
    pub(crate) pass: ShaderPass,
    /// Resolved file: what `应用` writes and `还原` reads.
    pub(crate) path: PathBuf,
    /// Text as last read or written, so the dirty mark is a comparison rather
    /// than a flag that has to be cleared in every branch.
    saved: String,
    pub(crate) text: String,
    pub(crate) load_error: Option<String>,
}

impl ShaderDraft {
    pub(crate) fn dirty(&self) -> bool {
        self.text != self.saved
    }
}

pub(crate) enum EditStatus {
    Idle,
    Compiled {
        millis: u128,
    },
    Applied {
        millis: u128,
    },
    Failed(String),
    /// Outcome of a structural edit such as deleting a pass.
    Notice(String),
}

pub(crate) struct ShaderEditor {
    pub(crate) pass: ShaderPass,
    pub(crate) content: text_editor::Content,
    drafts: Vec<ShaderDraft>,
    pub(crate) status: EditStatus,
    /// The pass whose delete was pressed once; the next press deletes it.
    pub(crate) armed_delete: Option<ShaderPass>,
    /// Cursor position, 1-based for display.
    pub(crate) cursor: (usize, usize),
    /// Scroll offset and visible height of the code scroller, reported by the
    /// widget. Used to keep the cursor on screen without the text editor
    /// scrolling internally, which would desync the gutter.
    pub(crate) scroll_y: f32,
    pub(crate) viewport_height: f32,
    /// Gutter text and counts cached with the active draft. Rebuilding line
    /// numbers and counting characters from `content.text()` every redraw
    /// would copy the whole shader on every cursor move.
    line_numbers: String,
    line_number_digits: usize,
    line_count: usize,
    character_count: usize,
    character_label: String,
    cursor_label: String,
    /// iChannel picker choices for the current scene, rebuilt only when the
    /// scene is loaded/reconciled instead of on every workbench redraw.
    channel_options: Arc<[ChannelSource]>,
}

impl ShaderEditor {
    /// Builds the tabs for a scene. `None` when the scene has no shader
    /// background, which is also when the entry button is hidden.
    pub(crate) fn new(scene: &Scene) -> Option<Self> {
        let Background::Shader {
            source,
            buffers,
            common,
            ..
        } = &scene.background
        else {
            return None;
        };

        // Tab order follows Shadertoy: Common, the buffers, then Image.
        let mut drafts = Vec::new();
        if let Some(common) = common {
            drafts.extend(read_draft(ShaderPass::Common, common, false));
        }
        for (slot, buffer) in buffers.iter().iter().enumerate() {
            let Some(buffer) = buffer else { continue };
            drafts.extend(read_draft(ShaderPass::Buffer(slot), buffer.source(), false));
        }
        drafts.extend(read_draft(ShaderPass::Image, source, true));

        let content = text_editor::Content::with_text(&drafts.last()?.text);
        let mut editor = Self {
            pass: ShaderPass::Image,
            content,
            drafts,
            status: EditStatus::Idle,
            armed_delete: None,
            cursor: (0, 0),
            scroll_y: 0.0,
            viewport_height: 0.0,
            line_numbers: String::new(),
            line_number_digits: 1,
            line_count: 1,
            character_count: 0,
            character_label: String::new(),
            cursor_label: String::new(),
            channel_options: Arc::new([]),
        };
        editor.channel_options = channel_options(scene).into();
        editor.set_cursor((1, 1));
        editor.refresh_text_stats();
        Some(editor)
    }

    /// The Common text the passes are compiled with: the Common tab's current
    /// text, which is what the file holds once Apply has run.
    fn common_text(&self) -> Option<&str> {
        self.drafts
            .iter()
            .find(|draft| draft.pass == ShaderPass::Common)
            .map(|draft| draft.text.as_str())
    }

    /// Compiles the active tab the way the runtime will: a pass with Common in
    /// front of it, and Common on its own with a stub `mainImage`. The scene
    /// supplies the channel dimensions, because a volume changes the header.
    pub(crate) fn compile_active(&self, scene: &Scene) -> Result<(), String> {
        let Some(draft) = self.active() else {
            return Ok(());
        };
        // Common has no channels of its own; it is checked against the image
        // pass, which is where a helper is most likely to be called from.
        let channel_pass = match draft.pass {
            ShaderPass::Common => ShaderPass::Image,
            pass => pass,
        };
        let depths = crate::stage::scene::pass_channel_depths(
            &scene.background,
            pass_channels(scene, channel_pass),
        );
        let result = match draft.pass {
            ShaderPass::Common => shader::compile_common_depths(&draft.text, &depths),
            _ => shader::compile_with_common_depths(self.common_text(), &draft.text, &depths),
        };
        result.map(|_| ())
    }

    pub(crate) fn drafts(&self) -> &[ShaderDraft] {
        &self.drafts
    }

    pub(crate) fn active(&self) -> Option<&ShaderDraft> {
        self.drafts.iter().find(|draft| draft.pass == self.pass)
    }

    /// Copies the editor buffer into the draft of the active tab.
    pub(crate) fn sync(&mut self) {
        let text = self.content.text();
        if let Some(draft) = self.drafts.iter_mut().find(|d| d.pass == self.pass) {
            draft.text = text;
        }
        self.refresh_text_stats();
    }

    fn refresh_text_stats(&mut self) {
        let Some(draft) = self.active() else {
            self.line_numbers.clear();
            self.line_number_digits = 1;
            self.line_count = 1;
            self.character_count = 0;
            self.character_label.clear();
            return;
        };
        let text = &draft.text;
        let line_count = text.split('\n').count().max(1);
        let character_count = text.chars().count();
        if self.character_count != character_count || self.character_label.is_empty() {
            self.character_count = character_count;
            self.character_label.clear();
            let _ = write!(self.character_label, "{character_count} 字符");
        }
        let mut digits = 1usize;
        let mut remaining = line_count;
        while remaining >= 10 {
            remaining /= 10;
            digits += 1;
        }
        if self.line_count != line_count
            || self.line_number_digits != digits
            || self.line_numbers.is_empty()
        {
            let mut numbers = String::with_capacity(line_count * (digits + 1));
            for line in 1..=line_count {
                if line > 1 {
                    numbers.push('\n');
                }
                let _ = write!(numbers, "{line}");
            }
            self.line_numbers = numbers;
            self.line_number_digits = digits;
            self.line_count = line_count;
        }
    }

    pub(crate) fn channel_options(&self) -> &[ChannelSource] {
        &self.channel_options
    }

    pub(crate) fn set_cursor(&mut self, cursor: (usize, usize)) {
        if self.cursor == cursor && !self.cursor_label.is_empty() {
            return;
        }
        self.cursor = cursor;
        self.cursor_label.clear();
        let _ = write!(self.cursor_label, "光标 {}:{}", cursor.0, cursor.1);
    }

    pub(crate) fn cursor_label(&self) -> &str {
        &self.cursor_label
    }

    pub(crate) fn character_label(&self) -> &str {
        &self.character_label
    }

    pub(crate) fn line_numbers(&self) -> &str {
        &self.line_numbers
    }

    pub(crate) fn line_number_digits(&self) -> usize {
        self.line_number_digits
    }

    pub(crate) fn select(&mut self, pass: ShaderPass) {
        if self.pass == pass {
            return;
        }
        self.sync();

        let Some(draft) = self.drafts.iter().find(|draft| draft.pass == pass) else {
            return;
        };
        self.pass = pass;
        self.content = text_editor::Content::with_text(&draft.text);
        self.set_cursor((1, 1));
        self.status = EditStatus::Idle;
        self.armed_delete = None;
        self.refresh_text_stats();
    }

    /// Drops one tab. The active tab falls back to the image, which every
    /// scene keeps.
    pub(crate) fn remove_pass(&mut self, pass: ShaderPass) {
        self.drafts.retain(|draft| draft.pass != pass);
        self.armed_delete = None;
        if self.pass != pass {
            return;
        }

        let Some(image) = self
            .drafts
            .iter()
            .find(|draft| draft.pass == ShaderPass::Image)
        else {
            return;
        };
        self.pass = image.pass;
        self.content = text_editor::Content::with_text(&image.text);
        self.set_cursor((1, 1));
        self.status = EditStatus::Idle;
        self.refresh_text_stats();
    }

    /// Brings the tabs in line with a scene that was just loaded. A pass whose
    /// file is unchanged keeps its draft, so unsaved edits survive a reload; a
    /// new or moved pass is read from disk and a removed one is dropped. Returns
    /// `false` when the scene has no shader any more, so the workbench closes.
    pub(crate) fn reconcile(&mut self, scene: &Scene) -> bool {
        let Background::Shader {
            source,
            buffers,
            common,
            ..
        } = &scene.background
        else {
            return false;
        };

        self.sync();
        let mut kept = std::mem::take(&mut self.drafts);
        let mut drafts = Vec::new();
        let mut keep =
            |pass: ShaderPass, source: &str, keep_missing: bool, kept: &mut Vec<ShaderDraft>| {
                let path = Scene::resolve_path(Path::new(source));
                if let Some(index) = kept
                    .iter()
                    .position(|old| old.pass == pass && old.path == path)
                {
                    drafts.push(kept.swap_remove(index));
                } else if let Some(draft) = read_draft(pass, source, keep_missing) {
                    drafts.push(draft);
                }
            };
        if let Some(common) = common {
            keep(ShaderPass::Common, common, false, &mut kept);
        }
        for (slot, buffer) in buffers.iter().iter().enumerate() {
            if let Some(buffer) = buffer {
                keep(ShaderPass::Buffer(slot), buffer.source(), false, &mut kept);
            }
        }
        keep(ShaderPass::Image, source, true, &mut kept);
        self.drafts = drafts;

        if !self.drafts.iter().any(|draft| draft.pass == self.pass)
            && let Some(image) = self
                .drafts
                .iter()
                .find(|draft| draft.pass == ShaderPass::Image)
        {
            self.pass = image.pass;
            self.content = text_editor::Content::with_text(&image.text);
            self.set_cursor((1, 1));
            self.status = EditStatus::Idle;
            self.armed_delete = None;
        }
        self.channel_options = channel_options(scene).into();
        self.refresh_text_stats();
        true
    }

    pub(crate) fn revert(&mut self) {
        let Some(path) = self.active().map(|draft| draft.path.clone()) else {
            return;
        };

        match std::fs::read_to_string(&path) {
            Ok(text) => {
                if let Some(draft) = self.drafts.iter_mut().find(|d| d.pass == self.pass) {
                    draft.saved = text.clone();
                    draft.text = text.clone();
                    draft.load_error = None;
                }
                self.content = text_editor::Content::with_text(&text);
                self.set_cursor((1, 1));
                self.status = EditStatus::Idle;
            }
            Err(error) => {
                self.status = EditStatus::Failed(format!("{}: {error}", path.display()));
            }
        }
        self.refresh_text_stats();
    }

    fn mark_saved(&mut self) {
        if let Some(draft) = self.drafts.iter_mut().find(|d| d.pass == self.pass) {
            draft.saved = draft.text.clone();
            draft.load_error = None;
        }
    }
}

/// The `iChannel` declarations of one pass. An undefined buffer has none,
/// and an empty list means channel 0 is the cover at render time.
pub(crate) fn pass_channels(scene: &Scene, pass: ShaderPass) -> &[ShaderChannel] {
    let Background::Shader {
        channels, buffers, ..
    } = &scene.background
    else {
        return &[];
    };

    match pass {
        ShaderPass::Image => channels,
        ShaderPass::Common => &[],
        ShaderPass::Buffer(slot) => match buffers.iter()[slot] {
            Some(ShaderBuffer::Pass(pass)) => &pass.channels,
            _ => &[],
        },
    }
}

/// Reads a pass into a draft. A pass whose file is missing has no draft: the
/// workbench edits files, so a tab over a deleted file is only a leftover. The
/// scene check still reports the missing file. `keep_missing` is for the image
/// pass, which keeps a draft so the workbench opens and Apply can create it.
/// Writes a pass file, creating its folder first: a new scene's
/// `shaders/<scene>/` does not exist until something writes into it.
fn write_shader_file(path: &Path, text: &str) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(path, text)
}

fn read_draft(pass: ShaderPass, source: &str, keep_missing: bool) -> Option<ShaderDraft> {
    let path = Scene::resolve_path(Path::new(source));
    let (text, load_error) = match std::fs::read_to_string(&path) {
        Ok(text) => (text, None),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound && !keep_missing => {
            return None;
        }
        Err(error) => (String::new(), Some(error.to_string())),
    };

    Some(ShaderDraft {
        pass,
        path,
        saved: text.clone(),
        text,
        load_error,
    })
}

impl App {
    pub(super) fn open_shader_editor(&mut self) {
        let Some(editor) = ShaderEditor::new(self.stage.scene()) else {
            return;
        };
        self.shader_edit = Some(editor);
        // The picker and the workbench both float over the stage; one at a
        // time keeps the close/back story simple.
        self.stage_editor = false;
    }

    pub(super) fn update_shader_edit(&mut self, message: ShaderEditMessage) -> iced::Task<Message> {
        let line_height = self.px(typography::BODY) * CODE_LINE_HEIGHT;

        match message {
            ShaderEditMessage::Open => {
                self.open_shader_editor();
                return iced::Task::none();
            }
            ShaderEditMessage::Close => {
                self.shader_edit = None;
                return iced::Task::none();
            }
            ShaderEditMessage::Apply => {
                self.apply_shader_edit();
                return iced::Task::none();
            }
            ShaderEditMessage::DeletePass(pass) => {
                self.delete_shader_pass(pass);
                return iced::Task::none();
            }
            ShaderEditMessage::AddPass => {
                self.add_shader_pass();
                return iced::Task::none();
            }
            ShaderEditMessage::Channel { index, choice } => {
                self.set_shader_channel(index, choice);
                return iced::Task::none();
            }
            ShaderEditMessage::SetScale(scale) => {
                self.shader_scale = scale.clamp(crate::app::prefs::MIN_SHADER_SCALE, 1.0);
                crate::app::prefs::save_shader_scale(self.shader_scale);
                // The automatic scale never exceeds the chosen ceiling.
                self.stage_auto_scale = self.stage_auto_scale.min(self.shader_scale);
                self.stage_scale_ceiling = self.shader_scale;
                self.stage_last_raise = None;
                return iced::Task::none();
            }
            ShaderEditMessage::SetImageScale(scale) => {
                self.image_scale = scale.clamp(crate::app::prefs::MIN_IMAGE_SCALE, 1.0);
                crate::app::prefs::save_image_scale(self.image_scale);
                return iced::Task::none();
            }
            ShaderEditMessage::ToggleAutoScale => {
                self.auto_scale = !self.auto_scale;
                crate::app::prefs::save_auto_scale(self.auto_scale);
                self.stage_auto_scale = self.shader_scale;
                self.stage_scale_ceiling = self.shader_scale;
                self.stage_last_raise = None;
                self.stage_frame_ema = 0.0;
                self.stage_last_frame = None;
                self.stage_scale_changed = Some(std::time::Instant::now());
                return iced::Task::none();
            }
            _ => {}
        }

        let Some(editor) = self.shader_edit.as_mut() else {
            return iced::Task::none();
        };

        match message {
            ShaderEditMessage::Action(action) => {
                let edited = action.is_edit();
                let scrolled = matches!(action, text_editor::Action::Scroll { .. });
                editor.content.perform(action);
                let cursor = editor.content.cursor();
                editor.set_cursor((cursor.position.line + 1, cursor.position.column + 1));
                if edited {
                    editor.sync();
                    // The previous result described other text.
                    editor.status = EditStatus::Idle;
                }

                if scrolled {
                    iced::Task::none()
                } else {
                    scroll_to_cursor(editor, line_height)
                }
            }
            ShaderEditMessage::SelectPass(pass) => {
                editor.select(pass);
                editor.scroll_y = 0.0;
                scroll_to(0.0)
            }
            ShaderEditMessage::Scrolled(offset, height) => {
                editor.scroll_y = offset;
                editor.viewport_height = height;
                iced::Task::none()
            }
            ShaderEditMessage::Compile => {
                editor.sync();
                let started = Instant::now();
                let scene = self.stage.scene();
                editor.status = match editor.compile_active(scene) {
                    Ok(_) => EditStatus::Compiled {
                        millis: started.elapsed().as_millis(),
                    },
                    Err(error) => EditStatus::Failed(error),
                };
                iced::Task::none()
            }
            ShaderEditMessage::Revert => {
                editor.revert();
                editor.scroll_y = 0.0;
                scroll_to(0.0)
            }
            ShaderEditMessage::Open
            | ShaderEditMessage::Close
            | ShaderEditMessage::Apply
            | ShaderEditMessage::DeletePass(_)
            | ShaderEditMessage::AddPass
            | ShaderEditMessage::Channel { .. }
            | ShaderEditMessage::SetScale(_)
            | ShaderEditMessage::SetImageScale(_)
            | ShaderEditMessage::ToggleAutoScale => unreachable!(),
        }
    }

    /// Compiles the active pass first, so a broken edit is never written over
    /// a file that used to work. A successful write reloads the scene, which
    /// recompiles the whole background.
    /// Deletes a buffer pass. The first press arms it; the second removes the
    /// pass from the scene file and deletes its shader file unless another
    /// scene still uses it. The image pass cannot be deleted: the scene needs
    /// one.
    fn delete_shader_pass(&mut self, pass: ShaderPass) {
        if pass == ShaderPass::Image {
            return;
        }
        let Some(editor) = self.shader_edit.as_mut() else {
            return;
        };
        if editor.armed_delete != Some(pass) {
            editor.armed_delete = Some(pass);
            return;
        }
        editor.armed_delete = None;

        let Some(shader_path) = editor
            .drafts()
            .iter()
            .find(|draft| draft.pass == pass)
            .map(|draft| draft.path.clone())
        else {
            return;
        };
        let Some(scene_path) = self.stage_scene.clone() else {
            return;
        };
        let before_scene = std::fs::read_to_string(&scene_path).ok();
        let before_file = std::fs::read_to_string(&shader_path).ok();
        if let Err(error) = remove_pass_from_scene(&scene_path, pass) {
            editor.status = EditStatus::Failed(error);
            return;
        }

        let mut scenes = scene_edit::scene_files();
        if !scenes.contains(&scene_path) {
            scenes.push(scene_path.clone());
        }
        let name = file_label(&shader_path);
        let notice = match scene_edit::shader_user(&shader_path, &scenes) {
            Ok(None) => match std::fs::remove_file(&shader_path) {
                Ok(()) => format!("已删除 {name}"),
                // A pass that was only ever a scene entry has no file to remove.
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    format!("已从场景移除 {}，没有对应文件", pass.label())
                }
                Err(error) => format!("场景已更新，但 {name} 删除失败：{error}"),
            },
            Ok(Some(user)) => format!("保留 {name}，仍被 {} 使用", file_label(&user)),
            Err(error) => format!("保留 {name}：{error}"),
        };

        let after_scene = std::fs::read_to_string(&scene_path).ok();
        let after_file = std::fs::read_to_string(&shader_path).ok();
        self.remember_stage_files(
            &scene_path,
            vec![
                StageFileEdit {
                    path: scene_path.clone(),
                    before: before_scene,
                    after: after_scene,
                },
                StageFileEdit {
                    path: shader_path,
                    before: before_file,
                    after: after_file,
                },
            ],
        );
        self.apply_stage_scene(&scene_path);
        if let Some(editor) = self.shader_edit.as_mut() {
            // Dropped here as well, so the tab goes even if the reload did not
            // take (a scene that fails to parse keeps the previous one).
            editor.remove_pass(pass);
            editor.status = EditStatus::Notice(notice);
        }
    }

    /// Adds the first undefined buffer as a new pass, opens it, and reloads the
    /// scene so the stage compiles it.
    fn add_shader_pass(&mut self) {
        let Some(scene_path) = self.stage_scene.clone() else {
            return;
        };
        let data_dir = v1vid_core::paths::data_dir();
        let before_scene = std::fs::read_to_string(&scene_path).ok();
        // The first `+` adds Common; after that it adds the next buffer.
        let added: Result<(ShaderPass, PathBuf), String> = if scene_has_common(self.stage.scene()) {
            scene_edit::add_buffer(&scene_path, &data_dir)
                .map(|(slot, file)| (ShaderPass::Buffer(slot), file))
        } else {
            scene_edit::add_common(&scene_path, &data_dir).map(|file| (ShaderPass::Common, file))
        };
        match added {
            Ok((pass, file)) => {
                let after_scene = std::fs::read_to_string(&scene_path).ok();
                let after_file = std::fs::read_to_string(&file).ok();
                self.remember_stage_files(
                    &scene_path,
                    vec![
                        StageFileEdit {
                            path: scene_path.clone(),
                            before: before_scene,
                            after: after_scene,
                        },
                        StageFileEdit {
                            path: file,
                            before: None,
                            after: after_file,
                        },
                    ],
                );
                self.apply_stage_scene(&scene_path);
                if let Some(editor) = self.shader_edit.as_mut() {
                    editor.select(pass);
                    editor.status = EditStatus::Notice(format!("已新增 {}", pass.label()));
                }
            }
            Err(error) => {
                if let Some(editor) = self.shader_edit.as_mut() {
                    editor.status = EditStatus::Failed(error);
                }
            }
        }
    }

    /// Binds one `iChannel` of the active pass: rewrites the scene file, then
    /// reloads it so the stage shows the new binding.
    fn set_shader_channel(&mut self, index: usize, choice: ChannelSource) {
        let Some(scene_path) = self.stage_scene.clone() else {
            return;
        };
        let Some(editor) = self.shader_edit.as_mut() else {
            return;
        };
        let buffer = match editor.pass {
            ShaderPass::Image => None,
            ShaderPass::Buffer(slot) => Some(slot),
            // Common has no channels.
            ShaderPass::Common => return,
        };
        let before = std::fs::read_to_string(&scene_path).ok();
        if let Err(error) = scene_edit::set_channel(&scene_path, buffer, index, &choice) {
            editor.status = EditStatus::Failed(error);
            return;
        }
        let after = std::fs::read_to_string(&scene_path).ok();
        self.remember_stage_files(
            &scene_path,
            vec![StageFileEdit {
                path: scene_path.clone(),
                before,
                after,
            }],
        );

        self.apply_stage_scene(&scene_path);
        if let Some(editor) = self.shader_edit.as_mut() {
            editor.status = EditStatus::Notice(format!("iChannel{index} · {choice}"));
        }
    }

    /// Keeps an open workbench in step with the scene that was just loaded,
    /// and closes it when the scene no longer has a shader.
    pub(crate) fn reconcile_shader_edit(&mut self) {
        let Some(editor) = self.shader_edit.as_mut() else {
            return;
        };
        if !editor.reconcile(self.stage.scene()) {
            self.shader_edit = None;
        }
    }

    fn apply_shader_edit(&mut self) {
        let Some(editor) = self.shader_edit.as_mut() else {
            return;
        };
        editor.sync();
        let Some(draft) = editor.active() else { return };

        let started = Instant::now();
        let scene = self.stage.scene();
        if let Err(error) = editor.compile_active(scene) {
            editor.status = EditStatus::Failed(error);
            return;
        }

        let path = draft.path.clone();
        let text = draft.text.clone();
        let before = std::fs::read_to_string(&path).ok();
        // Refuse to overwrite an external change since the draft was read.
        // A missing file with an empty saved text is the one exception: the
        // Image tab uses Apply to create a file that was never there.
        let missing_new = !path.exists() && draft.saved.is_empty();
        if !missing_new && before.as_deref() != Some(draft.saved.as_str()) {
            editor.status = EditStatus::Failed("文件已在外部修改，先按「还原」再应用".into());
            return;
        }
        if let Err(error) = write_shader_file(&path, &text) {
            editor.status = EditStatus::Failed(format!("{}: {error}", path.display()));
            return;
        }
        let after = std::fs::read_to_string(&path).ok();

        let millis = started.elapsed().as_millis();
        editor.mark_saved();
        editor.status = EditStatus::Applied { millis };

        let scene = self.stage_scene.clone();
        if let Some(scene) = scene {
            self.remember_stage_files(
                &scene,
                vec![StageFileEdit {
                    path,
                    before,
                    after,
                }],
            );
            self.apply_stage_scene(&scene);
        }
    }
}

/// Scrolls the code view the smallest amount that brings the cursor back
/// into view, with one line of margin.
/// What one `iChannel` of a pass is bound to. Mirrors the runtime: a pass
/// with no `channels` list has the cover on channel 0.
pub(crate) fn channel_source(channels: &[ShaderChannel], index: usize) -> ChannelSource {
    if channels.is_empty() {
        return if index == 0 {
            ChannelSource::Cover
        } else {
            ChannelSource::Undeclared
        };
    }

    let Some(channel) = channels.get(index) else {
        return ChannelSource::Undeclared;
    };
    if let Some(path) = &channel.source {
        return ChannelSource::File(path.clone());
    }

    match channel.builtin {
        Some(ChannelBuiltin::Cover) => ChannelSource::Cover,
        Some(ChannelBuiltin::Noise) => ChannelSource::Noise,
        Some(ChannelBuiltin::BufferA) => ChannelSource::Buffer(0),
        Some(ChannelBuiltin::BufferB) => ChannelSource::Buffer(1),
        Some(ChannelBuiltin::BufferC) => ChannelSource::Buffer(2),
        Some(ChannelBuiltin::BufferD) => ChannelSource::Buffer(3),
        None => ChannelSource::Undeclared,
    }
}

/// The sources the picker offers: the cover, noise, and the buffers the scene
/// defines. A buffer that is not defined cannot be sampled, so it is left out.
pub(crate) fn channel_options(scene: &Scene) -> Vec<ChannelSource> {
    let mut options = vec![
        ChannelSource::Undeclared,
        ChannelSource::Cover,
        ChannelSource::Noise,
    ];
    if let Background::Shader { buffers, .. } = &scene.background {
        options.extend(
            buffers
                .iter()
                .iter()
                .enumerate()
                .filter(|(_, buffer)| buffer.is_some())
                .map(|(slot, _)| ChannelSource::Buffer(slot)),
        );
    }
    options
}

impl std::fmt::Display for ChannelSource {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Undeclared => write!(formatter, "未绑定"),
            Self::Cover => write!(formatter, "封面"),
            Self::Noise => write!(formatter, "噪声"),
            Self::Buffer(slot) => write!(formatter, "Buffer {}", ["A", "B", "C", "D"][*slot]),
            Self::File(path) => write!(formatter, "文件 {}", file_label(Path::new(path))),
        }
    }
}

fn scene_has_common(scene: &Scene) -> bool {
    matches!(
        &scene.background,
        Background::Shader {
            common: Some(_),
            ..
        }
    )
}

fn remove_pass_from_scene(scene_path: &Path, pass: ShaderPass) -> Result<(), String> {
    match pass {
        ShaderPass::Buffer(slot) => scene_edit::remove_buffer(scene_path, slot),
        ShaderPass::Common => scene_edit::remove_common(scene_path),
        ShaderPass::Image => Err("Image 不能删除".into()),
    }
}

fn file_label(path: &Path) -> String {
    path.file_name().map_or_else(
        || path.display().to_string(),
        |name| name.to_string_lossy().into_owned(),
    )
}

fn scroll_to_cursor(editor: &ShaderEditor, line_height: f32) -> iced::Task<Message> {
    match scroll_target(
        editor.cursor.0,
        editor.scroll_y,
        editor.viewport_height,
        line_height,
    ) {
        Some(offset) => scroll_to(offset),
        None => iced::Task::none(),
    }
}

/// The offset that brings the cursor back into view, with one line of margin,
/// or `None` when it is already visible.
fn scroll_target(
    cursor_line: usize,
    scroll_y: f32,
    viewport_height: f32,
    line_height: f32,
) -> Option<f32> {
    if viewport_height <= 0.0 {
        return None;
    }

    let line = cursor_line.saturating_sub(1) as f32;
    let top = CODE_PADDING + line * line_height;
    let bottom = top + line_height;
    let view_bottom = scroll_y + viewport_height;

    let target = if top < scroll_y {
        top - line_height
    } else if bottom > view_bottom {
        bottom - viewport_height + line_height
    } else {
        return None;
    };

    Some(target.max(0.0))
}

fn scroll_to(offset: f32) -> iced::Task<Message> {
    iced::widget::operation::scroll_to(
        iced::widget::Id::new(EDITOR_SCROLL_ID),
        iced::widget::scrollable::AbsoluteOffset {
            x: None,
            y: Some(offset),
        },
    )
}

#[cfg(test)]
mod tests {

    #[test]
    fn a_pass_file_is_written_into_a_folder_that_does_not_exist_yet() {
        let directory = std::env::temp_dir().join(format!("v1vid-write-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        let file = directory
            .join("shaders")
            .join("new-scene")
            .join("image.glsl");

        write_shader_file(&file, "void mainImage(out vec4 o, vec2 f) {}\n").unwrap();

        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            "void mainImage(out vec4 o, vec2 f) {}\n"
        );
        std::fs::remove_dir_all(&directory).unwrap();
    }

    use super::*;
    use crate::stage::scene::{ShaderBuffer, ShaderBuffers};

    fn temp_scene_dir(name: &str) -> PathBuf {
        let directory =
            std::env::temp_dir().join(format!("v1vid-edit-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).unwrap();
        directory
    }

    fn scene_with(image: &Path, buffers: ShaderBuffers) -> Scene {
        Scene {
            background: Background::Shader {
                source: image.to_string_lossy().into_owned(),
                channels: Vec::new(),
                buffers,
                common: None,
            },
            ..Scene::default()
        }
    }

    #[test]
    fn the_view_follows_the_cursor_only_when_needed() {
        let line = 20.0;
        // 200px visible starting at 110: lines whose top is 110..310.
        assert_eq!(scroll_target(8, 110.0, 200.0, line), None);
        // Above the viewport: one line of margin.
        assert_eq!(scroll_target(4, 110.0, 200.0, line), Some(50.0));
        // Below it.
        assert_eq!(scroll_target(20, 110.0, 200.0, line), Some(230.0));
        // Never negative at the top.
        assert_eq!(scroll_target(1, 50.0, 200.0, line), Some(0.0));
        // Before the widget has reported a viewport there is nothing to do.
        assert_eq!(scroll_target(1, 0.0, 0.0, line), None);
    }

    #[test]
    fn the_channel_strip_follows_the_selected_pass() {
        use crate::stage::scene::{ChannelBuiltin, ShaderChannel, ShaderPass as ScenePass};

        let channel = |builtin| ShaderChannel {
            builtin: Some(builtin),
            ..Default::default()
        };
        let scene = Scene {
            background: Background::Shader {
                source: "shaders/image.glsl".into(),
                channels: vec![channel(ChannelBuiltin::Noise)],
                buffers: ShaderBuffers {
                    a: Some(ShaderBuffer::Pass(ScenePass {
                        source: "shaders/a.glsl".into(),
                        channels: vec![channel(ChannelBuiltin::BufferA)],
                        depth: 1,
                    })),
                    ..Default::default()
                },
                common: None,
            },
            ..Scene::default()
        };

        assert_eq!(pass_channels(&scene, ShaderPass::Image).len(), 1);
        assert_eq!(pass_channels(&scene, ShaderPass::Buffer(0)).len(), 1);
        // Buffer B is not defined, so it declares nothing.
        assert!(pass_channels(&scene, ShaderPass::Buffer(1)).is_empty());
    }

    #[test]
    fn the_tabs_are_the_passes_the_scene_defines() {
        let directory = temp_scene_dir("tabs");
        let image = directory.join("image.glsl");
        let buffer_a = directory.join("a.glsl");
        let buffer_c = directory.join("c.glsl");
        for path in [&image, &buffer_a, &buffer_c] {
            std::fs::write(
                path,
                "void mainImage(out vec4 o, vec2 F) { o = vec4(1.0); }\n",
            )
            .unwrap();
        }

        let scene = scene_with(
            &image,
            ShaderBuffers {
                a: Some(ShaderBuffer::Source(
                    buffer_a.to_string_lossy().into_owned(),
                )),
                c: Some(ShaderBuffer::Source(
                    buffer_c.to_string_lossy().into_owned(),
                )),
                ..Default::default()
            },
        );

        let editor = ShaderEditor::new(&scene).expect("the scene has shader background");
        let passes: Vec<ShaderPass> = editor.drafts().iter().map(|draft| draft.pass).collect();
        assert_eq!(
            passes,
            [
                ShaderPass::Buffer(0),
                ShaderPass::Buffer(2),
                ShaderPass::Image,
            ]
        );
        assert_eq!(ShaderPass::Buffer(2).label(), "Buffer C");

        std::fs::remove_dir_all(&directory).unwrap();
    }

    #[test]
    fn a_reload_drops_a_removed_pass_and_keeps_the_others() {
        let directory = temp_scene_dir("remove-pass");
        let image = directory.join("image.glsl");
        let buffer_a = directory.join("a.glsl");
        let buffer_c = directory.join("c.glsl");
        for path in [&image, &buffer_a, &buffer_c] {
            std::fs::write(
                path,
                "void mainImage(out vec4 o, vec2 F) { o = vec4(1.0); }\n",
            )
            .unwrap();
        }
        let scene = scene_with(
            &image,
            ShaderBuffers {
                a: Some(ShaderBuffer::Source(
                    buffer_a.to_string_lossy().into_owned(),
                )),
                c: Some(ShaderBuffer::Source(
                    buffer_c.to_string_lossy().into_owned(),
                )),
                ..Default::default()
            },
        );

        let mut editor = ShaderEditor::new(&scene).expect("the scene has shader background");
        editor.select(ShaderPass::Buffer(0));

        let mut without_a = scene.clone();
        if let Background::Shader { buffers, .. } = &mut without_a.background {
            buffers.a = None;
        }
        assert!(editor.reconcile(&without_a));

        // The removed tab was active, so the image takes over; C keeps its tab.
        assert_eq!(editor.pass, ShaderPass::Image);
        let passes: Vec<ShaderPass> = editor.drafts().iter().map(|draft| draft.pass).collect();
        assert_eq!(passes, [ShaderPass::Buffer(2), ShaderPass::Image]);

        std::fs::remove_dir_all(&directory).unwrap();
    }

    #[test]
    fn unsaved_edits_survive_a_reload() {
        let directory = temp_scene_dir("reload-edits");
        let image = directory.join("image.glsl");
        std::fs::write(
            &image,
            "void mainImage(out vec4 o, vec2 F) { o = vec4(1.0); }\n",
        )
        .unwrap();
        let scene = scene_with(&image, ShaderBuffers::default());

        let mut editor = ShaderEditor::new(&scene).expect("the scene has shader background");
        editor.content = text_editor::Content::with_text("// unsaved\n");
        assert!(editor.reconcile(&scene));

        let draft = editor.active().expect("the image tab is active");
        assert_eq!(draft.text, "// unsaved\n");
        assert!(draft.dirty());

        let mut no_shader = scene.clone();
        no_shader.background = Background::Frost { dim: 0.45 };
        assert!(!editor.reconcile(&no_shader));

        std::fs::remove_dir_all(&directory).unwrap();
    }

    #[test]
    fn the_picker_shows_the_declared_source() {
        let channels = vec![
            ShaderChannel::default(),
            ShaderChannel {
                builtin: Some(ChannelBuiltin::Noise),
                ..Default::default()
            },
        ];

        assert_eq!(channel_source(&channels, 0), ChannelSource::Undeclared);
        assert_eq!(channel_source(&channels, 1), ChannelSource::Noise);
        // An empty list still means channel 0 is the cover.
        assert_eq!(channel_source(&[], 0), ChannelSource::Cover);
        assert_eq!(channel_source(&[], 2), ChannelSource::Undeclared);
    }

    #[test]
    fn the_picker_offers_only_the_buffers_the_scene_defines() {
        let scene = scene_with(
            Path::new("image.glsl"),
            ShaderBuffers {
                b: Some(ShaderBuffer::Source("b.glsl".into())),
                ..Default::default()
            },
        );

        assert_eq!(
            channel_options(&scene),
            [
                ChannelSource::Undeclared,
                ChannelSource::Cover,
                ChannelSource::Noise,
                ChannelSource::Buffer(1),
            ]
        );
    }

    #[test]
    fn a_pass_whose_file_is_missing_has_no_tab() {
        let directory = temp_scene_dir("missing-pass");
        let image = directory.join("image.glsl");
        std::fs::write(
            &image,
            "void mainImage(out vec4 o, vec2 F) { o = vec4(1.0); }\n",
        )
        .unwrap();
        let missing = directory.join("gone.glsl");
        let scene = scene_with(
            &image,
            ShaderBuffers {
                a: Some(ShaderBuffer::Source(missing.to_string_lossy().into_owned())),
                ..Default::default()
            },
        );

        let editor = ShaderEditor::new(&scene).expect("the image pass still has a file");

        let passes: Vec<ShaderPass> = editor.drafts().iter().map(|draft| draft.pass).collect();
        assert_eq!(passes, [ShaderPass::Image]);
        std::fs::remove_dir_all(&directory).unwrap();
    }

    #[test]
    fn a_missing_image_file_keeps_its_tab_so_apply_can_create_it() {
        let directory = temp_scene_dir("missing-image");
        let image = directory.join("gone.glsl");
        let scene = scene_with(&image, ShaderBuffers::default());

        let editor = ShaderEditor::new(&scene).expect("the image tab is kept");

        let draft = editor.active().expect("the image tab");
        assert_eq!(draft.pass, ShaderPass::Image);
        assert!(draft.load_error.is_some());
        std::fs::remove_dir_all(&directory).unwrap();
    }

    #[test]
    fn deleting_a_buffer_drops_its_tab_and_its_scene_entry() {
        // The scene setters persist `stage_scene`; keep that out of ui.json.
        crate::app::prefs::test_prefs::with_temp("delete-tab", deleting_a_buffer_case);
    }

    fn deleting_a_buffer_case() {
        let directory = temp_scene_dir("delete-tab");
        let image = directory.join("image.glsl");
        let buffer = directory.join("buffer_a.glsl");
        for path in [&image, &buffer] {
            std::fs::write(
                path,
                "void mainImage(out vec4 o, vec2 F) { o = vec4(1.0); }\n",
            )
            .unwrap();
        }
        let scene_path = directory.join("scene.json");
        let scene = scene_with(
            &image,
            ShaderBuffers {
                a: Some(ShaderBuffer::Source(buffer.to_string_lossy().into_owned())),
                ..Default::default()
            },
        );
        std::fs::write(&scene_path, serde_json::to_string(&scene).unwrap()).unwrap();

        let mut app = App::default();
        app.apply_stage_scene(&scene_path);
        app.open_shader_editor();
        assert_eq!(app.shader_edit.as_ref().unwrap().drafts().len(), 2);

        app.delete_shader_pass(ShaderPass::Buffer(0));
        app.delete_shader_pass(ShaderPass::Buffer(0));

        assert_eq!(app.shader_edit.as_ref().unwrap().drafts().len(), 1);
        assert!(!buffer.exists());
        let reloaded = Scene::load(&scene_path).unwrap();
        let Background::Shader { buffers, .. } = reloaded.background else {
            panic!("the scene is a shader");
        };
        assert!(buffers.a.is_none());
        std::fs::remove_dir_all(&directory).unwrap();
    }

    #[test]
    fn switching_tabs_keeps_each_draft() {
        let directory = temp_scene_dir("switch");
        let image = directory.join("image.glsl");
        let buffer = directory.join("a.glsl");
        std::fs::write(&image, "// image\n").unwrap();
        std::fs::write(&buffer, "// buffer\n").unwrap();

        let scene = scene_with(
            &image,
            ShaderBuffers {
                a: Some(ShaderBuffer::Source(buffer.to_string_lossy().into_owned())),
                ..Default::default()
            },
        );
        let mut editor = ShaderEditor::new(&scene).unwrap();

        editor.content = text_editor::Content::with_text("// edited image\n");
        editor.sync();
        let image_draft = editor
            .drafts()
            .iter()
            .find(|draft| draft.pass == ShaderPass::Image)
            .unwrap();
        assert!(image_draft.dirty());

        editor.select(ShaderPass::Buffer(0));
        assert_eq!(editor.content.text(), "// buffer\n");

        editor.content = text_editor::Content::with_text("// edited buffer\n");
        editor.select(ShaderPass::Image);
        assert_eq!(editor.content.text(), "// edited image\n");

        editor.select(ShaderPass::Buffer(0));
        assert_eq!(editor.content.text(), "// edited buffer\n");

        std::fs::remove_dir_all(&directory).unwrap();
    }

    #[test]
    fn revert_discards_the_draft() {
        let directory = temp_scene_dir("revert");
        let image = directory.join("image.glsl");
        std::fs::write(&image, "// on disk\n").unwrap();

        let scene = scene_with(&image, ShaderBuffers::default());
        let mut editor = ShaderEditor::new(&scene).unwrap();
        editor.content = text_editor::Content::with_text("// edit\n");
        editor.sync();

        editor.revert();
        assert_eq!(editor.content.text(), "// on disk\n");
        assert!(!editor.drafts()[0].dirty());

        std::fs::remove_dir_all(&directory).unwrap();
    }
}

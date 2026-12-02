//! In-window shader workbench.
//!
//! One tab per pass of the current scene, a text editor over the GLSL file,
//! and a compile loop: compiling never writes, applying compiles, writes the
//! file and reloads the scene so the stage picks it up without a restart.
//!
//! The editor is a draft, not a second source of truth: the file on disk stays
//! authoritative, and `还原` re-reads it.

use std::path::{Path, PathBuf};
use std::time::Instant;

use iced::widget::text_editor;

use super::{App, ShaderEditMessage};
use crate::stage::scene::{Background, Scene, ShaderBuffer, ShaderChannel};
use crate::stage::shader;

/// One pass of the background shader.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShaderPass {
    Image,
    /// 0 = Buffer A.
    Buffer(usize),
}

impl ShaderPass {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Image => "Image",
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
    Compiled { millis: u128 },
    Applied { millis: u128 },
    Failed(String),
}

pub(crate) struct ShaderEditor {
    pub(crate) pass: ShaderPass,
    pub(crate) content: text_editor::Content,
    drafts: Vec<ShaderDraft>,
    pub(crate) status: EditStatus,
    /// Cursor position, 1-based for display.
    pub(crate) cursor: (usize, usize),
}

impl ShaderEditor {
    /// Builds the tabs for a scene. `None` when the scene has no shader
    /// background, which is also when the entry button is hidden.
    pub(crate) fn new(scene: &Scene) -> Option<Self> {
        let Background::Shader {
            source, buffers, ..
        } = &scene.background
        else {
            return None;
        };

        let mut drafts = vec![read_draft(ShaderPass::Image, source)];
        for (slot, buffer) in buffers.iter().iter().enumerate() {
            let Some(buffer) = buffer else { continue };
            drafts.push(read_draft(ShaderPass::Buffer(slot), buffer.source()));
        }

        let first = drafts.first()?;
        let content = text_editor::Content::with_text(&first.text);
        Some(Self {
            pass: first.pass,
            content,
            drafts,
            status: EditStatus::Idle,
            cursor: (1, 1),
        })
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
        self.cursor = (1, 1);
        self.status = EditStatus::Idle;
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
                self.cursor = (1, 1);
                self.status = EditStatus::Idle;
            }
            Err(error) => {
                self.status = EditStatus::Failed(format!("{}: {error}", path.display()));
            }
        }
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
        ShaderPass::Buffer(slot) => match buffers.iter()[slot] {
            Some(ShaderBuffer::Pass(pass)) => &pass.channels,
            _ => &[],
        },
    }
}

fn read_draft(pass: ShaderPass, source: &str) -> ShaderDraft {
    let path = Scene::resolve_path(Path::new(source));
    let (text, load_error) = match std::fs::read_to_string(&path) {
        Ok(text) => (text, None),
        Err(error) => (String::new(), Some(error.to_string())),
    };

    ShaderDraft {
        pass,
        path,
        saved: text.clone(),
        text,
        load_error,
    }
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

    pub(super) fn update_shader_edit(&mut self, message: ShaderEditMessage) {
        match message {
            ShaderEditMessage::Open => {
                self.open_shader_editor();
                return;
            }
            ShaderEditMessage::Close => {
                self.shader_edit = None;
                return;
            }
            ShaderEditMessage::Apply => {
                self.apply_shader_edit();
                return;
            }
            ShaderEditMessage::SetScale(scale) => {
                self.shader_scale = scale.clamp(crate::app::prefs::MIN_SHADER_SCALE, 1.0);
                crate::app::prefs::save_shader_scale(self.shader_scale);
                return;
            }
            _ => {}
        }

        let Some(editor) = self.shader_edit.as_mut() else {
            return;
        };

        match message {
            ShaderEditMessage::Action(action) => {
                let edited = action.is_edit();
                editor.content.perform(action);
                let cursor = editor.content.cursor();
                editor.cursor = (cursor.position.line + 1, cursor.position.column + 1);
                if edited {
                    editor.sync();
                    // The previous result described other text.
                    editor.status = EditStatus::Idle;
                }
            }
            ShaderEditMessage::SelectPass(pass) => editor.select(pass),
            ShaderEditMessage::Compile => {
                editor.sync();
                let Some(draft) = editor.active() else { return };

                let started = Instant::now();
                editor.status = match shader::compile(&draft.text) {
                    Ok(_) => EditStatus::Compiled {
                        millis: started.elapsed().as_millis(),
                    },
                    Err(error) => EditStatus::Failed(error),
                };
            }
            ShaderEditMessage::Revert => editor.revert(),
            ShaderEditMessage::Open
            | ShaderEditMessage::Close
            | ShaderEditMessage::Apply
            | ShaderEditMessage::SetScale(_) => unreachable!(),
        }
    }

    /// Compiles the active pass first, so a broken edit is never written over
    /// a file that used to work. A successful write reloads the scene, which
    /// recompiles the whole background.
    fn apply_shader_edit(&mut self) {
        let Some(editor) = self.shader_edit.as_mut() else {
            return;
        };
        editor.sync();
        let Some(draft) = editor.active() else { return };

        let started = Instant::now();
        if let Err(error) = shader::compile(&draft.text) {
            editor.status = EditStatus::Failed(error);
            return;
        }

        let path = draft.path.clone();
        let text = draft.text.clone();
        if let Err(error) = std::fs::write(&path, text) {
            editor.status = EditStatus::Failed(format!("{}: {error}", path.display()));
            return;
        }

        let millis = started.elapsed().as_millis();
        editor.mark_saved();
        editor.status = EditStatus::Applied { millis };

        let scene = self.stage_scene.clone();
        if let Some(scene) = scene {
            self.apply_stage_scene(&scene);
        }
    }
}

#[cfg(test)]
mod tests {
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
            },
            ..Scene::default()
        }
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
                    })),
                    ..Default::default()
                },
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
                ShaderPass::Image,
                ShaderPass::Buffer(0),
                ShaderPass::Buffer(2)
            ]
        );
        assert_eq!(ShaderPass::Buffer(2).label(), "Buffer C");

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
        assert!(editor.drafts()[0].dirty());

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

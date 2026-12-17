//! Shader workbench: a centred modal with the pass list beside the code.
//!
//! It is an overlay rather than a page, so the stage keeps running behind it
//! and closing it returns straight to the render. The editor sizes itself to
//! its content inside one scrollable together with the line-number gutter, so
//! the two cannot drift apart; the scroll offset is mirrored into the editor
//! state to keep the cursor on screen. The pane's own surface draws the fill
//! and border, because on a short file the editor box would end mid-pane.

use std::path::Path;

use iced::widget::{button, column, container, pick_list, row, scrollable, text, text_editor};
use iced::{Alignment, Color, Element, Font, Length, Padding};

use crate::app::glsl_highlight::{self, GlslHighlighter};
use crate::app::shader_edit::{
    CODE_LINE_HEIGHT, CODE_PADDING, EDITOR_SCROLL_ID, ShaderPass, pass_channels,
};
use crate::app::{App, Message, ShaderEditMessage, StageMessage};
use crate::typography;

impl App {
    /// The shader workbench: a centred modal with the pass list beside the
    /// code, the same shape as the scene editor.
    ///
    /// It used to be a 720 px panel pinned to the right edge. The toolbar, the
    /// three render-setting rows and the channel strip sat above and below the
    /// code, so the part being edited got whatever height was left over.
    pub(crate) fn shader_editor_overlay(&self) -> Option<Element<'_, Message>> {
        let editor = self.shader_edit.as_ref()?;
        let accent = self.accent();
        let (base, alpha) = self.panel_fill();

        Some(
            container(
                row![
                    self.shader_editor_passes(editor),
                    container(text(""))
                        .width(Length::Fixed(1.0))
                        .height(Length::Fill)
                        .style(move |_theme| container::Style {
                            background: Some(iced::Background::Color(Color { a: 0.22, ..accent })),
                            ..container::Style::default()
                        }),
                    self.shader_editor_body(editor),
                ]
                .height(Length::Fill)
                .spacing(0),
            )
            .width(Length::Fill)
            .height(Length::Fill)
            .max_width(self.px(1040.0))
            .max_height(self.px(760.0))
            .style(crate::glass::glass_panel(base, accent, 12.0, alpha))
            .into(),
        )
    }

    /// Pass list, in its own column. `+` adds the first undefined pass; every
    /// pass but Image carries the same two-press delete as the toolbar button.
    fn shader_editor_passes<'a>(
        &'a self,
        editor: &'a crate::app::ShaderEditor,
    ) -> Element<'a, Message> {
        let accent = self.accent();
        let muted = self.muted();
        let danger = Color::from_rgb(0.95, 0.55, 0.45);

        let mut passes: Vec<Element<'_, Message>> = Vec::new();
        for draft in editor.drafts() {
            let selected = editor.pass == draft.pass;
            let mark = if draft.dirty() { " *" } else { "" };
            // The role is fixed (Image, Buffer A…); the file is what tells two
            // scenes and two custom names apart, so it gets its own line.
            let select = button(
                column![
                    text(format!("{}{mark}", draft.pass.label()))
                        .font(typography::ui_font())
                        .size(self.px(typography::LABEL)),
                    text(self.draft_file_label(&draft.path))
                        .font(typography::ui_font())
                        .size(self.px(typography::CAPTION))
                        .color(muted)
                        .wrapping(iced::widget::text::Wrapping::None),
                ]
                .spacing(1),
            )
            .on_press(Message::ShaderEdit(ShaderEditMessage::SelectPass(
                draft.pass,
            )))
            .width(Length::Fill)
            .padding([6, 8])
            .style(crate::glass::glass_selected(accent, muted, 6.0, selected));

            if draft.pass == ShaderPass::Image {
                passes.push(select.into());
                continue;
            }

            let armed = editor.armed_delete == Some(draft.pass);
            let (glyph, glyph_color) = if armed {
                ("确认", danger)
            } else {
                ("×", muted)
            };
            let close = button(
                text(glyph)
                    .font(typography::ui_font())
                    .size(self.px(typography::CAPTION)),
            )
            .on_press(Message::ShaderEdit(ShaderEditMessage::DeletePass(
                draft.pass,
            )))
            .padding([6, 4])
            .style(crate::glass::glass(accent, glyph_color, 6.0));
            passes.push(
                row![select, close]
                    .spacing(2)
                    .align_y(Alignment::Center)
                    .into(),
            );
        }

        let scene_name = self.stage_scene.as_ref().map_or_else(
            || "内置场景".to_string(),
            |path| {
                path.file_name().map_or_else(
                    || path.display().to_string(),
                    |name| name.to_string_lossy().into_owned(),
                )
            },
        );

        container(
            column![
                text("着色器")
                    .font(typography::ui_font())
                    .size(self.px(typography::TITLE))
                    .color(accent),
                text(scene_name)
                    .font(typography::ui_font())
                    .size(self.px(typography::CAPTION))
                    .color(muted),
                scrollable(column(passes).spacing(4)).height(Length::Fill),
                button(
                    text("＋ 新增 pass")
                        .font(typography::ui_font())
                        .size(self.px(typography::CAPTION)),
                )
                .on_press(Message::ShaderEdit(ShaderEditMessage::AddPass))
                .width(Length::Fill)
                .padding([5, 8])
                .style(crate::glass::glass(accent, self.text_color(), 6.0)),
            ]
            .spacing(8)
            .height(Length::Fill),
        )
        .width(Length::Fixed(self.px(184.0)))
        .height(Length::Fill)
        .padding(Padding {
            top: 14.0,
            right: 8.0,
            bottom: 14.0,
            left: 12.0,
        })
        .into()
    }

    /// The open pass: header, actions, code, and what feeds it.
    fn shader_editor_body<'a>(
        &'a self,
        editor: &'a crate::app::ShaderEditor,
    ) -> Element<'a, Message> {
        let accent = self.accent();
        let muted = self.muted();
        let text_color = self.text_color();
        let danger = Color::from_rgb(0.95, 0.55, 0.45);

        let path = editor
            .active()
            .map(|draft| self.draft_path_label(&draft.path))
            .unwrap_or_default();
        let dirty = editor.active().is_some_and(|draft| draft.dirty());

        let header = row![
            text(editor.pass.label())
                .font(typography::ui_font())
                .size(self.px(typography::TITLE))
                .color(accent),
            text(if dirty { "未应用" } else { "" })
                .font(typography::ui_font())
                .size(self.px(typography::CAPTION))
                .color(muted),
            text(path)
                .font(typography::ui_font())
                .size(self.px(typography::CAPTION))
                .color(muted)
                .width(Length::Fill)
                .wrapping(iced::widget::text::Wrapping::None),
            button(
                text("×")
                    .font(typography::ui_font())
                    .size(self.px(typography::LABEL))
            )
            .on_press(Message::ShaderEdit(ShaderEditMessage::Close))
            .padding([2, 9])
            .style(crate::glass::glass(accent, muted, 6.0)),
        ]
        .spacing(8)
        .align_y(Alignment::Center);

        let compile = button(
            text("编译")
                .font(typography::ui_font())
                .size(self.px(typography::LABEL)),
        )
        .on_press(Message::ShaderEdit(ShaderEditMessage::Compile))
        .padding([5, 12])
        .style(crate::glass::glass(accent, text_color, 6.0));
        let apply = button(
            text("应用")
                .font(typography::ui_font())
                .size(self.px(typography::LABEL)),
        )
        .on_press(Message::ShaderEdit(ShaderEditMessage::Apply))
        .padding([5, 12])
        .style(crate::glass::glass(accent, text_color, 6.0));
        let revert = button(
            text("还原")
                .font(typography::ui_font())
                .size(self.px(typography::LABEL)),
        )
        .on_press(Message::ShaderEdit(ShaderEditMessage::Revert))
        .padding([5, 12])
        .style(crate::glass::glass(accent, muted, 6.0));

        let (status, status_color) = status_line(editor, accent);
        let undo_enabled = !self.stage_undo.is_empty();
        let redo_enabled = !self.stage_redo.is_empty();
        let undo = button(
            text("撤销")
                .font(typography::ui_font())
                .size(self.px(typography::LABEL)),
        )
        .padding([5, 8])
        .style(crate::glass::glass(
            accent,
            if undo_enabled { text_color } else { muted },
            6.0,
        ));
        let undo = if undo_enabled {
            undo.on_press(Message::Stage(StageMessage::Undo))
        } else {
            undo
        };
        let redo = button(
            text("重做")
                .font(typography::ui_font())
                .size(self.px(typography::LABEL)),
        )
        .padding([5, 8])
        .style(crate::glass::glass(
            accent,
            if redo_enabled { text_color } else { muted },
            6.0,
        ));
        let redo = if redo_enabled {
            redo.on_press(Message::Stage(StageMessage::Redo))
        } else {
            redo
        };

        let mut actions: Vec<Element<'_, Message>> = vec![
            undo.into(),
            redo.into(),
            compile.into(),
            apply.into(),
            revert.into(),
        ];
        if editor.pass != ShaderPass::Image {
            let (label, style_color) = if editor.armed_delete == Some(editor.pass) {
                ("再点一次删除", danger)
            } else {
                ("删除 pass", muted)
            };
            actions.push(
                button(
                    text(label)
                        .font(typography::ui_font())
                        .size(self.px(typography::LABEL)),
                )
                .on_press(Message::ShaderEdit(ShaderEditMessage::DeletePass(
                    editor.pass,
                )))
                .padding([5, 12])
                .style(crate::glass::glass(accent, style_color, 6.0))
                .into(),
            );
        }
        actions.push(
            text(status)
                .font(typography::ui_font())
                .size(self.px(typography::CAPTION))
                .color(status_color)
                .width(Length::Fill)
                .into(),
        );

        let mut rows: Vec<Element<'_, Message>> = vec![header.into()];
        rows.push(row(actions).spacing(6).align_y(Alignment::Center).into());

        if let crate::app::shader_edit::EditStatus::Failed(error) = &editor.status {
            rows.push(
                text(error.as_str())
                    .font(typography::ui_font())
                    .size(self.px(typography::CAPTION))
                    .color(danger)
                    .into(),
            );
        } else if let Some(error) = editor.active().and_then(|draft| draft.load_error.as_ref()) {
            // The file could not be read when the pass was opened; compiling an
            // empty buffer would only report a missing mainImage.
            rows.push(
                text(error.as_str())
                    .font(typography::ui_font())
                    .size(self.px(typography::CAPTION))
                    .color(danger)
                    .into(),
            );
        }

        // The editor sizes itself to its content and both it and the gutter
        // live in one scrollable, so the numbers cannot drift out of sync the
        // way a separately scrolled gutter would.
        let digits = editor.line_number_digits();
        let numbers = editor.line_numbers();
        let line_height = iced::widget::text::LineHeight::Relative(CODE_LINE_HEIGHT);

        let gutter = container(
            text(numbers)
                .font(Font::MONOSPACE)
                .size(self.px(typography::BODY))
                .line_height(line_height)
                .color(Color { a: 0.45, ..muted })
                .align_x(iced::widget::text::Alignment::Right)
                .wrapping(iced::widget::text::Wrapping::None)
                .width(Length::Fill),
        )
        .width(Length::Fixed(self.px(12.0 + 7.8 * digits as f32)))
        .padding(Padding {
            top: CODE_PADDING,
            bottom: CODE_PADDING,
            left: 4.0,
            right: 6.0,
        });

        let code = text_editor(&editor.content)
            .highlight_with::<GlslHighlighter>((), glsl_highlight::format)
            .on_action(|action| Message::ShaderEdit(ShaderEditMessage::Action(action)))
            .font(Font::MONOSPACE)
            .size(self.px(typography::BODY))
            .line_height(line_height)
            .padding(CODE_PADDING)
            // The surface below draws the fill and the border for the whole
            // pane: the editor itself only spans its last line, so on a short
            // file its own box would end halfway up the window.
            .style(move |_theme, _status| text_editor::Style {
                background: iced::Background::Color(Color::TRANSPARENT),
                border: iced::Border {
                    radius: 6.0.into(),
                    ..iced::Border::default()
                },
                placeholder: muted,
                value: text_color,
                selection: Color { a: 0.35, ..accent },
            });

        rows.push(
            container(
                scrollable(row![gutter, code].spacing(6).align_y(Alignment::Start))
                    .id(iced::widget::Id::new(EDITOR_SCROLL_ID))
                    .on_scroll(|viewport| {
                        let offset = viewport.absolute_offset();
                        Message::ShaderEdit(ShaderEditMessage::Scrolled(
                            offset.y,
                            viewport.bounds().height,
                        ))
                    })
                    .height(Length::Fill),
            )
            .width(Length::Fill)
            .height(Length::Fill)
            .style(move |_theme| container::Style {
                background: Some(iced::Background::Color(Color::from_rgba(
                    0.0, 0.0, 0.0, 0.35,
                ))),
                border: iced::Border {
                    radius: 6.0.into(),
                    width: 1.0,
                    color: Color { a: 0.35, ..accent },
                },
                ..container::Style::default()
            })
            .into(),
        );

        let characters = editor.character_count();
        rows.push(
            row![
                text(format!("光标 {}:{}", editor.cursor.0, editor.cursor.1))
                    .font(typography::ui_font())
                    .size(self.px(typography::CAPTION))
                    .color(muted),
                text(format!("{characters} 字符"))
                    .font(typography::ui_font())
                    .size(self.px(typography::CAPTION))
                    .color(muted),
                text("滚轮滚动；编译只检查，应用才写回文件")
                    .font(typography::ui_font())
                    .size(self.px(typography::CAPTION))
                    .color(muted)
                    .width(Length::Fill)
                    .wrapping(iced::widget::text::Wrapping::None),
            ]
            .spacing(12)
            .align_y(Alignment::Center)
            .into(),
        );

        // The render settings fit on one row now that the pane is wide, where
        // three stacked rows used to eat the code area.
        let mut scale_buttons: Vec<Element<'_, Message>> = Vec::new();
        for (value, label) in [(0.25, "25%"), (0.5, "50%"), (0.75, "75%"), (1.0, "100%")] {
            let selected = (self.shader_scale - value).abs() < 0.01;
            scale_buttons.push(
                button(
                    text(label)
                        .font(typography::ui_font())
                        .size(self.px(typography::CAPTION)),
                )
                .on_press(Message::ShaderEdit(ShaderEditMessage::SetScale(value)))
                .padding([3, 8])
                .style(crate::glass::glass_selected(accent, muted, 5.0, selected))
                .into(),
            );
        }
        let mut image_buttons: Vec<Element<'_, Message>> = Vec::new();
        for (value, label) in [(0.25, "25%"), (0.5, "50%"), (0.75, "75%"), (1.0, "100%")] {
            let selected = (self.image_scale - value).abs() < 0.01;
            image_buttons.push(
                button(
                    text(label)
                        .font(typography::ui_font())
                        .size(self.px(typography::CAPTION)),
                )
                .on_press(Message::ShaderEdit(ShaderEditMessage::SetImageScale(value)))
                .padding([3, 8])
                .style(crate::glass::glass_selected(accent, muted, 5.0, selected))
                .into(),
            );
        }
        let auto_label = if self.auto_scale {
            format!("开 · {:.0}%", self.stage_auto_scale * 100.0)
        } else {
            "关".to_string()
        };
        // Three groups on one row in a wide window. Below that they reflow:
        // squeezing them into one row pushed the DRS button into three lines
        // and out of the pane, which is what the old fixed row did at 760 px.
        let scale_group = row![
            text("缓冲")
                .font(typography::ui_font())
                .size(self.px(typography::CAPTION))
                .color(muted),
            row(scale_buttons).spacing(3),
        ]
        .spacing(6)
        .align_y(Alignment::Center);
        let image_group = row![
            text("Image 比例")
                .font(typography::ui_font())
                .size(self.px(typography::CAPTION))
                .color(muted),
            row(image_buttons).spacing(3),
        ]
        .spacing(6)
        .align_y(Alignment::Center);
        let drs_group = row![
            text("自动 DRS")
                .font(typography::ui_font())
                .size(self.px(typography::CAPTION))
                .color(muted),
            button(
                text(auto_label)
                    .font(typography::ui_font())
                    .size(self.px(typography::CAPTION)),
            )
            .on_press(Message::ShaderEdit(ShaderEditMessage::ToggleAutoScale))
            .padding([3, 8])
            .style(crate::glass::glass_selected(
                accent,
                muted,
                5.0,
                self.auto_scale,
            )),
            text("A–D 的比例，只降不超")
                .font(typography::ui_font())
                .size(self.px(typography::CAPTION))
                .color(muted)
                .width(Length::Fill),
        ]
        .spacing(6)
        .align_y(Alignment::Center);

        let settings: Element<'_, Message> = if self.window_width >= 1000.0 {
            row![scale_group, image_group, drs_group]
                .spacing(10)
                .align_y(Alignment::Center)
                .into()
        } else {
            column![
                row![scale_group, image_group]
                    .spacing(10)
                    .align_y(Alignment::Center),
                drs_group,
            ]
            .spacing(6)
            .into()
        };
        rows.push(settings);

        // Each iChannel is a picker over what the scene can bind. A choice is
        // written to the scene file and the scene reloads, so the stage shows
        // it straight away.
        let declared = pass_channels(self.stage.scene(), editor.pass);
        let options = crate::app::shader_edit::channel_options(self.stage.scene());
        let mut channel_boxes: Vec<Element<'_, Message>> = Vec::new();
        for index in 0..4 {
            let selected = crate::app::shader_edit::channel_source(declared, index);
            channel_boxes.push(
                container(
                    column![
                        text(format!("iChannel{index}"))
                            .font(typography::ui_font())
                            .size(self.px(typography::CAPTION))
                            .color(accent),
                        pick_list(options.clone(), Some(selected), move |choice| {
                            Message::ShaderEdit(ShaderEditMessage::Channel { index, choice })
                        })
                        .font(typography::ui_font())
                        .text_size(self.px(typography::CAPTION))
                        .padding(4)
                        .width(Length::Fill),
                    ]
                    .spacing(4),
                )
                .width(Length::FillPortion(1))
                .padding(6)
                .style(crate::glass::glass_panel(
                    self.background(),
                    accent,
                    6.0,
                    0.30,
                ))
                .into(),
            );
        }
        // Common has no iChannel of its own; its strip would bind the image.
        if editor.pass != ShaderPass::Common {
            rows.push(row(channel_boxes).spacing(6).into());
        }

        column(rows)
            .height(Length::Fill)
            .spacing(8)
            .padding(Padding {
                top: 14.0,
                right: 16.0,
                bottom: 14.0,
                left: 16.0,
            })
            .into()
    }
}

impl App {
    /// The file name of a pass, plus its folder when the pass lives outside
    /// the scene's own `shaders/<scene>/`. The sidebar is too narrow for a
    /// full path, and the scene workbench already names the scene above.
    fn draft_file_label(&self, path: &Path) -> String {
        let file = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.display().to_string());
        let workspace = self
            .stage_scene
            .as_ref()
            .and_then(|scene| scene.file_stem())
            .map(|stem| v1vid_core::paths::data_dir().join("shaders").join(stem));
        let label = if workspace.as_deref() == path.parent() {
            file
        } else {
            match path
                .parent()
                .and_then(|parent| parent.file_name())
                .map(|name| name.to_string_lossy().into_owned())
            {
                Some(parent) => format!("{parent}/{file}"),
                None => file,
            }
        };
        // The list column is about 130 px wide next to the delete button, and a
        // wrapped label turns one row into three. Fold the folder instead and
        // keep the line single: the file name is what the row is for.
        let budget = (19.0 / self.text_scale.factor().max(0.1)).floor() as usize;
        elide_middle(&label, budget.max(8))
    }

    /// The header path: relative to the data directory when it is inside it,
    /// folded in the middle to the width the header has room for. Paths read
    /// left to right, so clipping the tail would drop the file name.
    fn draft_path_label(&self, path: &Path) -> String {
        let shown = relative_to_data_dir(path, &v1vid_core::paths::data_dir());
        // Rough glyph width for the caption font, and the row's fixed parts:
        // the sidebar, the pass name in front and the close button. Over-
        // estimating the glyphs only folds a path a little early.
        let room = self.px(typography::CAPTION).max(1.0);
        let available = (self.window_width - 184.0 - 110.0).max(160.0);
        let budget = (available / (room * 0.68)).floor().max(24.0) as usize;
        elide_middle(&shown, budget)
    }
}

/// `path` without the data directory prefix, so the header does not spend its
/// width on `/home/<user>/.local/share/v1vid/` on every pass.
fn relative_to_data_dir(path: &Path, data_dir: &Path) -> String {
    path.strip_prefix(data_dir)
        .unwrap_or(path)
        .display()
        .to_string()
}

/// Folds a path down to `width` characters, keeping the file name whole:
/// `shaders/aurora…main.glsl`. Gluing an ellipsis into the name itself would
/// drop the end of the one part that says which file this is, so only the
/// folder in front of it is cut.
fn elide_middle(text: &str, width: usize) -> String {
    if width <= 1 {
        return "…".to_owned();
    }
    if text.chars().count() <= width {
        return text.to_owned();
    }
    let file = text.rsplit('/').next().unwrap_or(text);
    let file_len = file.chars().count();
    if file_len + 1 >= width {
        // Even the name alone does not fit; keep its end, where the extension
        // and the distinguishing part usually are.
        let keep = width - 1;
        let start = text
            .char_indices()
            .rev()
            .nth(keep - 1)
            .map_or(0, |(index, _)| index);
        return format!("…{}", &text[start..]);
    }
    let head_len = width - file_len - 1;
    let head_end = text
        .char_indices()
        .nth(head_len)
        .map_or(text.len(), |(index, _)| index);
    format!("{}…{file}", &text[..head_end])
}

fn status_line(editor: &crate::app::ShaderEditor, accent: Color) -> (String, Color) {
    use crate::app::shader_edit::EditStatus;

    match &editor.status {
        EditStatus::Idle => ("未编译".to_string(), Color { a: 0.65, ..accent }),
        EditStatus::Compiled { millis } => (format!("编译通过 · {millis} ms"), accent),
        EditStatus::Applied { millis } => (format!("已应用 · {millis} ms"), accent),
        EditStatus::Failed(_) => ("编译失败".to_string(), Color::from_rgb(0.95, 0.55, 0.45)),
        EditStatus::Notice(message) => (message.clone(), accent),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stage::StageState;
    use crate::stage::scene::{Background, Scene, ShaderBuffer, ShaderBuffers};

    /// Two passes on disk, so the sidebar has something to list and the editor
    /// is not empty.
    /// `tag` keeps parallel tests off each other's directory.
    fn workbench_app(tag: &str) -> (App, std::path::PathBuf) {
        let dir =
            std::env::temp_dir().join(format!("v1vid-workbench-{tag}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let image = dir.join("image.glsl");
        std::fs::write(
            &image,
            "// 主画面\nvoid mainImage(out vec4 o, vec2 f) {\n    vec2 uv = f / iResolution.xy;\n    o = vec4(uv, 0.5, 1.0);\n}\n",
        )
        .unwrap();
        let buffer = dir.join("buffer_a.glsl");
        std::fs::write(
            &buffer,
            "/* 反馈 */\nvoid mainImage(out vec4 o, vec2 f) {\n    o = texture(iChannel0, f / iResolution.xy) * 0.98;\n}\n",
        )
        .unwrap();

        let scene = Scene {
            background: Background::Shader {
                source: image.display().to_string(),
                channels: Vec::new(),
                buffers: ShaderBuffers {
                    a: Some(ShaderBuffer::Source(buffer.display().to_string())),
                    ..Default::default()
                },
                common: None,
            },
            ..Scene::default()
        };

        let mut app = App::default();
        app.stage = StageState::with_scene(scene);
        app.shader_edit = crate::app::ShaderEditor::new(app.stage.scene());
        assert!(app.shader_edit.is_some(), "the scene has a shader pass");
        (app, dir)
    }

    #[test]
    fn a_long_path_keeps_its_file_name_when_it_is_folded() {
        let path = "shaders/aurora-night-final-v2/vendor/imported-from-elsewhere/main.glsl";

        let folded = elide_middle(path, 24);

        assert!(folded.chars().count() <= 24, "{folded}");
        assert!(folded.ends_with("main.glsl"), "{folded}");
        assert!(folded.contains('…'), "{folded}");
        assert_eq!(elide_middle("shaders/a.glsl", 24), "shaders/a.glsl");

        // The folder is what gets folded, never the name.
        assert_eq!(
            elide_middle("v1vid-workbench-123/buffer_a.glsl", 19),
            "v1vid…buffer_a.glsl"
        );
        // A name that cannot fit at all keeps its end.
        assert_eq!(elide_middle("a/very-long-file-name.glsl", 10), "…name.glsl");

        let unicode = elide_middle("场景/非常长的文件名.glsl", 10);
        assert!(unicode.chars().count() <= 10, "{unicode}");
        assert!(unicode.starts_with('…'), "{unicode}");
    }

    #[test]
    fn the_header_drops_the_data_directory_prefix() {
        let data = Path::new("/home/someone/.local/share/v1vid");

        assert_eq!(
            relative_to_data_dir(&data.join("shaders").join("demo").join("main.glsl"), data),
            "shaders/demo/main.glsl"
        );
        assert_eq!(
            relative_to_data_dir(Path::new("/opt/shared/main.glsl"), data),
            "/opt/shared/main.glsl"
        );
    }

    /// The list has to say which file a pass is, and say when it is not the
    /// scene's own: two scenes' workbenches otherwise look identical.
    #[test]
    fn a_pass_shows_its_file_name_and_flags_one_from_another_folder() {
        let data = v1vid_core::paths::data_dir();
        let app = App {
            stage_scene: Some(data.join("scenes").join("demo.json")),
            ..App::default()
        };

        assert_eq!(
            app.draft_file_label(&data.join("shaders").join("demo").join("main.glsl")),
            "main.glsl"
        );
        assert_eq!(
            app.draft_file_label(
                &data
                    .join("shaders")
                    .join("demo")
                    .join("parts")
                    .join("noise.glsl")
            ),
            "parts/noise.glsl"
        );
        assert_eq!(
            app.draft_file_label(&data.join("shaders").join("shared").join("image.glsl")),
            "shared/image.glsl"
        );
    }

    /// The workbench is a centred window like the scene editor, not the 720 px
    /// panel that used to hang off the right edge. It is also the only test
    /// that renders the editor widget with the GLSL highlighter in it.
    #[test]
    fn the_workbench_is_a_centred_pane() {
        let (app, dir) = workbench_app("pane");

        let overlay = app.shader_editor_overlay().expect("workbench");
        let element: Element<'_, Message> = container(overlay)
            .width(Length::Fill)
            .height(Length::Fill)
            .align_x(Alignment::Center)
            .align_y(Alignment::Center)
            .padding(16)
            .into();

        let mut ui = iced_test::simulator(element);
        let snapshot = ui.snapshot(&app.theme()).unwrap();
        let target = dir.join("workbench.png");
        assert!(snapshot.matches_image(&target).unwrap());
        let written = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .map(|entry| entry.path())
            .find(|path| {
                path.file_stem()
                    .and_then(|stem| stem.to_str())
                    .is_some_and(|stem| stem.starts_with("workbench"))
            })
            .expect("iced_test writes the snapshot");
        let image = image::open(written).unwrap().to_rgba8();
        let _ = std::fs::remove_dir_all(&dir);

        // `iced_test` renders at scale 2; the element carries no safe inset, so
        // one physical row is outside the pane. The pane's fill matches the
        // theme background, so its accent border is what the scan finds.
        let (width, height) = image.dimensions();
        let outside = *image.get_pixel(width / 2, 1);
        let row = height / 2;
        let differs = |x: u32| {
            let pixel = image.get_pixel(x, row);
            pixel
                .0
                .iter()
                .zip(outside.0.iter())
                .map(|(a, b)| u32::from(a.abs_diff(*b)))
                .sum::<u32>()
                > 8
        };

        let left = (0..width).find(|x| differs(*x)).expect("left border");
        let right = (0..width)
            .rev()
            .find(|x| differs(*x))
            .expect("right border");
        let pane = right - left;

        // `iced_test` renders a 1024x768 window, and the pane's maximum is
        // wider than the margins leave; the old 720 px panel failed this.
        assert!(
            pane > width * 4 / 5,
            "the pane should fill the window up to its maximum, got {left}..{right} of {width}"
        );
        let centre_offset = (left + right) as i64 / 2 - width as i64 / 2;
        assert!(
            centre_offset.abs() < width as i64 / 10,
            "the pane should be centred, off by {centre_offset}px"
        );
    }
}

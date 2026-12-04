//! Shader workbench: a centred modal with the pass list beside the code.
//!
//! It is an overlay rather than a page, so the stage keeps running behind it
//! and closing it returns straight to the render. The editor sizes itself to
//! its content inside one scrollable together with the line-number gutter, so
//! the two cannot drift apart; the scroll offset is mirrored into the editor
//! state to keep the cursor on screen. The pane's own surface draws the fill
//! and border, because on a short file the editor box would end mid-pane.

use iced::widget::{button, column, container, pick_list, row, scrollable, text, text_editor};
use iced::{Alignment, Color, Element, Font, Length, Padding};

use super::super::glsl_highlight::{self, GlslHighlighter};
use super::super::{App, Message, ShaderEditMessage, StageMessage};
use crate::app::shader_edit::{
    CODE_LINE_HEIGHT, CODE_PADDING, EDITOR_SCROLL_ID, ShaderPass, pass_channels,
};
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
            let select = button(
                text(format!("{}{mark}", draft.pass.label()))
                    .font(typography::ui_font())
                    .size(self.px(typography::LABEL)),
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
            .map(|draft| draft.path.display().to_string())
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
        let line_count = editor.content.line_count().max(1);
        let digits = line_count.to_string().len();
        let numbers = (1..=line_count)
            .map(|number| number.to_string())
            .collect::<Vec<_>>()
            .join("\n");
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

        let characters = editor.content.text().chars().count();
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
        rows.push(
            row![
                text("缓冲")
                    .font(typography::ui_font())
                    .size(self.px(typography::CAPTION))
                    .color(muted),
                row(scale_buttons).spacing(3),
                text("Image 比例")
                    .font(typography::ui_font())
                    .size(self.px(typography::CAPTION))
                    .color(muted),
                row(image_buttons).spacing(3),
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
            .align_y(Alignment::Center)
            .into(),
        );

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
    fn workbench_app() -> (App, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!("v1vid-workbench-{}", std::process::id()));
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

    /// The workbench is a centred window like the scene editor, not the 720 px
    /// panel that used to hang off the right edge. It is also the only test
    /// that renders the editor widget with the GLSL highlighter in it.
    #[test]
    fn the_workbench_is_a_centred_pane() {
        let (app, dir) = workbench_app();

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

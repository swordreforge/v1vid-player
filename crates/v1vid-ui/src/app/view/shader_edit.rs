//! Shader workbench overlay: pass tabs, a code editor and the compile loop.
//!
//! It floats over the stage instead of taking a page, so the render on the
//! left is the live result of what is being edited. The editor is sized to its
//! content inside one scrollable together with the line-number gutter, so the
//! two cannot drift apart; the scroll offset is mirrored into the editor state
//! to keep the cursor on screen.

use iced::widget::{button, column, container, pick_list, row, scrollable, text, text_editor};
use iced::{Alignment, Color, Element, Font, Length, Padding};

use super::super::glsl_highlight::{self, GlslHighlighter};
use super::super::{App, Message, ShaderEditMessage, StageMessage};
use crate::app::shader_edit::{
    CODE_LINE_HEIGHT, CODE_PADDING, EDITOR_SCROLL_ID, ShaderPass, pass_channels,
};
use crate::typography;

impl App {
    pub(crate) fn shader_editor_overlay(&self) -> Option<Element<'_, Message>> {
        let editor = self.shader_edit.as_ref()?;
        let accent = self.accent();
        let muted = self.muted();
        let text_color = self.text_color();

        let mut rows: Vec<Element<'_, Message>> = Vec::new();

        let scene_name = self.stage_scene.as_ref().map_or_else(
            || "内置场景".to_string(),
            |path| {
                path.file_name().map_or_else(
                    || path.display().to_string(),
                    |name| name.to_string_lossy().into_owned(),
                )
            },
        );
        rows.push(
            row![
                text("着色器")
                    .font(typography::ui_font())
                    .size(self.px(typography::HEADING))
                    .color(accent),
                text(scene_name)
                    .font(typography::ui_font())
                    .size(self.px(typography::CAPTION))
                    .color(muted)
                    .width(Length::Fill),
                button(
                    text("关闭")
                        .font(typography::ui_font())
                        .size(self.px(typography::CAPTION))
                )
                .on_press(Message::ShaderEdit(ShaderEditMessage::Close))
                .padding([4, 10])
                .style(crate::glass::glass(accent, muted, 6.0)),
            ]
            .spacing(10)
            .align_y(Alignment::Center)
            .into(),
        );

        // `+` adds the first undefined buffer. A buffer tab's `×` is a second
        // way to the same two-press delete as the action row's button.
        let danger = Color::from_rgb(0.95, 0.55, 0.45);
        let mut tabs: Vec<Element<'_, Message>> = vec![
            button(
                text("+")
                    .font(typography::ui_font())
                    .size(self.px(typography::LABEL)),
            )
            .on_press(Message::ShaderEdit(ShaderEditMessage::AddPass))
            .padding([5, 12])
            .style(crate::glass::glass(accent, text_color, 6.0))
            .into(),
        ];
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
            .padding([5, 12])
            .style(crate::glass::glass_selected(accent, muted, 6.0, selected));

            if draft.pass != ShaderPass::Image {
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
                .padding([5, 6])
                .style(crate::glass::glass(accent, glyph_color, 6.0));
                tabs.push(
                    row![select, close]
                        .spacing(2)
                        .align_y(Alignment::Center)
                        .into(),
                );
            } else {
                tabs.push(select.into());
            }
        }
        rows.push(row(tabs).spacing(4).align_y(Alignment::Center).into());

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
            let danger = Color::from_rgb(0.95, 0.55, 0.45);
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
        rows.push(row(actions).spacing(6).align_y(Alignment::Center).into());

        if let crate::app::shader_edit::EditStatus::Failed(error) = &editor.status {
            rows.push(
                text(error.as_str())
                    .font(typography::ui_font())
                    .size(self.px(typography::CAPTION))
                    .color(Color::from_rgb(0.95, 0.55, 0.45))
                    .into(),
            );
        } else if let Some(error) = editor.active().and_then(|draft| draft.load_error.as_ref()) {
            // The file could not be read when the tab was built; compiling an
            // empty buffer would only report a missing mainImage.
            rows.push(
                text(error.as_str())
                    .font(typography::ui_font())
                    .size(self.px(typography::CAPTION))
                    .color(Color::from_rgb(0.95, 0.55, 0.45))
                    .into(),
            );
        }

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
        rows.push(
            row![
                text("缓冲分辨率")
                    .font(typography::ui_font())
                    .size(self.px(typography::CAPTION))
                    .color(muted),
                row(scale_buttons).spacing(4),
                text("A–D 的渲染比例")
                    .font(typography::ui_font())
                    .size(self.px(typography::CAPTION))
                    .color(muted)
                    .width(Length::Fill),
            ]
            .spacing(8)
            .align_y(Alignment::Center)
            .into(),
        );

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
        rows.push(
            row![
                text("Image 比例")
                    .font(typography::ui_font())
                    .size(self.px(typography::CAPTION))
                    .color(muted),
                row(image_buttons).spacing(4),
                text("低于 100% 时离屏渲染再线性放大")
                    .font(typography::ui_font())
                    .size(self.px(typography::CAPTION))
                    .color(muted)
                    .width(Length::Fill),
            ]
            .spacing(8)
            .align_y(Alignment::Center)
            .into(),
        );

        let auto_label = if self.auto_scale {
            format!("开 · {:.0}%", self.stage_auto_scale * 100.0)
        } else {
            "关".to_string()
        };
        rows.push(
            row![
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
                text("按帧时间在 25%–缓冲分辨率之间调整，只降不超")
                    .font(typography::ui_font())
                    .size(self.px(typography::CAPTION))
                    .color(muted)
                    .width(Length::Fill),
            ]
            .spacing(8)
            .align_y(Alignment::Center)
            .into(),
        );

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
            .style(move |_theme, _status| text_editor::Style {
                background: iced::Background::Color(Color::from_rgba(0.0, 0.0, 0.0, 0.35)),
                border: iced::Border {
                    radius: 6.0.into(),
                    width: 1.0,
                    color: Color { a: 0.35, ..accent },
                },
                placeholder: muted,
                value: text_color,
                selection: Color { a: 0.35, ..accent },
            });

        rows.push(
            scrollable(row![gutter, code].spacing(6).align_y(Alignment::Start))
                .id(iced::widget::Id::new(EDITOR_SCROLL_ID))
                .on_scroll(|viewport| {
                    let offset = viewport.absolute_offset();
                    Message::ShaderEdit(ShaderEditMessage::Scrolled(
                        offset.y,
                        viewport.bounds().height,
                    ))
                })
                .height(Length::Fill)
                .into(),
        );

        let path = editor
            .active()
            .map(|draft| draft.path.display().to_string())
            .unwrap_or_default();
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
                text(path)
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

        let (base, alpha) = self.panel_fill();
        let width = self.px(720.0).min((self.window_width - 160.0).max(360.0));

        Some(
            container(column(rows).spacing(8).height(Length::Fill))
                .width(Length::Fixed(width))
                .height(Length::Fill)
                .padding(12)
                .style(crate::glass::glass_panel(base, accent, 10.0, alpha))
                .into(),
        )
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

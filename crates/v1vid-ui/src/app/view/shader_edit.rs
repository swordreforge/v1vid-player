//! Shader workbench overlay: pass tabs, a code editor and the compile loop.
//!
//! It floats over the stage instead of taking a page, so the render on the
//! left is the live result of what is being edited. The editor is sized to its
//! content inside one scrollable together with the line-number gutter, so the
//! two cannot drift apart; the scroll offset is mirrored into the editor state
//! to keep the cursor on screen.

use iced::widget::{button, column, container, row, scrollable, text, text_editor};
use iced::{Alignment, Color, Element, Font, Length, Padding};

use super::super::{App, Message, ShaderEditMessage};
use crate::app::shader_edit::{
    CODE_LINE_HEIGHT, CODE_PADDING, EDITOR_SCROLL_ID, ShaderPass, pass_channels,
};
use crate::stage::scene::ChannelBuiltin;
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

        let tabs: Vec<Element<'_, Message>> = editor
            .drafts()
            .iter()
            .map(|draft| {
                let selected = editor.pass == draft.pass;
                let mark = if draft.dirty() { " *" } else { "" };
                button(
                    text(format!("{}{mark}", draft.pass.label()))
                        .font(typography::ui_font())
                        .size(self.px(typography::LABEL)),
                )
                .on_press(Message::ShaderEdit(ShaderEditMessage::SelectPass(
                    draft.pass,
                )))
                .padding([5, 12])
                .style(crate::glass::glass_selected(accent, muted, 6.0, selected))
                .into()
            })
            .collect();
        rows.push(row(tabs).spacing(4).into());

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
        let mut actions: Vec<Element<'_, Message>> =
            vec![compile.into(), apply.into(), revert.into()];
        if let ShaderPass::Buffer(_) = editor.pass {
            let danger = Color::from_rgb(0.95, 0.55, 0.45);
            let (label, style_color) = if editor.armed_delete {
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
                .on_press(Message::ShaderEdit(ShaderEditMessage::DeletePass))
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
                text("A–D 的渲染比例，Image 仍是窗口尺寸")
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

        // Channels are read from the scene rather than edited here for now:
        // deciding where a file channel points is a scene edit, and this
        // panel only owns the GLSL files.
        let declared = pass_channels(self.stage.scene(), editor.pass);
        let mut channel_boxes: Vec<Element<'_, Message>> = Vec::new();
        for index in 0..4 {
            channel_boxes.push(
                container(
                    column![
                        text(format!("iChannel{index}"))
                            .font(typography::ui_font())
                            .size(self.px(typography::CAPTION))
                            .color(accent),
                        text(channel_label(declared, index))
                            .font(typography::ui_font())
                            .size(self.px(typography::CAPTION))
                            .color(muted),
                    ]
                    .spacing(2),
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
        rows.push(row(channel_boxes).spacing(6).into());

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

/// What the runtime would bind for one `iChannel`, as a short label.
fn channel_label(channels: &[crate::stage::scene::ShaderChannel], index: usize) -> String {
    if channels.is_empty() {
        return if index == 0 {
            "封面（隐式）".to_string()
        } else {
            "未声明".to_string()
        };
    }

    let Some(channel) = channels.get(index) else {
        return "未声明".to_string();
    };

    if let Some(source) = &channel.source {
        let name = std::path::Path::new(source).file_name().map_or_else(
            || source.clone(),
            |name| name.to_string_lossy().into_owned(),
        );
        return format!("文件 {name}");
    }

    match channel.builtin {
        Some(ChannelBuiltin::Cover) => "封面",
        Some(ChannelBuiltin::Noise) => "噪声",
        Some(ChannelBuiltin::BufferA) => "Buffer A",
        Some(ChannelBuiltin::BufferB) => "Buffer B",
        Some(ChannelBuiltin::BufferC) => "Buffer C",
        Some(ChannelBuiltin::BufferD) => "Buffer D",
        None => "未声明",
    }
    .to_string()
}

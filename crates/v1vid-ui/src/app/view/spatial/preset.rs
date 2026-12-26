//! Spatial preset and enable card.

use super::*;

impl App {
    pub(super) fn preset_card<'a>(
        &'a self,
        editor: &'a SpatialEditor,
        accent: Color,
        muted: Color,
        label: f32,
        caption: f32,
    ) -> Element<'a, Message> {
        let saved = editor.saved_names();
        let state_label = if editor.preset_is_saved() {
            if editor.saved_modified() {
                " · 有未保存修改"
            } else {
                " · 已保存"
            }
        } else {
            " · 未保存"
        };
        let mut rows: Vec<Element<'_, Message>> = vec![
            row![
                text("空间预设")
                    .font(typography::ui_font())
                    .size(self.px(typography::TITLE))
                    .color(accent),
                text(format!("当前：{}{}", editor.draft.name.trim(), state_label))
                    .font(typography::ui_font())
                    .size(caption)
                    .color(muted),
                iced::widget::space::horizontal(),
                text(format!("已保存 {} 个", saved.len()))
                    .font(typography::ui_font())
                    .size(caption)
                    .color(muted),
            ]
            .spacing(8)
            .align_y(Alignment::Center)
            .into(),
        ];

        let mut load_row = row![
            text("加载预设")
                .font(typography::ui_font())
                .size(label)
                .width(Length::Fixed(86.0))
                .color(muted),
        ]
        .spacing(4)
        .align_y(Alignment::Center);
        if saved.is_empty() {
            load_row = load_row.push(
                text("尚无命名预设；在下方填写名称并点击「保存」")
                    .font(typography::ui_font())
                    .size(caption)
                    .color(muted),
            );
        } else {
            let selected = saved
                .iter()
                .find(|name| name.as_str() == editor.draft.name.trim());
            load_row = load_row.push(
                pick_list(saved, selected, |name: String| {
                    Message::Spatial(SpatialMessage::LoadPreset(name))
                })
                .placeholder("选择已保存的空间预设")
                .width(Length::Fixed(240.0)),
            );
        }
        rows.push(load_row.into());

        let can_ab = editor.loaded && (editor.on_b || editor.slot_b.is_some());
        rows.push(
            row![
                text("A/B 快照")
                    .font(typography::ui_font())
                    .size(label)
                    .width(Length::Fixed(86.0))
                    .color(muted),
                text(format!("当前：{}", if editor.on_b { "B" } else { "A" }))
                    .font(typography::ui_font())
                    .size(caption)
                    .color(accent),
                button(text("A/B 切换").font(typography::ui_font()).size(label))
                    .on_press_maybe(can_ab.then_some(Message::Spatial(SpatialMessage::ToggleAB)))
                    .padding(5)
                    .style(crate::glass::glass(accent, muted, 5.0)),
                button(text("复制到 B").font(typography::ui_font()).size(label))
                    .on_press_maybe(
                        editor
                            .loaded
                            .then_some(Message::Spatial(SpatialMessage::CopyToB)),
                    )
                    .padding(5)
                    .style(crate::glass::glass(accent, muted, 5.0)),
                text(if editor.slot_b.is_some() {
                    "B 槽已保存快照"
                } else {
                    "B 槽为空"
                })
                .font(typography::ui_font())
                .size(caption)
                .color(muted),
            ]
            .spacing(6)
            .align_y(Alignment::Center)
            .into(),
        );
        rows.push(note(
            "A/B 快照只保存在本次 UI 会话，切换只试听、不写入 config.json；编辑槽位后的滑条并松手/保存预设才会落盘。",
            caption,
            muted,
        ));

        let can_operate = editor.loaded && !editor.preset_busy;
        rows.push(
            row![
                text("预设名")
                    .font(typography::ui_font())
                    .size(label)
                    .width(Length::Fixed(86.0))
                    .color(muted),
                text_input("空间预设名称", &editor.preset_name)
                    .font(typography::ui_font())
                    .id(iced::widget::Id::new(SPATIAL_PRESET_NAME_INPUT))
                    .on_input(|name| Message::Spatial(SpatialMessage::PresetNameChanged(name)))
                    .on_submit(Message::Spatial(SpatialMessage::SavePreset))
                    .padding(6)
                    .width(Length::Fixed(240.0)),
                button(text("保存").font(typography::ui_font()).size(label))
                    .on_press_maybe(
                        can_operate.then_some(Message::Spatial(SpatialMessage::SavePreset)),
                    )
                    .padding(5)
                    .style(crate::glass::glass(accent, muted, 5.0)),
                button(text("重命名").font(typography::ui_font()).size(label))
                    .on_press_maybe(
                        can_operate.then_some(Message::Spatial(SpatialMessage::RenamePreset)),
                    )
                    .padding(5)
                    .style(crate::glass::glass(accent, muted, 5.0)),
                button(text("删除预设").font(typography::ui_font()).size(label))
                    .on_press_maybe(
                        can_operate.then_some(Message::Spatial(SpatialMessage::DeletePreset)),
                    )
                    .padding(5)
                    .style(crate::glass::glass(accent, muted, 5.0)),
            ]
            .spacing(6)
            .align_y(Alignment::Center)
            .into(),
        );
        if editor.preset_busy {
            rows.push(note("预设处理中…", caption, muted));
        }
        rows.push(note(
            "保存/重命名/删除写入 config.json.spatial.saved，IR 路径随预设保存；EQ 绑定在「参数均衡」页的预设区设置，加载绑定的 EQ 预设时会自动应用对应空间预设。重命名或删除空间预设不会反向改写已有 EQ 绑定，缺失的绑定会在参数均衡页提示。",
            caption,
            muted,
        ));
        card(rows)
    }
}

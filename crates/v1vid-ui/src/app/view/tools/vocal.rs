//! Vocal classification tool card.

use super::*;

impl App {
    pub(super) fn vocal_tool_card(&self, accent: Color, muted: Color) -> Element<'static, Message> {
        let text_color = self.text_color();
        let derived = &self.vocal_derived;
        let status = &self.vocal_status;

        let mut card: Vec<Element<'static, Message>> = vec![
            row![
                text("人声 / 纯音乐分类")
                    .font(typography::ui_font())
                    .size(self.px(typography::TITLE))
                    .color(accent),
                text("MusicNN MTT · 本地离线")
                    .font(typography::ui_font())
                    .size(self.px(typography::CAPTION))
                    .color(muted),
            ]
            .spacing(10)
            .align_y(Alignment::Center)
            .into(),
            text(format!(
                "已分类 {} / {} · 人声 {} · 纯音乐 {} · 未判定 {} · 未分类 {} · 手动 {}",
                derived.classified(),
                derived.total,
                derived.vocal,
                derived.instrumental,
                derived.unknown,
                derived.unclassified,
                derived.manual,
            ))
            .font(typography::ui_font())
            .size(self.px(typography::BODY))
            .color(text_color)
            .into(),
        ];

        if let Some(error) = &self.vocal_error {
            card.push(
                text(format!("状态读取失败：{error}"))
                    .font(typography::ui_font())
                    .size(self.px(typography::CAPTION))
                    .color(ERROR_TEXT)
                    .into(),
            );
        }
        if self.vocal_supported.is_none() && self.vocal_error.is_none() {
            card.push(
                text("正在读取分类状态…")
                    .font(typography::ui_font())
                    .size(self.px(typography::CAPTION))
                    .color(muted)
                    .into(),
            );
        }

        // Buttons: running shows cancel while the start button stays disabled.
        let has_data = derived.has_any_data();
        let idle = !self.vocal_running && !self.vocal_starting;
        let start_label = if self.vocal_starting {
            "启动中…"
        } else if has_data {
            "重新分析"
        } else {
            "开始分类"
        };
        let start_button = button(
            text(start_label)
                .font(typography::ui_font())
                .size(self.px(typography::SUBTITLE)),
        )
        .padding([6, 14])
        .style(crate::glass::glass(accent, text_color, 6.0));
        let start_button = if idle {
            start_button.on_press(Message::VocalAnalyze(has_data))
        } else {
            start_button
        };

        let mut actions = row![start_button].spacing(8).align_y(Alignment::Center);

        if self.vocal_running {
            let cancel_label = if self.vocal_cancelling {
                "取消中…"
            } else {
                "取消"
            };
            let cancel_button = button(
                text(cancel_label)
                    .font(typography::ui_font())
                    .size(self.px(typography::SUBTITLE)),
            )
            .padding([6, 14])
            .style(crate::glass::glass(accent, text_color, 6.0));
            actions = actions.push(if self.vocal_cancelling {
                cancel_button
            } else {
                cancel_button.on_press(Message::VocalCancel)
            });
        }

        actions = actions.push(
            button(
                text("去曲库筛选")
                    .font(typography::ui_font())
                    .size(self.px(typography::SUBTITLE)),
            )
            .on_press(Message::OpenLibraryVocalFilter)
            .padding([6, 14])
            .style(crate::glass::glass(accent, muted, 6.0)),
        );
        card.push(actions.into());

        // Progress stays visible after a run so counters/error are readable.
        let show_progress = self.vocal_running
            || self.vocal_starting
            || status.total > 0
            || status.running
            || status.cancelled
            || status.last_error.is_some();
        if show_progress {
            let ratio = if status.total > 0 {
                (status.done as f32 / status.total as f32).clamp(0.0, 1.0)
            } else {
                0.0
            };
            card.push(
                progress_bar(0.0..=1.0, ratio)
                    .girth(Length::Fixed(8.0))
                    .length(Length::Fill)
                    .into(),
            );

            let state_label = if self.vocal_running {
                if status.cancelled || self.vocal_cancelling {
                    "正在取消…"
                } else {
                    "分类中…"
                }
            } else if status.cancelled {
                "上次已取消"
            } else if status.total > 0 {
                "上次运行"
            } else {
                "准备中…"
            };
            let current = status
                .current
                .as_deref()
                .map_or_else(|| "—".to_string(), str::to_string);
            card.push(
                text(format!("{state_label} · 当前：{current}"))
                    .font(typography::ui_font())
                    .size(self.px(typography::BODY))
                    .color(text_color)
                    .into(),
            );
            card.push(
                text(format!(
                    "已处理 {}/{} · 新分析 {} · 跳过 {} · 错误 {}",
                    status.done, status.total, status.analyzed, status.skipped, status.errors
                ))
                .font(typography::ui_font())
                .size(self.px(typography::LABEL))
                .color(muted)
                .into(),
            );
            if let Some(error) = &status.last_error {
                card.push(
                    text(format!("最近错误：{error}"))
                        .font(typography::ui_font())
                        .size(self.px(typography::CAPTION))
                        .color(WARNING)
                        .into(),
                );
            }
        }

        card.push(
            text("只判断是否有人声，不判断歌词语义；点击才运行，本地离线。")
                .font(typography::ui_font())
                .size(self.px(typography::CAPTION))
                .color(muted)
                .into(),
        );

        let (base, alpha) = self.panel_fill();
        container(column(card).spacing(10))
            .width(Length::Fill)
            .padding(16)
            .style(crate::glass::glass_panel(base, accent, 12.0, alpha))
            .into()
    }
}

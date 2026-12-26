//! Manual classification tool card and actions.

use super::*;
use iced::widget::column;

impl App {
    pub(super) fn tools_manual_rows(
        &self,
        accent: Color,
        muted: Color,
    ) -> Vec<Element<'static, Message>> {
        let text_color = self.text_color();
        let mut rows: Vec<Element<'static, Message>> = Vec::new();

        if let Some(error) = &self.vocal_error {
            rows.push(
                text(format!("分类状态读取失败：{error}"))
                    .font(typography::ui_font())
                    .size(self.px(typography::CAPTION))
                    .color(ERROR_TEXT)
                    .into(),
            );
        }
        if self.vocal_supported == Some(false) {
            rows.push(
                text("当前 daemon 不支持分类（请更新或重启 daemon）")
                    .font(typography::ui_font())
                    .size(self.px(typography::BODY))
                    .color(WARNING)
                    .into(),
            );
            return rows;
        }
        if self.vocal_supported.is_none() && self.vocal_error.is_none() {
            rows.push(
                text("正在读取待人工分类的歌曲…")
                    .font(typography::ui_font())
                    .size(self.px(typography::CAPTION))
                    .color(muted)
                    .into(),
            );
            return rows;
        }

        let derived = &self.vocal_derived;
        rows.push(
            text(format!(
                "待人工分类歌曲 {} 首 · 人声/纯音乐判决后立即移动到分类目录（需停止播放）；未判定仅记录分类。",
                derived.pending
            ))
            .font(typography::ui_font())
            .size(self.px(typography::BODY))
            .color(muted)
            .into(),
        );

        if derived.pending == 0 {
            rows.push(
                text("待人工分类的歌曲已清空")
                    .font(typography::ui_font())
                    .size(self.px(typography::BODY))
                    .color(text_color)
                    .into(),
            );
            return rows;
        }

        for track in self.tracks.rows() {
            if !derived.is_pending(track.path()) {
                continue;
            }
            let reason = match derived.entry(track.path()) {
                None => "未分类".to_string(),
                Some(entry) => match entry.score {
                    Some(score) => format!("未判定 · 分数 {score:.2}"),
                    None => "未判定".to_string(),
                },
            };
            let artist = if track.artist().trim().is_empty() {
                "未知艺术家"
            } else {
                track.artist()
            };
            let album = if track.album().trim().is_empty() {
                "未知专辑"
            } else {
                track.album()
            };
            let info = column![
                text(format!("{} — {}", track.title(), artist))
                    .font(typography::ui_font())
                    .size(self.px(typography::CALLOUT))
                    .color(text_color),
                text(format!("{album} · {reason}"))
                    .font(typography::ui_font())
                    .size(self.px(typography::LABEL))
                    .color(muted),
            ]
            .spacing(2)
            .width(Length::Fill);

            let audition_label = self.track_audition_label(track.path());
            let path = track.path().to_owned();
            let actions = row![
                self.manual_action_button(
                    audition_label,
                    Message::AuditionTrack(path.clone()),
                    accent,
                    text_color,
                ),
                self.manual_action_button("下一首", Message::Next, accent, text_color),
                self.manual_action_button(
                    "人声",
                    Message::TrackVocalJudgeAndMove {
                        path: path.clone(),
                        class: VocalClass::Vocal,
                    },
                    accent,
                    text_color,
                ),
                self.manual_action_button(
                    "纯音乐",
                    Message::TrackVocalJudgeAndMove {
                        path: path.clone(),
                        class: VocalClass::Instrumental,
                    },
                    accent,
                    text_color,
                ),
                self.manual_action_button(
                    "未判定",
                    Message::TrackVocalJudge {
                        path,
                        class: VocalClass::Unknown,
                    },
                    accent,
                    muted,
                ),
            ]
            .spacing(6)
            .align_y(Alignment::Center);

            rows.push(
                container(row![info, actions].spacing(12).align_y(Alignment::Center))
                    .padding([6, 10])
                    .width(Length::Fill)
                    .style(crate::glass::glass_panel(
                        self.background(),
                        accent,
                        8.0,
                        0.48,
                    ))
                    .into(),
            );
        }
        rows
    }

    pub(super) fn manual_action_button(
        &self,
        label: &'static str,
        message: Message,
        accent: Color,
        text_color: Color,
    ) -> Element<'static, Message> {
        button(
            text(label)
                .font(typography::ui_font())
                .size(self.px(typography::LABEL))
                .color(text_color),
        )
        .on_press(message)
        .padding([3, 8])
        .style(crate::glass::glass(accent, text_color, 5.0))
        .into()
    }
}

//! Library-slimming tool panel.

use super::*;
use crate::app::format_ms;

/// Keep one giant library report from building an unbounded widget tree; the
/// complete result is still available through `v1vid ctl slim result`.
const SLIM_GROUPS_PER_KIND_SHOWN: usize = 40;

fn slim_checkbox_style(
    accent: Color,
    text_color: Color,
    muted: Color,
) -> impl Fn(&iced::Theme, iced::widget::checkbox::Status) -> iced::widget::checkbox::Style {
    use iced::widget::checkbox;

    move |_theme, status| {
        let (checked, disabled, hovered) = match status {
            checkbox::Status::Active { is_checked } => (is_checked, false, false),
            checkbox::Status::Hovered { is_checked } => (is_checked, false, true),
            checkbox::Status::Disabled { is_checked } => (is_checked, true, false),
        };
        let background = if checked {
            iced::Background::Color(Color { a: 0.32, ..accent })
        } else if hovered {
            iced::Background::Color(Color { a: 0.14, ..accent })
        } else {
            iced::Background::Color(Color::from_rgba(1.0, 1.0, 1.0, 0.06))
        };
        let border_color = if disabled {
            Color { a: 0.16, ..accent }
        } else if checked || hovered {
            accent
        } else {
            Color { a: 0.50, ..accent }
        };
        checkbox::Style {
            background,
            icon_color: Color::WHITE,
            border: iced::Border {
                radius: 3.0.into(),
                width: 1.5,
                color: border_color,
            },
            text_color: Some(if disabled {
                muted
            } else if checked {
                text_color
            } else {
                muted
            }),
        }
    }
}

impl App {
    pub(super) fn slim_tool_panel(&self, accent: Color, muted: Color) -> Element<'static, Message> {
        let text_color = self.text_color();
        let status = &self.slim_status;
        let plan = self.slim_plan.as_ref();
        let result = self.slim_result.as_ref();
        let stopped = self.player.status == PlaybackStatus::Stopped;
        let busy = self.slim_busy();
        let selection_request = self.slim_plan_request();
        let selection_count = selection_request.removals.len();
        let selection_bytes = self.slim_selection_bytes(&selection_request);

        let mut card: Vec<Element<'static, Message>> = vec![
            row![
                text("曲库瘦身")
                    .font(typography::ui_font())
                    .size(self.px(typography::TITLE))
                    .color(accent),
                text("本地只读分析 · 移出先隔离 · 可回滚/恢复")
                    .font(typography::ui_font())
                    .size(self.px(typography::CAPTION))
                    .color(muted),
            ]
            .spacing(10)
            .align_y(Alignment::Center)
            .into(),
        ];

        if self.slim_supported == Some(false) {
            card.push(
                text("当前 daemon 不支持曲库瘦身（请更新或重启 daemon）")
                    .font(typography::ui_font())
                    .size(self.px(typography::SUBTITLE))
                    .color(ERROR_TEXT)
                    .into(),
            );
            return self.slim_panel_container(card, accent);
        }

        if let Some(error) = &self.slim_error
            && status.last_error.as_deref() != Some(error.as_str())
        {
            card.push(
                text(format!("曲库瘦身错误：{error}"))
                    .font(typography::ui_font())
                    .size(self.px(typography::CAPTION))
                    .color(ERROR_TEXT)
                    .into(),
            );
        }
        if let Some(error) = &self.slim_status_error {
            card.push(
                text(format!("状态读取失败（将重试）：{error}"))
                    .font(typography::ui_font())
                    .size(self.px(typography::CAPTION))
                    .color(WARNING)
                    .into(),
            );
        }
        if self.slim_supported.is_none()
            && self.slim_error.is_none()
            && self.slim_status_error.is_none()
        {
            card.push(
                text("正在读取曲库瘦身状态…")
                    .font(typography::ui_font())
                    .size(self.px(typography::CAPTION))
                    .color(muted)
                    .into(),
            );
        }
        if !stopped {
            card.push(
                text("播放中：只读分析/预览可继续；确认移出或回滚前需先停止播放。")
                    .font(typography::ui_font())
                    .size(self.px(typography::CAPTION))
                    .color(WARNING)
                    .into(),
            );
        }

        let fingerprint_label = if self.slim_fingerprint {
            "音频指纹：开".to_string()
        } else {
            "音频指纹：关".to_string()
        };
        let quality_label = if self.slim_quality_preference == "bitrate" {
            "音质偏好：码率优先".to_string()
        } else {
            "音质偏好：无损优先".to_string()
        };
        let preserve_label = if self.slim_preserve_album_entry {
            "保留专辑条目：开（引用清单）".to_string()
        } else {
            "保留专辑条目：关".to_string()
        };
        let options_enabled = !busy;
        card.push(
            row![
                self.slim_toggle_button(
                    fingerprint_label,
                    options_enabled.then_some(Message::SlimToggleFingerprint),
                    accent,
                    text_color,
                    muted,
                    self.slim_fingerprint,
                ),
                self.slim_toggle_button(
                    quality_label,
                    options_enabled.then_some(Message::SlimToggleQuality),
                    accent,
                    text_color,
                    muted,
                    self.slim_quality_preference == "bitrate",
                ),
                self.slim_toggle_button(
                    preserve_label,
                    options_enabled.then_some(Message::SlimTogglePreserveAlbumEntry),
                    accent,
                    text_color,
                    muted,
                    self.slim_preserve_album_entry,
                ),
            ]
            .spacing(8)
            .align_y(Alignment::Center)
            .into(),
        );
        if self.slim_preserve_album_entry {
            card.push(
                text("跨专辑移出可保留原专辑虚拟条目（.v1vid-album-refs.bin 隐藏引用清单）；同专辑重复不生成引用，默认关闭。")
                    .font(typography::ui_font())
                    .size(self.px(typography::CAPTION))
                    .color(muted)
                    .into(),
            );
        }
        card.push(
            text("只读分析不删除、不移动、不改标签；移出候选默认不勾选，需先生成计划再显式确认。")
                .font(typography::ui_font())
                .size(self.px(typography::CAPTION))
                .color(muted)
                .into(),
        );

        let analyze_label = if self.slim_starting {
            "启动中…"
        } else if self.slim_running && self.slim_active_operation.as_deref() == Some("analyze") {
            "分析中…"
        } else if result.is_some() {
            "重新分析"
        } else {
            "开始分析"
        };
        let analyze_message = (!busy).then_some(Message::SlimAnalyze);
        let mut analysis_actions: Vec<Element<'static, Message>> = vec![self.slim_action_button(
            analyze_label.into(),
            analyze_message,
            accent,
            text_color,
            muted,
        )];
        let purge_running = self.slim_running
            && (status.operation.as_deref() == Some("purge")
                || self.slim_active_operation.as_deref() == Some("purge"));
        if (self.slim_running && !purge_running) || self.slim_cancel_in_flight {
            let cancelling = self.slim_cancel_in_flight || status.cancelled;
            let cancel_label =
                if cancelling && self.slim_active_operation.as_deref() == Some("apply") {
                    "取消并回滚中…"
                } else if cancelling {
                    "取消中…"
                } else if self.slim_active_operation.as_deref() == Some("apply") {
                    "取消并回滚"
                } else {
                    "取消"
                };
            let cancel_message = (self.slim_running && !cancelling).then_some(Message::SlimCancel);
            analysis_actions.push(self.slim_action_button(
                cancel_label.into(),
                cancel_message,
                accent,
                text_color,
                muted,
            ));
        }
        let refresh_message =
            (!busy && !self.slim_status_in_flight).then_some(Message::SlimRefresh);
        analysis_actions.push(self.slim_action_button(
            "刷新状态".into(),
            refresh_message,
            accent,
            text_color,
            muted,
        ));
        if selection_count > 0 || !self.slim_group_keepers.is_empty() {
            let clear_message = (!busy).then_some(Message::SlimClearSelection);
            analysis_actions.push(self.slim_action_button(
                "清空选择".into(),
                clear_message,
                accent,
                text_color,
                muted,
            ));
        }
        card.push(
            row(analysis_actions)
                .spacing(8)
                .align_y(Alignment::Center)
                .into(),
        );

        let can_plan = !busy && result.is_some() && selection_count > 0;
        let plan_label = if self.slim_planning {
            "生成计划中…"
        } else if plan.is_some() {
            "重新生成计划"
        } else {
            "生成移出计划"
        };
        let plan_button = self.slim_toggle_button(
            plan_label.into(),
            can_plan.then_some(Message::SlimPlan),
            accent,
            text_color,
            muted,
            self.slim_planning,
        );

        let plan_valid = plan.is_some_and(|plan| {
            plan.summary.files > 0 && plan.summary.conflicts == 0 && !plan.token.is_empty()
        });
        let can_apply = plan_valid && !busy && stopped;
        let apply_label = if self.slim_action_in_flight {
            "处理中…"
        } else {
            "确认移出"
        };
        let apply_button = self.slim_toggle_button(
            apply_label.into(),
            can_apply.then_some(Message::SlimApply),
            accent,
            text_color,
            muted,
            self.slim_action_in_flight,
        );
        let mut plan_actions: Vec<Element<'static, Message>> = vec![plan_button, apply_button];
        if status.rollback_journal.is_some() || self.slim_rollback_armed {
            let rollback_label = if self.slim_rollback_armed {
                "再次点击确认回滚"
            } else {
                "回滚上次移出"
            };
            let can_rollback = status.rollback_journal.is_some() && !busy && stopped;
            plan_actions.push(self.slim_toggle_button(
                rollback_label.into(),
                can_rollback.then_some(Message::SlimRollback),
                accent,
                text_color,
                muted,
                self.slim_rollback_armed,
            ));
        }
        card.push(
            row(plan_actions)
                .spacing(8)
                .align_y(Alignment::Center)
                .into(),
        );

        let (readiness, readiness_color) = if self.slim_starting {
            ("正在启动只读分析：不会移动或修改文件。".to_string(), muted)
        } else if self.slim_running {
            let operation = self
                .slim_status
                .operation
                .as_deref()
                .or(self.slim_active_operation.as_deref());
            let text = match operation {
                Some("analyze") => "只读分析进行中：请查看下方进度；不会改动曲库文件或数据库。",
                Some("apply") => "正在将选中的文件移入隔离区：请查看下方进度。",
                Some("rollback") => "正在回滚曲库瘦身日志：请查看下方进度。",
                Some("purge") => "正在永久删除隔离文件：清空后不可回滚，请查看下方进度。",
                Some("recovery") => "正在恢复上次未完成的曲库瘦身日志。",
                _ => "曲库瘦身任务进行中：请查看下方进度。",
            };
            (text.to_string(), muted)
        } else if self.slim_planning {
            (
                "正在校验所选文件并生成移出计划与确认令牌…".to_string(),
                muted,
            )
        } else if self.slim_action_in_flight {
            ("正在提交曲库瘦身操作…".to_string(), muted)
        } else if self.slim_result_in_flight {
            ("正在读取分析结果…".to_string(), muted)
        } else if let Some(plan) = plan {
            if plan.summary.conflicts > 0 || plan.token.is_empty() {
                (
                    format!(
                        "计划存在 {} 个冲突，未生成可应用令牌；请按下方冲突处理后重新生成计划。",
                        plan.summary.conflicts
                    ),
                    ERROR_TEXT,
                )
            } else if !stopped {
                (
                    "计划已就绪，但正在播放：停止播放后才能点击「确认移出」。".to_string(),
                    WARNING,
                )
            } else {
                (
                    format!(
                        "计划已就绪：{} 个文件（{}）；确认后移入隔离区。",
                        plan.summary.files,
                        format_bytes(plan.summary.bytes)
                    ),
                    accent,
                )
            }
        } else if let Some(result) = result {
            let stale = result.revision != 0
                && self.library_revision != 0
                && result.revision != self.library_revision;
            if stale {
                (
                    format!(
                        "分析结果已过期：分析版本 {}，当前曲库版本 {}；请重新分析（生成计划会被拒绝）。",
                        result.revision, self.library_revision
                    ),
                    WARNING,
                )
            } else if selection_count == 0 {
                (
                    "分析结果只读：在下方逐组选择要移出的文件；默认不勾选，跨专辑重复需手动指定保留项。".to_string(),
                    text_color,
                )
            } else {
                (
                    format!(
                        "已选择 {} 个文件（约 {}）：点击「生成移出计划」校验冲突并生成确认令牌。",
                        selection_count,
                        format_bytes(selection_bytes)
                    ),
                    text_color,
                )
            }
        } else if self.slim_error.is_some() {
            (
                "上次操作失败：查看上方错误后重试；如涉及分析结果请重新分析。".to_string(),
                ERROR_TEXT,
            )
        } else {
            (
                "还没有分析结果：点击「开始分析」执行只读扫描；进入本页不会自动开始。".to_string(),
                muted,
            )
        };
        card.push(
            text(readiness)
                .font(typography::ui_font())
                .size(self.px(typography::CAPTION))
                .color(readiness_color)
                .into(),
        );

        self.push_slim_progress(&mut card, muted, text_color);

        if let Some(plan) = plan {
            card.push(self.slim_plan_panel(plan, accent, muted, text_color));
        }

        if let Some(result) = result {
            self.push_slim_result(&mut card, result, accent, muted, text_color);
        } else if self.slim_result_in_flight {
            card.push(
                text("正在读取分析结果…")
                    .font(typography::ui_font())
                    .size(self.px(typography::BODY))
                    .color(muted)
                    .into(),
            );
        }

        self.push_slim_quarantine(&mut card, accent, muted, text_color);

        if let Some(journal) = &status.last_journal {
            card.push(
                text(format!(
                    "最近日志：{} · {} 个文件 · 已移出 {} 项 · {} · {}",
                    journal.id,
                    journal.files,
                    journal.moved,
                    format_bytes(journal.bytes),
                    slim_journal_state_label(journal),
                ))
                .font(typography::ui_font())
                .size(self.px(typography::CAPTION))
                .color(muted)
                .into(),
            );
            if let Some(error) = &journal.error {
                card.push(
                    text(format!("日志错误：{error}"))
                        .font(typography::ui_font())
                        .size(self.px(typography::CAPTION))
                        .color(WARNING)
                        .into(),
                );
            }
        }
        if let Some(journal) = &status.rollback_journal
            && status
                .last_journal
                .as_ref()
                .is_none_or(|last| last.id != journal.id)
        {
            card.push(
                text(format!(
                    "可回滚日志：{} · {} 个文件 · {} · {}",
                    journal.id,
                    journal.files,
                    format_bytes(journal.bytes),
                    slim_journal_state_label(journal),
                ))
                .font(typography::ui_font())
                .size(self.px(typography::CAPTION))
                .color(muted)
                .into(),
            );
        }
        card.push(
            text(format!(
                "移出文件先进入隔离区，仍占用磁盘空间；需在「隔离区清空」中预览并二次确认后才会永久删除（不可回滚）。日志与隔离区：{} / {}；确认移出/回滚/清空前需停止播放。",
                self.data_dir.join("quarantine").join("slimming").display(),
                self.data_dir.join("slim").display(),
            ))
            .font(typography::ui_font())
            .size(self.px(typography::CAPTION))
            .color(muted)
            .into(),
        );

        self.slim_panel_container(card, accent)
    }

    fn slim_panel_container(
        &self,
        card: Vec<Element<'static, Message>>,
        accent: Color,
    ) -> Element<'static, Message> {
        let (base, alpha) = self.panel_fill();
        container(column(card).spacing(10))
            .width(Length::Fill)
            .padding(16)
            .style(crate::glass::glass_panel(base, accent, 12.0, alpha))
            .into()
    }

    fn slim_action_button(
        &self,
        label: String,
        message: Option<Message>,
        accent: Color,
        text_color: Color,
        muted: Color,
    ) -> Element<'static, Message> {
        let enabled = message.is_some();
        let button = button(
            text(label)
                .font(typography::ui_font())
                .size(self.px(typography::SUBTITLE)),
        )
        .padding([6, 14])
        .style(if enabled {
            crate::glass::glass(accent, text_color, 6.0)
        } else {
            crate::glass::glass(accent, muted, 6.0)
        });
        match message {
            Some(message) => button.on_press(message).into(),
            None => button.into(),
        }
    }

    fn slim_checkbox(
        &self,
        checked: bool,
        label: String,
        message: Option<Message>,
        accent: Color,
        text_color: Color,
        muted: Color,
    ) -> Element<'static, Message> {
        iced::widget::checkbox(checked)
            .label(label)
            .on_toggle_maybe(message.map(|message| move |_checked: bool| message.clone()))
            .size(16.0)
            .spacing(6.0)
            .text_size(self.px(typography::LABEL))
            .font(typography::ui_font())
            .style(slim_checkbox_style(accent, text_color, muted))
            .into()
    }

    fn slim_toggle_button(
        &self,
        label: String,
        message: Option<Message>,
        accent: Color,
        text_color: Color,
        muted: Color,
        selected: bool,
    ) -> Element<'static, Message> {
        let button = button(
            text(label)
                .font(typography::ui_font())
                .size(self.px(typography::LABEL))
                .color(if selected { text_color } else { muted }),
        )
        .padding([5, 10])
        .style(crate::glass::glass_selected(
            accent, text_color, 6.0, selected,
        ));
        match message {
            Some(message) => button.on_press(message).into(),
            None => button.into(),
        }
    }

    fn push_slim_progress(
        &self,
        card: &mut Vec<Element<'static, Message>>,
        muted: Color,
        text_color: Color,
    ) {
        let status = &self.slim_status;
        let show_progress = self.slim_running
            || self.slim_starting
            || self.slim_cancel_in_flight
            || self.slim_action_in_flight
            || status.total > 0
            || status.done > 0
            || status.last_error.is_some()
            || status.cancelled;
        if !show_progress {
            return;
        }
        let ratio = if status.total > 0 {
            (status.done as f32 / status.total as f32).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let operation = status
            .operation
            .as_deref()
            .or(self.slim_active_operation.as_deref());
        let state_label = if self.slim_running || self.slim_starting {
            match operation {
                Some("analyze") if self.slim_starting => "启动分析…",
                Some("analyze") if status.cancelled || self.slim_cancel_in_flight => {
                    "正在取消分析…"
                }
                Some("analyze") => "正在分析（只读）…",
                Some("apply") if status.cancelled || self.slim_cancel_in_flight => {
                    "正在取消并回滚…"
                }
                Some("apply") => "正在移出到隔离区…",
                Some("rollback") => "正在回滚…",
                Some("purge") => "正在清空隔离区（永久删除）…",
                Some("recovery") => "正在恢复未完成日志…",
                _ => "任务进行中…",
            }
        } else if self.slim_action_in_flight {
            "处理中…"
        } else if self.slim_planning {
            "正在生成计划…"
        } else if self.slim_purge_planning {
            "正在生成清空计划…"
        } else if status.cancelled {
            "上次任务已取消"
        } else if status.last_error.is_some() {
            "上次任务失败"
        } else {
            "上次任务"
        };
        let stage_text = if self.slim_running
            || self.slim_starting
            || status.stage.is_some()
            || status.operation.is_some()
        {
            format!(" · {}", slim_stage_label(status))
        } else {
            String::new()
        };
        let progress_label = if status.total > 0 {
            format!(
                "{state_label}{stage_text} · {}/{}（{:.0}%）",
                status.done,
                status.total,
                ratio * 100.0
            )
        } else {
            format!("{state_label}{stage_text} · 准备中…")
        };
        card.push(
            text(progress_label)
                .font(typography::ui_font())
                .size(self.px(typography::BODY))
                .color(text_color)
                .into(),
        );
        card.push(
            progress_bar(0.0..=1.0, ratio)
                .girth(Length::Fixed(8.0))
                .length(Length::Fill)
                .into(),
        );
        if let Some(current) = &status.current {
            card.push(
                text(format!("当前：{current}"))
                    .font(typography::ui_font())
                    .size(self.px(typography::LABEL))
                    .color(muted)
                    .into(),
            );
        }
        if status.moved > 0 || status.bytes > 0 {
            let last_state = status
                .last_journal
                .as_ref()
                .map(|journal| journal.state.as_str());
            let verb = if operation == Some("rollback")
                || (operation.is_none() && last_state == Some("rolled_back"))
            {
                "恢复"
            } else if operation == Some("purge")
                || (operation.is_none() && last_state == Some("purged"))
            {
                "永久删除"
            } else {
                "移出"
            };
            card.push(
                text(format!(
                    "已处理 {}/{} · 已{verb} {} 项 · 涉及 {}",
                    status.done,
                    status.total,
                    status.moved,
                    format_bytes(status.bytes),
                ))
                .font(typography::ui_font())
                .size(self.px(typography::LABEL))
                .color(muted)
                .into(),
            );
        }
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

    fn slim_plan_panel(
        &self,
        plan: &v1vid_core::api::SlimPlan,
        accent: Color,
        muted: Color,
        text_color: Color,
    ) -> Element<'static, Message> {
        let mut rows: Vec<Element<'static, Message>> = Vec::new();
        let summary_color = if plan.summary.conflicts > 0 || plan.token.is_empty() {
            ERROR_TEXT
        } else {
            text_color
        };
        let token = if plan.token.is_empty() {
            "（无）"
        } else {
            plan.token.as_str()
        };
        rows.push(
            text(format!(
                "移出计划：{} 个文件（{}）· 影响歌单条目 {} · 保留专辑条目 {}（清单更新 {}）· 冲突 {} · 计划令牌 {}",
                plan.summary.files,
                format_bytes(plan.summary.bytes),
                plan.summary.playlist_items,
                plan.summary.preserve_entries,
                plan.summary.manifest_updates,
                plan.summary.conflicts,
                token,
            ))
            .font(typography::ui_font())
            .size(self.px(typography::BODY))
            .color(summary_color)
            .into(),
        );
        rows.push(
            text(format!("隔离目录：{}", plan.quarantine_root))
                .font(typography::ui_font())
                .size(self.px(typography::CAPTION))
                .color(muted)
                .into(),
        );
        for entry in plan.entries.iter().take(8) {
            let reference = if let Some(manifest) = &entry.album_manifest {
                format!(
                    " · 引用清单：{}（{}，id={}）",
                    manifest,
                    if entry.manifest_exists {
                        "合并"
                    } else {
                        "新建"
                    },
                    entry.reference_id.as_deref().unwrap_or("—"),
                )
            } else {
                String::new()
            };
            rows.push(
                row![
                    text(format!(
                        "移出：{} → 保留：{} · {} · 影响歌单 {} 条{}",
                        entry.remove,
                        entry.keeper,
                        format_bytes(entry.size),
                        entry.playlist_items,
                        reference,
                    ))
                    .font(typography::ui_font())
                    .size(self.px(typography::CAPTION))
                    .color(text_color)
                    .width(Length::Fill)
                    .wrapping(iced::widget::text::Wrapping::WordOrGlyph),
                    self.copy_path_button(
                        "复制移出路径",
                        entry.remove.clone(),
                        accent,
                        text_color,
                        muted,
                    ),
                    self.copy_path_button(
                        "复制保留路径",
                        entry.keeper.clone(),
                        accent,
                        text_color,
                        muted,
                    ),
                ]
                .spacing(4)
                .align_y(Alignment::Center)
                .into(),
            );
        }
        if plan.entries.len() > 8 {
            rows.push(
                text(format!(
                    "…另有 {} 个移出条目；完整计划请用 `v1vid ctl slim plan ...` 查看。",
                    plan.entries.len().saturating_sub(8)
                ))
                .font(typography::ui_font())
                .size(self.px(typography::CAPTION))
                .color(muted)
                .into(),
            );
        }
        for conflict in plan.conflicts.iter().take(8) {
            rows.push(
                text(format!(
                    "冲突 {}：{}（{}）",
                    conflict.path, conflict.message, conflict.code
                ))
                .font(typography::ui_font())
                .size(self.px(typography::CAPTION))
                .color(ERROR_TEXT)
                .into(),
            );
        }
        if plan.conflicts.len() > 8 {
            rows.push(
                text(format!(
                    "…另有 {} 个冲突未显示，完整输出请用 `v1vid ctl slim plan`。",
                    plan.conflicts.len().saturating_sub(8)
                ))
                .font(typography::ui_font())
                .size(self.px(typography::CAPTION))
                .color(WARNING)
                .into(),
            );
        }
        if plan.summary.conflicts == 0 && plan.token.is_empty() {
            rows.push(
                text("计划没有冲突但没有可应用令牌；请重新生成计划。")
                    .font(typography::ui_font())
                    .size(self.px(typography::CAPTION))
                    .color(WARNING)
                    .into(),
            );
        }
        let (base, alpha) = self.panel_fill();
        container(column(rows).spacing(5))
            .width(Length::Fill)
            .padding(10)
            .style(crate::glass::glass_panel(base, accent, 8.0, alpha * 0.65))
            .into()
    }

    fn push_slim_result(
        &self,
        card: &mut Vec<Element<'static, Message>>,
        result: &v1vid_core::api::SlimResult,
        accent: Color,
        muted: Color,
        text_color: Color,
    ) {
        let busy = self.slim_busy();
        let summary = &result.summary;
        card.push(
            text(format!(
                "分析：扫描曲库 {} 首 · 分组 {} · 可建议移出 {}（约 {}）· 完全相同 {} · PCM 相同 {} · 同曲不同音质 {} · 跨专辑 {} · 硬链接 {} · 人工复核 {}",
                summary.tracks_scanned,
                summary.groups,
                summary.exact_files + summary.audio_identical + summary.same_song_variants,
                format_bytes(summary.bytes_reclaimable),
                summary.exact_files,
                summary.audio_identical,
                summary.same_song_variants,
                summary.cross_album,
                summary.hardlinks,
                summary.review,
            ))
            .font(typography::ui_font())
            .size(self.px(typography::BODY))
            .color(text_color)
            .into(),
        );
        card.push(
            text(format!(
                "跳过：引用 {} · CUE {} · 缺失 {} · 符号链接 {} · 无效 {} · 错误 {} · 指纹新计算 {} / 缓存命中 {} · 分析版本 {}",
                summary.skipped_reference,
                summary.skipped_cue,
                summary.skipped_missing,
                summary.skipped_symlink,
                summary.skipped_invalid,
                summary.errors,
                summary.fingerprints_computed,
                summary.fingerprints_cached,
                result.revision,
            ))
            .font(typography::ui_font())
            .size(self.px(typography::CAPTION))
            .color(muted)
            .into(),
        );
        for warning in result.warnings.iter().take(3) {
            card.push(
                text(format!("分析警告：{warning}"))
                    .font(typography::ui_font())
                    .size(self.px(typography::CAPTION))
                    .color(WARNING)
                    .into(),
            );
        }
        if result.groups.is_empty() {
            card.push(
                text("没有发现完全相同、同录音或需人工复核的分组。")
                    .font(typography::ui_font())
                    .size(self.px(typography::BODY))
                    .color(muted)
                    .into(),
            );
            return;
        }
        card.push(
            text("按分类折叠：点击分类展开/收起分组；分类右侧复选框可全选该类可移出项（保留项不会被勾选）。")
                .font(typography::ui_font())
                .size(self.px(typography::CAPTION))
                .color(muted)
                .into(),
        );
        let kinds = [
            SlimKind::ExactFile,
            SlimKind::AudioIdentical,
            SlimKind::SameSongVariant,
            SlimKind::CrossAlbum,
            SlimKind::Review,
            SlimKind::Hardlink,
        ];
        for kind in kinds {
            let groups: Vec<&SlimGroup> = result
                .groups
                .iter()
                .filter(|group| group.kind == kind)
                .collect();
            if groups.is_empty() {
                continue;
            }
            let suggested_files: usize = groups
                .iter()
                .filter(|group| {
                    self.slim_group_actionable(group) && self.slim_group_keeper(group).is_some()
                })
                .map(|group| group.entries.len().saturating_sub(1))
                .sum();
            let suggested_bytes: u64 = groups
                .iter()
                .filter(|group| {
                    self.slim_group_actionable(group) && self.slim_group_keeper(group).is_some()
                })
                .map(|group| group.bytes_reclaimable)
                .sum();
            let mut selected_paths: std::collections::HashSet<&str> =
                std::collections::HashSet::new();
            let mut selected_count = 0usize;
            let mut selected_bytes = 0u64;
            for group in &groups {
                for entry in &group.entries {
                    if self.slim_selected.contains(&entry.path)
                        && self.slim_entry_selectable(group, &entry.path)
                        && selected_paths.insert(entry.path.as_str())
                    {
                        selected_count = selected_count.saturating_add(1);
                        selected_bytes = selected_bytes.saturating_add(entry.size);
                    }
                }
            }
            let mut selectable_seen: std::collections::HashSet<&str> =
                std::collections::HashSet::new();
            let selectable_paths: Vec<&str> = groups
                .iter()
                .flat_map(|group| {
                    group
                        .entries
                        .iter()
                        .filter(|entry| self.slim_entry_selectable(group, &entry.path))
                        .map(|entry| entry.path.as_str())
                })
                .filter(|path| selectable_seen.insert(*path))
                .collect();
            let selectable_total = selectable_paths.len();
            let selectable_selected = selectable_paths
                .iter()
                .filter(|path| self.slim_selected.contains(**path))
                .count();
            let all_selectable_selected =
                selectable_total > 0 && selectable_selected == selectable_total;
            let mut summary = format!("{} · {} 组", slim_kind_label(kind), groups.len());
            match kind {
                SlimKind::ExactFile | SlimKind::AudioIdentical | SlimKind::SameSongVariant => {
                    if suggested_files > 0 {
                        summary.push_str(&format!(
                            " · 建议可移出 {} 项 / {}",
                            suggested_files,
                            format_bytes(suggested_bytes)
                        ));
                    } else {
                        summary.push_str(" · 暂无可移出项");
                    }
                }
                SlimKind::CrossAlbum => summary.push_str(" · 仅报告，需手动选边"),
                SlimKind::Review => summary.push_str(" · 仅人工复核"),
                SlimKind::Hardlink => summary.push_str(" · 不占额外空间"),
            }
            if selected_count > 0 {
                summary.push_str(&format!(
                    " · 已选 {} 项 / {}",
                    selected_count,
                    format_bytes(selected_bytes)
                ));
            }
            let open = self.slim_open_category == Some(kind);
            let label = format!(
                "{} {summary} · {}",
                if open { "▾" } else { "▸" },
                if open { "收起" } else { "展开" }
            );
            let label_color = if matches!(kind, SlimKind::Review | SlimKind::Hardlink) {
                muted
            } else if open {
                text_color
            } else {
                accent
            };
            let category_checkbox_label = if selectable_total == 0 {
                match kind {
                    SlimKind::CrossAlbum => "全选本类（先设保留）".to_string(),
                    SlimKind::Review | SlimKind::Hardlink => "本类不可移出".to_string(),
                    _ => "暂无可移出项".to_string(),
                }
            } else if all_selectable_selected {
                format!("取消全选本类（{selectable_total}）")
            } else if selectable_selected > 0 {
                format!("全选本类其余（{selectable_selected}/{selectable_total}）")
            } else {
                format!("全选本类（{selectable_total}）")
            };
            let category_checkbox = self.slim_checkbox(
                all_selectable_selected,
                category_checkbox_label,
                (!busy && selectable_total > 0).then_some(Message::SlimSelectKind(kind)),
                accent,
                text_color,
                muted,
            );
            card.push(
                row![
                    button(
                        text(label)
                            .font(typography::ui_font())
                            .size(self.px(typography::SUBTITLE))
                            .color(label_color),
                    )
                    .width(Length::Fill)
                    .padding([8, 12])
                    .style(crate::glass::glass_selected(accent, text_color, 8.0, open))
                    .on_press(Message::SlimToggleCategory(kind)),
                    category_checkbox,
                ]
                .spacing(8)
                .align_y(Alignment::Center)
                .into(),
            );
            if !open {
                continue;
            }
            for group in groups.iter().take(SLIM_GROUPS_PER_KIND_SHOWN) {
                card.push(self.slim_group_card(group, accent, muted, text_color));
            }
            if groups.len() > SLIM_GROUPS_PER_KIND_SHOWN {
                card.push(
                    text(format!(
                        "…另有 {} 组未显示；完整结果请用 `v1vid ctl slim result` 查看。",
                        groups.len() - SLIM_GROUPS_PER_KIND_SHOWN
                    ))
                    .font(typography::ui_font())
                    .size(self.px(typography::CAPTION))
                    .color(muted)
                    .into(),
                );
            }
        }
    }

    fn push_slim_quarantine(
        &self,
        card: &mut Vec<Element<'static, Message>>,
        accent: Color,
        muted: Color,
        text_color: Color,
    ) {
        let busy = self.slim_busy();
        let stopped = self.player.status == PlaybackStatus::Stopped;
        card.push(
            text("隔离区清空（永久删除，不可回滚）")
                .font(typography::ui_font())
                .size(self.px(typography::SUBTITLE))
                .color(accent)
                .into(),
        );
        if self.slim_quarantine_supported == Some(false) {
            card.push(
                text("当前 daemon 不支持隔离区清空（请更新或重启 daemon）")
                    .font(typography::ui_font())
                    .size(self.px(typography::CAPTION))
                    .color(ERROR_TEXT)
                    .into(),
            );
            return;
        }
        if let Some(error) = &self.slim_quarantine_error {
            card.push(
                text(format!("隔离区读取失败：{error}"))
                    .font(typography::ui_font())
                    .size(self.px(typography::CAPTION))
                    .color(WARNING)
                    .into(),
            );
        }

        if let Some(list) = &self.slim_quarantine {
            card.push(
                text(format!(
                    "隔离区占用：{} 个操作 · {} 个隔离文件 / {}（可清空 {} 个 / {}）",
                    list.operations.len(),
                    list.total_files,
                    format_bytes(list.total_bytes),
                    list.purgeable_files,
                    format_bytes(list.purgeable_bytes),
                ))
                .font(typography::ui_font())
                .size(self.px(typography::BODY))
                .color(text_color)
                .into(),
            );

            let can_refresh = !busy && !self.slim_quarantine_in_flight;
            let can_all = list.purgeable_files > 0
                && !busy
                && !self.slim_quarantine_in_flight
                && !self.slim_purge_planning;
            let all_label = if self.slim_purge_planning {
                "生成清空计划中…".to_string()
            } else {
                format!(
                    "预览清空全部可清空项（{} 文件 / {}）",
                    list.purgeable_files,
                    format_bytes(list.purgeable_bytes)
                )
            };
            card.push(
                row![
                    self.slim_action_button(
                        "刷新隔离区".into(),
                        can_refresh.then_some(Message::SlimQuarantineRefresh),
                        accent,
                        text_color,
                        muted,
                    ),
                    self.slim_toggle_button(
                        all_label,
                        can_all.then_some(Message::SlimPurgeAll),
                        accent,
                        text_color,
                        muted,
                        false,
                    ),
                ]
                .spacing(8)
                .align_y(Alignment::Center)
                .into(),
            );

            let visible: Vec<&v1vid_core::api::SlimQuarantineOperation> = list
                .operations
                .iter()
                .filter(|operation| {
                    operation.quarantined_files > 0
                        || matches!(operation.state.as_str(), "applied" | "purging")
                })
                .take(20)
                .collect();
            if visible.is_empty() {
                card.push(
                    text("隔离区没有待清空的隔离文件。")
                        .font(typography::ui_font())
                        .size(self.px(typography::CAPTION))
                        .color(muted)
                        .into(),
                );
            }
            for operation in &visible {
                let mut rows: Vec<Element<'static, Message>> = vec![
                    text(format!(
                        "{} · {} · 隔离文件 {} 个 / {} · 日志 {} 字节",
                        operation.id,
                        slim_quarantine_state_label(operation),
                        operation.quarantined_files,
                        format_bytes(operation.quarantined_bytes),
                        operation.bytes,
                    ))
                    .font(typography::ui_font())
                    .size(self.px(typography::LABEL))
                    .color(text_color)
                    .into(),
                ];
                if let Some(error) = &operation.error {
                    rows.push(
                        text(format!("日志错误：{error}"))
                            .font(typography::ui_font())
                            .size(self.px(typography::CAPTION))
                            .color(WARNING)
                            .into(),
                    );
                }
                for entry in operation.entries.iter().take(3) {
                    rows.push(
                        text(format!(
                            "隔离：{} · 原路径：{} · {} · {}",
                            entry.quarantine_path,
                            entry.remove_path,
                            format_bytes(entry.size),
                            slim_quarantine_entry_status_label(&entry.status),
                        ))
                        .font(typography::ui_font())
                        .size(self.px(typography::CAPTION))
                        .color(muted)
                        .into(),
                    );
                    rows.push(
                        row![
                            self.copy_path_button(
                                "复制隔离路径",
                                entry.quarantine_path.clone(),
                                accent,
                                text_color,
                                muted,
                            ),
                            self.copy_path_button(
                                "复制原路径",
                                entry.remove_path.clone(),
                                accent,
                                text_color,
                                muted,
                            ),
                        ]
                        .spacing(4)
                        .into(),
                    );
                }
                if operation.entries.len() > 3 {
                    rows.push(
                        text(format!(
                            "…另有 {} 个隔离条目",
                            operation.entries.len().saturating_sub(3)
                        ))
                        .font(typography::ui_font())
                        .size(self.px(typography::CAPTION))
                        .color(muted)
                        .into(),
                    );
                }
                if operation.purgeable {
                    let can_preview = !busy && !self.slim_quarantine_in_flight;
                    rows.push(self.slim_toggle_button(
                        "预览清空此项".into(),
                        can_preview.then(|| Message::SlimPurgeOperation(operation.id.clone())),
                        accent,
                        text_color,
                        muted,
                        false,
                    ));
                } else if operation.state == "purging" {
                    rows.push(
                        text("清空未完成：daemon 恢复时会重新校验剩余隔离文件后继续；若文件已变化则保留并报错。")
                            .font(typography::ui_font())
                            .size(self.px(typography::CAPTION))
                            .color(WARNING)
                            .into(),
                    );
                } else if operation.state == "applied" && operation.quarantined_files > 0 {
                    rows.push(
                        text("存在缺失、变化或非普通隔离文件，不能永久清空；请先处理冲突。")
                            .font(typography::ui_font())
                            .size(self.px(typography::CAPTION))
                            .color(WARNING)
                            .into(),
                    );
                }
                let (base, alpha) = self.panel_fill();
                card.push(
                    container(column(rows).spacing(4))
                        .width(Length::Fill)
                        .padding(8)
                        .style(crate::glass::glass_panel(base, accent, 8.0, alpha * 0.5))
                        .into(),
                );
            }
            if list.operations.len() > visible.len() {
                card.push(
                    text(format!(
                        "…另有 {} 个历史日志未显示；完整列表请用 `v1vid ctl slim quarantine list` 查看。",
                        list.operations.len().saturating_sub(visible.len())
                    ))
                    .font(typography::ui_font())
                    .size(self.px(typography::CAPTION))
                    .color(muted)
                    .into(),
                );
            }
        } else if self.slim_quarantine_in_flight {
            card.push(
                text("正在读取隔离区占用…")
                    .font(typography::ui_font())
                    .size(self.px(typography::CAPTION))
                    .color(muted)
                    .into(),
            );
        } else if self.slim_quarantine_error.is_none() {
            card.push(
                text("隔离区列表尚未加载。")
                    .font(typography::ui_font())
                    .size(self.px(typography::CAPTION))
                    .color(muted)
                    .into(),
            );
        }

        if self.slim_purge_planning {
            card.push(
                text("正在校验隔离文件路径/大小/SHA-256 并生成清空计划…")
                    .font(typography::ui_font())
                    .size(self.px(typography::CAPTION))
                    .color(muted)
                    .into(),
            );
        }
        if let Some(plan) = &self.slim_purge_plan {
            let mut rows: Vec<Element<'static, Message>> = Vec::new();
            let invalid = plan.summary.conflicts > 0 || plan.token.is_empty();
            let summary_color = if invalid { ERROR_TEXT } else { text_color };
            let token = if plan.token.is_empty() {
                "（无）"
            } else {
                plan.token.as_str()
            };
            rows.push(
                text(format!(
                    "清空计划：{} 个操作 · {} 个文件（{}）· 冲突 {} · 令牌 {}",
                    plan.summary.operations,
                    plan.summary.files,
                    format_bytes(plan.summary.bytes),
                    plan.summary.conflicts,
                    token,
                ))
                .font(typography::ui_font())
                .size(self.px(typography::BODY))
                .color(summary_color)
                .into(),
            );
            rows.push(
                text("警告：确认后会永久删除隔离文件且无法回滚，原曲目不会恢复。")
                    .font(typography::ui_font())
                    .size(self.px(typography::CAPTION))
                    .color(ERROR_TEXT)
                    .into(),
            );
            rows.push(
                text(format!(
                    "操作日志：{} · 隔离目录：{}",
                    plan.ids.join(", "),
                    plan.quarantine_root
                ))
                .font(typography::ui_font())
                .size(self.px(typography::CAPTION))
                .color(muted)
                .into(),
            );
            for entry in plan.entries.iter().take(8) {
                rows.push(
                    text(format!(
                        "永久删除：{} · 原路径：{} · {}",
                        entry.quarantine_path,
                        entry.remove_path,
                        format_bytes(entry.size),
                    ))
                    .font(typography::ui_font())
                    .size(self.px(typography::CAPTION))
                    .color(text_color)
                    .into(),
                );
                rows.push(
                    row![
                        self.copy_path_button(
                            "复制隔离路径",
                            entry.quarantine_path.clone(),
                            accent,
                            text_color,
                            muted,
                        ),
                        self.copy_path_button(
                            "复制原路径",
                            entry.remove_path.clone(),
                            accent,
                            text_color,
                            muted,
                        ),
                    ]
                    .spacing(4)
                    .into(),
                );
            }
            if plan.entries.len() > 8 {
                rows.push(
                    text(format!(
                        "…另有 {} 个待删除隔离文件",
                        plan.entries.len().saturating_sub(8)
                    ))
                    .font(typography::ui_font())
                    .size(self.px(typography::CAPTION))
                    .color(muted)
                    .into(),
                );
            }
            for conflict in plan.conflicts.iter().take(8) {
                rows.push(
                    text(format!(
                        "清空冲突 {}：{}（{}）",
                        conflict.path, conflict.message, conflict.code
                    ))
                    .font(typography::ui_font())
                    .size(self.px(typography::CAPTION))
                    .color(ERROR_TEXT)
                    .into(),
                );
            }
            if plan.conflicts.len() > 8 {
                rows.push(
                    text(format!(
                        "…另有 {} 个冲突未显示，完整输出请用 `v1vid ctl slim quarantine plan` 查看。",
                        plan.conflicts.len().saturating_sub(8)
                    ))
                    .font(typography::ui_font())
                    .size(self.px(typography::CAPTION))
                    .color(WARNING)
                    .into(),
                );
            }
            let valid = !invalid && plan.summary.files > 0;
            let can_confirm = valid && !busy && stopped && !self.slim_quarantine_in_flight;
            let confirm_label = if self.slim_action_in_flight {
                "提交中…"
            } else if self.slim_purge_armed {
                "再次点击确认永久删除"
            } else {
                "永久删除（不可回滚）"
            };
            rows.push(
                row![
                    self.slim_action_button(
                        "取消预览".into(),
                        (!busy).then_some(Message::SlimPurgeClearPlan),
                        accent,
                        text_color,
                        muted,
                    ),
                    self.slim_toggle_button(
                        confirm_label.into(),
                        can_confirm.then_some(Message::SlimPurgeApply),
                        accent,
                        text_color,
                        muted,
                        self.slim_purge_armed,
                    ),
                ]
                .spacing(8)
                .align_y(Alignment::Center)
                .into(),
            );
            if !stopped {
                rows.push(
                    text("正在播放：停止播放后才能确认永久删除隔离文件。")
                        .font(typography::ui_font())
                        .size(self.px(typography::CAPTION))
                        .color(WARNING)
                        .into(),
                );
            } else if invalid {
                rows.push(
                    text("清空计划存在冲突或没有可删文件；请按冲突处理后重新预览。")
                        .font(typography::ui_font())
                        .size(self.px(typography::CAPTION))
                        .color(WARNING)
                        .into(),
                );
            } else if !self.slim_purge_armed {
                rows.push(
                    text("点击「永久删除（不可回滚）」后还需再点击一次确认；可先「取消预览」。")
                        .font(typography::ui_font())
                        .size(self.px(typography::CAPTION))
                        .color(muted)
                        .into(),
                );
            }
            let (base, alpha) = self.panel_fill();
            card.push(
                container(column(rows).spacing(5))
                    .width(Length::Fill)
                    .padding(10)
                    .style(crate::glass::glass_panel(base, accent, 8.0, alpha * 0.65))
                    .into(),
            );
        }
        card.push(
            text("永久清空只删除隔离区中的原样副本，不影响保留曲目与曲库记录；确认前会逐项校验路径、大小与 SHA-256，文件变化会被拒绝。")
                .font(typography::ui_font())
                .size(self.px(typography::CAPTION))
                .color(muted)
                .into(),
        );
    }

    fn slim_group_card(
        &self,
        group: &SlimGroup,
        accent: Color,
        muted: Color,
        text_color: Color,
    ) -> Element<'static, Message> {
        let busy = self.slim_busy();
        let actionable = self.slim_group_actionable(group);
        let keeper = self.slim_group_keeper(group);
        let mut rows: Vec<Element<'static, Message>> = Vec::new();
        let estimate = if group.bytes_reclaimable > 0 {
            format!("预计可移出 {}", format_bytes(group.bytes_reclaimable))
        } else {
            "仅报告/不可移出".to_string()
        };
        rows.push(
            text(format!(
                "{} · {} · 置信度 {} · {} 项 · {}",
                group.id,
                slim_kind_label(group.kind),
                slim_confidence_label(group.confidence),
                group.entries.len(),
                estimate,
            ))
            .font(typography::ui_font())
            .size(self.px(typography::BODY))
            .color(text_color)
            .into(),
        );

        if !group.reasons.is_empty() {
            let detail = group
                .reasons
                .iter()
                .take(4)
                .map(|note| {
                    if note.detail.is_empty() {
                        note.code.clone()
                    } else {
                        note.detail.clone()
                    }
                })
                .collect::<Vec<_>>()
                .join("；");
            rows.push(
                text(format!("依据：{detail}"))
                    .font(typography::ui_font())
                    .size(self.px(typography::CAPTION))
                    .color(muted)
                    .into(),
            );
        }
        for conflict in group.conflicts.iter().take(5) {
            let detail = if conflict.detail.is_empty() {
                conflict.code.as_str()
            } else {
                conflict.detail.as_str()
            };
            rows.push(
                text(format!("冲突/警告：{detail}"))
                    .font(typography::ui_font())
                    .size(self.px(typography::CAPTION))
                    .color(WARNING)
                    .into(),
            );
        }
        if group.conflicts.len() > 5 {
            rows.push(
                text(format!(
                    "…另有 {} 条冲突/警告",
                    group.conflicts.len().saturating_sub(5)
                ))
                .font(typography::ui_font())
                .size(self.px(typography::CAPTION))
                .color(WARNING)
                .into(),
            );
        }

        if actionable {
            if group.kind == SlimKind::CrossAlbum && keeper.is_none() {
                rows.push(
                    text("跨专辑重复默认只报告：请先手动指定保留项，再选择要移出的其他文件。")
                        .font(typography::ui_font())
                        .size(self.px(typography::CAPTION))
                        .color(WARNING)
                        .into(),
                );
            }
            if keeper.is_some() {
                let selectable: Vec<&str> = group
                    .entries
                    .iter()
                    .filter(|entry| self.slim_entry_selectable(group, &entry.path))
                    .map(|entry| entry.path.as_str())
                    .collect();
                if !selectable.is_empty() {
                    let all_selected = selectable
                        .iter()
                        .all(|path| self.slim_selected.contains(*path));
                    let bulk_label = if all_selected {
                        format!("取消本组其余项（{}）", selectable.len())
                    } else {
                        format!("选择本组其余项（{}）", selectable.len())
                    };
                    rows.push(self.slim_checkbox(
                        all_selected,
                        bulk_label,
                        (!busy).then_some(Message::SlimSelectGroup {
                            group_id: group.id.clone(),
                        }),
                        accent,
                        text_color,
                        muted,
                    ));
                }
            }
        } else if !group.conflicts.is_empty() {
            rows.push(
                text("存在冲突证据：整组仅展示，不可移出。")
                    .font(typography::ui_font())
                    .size(self.px(typography::CAPTION))
                    .color(WARNING)
                    .into(),
            );
        } else if group.kind == SlimKind::Hardlink {
            rows.push(
                text("硬链接指向同一文件，不占用额外空间，不按重复副本处理。")
                    .font(typography::ui_font())
                    .size(self.px(typography::CAPTION))
                    .color(muted)
                    .into(),
            );
        } else if group.kind == SlimKind::Review {
            rows.push(
                text("需人工复核：仅只读展示，本工具不允许移出该组。")
                    .font(typography::ui_font())
                    .size(self.px(typography::CAPTION))
                    .color(muted)
                    .into(),
            );
        }

        for entry in &group.entries {
            let title = if entry.title.trim().is_empty() {
                std::path::Path::new(&entry.path)
                    .file_name()
                    .and_then(|name| name.to_str())
                    .unwrap_or("未知标题")
                    .to_string()
            } else {
                entry.title.clone()
            };
            let artist = if entry.artist.trim().is_empty() {
                "未知艺术家"
            } else {
                entry.artist.as_str()
            };
            let album = if entry.album.trim().is_empty() {
                "未知专辑"
            } else {
                entry.album.as_str()
            };
            let quality = slim_entry_quality(entry);
            let mut detail = format!(
                "{} — {} · {} · {} · {}",
                title,
                artist,
                album,
                format_ms(entry.duration_ms),
                format_bytes(entry.size),
            );
            if !quality.is_empty() {
                detail.push_str(" · ");
                detail.push_str(&quality);
            }
            let is_manual_keeper = group.kind == SlimKind::CrossAlbum
                && keeper.as_deref() == Some(entry.path.as_str());
            let kept_elsewhere = keeper.as_deref() != Some(entry.path.as_str())
                && self.slim_path_is_keeper(&entry.path);
            if is_manual_keeper || entry.keeper {
                let label = if is_manual_keeper {
                    "【已选保留（手动）】"
                } else {
                    "【建议保留】"
                };
                detail.push(' ');
                detail.push_str(label);
            } else if kept_elsewhere {
                detail.push_str(" 【其他分组保留项，不可移出】");
            }
            rows.push(
                text(detail)
                    .font(typography::ui_font())
                    .size(self.px(typography::LABEL))
                    .color(if is_manual_keeper || entry.keeper || kept_elsewhere {
                        accent
                    } else {
                        text_color
                    })
                    .into(),
            );
            rows.push(
                row![
                    text(entry.path.clone())
                        .font(typography::ui_font())
                        .size(self.px(typography::CAPTION))
                        .color(muted)
                        .width(Length::Fill)
                        .wrapping(iced::widget::text::Wrapping::WordOrGlyph),
                    self.copy_path_button(
                        "复制路径",
                        entry.path.clone(),
                        accent,
                        text_color,
                        muted,
                    ),
                ]
                .spacing(6)
                .align_y(Alignment::Center)
                .into(),
            );
            if let Some(hint) = &entry.quality_hint {
                rows.push(
                    text(format!("质量提示：{hint}"))
                        .font(typography::ui_font())
                        .size(self.px(typography::CAPTION))
                        .color(WARNING)
                        .into(),
                );
            }
            let mut controls: Vec<Element<'static, Message>> = Vec::new();
            if actionable {
                if group.kind == SlimKind::CrossAlbum {
                    let is_selected_keeper = keeper.as_deref() == Some(entry.path.as_str());
                    controls.push(self.slim_toggle_button(
                        if is_selected_keeper {
                            "当前保留".into()
                        } else {
                            "设为保留".into()
                        },
                        (!busy).then_some(Message::SlimChooseKeeper {
                            group_id: group.id.clone(),
                            path: entry.path.clone(),
                        }),
                        accent,
                        text_color,
                        muted,
                        is_selected_keeper,
                    ));
                }
                if self.slim_entry_selectable(group, &entry.path) {
                    let selected = self.slim_selected.contains(&entry.path);
                    controls.push(self.slim_checkbox(
                        selected,
                        if selected {
                            "已选移出此文件".into()
                        } else {
                            "移出此文件".into()
                        },
                        (!busy).then_some(Message::SlimToggleRemove {
                            group_id: group.id.clone(),
                            path: entry.path.clone(),
                        }),
                        accent,
                        text_color,
                        muted,
                    ));
                } else if kept_elsewhere {
                    controls.push(self.slim_checkbox(
                        false,
                        "其他分组保留项（不可移出）".into(),
                        None,
                        accent,
                        text_color,
                        muted,
                    ));
                }
            }
            if !controls.is_empty() {
                rows.push(row(controls).spacing(6).align_y(Alignment::Center).into());
            }
        }

        let (base, alpha) = self.panel_fill();
        container(column(rows).spacing(4))
            .width(Length::Fill)
            .padding(10)
            .style(crate::glass::glass_panel(base, accent, 8.0, alpha * 0.55))
            .into()
    }
}

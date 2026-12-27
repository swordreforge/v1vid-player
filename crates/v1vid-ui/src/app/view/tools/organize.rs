//! Classification-based organize tool card.

use super::*;

impl App {
    pub(super) fn organize_tool_card(
        &self,
        accent: Color,
        muted: Color,
    ) -> Element<'static, Message> {
        let text_color = self.text_color();
        let status = &self.organize_status;
        let plan = self.organize_plan.as_ref();
        let stopped = self.player.status == PlaybackStatus::Stopped;

        let mut card: Vec<Element<'static, Message>> = vec![
            row![
                text("按分类整理文件")
                    .font(typography::ui_font())
                    .size(self.px(typography::TITLE))
                    .color(accent),
                text("整张专辑 · 先预览再确认 · 可回滚")
                    .font(typography::ui_font())
                    .size(self.px(typography::CAPTION))
                    .color(muted),
            ]
            .spacing(10)
            .align_y(Alignment::Center)
            .into(),
        ];

        if let Some(error) = &self.organize_error {
            card.push(
                text(format!("整理状态错误：{error}"))
                    .font(typography::ui_font())
                    .size(self.px(typography::CAPTION))
                    .color(ERROR_TEXT)
                    .into(),
            );
        }
        if self.organize_supported.is_none() && self.organize_error.is_none() {
            card.push(
                text("正在读取整理状态…")
                    .font(typography::ui_font())
                    .size(self.px(typography::CAPTION))
                    .color(muted)
                    .into(),
            );
        }
        if !stopped {
            card.push(
                text("播放中：停止播放后才能确认移动或回滚。")
                    .font(typography::ui_font())
                    .size(self.px(typography::CAPTION))
                    .color(WARNING)
                    .into(),
            );
        }

        let busy = self.organize_running
            || self.organize_planning
            || self.organize_action_in_flight
            || self.organize_archive_in_flight;
        let preview_label = if self.organize_planning {
            "生成计划中…"
        } else if plan.is_some() {
            "重新预览"
        } else {
            "预览移动计划"
        };
        let preview_button = button(
            text(preview_label)
                .font(typography::ui_font())
                .size(self.px(typography::SUBTITLE)),
        )
        .padding([6, 14])
        .style(crate::glass::glass(accent, text_color, 6.0));
        let preview_button = if busy {
            preview_button
        } else {
            preview_button.on_press(Message::OrganizePreview)
        };

        let can_apply = plan.is_some_and(|plan| {
            plan.summary.movable > 0 && plan.summary.conflicts == 0 && plan.space_ok
        }) && !busy
            && stopped;
        let apply_label = if self.organize_action_in_flight && !self.organize_running {
            "处理中…"
        } else {
            "确认移动"
        };
        let apply_button = button(
            text(apply_label)
                .font(typography::ui_font())
                .size(self.px(typography::SUBTITLE)),
        )
        .padding([6, 14])
        .style(crate::glass::glass(accent, text_color, 6.0));
        let apply_button = if can_apply {
            apply_button.on_press(Message::OrganizeApply)
        } else {
            apply_button
        };

        let mut actions = row![preview_button, apply_button]
            .spacing(8)
            .align_y(Alignment::Center);

        if status.rollback_journal.is_some() || self.organize_rollback_armed {
            let rollback_label = if self.organize_rollback_armed {
                "再次点击确认回滚"
            } else {
                "回滚上次移动"
            };
            let can_rollback = status.rollback_journal.is_some() && !busy && stopped;
            let rollback_button = button(
                text(rollback_label)
                    .font(typography::ui_font())
                    .size(self.px(typography::SUBTITLE)),
            )
            .padding([6, 14])
            .style(crate::glass::glass_selected(
                accent,
                text_color,
                6.0,
                self.organize_rollback_armed,
            ));
            actions = actions.push(if can_rollback {
                rollback_button.on_press(Message::OrganizeRollback)
            } else {
                rollback_button
            });
        }

        if status.rollback_journal.is_some()
            || self.organize_archive_armed
            || self.organize_archive_in_flight
        {
            let archive_label = if self.organize_archive_in_flight {
                "归档中…"
            } else if self.organize_archive_armed {
                "再次点击确认归档"
            } else {
                "归档旧日志（放弃回滚）"
            };
            let can_archive =
                status.rollback_journal.is_some() && !busy && !self.organize_archive_in_flight;
            let archive_button = button(
                text(archive_label)
                    .font(typography::ui_font())
                    .size(self.px(typography::SUBTITLE)),
            )
            .padding([6, 14])
            .style(crate::glass::glass_selected(
                accent,
                text_color,
                6.0,
                self.organize_archive_armed,
            ));
            actions = actions.push(if can_archive {
                archive_button.on_press(Message::OrganizeArchive)
            } else {
                archive_button
            });
        }

        let refresh_button = button(
            text("刷新状态")
                .font(typography::ui_font())
                .size(self.px(typography::SUBTITLE)),
        )
        .padding([6, 14])
        .style(crate::glass::glass(accent, muted, 6.0));
        let refresh_button = if self.organize_status_in_flight || self.organize_running {
            refresh_button
        } else {
            refresh_button.on_press(Message::OrganizeRefresh)
        };
        actions = actions.push(refresh_button);
        card.push(actions.into());
        if status.rollback_journal.is_some()
            || self.organize_archive_armed
            || self.organize_archive_in_flight
        {
            card.push(
                text("已应用整理日志仍可回滚，但会保守阻止曲库瘦身移出相关文件；如不再需要回滚，可「归档旧日志」将其 JSON 移入 organize/archive/（归档后 v1vid 不能再回滚这些旧操作，不影响当前文件与标签）。")
                    .font(typography::ui_font())
                    .size(self.px(typography::CAPTION))
                    .color(muted)
                    .into(),
            );
        }

        if let Some(plan) = plan {
            let summary_color = if plan.summary.conflicts > 0 {
                ERROR_TEXT
            } else {
                text_color
            };
            let summary_line = if plan.mode == v1vid_core::api::OrganizeMode::Album {
                format!(
                    "专辑计划：可移动 {} 个专辑（{} 个文件，{}）· 跳过 {} · 冲突 {} · 计划令牌 {}",
                    plan.summary.movable,
                    plan.summary.files,
                    format_bytes(plan.summary.bytes),
                    plan.summary.skipped,
                    plan.summary.conflicts,
                    plan.token,
                )
            } else {
                format!(
                    "计划：可移动 {} 首（{} 个文件，{}）· 跳过 {} · 冲突 {} · 计划令牌 {}",
                    plan.summary.movable,
                    plan.summary.files,
                    format_bytes(plan.summary.bytes),
                    plan.summary.skipped,
                    plan.summary.conflicts,
                    plan.token,
                )
            };
            card.push(
                text(summary_line)
                    .font(typography::ui_font())
                    .size(self.px(typography::BODY))
                    .color(summary_color)
                    .into(),
            );
            if !plan.space_ok
                && let Some(error) = &plan.space_error
            {
                card.push(
                    text(error.clone())
                        .font(typography::ui_font())
                        .size(self.px(typography::CAPTION))
                        .color(WARNING)
                        .into(),
                );
            }

            let conflicts: Vec<&v1vid_core::api::OrganizePlanEntry> = plan
                .entries
                .iter()
                .filter(|entry| entry.action == OrganizeAction::Conflict)
                .take(5)
                .collect();
            for entry in conflicts {
                card.push(
                    text(format!(
                        "冲突 {}：{}",
                        entry.source,
                        entry.reason.as_deref().unwrap_or("冲突")
                    ))
                    .font(typography::ui_font())
                    .size(self.px(typography::CAPTION))
                    .color(ERROR_TEXT)
                    .into(),
                );
            }
            if plan.summary.movable == 0 && plan.summary.conflicts == 0 {
                card.push(
                    text("没有可移动的专辑；待人工确认的专辑在「人工分类」页签处理。")
                        .font(typography::ui_font())
                        .size(self.px(typography::CAPTION))
                        .color(muted)
                        .into(),
                );
            }
        } else {
            card.push(
                text("点击「预览移动计划」检查可移动专辑与冲突，不会改动文件。")
                    .font(typography::ui_font())
                    .size(self.px(typography::CAPTION))
                    .color(muted)
                    .into(),
            );
        }

        let show_progress = self.organize_running
            || self.organize_action_in_flight
            || status.done > 0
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
            let state_label = if self.organize_running {
                match status.operation.as_deref() {
                    Some("verify") => "正在校验计划…",
                    Some("rollback") => "正在回滚…",
                    _ => "正在移动…",
                }
            } else if self.organize_action_in_flight {
                "启动中…"
            } else if status.last_error.is_some() {
                "上次任务失败"
            } else {
                "上次任务"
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
            let verb = if status.operation.as_deref() == Some("rollback") {
                "恢复"
            } else {
                "移动"
            };
            card.push(
                text(format!(
                    "已处理 {}/{} · 已{verb} {} 项 · 错误 {}",
                    status.done, status.total, status.moved, status.errors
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

        if let Some(journal) = &status.last_journal {
            card.push(
                text(format!(
                    "最近日志：{} · {} 项 · {} 个曲目 · {}",
                    journal.id,
                    journal.files,
                    journal.tracks,
                    journal_state_label(journal),
                ))
                .font(typography::ui_font())
                .size(self.px(typography::CAPTION))
                .color(muted)
                .into(),
            );
        }

        card.push(
            text(format!(
                "整张专辑移动到 人声 / 纯音乐；停止播放后确认计划。日志：{}",
                self.data_dir.join("organize").display()
            ))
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

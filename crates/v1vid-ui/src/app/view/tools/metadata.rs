//! Metadata completion tool panel.

use super::*;

impl App {
    pub(super) fn metadata_tool_panel(
        &self,
        accent: Color,
        muted: Color,
    ) -> Element<'static, Message> {
        let text_color = self.text_color();
        let status = &self.metadata_status;
        let plan = self.metadata_plan.as_ref();
        let stopped = self.player.status == PlaybackStatus::Stopped;

        let mut card: Vec<Element<'static, Message>> = vec![
            row![
                text("元数据补全")
                    .font(typography::ui_font())
                    .size(self.px(typography::TITLE))
                    .color(accent),
                text("默认只用本地事实 · 先预览再确认 · 可回滚")
                    .font(typography::ui_font())
                    .size(self.px(typography::CAPTION))
                    .color(muted),
            ]
            .spacing(10)
            .align_y(Alignment::Center)
            .into(),
        ];

        if self.metadata_supported == Some(false) {
            card.push(
                text("当前 daemon 不支持元数据补全（请更新或重启 daemon）")
                    .font(typography::ui_font())
                    .size(self.px(typography::SUBTITLE))
                    .color(ERROR_TEXT)
                    .into(),
            );
            let (base, alpha) = self.panel_fill();
            return container(column(card).spacing(10))
                .width(Length::Fill)
                .padding(16)
                .style(crate::glass::glass_panel(base, accent, 12.0, alpha))
                .into();
        }
        if let Some(error) = &self.metadata_error {
            card.push(
                text(format!("元数据操作错误：{error}"))
                    .font(typography::ui_font())
                    .size(self.px(typography::CAPTION))
                    .color(ERROR_TEXT)
                    .into(),
            );
        }
        if let Some(error) = &self.metadata_status_error {
            card.push(
                text(format!("状态读取失败（将重试）：{error}"))
                    .font(typography::ui_font())
                    .size(self.px(typography::CAPTION))
                    .color(WARNING)
                    .into(),
            );
        }
        if self.metadata_supported.is_none()
            && self.metadata_error.is_none()
            && self.metadata_status_error.is_none()
            && !self.metadata_status_in_flight
        {
            card.push(
                text("正在读取元数据补全状态…")
                    .font(typography::ui_font())
                    .size(self.px(typography::CAPTION))
                    .color(muted)
                    .into(),
            );
        }
        if !stopped {
            card.push(
                text("播放中：停止播放后才能确认写入或回滚。")
                    .font(typography::ui_font())
                    .size(self.px(typography::CAPTION))
                    .color(WARNING)
                    .into(),
            );
        }

        let busy = self.metadata_running
            || self.metadata_planning
            || self.metadata_inventory_in_flight
            || self.metadata_action_in_flight
            || self.metadata_archive_in_flight
            || status.planning;
        let option_button = |label: String,
                             selected: bool,
                             on: bool,
                             message: Message|
         -> Element<'static, Message> {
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
            if on {
                button.on_press(message).into()
            } else {
                button.into()
            }
        };
        let online_label = if self.metadata_online {
            "联网检索：开".to_string()
        } else {
            "联网检索：关（仅本地）".to_string()
        };
        let sidecar_label = if self.metadata_sidecar {
            "写入 cover.jpg：开".to_string()
        } else {
            "写入 cover.jpg：关".to_string()
        };
        card.push(
            row![
                option_button(
                    online_label,
                    self.metadata_online,
                    !busy,
                    Message::MetadataToggleOnline,
                ),
                option_button(
                    sidecar_label,
                    self.metadata_sidecar,
                    !busy,
                    Message::MetadataToggleSidecar,
                ),
            ]
            .spacing(8)
            .align_y(Alignment::Center)
            .into(),
        );
        card.push(
            text("只补全空白字段，不覆盖已有标签/封面；联网检索会请求 Deezer / iTunes / QQ 音乐。")
                .font(typography::ui_font())
                .size(self.px(typography::CAPTION))
                .color(muted)
                .into(),
        );

        let inventory_label = if self.metadata_inventory_in_flight {
            "盘点中…"
        } else if self.metadata_inventory.is_some() {
            "重新盘点"
        } else {
            "盘点缺口"
        };
        let inventory_button = button(
            text(inventory_label)
                .font(typography::ui_font())
                .size(self.px(typography::SUBTITLE)),
        )
        .padding([6, 14])
        .style(crate::glass::glass(accent, muted, 6.0));
        let inventory_button = if busy {
            inventory_button
        } else {
            inventory_button.on_press(Message::MetadataInventoryRequested)
        };

        let preview_label = if self.metadata_planning {
            if self.metadata_online {
                "联网预览中…"
            } else {
                "生成计划中…"
            }
        } else if plan.is_some() {
            "重新预览"
        } else {
            "生成补全计划"
        };
        let preview_button = button(
            text(preview_label)
                .font(typography::ui_font())
                .size(self.px(typography::SUBTITLE)),
        )
        .padding([6, 14])
        .style(crate::glass::glass(accent, text_color, 6.0));
        let preview_button = if busy || self.metadata_supported == Some(false) {
            preview_button
        } else {
            preview_button.on_press(Message::MetadataPreview)
        };

        let has_work =
            plan.is_some_and(|plan| plan.summary.changed_files > 0 || plan.summary.covers > 0);
        let can_apply = has_work && !busy && stopped;
        let apply_label = if self.metadata_action_in_flight && !self.metadata_running {
            "处理中…"
        } else {
            "确认写入"
        };
        let apply_button = button(
            text(apply_label)
                .font(typography::ui_font())
                .size(self.px(typography::SUBTITLE)),
        )
        .padding([6, 14])
        .style(if can_apply {
            crate::glass::glass(accent, text_color, 6.0)
        } else {
            crate::glass::glass(accent, muted, 6.0)
        });
        let apply_button = if can_apply {
            apply_button.on_press(Message::MetadataApply)
        } else {
            apply_button
        };

        let mut actions = row![inventory_button, preview_button, apply_button]
            .spacing(8)
            .align_y(Alignment::Center);
        if status.rollback_journal.is_some() || self.metadata_rollback_armed {
            let rollback_label = if self.metadata_rollback_armed {
                "再次点击确认回滚"
            } else {
                "回滚上次写入"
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
                self.metadata_rollback_armed,
            ));
            actions = actions.push(if can_rollback {
                rollback_button.on_press(Message::MetadataRollback)
            } else {
                rollback_button
            });
        }
        if status.rollback_journal.is_some()
            || self.metadata_archive_armed
            || self.metadata_archive_in_flight
        {
            let archive_label = if self.metadata_archive_in_flight {
                "归档中…"
            } else if self.metadata_archive_armed {
                "再次点击确认归档"
            } else {
                "归档旧日志（放弃回滚）"
            };
            let can_archive =
                status.rollback_journal.is_some() && !busy && !self.metadata_archive_in_flight;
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
                self.metadata_archive_armed,
            ));
            actions = actions.push(if can_archive {
                archive_button.on_press(Message::MetadataArchive)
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
        let refresh_button = if self.metadata_status_in_flight || self.metadata_running {
            refresh_button
        } else {
            refresh_button.on_press(Message::MetadataRefresh)
        };
        actions = actions.push(refresh_button);
        card.push(actions.into());
        if status.rollback_journal.is_some()
            || self.metadata_archive_armed
            || self.metadata_archive_in_flight
        {
            card.push(
                text("已应用元数据日志仍可回滚，但会保守阻止曲库瘦身移出相关文件；如不再需要回滚，可「归档旧日志」将其 JSON 移入 metadata/archive/（归档后 v1vid 不能再回滚这些旧操作，不影响当前文件与标签）。")
                    .font(typography::ui_font())
                    .size(self.px(typography::CAPTION))
                    .color(muted)
                    .into(),
            );
        }

        let scanning =
            self.metadata_planning || self.metadata_inventory_in_flight || status.planning;
        let (readiness, readiness_color) = if scanning {
            (
                "正在处理：请查看下方总进度与当前阶段进度。".to_string(),
                muted,
            )
        } else if self.metadata_running || self.metadata_action_in_flight {
            ("元数据写入/回滚进行中：请查看下方进度。".to_string(), muted)
        } else if let Some(plan) = plan {
            if plan.summary.changed_files == 0 && plan.summary.covers == 0 {
                (
                    format!(
                        "计划已生成，但没有可写入项；确认写入保持禁用。跳过 {}（低分/歧义/无缺失/不支持），歧义 {}，不支持 {}。",
                        plan.summary.skipped, plan.summary.ambiguous, plan.summary.unsupported
                    ),
                    WARNING,
                )
            } else if !stopped {
                (
                    "计划已就绪，但正在播放：停止播放后才能点击「确认写入」。".to_string(),
                    WARNING,
                )
            } else {
                (
                    format!(
                        "计划已就绪：可写入 {} 个文件（{} 项字段，{} 张封面）；点击「确认写入」执行。",
                        plan.summary.changed_files, plan.summary.field_changes, plan.summary.covers
                    ),
                    accent,
                )
            }
        } else if self.metadata_error.is_some() {
            (
                "上次操作失败：查看上方错误后重试；如涉及计划内容请重新生成计划。".to_string(),
                ERROR_TEXT,
            )
        } else {
            (
                "确认写入不可用：还没有生成补全计划；点击「生成补全计划」预览可写入内容。"
                    .to_string(),
                WARNING,
            )
        };
        card.push(
            text(readiness)
                .font(typography::ui_font())
                .size(self.px(typography::CAPTION))
                .color(readiness_color)
                .into(),
        );

        if let Some(inventory) = &self.metadata_inventory {
            let readonly_folders = inventory
                .folders_detail
                .iter()
                .filter(|folder| !folder.writable)
                .count();
            card.push(
                text(format!(
                    "盘点：{} 个文件 / {} 个目录 · 缺标题 {} · 缺艺术家 {} · 缺专辑 {} · 缺封面 {} · 跳过/不支持 {} · 仅只读预览 {}",
                    inventory.files,
                    inventory.folders,
                    inventory.missing.title,
                    inventory.missing.artist,
                    inventory.missing.album,
                    inventory.missing.cover,
                    inventory.skipped.len(),
                    readonly_folders,
                ))
                .font(typography::ui_font())
                .size(self.px(typography::BODY))
                .color(text_color)
                .into(),
            );
            for line in metadata_inventory_readonly_lines(inventory) {
                card.push(
                    text(line)
                        .font(typography::ui_font())
                        .size(self.px(typography::CAPTION))
                        .color(WARNING)
                        .into(),
                );
            }
        }

        if let Some(plan) = plan {
            card.push(
                text(format!(
                    "计划：可补全 {} 个专辑（{} 个文件，{} 项字段，{} 张封面）· 跳过 {} · 歧义 {} · 不支持 {} · 计划令牌 {}",
                    plan.summary.proposed_albums,
                    plan.summary.changed_files,
                    plan.summary.field_changes,
                    plan.summary.covers,
                    plan.summary.skipped,
                    plan.summary.ambiguous,
                    plan.summary.unsupported,
                    plan.token,
                ))
                .font(typography::ui_font())
                .size(self.px(typography::BODY))
                .color(text_color)
                .into(),
            );
            for entry in plan.entries.iter().take(8) {
                let line = match entry.action {
                    MetadataAction::Apply => {
                        let source = match entry.source {
                            Some(MetadataSource::Local) => "本地",
                            Some(MetadataSource::Deezer) => "Deezer",
                            Some(MetadataSource::Itunes) => "iTunes",
                            Some(MetadataSource::Qq) => "QQ",
                            Some(MetadataSource::Acoustid) => "AcoustID",
                            None => "未知",
                        };
                        let changes: usize = entry
                            .files
                            .iter()
                            .filter(|file| file.writable)
                            .map(|file| file.changes.len())
                            .sum();
                        let readonly: usize = entry
                            .files
                            .iter()
                            .filter(|file| !file.writable)
                            .map(|file| file.changes.len())
                            .sum();
                        let score = entry
                            .score
                            .map(|score| format!(" {score:.2}"))
                            .unwrap_or_default();
                        if readonly > 0 {
                            format!(
                                "补全：{} ← {source}{score} · 写入 {changes} 项 · 仅预览 {readonly} 项（不写音频标签）",
                                entry.folder
                            )
                        } else {
                            format!(
                                "补全：{} ← {source}{score} · {changes} 项字段",
                                entry.folder
                            )
                        }
                    }
                    MetadataAction::Skip => format!(
                        "跳过：{} · {}",
                        entry.folder,
                        entry.reason.as_deref().unwrap_or("未匹配")
                    ),
                };
                card.push(
                    text(line)
                        .font(typography::ui_font())
                        .size(self.px(typography::CAPTION))
                        .color(if entry.action == MetadataAction::Skip {
                            muted
                        } else {
                            text_color
                        })
                        .into(),
                );
            }
            for line in metadata_readonly_plan_lines(plan) {
                card.push(
                    text(line)
                        .font(typography::ui_font())
                        .size(self.px(typography::CAPTION))
                        .color(WARNING)
                        .into(),
                );
            }
            if plan.entries.len() > 8 {
                card.push(
                    text(format!(
                        "…共 {} 个目录；完整预览请用 `v1vid ctl metadata plan`。",
                        plan.entries.len()
                    ))
                    .font(typography::ui_font())
                    .size(self.px(typography::CAPTION))
                    .color(muted)
                    .into(),
                );
            }
        } else {
            card.push(
                text("先「盘点缺口」或直接「生成补全计划」；预览不会改动任何文件。")
                    .font(typography::ui_font())
                    .size(self.px(typography::CAPTION))
                    .color(muted)
                    .into(),
            );
        }

        let scan_progress =
            self.metadata_planning || self.metadata_inventory_in_flight || status.planning;
        let show_progress = self.metadata_running
            || self.metadata_action_in_flight
            || scan_progress
            || (status.done > 0
                && !matches!(status.operation.as_deref(), Some("inventory" | "plan")))
            || status.last_error.is_some();
        if show_progress {
            let ratio = if status.total > 0 {
                (status.done as f32 / status.total as f32).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let stage_ratio = if status.stage_total > 0 {
                (status.stage_done as f32 / status.stage_total as f32).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let state_label = if self.metadata_inventory_in_flight
                || status.operation.as_deref() == Some("inventory")
            {
                "正在盘点缺口…"
            } else if self.metadata_planning
                || status.planning
                || status.operation.as_deref() == Some("plan")
            {
                "正在生成补全计划…"
            } else if self.metadata_running {
                match status.operation.as_deref() {
                    Some("rollback") => "正在回滚元数据…",
                    Some("recovery") => "正在恢复元数据日志…",
                    _ => "正在写入元数据…",
                }
            } else if self.metadata_action_in_flight {
                "启动中…"
            } else if status.last_error.is_some() {
                "上次任务失败"
            } else {
                "上次任务"
            };
            let current = status.current.as_deref().unwrap_or("准备中…");
            let progress_label = if status.total > 0 {
                let unit = if scan_progress {
                    "个目录"
                } else {
                    "个文件"
                };
                format!(
                    "{state_label} · 总进度 {}/{} {unit}（{:.0}%）",
                    status.done,
                    status.total,
                    ratio * 100.0
                )
            } else {
                format!("{state_label} · 准备中…")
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
            card.push(
                text(format!(
                    "当前阶段：{current} · 阶段进度 {}/{}",
                    status.stage_done, status.stage_total
                ))
                .font(typography::ui_font())
                .size(self.px(typography::LABEL))
                .color(text_color)
                .into(),
            );
            card.push(
                progress_bar(0.0..=1.0, stage_ratio)
                    .girth(Length::Fixed(6.0))
                    .length(Length::Fill)
                    .into(),
            );
            if !scan_progress {
                card.push(
                    text(format!(
                        "已写入 {} 个文件 · 错误 {}",
                        status.changed, status.errors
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

        if let Some(journal) = &status.last_journal {
            card.push(
                text(format!(
                    "最近日志：{} · {} 个文件 · {} 项字段 · {}",
                    journal.id,
                    journal.files,
                    journal.fields,
                    metadata_journal_state_label(journal),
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
            for line in metadata_failure_lines(journal) {
                card.push(
                    text(line)
                        .font(typography::ui_font())
                        .size(self.px(typography::CAPTION))
                        .color(WARNING)
                        .into(),
                );
            }
        }
        card.push(
            text(format!(
                "标签写入后会重扫受影响文件；已有分类结果保持不变。日志：{}",
                self.data_dir.join("metadata").display()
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

//! 「工具」 page: user-initiated local tasks.
//!
//! Cards are built as plain form rows inside the shared scrollable. Only
//! implemented tools appear; anything that starts work is a button here and
//! never runs on entry.

use iced::widget::{button, column, container, progress_bar, row, scrollable, text};
use iced::{Alignment, Color, Element, Length};

use v1vid_core::api::{
    MetadataAction, MetadataFilePlan, MetadataInventory, MetadataJournalSummary, MetadataPlan,
    MetadataSource, OrganizeAction, OrganizeJournalSummary, VocalClass,
};
use v1vid_core::model::PlaybackStatus;

use crate::app::{App, Message, ToolsTab};
use crate::typography;

const WARNING: Color = Color::from_rgb(0.95, 0.55, 0.45);
const ERROR_TEXT: Color = Color::from_rgb(1.0, 0.62, 0.35);

impl App {
    pub(crate) fn tools_page_owned(&self) -> Element<'static, Message> {
        let accent = self.accent();
        let muted = self.muted();
        let text_color = self.text_color();

        let mut rows: Vec<Element<'static, Message>> = vec![
            row![
                text("工具")
                    .font(typography::ui_font())
                    .size(self.px(typography::HEADING))
                    .color(accent),
                text("用户发起")
                    .font(typography::ui_font())
                    .size(self.px(typography::LABEL))
                    .color(muted),
            ]
            .spacing(12)
            .align_y(Alignment::Center)
            .into(),
            row![self.tools_tab_button(ToolsTab::Overview, accent, muted, text_color)]
                .push(self.tools_tab_button(ToolsTab::Manual, accent, muted, text_color))
                .push(self.tools_tab_button(ToolsTab::Metadata, accent, muted, text_color))
                .spacing(8)
                .align_y(Alignment::Center)
                .into(),
        ];

        if self.tools_tab == ToolsTab::Manual {
            rows.extend(self.tools_manual_rows(accent, muted));
            return scrollable(column(rows).spacing(10))
                .height(Length::Fill)
                .into();
        }
        if self.tools_tab == ToolsTab::Metadata {
            rows.push(self.metadata_tool_panel(accent, muted));
            return scrollable(column(rows).spacing(10))
                .height(Length::Fill)
                .into();
        }

        let vocal_unavailable = self.vocal_supported == Some(false);
        let organize_unavailable = self.organize_supported == Some(false);
        if vocal_unavailable && organize_unavailable {
            rows.push(
                container(
                    text("当前 daemon 不支持工具（请更新或重启 daemon）")
                        .font(typography::ui_font())
                        .size(self.px(typography::SUBTITLE))
                        .color(ERROR_TEXT),
                )
                .padding(16)
                .style(crate::glass::glass_panel(
                    self.background(),
                    accent,
                    12.0,
                    0.72,
                ))
                .into(),
            );
        } else {
            if !vocal_unavailable {
                rows.push(self.vocal_tool_card(accent, muted));
            }
            if organize_unavailable {
                rows.push(
                    container(
                        text("当前 daemon 不支持按分类整理文件（请更新或重启 daemon）")
                            .font(typography::ui_font())
                            .size(self.px(typography::SUBTITLE))
                            .color(ERROR_TEXT),
                    )
                    .padding(16)
                    .style(crate::glass::glass_panel(
                        self.background(),
                        accent,
                        12.0,
                        0.72,
                    ))
                    .into(),
                );
            } else {
                rows.push(self.organize_tool_card(accent, muted));
            }
        }

        scrollable(column(rows).spacing(10))
            .height(Length::Fill)
            .into()
    }

    fn tools_tab_button(
        &self,
        tab: ToolsTab,
        accent: Color,
        muted: Color,
        text_color: Color,
    ) -> Element<'static, Message> {
        let selected = self.tools_tab == tab;
        let label = if tab == ToolsTab::Manual {
            format!("{} ({})", tab.label(), self.vocal_derived.pending)
        } else {
            tab.label().to_string()
        };
        let button = button(
            text(label)
                .font(typography::ui_font())
                .size(self.px(typography::SUBTITLE))
                .color(if selected { text_color } else { muted }),
        )
        .on_press(Message::ToolsTabSelected(tab))
        .padding([5, 12])
        .style(crate::glass::glass_selected(
            accent, text_color, 6.0, selected,
        ));
        button.into()
    }

    fn tools_manual_rows(&self, accent: Color, muted: Color) -> Vec<Element<'static, Message>> {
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
        let mut summary = row![
            text(format!(
                "待人工分类歌曲 {} 首 · 过期 {} · 判决后从列表移除；试听按列表顺序播放，移动在「分类与整理」预览确认。",
                derived.pending, derived.stale
            ))
            .font(typography::ui_font())
            .size(self.px(typography::BODY))
            .color(muted)
        ]
        .spacing(10)
        .align_y(Alignment::Center);
        if derived.stale > 0 {
            let busy = self.vocal_cleanup_in_flight || self.vocal_running || self.vocal_starting;
            let label = if self.vocal_cleanup_in_flight {
                "清理中…".to_string()
            } else {
                format!("清理失效记录 ({})", derived.stale)
            };
            let button = button(
                text(label)
                    .font(typography::ui_font())
                    .size(self.px(typography::LABEL))
                    .color(text_color),
            )
            .padding([4, 10])
            .style(crate::glass::glass(accent, text_color, 6.0));
            let button = if busy {
                button
            } else {
                button.on_press(Message::VocalCleanup)
            };
            summary = summary.push(button);
        }
        rows.push(summary.into());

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
                Some(entry) if entry.stale => "分类过期".to_string(),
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
                    Message::TrackVocalJudge {
                        path: path.clone(),
                        class: VocalClass::Vocal,
                    },
                    accent,
                    text_color,
                ),
                self.manual_action_button(
                    "纯音乐",
                    Message::TrackVocalJudge {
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

    fn manual_action_button(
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

    fn vocal_tool_card(&self, accent: Color, muted: Color) -> Element<'static, Message> {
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
                "已分类 {} / {} · 人声 {} · 纯音乐 {} · 未判定 {} · 未分类 {} · 过期 {} · 手动 {}",
                derived.classified(),
                derived.total,
                derived.vocal,
                derived.instrumental,
                derived.unknown,
                derived.unclassified,
                derived.stale,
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
    fn metadata_tool_panel(&self, accent: Color, muted: Color) -> Element<'static, Message> {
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
                "标签写入后会重扫受影响文件；已有分类结果可能变为过期。日志：{}",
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

    fn organize_tool_card(&self, accent: Color, muted: Color) -> Element<'static, Message> {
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

        let busy =
            self.organize_running || self.organize_planning || self.organize_action_in_flight;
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

fn format_bytes(bytes: u64) -> String {
    const KIB: f64 = 1024.0;
    const MIB: f64 = KIB * 1024.0;
    const GIB: f64 = MIB * 1024.0;
    let value = bytes as f64;
    if value >= GIB {
        format!("{:.2} GiB", value / GIB)
    } else if value >= MIB {
        format!("{:.1} MiB", value / MIB)
    } else if value >= KIB {
        format!("{:.1} KiB", value / KIB)
    } else {
        format!("{bytes} B")
    }
}

fn metadata_journal_state_label(journal: &MetadataJournalSummary) -> &'static str {
    match journal.state.as_str() {
        "applied" if journal.failed > 0 => "部分失败（已写入文件保留）",
        "applied" => "已写入",
        "rolled_back" => "已回滚",
        "applying" => "未完成",
        "rolling_back" => "回滚中",
        _ => "未知",
    }
}

fn metadata_failure_lines(journal: &MetadataJournalSummary) -> Vec<String> {
    let mut lines: Vec<String> = journal
        .failures
        .iter()
        .take(5)
        .map(|failure| format!("失败文件：{} — {}", failure.path, failure.error))
        .collect();
    let hidden = journal.failures.len().saturating_sub(lines.len());
    if hidden > 0 {
        lines.push(format!(
            "…另有 {hidden} 个失败文件，完整记录见元数据日志 {}",
            journal.id
        ));
    }
    lines
}

fn metadata_readonly_fields(file: &MetadataFilePlan) -> String {
    file.changes
        .iter()
        .map(|change| change.field.as_str())
        .collect::<Vec<_>>()
        .join("/")
}

fn metadata_inventory_readonly_lines(inventory: &MetadataInventory) -> Vec<String> {
    let folders: Vec<&v1vid_core::api::MetadataInventoryFolder> = inventory
        .folders_detail
        .iter()
        .filter(|folder| !folder.writable)
        .collect();
    let mut lines: Vec<String> = folders
        .iter()
        .take(5)
        .map(|folder| {
            let reason = folder
                .skip_reason
                .as_deref()
                .unwrap_or("没有可写格式（仅显示缺失项）");
            format!(
                "只读预览：{} · {} 个文件 · 缺标题 {} / 艺术家 {} / 专辑 {} / 封面 {} · {reason}",
                folder.folder,
                folder.files,
                folder.missing.title,
                folder.missing.artist,
                folder.missing.album,
                folder.missing.cover,
            )
        })
        .collect();
    let hidden = folders.len().saturating_sub(lines.len());
    if hidden > 0 {
        lines.push(format!(
            "…另有 {hidden} 个只读预览目录（可用 `v1vid ctl metadata plan` 查看全部）"
        ));
    }
    lines
}

fn metadata_readonly_plan_lines(plan: &MetadataPlan) -> Vec<String> {
    let files: Vec<&MetadataFilePlan> = plan
        .entries
        .iter()
        .flat_map(|entry| entry.files.iter())
        .filter(|file| !file.writable && (!file.changes.is_empty() || file.cover.is_some()))
        .collect();
    let mut lines: Vec<String> = files
        .iter()
        .take(5)
        .map(|file| {
            let fields = metadata_readonly_fields(file);
            let reason = file
                .warnings
                .first()
                .map(String::as_str)
                .unwrap_or("不写入音频标签");
            let missing = if fields.is_empty() {
                "封面".to_string()
            } else if file.cover.is_some() {
                format!("{fields}/封面")
            } else {
                fields
            };
            format!(
                "仅预览（不写）：{} [{}] · 缺 {} · {reason}",
                file.path, file.format, missing
            )
        })
        .collect();
    let hidden = files.len().saturating_sub(lines.len());
    if hidden > 0 {
        lines.push(format!(
            "…另有 {hidden} 个不可写文件仅预览，完整清单见 `v1vid ctl metadata plan`"
        ));
    }
    lines
}

fn journal_state_label(journal: &OrganizeJournalSummary) -> &'static str {
    match journal.state.as_str() {
        "applied" => "已移动",
        "rolled_back" => "已回滚",
        "applying" => "未完成",
        "rolling_back" => "回滚中",
        _ => "状态未知",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::View;
    use v1vid_core::vocal::VocalStatus;

    #[test]
    fn tools_page_builds_in_loading_running_and_old_daemon_states() {
        let mut app = App {
            view: View::Tools,
            ..App::default()
        };
        let _ = app.tools_page_owned();

        app.vocal_supported = Some(true);
        app.vocal_status = VocalStatus {
            running: true,
            total: 4,
            done: 1,
            analyzed: 1,
            current: Some("Song".into()),
            errors: 1,
            last_error: Some("decode failed".into()),
            ..VocalStatus::default()
        };
        app.vocal_running = true;
        let _ = app.tools_page_owned();

        app.vocal_supported = Some(false);
        let _ = app.tools_page_owned();

        app.vocal_supported = Some(true);
        app.organize_supported = Some(true);
        app.organize_status = v1vid_core::api::OrganizeStatus {
            running: true,
            operation: Some("apply".into()),
            total: 2,
            done: 1,
            moved: 1,
            current: Some("/music/a.flac".into()),
            last_journal: Some(v1vid_core::api::OrganizeJournalSummary {
                id: "j1".into(),
                created_at: 1,
                updated_at: 1,
                state: "applying".into(),
                files: 2,
                tracks: 1,
                bytes: 10,
                error: None,
            }),
            ..Default::default()
        };
        app.organize_running = true;
        let _ = app.tools_page_owned();

        app.organize_running = false;
        app.organize_supported = Some(false);
        let _ = app.tools_page_owned();

        // The manual classification tab is a compact song list and builds for
        // pending songs and an empty queue without any extra side effect.
        app.tools_tab = ToolsTab::Manual;
        app.vocal_supported = Some(false);
        let _ = app.tools_page_owned();
        app.vocal_supported = Some(true);
        app.tracks = std::sync::Arc::new(v1vid_core::api::LibrarySnapshot::from_tracks(vec![
            v1vid_core::model::Track {
                path: "/music/Album/01.flac".into(),
                title: "Unknown Song".into(),
                artist: "Artist".into(),
                album: "Album".into(),
                ..Default::default()
            },
        ]));
        app.vocal_derived = crate::app::services::derive_vocal(
            &v1vid_core::api::VocalSnapshot::default(),
            &app.tracks,
        );
        let _ = app.tools_page_owned();

        // Metadata completion is its own child tab, not a card in Overview.
        app.tools_tab = ToolsTab::Metadata;
        app.metadata_supported = None;
        let _ = app.tools_page_owned();
        app.metadata_supported = Some(false);
        let _ = app.tools_page_owned();
        app.metadata_supported = Some(true);
        app.metadata_inventory = Some(v1vid_core::api::MetadataInventory {
            files: 3,
            folders: 1,
            missing: v1vid_core::api::MetadataInventoryFieldCounts {
                title: 1,
                cover: 2,
                ..Default::default()
            },
            folders_detail: Vec::new(),
            skipped: vec!["x: unreadable".into()],
        });
        app.metadata_plan = Some(v1vid_core::api::MetadataPlan {
            token: "tok".into(),
            options: Default::default(),
            summary: v1vid_core::api::MetadataSummary {
                albums: 2,
                proposed_albums: 1,
                files: 3,
                changed_files: 2,
                field_changes: 4,
                covers: 1,
                skipped: 1,
                ambiguous: 0,
                unsupported: 0,
            },
            entries: vec![
                v1vid_core::api::MetadataPlanEntry {
                    folder: "/music/Album".into(),
                    action: MetadataAction::Apply,
                    source: Some(MetadataSource::Local),
                    score: Some(1.0),
                    candidate: None,
                    files: Vec::new(),
                    reason: None,
                    reason_code: None,
                    warnings: Vec::new(),
                },
                v1vid_core::api::MetadataPlanEntry {
                    folder: "/music/Skip".into(),
                    action: MetadataAction::Skip,
                    source: None,
                    score: None,
                    candidate: None,
                    files: Vec::new(),
                    reason: Some("分数不足".into()),
                    reason_code: Some("score_too_low".into()),
                    warnings: Vec::new(),
                },
            ],
        });
        app.metadata_status = v1vid_core::api::MetadataStatus {
            running: true,
            operation: Some("apply".into()),
            total: 2,
            done: 1,
            changed: 1,
            current: Some("/music/Album/01.flac".into()),
            last_error: Some("warn".into()),
            last_journal: Some(MetadataJournalSummary {
                id: "mj1".into(),
                created_at: 1,
                updated_at: 1,
                state: "applying".into(),
                files: 1,
                fields: 1,
                covers: 0,
                failed: 1,
                failures: vec![v1vid_core::api::MetadataFailure {
                    path: "/music/Album/02.flac".into(),
                    error: "写入校验失败（/music/Album/02.flac，字段 title）：当前 None，期望 Some(\"Title\")".into(),
                }],
                error: Some("1 个文件失败，1 个文件已成功写入".into()),
            }),
            rollback_journal: Some(MetadataJournalSummary {
                id: "mj0".into(),
                created_at: 1,
                updated_at: 1,
                state: "applied".into(),
                files: 1,
                fields: 1,
                covers: 1,
                failed: 0,
                failures: Vec::new(),
                error: None,
            }),
            ..Default::default()
        };
        app.metadata_running = true;
        let _ = app.tools_page_owned();
        app.metadata_running = false;
        app.metadata_rollback_armed = true;
        let _ = app.tools_page_owned();

        // Async plan with overall + stage progress, then a status-read error
        // that must not hide the operation error, then plan ready/disabled
        // explanations.
        app.metadata_rollback_armed = false;
        app.metadata_planning = true;
        app.metadata_status.planning = true;
        app.metadata_status.operation = Some("plan".into());
        app.metadata_status.total = 419;
        app.metadata_status.done = 120;
        app.metadata_status.stage_done = 3;
        app.metadata_status.stage_total = 18;
        app.metadata_status.current = Some("联网检索 3/18：iTunes".into());
        let _ = app.tools_page_owned();
        app.metadata_planning = false;
        app.metadata_status.planning = false;
        app.metadata_status_error = Some("状态读取超时".into());
        app.metadata_error = Some("provider timeout".into());
        let _ = app.tools_page_owned();
        app.metadata_status_error = None;
        app.metadata_error = None;
        app.metadata_plan = Some(v1vid_core::api::MetadataPlan {
            token: "tok2".into(),
            options: Default::default(),
            summary: v1vid_core::api::MetadataSummary {
                changed_files: 0,
                covers: 0,
                skipped: 4,
                ..Default::default()
            },
            entries: Vec::new(),
        });
        let _ = app.tools_page_owned();
        assert_eq!(ToolsTab::Metadata.label(), "元数据补全");
    }

    #[test]
    fn metadata_journal_summary_explains_partial_failures() {
        let summary = MetadataJournalSummary {
            id: "j1".into(),
            created_at: 1,
            updated_at: 1,
            state: "applied".into(),
            files: 2,
            fields: 2,
            covers: 0,
            failed: 1,
            failures: vec![v1vid_core::api::MetadataFailure {
                path: "/music/Album/02.flac".into(),
                error: "替换原文件失败（/music/Album/02.flac）：Permission denied (os error 13)"
                    .into(),
            }],
            error: Some("1 个文件失败，1 个文件已成功写入".into()),
        };
        assert!(metadata_journal_state_label(&summary).contains("部分失败"));
        let lines = metadata_failure_lines(&summary);
        assert_eq!(lines.len(), 1);
        assert!(lines[0].contains("02.flac"));
        assert!(lines[0].contains("Permission denied"));
        assert!(lines[0].contains("替换原文件失败"));
    }

    #[test]
    fn read_only_inventory_and_plan_are_visible_with_reasons() {
        use v1vid_core::api::{
            MetadataInventoryFieldCounts, MetadataInventoryFolder, MetadataPlanEntry,
            MetadataSummary,
        };
        let inventory = MetadataInventory {
            files: 2,
            folders: 1,
            missing: MetadataInventoryFieldCounts {
                title: 1,
                cover: 1,
                ..Default::default()
            },
            folders_detail: vec![MetadataInventoryFolder {
                folder: "/music/CueAlbum".into(),
                files: 1,
                missing: MetadataInventoryFieldCounts {
                    title: 1,
                    cover: 1,
                    ..Default::default()
                },
                writable: false,
                skip_reason_code: Some("cue_span_unsupported".into()),
                skip_reason: Some("CUE 虚拟曲目共享媒体文件：仅只读盘点显示，不写音频标签".into()),
            }],
            skipped: vec!["cue_span_unsupported".into()],
        };
        let lines = metadata_inventory_readonly_lines(&inventory);
        assert_eq!(lines.len(), 1);
        assert!(lines[0].contains("CueAlbum"));
        assert!(lines[0].contains("只读预览"));
        assert!(lines[0].contains("缺标题 1"));
        assert!(lines[0].contains("CUE"));

        let plan = MetadataPlan {
            token: "tok".into(),
            options: Default::default(),
            summary: MetadataSummary::default(),
            entries: vec![MetadataPlanEntry {
                folder: "/music/CueAlbum".into(),
                action: MetadataAction::Skip,
                source: Some(MetadataSource::Local),
                score: None,
                candidate: None,
                files: vec![MetadataFilePlan {
                    path: "/music/CueAlbum/album.wav".into(),
                    format: "wav".into(),
                    writable: false,
                    changes: vec![v1vid_core::api::MetadataFieldChange {
                        field: v1vid_core::api::MetadataField::Title,
                        old: None,
                        new: "Album".into(),
                        overwrite: false,
                    }],
                    cover: None,
                    warnings: vec!["仅预览，不写入音频标签（CUE 虚拟曲目共享媒体文件）".into()],
                }],
                reason: Some("CUE 虚拟曲目仅只读显示".into()),
                reason_code: Some("cue_span_unsupported".into()),
                warnings: Vec::new(),
            }],
        };
        let lines = metadata_readonly_plan_lines(&plan);
        assert_eq!(lines.len(), 1);
        assert!(lines[0].contains("album.wav"));
        assert!(lines[0].contains("缺 title"));
        assert!(lines[0].contains("仅预览，不写入音频标签"));
    }
}

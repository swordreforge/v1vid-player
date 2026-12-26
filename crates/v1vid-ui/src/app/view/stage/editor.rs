//! Stage scene editor modal, sidebar and settings content.

use super::overlay::layer_role;
use super::*;
use iced::widget::column;

impl App {
    /// The scene editor: a centred modal with the scene list on the left and
    /// the open scene's settings on the right.
    ///
    /// It used to be a 320 px card pinned under the top bar, which left the
    /// layer rows cramped and made three nested scrollables fight over the
    /// same gesture. The list keeps its own column, so the settings beside it
    /// have the full height of the pane and scroll exactly once.
    pub(super) fn stage_editor_panel(&self) -> Element<'_, Message> {
        let accent = self.accent();
        let (base, alpha) = self.panel_fill();

        container(
            row![
                self.stage_editor_sidebar(),
                container(text(""))
                    .width(Length::Fixed(1.0))
                    .height(Length::Fill)
                    .style(move |_theme| container::Style {
                        background: Some(iced::Background::Color(Color { a: 0.22, ..accent })),
                        ..container::Style::default()
                    }),
                self.stage_editor_content(),
            ]
            .height(Length::Fill)
            .spacing(0),
        )
        .width(Length::Fill)
        .height(Length::Fill)
        .max_width(self.px(920.0))
        .max_height(self.px(760.0))
        .style(crate::glass::glass_panel(base, accent, 12.0, alpha))
        .into()
    }

    /// Scene list, kept out of the scrolling content: it is the one part of
    /// the panel that stays put while the open scene's settings move.
    pub(super) fn stage_editor_sidebar(&self) -> Element<'_, Message> {
        let accent = self.accent();
        let muted = self.muted();

        let mut entries: Vec<Element<'_, Message>> = Vec::new();
        for path in &self.stage_scenes {
            let name = path.file_name().map_or_else(
                || path.display().to_string(),
                |name| name.to_string_lossy().into_owned(),
            );
            let active = self.stage_scene.as_deref() == Some(path.as_path());

            let select = button(
                row![
                    text(name)
                        .font(typography::ui_font())
                        .size(self.px(typography::LABEL))
                        .width(Length::Fill),
                    text(if active { "当前" } else { "" })
                        .font(typography::ui_font())
                        .size(self.px(typography::CAPTION))
                        .color(accent),
                ]
                .spacing(6)
                .align_y(Alignment::Center),
            )
            .on_press(Message::Stage(StageMessage::SceneSelected(path.clone())))
            .width(Length::Fill)
            .padding(6)
            .style(crate::glass::glass_selected(accent, muted, 6.0, active));

            // The active scene has no delete: the stage is drawing it.
            if active {
                entries.push(select.into());
                continue;
            }

            let armed = self.stage_scene_delete.as_deref() == Some(path.as_path());
            let delete = if armed {
                button(
                    text("确认删除")
                        .font(typography::ui_font())
                        .size(self.px(typography::CAPTION)),
                )
                .on_press(Message::Stage(StageMessage::SceneDelete(path.clone())))
                .padding([6, 4])
                .style(crate::glass::glass(
                    accent,
                    Color::from_rgb(0.95, 0.55, 0.45),
                    6.0,
                ))
            } else {
                button(crate::icons::trash(muted, 15.0))
                    .on_press(Message::Stage(StageMessage::SceneDelete(path.clone())))
                    .padding([6, 4])
                    .style(crate::glass::glass(accent, muted, 6.0))
            };
            entries.push(
                row![select, delete]
                    .spacing(4)
                    .align_y(Alignment::Center)
                    .into(),
            );
        }

        if entries.is_empty() {
            entries.push(
                text("scenes/ 里还没有 .json 场景")
                    .font(typography::ui_font())
                    .size(self.px(typography::CAPTION))
                    .color(muted)
                    .into(),
            );
        }

        container(
            column![
                row![
                    text("场景")
                        .font(typography::ui_font())
                        .size(self.px(typography::TITLE))
                        .color(accent),
                    text(format!("{} 个", self.stage_scenes.len()))
                        .font(typography::ui_font())
                        .size(self.px(typography::CAPTION))
                        .color(muted),
                ]
                .spacing(8)
                .align_y(Alignment::Center),
                row![
                    text_input("新场景名称", &self.stage_new_scene)
                        .font(typography::ui_font())
                        .size(self.px(typography::LABEL))
                        .on_input(|name| Message::Stage(StageMessage::NewSceneName(name)))
                        .on_submit(Message::Stage(StageMessage::SceneCreate))
                        .padding(6)
                        .width(Length::Fill),
                    button(
                        text("新建")
                            .font(typography::ui_font())
                            .size(self.px(typography::CAPTION))
                    )
                    .on_press(Message::Stage(StageMessage::SceneCreate))
                    .padding([6, 4])
                    .style(crate::glass::glass(accent, self.text_color(), 6.0)),
                ]
                .spacing(4)
                .align_y(Alignment::Center),
                scrollable(column(entries).spacing(4)).height(Length::Fill),
            ]
            .spacing(8)
            .height(Length::Fill),
        )
        .width(Length::Fixed(self.px(210.0)))
        .height(Length::Fill)
        .padding(Padding {
            top: 14.0,
            right: 8.0,
            bottom: 14.0,
            left: 12.0,
        })
        .into()
    }

    /// The open scene's settings: one scrollable column beside the list.
    pub(super) fn stage_editor_content(&self) -> Element<'_, Message> {
        let accent = self.accent();
        let muted = self.muted();

        let scene_label = self.stage_scene.as_ref().map_or_else(
            || "内置默认场景".to_string(),
            |path| {
                path.file_name().map_or_else(
                    || path.display().to_string(),
                    |name| name.to_string_lossy().into_owned(),
                )
            },
        );

        // Only a shader background has passes to check; a colour or cover
        // scene would make the button a no-op.
        let shader_passes = match &self.stage.scene().background {
            Background::Shader {
                buffers, common, ..
            } => Some(1 + usize::from(common.is_some()) + buffers.iter().iter().flatten().count()),
            _ => None,
        };

        let mut rows: Vec<Element<'_, Message>> = Vec::new();

        if let Some(error) = &self.stage_editor_error {
            // Same error tint as the device page, so failures read the same
            // way across the window.
            rows.push(
                text(error.as_str())
                    .font(typography::ui_font())
                    .size(self.px(typography::CAPTION))
                    .color(Color::from_rgb(0.95, 0.55, 0.45))
                    .into(),
            );
        }

        // Non-shader overlays. Only the enum fields a picker can offer are
        // editable here; numeric knobs stay in the scene JSON.
        let scene = self.stage.scene();
        if !scene.layers.is_empty() {
            rows.push(
                row![
                    text("叠加层")
                        .font(typography::ui_font())
                        .size(self.px(typography::TITLE))
                        .color(accent),
                    text(format!("当前 · {scene_label}"))
                        .font(typography::ui_font())
                        .size(self.px(typography::CAPTION))
                        .color(muted),
                    text(format!("{} 层", scene.layers.len()))
                        .font(typography::ui_font())
                        .size(self.px(typography::CAPTION))
                        .color(muted),
                ]
                .spacing(6)
                .align_y(Alignment::Center)
                .into(),
            );

            rows.push(
                text("每行：类型、水平/垂直锚点、删除；颜色与预设按元素出现。dx/dy 可在元素下方直接输入（像素）。")
                    .font(typography::ui_font())
                    .size(self.px(typography::CAPTION))
                    .color(muted)
                    .into(),
            );
            rows.push(
                text(
                    "视差：0 静止 · 1 与歌词同速 · 负值反向；层从下往上排列、空层不绘制；元素按列表顺序绘制，后面的在上层。",
                )
                .font(typography::ui_font())
                .size(self.px(typography::CAPTION))
                .color(muted)
                .into(),
            );
            rows.push(
                text("行距、偏移、字号、透明度、半径可直接输入，回车应用；透明度 0–1。字重、间距、动画等仍在场景 JSON 里；出 目前不绘制，标为「未绘制」。")
                    .font(typography::ui_font())
                    .size(self.px(typography::CAPTION))
                    .color(muted)
                    .into(),
            );

            let mut overlay_rows: Vec<Element<'_, Message>> = Vec::new();
            overlay_rows.push(self.number_row(
                "行距",
                StageNumber::LineAdvance,
                scene.line_advance,
                "px/行",
                muted,
            ));
            let draft = self
                .stage_background_draft
                .unwrap_or_else(|| BackgroundDraft::from_background(&scene.background));
            overlay_rows.push(
                text(format!("背景 · {}", BackgroundKind::of(&scene.background)))
                    .font(typography::ui_font())
                    .size(self.px(typography::TITLE))
                    .color(accent)
                    .into(),
            );
            overlay_rows.push(
                row![
                    text("类型")
                        .font(typography::ui_font())
                        .size(self.px(typography::CAPTION))
                        .color(muted)
                        .width(Length::Fixed(self.px(52.0))),
                    pick_list(
                        BackgroundKind::ALL,
                        Some(BackgroundKind::of(&scene.background)),
                        move |kind: BackgroundKind| {
                            Message::Stage(StageMessage::BackgroundKind(kind))
                        },
                    )
                    .font(typography::ui_font())
                    .text_size(self.px(typography::CAPTION))
                    .padding(4)
                    .width(Length::Fill),
                ]
                .spacing(6)
                .align_y(Alignment::Center)
                .into(),
            );
            overlay_rows.push(
                row![
                    text("视差")
                        .font(typography::ui_font())
                        .size(self.px(typography::CAPTION))
                        .color(muted)
                        .width(Length::Fixed(self.px(52.0))),
                    pick_list(
                        scene_edit::parallax_options(scene.background_parallax),
                        Some(Parallax(scene.background_parallax)),
                        move |choice: Parallax| {
                            Message::Stage(StageMessage::BackgroundParallax(choice.0))
                        },
                    )
                    .font(typography::ui_font())
                    .text_size(self.px(typography::CAPTION))
                    .padding(4)
                    .width(Length::Fill),
                    self.number_input(StageNumber::BackgroundParallax, scene.background_parallax,),
                ]
                .spacing(6)
                .align_y(Alignment::Center)
                .into(),
            );

            match &scene.background {
                Background::Frost { .. } => overlay_rows.push(self.background_slider_row(
                    "压暗",
                    draft.dim,
                    0.0..=1.0,
                    0.01,
                    move |value| {
                        Message::Stage(StageMessage::BackgroundPreview(BackgroundDraft {
                            dim: value,
                            ..draft
                        }))
                    },
                    muted,
                )),
                Background::Cover { .. } => {
                    overlay_rows.push(self.background_slider_row(
                        "压暗",
                        draft.dim,
                        0.0..=1.0,
                        0.01,
                        move |value| {
                            Message::Stage(StageMessage::BackgroundPreview(BackgroundDraft {
                                dim: value,
                                ..draft
                            }))
                        },
                        muted,
                    ));
                    overlay_rows.push(self.background_slider_row(
                        "缩放",
                        draft.zoom,
                        0.25..=4.0,
                        0.05,
                        move |value| {
                            Message::Stage(StageMessage::BackgroundPreview(BackgroundDraft {
                                zoom: value,
                                ..draft
                            }))
                        },
                        muted,
                    ));
                }
                Background::Color { .. } => {
                    for (label, index) in [("R", 0), ("G", 1), ("B", 2), ("A", 3)] {
                        let rgba = draft.rgba;
                        overlay_rows.push(self.background_slider_row(
                            label,
                            rgba[index],
                            0.0..=1.0,
                            0.01,
                            move |value| {
                                let mut rgba = rgba;
                                rgba[index] = value;
                                Message::Stage(StageMessage::BackgroundPreview(BackgroundDraft {
                                    rgba,
                                    ..draft
                                }))
                            },
                            muted,
                        ));
                    }
                }
                Background::Shader { .. } => overlay_rows.push(
                    text("着色器背景：在「编辑着色器」里调整")
                        .font(typography::ui_font())
                        .size(self.px(typography::CAPTION))
                        .color(muted)
                        .into(),
                ),
            }
            overlay_rows.push(
                text("松开滑条后写回场景；背景参数只影响背景层。")
                    .font(typography::ui_font())
                    .size(self.px(typography::CAPTION))
                    .color(muted)
                    .into(),
            );

            let line_tokens = self
                .stage
                .cursor()
                .and_then(|cursor| self.stage.line(cursor.line_index))
                .map(|line| line.tokens.len());
            for (layer_index, layer) in scene.layers.iter().enumerate() {
                let options = scene_edit::parallax_options(layer.parallax);
                let position = if layer_index == 0 {
                    if scene.layers.len() == 1 {
                        "唯一"
                    } else {
                        "底"
                    }
                } else if layer_index + 1 == scene.layers.len() {
                    "顶"
                } else {
                    ""
                };
                let role = layer_role(&layer.elements);
                let note = match (position.is_empty(), layer.elements.is_empty()) {
                    (true, true) => "空".to_string(),
                    (false, true) => format!("{position} · 空"),
                    (true, false) => format!("{role} · {} 项", layer.elements.len()),
                    (false, false) => {
                        format!("{position} · {role} · {} 项", layer.elements.len())
                    }
                };
                overlay_rows.push(
                    row![
                        text(format!("层 {}", layer_index + 1))
                            .font(typography::ui_font())
                            .size(self.px(typography::CAPTION))
                            .color(accent)
                            .width(Length::Fixed(self.px(52.0))),
                        pick_list(
                            options,
                            Some(Parallax(layer.parallax)),
                            move |choice: Parallax| {
                                Message::Stage(StageMessage::LayerParallax {
                                    layer: layer_index,
                                    parallax: choice.0,
                                })
                            }
                        )
                        .font(typography::ui_font())
                        .text_size(self.px(typography::CAPTION))
                        .padding(4)
                        .width(Length::Fill),
                        self.number_input(
                            StageNumber::LayerParallax { layer: layer_index },
                            layer.parallax,
                        ),
                        self.move_button(
                            "↑",
                            layer_index + 1 < scene.layers.len(),
                            StageMessage::LayerMove {
                                from: layer_index,
                                to: layer_index + 1,
                            },
                            accent,
                            muted,
                        ),
                        self.move_button(
                            "↓",
                            layer_index > 0,
                            StageMessage::LayerMove {
                                from: layer_index,
                                to: layer_index.saturating_sub(1),
                            },
                            accent,
                            muted,
                        ),
                    ]
                    .spacing(4)
                    .align_y(Alignment::Center)
                    .into(),
                );
                overlay_rows.push(
                    text(note)
                        .font(typography::ui_font())
                        .size(self.px(typography::CAPTION))
                        .color(muted)
                        .into(),
                );

                for (element_index, element) in layer.elements.iter().enumerate() {
                    overlay_rows.push(self.overlay_row(
                        layer_index,
                        element_index,
                        element,
                        layer.elements.len(),
                        line_tokens,
                    ));
                }

                let mut add_row: Vec<Element<'_, Message>> = vec![
                    text("添加")
                        .font(typography::ui_font())
                        .size(self.px(typography::CAPTION))
                        .color(muted)
                        .width(Length::Fixed(self.px(40.0)))
                        .into(),
                ];
                for (label, kind) in [
                    ("文字", ElementKind::Text),
                    ("词行", ElementKind::Tokens),
                    ("效果", ElementKind::Effect),
                ] {
                    add_row.push(
                        button(
                            text(label)
                                .font(typography::ui_font())
                                .size(self.px(typography::CAPTION)),
                        )
                        .on_press(Message::Stage(StageMessage::ElementAdd {
                            layer: layer_index,
                            kind,
                        }))
                        .padding([3, 6])
                        .style(crate::glass::glass(accent, muted, 5.0))
                        .into(),
                    );
                }
                add_row.push(
                    button(
                        text("图片")
                            .font(typography::ui_font())
                            .size(self.px(typography::CAPTION)),
                    )
                    .on_press(Message::Stage(StageMessage::ImageDraft {
                        layer: layer_index,
                        text: String::new(),
                    }))
                    .padding([3, 6])
                    .style(crate::glass::glass(accent, muted, 5.0))
                    .into(),
                );
                overlay_rows.push(row(add_row).spacing(4).align_y(Alignment::Center).into());

                if let Some(draft) = self
                    .stage_image_draft
                    .as_ref()
                    .filter(|draft| draft.layer == layer_index)
                {
                    overlay_rows.push(
                        row![
                            text_input("scenes/foo.png（相对数据目录）", &draft.text)
                                .font(typography::ui_font())
                                .size(self.px(typography::CAPTION))
                                .on_input(move |text| {
                                    Message::Stage(StageMessage::ImageDraft {
                                        layer: layer_index,
                                        text,
                                    })
                                })
                                .on_submit(Message::Stage(StageMessage::ImageAdd {
                                    layer: layer_index,
                                }))
                                .padding(4)
                                .width(Length::Fill),
                            button(
                                text("添加")
                                    .font(typography::ui_font())
                                    .size(self.px(typography::CAPTION)),
                            )
                            .on_press(Message::Stage(StageMessage::ImageAdd {
                                layer: layer_index,
                            }))
                            .padding([3, 6])
                            .style(crate::glass::glass(accent, muted, 5.0)),
                            button(
                                text("×")
                                    .font(typography::ui_font())
                                    .size(self.px(typography::CAPTION)),
                            )
                            .on_press(Message::Stage(StageMessage::ImageDraftCancel))
                            .padding([3, 6])
                            .style(crate::glass::glass(accent, muted, 5.0)),
                        ]
                        .spacing(4)
                        .align_y(Alignment::Center)
                        .into(),
                    );
                }
            }
            overlay_rows.push(
                button(
                    text("＋ 添加层")
                        .font(typography::ui_font())
                        .size(self.px(typography::CAPTION)),
                )
                .on_press(Message::Stage(StageMessage::LayerAdd))
                .padding([4, 8])
                .style(crate::glass::glass(accent, muted, 6.0))
                .into(),
            );
            // One scrollable for the whole pane now, so the settings are not
            // stacked in a second one with a guessed height; the rows flow and
            // the pane scrolls.
            rows.extend(overlay_rows);
        }

        let mut actions: Vec<Element<'_, Message>> = Vec::new();
        if shader_passes.is_some() {
            actions.push(
                button(
                    text("编辑着色器")
                        .font(typography::ui_font())
                        .size(self.px(typography::CAPTION)),
                )
                .on_press(Message::ShaderEdit(ShaderEditMessage::Open))
                .padding(6)
                .style(crate::glass::glass(accent, self.text_color(), 6.0))
                .into(),
            );
        }
        actions.push(
            button(
                text("校验场景")
                    .font(typography::ui_font())
                    .size(self.px(typography::CAPTION)),
            )
            .on_press(Message::Stage(StageMessage::CheckScene))
            .padding(6)
            .style(crate::glass::glass(accent, muted, 6.0))
            .into(),
        );
        rows.push(row(actions).spacing(6).into());

        let undo_enabled = !self.stage_undo.is_empty();
        let undo = button(
            text("撤销")
                .font(typography::ui_font())
                .size(self.px(typography::CAPTION)),
        )
        .padding(6)
        .style(crate::glass::glass(
            accent,
            if undo_enabled {
                self.text_color()
            } else {
                muted
            },
            6.0,
        ));
        let undo = if undo_enabled {
            undo.on_press(Message::Stage(StageMessage::Undo))
        } else {
            undo
        };
        let redo_enabled = !self.stage_redo.is_empty();
        let redo = button(
            text("重做")
                .font(typography::ui_font())
                .size(self.px(typography::CAPTION)),
        )
        .padding(6)
        .style(crate::glass::glass(
            accent,
            if redo_enabled {
                self.text_color()
            } else {
                muted
            },
            6.0,
        ));
        let redo = if redo_enabled {
            redo.on_press(Message::Stage(StageMessage::Redo))
        } else {
            redo
        };
        rows.push(
            row![
                undo,
                redo,
                button(
                    text("重新加载")
                        .font(typography::ui_font())
                        .size(self.px(typography::CAPTION))
                )
                .on_press(Message::Stage(StageMessage::SceneReload))
                .padding(6)
                .style(crate::glass::glass(accent, muted, 6.0)),
                button(
                    text("刷新列表")
                        .font(typography::ui_font())
                        .size(self.px(typography::CAPTION))
                )
                .on_press(Message::Stage(StageMessage::ScenesRefresh))
                .padding(6)
                .style(crate::glass::glass(accent, muted, 6.0)),
            ]
            .spacing(6)
            .into(),
        );

        if let Some(issues) = &self.stage_issues {
            let errors = issues
                .iter()
                .filter(|issue| issue.level == StageIssueLevel::Error)
                .count();
            let warnings = issues.len() - errors;

            if issues.is_empty() {
                let passed = match shader_passes {
                    Some(passes) => format!("场景检查通过（{passes} 个 pass）"),
                    None => "场景检查通过".to_string(),
                };
                rows.push(
                    text(passed)
                        .font(typography::ui_font())
                        .size(self.px(typography::CAPTION))
                        .color(Color::from_rgb(0.55, 0.82, 0.55))
                        .into(),
                );
            } else {
                let summary = match (errors, warnings) {
                    (0, warnings) => format!("{warnings} 个警告"),
                    (errors, 0) => format!("{errors} 个错误"),
                    (errors, warnings) => format!("{errors} 个错误 · {warnings} 个警告"),
                };
                rows.push(
                    text(summary)
                        .font(typography::ui_font())
                        .size(self.px(typography::CAPTION))
                        .color(if errors > 0 {
                            Color::from_rgb(0.95, 0.55, 0.45)
                        } else {
                            Color::from_rgb(0.95, 0.78, 0.45)
                        })
                        .into(),
                );

                for issue in issues {
                    let file = issue.path.file_name().map_or_else(
                        || issue.path.display().to_string(),
                        |name| name.to_string_lossy().into_owned(),
                    );
                    let color = match issue.level {
                        StageIssueLevel::Error => Color::from_rgb(0.95, 0.55, 0.45),
                        StageIssueLevel::Warning => Color::from_rgb(0.95, 0.78, 0.45),
                    };
                    rows.push(
                        text(format!("{} · {file}: {}", issue.label, issue.message))
                            .font(typography::ui_font())
                            .size(self.px(typography::CAPTION))
                            .color(color)
                            .into(),
                    );
                }
            }
        }

        rows.push(
            text("选中即应用并写入 ui.json；解析失败时保留当前画面，改完文件按「重新加载」。面板与工作台编辑可撤销/重做（最多 32 步）；切换场景或重新加载会清空记录，外部修改未重新加载时编辑会被拒绝。场景放在 ~/.local/share/v1vid/scenes/。")
                .font(typography::ui_font())
                .size(self.px(typography::CAPTION))
                .color(muted)
                .into(),
        );

        column![
            row![
                text(scene_label)
                    .font(typography::ui_font())
                    .size(self.px(typography::TITLE))
                    .color(accent)
                    .width(Length::Fill),
                text("场景配置")
                    .font(typography::ui_font())
                    .size(self.px(typography::CAPTION))
                    .color(muted),
                button(
                    text("×")
                        .font(typography::ui_font())
                        .size(self.px(typography::LABEL))
                        .color(muted)
                )
                .on_press(Message::Stage(StageMessage::ToggleEditor))
                .padding([2, 9])
                .style(crate::glass::glass(accent, muted, 6.0)),
            ]
            .spacing(8)
            .align_y(Alignment::Center),
            scrollable(
                container(column(rows).spacing(8))
                    .width(Length::Fill)
                    .max_width(self.px(640.0))
                    .padding(Padding {
                        right: 10.0,
                        ..Padding::default()
                    }),
            )
            .height(Length::Fill),
        ]
        .height(Length::Fill)
        .spacing(10)
        .padding(Padding {
            top: 14.0,
            right: 16.0,
            bottom: 14.0,
            left: 16.0,
        })
        .into()
    }
}

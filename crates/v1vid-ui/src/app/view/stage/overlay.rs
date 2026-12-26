//! Scene overlay rows and element-edit controls.

use super::*;

impl App {
    pub(super) fn stage_editor_toggle(&self) -> Element<'_, Message> {
        button(
            text(if self.stage_editor {
                "收起场景"
            } else {
                "场景"
            })
            .font(typography::ui_font())
            .size(self.px(typography::LABEL)),
        )
        .on_press(Message::Stage(StageMessage::ToggleEditor))
        .padding([6, 12])
        .style(crate::glass::glass(self.accent(), self.text_color(), 6.0))
        .into()
    }

    /// One element of an overlay layer: its type, anchors, colour, and the
    /// effect preset, plus a two-press delete.
    pub(super) fn overlay_row(
        &self,
        layer: usize,
        index: usize,
        element: &SceneElement,
        element_count: usize,
        line_tokens: Option<usize>,
    ) -> Element<'_, Message> {
        let accent = self.accent();
        let muted = self.muted();
        let danger = Color::from_rgb(0.95, 0.55, 0.45);

        let (label, anchor, color, preset) = match element {
            SceneElement::Text(text) => ("文字", text.anchor, Some(text.font.color.clone()), None),
            SceneElement::Tokens(tokens) => {
                ("词行", tokens.anchor, Some(tokens.font.color.clone()), None)
            }
            SceneElement::Image(image) => ("图片", image.anchor, None, None),
            SceneElement::Effect(effect) => (
                "效果",
                effect.anchor,
                Some(effect.color.clone()),
                Some(effect.preset),
            ),
        };

        let horizontal = pick_list(
            vec![Horizontal::Left, Horizontal::Center, Horizontal::Right],
            Some(anchor.h),
            move |value| {
                Message::Stage(StageMessage::ElementEdit {
                    layer,
                    element: index,
                    edit: ElementEdit::Horizontal(value),
                })
            },
        )
        .font(typography::ui_font())
        .text_size(self.px(typography::CAPTION))
        .padding(4)
        .width(Length::Fixed(self.px(66.0)));
        let vertical = pick_list(
            vec![Vertical::Top, Vertical::Center, Vertical::Bottom],
            Some(anchor.v),
            move |value| {
                Message::Stage(StageMessage::ElementEdit {
                    layer,
                    element: index,
                    edit: ElementEdit::Vertical(value),
                })
            },
        )
        .font(typography::ui_font())
        .text_size(self.px(typography::CAPTION))
        .padding(4)
        .width(Length::Fixed(self.px(66.0)));

        let armed = self.stage_element_delete == Some((layer, index));
        let delete = button(
            text(if armed { "确认" } else { "×" })
                .font(typography::ui_font())
                .size(self.px(typography::CAPTION)),
        )
        .on_press(Message::Stage(StageMessage::ElementDelete {
            layer,
            element: index,
        }))
        .padding([4, 6])
        .style(crate::glass::glass(
            accent,
            if armed { danger } else { muted },
            6.0,
        ));

        let mut top: Vec<Element<'_, Message>> = vec![
            text(label)
                .font(typography::ui_font())
                .size(self.px(typography::CAPTION))
                .color(muted)
                .width(Length::Fixed(self.px(32.0)))
                .into(),
            horizontal.into(),
            vertical.into(),
        ];

        if let Some(color) = color {
            top.push(
                pick_list(
                    scene_edit::color_options(color.clone()),
                    Some(color),
                    move |value| {
                        Message::Stage(StageMessage::ElementEdit {
                            layer,
                            element: index,
                            edit: ElementEdit::Color(value),
                        })
                    },
                )
                .font(typography::ui_font())
                .text_size(self.px(typography::CAPTION))
                .padding(4)
                .width(Length::FillPortion(1))
                .into(),
            );
        }
        if let Some(preset) = preset {
            top.push(
                pick_list(vec![preset], Some(preset), move |value| {
                    Message::Stage(StageMessage::ElementEdit {
                        layer,
                        element: index,
                        edit: ElementEdit::Preset(value),
                    })
                })
                .font(typography::ui_font())
                .text_size(self.px(typography::CAPTION))
                .padding(4)
                .width(Length::Fixed(self.px(58.0)))
                .into(),
            );
        }

        let mut body: Vec<Element<'_, Message>> =
            vec![row(top).spacing(4).align_y(Alignment::Center).into()];
        body.push(
            row![
                text("顺序")
                    .font(typography::ui_font())
                    .size(self.px(typography::CAPTION))
                    .color(muted)
                    .width(Length::Fixed(self.px(56.0))),
                self.move_button(
                    "↑",
                    index > 0,
                    StageMessage::ElementMove {
                        layer,
                        from: index,
                        to: index.saturating_sub(1),
                    },
                    accent,
                    muted,
                ),
                self.move_button(
                    "↓",
                    index + 1 < element_count,
                    StageMessage::ElementMove {
                        layer,
                        from: index,
                        to: index + 1,
                    },
                    accent,
                    muted,
                ),
                delete,
            ]
            .spacing(4)
            .align_y(Alignment::Center)
            .into(),
        );
        for (line, warning) in detail_lines(element, line_tokens) {
            body.push(
                text(line)
                    .font(typography::ui_font())
                    .size(self.px(typography::CAPTION))
                    .color(if warning { danger } else { muted })
                    .width(Length::Fill)
                    .into(),
            );
        }
        body.push(
            row![
                text("偏移")
                    .font(typography::ui_font())
                    .size(self.px(typography::CAPTION))
                    .color(muted)
                    .width(Length::Fixed(self.px(40.0))),
                self.number_input(
                    StageNumber::Offset {
                        layer,
                        element: index,
                        axis: OffsetAxis::X,
                    },
                    anchor.dx,
                ),
                text("x")
                    .font(typography::ui_font())
                    .size(self.px(typography::CAPTION))
                    .color(muted),
                self.number_input(
                    StageNumber::Offset {
                        layer,
                        element: index,
                        axis: OffsetAxis::Y,
                    },
                    anchor.dy,
                ),
                text("y")
                    .font(typography::ui_font())
                    .size(self.px(typography::CAPTION))
                    .color(muted),
            ]
            .spacing(4)
            .align_y(Alignment::Center)
            .into(),
        );
        match element {
            SceneElement::Text(text) => {
                body.push(self.number_row(
                    "字号",
                    StageNumber::FontSize {
                        layer,
                        element: index,
                    },
                    text.font.size,
                    "px",
                    muted,
                ));
                body.push(self.number_row(
                    "字重",
                    StageNumber::FontWeight {
                        layer,
                        element: index,
                    },
                    f32::from(text.font.weight),
                    "",
                    muted,
                ));
                body.extend(self.motion_rows(
                    layer,
                    index,
                    MotionSlot::Enter,
                    "入",
                    &text.enter,
                    muted,
                ));
                body.extend(self.motion_rows(
                    layer,
                    index,
                    MotionSlot::Exit,
                    "出",
                    &text.exit,
                    muted,
                ));
            }
            SceneElement::Tokens(tokens) => {
                body.push(self.number_row(
                    "字号",
                    StageNumber::FontSize {
                        layer,
                        element: index,
                    },
                    tokens.font.size,
                    "px",
                    muted,
                ));
                body.push(self.number_row(
                    "字重",
                    StageNumber::FontWeight {
                        layer,
                        element: index,
                    },
                    f32::from(tokens.font.weight),
                    "",
                    muted,
                ));
                body.push(self.number_row(
                    "间距",
                    StageNumber::TokenSpace {
                        layer,
                        element: index,
                    },
                    tokens.layout.space,
                    "",
                    muted,
                ));
                body.push(self.number_row(
                    "宽度",
                    StageNumber::TokenMaxWidth {
                        layer,
                        element: index,
                    },
                    tokens.layout.max_width,
                    "",
                    muted,
                ));
                for (label, number, value) in [
                    (
                        "透明·已",
                        StageNumber::TokenPast {
                            layer,
                            element: index,
                        },
                        tokens.style.past,
                    ),
                    (
                        "透明·当",
                        StageNumber::TokenActive {
                            layer,
                            element: index,
                        },
                        tokens.style.active,
                    ),
                    (
                        "透明·未",
                        StageNumber::TokenFuture {
                            layer,
                            element: index,
                        },
                        tokens.style.future,
                    ),
                ] {
                    body.push(self.number_row(label, number, value, "", muted));
                }
                let wrap = tokens.layout.wrap;
                body.push(
                    row![
                        text("换行")
                            .font(typography::ui_font())
                            .size(self.px(typography::CAPTION))
                            .color(muted)
                            .width(Length::Fixed(self.px(56.0))),
                        button(
                            text(if wrap { "开" } else { "关" })
                                .font(typography::ui_font())
                                .size(self.px(typography::CAPTION)),
                        )
                        .on_press(Message::Stage(StageMessage::ElementEdit {
                            layer,
                            element: index,
                            edit: ElementEdit::Wrap(!wrap),
                        }))
                        .padding([3, 8])
                        .style(crate::glass::glass(accent, muted, 5.0)),
                        text(if wrap {
                            "超过宽度时换行"
                        } else {
                            "单行不换行"
                        })
                        .font(typography::ui_font())
                        .size(self.px(typography::CAPTION))
                        .color(muted),
                    ]
                    .spacing(4)
                    .align_y(Alignment::Center)
                    .into(),
                );
                body.extend(self.motion_rows(
                    layer,
                    index,
                    MotionSlot::Enter,
                    "入",
                    &tokens.enter,
                    muted,
                ));
                body.extend(self.motion_rows(
                    layer,
                    index,
                    MotionSlot::Rise,
                    "升",
                    &tokens.rise,
                    muted,
                ));
                body.extend(self.motion_rows(
                    layer,
                    index,
                    MotionSlot::Exit,
                    "出",
                    &tokens.exit,
                    muted,
                ));
            }
            SceneElement::Image(image) => body.push(self.number_row(
                "透明度",
                StageNumber::Opacity {
                    layer,
                    element: index,
                },
                image.opacity,
                "",
                muted,
            )),
            SceneElement::Effect(effect) => {
                body.push(self.number_row(
                    "透明度",
                    StageNumber::Opacity {
                        layer,
                        element: index,
                    },
                    effect.opacity,
                    "",
                    muted,
                ));
                body.push(self.number_row(
                    "半径",
                    StageNumber::Radius {
                        layer,
                        element: index,
                    },
                    effect.radius,
                    "px",
                    muted,
                ));
                for (label, number, value) in [
                    (
                        "摆动",
                        StageNumber::EffectWobble {
                            layer,
                            element: index,
                        },
                        effect.wobble,
                    ),
                    (
                        "响应",
                        StageNumber::EffectResponse {
                            layer,
                            element: index,
                        },
                        effect.response,
                    ),
                    (
                        "刻度",
                        StageNumber::EffectTicks {
                            layer,
                            element: index,
                        },
                        effect.ticks as f32,
                    ),
                    (
                        "刻度长",
                        StageNumber::EffectTickLength {
                            layer,
                            element: index,
                        },
                        effect.tick_length,
                    ),
                    (
                        "自转",
                        StageNumber::EffectSpin {
                            layer,
                            element: index,
                        },
                        effect.spin,
                    ),
                    (
                        "呼吸",
                        StageNumber::EffectPulse {
                            layer,
                            element: index,
                        },
                        effect.pulse,
                    ),
                    (
                        "频率",
                        StageNumber::EffectPulseHz {
                            layer,
                            element: index,
                        },
                        effect.pulse_hz,
                    ),
                    (
                        "光晕",
                        StageNumber::EffectGlow {
                            layer,
                            element: index,
                        },
                        effect.glow,
                    ),
                    (
                        "相位",
                        StageNumber::EffectPhase {
                            layer,
                            element: index,
                        },
                        effect.phase,
                    ),
                ] {
                    body.push(self.number_row(label, number, value, "", muted));
                }
            }
        }
        column(body).spacing(2).into()
    }

    /// A labelled slider for a background parameter. The value is previewed
    /// while the handle moves and written when it is released.
    pub(super) fn background_slider_row<'a>(
        &'a self,
        label: &'static str,
        value: f32,
        range: std::ops::RangeInclusive<f32>,
        step: f32,
        on_change: impl Fn(f32) -> Message + 'a,
        muted: Color,
    ) -> Element<'a, Message> {
        row![
            text(label)
                .font(typography::ui_font())
                .size(self.px(typography::CAPTION))
                .color(muted)
                .width(Length::Fixed(self.px(52.0))),
            slider(range, value, on_change)
                .on_release(Message::Stage(StageMessage::BackgroundCommit))
                .step(step)
                .width(Length::Fill),
            text(format!("{value:.2}"))
                .font(typography::ui_font())
                .size(self.px(typography::CAPTION))
                .color(muted)
                .width(Length::Fixed(self.px(34.0))),
        ]
        .spacing(6)
        .align_y(Alignment::Center)
        .into()
    }

    /// A small arrow used by the layer and element reorder rows. At the end of
    /// the list the button is rendered disabled instead of failing on press.
    pub(super) fn move_button(
        &self,
        label: &'static str,
        enabled: bool,
        message: StageMessage,
        accent: Color,
        muted: Color,
    ) -> Element<'_, Message> {
        let button = button(
            text(label)
                .font(typography::ui_font())
                .size(self.px(typography::CAPTION)),
        )
        .padding([3, 6])
        .style(crate::glass::glass(
            accent,
            if enabled { self.text_color() } else { muted },
            5.0,
        ));
        if enabled {
            button.on_press(Message::Stage(message)).into()
        } else {
            button.into()
        }
    }

    /// A numeric text field, committed on Enter. The draft keeps the typed
    /// string so the input is not overwritten by the scene value per keystroke.
    pub(super) fn number_input<'a>(
        &'a self,
        number: StageNumber,
        value: f32,
    ) -> Element<'a, Message> {
        let text = match &self.stage_number {
            Some(draft) if draft.number == number => draft.text.clone(),
            _ => format_number(value),
        };
        text_input("", &text)
            .font(typography::ui_font())
            .size(self.px(typography::CAPTION))
            .on_input(move |text| {
                Message::Stage(StageMessage::NumberInput(StageNumberDraft { number, text }))
            })
            .on_submit(Message::Stage(StageMessage::NumberCommit(number)))
            .padding(4)
            .width(Length::Fixed(self.px(64.0)))
            .into()
    }

    pub(super) fn number_row(
        &self,
        label: impl ToString,
        number: StageNumber,
        value: f32,
        unit: &'static str,
        muted: Color,
    ) -> Element<'_, Message> {
        let label = label.to_string();
        let mut items: Vec<Element<'_, Message>> = vec![
            text(label)
                .font(typography::ui_font())
                .size(self.px(typography::CAPTION))
                .color(muted)
                .width(Length::Fixed(self.px(56.0)))
                .into(),
            self.number_input(number, value),
        ];
        if !unit.is_empty() {
            items.push(
                text(unit)
                    .font(typography::ui_font())
                    .size(self.px(typography::CAPTION))
                    .color(muted)
                    .into(),
            );
        }
        row(items).spacing(4).align_y(Alignment::Center).into()
    }

    /// One row per numeric field of a motion. The type itself is not editable;
    /// only the values of the current spring or tween are.
    pub(super) fn motion_rows(
        &self,
        layer: usize,
        element: usize,
        slot: MotionSlot,
        label: &'static str,
        motion: &Motion,
        muted: Color,
    ) -> Vec<Element<'_, Message>> {
        let mut rows = Vec::new();
        let number = |field| StageNumber::Motion {
            layer,
            element,
            slot,
            field,
        };
        match motion {
            Motion::None => {}
            Motion::Spring {
                stiffness,
                damping,
                mass,
                from,
                ..
            } => {
                rows.push(self.number_row(
                    format!("{label}·刚"),
                    number(MotionField::Stiffness),
                    *stiffness,
                    "",
                    muted,
                ));
                rows.push(self.number_row(
                    format!("{label}·阻"),
                    number(MotionField::Damping),
                    *damping,
                    "",
                    muted,
                ));
                rows.push(self.number_row(
                    format!("{label}·质"),
                    number(MotionField::Mass),
                    *mass,
                    "",
                    muted,
                ));
                rows.push(self.number_row(
                    format!("{label}·起y"),
                    number(MotionField::FromDy),
                    from.dy,
                    "",
                    muted,
                ));
                rows.push(self.number_row(
                    format!("{label}·起α"),
                    number(MotionField::FromOpacity),
                    from.opacity,
                    "",
                    muted,
                ));
            }
            Motion::Tween { ms, to, .. } => {
                rows.push(self.number_row(
                    format!("{label}·ms"),
                    number(MotionField::Ms),
                    *ms as f32,
                    "",
                    muted,
                ));
                rows.push(self.number_row(
                    format!("{label}·到y"),
                    number(MotionField::ToDy),
                    to.dy,
                    "",
                    muted,
                ));
                rows.push(self.number_row(
                    format!("{label}·到α"),
                    number(MotionField::ToOpacity),
                    to.opacity,
                    "",
                    muted,
                ));
            }
        }
        rows
    }
}

/// A read-only caption line under an element row. The picker cannot edit these
/// values, but hiding them made the scene file the only place to discover
/// font, spacing, opacity and motion settings.
pub(super) fn detail_lines(
    element: &SceneElement,
    line_tokens: Option<usize>,
) -> Vec<(String, bool)> {
    let mut lines = match element {
        SceneElement::Text(text) => {
            let dead_exit = !matches!(text.exit, Motion::None);
            vec![
                (format!("字重 {}", text.font.weight), false),
                (
                    format!(
                        "入 {} · 出 {}{}",
                        motion_label(&text.enter),
                        motion_label(&text.exit),
                        if dead_exit { "（未绘制）" } else { "" }
                    ),
                    dead_exit,
                ),
            ]
        }
        SceneElement::Tokens(tokens) => {
            let dead_exit = !matches!(tokens.exit, Motion::None);
            vec![
                (
                    format!(
                        "字重 {} · 间距 {:.2} · 透明度 已/当前/未来 {:.2}/{:.2}/{:.2}",
                        tokens.font.weight,
                        tokens.layout.space,
                        tokens.style.past,
                        tokens.style.active,
                        tokens.style.future
                    ),
                    false,
                ),
                (
                    format!(
                        "入 {} · 抬升 {} · 出 {}{}",
                        motion_label(&tokens.enter),
                        motion_label(&tokens.rise),
                        motion_label(&tokens.exit),
                        if dead_exit { "（未绘制）" } else { "" }
                    ),
                    dead_exit,
                ),
            ]
        }
        SceneElement::Image(image) => vec![(format!("不透明度 {:.2}", image.opacity), false)],
        SceneElement::Effect(effect) => vec![
            (
                format!("半径 {:.0} · 不透明度 {:.2}", effect.radius, effect.opacity),
                false,
            ),
            (
                format!(
                    "自转 {:.2} · 呼吸 {:.2} @ {:.2} Hz · 响度 {:.2}",
                    effect.spin, effect.pulse, effect.pulse_hz, effect.response
                ),
                false,
            ),
        ],
    };

    if let SceneElement::Text(text) = element
        && let TextBind::Token { index } = text.bind
        && let Some(count) = line_tokens
        && index >= count
    {
        lines.push((
            format!("当前行只有 {count} 个 token，索引 {index} 不绘制"),
            true,
        ));
    }
    lines
}

/// The scene file's motion settings, short enough for a caption. Spring
/// parameters are stiffness/damping; the full fields stay in the JSON.
pub(super) fn motion_label(motion: &Motion) -> String {
    match motion {
        Motion::None => "无".into(),
        Motion::Spring {
            stiffness, damping, ..
        } => format!("弹簧 {stiffness:.0}/{damping:.0}"),
        Motion::Tween { ms, .. } => format!("补间 {ms}ms"),
    }
}

/// A compact number for a text field: integers without decimals, the rest to
/// two places. The write path sanitizes, so the display is not the range check.
pub(super) fn format_number(value: f32) -> String {
    if (value - value.round()).abs() < 0.005 {
        format!("{value:.0}")
    } else {
        format!("{value:.2}")
    }
}

/// What a layer contains, derived rather than stored. Tokens win over other
/// elements because they are what the line sweep draws.
pub(super) fn layer_role(elements: &[SceneElement]) -> &'static str {
    if elements
        .iter()
        .any(|element| matches!(element, SceneElement::Tokens(_)))
    {
        "歌词"
    } else if elements.is_empty() {
        "空"
    } else {
        "元素"
    }
}

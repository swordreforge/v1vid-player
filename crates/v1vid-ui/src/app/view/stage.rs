//! Lyrics stage page: the layered canvas and what feeds it.
//!
//! The backdrop and the lyrics are separate canvases: the first follows the
//! camera by `background_parallax`, the second by its layer's parallax (1.0 by
//! default). Splitting them is what makes the speed difference possible
//! without sampling the layer below.

use iced::widget::{
    button, canvas, column, container, mouse_area, pick_list, row, scrollable, slider, text,
    text_input,
};
use iced::{Alignment, Color, Element, Length, Padding};

use super::super::types::{BackgroundDraft, StageNumberDraft};
use super::super::{App, Message, ShaderEditMessage, StageMessage};
use crate::stage::StageIssueLevel;
use crate::stage::scene::{
    Background, ChannelBuiltin, ChannelFilter, ChannelWrap, Element as SceneElement, Horizontal,
    Motion, Scene, ShaderChannel, TextBind, Vertical,
};
use crate::stage::scene_edit::{
    self, BackgroundKind, ElementEdit, ElementKind, MotionField, MotionSlot, OffsetAxis, Parallax,
    StageNumber,
};
use crate::stage::shader::{ChannelKey, ChannelSpec, Channels, empty_channels};
use crate::typography;

/// Resolves declared channels against the current cover. With no channels
/// declared, channel 0 stays the album cover, which is what scenes written
/// before the channel system expect.
fn resolve_channels(declared: &[ShaderChannel], cover: &Option<std::path::PathBuf>) -> Channels {
    let mut channels = empty_channels();

    if declared.is_empty() {
        if let Some(path) = cover {
            channels[0] = ChannelSpec::file(path.clone());
        }
        return channels;
    }

    for (index, channel) in declared.iter().take(4).enumerate() {
        let spec = if let Some(source) = &channel.source {
            ChannelSpec::file(Scene::resolve_path(std::path::Path::new(source)))
        } else {
            match channel.builtin {
                Some(ChannelBuiltin::Noise) => ChannelSpec {
                    key: ChannelKey::Noise,
                    ..ChannelSpec::none()
                },
                Some(ChannelBuiltin::Cover) => cover
                    .clone()
                    .map_or_else(ChannelSpec::none, ChannelSpec::file),
                Some(ChannelBuiltin::BufferA) => ChannelSpec::buffer(0),
                Some(ChannelBuiltin::BufferB) => ChannelSpec::buffer(1),
                Some(ChannelBuiltin::BufferC) => ChannelSpec::buffer(2),
                Some(ChannelBuiltin::BufferD) => ChannelSpec::buffer(3),
                None => ChannelSpec::none(),
            }
        };

        channels[index] = spec.with_sampling(
            matches!(channel.wrap, ChannelWrap::Repeat),
            matches!(channel.filter, ChannelFilter::Linear),
        );
    }

    channels
}

impl App {
    pub(crate) fn stage_page(&self) -> Element<'_, Message> {
        let scene = self.stage.scene();
        // While a seek is being dragged the daemon has not moved yet; the
        // preview is the only honest position.
        let position = if self.stage.playing() && !self.seeking {
            self.stage.position_ms()
        } else {
            self.display_position() as i64
        };
        let cursor = self.stage.cursor_at(position);
        let line = cursor.and_then(|cursor| self.stage.line(cursor.line_index));
        let camera = self.stage.camera();
        let background_parallax = scene.background_parallax;

        let background = self.preview_background(&scene.background);
        let paint = crate::stage::render::backdrop_paint(background.as_ref(), self.background());
        let backdrop = canvas(crate::stage::render::BackdropProgram {
            handle: if paint.cover {
                self.frost_handle()
            } else {
                None
            },
            offset: camera * background_parallax,
            paint,
        })
        .width(Length::Fill)
        .height(Length::Fill);

        let font = typography::ui_font();
        let mut layers: Vec<Element<'_, Message>> = vec![backdrop.into()];

        // The shader sits above the canvas backdrop so a translucent shader
        // still shows the cover, and below the words.
        if let Some(program) = &self.shader {
            let cover = self.stage_cover();

            if let Background::Shader {
                channels, buffers, ..
            } = &scene.background
            {
                let image_channels = resolve_channels(channels, &cover);
                let mut buffer_channels: [Option<Channels>; 4] = [None, None, None, None];
                for (slot, buffer) in buffers.iter().iter().enumerate() {
                    if let Some(buffer) = buffer {
                        buffer_channels[slot] =
                            Some(resolve_channels(&buffer.pass().channels, &cover));
                    }
                }

                // Auto DRS only lowers the buffer scale; the image pass has
                // its own fixed ratio so its softness does not drift.
                let buffer_scale = if self.auto_scale {
                    self.stage_auto_scale
                } else {
                    self.shader_scale
                };
                let program = program
                    .clone()
                    .with_pass_channels(image_channels, buffer_channels)
                    .with_buffer_scale(buffer_scale)
                    .with_image_scale(self.image_scale)
                    .with_clock(self.stage.clock(), self.loudness);
                layers.push(
                    iced::widget::shader::Shader::new(program)
                        .width(Length::Fill)
                        .height(Length::Fill)
                        .into(),
                );
            }
        }

        // One canvas per element, each following its own layer's parallax.
        // Text and image elements are counted in scene order so they can read
        // the animator and the loaded asset that belong to them.
        let mut text_index = 0usize;
        let mut image_index = 0usize;
        for layer in &scene.layers {
            for element in &layer.elements {
                match element {
                    crate::stage::scene::Element::Tokens(tokens) => {
                        layers.push(
                            canvas(crate::stage::render::StageProgram {
                                element: tokens,
                                line,
                                cursor,
                                parallax: layer.parallax,
                                font,
                                accent: self.accent(),
                                muted: self.muted(),
                                text: self.text_color(),
                                scale: self.text_scale.factor(),
                                camera,
                                line_motion: self.stage.line_motion(),
                                token_lift: self.stage.token_rise(),
                            })
                            .width(Length::Fill)
                            .height(Length::Fill)
                            .into(),
                        );
                    }
                    crate::stage::scene::Element::Text(text_element) => {
                        let motion = self.stage.text_motion(text_index);
                        text_index += 1;
                        layers.push(
                            canvas(crate::stage::render::TextProgram {
                                element: text_element,
                                line,
                                parallax: layer.parallax,
                                camera,
                                font,
                                accent: self.accent(),
                                muted: self.muted(),
                                text: self.text_color(),
                                scale: self.text_scale.factor(),
                                motion,
                            })
                            .width(Length::Fill)
                            .height(Length::Fill)
                            .into(),
                        );
                    }
                    crate::stage::scene::Element::Effect(effect_element) => {
                        layers.push(
                            canvas(crate::stage::render::EffectProgram {
                                element: effect_element,
                                clock: self.stage.clock(),
                                level: self.loudness,
                                parallax: layer.parallax,
                                camera,
                                accent: self.accent(),
                                muted: self.muted(),
                                text: self.text_color(),
                            })
                            .width(Length::Fill)
                            .height(Length::Fill)
                            .into(),
                        );
                    }
                    crate::stage::scene::Element::Image(image_element) => {
                        let asset = self.stage.image(image_index);
                        image_index += 1;
                        if let Some(asset) = asset {
                            layers.push(
                                canvas(crate::stage::render::ImageProgram {
                                    handle: &asset.handle,
                                    size: asset.size,
                                    anchor: image_element.anchor,
                                    opacity: image_element.opacity,
                                    parallax: layer.parallax,
                                    camera,
                                })
                                .width(Length::Fill)
                                .height(Length::Fill)
                                .into(),
                            );
                        }
                    }
                }
            }
        }

        // The hint canvas is another composited layer, so only add it when it
        // has something to say.
        let needs_hint =
            self.stage_notice.is_some() || line.is_none_or(|line| line.tokens.is_empty());
        if needs_hint {
            layers.push(
                canvas(crate::stage::render::HintProgram {
                    notice: self.stage_notice.as_deref(),
                    line,
                    font,
                    muted: self.muted(),
                    scale: self.text_scale.factor(),
                })
                .width(Length::Fill)
                .height(Length::Fill)
                .into(),
            );
        }

        // Scene picker chrome. The toggle sits below the floating top bar and
        // the panel below the toggle; both belong to the stage page, so they
        // vanish with it. `56` clears a collapsed bar, which is the only thing
        // on that row when nothing is hovered.
        let inset = self.safe_top_inset();
        if self.shader_edit.is_some() {
            // The workbench is a modal as well: while it is open the scene
            // picker stays hidden, and the dim behind it closes the editor.
            if let Some(overlay) = self.shader_editor_overlay() {
                let scrim = mouse_area(
                    container(text(""))
                        .width(Length::Fill)
                        .height(Length::Fill)
                        .style(|_theme| container::Style {
                            background: Some(iced::Background::Color(Color::from_rgba(
                                0.0, 0.0, 0.0, 0.55,
                            ))),
                            ..container::Style::default()
                        }),
                );
                // Closing drops the drafts, and a stray press on the dim is too
                // easy a way to lose an edit that was never written. With
                // something pending only `×` closes, which says so.
                let pending = self
                    .shader_edit
                    .as_ref()
                    .is_some_and(|editor| editor.drafts().iter().any(|draft| draft.dirty()));
                let scrim = if pending {
                    scrim
                } else {
                    scrim.on_press(Message::ShaderEdit(ShaderEditMessage::Close))
                };
                layers.push(scrim.into());
                layers.push(
                    container(overlay)
                        .width(Length::Fill)
                        .height(Length::Fill)
                        .align_x(Alignment::Center)
                        .align_y(Alignment::Center)
                        .padding(Padding {
                            top: inset + 12.0,
                            right: 16.0,
                            bottom: 16.0,
                            left: 16.0,
                        })
                        .into(),
                );
            }
        } else {
            layers.push(
                container(self.stage_editor_toggle())
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .align_x(Alignment::End)
                    .align_y(Alignment::Start)
                    .padding(Padding {
                        top: inset + 56.0,
                        right: 16.0,
                        ..Padding::default()
                    })
                    .into(),
            );
            if self.stage_editor {
                // The scene editor is a modal, not a card on the edge: a
                // dimmed stage behind it separates editing from playing, and a
                // click on the dim closes it. `Fill` plus a maximum size keeps
                // it usable in a small window and roomy in a large one; the
                // padding is the margin it never grows past.
                layers.push(
                    mouse_area(
                        container(text(""))
                            .width(Length::Fill)
                            .height(Length::Fill)
                            .style(|_theme| container::Style {
                                background: Some(iced::Background::Color(Color::from_rgba(
                                    0.0, 0.0, 0.0, 0.55,
                                ))),
                                ..container::Style::default()
                            }),
                    )
                    .on_press(Message::Stage(StageMessage::ToggleEditor))
                    .into(),
                );
                layers.push(
                    container(self.stage_editor_panel())
                        .width(Length::Fill)
                        .height(Length::Fill)
                        .align_x(Alignment::Center)
                        .align_y(Alignment::Center)
                        .padding(Padding {
                            top: inset + 12.0,
                            right: 16.0,
                            bottom: 16.0,
                            left: 16.0,
                        })
                        .into(),
                );
            }
        }

        iced::widget::stack(layers)
            .width(Length::Fill)
            .height(Length::Fill)
            .into()
    }

    fn stage_editor_toggle(&self) -> Element<'_, Message> {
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
    fn overlay_row(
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
    fn background_slider_row<'a>(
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
    fn move_button(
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
    fn number_input<'a>(&'a self, number: StageNumber, value: f32) -> Element<'a, Message> {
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

    fn number_row(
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
    fn motion_rows(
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

    /// The scene editor: a centred modal with the scene list on the left and
    /// the open scene's settings on the right.
    ///
    /// It used to be a 320 px card pinned under the top bar, which left the
    /// layer rows cramped and made three nested scrollables fight over the
    /// same gesture. The list keeps its own column, so the settings beside it
    /// have the full height of the pane and scroll exactly once.
    fn stage_editor_panel(&self) -> Element<'_, Message> {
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
    fn stage_editor_sidebar(&self) -> Element<'_, Message> {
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
    fn stage_editor_content(&self) -> Element<'_, Message> {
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
            if let Some(source) = self.stage_background_source.as_deref() {
                overlay_rows.push(
                    row![
                        text("文件")
                            .font(typography::ui_font())
                            .size(self.px(typography::CAPTION))
                            .color(muted)
                            .width(Length::Fixed(self.px(52.0))),
                        text_input("shaders/foo.glsl（相对数据目录）", source)
                            .font(typography::ui_font())
                            .size(self.px(typography::CAPTION))
                            .on_input(move |text| {
                                Message::Stage(StageMessage::BackgroundSource(text))
                            })
                            .on_submit(Message::Stage(StageMessage::BackgroundSourceCommit))
                            .padding(4)
                            .width(Length::Fill),
                        button(
                            text("应用")
                                .font(typography::ui_font())
                                .size(self.px(typography::CAPTION)),
                        )
                        .on_press(Message::Stage(StageMessage::BackgroundSourceCommit))
                        .padding([3, 6])
                        .style(crate::glass::glass(accent, muted, 5.0)),
                        button(
                            text("×")
                                .font(typography::ui_font())
                                .size(self.px(typography::CAPTION)),
                        )
                        .on_press(Message::Stage(StageMessage::BackgroundSourceCancel))
                        .padding([3, 6])
                        .style(crate::glass::glass(accent, muted, 5.0)),
                    ]
                    .spacing(4)
                    .align_y(Alignment::Center)
                    .into(),
                );
            }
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

/// A read-only caption line under an element row. The picker cannot edit these
/// values, but hiding them made the scene file the only place to discover
/// font, spacing, opacity and motion settings.
fn detail_lines(element: &SceneElement, line_tokens: Option<usize>) -> Vec<(String, bool)> {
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
fn motion_label(motion: &Motion) -> String {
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
fn format_number(value: f32) -> String {
    if (value - value.round()).abs() < 0.005 {
        format!("{value:.0}")
    } else {
        format!("{value:.2}")
    }
}

/// What a layer contains, derived rather than stored. Tokens win over other
/// elements because they are what the line sweep draws.
fn layer_role(elements: &[SceneElement]) -> &'static str {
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stage::scene::{ImageElement, TextElement, TokensElement};
    use crate::stage::spring::{Ease, Property};

    #[test]
    fn a_dead_exit_is_flagged_in_the_details() {
        let element = SceneElement::Text(TextElement {
            exit: Motion::Tween {
                ms: 240,
                ease: Ease::default(),
                to: Property::default(),
            },
            ..TextElement::default()
        });

        let lines = detail_lines(&element, None);

        assert!(
            lines
                .iter()
                .any(|(line, warning)| *warning && line.contains("未绘制")),
            "{lines:?}"
        );
    }

    #[test]
    fn a_tokens_element_shows_style_and_motion() {
        let element = SceneElement::Tokens(TokensElement::default());

        let lines = detail_lines(&element, None);

        assert!(
            lines.iter().any(|(line, _)| line.contains("间距")),
            "{lines:?}"
        );
        assert!(
            lines.iter().any(|(line, _)| line.contains("抬升")),
            "{lines:?}"
        );
    }

    #[test]
    fn an_image_has_no_motion_line() {
        let element = SceneElement::Image(ImageElement {
            source: "x.png".into(),
            ..ImageElement::default()
        });

        let lines = detail_lines(&element, None);

        assert_eq!(lines.len(), 1, "{lines:?}");
        assert!(lines[0].0.contains("不透明度"), "{lines:?}");
    }

    #[test]
    fn numbers_are_shown_without_float_noise() {
        assert_eq!(format_number(120.0), "120");
        assert_eq!(format_number(-30.0), "-30");
        assert_eq!(format_number(0.18), "0.18");
    }

    #[test]
    fn a_token_index_past_the_current_line_is_flagged() {
        let element = SceneElement::Text(TextElement {
            bind: TextBind::Token { index: 3 },
            ..TextElement::default()
        });

        let lines = detail_lines(&element, Some(2));

        assert!(
            lines
                .iter()
                .any(|(line, warning)| *warning && line.contains("当前行只有 2 个 token")),
            "{lines:?}"
        );
        assert!(
            detail_lines(&element, Some(5))
                .iter()
                .all(|(_, warning)| !*warning),
            "a valid index is not a warning"
        );
    }

    #[test]
    fn a_layer_role_follows_its_content() {
        assert_eq!(layer_role(&[]), "空");
        assert_eq!(
            layer_role(&[SceneElement::Tokens(TokensElement::default())]),
            "歌词"
        );
        assert_eq!(
            layer_role(&[SceneElement::Image(ImageElement {
                source: "x.png".into(),
                ..ImageElement::default()
            })]),
            "元素"
        );
    }

    /// The editor is a centred window, not the 320 px card pinned to the right
    /// edge it used to be. The pane's own fill matches the theme background, so
    /// the test measures its accent border, which is the only edge that shows.
    #[test]
    fn the_scene_editor_is_a_centred_pane() {
        let app = App::default();
        let theme = app.theme();
        let element: Element<'_, Message> = container(app.stage_editor_panel())
            .width(Length::Fill)
            .height(Length::Fill)
            .align_x(Alignment::Center)
            .align_y(Alignment::Center)
            .padding(16)
            .into();

        let mut ui = iced_test::simulator(element);
        let snapshot = ui.snapshot(&theme).unwrap();

        // `matches_image` names the file after the renderer, so read the
        // directory back instead of assuming the path.
        let dir = std::env::temp_dir().join(format!("v1vid-scene-pane-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let target = dir.join("pane.png");
        assert!(snapshot.matches_image(&target).unwrap());
        let written = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .map(|entry| entry.path())
            .find(|path| path.extension().is_some_and(|extension| extension == "png"))
            .expect("iced_test writes the snapshot");
        let image = image::open(written).unwrap().to_rgba8();
        let _ = std::fs::remove_dir_all(&dir);

        // `iced_test` renders at scale 2, and the element carries no safe
        // inset, so one physical pixel row is outside the pane.
        let (width, height) = image.dimensions();
        let outside = *image.get_pixel(width / 2, 1);
        let row = height / 2;
        let differs = |x: u32| {
            let pixel = image.get_pixel(x, row);
            pixel
                .0
                .iter()
                .zip(outside.0.iter())
                .map(|(a, b)| u32::from(a.abs_diff(*b)))
                .sum::<u32>()
                > 8
        };

        let left = (0..width).find(|x| differs(*x)).expect("left border");
        let right = (0..width)
            .rev()
            .find(|x| differs(*x))
            .expect("right border");
        let pane = right - left;

        // `iced_test` renders a 1024x768 window, and the pane's maximum is
        // wider than the margins leave; the old 320 px card failed this.
        assert!(
            pane > width * 4 / 5,
            "the pane should fill the window up to its maximum, got {left}..{right} of {width}"
        );
        let centre_offset = (left + right) as i64 / 2 - width as i64 / 2;
        assert!(
            centre_offset.abs() < width as i64 / 10,
            "the pane should be centred, off by {centre_offset}px"
        );
    }
}

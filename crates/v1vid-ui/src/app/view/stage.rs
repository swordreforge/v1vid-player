//! Lyrics stage page: the layered canvas and what feeds it.
//!
//! The backdrop and the lyrics are separate canvases: the first follows the
//! camera by its layer's parallax, the second by 1.0. Splitting them is what
//! makes the speed difference possible without sampling the layer below.

use iced::widget::{
    button, canvas, column, container, pick_list, row, scrollable, text, text_input,
};
use iced::{Alignment, Color, Element, Length, Padding};

use super::super::{App, Message, ShaderEditMessage, StageMessage};
use crate::stage::StageIssueLevel;
use crate::stage::scene::{
    Background, ChannelBuiltin, ChannelFilter, ChannelWrap, Element as SceneElement, Horizontal,
    Scene, ShaderChannel, Vertical,
};
use crate::stage::scene_edit::{self, ElementEdit, Parallax};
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

        let paint = crate::stage::render::backdrop_paint(&scene.background, self.background());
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
            // The workbench covers the right side of the stage; the picker
            // would sit underneath it.
            if let Some(overlay) = self.shader_editor_overlay() {
                layers.push(
                    container(overlay)
                        .width(Length::Fill)
                        .height(Length::Fill)
                        .align_x(Alignment::End)
                        .padding(Padding {
                            top: inset + 8.0,
                            right: 12.0,
                            bottom: 12.0,
                            left: 12.0,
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
                layers.push(
                    container(self.stage_editor_panel())
                        .width(Length::Fill)
                        .height(Length::Fill)
                        .align_x(Alignment::End)
                        .align_y(Alignment::Start)
                        .padding(Padding {
                            top: inset + 92.0,
                            right: 16.0,
                            ..Padding::default()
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
            delete.into(),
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

        row(top).spacing(4).align_y(Alignment::Center).into()
    }

    /// Scene file picker.
    ///
    /// Only the file is chosen here: layers, parallax and channels are still
    /// authored in the scene JSON. The panel exists so switching and reloading
    /// no longer means editing `ui.json` and restarting the window.
    fn stage_editor_panel(&self) -> Element<'_, Message> {
        let accent = self.accent();
        let muted = self.muted();

        // Only a shader background has passes to check; a colour or cover
        // scene would make the button a no-op.
        let shader_passes = match &self.stage.scene().background {
            Background::Shader {
                buffers, common, ..
            } => Some(1 + usize::from(common.is_some()) + buffers.iter().iter().flatten().count()),
            _ => None,
        };

        let mut rows: Vec<Element<'_, Message>> = vec![
            row![
                text("演出场景")
                    .font(typography::ui_font())
                    .size(self.px(typography::TITLE))
                    .color(accent),
                text(format!("{} 个", self.stage_scenes.len()))
                    .font(typography::ui_font())
                    .size(self.px(typography::CAPTION))
                    .color(muted),
            ]
            .spacing(8)
            .align_y(Alignment::Center)
            .into(),
        ];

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

        rows.push(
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
                .padding(6)
                .style(crate::glass::glass(accent, self.text_color(), 6.0)),
            ]
            .spacing(6)
            .align_y(Alignment::Center)
            .into(),
        );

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
                .padding(6)
                .style(crate::glass::glass(
                    accent,
                    Color::from_rgb(0.95, 0.55, 0.45),
                    6.0,
                ))
            } else {
                button(crate::icons::trash(muted, 15.0))
                    .on_press(Message::Stage(StageMessage::SceneDelete(path.clone())))
                    .padding(6)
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

        // Shrink to the files there are; a fixed 220 left a blank block under a
        // short list, which read as if the panel had lost its content.
        let list_height = (entries.len() as f32 * 32.0).clamp(36.0, 220.0);
        rows.push(
            scrollable(column(entries).spacing(4))
                .height(Length::Fixed(self.px(list_height)))
                .into(),
        );

        // Non-shader overlays. Only the enum fields a picker can offer are
        // editable here; numeric knobs stay in the scene JSON.
        let scene = self.stage.scene();
        if !scene.layers.is_empty() {
            // The picker lists files; this section edits the one that is open.
            // Say so, or it reads like the layers belong to the whole list.
            let active = self.stage_scene.as_ref().map_or_else(
                || "内置默认场景".to_string(),
                |path| {
                    path.file_name().map_or_else(
                        || path.display().to_string(),
                        |name| name.to_string_lossy().into_owned(),
                    )
                },
            );
            rows.push(
                row![
                    text("叠加层")
                        .font(typography::ui_font())
                        .size(self.px(typography::TITLE))
                        .color(accent),
                    text(format!("当前 · {active}"))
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

            let mut overlay_rows: Vec<Element<'_, Message>> = Vec::new();
            overlay_rows.push(
                row![
                    text("背景")
                        .font(typography::ui_font())
                        .size(self.px(typography::CAPTION))
                        .color(accent)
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
                ]
                .spacing(6)
                .align_y(Alignment::Center)
                .into(),
            );

            for (layer_index, layer) in scene.layers.iter().enumerate() {
                let options = scene_edit::parallax_options(layer.parallax);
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
                    ]
                    .spacing(6)
                    .align_y(Alignment::Center)
                    .into(),
                );

                for (element_index, element) in layer.elements.iter().enumerate() {
                    overlay_rows.push(self.overlay_row(layer_index, element_index, element));
                }
            }
            let overlay_height = ((scene.layers.len() as f32 + 1.0) * 30.0
                + scene
                    .layers
                    .iter()
                    .map(|layer| layer.elements.len() as f32 * 34.0)
                    .sum::<f32>())
            .clamp(100.0, 270.0);
            rows.push(
                scrollable(column(overlay_rows).spacing(6))
                    .height(Length::Fixed(self.px(overlay_height)))
                    .into(),
            );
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

        rows.push(
            row![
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
                button(
                    text("关闭")
                        .font(typography::ui_font())
                        .size(self.px(typography::CAPTION))
                )
                .on_press(Message::Stage(StageMessage::ToggleEditor))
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
            text("选中即应用并写入 ui.json；解析失败时保留当前画面，改完文件按「重新加载」。场景放在 ~/.local/share/v1vid/scenes/。")
                .font(typography::ui_font())
                .size(self.px(typography::CAPTION))
                .color(muted)
                .into(),
        );

        let (base, alpha) = self.panel_fill();
        container(column(rows).spacing(8))
            .width(Length::Fixed(320.0))
            .padding(12)
            .style(crate::glass::glass_panel(base, accent, 8.0, alpha))
            .into()
    }
}

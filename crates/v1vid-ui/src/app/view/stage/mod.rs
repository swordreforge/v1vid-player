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

use crate::app::types::{BackgroundDraft, StageNumberDraft};
use crate::app::{App, Message, ShaderEditMessage, StageMessage};
use crate::stage::StageIssueLevel;
use crate::stage::effect::{EffectBatch, EffectProgram};
use crate::stage::scene::{
    Background, Element as SceneElement, Horizontal, Motion, TextBind, Vertical,
};
use crate::stage::scene_edit::{
    self, BackgroundKind, ElementEdit, ElementKind, MotionField, MotionSlot, OffsetAxis, Parallax,
    StageNumber,
};
use crate::typography;

mod editor;
mod overlay;
#[cfg(test)]
mod tests;

#[cfg(test)]
use overlay::*;

/// Emits one instanced SDF shader batch for a contiguous run of effects in a
/// layer. Keeping runs contiguous preserves the scene's element stacking order.
#[allow(clippy::too_many_arguments)]
fn push_effect_batch<'a>(
    layers: &mut Vec<Element<'a, Message>>,
    batch: &'a EffectBatch,
    slot: usize,
    clock: f32,
    level: f32,
    camera: f32,
    accent: Color,
    muted: Color,
    text: Color,
) {
    layers.push(
        iced::widget::shader::Shader::new(EffectProgram {
            batch,
            slot,
            clock,
            level,
            camera,
            accent,
            muted,
            text,
        })
        .width(Length::Fill)
        .height(Length::Fill)
        .into(),
    );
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
        if let Some(program) = &self.shader
            && let Background::Shader { .. } = &scene.background
        {
            let revision = self.stage.revision();
            let cover = self.stage_cover_ref();
            let cached = self
                .stage_channels
                .as_ref()
                .filter(|cache| cache.revision == revision && cache.cover.as_deref() == cover);
            // A test or a paint before the next `update` can ask for the
            // view without a cache; resolve locally without storing.
            let fallback;
            let (image_channels, buffer_channels) = match cached {
                Some(cache) => (&cache.image, &cache.buffers),
                None => {
                    fallback = crate::app::services::resolve_stage_channels_for_view(
                        scene, revision, cover,
                    );
                    (&fallback.image, &fallback.buffers)
                }
            };

            // Auto DRS only lowers the buffer scale; the image pass has
            // its own fixed ratio so its softness does not drift.
            let buffer_scale = if self.auto_scale {
                self.stage_auto_scale
            } else {
                self.shader_scale
            };
            let program = program
                .clone()
                .with_pass_channels_ref(image_channels, buffer_channels)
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

        // One canvas per element, each following its own layer's parallax.
        // Text and image elements are counted in scene order so they can read
        // the animator and the loaded asset that belong to them. Contiguous
        // effects become one instanced SDF batch (one draw call per run).
        let mut text_index = 0usize;
        let mut image_index = 0usize;
        let mut effect_batch_index = 0usize;
        let mut effect_slot = 0usize;
        let effect_batches = self.stage.effect_batches();
        let clock = self.stage.clock();
        let accent = self.accent();
        let muted = self.muted();
        let text_color = self.text_color();
        let level = self.loudness;
        for layer in &scene.layers {
            let mut in_effects = false;
            for element in &layer.elements {
                if let SceneElement::Effect(_) = element {
                    if !in_effects {
                        in_effects = true;
                        if let Some(batch) = effect_batches.get(effect_batch_index) {
                            push_effect_batch(
                                &mut layers,
                                batch,
                                effect_slot,
                                clock,
                                level,
                                camera,
                                accent,
                                muted,
                                text_color,
                            );
                        }
                        effect_batch_index += 1;
                        effect_slot += 1;
                    }
                    continue;
                }
                in_effects = false;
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
                    crate::stage::scene::Element::Effect(_) => {}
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
}

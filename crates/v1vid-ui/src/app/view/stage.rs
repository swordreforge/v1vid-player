//! Lyrics stage page: the layered canvas and what feeds it.
//!
//! The backdrop and the lyrics are separate canvases: the first follows the
//! camera by its layer's parallax, the second by 1.0. Splitting them is what
//! makes the speed difference possible without sampling the layer below.

use iced::widget::canvas;
use iced::{Element, Length};

use super::super::{App, Message};
use crate::stage::scene::{
    Background, ChannelBuiltin, ChannelFilter, ChannelWrap, Scene, ShaderChannel,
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
        let background_parallax = scene.layers.first().map_or(0.15, |layer| layer.parallax);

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
            let cover = self
                .player
                .track
                .as_ref()
                .and_then(|track| track.cover_path.as_ref())
                .map(std::path::PathBuf::from);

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

                let program = program
                    .clone()
                    .with_pass_channels(image_channels, buffer_channels)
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

        iced::widget::stack(layers)
            .width(Length::Fill)
            .height(Length::Fill)
            .into()
    }
}

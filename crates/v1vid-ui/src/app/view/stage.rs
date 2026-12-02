//! Lyrics stage page: the layered canvas and what feeds it.
//!
//! The backdrop and the lyrics are separate canvases: the first follows the
//! camera by its layer's parallax, the second by 1.0. Splitting them is what
//! makes the speed difference possible without sampling the layer below.

use iced::widget::canvas;
use iced::{Element, Length};

use super::super::{App, Message};
use crate::typography;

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

        // One canvas per token element, each following its own layer's
        // parallax. A scene with two elements in different layers therefore
        // moves them at different speeds.
        for layer in &scene.layers {
            for element in &layer.elements {
                let crate::stage::scene::Element::Tokens(tokens) = element else {
                    continue;
                };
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

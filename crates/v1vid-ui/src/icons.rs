//! Small vector icons drawn with `iced`'s canvas, so the UI needs no image or
//! SVG assets for its controls.

use std::marker::PhantomData;

use iced::widget::canvas;
use iced::widget::canvas::{Frame, Geometry, Path, Program, Stroke};
use iced::{Color, Element, Length, Point, Rectangle, Theme};

/// A trash can outline, used for the per-row delete action in playlists.
///
/// The message type is only a parameter so the canvas can be dropped into any
/// view; the icon itself never produces messages.
pub struct TrashIcon<Message> {
    color: Color,
    message: PhantomData<Message>,
}

impl<Message> TrashIcon<Message> {
    pub fn new(color: Color) -> Self {
        Self {
            color,
            message: PhantomData,
        }
    }
}

impl<Message> Program<Message, Theme, iced::Renderer> for TrashIcon<Message> {
    type State = ();

    fn draw(
        &self,
        _state: &(),
        renderer: &iced::Renderer,
        _theme: &Theme,
        bounds: Rectangle,
        _cursor: iced::mouse::Cursor,
    ) -> Vec<Geometry> {
        let mut frame = Frame::new(renderer, bounds.size());

        // Work in a unit square so the icon scales with the button size.
        let scale = bounds.width.min(bounds.height);
        let left = (bounds.width - scale) / 2.0;
        let top = (bounds.height - scale) / 2.0;
        let at = |x: f32, y: f32| Point::new(left + x * scale, top + y * scale);

        let stroke = Stroke::default()
            .with_width((scale * 0.075).max(1.0))
            .with_color(self.color);

        // Lid.
        frame.stroke(&Path::line(at(0.18, 0.26), at(0.82, 0.26)), stroke);
        // Handle.
        frame.stroke(&Path::line(at(0.38, 0.26), at(0.38, 0.16)), stroke);
        frame.stroke(&Path::line(at(0.62, 0.26), at(0.62, 0.16)), stroke);
        frame.stroke(&Path::line(at(0.38, 0.16), at(0.62, 0.16)), stroke);

        // Body: slightly tapered sides.
        frame.stroke(&Path::line(at(0.26, 0.26), at(0.30, 0.82)), stroke);
        frame.stroke(&Path::line(at(0.74, 0.26), at(0.70, 0.82)), stroke);
        frame.stroke(&Path::line(at(0.30, 0.82), at(0.70, 0.82)), stroke);

        // Two vertical ribs.
        frame.stroke(&Path::line(at(0.43, 0.38), at(0.44, 0.72)), stroke);
        frame.stroke(&Path::line(at(0.57, 0.38), at(0.56, 0.72)), stroke);

        vec![frame.into_geometry()]
    }
}

/// Returns a canvas element drawing the trash icon at the requested size.
pub fn trash<'a, Message: 'a>(color: Color, size: f32) -> Element<'a, Message> {
    canvas(TrashIcon::<Message>::new(color))
        .width(Length::Fixed(size))
        .height(Length::Fixed(size))
        .into()
}

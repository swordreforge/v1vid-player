//! A canvas that places children at absolute positions.
//!
//! `iced`'s `pin` shrinks the space available to its content to whatever is left
//! after the pinned position, so widgets further right or down get less and less
//! room and the wall tiles end up with different sizes. This widget gives every
//! child exactly the bounds it was told to occupy.

use iced::advanced::widget::{Tree, tree};
use iced::advanced::{Clipboard, Layout, Shell, Widget, layout, mouse, renderer};
use iced::{Element, Event, Length, Point, Rectangle, Size};

pub struct Placed<'a, Message> {
    pub element: Element<'a, Message>,
    pub position: Point,
    pub size: Size,
}

pub struct Canvas<'a, Message> {
    children: Vec<Placed<'a, Message>>,
    width: Length,
    height: Length,
    size: Size,
    /// Optional pointer-move gate. Returning `None` suppresses the message;
    /// the wall uses this to publish only when the hovered tile changes.
    on_hover_move: Option<Box<dyn Fn(Point) -> Option<Message> + 'a>>,
}

impl<'a, Message> Canvas<'a, Message> {
    pub fn new(
        children: Vec<Placed<'a, Message>>,
        width: Length,
        height: Length,
        size: Size,
    ) -> Self {
        Self {
            children,
            width,
            height,
            size,
            on_hover_move: None,
        }
    }

    /// Adds a pointer-move gate to the canvas. Returning `None` suppresses the
    /// message, so moving within one hovered child no longer publishes on every
    /// pixel.
    pub fn on_hover_move(mut self, listener: impl Fn(Point) -> Option<Message> + 'a) -> Self {
        self.on_hover_move = Some(Box::new(listener));
        self
    }
}

impl<Message> Widget<Message, iced::Theme, iced::Renderer> for Canvas<'_, Message> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::stateless()
    }

    fn state(&self) -> tree::State {
        tree::State::None
    }

    fn children(&self) -> Vec<Tree> {
        self.children
            .iter()
            .map(|child| Tree::new(&child.element))
            .collect()
    }

    fn diff(&self, tree: &mut Tree) {
        tree.diff_children(
            &self
                .children
                .iter()
                .map(|child| &child.element)
                .collect::<Vec<_>>(),
        );
    }

    fn size(&self) -> Size<Length> {
        Size::new(self.width, self.height)
    }

    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &iced::Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        let size = limits.width(self.width).height(self.height).resolve(
            self.width,
            self.height,
            self.size,
        );

        let nodes = self
            .children
            .iter_mut()
            .zip(&mut tree.children)
            .map(|(child, tree)| {
                let exact = layout::Limits::new(Size::ZERO, child.size);

                child
                    .element
                    .as_widget_mut()
                    .layout(tree, renderer, &exact)
                    .move_to(child.position)
            })
            .collect();

        layout::Node::with_children(size, nodes)
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &iced::Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
        viewport: &Rectangle,
    ) {
        for ((child, tree), layout) in self
            .children
            .iter_mut()
            .zip(&mut tree.children)
            .zip(layout.children())
        {
            child.element.as_widget_mut().update(
                tree, event, layout, cursor, renderer, clipboard, shell, viewport,
            );

            if shell.is_event_captured() {
                return;
            }
        }

        if let Event::Mouse(mouse::Event::CursorMoved { .. }) = event
            && let Some(listener) = &self.on_hover_move
            && let Some(position) = cursor.position_in(layout.bounds())
            && let Some(message) = listener(position)
        {
            shell.publish(message);
        }
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut iced::Renderer,
        theme: &iced::Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        let Some(clipped) = layout.bounds().intersection(viewport) else {
            return;
        };

        for ((child, tree), layout) in self
            .children
            .iter()
            .zip(&tree.children)
            .zip(layout.children())
        {
            if layout.bounds().intersection(&clipped).is_none() {
                continue;
            }

            child
                .element
                .as_widget()
                .draw(tree, renderer, theme, style, layout, cursor, &clipped);
        }
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &iced::Renderer,
    ) -> mouse::Interaction {
        self.children
            .iter()
            .zip(&tree.children)
            .zip(layout.children())
            .filter(|((_, _), child_layout)| cursor.is_over(child_layout.bounds()))
            .map(|((child, tree), child_layout)| {
                child.element.as_widget().mouse_interaction(
                    tree,
                    child_layout,
                    cursor,
                    viewport,
                    renderer,
                )
            })
            .find(|interaction| *interaction != mouse::Interaction::None)
            .unwrap_or(mouse::Interaction::None)
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        renderer: &iced::Renderer,
        _viewport: &Rectangle,
        _translation: iced::Vector,
    ) -> Option<iced::advanced::overlay::Element<'b, Message, iced::Theme, iced::Renderer>> {
        let _ = (tree, layout, renderer);
        None
    }
}

impl<'a, Message> From<Canvas<'a, Message>> for Element<'a, Message>
where
    Message: 'a,
{
    fn from(canvas: Canvas<'a, Message>) -> Self {
        Element::new(canvas)
    }
}

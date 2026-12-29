//! Resize handle, VS Code's "sash": a thin strip along one edge of a part
//! (side bar, panel, ...) that shows a resize cursor and reports the part's
//! new size while dragged. It wraps the part instead of taking layout space,
//! so borders and backgrounds stay where they were.

use iced::advanced::layout::{self, Layout};
use iced::advanced::widget::{Operation, Tree, tree};
use iced::advanced::{Clipboard, Shell, Widget, mouse, overlay, renderer};
use iced::{Element, Event, Length, Point, Rectangle, Size, Vector};

/// The edge of the wrapped part that is dragged.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Edge {
    Left,
    Right,
    Top,
}

/// VS Code's sash size.
const THICKNESS: f32 = 4.0;
/// Room left between a dragged edge and the window border.
const MARGIN: f32 = 100.0;

pub struct Sash<'a, M, Theme, R> {
    content: Element<'a, M, Theme, R>,
    edge: Edge,
    /// Current width (side edges) or height (top edge) of the part.
    size: f32,
    on_resize: Box<dyn Fn(f32) -> M + 'a>,
}

#[derive(Default)]
struct State {
    /// Pointer position along the drag axis and the part's size at the press.
    drag: Option<(f32, f32)>,
}

impl<'a, M, Theme, R> Sash<'a, M, Theme, R> {
    pub fn new(
        content: impl Into<Element<'a, M, Theme, R>>,
        edge: Edge,
        size: f32,
        on_resize: impl Fn(f32) -> M + 'a,
    ) -> Self {
        Self {
            content: content.into(),
            edge,
            size,
            on_resize: Box::new(on_resize),
        }
    }

    fn strip(&self, bounds: Rectangle) -> Rectangle {
        match self.edge {
            Edge::Left => Rectangle {
                width: THICKNESS,
                ..bounds
            },
            Edge::Right => Rectangle {
                x: bounds.x + bounds.width - THICKNESS,
                width: THICKNESS,
                ..bounds
            },
            Edge::Top => Rectangle {
                height: THICKNESS,
                ..bounds
            },
        }
    }

    /// The pointer's coordinate along the drag axis, kept inside the window.
    fn axis(&self, p: Point, viewport: &Rectangle) -> f32 {
        let (v, start, len) = match self.edge {
            Edge::Left | Edge::Right => (p.x, viewport.x, viewport.width),
            Edge::Top => (p.y, viewport.y, viewport.height),
        };
        v.clamp(start + MARGIN, (start + len - MARGIN).max(start + MARGIN))
    }

    fn interaction(&self) -> mouse::Interaction {
        match self.edge {
            Edge::Left | Edge::Right => mouse::Interaction::ResizingHorizontally,
            Edge::Top => mouse::Interaction::ResizingVertically,
        }
    }
}

/// Size after the pointer moved from `from` to `to` along the axis: a right
/// edge grows with the pointer, a left or top edge against it.
fn resized(edge: Edge, size: f32, from: f32, to: f32) -> f32 {
    match edge {
        Edge::Right => size + (to - from),
        Edge::Left | Edge::Top => size - (to - from),
    }
}

impl<M, Theme, R: renderer::Renderer> Widget<M, Theme, R> for Sash<'_, M, Theme, R> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<State>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(State::default())
    }

    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.content)]
    }

    fn diff(&self, tree: &mut Tree) {
        tree.diff_children(std::slice::from_ref(&self.content));
    }

    fn size(&self) -> Size<Length> {
        self.content.as_widget().size()
    }

    fn layout(&mut self, tree: &mut Tree, renderer: &R, limits: &layout::Limits) -> layout::Node {
        self.content
            .as_widget_mut()
            .layout(&mut tree.children[0], renderer, limits)
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &R,
        operation: &mut dyn Operation,
    ) {
        self.content
            .as_widget_mut()
            .operate(&mut tree.children[0], layout, renderer, operation);
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &R,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, M>,
        viewport: &Rectangle,
    ) {
        let strip = self.strip(layout.bounds());
        let state: &mut State = tree.state.downcast_mut();
        match event {
            // The sash sits above the part's own content, so it sees presses first.
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left))
                if cursor.is_over(strip) =>
            {
                if let Some(p) = cursor.position() {
                    state.drag = Some((self.axis(p, viewport), self.size));
                    shell.capture_event();
                    return;
                }
            }
            Event::Mouse(mouse::Event::CursorMoved { position }) => {
                if let Some((from, size)) = state.drag {
                    let to = self.axis(*position, viewport);
                    shell.publish((self.on_resize)(resized(self.edge, size, from, to)));
                    shell.capture_event();
                    return;
                }
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left))
                if state.drag.take().is_some() =>
            {
                shell.capture_event();
                return;
            }
            _ => {}
        }
        self.content.as_widget_mut().update(
            &mut tree.children[0],
            event,
            layout,
            cursor,
            renderer,
            clipboard,
            shell,
            viewport,
        );
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &R,
    ) -> mouse::Interaction {
        let state: &State = tree.state.downcast_ref();
        if state.drag.is_some() || cursor.is_over(self.strip(layout.bounds())) {
            return self.interaction();
        }
        self.content.as_widget().mouse_interaction(
            &tree.children[0],
            layout,
            cursor,
            viewport,
            renderer,
        )
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut R,
        theme: &Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        self.content.as_widget().draw(
            &tree.children[0],
            renderer,
            theme,
            style,
            layout,
            cursor,
            viewport,
        );
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        renderer: &R,
        viewport: &Rectangle,
        translation: Vector,
    ) -> Option<overlay::Element<'b, M, Theme, R>> {
        self.content.as_widget_mut().overlay(
            &mut tree.children[0],
            layout,
            renderer,
            viewport,
            translation,
        )
    }
}

impl<'a, M: 'a, Theme: 'a, R: renderer::Renderer + 'a> From<Sash<'a, M, Theme, R>>
    for Element<'a, M, Theme, R>
{
    fn from(sash: Sash<'a, M, Theme, R>) -> Self {
        Element::new(sash)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edges_grow_away_from_the_part() {
        // Side bar on the left: dragging its right edge right widens it.
        assert_eq!(resized(Edge::Right, 260.0, 300.0, 340.0), 300.0);
        // Side bar on the right: dragging its left edge left widens it.
        assert_eq!(resized(Edge::Left, 260.0, 900.0, 860.0), 300.0);
        // Panel: dragging its top edge up makes it taller.
        assert_eq!(resized(Edge::Top, 180.0, 600.0, 550.0), 230.0);
        // And back: dragging the other way shrinks each of them.
        assert_eq!(resized(Edge::Right, 260.0, 300.0, 260.0), 220.0);
        assert_eq!(resized(Edge::Left, 260.0, 900.0, 950.0), 210.0);
        assert_eq!(resized(Edge::Top, 180.0, 600.0, 650.0), 130.0);
    }

    fn sash(edge: Edge) -> Sash<'static, f32, iced::Theme, iced::Renderer> {
        Sash::new(iced::widget::Space::new(), edge, 100.0, |s| s)
    }

    #[test]
    fn the_strip_hugs_the_dragged_edge() {
        let part = Rectangle::new(Point::new(50.0, 40.0), Size::new(260.0, 600.0));
        let strip = |edge| sash(edge).strip(part);
        assert_eq!(
            strip(Edge::Right),
            Rectangle::new(Point::new(306.0, 40.0), Size::new(THICKNESS, 600.0))
        );
        assert_eq!(
            strip(Edge::Left),
            Rectangle::new(Point::new(50.0, 40.0), Size::new(THICKNESS, 600.0))
        );
        assert_eq!(
            strip(Edge::Top),
            Rectangle::new(Point::new(50.0, 40.0), Size::new(260.0, THICKNESS))
        );
    }

    #[test]
    fn dragging_stays_inside_the_window() {
        let window = Rectangle::new(Point::ORIGIN, Size::new(1000.0, 800.0));
        let side = sash(Edge::Right);
        assert_eq!(side.axis(Point::new(500.0, 9999.0), &window), 500.0);
        assert_eq!(side.axis(Point::new(-40.0, 0.0), &window), MARGIN);
        assert_eq!(side.axis(Point::new(5000.0, 0.0), &window), 1000.0 - MARGIN);
        let top = sash(Edge::Top);
        assert_eq!(top.axis(Point::new(9999.0, 300.0), &window), 300.0);
        assert_eq!(top.axis(Point::new(0.0, 790.0), &window), 800.0 - MARGIN);
        // A window smaller than both margins doesn't invert the range (clamp would panic).
        let tiny = Rectangle::new(Point::ORIGIN, Size::new(150.0, 150.0));
        assert_eq!(side.axis(Point::new(10.0, 0.0), &tiny), MARGIN);
        assert_eq!(side.axis(Point::new(140.0, 0.0), &tiny), MARGIN);
    }

    #[test]
    fn cursor_shows_the_drag_direction() {
        assert_eq!(
            sash(Edge::Right).interaction(),
            mouse::Interaction::ResizingHorizontally
        );
        assert_eq!(
            sash(Edge::Left).interaction(),
            mouse::Interaction::ResizingHorizontally
        );
        assert_eq!(
            sash(Edge::Top).interaction(),
            mouse::Interaction::ResizingVertically
        );
    }
}

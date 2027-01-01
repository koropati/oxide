//! Mouse input for the text area. `mouse_area` can't tell *where* a click
//! landed, and its `on_move` fires on every hover movement (each message
//! rebuilds the view). This widget reports a press with its position, then
//! positions only while the left button stays down (a drag), so hovering
//! costs nothing. A pointer that rests reports one hover (for language
//! server hovers), and moving on reports its end once.

use iced::advanced::layout::{self, Layout};
use iced::advanced::widget::{Operation, Tree, tree};
use iced::advanced::{Clipboard, Shell, Widget, mouse, overlay, renderer};
use iced::keyboard::{self, Modifiers};
use iced::{Element, Event, Length, Point, Rectangle, Size, Vector, window};

type PointMessage<'a, M> = Box<dyn Fn(Point) -> M + 'a>;

pub struct ClickArea<'a, M, Theme, R> {
    content: Element<'a, M, Theme, R>,
    on_press: Box<dyn Fn(Point, Modifiers) -> M + 'a>,
    on_drag: Box<dyn Fn(Point) -> M + 'a>,
    on_double: Box<dyn Fn(Point) -> M + 'a>,
    /// A third quick press (VS Code selects the line); a plain press without it.
    on_triple: Option<PointMessage<'a, M>>,
    /// The button coming up after a press here (the end of a drag).
    on_release: Option<PointMessage<'a, M>>,
    /// (on rest, on leaving after a rest).
    on_hover: Option<(PointMessage<'a, M>, M)>,
}

#[derive(Default)]
struct State {
    dragging: bool,
    modifiers: Modifiers,
    /// Time and place of the last press, to spot a double-click, and how
    /// many quick presses came so far.
    last_press: Option<(std::time::Instant, Point)>,
    clicks: u8,
    /// When and where the pointer last moved, until a hover is reported.
    rest: Option<(std::time::Instant, Point)>,
    /// A hover was reported and its end not yet.
    hovering: bool,
}

/// How long the pointer must rest before a hover (VS Code: 300 ms, plus the request).
const HOVER_DELAY: std::time::Duration = std::time::Duration::from_millis(400);

/// Two presses closer than this, in time and distance, make a double-click.
const DOUBLE_CLICK_TIME: std::time::Duration = std::time::Duration::from_millis(400);
const DOUBLE_CLICK_SLOP: f32 = 4.0;

impl<'a, M, Theme, R> ClickArea<'a, M, Theme, R> {
    pub fn new(
        content: impl Into<Element<'a, M, Theme, R>>,
        on_press: impl Fn(Point, Modifiers) -> M + 'a,
        on_drag: impl Fn(Point) -> M + 'a,
        on_double: impl Fn(Point) -> M + 'a,
    ) -> Self {
        Self {
            content: content.into(),
            on_press: Box::new(on_press),
            on_drag: Box::new(on_drag),
            on_double: Box::new(on_double),
            on_triple: None,
            on_release: None,
            on_hover: None,
        }
    }

    pub fn on_release(mut self, release: impl Fn(Point) -> M + 'a) -> Self {
        self.on_release = Some(Box::new(release));
        self
    }

    pub fn on_triple(mut self, triple: impl Fn(Point) -> M + 'a) -> Self {
        self.on_triple = Some(Box::new(triple));
        self
    }

    pub fn on_hover(mut self, rest: impl Fn(Point) -> M + 'a, leave: M) -> Self {
        self.on_hover = Some((Box::new(rest), leave));
        self
    }
}

impl<M: Clone, Theme, R> ClickArea<'_, M, Theme, R> {
    /// The pointer moved, left or pressed: a reported hover ends.
    fn end_hover(&self, state: &mut State, shell: &mut Shell<'_, M>) {
        if std::mem::take(&mut state.hovering)
            && let Some((_, leave)) = &self.on_hover
        {
            shell.publish(leave.clone());
        }
    }
}

impl<M: Clone, Theme, R: renderer::Renderer> Widget<M, Theme, R> for ClickArea<'_, M, Theme, R> {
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
        let state: &mut State = tree.state.downcast_mut();
        let bounds = layout.bounds();
        match event {
            Event::Keyboard(keyboard::Event::ModifiersChanged(m)) => state.modifiers = *m,
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left))
                if !shell.is_event_captured() =>
            {
                state.rest = None;
                self.end_hover(state, shell);
                if let Some(p) = cursor.position_in(bounds) {
                    let now = std::time::Instant::now();
                    let quick = state.last_press.is_some_and(|(at, q)| {
                        now.duration_since(at) < DOUBLE_CLICK_TIME
                            && (p.x - q.x).abs() <= DOUBLE_CLICK_SLOP
                            && (p.y - q.y).abs() <= DOUBLE_CLICK_SLOP
                    });
                    state.clicks = if quick { state.clicks + 1 } else { 1 };
                    // A drag after a double or triple press goes on from it
                    // (by words or lines: the receiver decides).
                    if state.clicks == 2 {
                        state.last_press = Some((now, p));
                        state.dragging = true;
                        shell.publish((self.on_double)(p));
                    } else if let (3, Some(triple)) = (state.clicks, &self.on_triple) {
                        // A fourth quick click starts over instead of chaining.
                        state.last_press = None;
                        state.clicks = 0;
                        state.dragging = true;
                        shell.publish(triple(p));
                    } else {
                        state.clicks = 1;
                        state.last_press = Some((now, p));
                        state.dragging = true;
                        shell.publish((self.on_press)(p, state.modifiers));
                    }
                    shell.capture_event();
                }
            }
            // While dragging, follow the pointer even outside the area (selecting past the edge).
            Event::Mouse(mouse::Event::CursorMoved { .. }) if state.dragging => {
                if let Some(p) = cursor.position() {
                    shell.publish((self.on_drag)(Point::new(p.x - bounds.x, p.y - bounds.y)));
                }
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) => {
                if std::mem::take(&mut state.dragging)
                    && let (Some(release), Some(p)) = (&self.on_release, cursor.position())
                {
                    shell.publish(release(Point::new(p.x - bounds.x, p.y - bounds.y)));
                }
            }
            // Only remembered; a redraw later checks whether the pointer rested.
            Event::Mouse(mouse::Event::CursorMoved { .. } | mouse::Event::CursorLeft)
                if self.on_hover.is_some() =>
            {
                self.end_hover(state, shell);
                state.rest = cursor
                    .position_in(bounds)
                    .map(|p| (std::time::Instant::now(), p));
                if let Some((at, _)) = state.rest {
                    shell.request_redraw_at(at + HOVER_DELAY);
                }
            }
            Event::Window(window::Event::RedrawRequested(now)) => {
                if let (Some((at, p)), Some((rest, _))) = (state.rest, &self.on_hover) {
                    if now.duration_since(at) >= HOVER_DELAY {
                        state.rest = None;
                        state.hovering = true;
                        shell.publish(rest(p));
                    } else {
                        shell.request_redraw_at(at + HOVER_DELAY);
                    }
                }
            }
            _ => {}
        }
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &R,
    ) -> mouse::Interaction {
        match self.content.as_widget().mouse_interaction(
            &tree.children[0],
            layout,
            cursor,
            viewport,
            renderer,
        ) {
            mouse::Interaction::None if cursor.is_over(layout.bounds()) => mouse::Interaction::Text,
            other => other,
        }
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

impl<'a, M: Clone + 'a, Theme: 'a, R: renderer::Renderer + 'a> From<ClickArea<'a, M, Theme, R>>
    for Element<'a, M, Theme, R>
{
    fn from(area: ClickArea<'a, M, Theme, R>) -> Self {
        Element::new(area)
    }
}

/// Reports a right-click with where it landed: in the content (as
/// `ClickArea` reports presses) and in the window, also inside a scrollable
/// (whose content sees the cursor shifted by its offset).
pub struct RightClick<'a, M, Theme, R> {
    content: Element<'a, M, Theme, R>,
    on_right: Box<dyn Fn(Point, Point) -> M + 'a>,
}

/// The content's translation from window coordinates, as the last
/// `overlay` call (made before each event pass) was given it.
#[derive(Default)]
struct Shift(Vector);

pub fn right_click<'a, M, Theme, R>(
    content: impl Into<Element<'a, M, Theme, R>>,
    on_right: impl Fn(Point, Point) -> M + 'a,
) -> RightClick<'a, M, Theme, R> {
    RightClick {
        content: content.into(),
        on_right: Box::new(on_right),
    }
}

impl<M, Theme, R: renderer::Renderer> Widget<M, Theme, R> for RightClick<'_, M, Theme, R> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<Shift>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(Shift::default())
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
        if let Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Right)) = event
            && !shell.is_event_captured()
            && let Some(local) = cursor.position_in(layout.bounds())
            && let Some(p) = cursor.position()
        {
            let Shift(shift) = *tree.state.downcast_ref::<Shift>();
            shell.publish((self.on_right)(local, p + shift));
            shell.capture_event();
        }
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &R,
    ) -> mouse::Interaction {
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
        *tree.state.downcast_mut::<Shift>() = Shift(translation);
        self.content.as_widget_mut().overlay(
            &mut tree.children[0],
            layout,
            renderer,
            viewport,
            translation,
        )
    }
}

impl<'a, M: 'a, Theme: 'a, R: renderer::Renderer + 'a> From<RightClick<'a, M, Theme, R>>
    for Element<'a, M, Theme, R>
{
    fn from(area: RightClick<'a, M, Theme, R>) -> Self {
        Element::new(area)
    }
}

/// Drag and drop between rows: `on_start` once a press here moves a few
/// pixels, `on_end` when that drag's button comes up (anywhere), `on_drop`
/// when a button comes up over this row. Hovering sends nothing.
pub struct DragDrop<'a, M, Theme, R> {
    content: Element<'a, M, Theme, R>,
    on_start: M,
    on_end: M,
    on_drop: M,
}

#[derive(Default)]
struct Drag {
    pressed_at: Option<Point>,
    dragging: bool,
}

/// How far a press must move to start a drag.
const DRAG_SLOP: f32 = 4.0;

pub fn drag_drop<'a, M, Theme, R>(
    content: impl Into<Element<'a, M, Theme, R>>,
    on_start: M,
    on_end: M,
    on_drop: M,
) -> DragDrop<'a, M, Theme, R> {
    DragDrop {
        content: content.into(),
        on_start,
        on_end,
        on_drop,
    }
}

impl<M: Clone, Theme, R: renderer::Renderer> Widget<M, Theme, R> for DragDrop<'_, M, Theme, R> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<Drag>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(Drag::default())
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
        let state: &mut Drag = tree.state.downcast_mut();
        let over = cursor.is_over(layout.bounds());
        // Seen whether or not the row's button took the event.
        match event {
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) if over => {
                state.pressed_at = cursor.position();
            }
            // `cursor`, not the event's position: inside a scrollable both are
            // the content's coordinates.
            Event::Mouse(mouse::Event::CursorMoved { .. }) if !state.dragging => {
                if let (Some(from), Some(at)) = (state.pressed_at, cursor.position())
                    && from.distance(at) > DRAG_SLOP
                {
                    state.dragging = true;
                    shell.publish(self.on_start.clone());
                }
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) => {
                if over {
                    shell.publish(self.on_drop.clone());
                }
                if std::mem::take(&mut state.dragging) {
                    shell.publish(self.on_end.clone());
                }
                state.pressed_at = None;
            }
            _ => {}
        }
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &R,
    ) -> mouse::Interaction {
        if tree.state.downcast_ref::<Drag>().dragging {
            return mouse::Interaction::Grabbing;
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

impl<'a, M: Clone + 'a, Theme: 'a, R: renderer::Renderer + 'a> From<DragDrop<'a, M, Theme, R>>
    for Element<'a, M, Theme, R>
{
    fn from(area: DragDrop<'a, M, Theme, R>) -> Self {
        Element::new(area)
    }
}

//! The editor's visible lines: a column whose children keep their widget
//! state (shaped text) by key when the window of lines slides.
//!
//! iced's `keyed_column` only matches keys when children are inserted or
//! removed. Scrolling keeps the number of visible lines, so it paired states
//! by position: every line got its neighbour's state and was shaped again,
//! each frame. Here old states are looked up by key, so a scroll shapes only
//! the lines that came into view.

use std::collections::HashMap;

use iced::advanced::layout::{self, Layout};
use iced::advanced::widget::{Operation, Tree, tree};
use iced::advanced::{Clipboard, Shell, Widget, mouse, overlay, renderer};
use iced::{Alignment, Element, Event, Length, Padding, Rectangle, Size, Vector};

pub struct Lines<'a, M, Theme, R> {
    keys: Vec<usize>,
    children: Vec<Element<'a, M, Theme, R>>,
}

/// Lines top to bottom, each with its key (the line number).
pub fn lines<'a, M, Theme, R>(
    items: impl IntoIterator<Item = (usize, Element<'a, M, Theme, R>)>,
) -> Lines<'a, M, Theme, R> {
    let (keys, children) = items.into_iter().unzip();
    Lines { keys, children }
}

struct State {
    keys: Vec<usize>,
}

impl<M, Theme, R: renderer::Renderer> Widget<M, Theme, R> for Lines<'_, M, Theme, R> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<State>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(State {
            keys: self.keys.clone(),
        })
    }

    fn children(&self) -> Vec<Tree> {
        self.children.iter().map(Tree::new).collect()
    }

    fn diff(&self, tree: &mut Tree) {
        let Tree {
            state, children, ..
        } = tree;
        let state = state.downcast_mut::<State>();
        let mut old: HashMap<usize, Tree> = std::mem::take(&mut state.keys)
            .into_iter()
            .zip(std::mem::take(children))
            .collect();
        *children = self
            .keys
            .iter()
            .zip(&self.children)
            .map(|(key, child)| match old.remove(key) {
                Some(mut kept) => {
                    child.as_widget().diff(&mut kept);
                    kept
                }
                None => Tree::new(child.as_widget()),
            })
            .collect();
        state.keys.clone_from(&self.keys);
    }

    fn size(&self) -> Size<Length> {
        Size::new(Length::Fill, Length::Shrink)
    }

    fn layout(&mut self, tree: &mut Tree, renderer: &R, limits: &layout::Limits) -> layout::Node {
        layout::flex::resolve(
            layout::flex::Axis::Vertical,
            renderer,
            &limits.width(Length::Fill).height(Length::Shrink),
            Length::Fill,
            Length::Shrink,
            Padding::ZERO,
            0.0,
            Alignment::Start,
            &mut self.children,
            &mut tree.children,
        )
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &R,
        operation: &mut dyn Operation,
    ) {
        operation.container(None, layout.bounds());
        operation.traverse(&mut |operation| {
            for ((child, state), layout) in self
                .children
                .iter_mut()
                .zip(&mut tree.children)
                .zip(layout.children())
            {
                child
                    .as_widget_mut()
                    .operate(state, layout, renderer, operation);
            }
        });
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
        for ((child, state), layout) in self
            .children
            .iter_mut()
            .zip(&mut tree.children)
            .zip(layout.children())
        {
            child.as_widget_mut().update(
                state, event, layout, cursor, renderer, clipboard, shell, viewport,
            );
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
        self.children
            .iter()
            .zip(&tree.children)
            .zip(layout.children())
            .map(|((child, state), layout)| {
                child
                    .as_widget()
                    .mouse_interaction(state, layout, cursor, viewport, renderer)
            })
            .max()
            .unwrap_or_default()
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
        for ((child, state), layout) in self
            .children
            .iter()
            .zip(&tree.children)
            .zip(layout.children())
        {
            child
                .as_widget()
                .draw(state, renderer, theme, style, layout, cursor, viewport);
        }
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        renderer: &R,
        viewport: &Rectangle,
        translation: Vector,
    ) -> Option<overlay::Element<'b, M, Theme, R>> {
        overlay::from_children(
            &mut self.children,
            tree,
            layout,
            renderer,
            viewport,
            translation,
        )
    }
}

impl<'a, M: 'a, Theme: 'a, R: renderer::Renderer + 'a> From<Lines<'a, M, Theme, R>>
    for Element<'a, M, Theme, R>
{
    fn from(lines: Lines<'a, M, Theme, R>) -> Self {
        Element::new(lines)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    /// A widget whose state is a number given out when the state is made, so
    /// a kept state shows the same number after a diff.
    struct Cell;
    static NEXT: AtomicU64 = AtomicU64::new(0);

    impl Widget<(), iced::Theme, iced::Renderer> for Cell {
        fn tag(&self) -> tree::Tag {
            tree::Tag::of::<u64>()
        }
        fn state(&self) -> tree::State {
            tree::State::new(NEXT.fetch_add(1, Ordering::Relaxed))
        }
        fn size(&self) -> Size<Length> {
            Size::new(Length::Shrink, Length::Shrink)
        }
        fn layout(&mut self, _: &mut Tree, _: &iced::Renderer, _: &layout::Limits) -> layout::Node {
            layout::Node::new(Size::ZERO)
        }
        fn draw(
            &self,
            _: &Tree,
            _: &mut iced::Renderer,
            _: &iced::Theme,
            _: &renderer::Style,
            _: Layout<'_>,
            _: mouse::Cursor,
            _: &Rectangle,
        ) {
        }
    }

    fn window(range: std::ops::Range<usize>) -> Lines<'static, (), iced::Theme, iced::Renderer> {
        lines(range.map(|n| (n, Element::new(Cell))))
    }

    fn ids(tree: &Tree) -> Vec<u64> {
        tree.children
            .iter()
            .map(|t| *t.state.downcast_ref::<u64>())
            .collect()
    }

    #[test]
    fn a_sliding_window_keeps_each_lines_state() {
        let first = window(10..15);
        let mut tree = Tree::new(&first as &dyn Widget<_, _, _>);
        let before = ids(&tree);
        // Scrolled one line down: as many lines as before, shifted by one.
        Widget::diff(&window(11..16), &mut tree);
        let after = ids(&tree);
        assert_eq!(after[..4], before[1..], "lines 11..14 keep their state");
        assert!(!before.contains(&after[4]), "line 15 is new");
        // Back up two, and a jump far away: only unseen lines are new.
        Widget::diff(&window(9..14), &mut tree);
        let back = ids(&tree);
        assert_eq!(back[2..], after[..3]);
        Widget::diff(&window(100..102), &mut tree);
        assert!(ids(&tree).iter().all(|id| !back.contains(id)));
    }
}

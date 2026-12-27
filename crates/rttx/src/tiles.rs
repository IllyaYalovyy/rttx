//! Lays out the panes of a tab where the layout puts them.
//!
//! What the widgets of a pane keep between two views of the window, such
//! as the size a terminal last reported, is the pane's: it goes with the
//! pane to another place, and the next pane at a place starts with nothing.
//! The toolkit by itself hands such things on by place.

use cosmic::iced::advanced::layout::{self, Layout};
use cosmic::iced::advanced::renderer::{self, Quad, Renderer as _};
use cosmic::iced::advanced::widget::{Operation, Tree, Widget};
use cosmic::iced::advanced::{Clipboard, Shell, overlay};
use cosmic::iced::{Color, Element, Event, Length, Point, Rectangle, Size, Vector, mouse};
use cosmic::{Renderer, Theme};
use rttx_model::layout::{Axis, Divider, PaneRef, Rect};

/// Width of the line between two panes.
const LINE: f32 = 2.0;
/// How close to a line the pointer takes hold of it.
const GRIP: f32 = 4.0;

/// A container whose children fill given rectangles, with lines between
/// them that can be dragged.
pub(crate) struct Tiles<'a, Message> {
    children: Vec<Element<'a, Message, Theme, Renderer>>,
    /// The pane each child shows.
    panes: Vec<PaneRef>,
    /// The place of each child, in the coordinates of `area`.
    places: Vec<Rect>,
    /// What the places and dividers were worked out for. The container may
    /// have another size by now; everything is scaled to it.
    area: Rect,
    dividers: Vec<Divider>,
    line: Color,
    on_resize: Box<dyn Fn(Size) -> Message + 'a>,
    on_drag: Box<dyn Fn(Vec<bool>, f32) -> Message + 'a>,
}

impl<'a, Message> Tiles<'a, Message> {
    /// A container for an area. `on_resize` tells the size the container
    /// really has; `on_drag` the new share of a split's first part.
    pub(crate) fn new(
        area: Rect,
        line: Color,
        on_resize: impl Fn(Size) -> Message + 'a,
        on_drag: impl Fn(Vec<bool>, f32) -> Message + 'a,
    ) -> Self {
        Self {
            children: Vec::new(),
            panes: Vec::new(),
            places: Vec::new(),
            area,
            dividers: Vec::new(),
            line,
            on_resize: Box::new(on_resize),
            on_drag: Box::new(on_drag),
        }
    }

    /// Adds a child that shows `pane` and fills `place`.
    #[must_use]
    pub(crate) fn push(
        mut self,
        pane: PaneRef,
        place: Rect,
        child: impl Into<Element<'a, Message, Theme, Renderer>>,
    ) -> Self {
        self.panes.push(pane);
        self.places.push(place);
        self.children.push(child.into());
        self
    }

    /// The lines that can be dragged.
    #[must_use]
    pub(crate) fn dividers(mut self, dividers: Vec<Divider>) -> Self {
        self.dividers = dividers;
        self
    }

    /// A rectangle of the area, in the container's actual bounds.
    fn scaled(&self, place: Rect, bounds: Size) -> Rectangle {
        scaled(self.area, place, bounds)
    }

    /// Where a divider's line is, relative to the container.
    fn line_of(&self, divider: &Divider, bounds: Size) -> Rectangle {
        let split = self.scaled(divider.area, bounds);
        match divider.axis {
            Axis::Horizontal => Rectangle {
                x: split.width.mul_add(divider.ratio, split.x).round() - LINE / 2.0,
                width: LINE,
                ..split
            },
            Axis::Vertical => Rectangle {
                y: split.height.mul_add(divider.ratio, split.y).round() - LINE / 2.0,
                height: LINE,
                ..split
            },
        }
    }

    /// The divider the pointer can take hold of.
    fn divider_at(&self, position: Point, bounds: Rectangle) -> Option<usize> {
        let position = Point::new(position.x - bounds.x, position.y - bounds.y);
        self.dividers.iter().position(|divider| {
            let line = self.line_of(divider, bounds.size());
            let grip = Rectangle {
                x: line.x - GRIP,
                y: line.y - GRIP,
                width: 2.0f32.mul_add(GRIP, line.width),
                height: 2.0f32.mul_add(GRIP, line.height),
            };
            grip.contains(position)
        })
    }
}

/// What the container remembers between events.
#[derive(Debug, Default)]
struct State {
    told: Option<Size>,
    dragging: Option<usize>,
    /// The pane each child showed, in the order of what is kept for them.
    panes: Vec<PaneRef>,
}

impl<Message> Widget<Message, Theme, Renderer> for Tiles<'_, Message> {
    fn tag(&self) -> cosmic::iced::advanced::widget::tree::Tag {
        cosmic::iced::advanced::widget::tree::Tag::of::<State>()
    }

    fn state(&self) -> cosmic::iced::advanced::widget::tree::State {
        cosmic::iced::advanced::widget::tree::State::new(State {
            panes: self.panes.clone(),
            ..State::default()
        })
    }

    fn children(&self) -> Vec<Tree> {
        self.children.iter().map(Tree::new).collect()
    }

    fn diff(&mut self, tree: &mut Tree) {
        let state = tree.state.downcast_mut::<State>();
        if state.panes != self.panes {
            let mut kept: Vec<(PaneRef, Tree)> = std::mem::take(&mut state.panes)
                .into_iter()
                .zip(tree.children.drain(..))
                .collect();
            tree.children = self
                .panes
                .iter()
                .zip(&self.children)
                .map(|(pane, child)| {
                    kept.iter()
                        .position(|(of, _)| of == pane)
                        .map_or_else(|| Tree::new(child), |found| kept.swap_remove(found).1)
                })
                .collect();
            state.panes.clone_from(&self.panes);
        }
        tree.diff_children(&mut self.children);
    }

    fn size(&self) -> Size<Length> {
        Size::new(Length::Fill, Length::Fill)
    }

    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        let bounds = limits.max();
        let nodes = self
            .places
            .clone()
            .into_iter()
            .zip(&mut self.children)
            .zip(&mut tree.children)
            .map(|((place, child), tree)| {
                let mut place = scaled(self.area, place, bounds);
                // Half a line is taken from every side that has a
                // neighbour.
                let half = LINE / 2.0;
                if place.x > 0.0 {
                    place.x += half;
                    place.width -= half;
                }
                if place.y > 0.0 {
                    place.y += half;
                    place.height -= half;
                }
                if place.x + place.width < bounds.width {
                    place.width -= half;
                }
                if place.y + place.height < bounds.height {
                    place.height -= half;
                }
                let size = Size::new(place.width.max(0.0), place.height.max(0.0));
                let limits = layout::Limits::new(Size::ZERO, size);
                child
                    .as_widget_mut()
                    .layout(tree, renderer, &limits)
                    .move_to(place.position())
            })
            .collect();
        layout::Node::with_children(bounds, nodes)
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &Renderer,
        operation: &mut dyn Operation,
    ) {
        operation.container(None, layout.bounds());
        operation.traverse(&mut |operation| {
            for ((child, tree), layout) in self
                .children
                .iter_mut()
                .zip(&mut tree.children)
                .zip(layout.children())
            {
                child
                    .as_widget_mut()
                    .operate(tree, layout, renderer, operation);
            }
        });
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
        viewport: &Rectangle,
    ) {
        let bounds = layout.bounds();
        let state = tree.state.downcast_mut::<State>();
        if state.told != Some(bounds.size()) {
            state.told = Some(bounds.size());
            shell.publish((self.on_resize)(bounds.size()));
        }

        match event {
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                let held = cursor
                    .position()
                    .and_then(|position| self.divider_at(position, bounds));
                if held.is_some() {
                    state.dragging = held;
                    shell.capture_event();
                    return;
                }
            }
            Event::Mouse(mouse::Event::CursorMoved { position }) => {
                if let Some(divider) = state.dragging.and_then(|index| self.dividers.get(index)) {
                    let split = self.scaled(divider.area, bounds.size());
                    let share = match divider.axis {
                        Axis::Horizontal => {
                            (position.x - bounds.x - split.x) / split.width.max(1.0)
                        }
                        Axis::Vertical => (position.y - bounds.y - split.y) / split.height.max(1.0),
                    };
                    shell.publish((self.on_drag)(divider.path.clone(), share));
                    shell.capture_event();
                    return;
                }
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left))
                if state.dragging.take().is_some() =>
            {
                shell.capture_event();
                return;
            }
            _ => {}
        }

        for ((child, tree), layout) in self
            .children
            .iter_mut()
            .zip(&mut tree.children)
            .zip(layout.children())
        {
            child.as_widget_mut().update(
                tree, event, layout, cursor, renderer, clipboard, shell, viewport,
            );
        }
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &Renderer,
    ) -> mouse::Interaction {
        let bounds = layout.bounds();
        let state = tree.state.downcast_ref::<State>();
        let held = state.dragging.or_else(|| {
            cursor
                .position()
                .and_then(|position| self.divider_at(position, bounds))
        });
        if let Some(divider) = held.and_then(|index| self.dividers.get(index)) {
            return match divider.axis {
                Axis::Horizontal => mouse::Interaction::ResizingHorizontally,
                Axis::Vertical => mouse::Interaction::ResizingVertically,
            };
        }
        self.children
            .iter()
            .zip(&tree.children)
            .zip(layout.children())
            .map(|((child, tree), layout)| {
                child
                    .as_widget()
                    .mouse_interaction(tree, layout, cursor, viewport, renderer)
            })
            .max()
            .unwrap_or_default()
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut Renderer,
        theme: &Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        let bounds = layout.bounds();
        for divider in &self.dividers {
            let line = self.line_of(divider, bounds.size());
            let line = Rectangle {
                x: line.x + bounds.x,
                y: line.y + bounds.y,
                ..line
            };
            renderer.fill_quad(
                Quad {
                    bounds: line,
                    ..Quad::default()
                },
                self.line,
            );
        }
        for ((child, tree), layout) in self
            .children
            .iter()
            .zip(&tree.children)
            .zip(layout.children())
        {
            child
                .as_widget()
                .draw(tree, renderer, theme, style, layout, cursor, viewport);
        }
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        renderer: &Renderer,
        viewport: &Rectangle,
        translation: Vector,
    ) -> Option<overlay::Element<'b, Message, Theme, Renderer>> {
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

/// A rectangle of `area` in a container of size `bounds`, on whole pixels.
fn scaled(area: Rect, place: Rect, bounds: Size) -> Rectangle {
    let across = bounds.width / area.width.max(1.0);
    let down = bounds.height / area.height.max(1.0);
    let left = ((place.x - area.x) * across).round();
    let top = ((place.y - area.y) * down).round();
    let right = ((place.right() - area.x) * across).round();
    let bottom = ((place.bottom() - area.y) * down).round();
    Rectangle {
        x: left,
        y: top,
        width: right - left,
        height: bottom - top,
    }
}

impl<'a, Message: 'a> From<Tiles<'a, Message>> for Element<'a, Message, Theme, Renderer> {
    fn from(tiles: Tiles<'a, Message>) -> Self {
        Self::new(tiles)
    }
}

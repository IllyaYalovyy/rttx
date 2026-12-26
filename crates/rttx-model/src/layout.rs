//! The split tree of one tab.
//!
//! A tab shows its panes in a binary tree: every inner node divides its area
//! between two children, every leaf is a pane. The tree only says how the
//! space is shared; [`Layout::rects`] turns it into geometry for a given
//! area. A tab can combine panes of several hosts, so a leaf names both the
//! host and the pane.

mod geometry;
#[cfg(test)]
mod properties;

use std::collections::HashSet;

use rttx_proto::ids::PaneId;
use serde::{Deserialize, Deserializer, Serialize};

use crate::hosts::HostKey;

pub use geometry::{Divider, Rect};

/// Smallest share of a split that its first child can have.
pub const MIN_RATIO: f32 = 0.1;
/// Largest share of a split that its first child can have.
pub const MAX_RATIO: f32 = 0.9;

/// A pane and the host whose server owns it.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct PaneRef {
    /// The host the pane lives on.
    pub host: HostKey,
    /// The pane's identifier on that host's server.
    pub pane: PaneId,
}

impl PaneRef {
    /// Names `pane` on `host`.
    pub const fn new(host: HostKey, pane: PaneId) -> Self {
        Self { host, pane }
    }
}

/// How a split arranges its two children.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Axis {
    /// The children sit side by side, the first on the left. The line
    /// between them is vertical.
    Horizontal,
    /// The children are stacked, the first on top. The line between them is
    /// horizontal.
    Vertical,
}

impl Axis {
    /// The other axis.
    #[must_use]
    pub const fn flipped(self) -> Self {
        match self {
            Self::Horizontal => Self::Vertical,
            Self::Vertical => Self::Horizontal,
        }
    }
}

/// A direction on the screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Direction {
    /// Towards the left edge.
    Left,
    /// Towards the right edge.
    Right,
    /// Towards the top edge.
    Up,
    /// Towards the bottom edge.
    Down,
}

impl Direction {
    /// The axis along which this direction moves: [`Axis::Horizontal`] for
    /// left and right, [`Axis::Vertical`] for up and down.
    pub const fn axis(self) -> Axis {
        match self {
            Self::Left | Self::Right => Axis::Horizontal,
            Self::Up | Self::Down => Axis::Vertical,
        }
    }

    /// The direction pointing the other way.
    #[must_use]
    pub const fn opposite(self) -> Self {
        match self {
            Self::Left => Self::Right,
            Self::Right => Self::Left,
            Self::Up => Self::Down,
            Self::Down => Self::Up,
        }
    }

    /// Whether the direction points from a split's first child to its second.
    const fn towards_second(self) -> bool {
        matches!(self, Self::Right | Self::Down)
    }
}

/// A node of the split tree.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Node {
    /// A leaf showing one pane.
    Pane(PaneRef),
    /// An area divided between two subtrees.
    Split {
        /// How the children are arranged.
        axis: Axis,
        /// Share of the area given to `first`, between [`MIN_RATIO`] and
        /// [`MAX_RATIO`].
        #[serde(deserialize_with = "ratio_or_nan")]
        ratio: f32,
        /// The left or top child.
        first: Box<Self>,
        /// The right or bottom child.
        second: Box<Self>,
    },
}

/// Reads a ratio, mapping `null` (how JSON stores a number that is not
/// finite) to NaN so that [`Layout::normalize`] can repair it.
fn ratio_or_nan<'de, D: Deserializer<'de>>(deserializer: D) -> Result<f32, D::Error> {
    Ok(Option::<f32>::deserialize(deserializer)?.unwrap_or(f32::NAN))
}

/// Brings a ratio into the allowed range; NaN becomes an even split.
fn clamp_ratio(ratio: f32) -> f32 {
    if ratio.is_nan() {
        0.5
    } else {
        ratio.clamp(MIN_RATIO, MAX_RATIO)
    }
}

impl Node {
    fn collect<'a>(&'a self, panes: &mut Vec<&'a PaneRef>) {
        match self {
            Self::Pane(pane) => panes.push(pane),
            Self::Split { first, second, .. } => {
                first.collect(panes);
                second.collect(panes);
            }
        }
    }

    /// Appends to `path` the turns leading to `pane`; `false` means first.
    fn find(&self, pane: &PaneRef, path: &mut Vec<bool>) -> bool {
        match self {
            Self::Pane(candidate) => candidate == pane,
            Self::Split { first, second, .. } => {
                for (turn, child) in [(false, first), (true, second)] {
                    path.push(turn);
                    if child.find(pane, path) {
                        return true;
                    }
                    path.pop();
                }
                false
            }
        }
    }

    fn descend_mut(&mut self, path: &[bool]) -> Option<&mut Self> {
        let mut node = self;
        for &turn in path {
            node = match node {
                Self::Split { first, second, .. } => {
                    if turn {
                        second.as_mut()
                    } else {
                        first.as_mut()
                    }
                }
                Self::Pane(_) => return None,
            };
        }
        Some(node)
    }

    fn for_each_pane_mut(&mut self, visit: &mut impl FnMut(&mut PaneRef)) {
        match self {
            Self::Pane(pane) => visit(pane),
            Self::Split { first, second, .. } => {
                first.for_each_pane_mut(visit);
                second.for_each_pane_mut(visit);
            }
        }
    }

    /// The tree without panes already in `seen` and with valid ratios.
    fn normalized(self, seen: &mut HashSet<PaneRef>) -> Option<Self> {
        match self {
            Self::Pane(pane) => seen.insert(pane.clone()).then_some(Self::Pane(pane)),
            Self::Split {
                axis,
                ratio,
                first,
                second,
            } => match (first.normalized(seen), second.normalized(seen)) {
                (Some(first), Some(second)) => Some(Self::Split {
                    axis,
                    ratio: clamp_ratio(ratio),
                    first: Box::new(first),
                    second: Box::new(second),
                }),
                (Some(only), None) | (None, Some(only)) => Some(only),
                (None, None) => None,
            },
        }
    }
}

/// The arrangement of the panes of one tab. An empty tab has no panes.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Layout {
    root: Option<Node>,
}

impl Layout {
    /// A layout without panes.
    pub const fn new() -> Self {
        Self { root: None }
    }

    /// A layout showing one pane.
    pub const fn single(pane: PaneRef) -> Self {
        Self {
            root: Some(Node::Pane(pane)),
        }
    }

    /// The top of the tree, for drawing or inspecting it.
    pub const fn root(&self) -> Option<&Node> {
        self.root.as_ref()
    }

    /// Whether the layout has no panes.
    pub const fn is_empty(&self) -> bool {
        self.root.is_none()
    }

    /// Number of panes.
    pub fn len(&self) -> usize {
        self.pane_refs().len()
    }

    /// The panes in reading order: depth first, a split's first child before
    /// its second.
    pub fn panes(&self) -> Vec<PaneRef> {
        self.pane_refs().into_iter().cloned().collect()
    }

    /// Whether the layout shows `pane`.
    pub fn contains(&self, pane: &PaneRef) -> bool {
        self.pane_refs().contains(&pane)
    }

    /// Divides the area of `target` evenly between it and `new`.
    ///
    /// `new` is placed after `target` (to the right or below, depending on
    /// `axis`) unless `before` is set. An empty layout simply shows `new`,
    /// whatever `target` is. Returns `false`, changing nothing, when
    /// `target` is not in the layout or `new` already is.
    pub fn split(&mut self, target: &PaneRef, axis: Axis, new: PaneRef, before: bool) -> bool {
        if self.contains(&new) {
            return false;
        }
        let Some(root) = self.root.as_mut() else {
            self.root = Some(Node::Pane(new));
            return true;
        };
        let mut path = Vec::new();
        if !root.find(target, &mut path) {
            return false;
        }
        let Some(leaf) = root.descend_mut(&path) else {
            return false;
        };
        let existing = Node::Pane(target.clone());
        let added = Node::Pane(new);
        let (first, second) = if before {
            (added, existing)
        } else {
            (existing, added)
        };
        *leaf = Node::Split {
            axis,
            ratio: 0.5,
            first: Box::new(first),
            second: Box::new(second),
        };
        true
    }

    /// Removes `pane`; its sibling takes over the area of their split.
    ///
    /// Returns `false` when the pane is not in the layout.
    pub fn close(&mut self, pane: &PaneRef) -> bool {
        let Some(mut path) = self.path_to(pane) else {
            return false;
        };
        let Some(in_second) = path.pop() else {
            self.root = None;
            return true;
        };
        let Some(parent) = self.node_mut(&path) else {
            return false;
        };
        let Node::Split { first, second, .. } = parent else {
            return false;
        };
        let sibling = if in_second { first } else { second };
        // The closed leaf stands in for the sibling until the parent, and
        // the leaf with it, is overwritten.
        let survivor = std::mem::replace(sibling.as_mut(), Node::Pane(pane.clone()));
        *parent = survivor;
        true
    }

    /// Exchanges the positions of two panes.
    ///
    /// Returns `false` when either pane is not in the layout.
    pub fn swap(&mut self, a: &PaneRef, b: &PaneRef) -> bool {
        if !self.contains(a) || !self.contains(b) {
            return false;
        }
        if a != b
            && let Some(root) = self.root.as_mut()
        {
            root.for_each_pane_mut(&mut |pane| {
                if pane == a {
                    *pane = b.clone();
                } else if pane == b {
                    *pane = a.clone();
                }
            });
        }
        true
    }

    /// Puts `new` where `old` is, for a pane that was respawned or moved to
    /// another host.
    ///
    /// Returns `false`, changing nothing, when `old` is not in the layout or
    /// `new` is already shown elsewhere in it.
    pub fn replace(&mut self, old: &PaneRef, new: PaneRef) -> bool {
        if old != &new && self.contains(&new) {
            return false;
        }
        let Some(path) = self.path_to(old) else {
            return false;
        };
        match self.node_mut(&path) {
            Some(leaf) => {
                *leaf = Node::Pane(new);
                true
            }
            None => false,
        }
    }

    /// Flips the axis of the split that directly contains `pane`: two panes
    /// side by side become stacked and the reverse.
    ///
    /// Returns `false` when the pane is alone or not in the layout.
    pub fn rotate(&mut self, pane: &PaneRef) -> bool {
        let Some(mut path) = self.path_to(pane) else {
            return false;
        };
        if path.pop().is_none() {
            return false;
        }
        match self.node_mut(&path) {
            Some(Node::Split { axis, .. }) => {
                *axis = axis.flipped();
                true
            }
            _ => false,
        }
    }

    /// Moves a border of `pane` in `direction` by `amount`, a share of the
    /// split the border belongs to (0.05 moves it by 5% of that split).
    ///
    /// The border moved is the one on the `direction` side of the pane.
    /// Moving right, for example, that is the divider of the closest
    /// enclosing side-by-side split that has the pane in its left half. A
    /// pane at that edge of the tab has no such border; then the divider of
    /// the closest enclosing split along the axis moves instead, so the key
    /// always moves the nearest divider the way it points. The resulting
    /// ratio is kept within [`MIN_RATIO`] and [`MAX_RATIO`].
    ///
    /// Returns `false` when the pane is not in the layout, no enclosing
    /// split runs along the axis, or `amount` is not finite.
    pub fn resize(&mut self, pane: &PaneRef, direction: Direction, amount: f32) -> bool {
        if !amount.is_finite() {
            return false;
        }
        let Some(path) = self.path_to(pane) else {
            return false;
        };
        let wanted = direction.axis();
        let towards_second = direction.towards_second();
        let axes = self.axes_along(&path);
        let ancestors = || axes.iter().zip(&path);
        let depth = ancestors()
            .rposition(|(&axis, &in_second)| axis == wanted && in_second != towards_second)
            .or_else(|| ancestors().rposition(|(&axis, _)| axis == wanted));
        let split = depth
            .and_then(|depth| path.get(..depth))
            .and_then(|path| self.node_mut(path));
        match split {
            Some(Node::Split { ratio, .. }) => {
                let delta = if towards_second { amount } else { -amount };
                *ratio = clamp_ratio(*ratio + delta);
                true
            }
            _ => false,
        }
    }

    /// Sets the share of the first child of the split at `path`.
    ///
    /// `path` lists the turns from the root to the split: `false` for a
    /// first child, `true` for a second one; the root split has the empty
    /// path. [`Layout::dividers`] reports the path of every split. The ratio
    /// is kept within [`MIN_RATIO`] and [`MAX_RATIO`].
    ///
    /// Returns `false` when `path` does not lead to a split or `ratio` is
    /// NaN.
    pub fn set_ratio(&mut self, path: &[bool], ratio: f32) -> bool {
        if ratio.is_nan() {
            return false;
        }
        match self.node_mut(path) {
            Some(Node::Split { ratio: current, .. }) => {
                *current = clamp_ratio(ratio);
                true
            }
            _ => false,
        }
    }

    /// The pane after `from` in reading order; the last pane is followed by
    /// the first. `None` when `from` is not in the layout.
    pub fn next(&self, from: &PaneRef) -> Option<PaneRef> {
        self.step(from, 1)
    }

    /// The pane before `from` in reading order; the first pane is preceded
    /// by the last. `None` when `from` is not in the layout.
    pub fn previous(&self, from: &PaneRef) -> Option<PaneRef> {
        self.step(from, self.len().saturating_sub(1))
    }

    /// Repairs a layout that was read from a file: ratios are brought into
    /// range (NaN becomes an even split) and a pane that appears more than
    /// once is kept only at its first position in reading order.
    pub fn normalize(&mut self) {
        let mut seen = HashSet::new();
        self.root = self.root.take().and_then(|root| root.normalized(&mut seen));
    }

    fn pane_refs(&self) -> Vec<&PaneRef> {
        let mut panes = Vec::new();
        if let Some(root) = &self.root {
            root.collect(&mut panes);
        }
        panes
    }

    fn step(&self, from: &PaneRef, forward: usize) -> Option<PaneRef> {
        let panes = self.pane_refs();
        let index = panes.iter().position(|pane| *pane == from)?;
        panes.get((index + forward) % panes.len()).copied().cloned()
    }

    fn path_to(&self, pane: &PaneRef) -> Option<Vec<bool>> {
        let mut path = Vec::new();
        self.root
            .as_ref()
            .is_some_and(|root| root.find(pane, &mut path))
            .then_some(path)
    }

    fn node_mut(&mut self, path: &[bool]) -> Option<&mut Node> {
        self.root.as_mut()?.descend_mut(path)
    }

    /// The axis of every split passed on the way down `path`.
    fn axes_along(&self, path: &[bool]) -> Vec<Axis> {
        let mut axes = Vec::with_capacity(path.len());
        let mut node = self.root.as_ref();
        for &turn in path {
            let Some(Node::Split {
                axis,
                first,
                second,
                ..
            }) = node
            else {
                break;
            };
            axes.push(*axis);
            node = Some(if turn { second } else { first });
        }
        axes
    }
}

#[cfg(test)]
pub(crate) mod testing {
    use uuid::Uuid;

    use super::*;

    /// A pane on the local host with a recognisable identifier.
    pub(crate) fn pane(number: u8) -> PaneRef {
        PaneRef::new(
            HostKey::local(),
            PaneId::from_uuid(Uuid::from_u128(u128::from(number))),
        )
    }

    /// The same pane number on another host.
    pub(crate) fn remote_pane(number: u8) -> PaneRef {
        let host = "remote".parse().unwrap();
        PaneRef::new(host, PaneId::from_uuid(Uuid::from_u128(u128::from(number))))
    }

    /// `a | b` side by side.
    pub(crate) fn side_by_side(a: u8, b: u8) -> Layout {
        let mut layout = Layout::single(pane(a));
        assert!(layout.split(&pane(a), Axis::Horizontal, pane(b), false));
        layout
    }

    /// The ratio of the split at `path`.
    pub(crate) fn ratio_at(layout: &Layout, path: &[bool]) -> f32 {
        let mut node = layout.root().unwrap();
        for &turn in path {
            let Node::Split { first, second, .. } = node else {
                panic!("the path leaves the tree");
            };
            node = if turn { second } else { first };
        }
        match node {
            Node::Split { ratio, .. } => *ratio,
            Node::Pane(_) => panic!("the path ends at a pane"),
        }
    }
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::testing::{pane, ratio_at, remote_pane, side_by_side};
    use super::*;

    /// `1 | (2 / 3)`: pane 1 on the left, 2 above 3 on the right.
    fn three() -> Layout {
        let mut layout = side_by_side(1, 2);
        assert!(layout.split(&pane(2), Axis::Vertical, pane(3), false));
        layout
    }

    fn panes(numbers: &[u8]) -> Vec<PaneRef> {
        numbers.iter().copied().map(pane).collect()
    }

    fn close_to(actual: f32, expected: f32) -> bool {
        (actual - expected).abs() < 1e-6
    }

    #[test]
    fn a_new_layout_is_empty() {
        let layout = Layout::new();
        assert!(layout.is_empty());
        assert_eq!(layout.len(), 0);
        assert_eq!(layout.panes(), vec![]);
        assert_eq!(layout, Layout::default());
    }

    #[test]
    fn a_single_layout_shows_its_pane() {
        let layout = Layout::single(pane(1));
        assert!(!layout.is_empty());
        assert_eq!(layout.len(), 1);
        assert!(layout.contains(&pane(1)));
        assert!(!layout.contains(&pane(2)));
    }

    #[test]
    fn panes_on_different_hosts_are_different_panes() {
        let mut layout = Layout::single(pane(1));
        assert!(layout.split(&pane(1), Axis::Horizontal, remote_pane(1), false));
        assert_eq!(layout.panes(), vec![pane(1), remote_pane(1)]);
    }

    #[test]
    fn splitting_an_empty_layout_inserts_the_pane() {
        let mut layout = Layout::new();
        assert!(layout.split(&pane(9), Axis::Vertical, pane(1), true));
        assert_eq!(layout, Layout::single(pane(1)));
    }

    #[test]
    fn a_split_puts_the_new_pane_after_the_target() {
        let layout = three();
        assert_eq!(layout.panes(), panes(&[1, 2, 3]));
    }

    #[test]
    fn a_split_before_puts_the_new_pane_first() {
        let mut layout = side_by_side(1, 2);
        assert!(layout.split(&pane(1), Axis::Vertical, pane(3), true));
        assert_eq!(layout.panes(), panes(&[3, 1, 2]));
    }

    #[test]
    fn a_split_shares_the_area_evenly() {
        let layout = side_by_side(1, 2);
        let Some(Node::Split { axis, ratio, .. }) = layout.root() else {
            panic!("expected a split at the root");
        };
        assert_eq!(*axis, Axis::Horizontal);
        assert!(close_to(*ratio, 0.5));
    }

    #[test]
    fn splitting_an_unknown_target_changes_nothing() {
        let mut layout = three();
        let before = layout.clone();
        assert!(!layout.split(&pane(7), Axis::Horizontal, pane(8), false));
        assert_eq!(layout, before);
    }

    #[test]
    fn a_pane_cannot_be_added_twice() {
        let mut layout = three();
        let before = layout.clone();
        assert!(!layout.split(&pane(1), Axis::Horizontal, pane(3), false));
        assert_eq!(layout, before);
    }

    #[test]
    fn closing_a_pane_gives_its_space_to_the_sibling() {
        let mut layout = three();
        assert!(layout.close(&pane(2)));
        assert_eq!(layout, side_by_side(1, 3));
    }

    #[test]
    fn closing_a_pane_next_to_a_split_promotes_the_split() {
        let mut layout = three();
        assert!(layout.close(&pane(1)));

        let mut expected = Layout::single(pane(2));
        assert!(expected.split(&pane(2), Axis::Vertical, pane(3), false));
        assert_eq!(layout, expected);
    }

    #[test]
    fn closing_the_last_pane_empties_the_layout() {
        let mut layout = Layout::single(pane(1));
        assert!(layout.close(&pane(1)));
        assert!(layout.is_empty());
    }

    #[test]
    fn closing_an_unknown_pane_changes_nothing() {
        let mut layout = three();
        let before = layout.clone();
        assert!(!layout.close(&pane(7)));
        assert_eq!(layout, before);
        assert!(!Layout::new().close(&pane(1)));
    }

    #[test]
    fn swapping_exchanges_two_positions() {
        let mut layout = three();
        assert!(layout.swap(&pane(1), &pane(3)));
        assert_eq!(layout.panes(), panes(&[3, 2, 1]));
    }

    #[test]
    fn swapping_a_pane_with_itself_keeps_the_layout() {
        let mut layout = three();
        let before = layout.clone();
        assert!(layout.swap(&pane(2), &pane(2)));
        assert_eq!(layout, before);
    }

    #[test]
    fn swapping_with_an_unknown_pane_changes_nothing() {
        let mut layout = three();
        let before = layout.clone();
        assert!(!layout.swap(&pane(1), &pane(7)));
        assert!(!layout.swap(&pane(7), &pane(1)));
        assert_eq!(layout, before);
    }

    #[test]
    fn replacing_keeps_the_position() {
        let mut layout = three();
        assert!(layout.replace(&pane(2), remote_pane(2)));
        assert_eq!(layout.panes(), vec![pane(1), remote_pane(2), pane(3)]);
    }

    #[test]
    fn replacing_with_a_pane_already_shown_is_refused() {
        let mut layout = three();
        let before = layout.clone();
        assert!(!layout.replace(&pane(2), pane(3)));
        assert!(!layout.replace(&pane(7), pane(8)));
        assert_eq!(layout, before);
        assert!(layout.replace(&pane(2), pane(2)));
        assert_eq!(layout, before);
    }

    #[test]
    fn rotating_flips_the_split_that_holds_the_pane() {
        let mut layout = three();
        assert!(layout.rotate(&pane(3)));

        let mut expected = side_by_side(1, 2);
        assert!(expected.split(&pane(2), Axis::Horizontal, pane(3), false));
        assert_eq!(layout, expected);
    }

    #[test]
    fn rotating_twice_restores_the_layout() {
        let mut layout = three();
        let before = layout.clone();
        assert!(layout.rotate(&pane(1)));
        assert_ne!(layout, before);
        assert!(layout.rotate(&pane(1)));
        assert_eq!(layout, before);
    }

    #[test]
    fn a_lone_pane_cannot_be_rotated() {
        assert!(!Layout::single(pane(1)).rotate(&pane(1)));
        assert!(!three().rotate(&pane(7)));
    }

    #[test]
    fn resizing_moves_the_border_on_that_side_of_the_pane() {
        // Pane 1 has its only vertical border on the right.
        let mut layout = three();
        assert!(layout.resize(&pane(1), Direction::Right, 0.1));
        assert!(close_to(ratio_at(&layout, &[]), 0.6));

        // Pane 3 has the same border on its left and a horizontal one above.
        assert!(layout.resize(&pane(3), Direction::Left, 0.2));
        assert!(close_to(ratio_at(&layout, &[]), 0.4));
        assert!(layout.resize(&pane(3), Direction::Up, 0.1));
        assert!(close_to(ratio_at(&layout, &[true]), 0.4));
    }

    #[test]
    fn resizing_prefers_the_border_on_the_requested_side() {
        // 1 | (2 | 3): pane 2 has a border on both sides.
        let mut layout = side_by_side(1, 2);
        assert!(layout.split(&pane(2), Axis::Horizontal, pane(3), false));

        assert!(layout.resize(&pane(2), Direction::Left, 0.1));
        assert!(close_to(ratio_at(&layout, &[]), 0.4));
        assert!(close_to(ratio_at(&layout, &[true]), 0.5));

        assert!(layout.resize(&pane(2), Direction::Right, 0.1));
        assert!(close_to(ratio_at(&layout, &[]), 0.4));
        assert!(close_to(ratio_at(&layout, &[true]), 0.6));
    }

    #[test]
    fn resizing_at_the_edge_moves_the_nearest_divider_instead() {
        // Pane 1 touches the left edge; the divider on its right moves left.
        let mut layout = side_by_side(1, 2);
        assert!(layout.resize(&pane(1), Direction::Left, 0.1));
        assert!(close_to(ratio_at(&layout, &[]), 0.4));
        assert!(layout.resize(&pane(2), Direction::Right, 0.2));
        assert!(close_to(ratio_at(&layout, &[]), 0.6));
    }

    #[test]
    fn resizing_stops_at_the_ratio_limits() {
        let mut layout = side_by_side(1, 2);
        assert!(layout.resize(&pane(1), Direction::Right, 5.0));
        assert!(close_to(ratio_at(&layout, &[]), MAX_RATIO));
        assert!(layout.resize(&pane(1), Direction::Left, 5.0));
        assert!(close_to(ratio_at(&layout, &[]), MIN_RATIO));
    }

    #[test]
    fn resizing_needs_a_split_along_the_direction() {
        let mut layout = side_by_side(1, 2);
        let before = layout.clone();
        assert!(!layout.resize(&pane(1), Direction::Up, 0.1));
        assert!(!layout.resize(&pane(1), Direction::Down, 0.1));
        assert!(!layout.resize(&pane(7), Direction::Left, 0.1));
        assert!(!layout.resize(&pane(1), Direction::Right, f32::NAN));
        assert!(!layout.resize(&pane(1), Direction::Right, f32::INFINITY));
        assert_eq!(layout, before);
    }

    #[test]
    fn a_ratio_can_be_set_by_path() {
        let mut layout = three();
        assert!(layout.set_ratio(&[], 0.25));
        assert!(layout.set_ratio(&[true], 0.75));
        assert!(close_to(ratio_at(&layout, &[]), 0.25));
        assert!(close_to(ratio_at(&layout, &[true]), 0.75));
    }

    #[test]
    fn a_set_ratio_is_clamped() {
        let mut layout = side_by_side(1, 2);
        assert!(layout.set_ratio(&[], 0.0));
        assert!(close_to(ratio_at(&layout, &[]), MIN_RATIO));
        assert!(layout.set_ratio(&[], f32::INFINITY));
        assert!(close_to(ratio_at(&layout, &[]), MAX_RATIO));
    }

    #[test]
    fn setting_a_ratio_needs_a_path_to_a_split() {
        let mut layout = three();
        let before = layout.clone();
        assert!(!layout.set_ratio(&[false], 0.3));
        assert!(!layout.set_ratio(&[true, true, false], 0.3));
        assert!(!layout.set_ratio(&[], f32::NAN));
        assert!(!Layout::new().set_ratio(&[], 0.3));
        assert_eq!(layout, before);
    }

    #[test]
    fn next_and_previous_cycle_in_reading_order() {
        let layout = three();
        assert_eq!(layout.next(&pane(1)), Some(pane(2)));
        assert_eq!(layout.next(&pane(3)), Some(pane(1)));
        assert_eq!(layout.previous(&pane(1)), Some(pane(3)));
        assert_eq!(layout.previous(&pane(3)), Some(pane(2)));
    }

    #[test]
    fn a_lone_pane_is_its_own_neighbour_in_the_cycle() {
        let layout = Layout::single(pane(1));
        assert_eq!(layout.next(&pane(1)), Some(pane(1)));
        assert_eq!(layout.previous(&pane(1)), Some(pane(1)));
    }

    #[test]
    fn cycling_from_an_unknown_pane_finds_nothing() {
        assert_eq!(three().next(&pane(7)), None);
        assert_eq!(three().previous(&pane(7)), None);
        assert_eq!(Layout::new().next(&pane(1)), None);
    }

    #[test]
    fn the_tree_round_trips_through_json() {
        let mut layout = three();
        assert!(layout.set_ratio(&[], 0.3));
        let json = serde_json::to_string(&layout).unwrap();
        let back: Layout = serde_json::from_str(&json).unwrap();
        assert_eq!(back, layout);

        let empty: Layout =
            serde_json::from_str(&serde_json::to_string(&Layout::new()).unwrap()).unwrap();
        assert!(empty.is_empty());
    }

    #[test]
    fn normalizing_repairs_ratios() {
        let leaf = |number| Box::new(Node::Pane(pane(number)));
        let mut layout = Layout {
            root: Some(Node::Split {
                axis: Axis::Horizontal,
                ratio: f32::NAN,
                first: leaf(1),
                second: Box::new(Node::Split {
                    axis: Axis::Vertical,
                    ratio: 7.0,
                    first: leaf(2),
                    second: leaf(3),
                }),
            }),
        };
        layout.normalize();
        assert!(close_to(ratio_at(&layout, &[]), 0.5));
        assert!(close_to(ratio_at(&layout, &[true]), MAX_RATIO));
        assert_eq!(layout.panes(), panes(&[1, 2, 3]));
    }

    #[test]
    fn normalizing_keeps_the_first_of_duplicate_panes() {
        let leaf = |number| Box::new(Node::Pane(pane(number)));
        let mut layout = Layout {
            root: Some(Node::Split {
                axis: Axis::Horizontal,
                ratio: 0.5,
                first: Box::new(Node::Split {
                    axis: Axis::Vertical,
                    ratio: 0.5,
                    first: leaf(1),
                    second: leaf(1),
                }),
                second: Box::new(Node::Split {
                    axis: Axis::Vertical,
                    ratio: 0.5,
                    first: leaf(2),
                    second: leaf(1),
                }),
            }),
        };
        layout.normalize();
        assert_eq!(layout, side_by_side(1, 2));
    }

    #[test]
    fn a_ratio_stored_as_null_loads_and_normalizes_to_an_even_split() {
        let json = serde_json::to_string(&side_by_side(1, 2))
            .unwrap()
            .replace("\"ratio\":0.5", "\"ratio\":null");
        assert!(json.contains("null"), "{json}");

        let mut layout: Layout = serde_json::from_str(&json).unwrap();
        layout.normalize();
        assert_eq!(layout, side_by_side(1, 2));
    }
}

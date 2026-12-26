//! Where the panes of a layout are on screen.

use super::{Axis, Direction, Layout, Node, PaneRef};

/// An axis-aligned rectangle; `y` grows downwards.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    /// Left edge.
    pub x: f32,
    /// Top edge.
    pub y: f32,
    /// Extent to the right of `x`.
    pub width: f32,
    /// Extent below `y`.
    pub height: f32,
}

impl Rect {
    /// A rectangle from its top-left corner and size.
    pub const fn new(x: f32, y: f32, width: f32, height: f32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    /// The right edge.
    pub fn right(&self) -> f32 {
        self.x + self.width
    }

    /// The bottom edge.
    pub fn bottom(&self) -> f32 {
        self.y + self.height
    }

    /// Divides the rectangle along `axis`, giving `ratio` of it to the
    /// first part. The second part starts exactly where the first ends.
    fn divide(self, axis: Axis, ratio: f32) -> (Self, Self) {
        match axis {
            Axis::Horizontal => {
                let width = self.width * ratio;
                (
                    Self { width, ..self },
                    Self {
                        x: self.x + width,
                        width: self.width - width,
                        ..self
                    },
                )
            }
            Axis::Vertical => {
                let height = self.height * ratio;
                (
                    Self { height, ..self },
                    Self {
                        y: self.y + height,
                        height: self.height - height,
                        ..self
                    },
                )
            }
        }
    }
}

/// The line between the two children of a split, for drawing and dragging.
#[derive(Clone, Debug, PartialEq)]
pub struct Divider {
    /// Turns from the root to the split, as [`Layout::set_ratio`] takes them.
    pub path: Vec<bool>,
    /// Arrangement of the split: the line is vertical for
    /// [`Axis::Horizontal`] and horizontal for [`Axis::Vertical`].
    pub axis: Axis,
    /// Share of `area` that the first child has.
    pub ratio: f32,
    /// The area the split divides. The line sits `ratio` of the way across
    /// it and spans its whole extent in the other dimension.
    pub area: Rect,
}

impl Node {
    fn place(&self, area: Rect, rects: &mut Vec<(PaneRef, Rect)>) {
        match self {
            Self::Pane(pane) => rects.push((pane.clone(), area)),
            Self::Split {
                axis,
                ratio,
                first,
                second,
            } => {
                let (first_area, second_area) = area.divide(*axis, *ratio);
                first.place(first_area, rects);
                second.place(second_area, rects);
            }
        }
    }

    fn collect_dividers(&self, area: Rect, path: &mut Vec<bool>, dividers: &mut Vec<Divider>) {
        if let Self::Split {
            axis,
            ratio,
            first,
            second,
        } = self
        {
            dividers.push(Divider {
                path: path.clone(),
                axis: *axis,
                ratio: *ratio,
                area,
            });
            let (first_area, second_area) = area.divide(*axis, *ratio);
            for (turn, child, child_area) in
                [(false, first, first_area), (true, second, second_area)]
            {
                path.push(turn);
                child.collect_dividers(child_area, path, dividers);
                path.pop();
            }
        }
    }
}

/// Slack for comparing edges that are equal in exact arithmetic.
fn tolerance(area: Rect) -> f32 {
    area.width.abs().max(area.height.abs()).max(1.0) * 1e-4
}

/// Length that the spans `a_start..a_end` and `b_start..b_end` share.
fn overlap(a_start: f32, a_end: f32, b_start: f32, b_end: f32) -> f32 {
    a_end.min(b_end) - a_start.max(b_start)
}

impl Layout {
    /// The rectangle of every pane when the layout fills `area`, in reading
    /// order. The rectangles cover `area` without gaps; whoever draws them
    /// takes the space for dividers out of each.
    pub fn rects(&self, area: Rect) -> Vec<(PaneRef, Rect)> {
        let mut rects = Vec::new();
        if let Some(root) = self.root() {
            root.place(area, &mut rects);
        }
        rects
    }

    /// Every split with the area it divides, parents before children.
    pub fn dividers(&self, area: Rect) -> Vec<Divider> {
        let mut dividers = Vec::new();
        if let Some(root) = self.root() {
            root.collect_dividers(area, &mut Vec::new(), &mut dividers);
        }
        dividers
    }

    /// The pane to move to from `from` in `direction` when the layout fills
    /// `area`.
    ///
    /// Candidates lie entirely on that side of `from` and share part of its
    /// extent across the direction. The nearest one wins; among equally near
    /// ones the one sharing the longest stretch of border, then the first in
    /// reading order. There is no wrap-around: at the edge of the layout the
    /// result is `None`.
    pub fn neighbor(&self, from: &PaneRef, direction: Direction, area: Rect) -> Option<PaneRef> {
        let rects = self.rects(area);
        let (_, origin) = rects.iter().find(|(pane, _)| pane == from)?;
        let slack = tolerance(area);

        let mut best: Option<(f32, f32, &PaneRef)> = None;
        for (pane, rect) in &rects {
            if pane == from {
                continue;
            }
            let across = match direction.axis() {
                Axis::Horizontal => overlap(origin.y, origin.bottom(), rect.y, rect.bottom()),
                Axis::Vertical => overlap(origin.x, origin.right(), rect.x, rect.right()),
            };
            let distance = match direction {
                Direction::Left => origin.x - rect.right(),
                Direction::Right => rect.x - origin.right(),
                Direction::Up => origin.y - rect.bottom(),
                Direction::Down => rect.y - origin.bottom(),
            };
            if distance < -slack || across <= slack {
                continue;
            }
            let better = best.is_none_or(|(best_distance, best_across, _)| {
                distance < best_distance - slack
                    || (distance <= best_distance + slack && across > best_across + slack)
            });
            if better {
                best = Some((distance, across, pane));
            }
        }
        best.map(|(_, _, pane)| pane.clone())
    }

    /// Whether every pane is at least `min_width` by `min_height` when the
    /// layout fills `area`. When it is not, the tab shows one pane at a time
    /// instead of tiling them. An empty layout fits any area.
    pub fn fits(&self, area: Rect, min_width: f32, min_height: f32) -> bool {
        let slack = tolerance(area);
        self.rects(area)
            .iter()
            .all(|(_, rect)| rect.width + slack >= min_width && rect.height + slack >= min_height)
    }
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::super::testing::{pane, side_by_side};
    use super::*;

    const AREA: Rect = Rect::new(0.0, 0.0, 800.0, 600.0);

    /// `1 | (2 / 3)`.
    fn three() -> Layout {
        let mut layout = side_by_side(1, 2);
        assert!(layout.split(&pane(2), Axis::Vertical, pane(3), false));
        layout
    }

    /// A 2×2 grid: `(1 / 3) | (2 / 4)`.
    fn grid() -> Layout {
        let mut layout = side_by_side(1, 2);
        assert!(layout.split(&pane(1), Axis::Vertical, pane(3), false));
        assert!(layout.split(&pane(2), Axis::Vertical, pane(4), false));
        layout
    }

    #[test]
    fn an_empty_layout_has_no_rectangles() {
        assert_eq!(Layout::new().rects(AREA), vec![]);
        assert_eq!(Layout::new().dividers(AREA), vec![]);
    }

    #[test]
    fn a_single_pane_fills_the_area() {
        let area = Rect::new(10.0, 20.0, 300.0, 200.0);
        assert_eq!(Layout::single(pane(1)).rects(area), vec![(pane(1), area)]);
    }

    #[test]
    fn splits_divide_the_area_by_their_ratios() {
        let mut layout = three();
        assert!(layout.set_ratio(&[], 0.25));
        assert_eq!(
            layout.rects(AREA),
            vec![
                (pane(1), Rect::new(0.0, 0.0, 200.0, 600.0)),
                (pane(2), Rect::new(200.0, 0.0, 600.0, 300.0)),
                (pane(3), Rect::new(200.0, 300.0, 600.0, 300.0)),
            ]
        );
    }

    #[test]
    fn rectangles_start_at_the_origin_of_the_area() {
        let area = Rect::new(100.0, 50.0, 400.0, 200.0);
        assert_eq!(
            side_by_side(1, 2).rects(area),
            vec![
                (pane(1), Rect::new(100.0, 50.0, 200.0, 200.0)),
                (pane(2), Rect::new(300.0, 50.0, 200.0, 200.0)),
            ]
        );
    }

    #[test]
    fn dividers_report_every_split_with_its_path_and_area() {
        assert_eq!(
            three().dividers(AREA),
            vec![
                Divider {
                    path: vec![],
                    axis: Axis::Horizontal,
                    ratio: 0.5,
                    area: AREA,
                },
                Divider {
                    path: vec![true],
                    axis: Axis::Vertical,
                    ratio: 0.5,
                    area: Rect::new(400.0, 0.0, 400.0, 600.0),
                },
            ]
        );
    }

    #[test]
    fn a_divider_path_addresses_its_split() {
        let mut layout = three();
        let divider = layout.dividers(AREA).pop().unwrap();
        assert!(layout.set_ratio(&divider.path, 0.25));
        assert_eq!(layout.rects(AREA)[1].1, Rect::new(400.0, 0.0, 400.0, 150.0));
    }

    #[test]
    fn neighbours_are_found_in_all_four_directions() {
        let layout = grid();
        let cases = [
            (1, Direction::Right, Some(2)),
            (1, Direction::Down, Some(3)),
            (1, Direction::Left, None),
            (1, Direction::Up, None),
            (4, Direction::Left, Some(3)),
            (4, Direction::Up, Some(2)),
            (4, Direction::Right, None),
            (4, Direction::Down, None),
        ];
        for (from, direction, expected) in cases {
            assert_eq!(
                layout.neighbor(&pane(from), direction, AREA),
                expected.map(pane),
                "from {from} going {direction:?}"
            );
        }
    }

    #[test]
    fn the_neighbour_sharing_the_longest_border_wins() {
        // Pane 1 on the left; on the right pane 2 takes the top 30% and
        // pane 3 the rest.
        let mut layout = three();
        assert!(layout.set_ratio(&[true], 0.3));
        assert_eq!(
            layout.neighbor(&pane(1), Direction::Right, AREA),
            Some(pane(3))
        );

        assert!(layout.set_ratio(&[true], 0.7));
        assert_eq!(
            layout.neighbor(&pane(1), Direction::Right, AREA),
            Some(pane(2))
        );
    }

    #[test]
    fn equal_neighbours_are_taken_in_reading_order() {
        assert_eq!(
            three().neighbor(&pane(1), Direction::Right, AREA),
            Some(pane(2))
        );
    }

    #[test]
    fn the_nearest_pane_wins_over_a_farther_one() {
        // 1 | 2 | 3 in a row.
        let mut layout = side_by_side(1, 2);
        assert!(layout.split(&pane(2), Axis::Horizontal, pane(3), false));
        assert_eq!(
            layout.neighbor(&pane(1), Direction::Right, AREA),
            Some(pane(2))
        );
        assert_eq!(
            layout.neighbor(&pane(3), Direction::Left, AREA),
            Some(pane(2))
        );
    }

    #[test]
    fn staggered_dividers_lead_to_the_pane_sharing_more_of_the_border() {
        // (1 | 2) above (3 | 4); the upper divider is at 30% of the width
        // and the lower one at 70%.
        let mut layout = Layout::single(pane(1));
        assert!(layout.split(&pane(1), Axis::Vertical, pane(3), false));
        assert!(layout.split(&pane(1), Axis::Horizontal, pane(2), false));
        assert!(layout.split(&pane(3), Axis::Horizontal, pane(4), false));
        assert!(layout.set_ratio(&[false], 0.3));
        assert!(layout.set_ratio(&[true], 0.7));

        assert_eq!(
            layout.neighbor(&pane(1), Direction::Down, AREA),
            Some(pane(3))
        );
        assert_eq!(
            layout.neighbor(&pane(2), Direction::Down, AREA),
            Some(pane(3))
        );
        assert_eq!(
            layout.neighbor(&pane(3), Direction::Up, AREA),
            Some(pane(2))
        );
        assert_eq!(
            layout.neighbor(&pane(4), Direction::Up, AREA),
            Some(pane(2))
        );
    }

    #[test]
    fn there_is_no_neighbour_for_an_unknown_or_lone_pane() {
        assert_eq!(grid().neighbor(&pane(9), Direction::Left, AREA), None);
        let lone = Layout::single(pane(1));
        assert_eq!(lone.neighbor(&pane(1), Direction::Left, AREA), None);
    }

    #[test]
    fn a_layout_fits_when_every_pane_reaches_the_minimum() {
        let layout = grid();
        assert!(layout.fits(AREA, 400.0, 300.0));
        assert!(!layout.fits(AREA, 401.0, 300.0));
        assert!(!layout.fits(AREA, 400.0, 301.0));
        assert!(Layout::new().fits(AREA, 4000.0, 3000.0));
    }

    #[test]
    fn one_narrow_pane_is_enough_not_to_fit() {
        let mut layout = side_by_side(1, 2);
        assert!(layout.fits(AREA, 300.0, 100.0));
        assert!(layout.set_ratio(&[], 0.2));
        assert!(!layout.fits(AREA, 300.0, 100.0));
    }
}

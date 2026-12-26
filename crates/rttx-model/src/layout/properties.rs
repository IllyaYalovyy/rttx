//! Properties of the split tree that hold for any sequence of edits.

use proptest::prelude::*;

use super::testing::pane;
use super::{Axis, Direction, Layout, PaneRef, Rect};

const AREA: Rect = Rect::new(0.0, 0.0, 1600.0, 1000.0);

/// One edit; indices pick a pane among those currently shown.
#[derive(Clone, Debug)]
enum Edit {
    Split {
        target: usize,
        axis: Axis,
        before: bool,
    },
    Close(usize),
    Swap(usize, usize),
    Rotate(usize),
}

fn axis() -> impl Strategy<Value = Axis> {
    prop_oneof![Just(Axis::Horizontal), Just(Axis::Vertical)]
}

fn direction() -> impl Strategy<Value = Direction> {
    prop_oneof![
        Just(Direction::Left),
        Just(Direction::Right),
        Just(Direction::Up),
        Just(Direction::Down),
    ]
}

fn edit() -> impl Strategy<Value = Edit> {
    prop_oneof![
        4 => (any::<usize>(), axis(), any::<bool>())
            .prop_map(|(target, axis, before)| Edit::Split { target, axis, before }),
        1 => any::<usize>().prop_map(Edit::Close),
        1 => (any::<usize>(), any::<usize>()).prop_map(|(a, b)| Edit::Swap(a, b)),
        1 => any::<usize>().prop_map(Edit::Rotate),
    ]
}

fn edits() -> impl Strategy<Value = Vec<Edit>> {
    prop::collection::vec(edit(), 0..24)
}

/// Applies the edits to an empty layout and, in parallel, to a list that
/// models the reading order. At most eight panes are shown at once.
fn apply(edits: &[Edit]) -> (Layout, Vec<PaneRef>) {
    let mut layout = Layout::new();
    let mut model: Vec<PaneRef> = Vec::new();
    let mut minted = 0_u8;
    for edit in edits {
        match *edit {
            Edit::Split {
                target,
                axis,
                before,
            } => {
                if model.len() >= 8 {
                    continue;
                }
                minted += 1;
                let new = pane(minted);
                if model.is_empty() {
                    assert!(layout.split(&new, axis, new.clone(), before));
                    model.push(new);
                } else {
                    let index = target % model.len();
                    assert!(layout.split(&model[index], axis, new.clone(), before));
                    model.insert(if before { index } else { index + 1 }, new);
                }
            }
            Edit::Close(index) => {
                if !model.is_empty() {
                    let closed = model.remove(index % model.len());
                    assert!(layout.close(&closed));
                }
            }
            Edit::Swap(a, b) => {
                if !model.is_empty() {
                    let (a, b) = (a % model.len(), b % model.len());
                    assert!(layout.swap(&model[a], &model[b]));
                    model.swap(a, b);
                }
            }
            Edit::Rotate(index) => {
                if !model.is_empty() {
                    let rotated = layout.rotate(&model[index % model.len()]);
                    assert_eq!(rotated, model.len() > 1);
                }
            }
        }
    }
    (layout, model)
}

/// Sets every split to a ratio taken from `percents`, in tree order.
fn spread(layout: &mut Layout, percents: &[u8]) {
    let dividers = layout.dividers(AREA);
    for (divider, percent) in dividers.iter().zip(percents.iter().cycle()) {
        assert!(layout.set_ratio(&divider.path, f32::from(*percent) / 100.0));
    }
}

proptest! {
    #[test]
    fn the_panes_match_a_list_model_after_any_edits(edits in edits()) {
        let (layout, model) = apply(&edits);
        let panes = layout.panes();
        prop_assert_eq!(&panes, &model);
        prop_assert_eq!(layout.len(), model.len());
        prop_assert_eq!(layout.is_empty(), model.is_empty());

        let unique: std::collections::HashSet<_> = panes.iter().collect();
        prop_assert_eq!(unique.len(), panes.len());
        for shown in &model {
            prop_assert!(layout.contains(shown));
        }
    }

    #[test]
    fn the_rectangles_tile_the_area(
        edits in edits(),
        percents in prop::collection::vec(10_u8..=90, 1..8),
    ) {
        let (mut layout, model) = apply(&edits);
        spread(&mut layout, &percents);
        let rects = layout.rects(AREA);
        prop_assert_eq!(rects.len(), model.len());

        let slack = 0.01;
        for (_, rect) in &rects {
            prop_assert!(rect.width > 0.0 && rect.height > 0.0);
            prop_assert!(rect.x >= AREA.x - slack && rect.right() <= AREA.right() + slack);
            prop_assert!(rect.y >= AREA.y - slack && rect.bottom() <= AREA.bottom() + slack);
        }
        for (index, (_, a)) in rects.iter().enumerate() {
            for (_, b) in rects.iter().skip(index + 1) {
                let shared_width = a.right().min(b.right()) - a.x.max(b.x);
                let shared_height = a.bottom().min(b.bottom()) - a.y.max(b.y);
                prop_assert!(
                    shared_width <= slack || shared_height <= slack,
                    "{a:?} overlaps {b:?}"
                );
            }
        }
        if !rects.is_empty() {
            let covered: f32 = rects.iter().map(|(_, rect)| rect.width * rect.height).sum();
            let total = AREA.width * AREA.height;
            prop_assert!((covered - total).abs() <= total * 1e-4, "{covered} of {total}");
        }
    }

    #[test]
    fn closing_every_pane_in_any_order_empties_the_layout(
        edits in edits(),
        picks in prop::collection::vec(any::<usize>(), 8),
    ) {
        let (mut layout, mut model) = apply(&edits);
        for pick in picks {
            if model.is_empty() {
                break;
            }
            let closed = model.remove(pick % model.len());
            prop_assert!(layout.close(&closed));
            prop_assert_eq!(&layout.panes(), &model);
        }
        prop_assert!(layout.is_empty());
    }

    #[test]
    fn the_tree_survives_a_json_round_trip(
        edits in edits(),
        percents in prop::collection::vec(10_u8..=90, 1..8),
    ) {
        let (mut layout, _) = apply(&edits);
        spread(&mut layout, &percents);

        let json = serde_json::to_string(&layout).unwrap();
        let mut back: Layout = serde_json::from_str(&json).unwrap();
        prop_assert_eq!(&back, &layout);

        back.normalize();
        prop_assert_eq!(&back, &layout);
    }

    #[test]
    fn moving_there_and_back_stays_in_the_layout(
        edits in edits(),
        percents in prop::collection::vec(25_u8..=75, 1..8),
        start in any::<usize>(),
        direction in direction(),
    ) {
        let (mut layout, model) = apply(&edits);
        spread(&mut layout, &percents);
        if model.is_empty() {
            prop_assert_eq!(layout.neighbor(&pane(1), direction, AREA), None);
            return Ok(());
        }
        let from = &model[start % model.len()];

        if let Some(there) = layout.neighbor(from, direction, AREA) {
            prop_assert!(layout.contains(&there));
            prop_assert_ne!(&there, from);
            // The way back exists, because `from` lies in that direction.
            let back = layout.neighbor(&there, direction.opposite(), AREA);
            prop_assert!(back.is_some_and(|back| layout.contains(&back)));
        }
    }

    #[test]
    fn cycling_forward_visits_every_pane_once(edits in edits()) {
        let (layout, model) = apply(&edits);
        if model.is_empty() {
            prop_assert_eq!(layout.next(&pane(1)), None);
            prop_assert_eq!(layout.previous(&pane(1)), None);
            return Ok(());
        }

        let mut visited = vec![model[0].clone()];
        for _ in 1..model.len() {
            let next = layout.next(&visited[visited.len() - 1]).unwrap();
            visited.push(next);
        }
        prop_assert_eq!(&visited, &model);
        prop_assert_eq!(layout.next(&visited[visited.len() - 1]), Some(model[0].clone()));
        prop_assert_eq!(layout.previous(&model[0]), visited.last().cloned());
    }
}

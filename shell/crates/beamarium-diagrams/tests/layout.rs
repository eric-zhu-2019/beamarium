use beamarium_diagrams::tidy_tree::{self, Dir, Tree};
use beamarium_diagrams::{Placement, Rect, Size, circle, radial};

const SUPERVISOR: Size = Size { w: 200., h: 56. };
const GROUP: Size = Size { w: 200., h: 30. };

/// A supervision tree of `n` vertices shaped like real ones: a root, a few static
/// supervisors, one wide dynamic supervisor, a short chain, and a group card at the end.
fn tree(n: usize) -> (Vec<Vec<usize>>, Vec<Size>) {
    let mut children = vec![vec![]; n];
    let mut sizes = vec![SUPERVISOR; n];
    for v in 1..n {
        let parent = match v {
            1..=3 => 0,
            4..=6 => v - 3,
            _ if v % 7 == 0 => v - 1,
            _ => 2,
        };
        children[parent].push(v);
    }
    if n > 2 {
        sizes[n - 1] = GROUP;
    }
    (children, sizes)
}

fn assert_no_overlap(p: &Placement, what: &str) {
    let mut cards: Vec<(usize, &Rect)> = p.cards.iter().enumerate().collect();
    cards.sort_by(|a, b| a.1.x.total_cmp(&b.1.x));
    for (i, (a, ra)) in cards.iter().enumerate() {
        for (b, rb) in &cards[i + 1..] {
            if rb.x >= ra.right() {
                break;
            }
            assert!(
                !ra.overlaps(rb),
                "{what}: cards {a} {ra:?} and {b} {rb:?} overlap"
            );
        }
    }
}

#[test]
fn tree_cards_never_overlap_and_parents_sit_centered_over_their_children() {
    for n in [1, 50, 500] {
        for dir in [Dir::LeftRight, Dir::TopDown] {
            let (children, sizes) = tree(n);
            let p = tidy_tree::layout(
                &Tree {
                    root: 0,
                    children: &children,
                    sizes: &sizes,
                },
                dir,
            );
            let what = format!("{n} vertices {dir:?}");
            assert_eq!(p.cards.len(), n, "{what}");
            assert_no_overlap(&p, &what);
            let breadth = |r: &Rect| match dir {
                Dir::LeftRight => r.center().y,
                Dir::TopDown => r.center().x,
            };
            let depth = |r: &Rect| match dir {
                Dir::LeftRight => r.x,
                Dir::TopDown => r.y,
            };
            for (v, kids) in children.iter().enumerate() {
                let Some((&first, &last)) = kids.first().zip(kids.last()) else {
                    continue;
                };
                let span = (breadth(&p.cards[first]) + breadth(&p.cards[last])) / 2.;
                assert!(
                    (breadth(&p.cards[v]) - span).abs() < 0.01,
                    "{what}: vertex {v} at {} is not centered over its children at {span}",
                    breadth(&p.cards[v])
                );
                for &k in kids {
                    assert!(
                        depth(&p.cards[k]) > depth(&p.cards[v]),
                        "{what}: child {k} is not past its parent"
                    );
                }
            }
            assert_eq!(p.routes.len(), n - 1, "{what}: one connector per child");
            for r in &p.routes {
                for w in r.points.windows(2) {
                    assert!(
                        w[0].x == w[1].x || w[0].y == w[1].y,
                        "{what}: connectors turn at right angles"
                    );
                }
            }
        }
    }
}

#[test]
fn a_parent_wider_than_its_children_keeps_them_centered_under_it() {
    let children = vec![vec![1], vec![], vec![]];
    let sizes = vec![SUPERVISOR, GROUP, SUPERVISOR];
    let p = tidy_tree::layout(
        &Tree {
            root: 0,
            children: &children,
            sizes: &sizes,
        },
        Dir::LeftRight,
    );
    assert!(p.cards[0].y >= 0.);
    assert!((p.cards[0].center().y - p.cards[1].center().y).abs() < 0.01);
}

#[test]
fn cluster_and_neighborhood_cards_never_overlap() {
    for n in [1, 3, 20] {
        let sizes = vec![Size { w: 230., h: 70. }; n];
        let edges: Vec<(usize, usize)> = (1..n).map(|i| (0, i)).collect();
        let p = circle::layout(&sizes, &edges);
        assert_no_overlap(&p, &format!("cluster of {n}"));
        assert_eq!(p.routes.len(), n - 1);
        assert!(p.cards[0].y <= p.cards.iter().map(|c| c.y).fold(f32::MAX, f32::min) + 0.01);
    }
    for n in [1, 2, 60, 300] {
        let sizes = vec![Size { w: 190., h: 56. }; n];
        let ring: Vec<usize> = (0..n)
            .map(|v| {
                if v == 0 {
                    0
                } else if v < 50 {
                    1
                } else {
                    2
                }
            })
            .collect();
        let lines: Vec<radial::Line> = (1..n)
            .map(|v| radial::Line {
                from: if v < 50 { 0 } else { 1 },
                to: v,
                monitor: v % 2 == 0,
            })
            .collect();
        let p = radial::layout(&ring, &sizes, &lines);
        assert_no_overlap(&p, &format!("neighborhood of {n}"));
        let center = p.cards[0].center();
        let mid = (p.extent.w / 2., p.extent.h / 2.);
        assert!(
            (center.x - mid.0).abs() < 1. && (center.y - mid.1).abs() < 1.,
            "the center process is in the middle"
        );
        assert_eq!(
            p.routes.iter().filter(|r| r.arrow).count(),
            lines.iter().filter(|l| l.monitor).count()
        );
    }
}

#[test]
fn a_process_with_fifty_neighbors_fits_a_window_at_a_readable_size() {
    let sizes = vec![Size { w: 200., h: 56. }; 51];
    let ring: Vec<usize> = (0..51).map(|v| usize::from(v > 0)).collect();
    let lines: Vec<radial::Line> = (1..51)
        .map(|v| radial::Line {
            from: 0,
            to: v,
            monitor: false,
        })
        .collect();
    let p = radial::layout(&ring, &sizes, &lines);
    assert_no_overlap(&p, "fifty neighbors");
    assert!(p.extent.w <= 1300. && p.extent.h <= 1300., "{:?}", p.extent);
    let center = p.cards[0].center();
    assert!((center.x - p.extent.w / 2.).abs() < 1. && (center.y - p.extent.h / 2.).abs() < 1.);

    let few = radial::layout(&ring[..9], &sizes[..9], &lines[..8]);
    let radius = |c: &Rect| {
        let (dx, dy) = (
            c.center().x - few.extent.w / 2.,
            c.center().y - few.extent.h / 2.,
        );
        (dx * dx + dy * dy).sqrt()
    };
    let first = radius(&few.cards[1]);
    assert!(
        few.cards[1..]
            .iter()
            .all(|c| (radius(c) - first).abs() < 1.),
        "a few stay on a ring"
    );
}

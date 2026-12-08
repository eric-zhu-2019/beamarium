//! The process neighborhood: the center process in the middle and one ring per hop, or
//! blocks of cards around it when a hop has too many for a ring. Links
//! are solid lines, and monitors dashed arrows from the monitoring process to the monitored.

use std::f32::consts::{FRAC_PI_2, TAU};

use crate::{Placement, Rect, Size, Stroke, straight};

pub const RING_GAP: f32 = 70.;
pub const GAP: f32 = 24.;

/// One edge to draw: `from`, `to`, and whether it is a monitor arrow.
pub struct Line {
    pub from: usize,
    pub to: usize,
    pub monitor: bool,
}

/// A hop with more cards than this is packed in blocks around the center. On one ring its
/// cards, far wider than tall, would push the ring so far out that the diagram fits the
/// view only at a size too small to read.
pub const RING_MAX: usize = 12;

/// `ring[v]` is `v`'s hops from `center`, 0 for the center itself.
pub fn layout(ring: &[usize], sizes: &[Size], lines: &[Line]) -> Placement {
    let rings = ring.iter().copied().max().map_or(0, |r| r + 1);
    let mut members: Vec<Vec<usize>> = vec![vec![]; rings];
    for (v, &r) in ring.iter().enumerate() {
        members[r].push(v);
    }
    let cards = if members.iter().skip(1).any(|hop| hop.len() > RING_MAX) {
        blocks(&members, sizes)
    } else {
        circles(&members, sizes)
    };
    let routes = lines
        .iter()
        .map(|l| {
            let stroke = if l.monitor {
                Stroke::Dashed
            } else {
                Stroke::Solid
            };
            straight(&cards[l.from], &cards[l.to], stroke, l.monitor)
        })
        .collect();
    // The extent reaches as far each side of the center process as the farthest card, so
    // fitting it centers that process even when the cards around it are lopsided.
    let reach = |near: fn(&Rect) -> f32, far: fn(&Rect) -> f32| {
        cards
            .iter()
            .map(|c| near(c).abs().max(far(c).abs()))
            .fold(0., f32::max)
    };
    let (reach_x, reach_y) = (reach(|c| c.x, Rect::right), reach(|c| c.y, Rect::bottom));
    let mut placement = Placement {
        cards,
        routes,
        extent: Size {
            w: 2. * reach_x,
            h: 2. * reach_y,
        },
    };
    for c in &mut placement.cards {
        c.x += reach_x;
        c.y += reach_y;
    }
    for r in &mut placement.routes {
        for p in &mut r.points {
            p.x += reach_x;
            p.y += reach_y;
        }
        r.bounds.x += reach_x;
        r.bounds.y += reach_y;
    }
    placement
}

/// One circle per hop, each far enough out for its cards to fit around it.
fn circles(members: &[Vec<usize>], sizes: &[Size]) -> Vec<Rect> {
    let widest = sizes.iter().map(|s| s.w.max(s.h)).fold(0., f32::max);
    let mut cards = vec![Rect::default(); sizes.len()];
    let mut radius = 0f32;
    for (r, ring) in members.iter().enumerate() {
        if r > 0 {
            // Far enough out for the ring's cards to fit around it.
            let fit = ring.len() as f32 * (widest + GAP) / TAU;
            radius = (radius + widest + RING_GAP).max(fit);
        }
        for (i, &v) in ring.iter().enumerate() {
            let a = -FRAC_PI_2 + TAU * i as f32 / ring.len() as f32;
            let s = sizes[v];
            cards[v] = Rect {
                x: radius * a.cos() - s.w / 2.,
                y: radius * a.sin() - s.h / 2.,
                w: s.w,
                h: s.h,
            };
        }
    }
    cards
}

/// The center in the middle of a grid and each hop in the cells around it, layer by layer.
/// A layer grows by one column each side and by as many rows as make it about square, since
/// a card is several times wider than tall. A hop's last layer is spread evenly around.
fn blocks(members: &[Vec<usize>], sizes: &[Size]) -> Vec<Rect> {
    let cell_w = sizes.iter().map(|s| s.w).fold(0., f32::max) + GAP;
    let cell_h = sizes.iter().map(|s| s.h).fold(0., f32::max) + GAP;
    let rows_per_column = (cell_w / cell_h).round().max(1.) as i32;
    let mut cards = vec![Rect::default(); sizes.len()];
    let mut put = |v: usize, (column, row): (i32, i32)| {
        let s = sizes[v];
        cards[v] = Rect {
            x: column as f32 * cell_w - s.w / 2.,
            y: row as f32 * cell_h - s.h / 2.,
            w: s.w,
            h: s.h,
        };
    };
    for &v in members.first().into_iter().flatten() {
        put(v, (0, 0));
    }
    let mut layer = 1;
    for hop in members.iter().skip(1) {
        let mut rest = hop.as_slice();
        while !rest.is_empty() {
            let mut cells: Vec<(i32, i32)> = (-layer..=layer)
                .flat_map(|column| {
                    let reach = layer * rows_per_column;
                    (-reach..=reach).map(move |row| (column, row))
                })
                .filter(|&(column, row): &(i32, i32)| {
                    let rows_out = (row.abs() + rows_per_column - 1) / rows_per_column;
                    column.abs().max(rows_out) == layer
                })
                .collect();
            // Clockwise from the top, as the circles go.
            let angle = |&(column, row): &(i32, i32)| {
                let a = (column as f32 * cell_w).atan2(-(row as f32) * cell_h);
                if a < 0. { a + TAU } else { a }
            };
            cells.sort_by(|a, b| angle(a).total_cmp(&angle(b)));
            let take = rest.len().min(cells.len());
            for (i, &v) in rest[..take].iter().enumerate() {
                put(v, cells[i * cells.len() / take]);
            }
            rest = &rest[take..];
            layer += 1;
        }
    }
    cards
}

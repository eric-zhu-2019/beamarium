//! The process neighborhood: the center process in the middle and one ring per hop. Links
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

/// `ring[v]` is `v`'s hops from `center`, 0 for the center itself.
pub fn layout(ring: &[usize], sizes: &[Size], lines: &[Line]) -> Placement {
    let rings = ring.iter().copied().max().map_or(0, |r| r + 1);
    let widest = sizes.iter().map(|s| s.w.max(s.h)).fold(0., f32::max);
    let mut members: Vec<Vec<usize>> = vec![vec![]; rings];
    for (v, &r) in ring.iter().enumerate() {
        members[r].push(v);
    }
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
    // The extent is square around the center process, so fitting it centers that process
    // even when the rings are lopsided.
    let reach = cards
        .iter()
        .map(|c| {
            c.x.abs()
                .max(c.right().abs())
                .max(c.y.abs())
                .max(c.bottom().abs())
        })
        .fold(0., f32::max);
    let mut placement = Placement {
        cards,
        routes,
        extent: Size::default(),
    };
    for c in &mut placement.cards {
        c.x += reach;
        c.y += reach;
    }
    for r in &mut placement.routes {
        for p in &mut r.points {
            p.x += reach;
            p.y += reach;
        }
        r.bounds.x += reach;
        r.bounds.y += reach;
    }
    placement.extent = Size {
        w: 2. * reach,
        h: 2. * reach,
    };
    placement
}

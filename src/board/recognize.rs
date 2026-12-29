//! Ink to shape: a hand-drawn line, rectangle, ellipse or triangle becomes
//! the real thing (the original's recognizeShape).

use super::geom::{dist_to_seg, points_bb};
use super::model::{Kind, Line, Pt, Shape, Stroke};

pub fn recognize(s: &Stroke) -> Option<Kind> {
    let pts: &[Pt] = &s.pts.0;
    if s.hl || pts.len() <= 5 {
        return None;
    }
    let bb = points_bb(pts);
    let diag = bb.w.hypot(bb.h);
    if diag < 30.0 {
        return None;
    }
    let (first, last) = (pts[0], pts[pts.len() - 1]);
    let len: f32 = pts.windows(2).map(|w| (w[1].x - w[0].x).hypot(w[1].y - w[0].y)).sum();
    let chord = (last.x - first.x).hypot(last.y - first.y);
    if len > 0.0 && chord / len > 0.94 {
        return Some(Kind::Line(Line { x1: first.x, y1: first.y, x2: last.x, y2: last.y, stroke: s.color.clone(), sw: s.size, arrow_end: false, arrow_start: false, dash: false, from: None, to: None }));
    }
    if chord > diag * 0.25 {
        return None;
    }
    let (cx, cy, rx, ry) = (bb.cx(), bb.cy(), bb.w / 2.0, bb.h / 2.0);
    let (mut e_err, mut r_err) = (0.0f32, 0.0f32);
    for p in pts {
        let (nx, ny) = ((p.x - cx) / rx, (p.y - cy) / ry);
        e_err += (nx.hypot(ny) - 1.0).abs();
        r_err += (nx.abs() - 1.0).abs().min((ny.abs() - 1.0).abs());
    }
    let n = pts.len() as f32;
    e_err /= n;
    r_err /= n;
    let (a, b, c) = ((bb.cx(), bb.y), (bb.right(), bb.bottom()), (bb.x, bb.bottom()));
    let m = bb.w.max(bb.h);
    let tri = pts
        .iter()
        .map(|p| dist_to_seg(p.x, p.y, a.0, a.1, b.0, b.1).min(dist_to_seg(p.x, p.y, b.0, b.1, c.0, c.1)).min(dist_to_seg(p.x, p.y, c.0, c.1, a.0, a.1)) / m)
        .sum::<f32>()
        / n;
    let shape = if tri < e_err.min(r_err) && tri < 0.12 {
        "triangle"
    } else if r_err < e_err && r_err < 0.12 {
        "rect"
    } else if e_err < 0.2 {
        "ellipse"
    } else {
        return None;
    };
    Some(Kind::Shape(Shape {
        shape: shape.into(),
        x: bb.x,
        y: bb.y,
        w: bb.w,
        h: bb.h,
        fill: "transparent".into(),
        stroke: s.color.clone(),
        sw: s.size,
        text: String::new(),
        font_size: 20.0,
        text_color: "#1f1f1f".into(),
        bold: false,
        dash: false,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::board::model::Pts;
    use std::sync::Arc;

    fn stroke(pts: Vec<(f32, f32)>) -> Stroke {
        Stroke { pts: Pts(Arc::new(pts.into_iter().map(|(x, y)| Pt { x, y, p: 0.5 }).collect())), color: "#000".into(), size: 4.0, hl: false, pr: false, bb: Default::default() }
    }

    #[test]
    fn circle_and_line() {
        let c: Vec<_> = (0..=40).map(|i| {
            let a = i as f32 / 40.0 * std::f32::consts::TAU;
            (100.0 + a.cos() * 80.0, 100.0 + a.sin() * 50.0)
        }).collect();
        assert!(matches!(recognize(&stroke(c)), Some(Kind::Shape(s)) if s.shape == "ellipse"));
        let l: Vec<_> = (0..20).map(|i| (i as f32 * 10.0, i as f32 * 3.0)).collect();
        assert!(matches!(recognize(&stroke(l)), Some(Kind::Line(_))));
        let r = vec![(0.0, 0.0), (50.0, 0.0), (100.0, 0.0), (100.0, 50.0), (100.0, 100.0), (50.0, 100.0), (0.0, 100.0), (0.0, 50.0), (0.0, 2.0)];
        assert!(matches!(recognize(&stroke(r)), Some(Kind::Shape(s)) if s.shape == "rect"));
    }
}

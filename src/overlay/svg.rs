//! Enough of SVG path data (M L H V C S Q A Z, absolute and relative) to draw
//! the Material icons the C# version used.

use tiny_skia::{Path, PathBuilder};

fn numbers(s: &str) -> Vec<f32> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let flush = |cur: &mut String, out: &mut Vec<f32>| {
        if !cur.is_empty() {
            if let Ok(v) = cur.parse() {
                out.push(v);
            }
            cur.clear();
        }
    };
    let b = s.as_bytes();
    for (i, &c) in b.iter().enumerate() {
        let c = c as char;
        match c {
            '0'..='9' => cur.push(c),
            '.' => {
                if cur.contains('.') && !cur.ends_with(['e', 'E']) {
                    flush(&mut cur, &mut out);
                }
                cur.push(c);
            }
            '-' | '+' => {
                if !cur.is_empty() && !cur.ends_with(['e', 'E']) {
                    flush(&mut cur, &mut out);
                }
                cur.push(c);
            }
            'e' | 'E' if i > 0 => cur.push(c),
            _ => flush(&mut cur, &mut out),
        }
    }
    flush(&mut cur, &mut out);
    out
}

/// Arc flags may be written without separators ("0,0,1" or "001").
fn arc_args(s: &str) -> Vec<f32> {
    let n = numbers(s);
    if n.len() % 7 == 0 {
        return n;
    }
    // Re-tokenize: after rx ry rot, flags are single digits.
    let mut out = Vec::new();
    let mut rest = s.trim().to_string();
    while !rest.trim().is_empty() {
        let take = |count: usize, rest: &mut String, out: &mut Vec<f32>| {
            for _ in 0..count {
                let t = rest.trim_start_matches([' ', ',']).to_string();
                let nums = numbers(&t);
                let Some(v) = nums.first() else { return };
                out.push(*v);
                // advance past this number
                let mut end = 0;
                let tb = t.as_bytes();
                if end < tb.len() && (tb[end] == b'-' || tb[end] == b'+') {
                    end += 1;
                }
                let mut dot = false;
                while end < tb.len() && (tb[end].is_ascii_digit() || (tb[end] == b'.' && !dot)) {
                    if tb[end] == b'.' {
                        dot = true;
                    }
                    end += 1;
                }
                *rest = t[end..].to_string();
            }
        };
        take(3, &mut rest, &mut out);
        for _ in 0..2 {
            let t = rest.trim_start_matches([' ', ',']).to_string();
            let Some(c) = t.chars().next() else { break };
            out.push(if c == '1' { 1.0 } else { 0.0 });
            rest = t[1..].to_string();
        }
        take(2, &mut rest, &mut out);
        if out.len() % 7 != 0 {
            break;
        }
    }
    out
}

fn arc(pb: &mut PathBuilder, from: (f32, f32), rx: f32, ry: f32, rot: f32, large: bool, sweep: bool, to: (f32, f32)) {
    let (x1, y1) = from;
    let (x2, y2) = to;
    if rx == 0.0 || ry == 0.0 || (x1 == x2 && y1 == y2) {
        pb.line_to(x2, y2);
        return;
    }
    let (mut rx, mut ry) = (rx.abs(), ry.abs());
    let phi = rot.to_radians();
    let (sin, cos) = phi.sin_cos();
    let dx = (x1 - x2) / 2.0;
    let dy = (y1 - y2) / 2.0;
    let x1p = cos * dx + sin * dy;
    let y1p = -sin * dx + cos * dy;
    let lambda = (x1p * x1p) / (rx * rx) + (y1p * y1p) / (ry * ry);
    if lambda > 1.0 {
        rx *= lambda.sqrt();
        ry *= lambda.sqrt();
    }
    let num = rx * rx * ry * ry - rx * rx * y1p * y1p - ry * ry * x1p * x1p;
    let den = rx * rx * y1p * y1p + ry * ry * x1p * x1p;
    let mut coef = (num / den).max(0.0).sqrt();
    if large == sweep {
        coef = -coef;
    }
    let cxp = coef * rx * y1p / ry;
    let cyp = -coef * ry * x1p / rx;
    let cx = cos * cxp - sin * cyp + (x1 + x2) / 2.0;
    let cy = sin * cxp + cos * cyp + (y1 + y2) / 2.0;
    let angle = |ux: f32, uy: f32, vx: f32, vy: f32| {
        let a = (ux * vy - uy * vx).atan2(ux * vx + uy * vy);
        a
    };
    let theta1 = angle(1.0, 0.0, (x1p - cxp) / rx, (y1p - cyp) / ry);
    let mut delta = angle((x1p - cxp) / rx, (y1p - cyp) / ry, (-x1p - cxp) / rx, (-y1p - cyp) / ry);
    if !sweep && delta > 0.0 {
        delta -= std::f32::consts::TAU;
    } else if sweep && delta < 0.0 {
        delta += std::f32::consts::TAU;
    }
    let segs = (delta.abs() / (std::f32::consts::FRAC_PI_2)).ceil().max(1.0) as usize;
    let step = delta / segs as f32;
    let k = 4.0 / 3.0 * (step / 4.0).tan();
    let point = |t: f32| {
        let (s, c) = t.sin_cos();
        (cx + rx * c * cos - ry * s * sin, cy + rx * c * sin + ry * s * cos)
    };
    let deriv = |t: f32| {
        let (s, c) = t.sin_cos();
        (-rx * s * cos - ry * c * sin, -rx * s * sin + ry * c * cos)
    };
    let mut t = theta1;
    for _ in 0..segs {
        let t2 = t + step;
        let p1 = point(t);
        let p2 = point(t2);
        let d1 = deriv(t);
        let d2 = deriv(t2);
        pb.cubic_to(p1.0 + k * d1.0, p1.1 + k * d1.1, p2.0 - k * d2.0, p2.1 - k * d2.1, p2.0, p2.1);
        t = t2;
    }
}

/// Parses `d` into a path (in the icon's own units).
pub fn parse(d: &str) -> Option<Path> {
    let mut pb = PathBuilder::new();
    let (mut cx, mut cy) = (0f32, 0f32);
    let (mut sx, mut sy) = (0f32, 0f32);
    let mut last_ctrl: Option<(f32, f32)> = None;
    let mut i = 0;
    let bytes: Vec<char> = d.chars().collect();
    while i < bytes.len() {
        let c = bytes[i];
        if !c.is_ascii_alphabetic() || c == 'e' || c == 'E' {
            i += 1;
            continue;
        }
        let mut j = i + 1;
        while j < bytes.len() && !(bytes[j].is_ascii_alphabetic() && bytes[j] != 'e' && bytes[j] != 'E') {
            j += 1;
        }
        let args_str: String = bytes[i + 1..j].iter().collect();
        let rel = c.is_ascii_lowercase();
        let (ox, oy) = if rel { (cx, cy) } else { (0.0, 0.0) };
        match c.to_ascii_uppercase() {
            'M' => {
                let n = numbers(&args_str);
                for (k, p) in n.chunks(2).enumerate() {
                    if p.len() < 2 {
                        break;
                    }
                    let (x, y) = if rel { (cx + p[0], cy + p[1]) } else { (p[0], p[1]) };
                    if k == 0 {
                        pb.move_to(x, y);
                        sx = x;
                        sy = y;
                    } else {
                        pb.line_to(x, y);
                    }
                    cx = x;
                    cy = y;
                }
                last_ctrl = None;
            }
            'L' => {
                for p in numbers(&args_str).chunks(2) {
                    if p.len() < 2 {
                        break;
                    }
                    let (x, y) = if rel { (cx + p[0], cy + p[1]) } else { (p[0], p[1]) };
                    pb.line_to(x, y);
                    cx = x;
                    cy = y;
                }
                last_ctrl = None;
            }
            'H' => {
                for v in numbers(&args_str) {
                    cx = if rel { cx + v } else { v };
                    pb.line_to(cx, cy);
                }
                last_ctrl = None;
            }
            'V' => {
                for v in numbers(&args_str) {
                    cy = if rel { cy + v } else { v };
                    pb.line_to(cx, cy);
                }
                last_ctrl = None;
            }
            'C' => {
                for p in numbers(&args_str).chunks(6) {
                    if p.len() < 6 {
                        break;
                    }
                    let (ox, oy) = if rel { (cx, cy) } else { (0.0, 0.0) };
                    pb.cubic_to(ox + p[0], oy + p[1], ox + p[2], oy + p[3], ox + p[4], oy + p[5]);
                    last_ctrl = Some((ox + p[2], oy + p[3]));
                    cx = ox + p[4];
                    cy = oy + p[5];
                }
            }
            'S' => {
                for p in numbers(&args_str).chunks(4) {
                    if p.len() < 4 {
                        break;
                    }
                    let (ox, oy) = if rel { (cx, cy) } else { (0.0, 0.0) };
                    let (c1x, c1y) = last_ctrl.map(|(lx, ly)| (2.0 * cx - lx, 2.0 * cy - ly)).unwrap_or((cx, cy));
                    pb.cubic_to(c1x, c1y, ox + p[0], oy + p[1], ox + p[2], oy + p[3]);
                    last_ctrl = Some((ox + p[0], oy + p[1]));
                    cx = ox + p[2];
                    cy = oy + p[3];
                }
            }
            'Q' => {
                for p in numbers(&args_str).chunks(4) {
                    if p.len() < 4 {
                        break;
                    }
                    let (ox, oy) = if rel { (cx, cy) } else { (0.0, 0.0) };
                    pb.quad_to(ox + p[0], oy + p[1], ox + p[2], oy + p[3]);
                    cx = ox + p[2];
                    cy = oy + p[3];
                }
                last_ctrl = None;
            }
            'A' => {
                for p in arc_args(&args_str).chunks(7) {
                    if p.len() < 7 {
                        break;
                    }
                    let (ox, oy) = if rel { (cx, cy) } else { (0.0, 0.0) };
                    let to = (ox + p[5], oy + p[6]);
                    arc(&mut pb, (cx, cy), p[0], p[1], p[2], p[3] != 0.0, p[4] != 0.0, to);
                    cx = to.0;
                    cy = to.1;
                }
                last_ctrl = None;
            }
            'Z' => {
                pb.close();
                cx = sx;
                cy = sy;
                last_ctrl = None;
            }
            _ => {}
        }
        let _ = (ox, oy);
        i = j;
    }
    pb.finish()
}

#[cfg(test)]
mod tests {
    #[test]
    fn mic_icon_parses() {
        let p = super::parse(crate::overlay::MIC).unwrap();
        let b = p.bounds();
        assert!(b.left() >= 4.9 && b.right() <= 19.1 && b.top() >= 1.9 && b.bottom() <= 21.1, "{b:?}");
    }
}

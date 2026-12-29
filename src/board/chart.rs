//! Data charts: bar, hbar, line, area, pie, donut (as the original drew them).

use super::geom::clamp;
use super::model::{Chart, Series};
use super::render::{arc, parse_color, round_rect};
use super::text::{self, Align};
use tiny_skia::{Color, FillRule, LineCap, LineJoin, Paint, PathBuilder, PixmapMut, Stroke, Transform};

pub const CHART_COLORS: [&str; 10] = ["#4f6bed", "#f59f00", "#12b886", "#e03131", "#7950f2", "#15aabf", "#e64980", "#82c91e", "#fd7e14", "#495057"];

fn hex(s: &str) -> Color {
    parse_color(s).unwrap_or(Color::BLACK)
}
fn paint(c: Color) -> Paint<'static> {
    let mut p = Paint { anti_alias: true, ..Default::default() };
    p.set_color(c);
    p
}
fn line_style(w: f32) -> Stroke {
    Stroke { width: w, line_cap: LineCap::Butt, line_join: LineJoin::Round, ..Default::default() }
}

pub fn nice_max(v: f64) -> f64 {
    if v <= 0.0 {
        return 1.0;
    }
    let e = 10f64.powf(v.log10().floor());
    let f = v / e;
    (if f <= 1.0 {
        1.0
    } else if f <= 2.0 {
        2.0
    } else if f <= 2.5 {
        2.5
    } else if f <= 5.0 {
        5.0
    } else {
        10.0
    }) * e
}

fn trim(n: f64, digits: usize) -> String {
    let s = format!("{n:.digits$}");
    if s.contains('.') { s.trim_end_matches('0').trim_end_matches('.').to_string() } else { s }
}

pub fn fmt_num(n: f64) -> String {
    let a = n.abs();
    if a >= 1e9 {
        trim(n / 1e9, 1) + "B"
    } else if a >= 1e6 {
        trim(n / 1e6, 1) + "M"
    } else if a >= 1e4 {
        trim(n / 1e3, 1) + "K"
    } else {
        let s = trim(n, 2);
        if s == "-0" { "0".into() } else { s }
    }
}

fn series_color(c: &Chart, i: usize) -> Color {
    hex(c.series.get(i).and_then(|s| s.color.as_deref()).unwrap_or(CHART_COLORS[i % CHART_COLORS.len()]))
}
fn slice_color(c: &Chart, i: usize) -> Color {
    hex(c.colors.as_ref().and_then(|v| v.get(i)).map(String::as_str).unwrap_or(CHART_COLORS[i % CHART_COLORS.len()]))
}

fn rr(pm: &mut PixmapMut, tf: Transform, x: f32, y: f32, w: f32, h: f32, r: f32, c: Color) {
    let mut pb = PathBuilder::new();
    round_rect(&mut pb, x, y, w, h, r);
    if let Some(p) = pb.finish() {
        pm.fill_path(&p, &paint(c), FillRule::Winding, tf, None);
    }
}

fn hline(pm: &mut PixmapMut, tf: Transform, x1: f32, y1: f32, x2: f32, y2: f32, c: Color) {
    let mut pb = PathBuilder::new();
    pb.move_to(x1, y1);
    pb.line_to(x2, y2);
    if let Some(p) = pb.finish() {
        pm.stroke_path(&p, &paint(c), &line_style(1.0), tf, None);
    }
}

pub fn draw(pm: &mut PixmapMut, tf: Transform, it: &Chart) {
    let (x, y, w, h) = (it.x, it.y, it.w, it.h);
    let mut pb = PathBuilder::new();
    round_rect(&mut pb, x, y, w, h, 12.0);
    let Some(card) = pb.finish() else { return };
    pm.fill_path(&card, &paint(Color::WHITE), FillRule::Winding, tf, None);
    pm.stroke_path(&card, &paint(hex("#dee2e6")), &line_style(1.5), tf, None);
    let fs = clamp(w.min(h) / 28.0, 10.0, 18.0);
    let mut top = y + 14.0;
    if !it.title.is_empty() {
        text::draw_line(pm, tf, &it.title, x + w / 2.0, top + fs * 0.8, fs * 1.3, hex("#212529"), Align::Center, true, Some(w - 20.0));
        top += fs * 2.2;
    }
    let pie = it.chart_type == "pie" || it.chart_type == "donut";
    let legend: Vec<(String, Color)> = if pie {
        it.labels.iter().enumerate().map(|(i, l)| (l.clone(), slice_color(it, i))).collect()
    } else {
        it.series.iter().enumerate().map(|(i, s)| (s.name.clone(), series_color(it, i))).collect()
    };
    let mut bottom = y + h - 12.0;
    if legend.len() > 1 || pie {
        let mut rows: Vec<(Vec<(String, Color, f32)>, f32)> = Vec::new();
        let (mut row, mut rw) = (Vec::new(), 0.0);
        for (n, c) in legend {
            let iw = text::measure_line(&n, fs * 0.85, false) + fs * 2.0;
            if rw + iw > w - 30.0 && !row.is_empty() {
                rows.push((std::mem::take(&mut row), rw));
                rw = 0.0;
            }
            row.push((n, c, iw));
            rw += iw;
        }
        if !row.is_empty() {
            rows.push((row, rw));
        }
        let lh = fs * 1.4;
        bottom -= rows.len() as f32 * lh;
        for (ri, (r, rwid)) in rows.iter().enumerate() {
            let mut lx = x + w / 2.0 - rwid / 2.0;
            let ly = bottom + lh * ri as f32 + lh / 2.0 + 4.0;
            for (n, c, iw) in r {
                rr(pm, tf, lx, ly - fs * 0.35, fs * 0.7, fs * 0.7, 2.0, *c);
                text::draw_line(pm, tf, n, lx + fs, ly, fs * 0.85, hex("#495057"), Align::Left, false, None);
                lx += iw;
            }
        }
        bottom -= 6.0;
    }
    if pie {
        draw_pie(pm, tf, it, x, top, w, bottom - top, fs);
    } else if it.chart_type == "hbar" {
        draw_hbar(pm, tf, it, x, top, w, bottom - top, fs);
    } else {
        draw_xy(pm, tf, it, x, top, w, bottom - top, fs);
    }
}

fn draw_pie(pm: &mut PixmapMut, tf: Transform, it: &Chart, x: f32, y: f32, w: f32, h: f32, fs: f32) {
    let vals: Vec<f64> = it.series.first().map(|s| s.values.iter().map(|v| v.max(0.0)).collect()).unwrap_or_default();
    let sum: f64 = vals.iter().sum();
    let total = if sum > 0.0 { sum } else { 1.0 };
    let r = (w.min(h) / 2.0 - 10.0).max(10.0);
    let (cx, cy) = (x + w / 2.0, y + h / 2.0);
    let pi = std::f32::consts::PI;
    let mut a = -pi / 2.0;
    let donut = it.chart_type == "donut";
    for (i, v) in vals.iter().enumerate() {
        let da = (*v / total) as f32 * pi * 2.0;
        if da > 0.0 {
            let mut pb = PathBuilder::new();
            pb.move_to(cx, cy);
            arc(&mut pb, cx, cy, r, r, a, a + da, false);
            pb.close();
            if let Some(p) = pb.finish() {
                pm.fill_path(&p, &paint(slice_color(it, i)), FillRule::Winding, tf, None);
                pm.stroke_path(&p, &paint(Color::WHITE), &line_style(2.0), tf, None);
            }
        }
        if *v / total > 0.04 {
            let mid = a + da / 2.0;
            let lr = if donut { r * 0.78 } else { r * 0.62 };
            text::draw_line(pm, tf, &format!("{}%", (*v / total * 100.0).round()), cx + mid.cos() * lr, cy + mid.sin() * lr, fs * 0.9, Color::WHITE, Align::Center, true, None);
        }
        a += da;
    }
    if donut {
        let mut pb = PathBuilder::new();
        if let Some(rc) = tiny_skia::Rect::from_xywh(cx - r * 0.55, cy - r * 0.55, r * 1.1, r * 1.1) {
            pb.push_oval(rc);
        }
        if let Some(p) = pb.finish() {
            pm.fill_path(&p, &paint(Color::WHITE), FillRule::Winding, tf, None);
        }
        text::draw_line(pm, tf, &fmt_num(sum), cx, cy, fs * 1.4, hex("#212529"), Align::Center, true, None);
    }
}

fn axis_range(series: &[Series]) -> (f64, f64) {
    let (mut mx, mut mn) = (0f64, 0f64);
    for s in series {
        for v in &s.values {
            mx = mx.max(*v);
            mn = mn.min(*v);
        }
    }
    let nm = nice_max(mx.max(-mn));
    (if mx > 0.0 { nm } else { 0.0 }, if mn < 0.0 { -nice_max(-mn) } else { 0.0 })
}

fn draw_xy(pm: &mut PixmapMut, tf: Transform, it: &Chart, x: f32, y: f32, w: f32, h: f32, fs: f32) {
    let (max, min) = axis_range(&it.series);
    let ylw = text::measure_line(&fmt_num(max), fs * 0.8, false).max(text::measure_line(&fmt_num(min), fs * 0.8, false)) + 14.0;
    let (px, pw, py, ph) = (x + ylw + 8.0, w - ylw - 26.0, y + 6.0, h - fs * 2.0 - 6.0);
    if pw < 20.0 || ph < 20.0 {
        return;
    }
    let range = if max - min != 0.0 { max - min } else { 1.0 };
    let yv = |v: f64| py + ph - ((v - min) / range) as f32 * ph;
    for i in 0..=5 {
        let v = min + range * i as f64 / 5.0;
        let yy = yv(v);
        hline(pm, tf, px, yy, px + pw, yy, hex(if i == 0 || v == 0.0 { "#adb5bd" } else { "#f1f3f5" }));
        text::draw_line(pm, tf, &fmt_num(v), px - 8.0, yy, fs * 0.8, hex("#868e96"), Align::Right, false, None);
    }
    let n = it.labels.len().max(1);
    let slot = pw / n as f32;
    for (i, l) in it.labels.iter().enumerate() {
        text::draw_line(pm, tf, l, px + slot * i as f32 + slot / 2.0, py + ph + fs, fs * 0.8, hex("#495057"), Align::Center, false, Some(slot - 4.0));
    }
    if it.chart_type == "line" || it.chart_type == "area" {
        for si in 0..it.series.len() {
            let c = series_color(it, si);
            let pts: Vec<(f32, f32)> = it.series[si].values.iter().take(n).enumerate().map(|(i, v)| (px + slot * i as f32 + slot / 2.0, yv(*v))).collect();
            if pts.is_empty() {
                continue;
            }
            if it.chart_type == "area" {
                let base = yv(min.max(0.0));
                let mut pb = PathBuilder::new();
                pb.move_to(pts[0].0, base);
                for p in &pts {
                    pb.line_to(p.0, p.1);
                }
                pb.line_to(pts[pts.len() - 1].0, base);
                pb.close();
                if let Some(p) = pb.finish() {
                    let mut fc = c;
                    fc.set_alpha(0x33 as f32 / 255.0);
                    pm.fill_path(&p, &paint(fc), FillRule::Winding, tf, None);
                }
            }
            let mut pb = PathBuilder::new();
            pb.move_to(pts[0].0, pts[0].1);
            for p in &pts[1..] {
                pb.line_to(p.0, p.1);
            }
            if pts.len() == 1 {
                pb.line_to(pts[0].0 + 0.01, pts[0].1);
            }
            if let Some(p) = pb.finish() {
                pm.stroke_path(&p, &paint(c), &line_style((fs / 6.0).max(2.0)), tf, None);
            }
            let r = (fs / 4.0).max(3.0);
            for p in &pts {
                let mut pb = PathBuilder::new();
                if let Some(rc) = tiny_skia::Rect::from_xywh(p.0 - r, p.1 - r, r * 2.0, r * 2.0) {
                    pb.push_oval(rc);
                }
                if let Some(d) = pb.finish() {
                    pm.fill_path(&d, &paint(Color::WHITE), FillRule::Winding, tf, None);
                    pm.stroke_path(&d, &paint(c), &line_style(2.0), tf, None);
                }
            }
        }
    } else {
        let sc = it.series.len().max(1) as f32;
        let gw = slot * 0.75;
        let bw = gw / sc;
        for si in 0..it.series.len() {
            let c = series_color(it, si);
            for (i, v) in it.series[si].values.iter().take(n).enumerate() {
                let bx = px + slot * i as f32 + (slot - gw) / 2.0 + bw * si as f32;
                let (y0, y1) = (yv(0.0), yv(*v));
                let top_r = if *v >= 0.0 { [3.0, 3.0, 0.0, 0.0] } else { [0.0, 0.0, 3.0, 3.0] };
                bar(pm, tf, bx + 1.0, y0.min(y1), (bw - 2.0).max(1.0), (y1 - y0).abs().max(1.0), top_r, c);
            }
        }
    }
}

fn bar(pm: &mut PixmapMut, tf: Transform, x: f32, y: f32, w: f32, h: f32, r: [f32; 4], c: Color) {
    let m = (w / 2.0).min(h / 2.0);
    let r = r.map(|v: f32| v.min(m));
    let mut pb = PathBuilder::new();
    pb.move_to(x + r[0], y);
    pb.line_to(x + w - r[1], y);
    pb.quad_to(x + w, y, x + w, y + r[1]);
    pb.line_to(x + w, y + h - r[2]);
    pb.quad_to(x + w, y + h, x + w - r[2], y + h);
    pb.line_to(x + r[3], y + h);
    pb.quad_to(x, y + h, x, y + h - r[3]);
    pb.line_to(x, y + r[0]);
    pb.quad_to(x, y, x + r[0], y);
    pb.close();
    if let Some(p) = pb.finish() {
        pm.fill_path(&p, &paint(c), FillRule::Winding, tf, None);
    }
}

fn draw_hbar(pm: &mut PixmapMut, tf: Transform, it: &Chart, x: f32, y: f32, w: f32, h: f32, fs: f32) {
    let (max, min) = axis_range(&it.series);
    let widest = it.labels.iter().map(|l| text::measure_line(l, fs * 0.8, false)).fold(30.0f32, f32::max);
    let lab_w = (w * 0.35).min(widest + 12.0);
    let (px, pw, py, ph) = (x + lab_w + 10.0, w - lab_w - 30.0, y + 4.0, h - fs * 1.8);
    if pw < 20.0 || ph < 20.0 {
        return;
    }
    let range = if max - min != 0.0 { max - min } else { 1.0 };
    let xv = |v: f64| px + ((v - min) / range) as f32 * pw;
    for i in 0..=5 {
        let v = min + range * i as f64 / 5.0;
        let xx = xv(v);
        hline(pm, tf, xx, py, xx, py + ph, hex(if i == 0 { "#adb5bd" } else { "#f1f3f5" }));
        text::draw_line(pm, tf, &fmt_num(v), xx, py + ph + fs * 0.9, fs * 0.75, hex("#868e96"), Align::Center, false, None);
    }
    let n = it.labels.len().max(1);
    let slot = ph / n as f32;
    let sc = it.series.len().max(1) as f32;
    let gh = slot * 0.7;
    let bh = gh / sc;
    for (i, l) in it.labels.iter().enumerate() {
        text::draw_line(pm, tf, l, px - 8.0, py + slot * i as f32 + slot / 2.0, fs * 0.8, hex("#495057"), Align::Right, false, Some(lab_w));
    }
    for si in 0..it.series.len() {
        let c = series_color(it, si);
        for (i, v) in it.series[si].values.iter().take(n).enumerate() {
            let by = py + slot * i as f32 + (slot - gh) / 2.0 + bh * si as f32;
            let (x0, x1) = (xv(0.0), xv(*v));
            bar(pm, tf, x0.min(x1), by + 1.0, (x1 - x0).abs().max(1.0), (bh - 2.0).max(1.0), [0.0, 3.0, 3.0, 0.0], c);
        }
    }
}

/// A ready-made chart: (key, name, type, title, labels, series).
pub struct Preset {
    pub key: &'static str,
    pub name: String,
    pub chart_type: &'static str,
    pub title: String,
    pub labels: Vec<String>,
    pub series: Vec<Series>,
}

pub fn presets(ar: bool) -> Vec<Preset> {
    let l = |a: &str, e: &str| if ar { a.to_string() } else { e.to_string() };
    let v = |xs: &[&str]| xs.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    let months = if ar { v(&["يناير", "فبراير", "مارس", "أبريل", "مايو", "يونيو"]) } else { v(&["Jan", "Feb", "Mar", "Apr", "May", "Jun"]) };
    let q = if ar { v(&["الربع 1", "الربع 2", "الربع 3", "الربع 4"]) } else { v(&["Q1", "Q2", "Q3", "Q4"]) };
    let s = |name: String, vals: &[f64]| Series { name, values: vals.to_vec(), color: None };
    vec![
        Preset { key: "sales", name: l("المبيعات الشهرية", "Monthly sales"), chart_type: "bar", title: l("المبيعات الشهرية", "Monthly sales"), labels: months.clone(), series: vec![s(l("المبيعات", "Sales"), &[120.0, 150.0, 135.0, 180.0, 210.0, 240.0])] },
        Preset {
            key: "budget",
            name: l("الموازنة مقابل الفعلي", "Budget vs actual"),
            chart_type: "bar",
            title: l("الموازنة مقابل الفعلي", "Budget vs actual"),
            labels: q,
            series: vec![s(l("الموازنة", "Budget"), &[500.0, 520.0, 560.0, 600.0]), s(l("الفعلي", "Actual"), &[480.0, 545.0, 530.0, 640.0])],
        },
        Preset {
            key: "trend",
            name: l("اتجاه النمو", "Growth trend"),
            chart_type: "line",
            title: l("نمو العملاء", "Customer growth"),
            labels: months.clone(),
            series: vec![s("2025".into(), &[40.0, 55.0, 62.0, 70.0, 85.0, 96.0]), s("2026".into(), &[60.0, 72.0, 88.0, 95.0, 110.0, 130.0])],
        },
        Preset {
            key: "share",
            name: l("الحصة السوقية", "Market share"),
            chart_type: "pie",
            title: l("الحصة السوقية", "Market share"),
            labels: if ar { v(&["نحن", "المنافس أ", "المنافس ب", "آخرون"]) } else { v(&["Us", "Competitor A", "Competitor B", "Others"]) },
            series: vec![s(String::new(), &[42.0, 25.0, 18.0, 15.0])],
        },
        Preset {
            key: "expenses",
            name: l("توزيع المصاريف", "Expense breakdown"),
            chart_type: "donut",
            title: l("توزيع المصاريف", "Expenses"),
            labels: if ar { v(&["رواتب", "إيجار", "تسويق", "تشغيل", "أخرى"]) } else { v(&["Salaries", "Rent", "Marketing", "Operations", "Other"]) },
            series: vec![s(String::new(), &[45.0, 20.0, 15.0, 12.0, 8.0])],
        },
        Preset {
            key: "progress",
            name: l("تقدم المهام", "Task progress"),
            chart_type: "hbar",
            title: l("نسبة إنجاز المشاريع %", "Project completion %"),
            labels: if ar { v(&["التحليل", "التصميم", "التطوير", "الاختبار", "الإطلاق"]) } else { v(&["Analysis", "Design", "Development", "Testing", "Launch"]) },
            series: vec![s("%".into(), &[100.0, 85.0, 60.0, 30.0, 5.0])],
        },
        Preset { key: "traffic", name: l("الزيارات", "Website traffic"), chart_type: "area", title: l("زيارات الموقع", "Website visits"), labels: months, series: vec![s(l("الزيارات", "Visits"), &[3200.0, 4100.0, 3900.0, 5200.0, 6100.0, 7300.0])] },
        Preset {
            key: "kpi",
            name: l("مؤشرات الأداء", "KPI scorecard"),
            chart_type: "bar",
            title: l("المستهدف مقابل المتحقق", "Target vs achieved"),
            labels: if ar { v(&["المبيعات", "العملاء", "الرضا", "الاحتفاظ"]) } else { v(&["Sales", "Clients", "Satisfaction", "Retention"]) },
            series: vec![s(l("المستهدف", "Target"), &[100.0, 100.0, 100.0, 100.0]), s(l("المتحقق", "Achieved"), &[92.0, 108.0, 87.0, 95.0])],
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn numbers() {
        assert_eq!(nice_max(240.0), 250.0);
        assert_eq!(nice_max(7300.0), 10000.0);
        assert_eq!(fmt_num(12500.0), "12.5K");
        assert_eq!(fmt_num(2.5), "2.5");
        assert_eq!(fmt_num(100.0), "100");
        assert_eq!(fmt_num(2_000_000.0), "2M");
    }
}

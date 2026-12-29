//! The 15 ready-made templates (mirrored for Arabic), as in the original.

use super::chart::{Preset, presets};
use super::geom::{move_item, union_bb};
use super::model::*;
use super::render::{STICKY_COLORS, table_cell_rect};

pub struct Tpl {
    pub key: &'static str,
    pub cat: &'static str,
    pub name_en: &'static str,
    pub name_ar: &'static str,
}

pub const LIST: [Tpl; 15] = [
    Tpl { key: "brainstorm", cat: "ideas", name_en: "Brainstorm", name_ar: "العصف الذهني" },
    Tpl { key: "kanban", cat: "project", name_en: "Kanban board", name_ar: "لوحة كانبان" },
    Tpl { key: "swot", cat: "strategy", name_en: "SWOT analysis", name_ar: "تحليل SWOT" },
    Tpl { key: "retro", cat: "project", name_en: "Retrospective", name_ar: "اجتماع مراجعة (Retro)" },
    Tpl { key: "timeline", cat: "project", name_en: "Project timeline", name_ar: "خط زمني للمشروع" },
    Tpl { key: "mindmap", cat: "ideas", name_en: "Mind map", name_ar: "خريطة ذهنية" },
    Tpl { key: "flowchart", cat: "process", name_en: "Flowchart", name_ar: "مخطط انسيابي" },
    Tpl { key: "weekly", cat: "planning", name_en: "Weekly planner", name_ar: "مخطط أسبوعي" },
    Tpl { key: "proscons", cat: "strategy", name_en: "Pros & cons", name_ar: "الإيجابيات والسلبيات" },
    Tpl { key: "bmc", cat: "strategy", name_en: "Business model canvas", name_ar: "نموذج العمل التجاري" },
    Tpl { key: "eisenhower", cat: "planning", name_en: "Priority matrix", name_ar: "مصفوفة الأولويات" },
    Tpl { key: "meeting", cat: "planning", name_en: "Meeting notes", name_ar: "محضر اجتماع" },
    Tpl { key: "journey", cat: "strategy", name_en: "Customer journey", name_ar: "رحلة العميل" },
    Tpl { key: "dashboard", cat: "data", name_en: "Charts dashboard", name_ar: "لوحة مؤشرات بالمخططات" },
    Tpl { key: "fishbone", cat: "process", name_en: "Fishbone (cause & effect)", name_ar: "عظم السمكة (الأسباب)" },
];

struct B {
    ar: bool,
    items: Vec<Item>,
}

impl B {
    fn l<'a>(&self, ar: &'a str, en: &'a str) -> String {
        if self.ar { ar.into() } else { en.into() }
    }
    fn rtl_x(&self, x: f32, total: f32, w: f32) -> f32 {
        if self.ar { total - x - w } else { x }
    }
    fn push(&mut self, k: Kind) {
        self.items.push(Item::new(k));
    }
    fn frame(&mut self, x: f32, y: f32, w: f32, h: f32, title: String, fill: Option<String>, stroke: Option<String>) {
        self.push(Kind::Frame(Frame {
            x,
            y,
            w,
            h,
            title,
            fill: fill.unwrap_or_else(|| "rgba(79,107,237,.06)".into()),
            stroke: stroke.unwrap_or_else(|| "rgba(79,107,237,.35)".into()),
            font_size: 22.0,
            title_color: None,
        }));
    }
    fn sticky(&mut self, x: f32, y: f32, text: String, color: &str, s: f32) {
        self.push(Kind::Sticky(Sticky { x, y, w: s, h: s, color: color.into(), text, font_size: 20.0, author: None }));
    }
    #[allow(clippy::too_many_arguments)]
    fn shape(&mut self, shape: &str, x: f32, y: f32, w: f32, h: f32, text: String, fill: &str, stroke: &str, sw: f32, fs: f32, tc: &str, bold: bool) {
        self.push(Kind::Shape(Shape {
            shape: shape.into(),
            x,
            y,
            w,
            h,
            fill: fill.into(),
            stroke: stroke.into(),
            sw,
            text,
            font_size: fs,
            text_color: tc.into(),
            bold,
            dash: false,
        }));
    }
    fn sh(&mut self, shape: &str, x: f32, y: f32, w: f32, h: f32, text: String, fill: &str, stroke: &str) {
        self.shape(shape, x, y, w, h, text, fill, stroke, 2.5, 20.0, "#1f1f1f", false);
    }
    fn line(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, c: &str, sw: f32, arrow: bool, dash: bool) {
        self.push(Kind::Line(Line { x1, y1, x2, y2, stroke: c.into(), sw, arrow_end: arrow, arrow_start: false, dash, from: None, to: None }));
    }
    fn arrow(&mut self, x1: f32, y1: f32, x2: f32, y2: f32) {
        self.line(x1, y1, x2, y2, "#495057", 3.0, true, false);
    }
    fn text(&mut self, x: f32, y: f32, w: f32, s: String, size: f32, bold: bool, color: &str, center: bool) {
        let h = super::text::measure_height(&s, w, size, bold);
        self.push(Kind::Text(Text { x, y, w, h, text: s, font_size: size, color: color.into(), bold, align: center.then(|| "center".into()), bg: None }));
    }
    fn title(&mut self, x: f32, y: f32, w: f32, s: String, size: f32) {
        self.text(x, y, w, s, size, true, "#1f1f1f", true);
    }
    fn table(&mut self, x: f32, y: f32, w: f32, h: f32, cells: Vec<Vec<String>>, hc: &str) -> usize {
        let (rows, cols) = (cells.len(), cells.first().map(|r| r.len()).unwrap_or(1));
        self.push(Kind::Table(Table { x, y, w, h, rows, cols, cells, header: true, header_color: hc.into(), font_size: 16.0, rtl: Some(self.ar) }));
        self.items.len() - 1
    }
    fn chart(&mut self, x: f32, y: f32, w: f32, h: f32, p: &Preset) {
        self.push(Kind::Chart(Chart { x, y, w, h, chart_type: p.chart_type.into(), title: p.title.clone(), labels: p.labels.clone(), series: p.series.clone(), colors: None }));
    }
    fn stamp(&mut self, x: f32, y: f32, s: f32, e: &str) {
        self.push(Kind::Stamp(Stamp { x, y, w: s, h: s, emoji: e.into() }));
    }
}

fn a(c: &str, alpha: &str) -> String {
    format!("{c}{alpha}")
}
fn strs(xs: &[&str]) -> Vec<String> {
    xs.iter().map(|s| s.to_string()).collect()
}

fn build(key: &str, ar: bool) -> Vec<Item> {
    let mut b = B { ar, items: Vec::new() };
    let pi = std::f32::consts::PI;
    match key {
        "brainstorm" => {
            let t = b.l("العصف الذهني", "Brainstorm");
            b.frame(0.0, 0.0, 1200.0, 760.0, t, None, None);
            let t = b.l("ما هي الفكرة الرئيسية؟", "What is the main topic?");
            b.shape("ellipse", 450.0, 300.0, 300.0, 160.0, t, "#4f6bed", "#4f6bed", 2.5, 24.0, "#fff", true);
            let pos = [(80.0, 80.0), (480.0, 80.0), (880.0, 80.0), (80.0, 500.0), (480.0, 520.0), (880.0, 500.0), (80.0, 290.0), (880.0, 290.0)];
            for (i, p) in pos.iter().enumerate() {
                if i == 4 {
                    continue;
                }
                let t = if ar { format!("فكرة {}", i + 1) } else { format!("Idea {}", i + 1) };
                b.sticky(p.0 + 30.0, p.1, t, STICKY_COLORS[i % 6], 170.0);
            }
        }
        "kanban" => {
            let cols = if ar { ["للتنفيذ", "قيد العمل", "مراجعة", "مُنجز"] } else { ["To do", "In progress", "Review", "Done"] };
            let colors = [("rgba(134,142,150,.08)", "rgba(134,142,150,.45)"), ("rgba(245,159,0,.08)", "rgba(245,159,0,.5)"), ("rgba(121,80,242,.08)", "rgba(121,80,242,.45)"), ("rgba(47,158,68,.08)", "rgba(47,158,68,.5)")];
            let st = [STICKY_COLORS[7], STICKY_COLORS[1], STICKY_COLORS[5], STICKY_COLORS[3]];
            let w = 4.0 * 340.0 - 20.0;
            for (i, c) in cols.iter().enumerate() {
                let x = b.rtl_x(i as f32 * 340.0, w, 320.0);
                b.frame(x, 0.0, 320.0, 820.0, c.to_string(), Some(colors[i].0.into()), Some(colors[i].1.into()));
                for k in 0..(if i == 3 { 1 } else { 2 }) {
                    let t = format!("{} {}", b.l("مهمة", "Task"), i * 2 + k + 1);
                    b.sticky(x + 50.0, 70.0 + k as f32 * 240.0, t, st[i], 220.0);
                }
            }
        }
        "swot" => {
            let q = if ar {
                [("نقاط القوة", "#2f9e44"), ("نقاط الضعف", "#e03131"), ("الفرص", "#1971c2"), ("التهديدات", "#f08c00")]
            } else {
                [("Strengths", "#2f9e44"), ("Weaknesses", "#e03131"), ("Opportunities", "#1971c2"), ("Threats", "#f08c00")]
            };
            let t = b.l("تحليل SWOT", "SWOT Analysis");
            b.title(0.0, -80.0, 1220.0, t, 40.0);
            for (i, (title, c)) in q.iter().enumerate() {
                let x = b.rtl_x((i % 2) as f32 * 620.0, 1220.0, 600.0);
                let y = (i / 2) as f32 * 470.0;
                b.frame(x, y, 600.0, 450.0, title.to_string(), Some(a(c, "14")), Some(a(c, "88")));
                let t = b.l("اكتب هنا...", "Write here...");
                b.sticky(x + 40.0, y + 70.0, t, STICKY_COLORS[[3, 2, 4, 1][i]], 170.0);
            }
        }
        "retro" => {
            let cols = if ar {
                [("ما الذي نجح؟", "#2f9e44", 3), ("ما الذي يحتاج تحسين؟", "#e03131", 2), ("إجراءات قادمة", "#1971c2", 4)]
            } else {
                [("What went well?", "#2f9e44", 3), ("What to improve?", "#e03131", 2), ("Action items", "#1971c2", 4)]
            };
            let w = 3.0 * 420.0 - 20.0;
            for (i, (t, c, si)) in cols.iter().enumerate() {
                let x = b.rtl_x(i as f32 * 420.0, w, 400.0);
                b.frame(x, 0.0, 400.0, 700.0, t.to_string(), Some(a(c, "12")), Some(a(c, "80")));
                b.sticky(x + 30.0, 70.0, String::new(), STICKY_COLORS[*si], 160.0);
                b.sticky(x + 210.0, 70.0, String::new(), STICKY_COLORS[*si], 160.0);
            }
            let x = b.rtl_x(320.0, w, 60.0);
            b.stamp(x, 620.0, 60.0, "👍");
        }
        "timeline" => {
            let steps = if ar { ["البدء", "التحليل", "التصميم", "التطوير", "الاختبار", "الإطلاق"] } else { ["Kick-off", "Analysis", "Design", "Build", "Testing", "Launch"] };
            let cols = ["#4f6bed", "#15aabf", "#7950f2", "#f59f00", "#e64980", "#2f9e44"];
            let t = b.l("الخط الزمني للمشروع", "Project timeline");
            b.title(0.0, 0.0, 1500.0, t, 40.0);
            b.line(if ar { 1500.0 } else { 0.0 }, 300.0, if ar { 0.0 } else { 1500.0 }, 300.0, "#868e96", 6.0, true, false);
            for (i, s) in steps.iter().enumerate() {
                let cx = if ar { 1500.0 - (125.0 + i as f32 * 250.0) } else { 125.0 + i as f32 * 250.0 };
                b.shape("ellipse", cx - 22.0, 278.0, 44.0, 44.0, String::new(), cols[i], "#ffffff", 4.0, 20.0, "#1f1f1f", false);
                let up = i % 2 == 0;
                let t = format!("{s}\n{}{}", b.l("الأسبوع ", "Week "), i * 2 + 1);
                b.sh("roundrect", cx - 105.0, if up { 120.0 } else { 380.0 }, 210.0, 110.0, t, &a(cols[i], "22"), cols[i]);
                b.line(cx, if up { 230.0 } else { 380.0 }, cx, if up { 276.0 } else { 324.0 }, cols[i], 2.0, false, true);
            }
        }
        "mindmap" => {
            let (cx, cy) = (700.0f32, 420.0f32);
            let br = if ar { ["الأهداف", "الموارد", "المخاطر", "الفريق", "الميزانية", "الجدول"] } else { ["Goals", "Resources", "Risks", "Team", "Budget", "Schedule"] };
            let cols = ["#4f6bed", "#12b886", "#e03131", "#7950f2", "#f59f00", "#15aabf"];
            for (i, name) in br.iter().enumerate() {
                let an = -pi / 2.0 + i as f32 * pi / 3.0;
                let (bx, by) = (cx + an.cos() * 420.0, cy + an.sin() * 300.0);
                b.line(cx + an.cos() * 150.0, cy + an.sin() * 75.0, bx - an.cos() * 100.0, by - an.sin() * 40.0, cols[i], 4.0, false, false);
                b.shape("roundrect", bx - 110.0, by - 40.0, 220.0, 80.0, name.to_string(), &a(cols[i], "22"), cols[i], 2.5, 22.0, "#1f1f1f", true);
                for k in [-1.0f32, 1.0] {
                    let sa = an + k * 0.35;
                    let (sx, sy) = (cx + sa.cos() * 650.0, cy + sa.sin() * 430.0);
                    b.line(bx + an.cos() * 110.0, by + an.sin() * 40.0, sx - sa.cos() * 60.0, sy - sa.sin() * 15.0, cols[i], 2.0, false, false);
                    let t = b.l("فرع", "Sub-topic");
                    b.text(sx - 80.0, sy - 18.0, 160.0, t, 18.0, false, cols[i], true);
                }
            }
            let t = b.l("الموضوع الرئيسي", "Central idea");
            b.shape("ellipse", cx - 150.0, cy - 75.0, 300.0, 150.0, t, "#212529", "#212529", 2.5, 26.0, "#fff", true);
        }
        "flowchart" => {
            let x = 400.0f32;
            let side = if ar { -1.0 } else { 1.0 };
            let o = if ar { 60.0 } else { 0.0 };
            let t = b.l("بداية", "Start");
            b.shape("ellipse", x - 120.0, 0.0, 240.0, 90.0, t, "#d3f9d8", "#2f9e44", 2.5, 20.0, "#1f1f1f", true);
            b.arrow(x, 90.0, x, 150.0);
            let t = b.l("استلام الطلب", "Receive request");
            b.sh("rect", x - 140.0, 150.0, 280.0, 100.0, t, "#d0ebff", "#1971c2");
            b.arrow(x, 250.0, x, 310.0);
            let t = b.l("هل الطلب مكتمل؟", "Is it complete?");
            b.sh("diamond", x - 150.0, 310.0, 300.0, 170.0, t, "#fff3bf", "#f08c00");
            b.arrow(x, 480.0, x, 540.0);
            let t = b.l("نعم", "Yes");
            b.text(x + 10.0 * side - o, 485.0, 60.0, t, 18.0, true, "#2f9e44", false);
            let t = b.l("معالجة الطلب", "Process request");
            b.sh("rect", x - 140.0, 540.0, 280.0, 100.0, t, "#d0ebff", "#1971c2");
            b.arrow(x, 640.0, x, 700.0);
            let t = b.l("نهاية", "End");
            b.shape("ellipse", x - 120.0, 700.0, 240.0, 90.0, t, "#ffe3e3", "#e03131", 2.5, 20.0, "#1f1f1f", true);
            b.arrow(x + 150.0 * side, 395.0, x + 330.0 * side, 395.0);
            let t = b.l("لا", "No");
            b.text(x + 170.0 * side - o, 355.0, 60.0, t, 18.0, true, "#e03131", false);
            let t = b.l("طلب استكمال البيانات", "Request missing info");
            b.sh("parallelogram", x + 330.0 * side - if ar { 280.0 } else { 0.0 }, 345.0, 280.0, 100.0, t, "#e5dbff", "#7048e8");
            b.arrow(x + 470.0 * side, 345.0, x + 470.0 * side, 200.0);
            b.arrow(x + 470.0 * side, 200.0, x + 140.0 * side, 200.0);
        }
        "weekly" => {
            let days = if ar { ["السبت", "الأحد", "الاثنين", "الثلاثاء", "الأربعاء", "الخميس", "الجمعة"] } else { ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"] };
            let w = 7.0 * 250.0 - 20.0;
            let t = b.l("خطة الأسبوع", "Weekly plan");
            b.title(0.0, -90.0, w, t, 40.0);
            for (i, d) in days.iter().enumerate() {
                let x = b.rtl_x(i as f32 * 250.0, w, 230.0);
                let we = i >= 5;
                b.frame(
                    x,
                    0.0,
                    230.0,
                    600.0,
                    d.to_string(),
                    Some(if we { "rgba(245,159,0,.07)" } else { "rgba(79,107,237,.05)" }.into()),
                    Some(if we { "rgba(245,159,0,.4)" } else { "rgba(79,107,237,.3)" }.into()),
                );
                b.sticky(x + 25.0, 70.0, String::new(), STICKY_COLORS[i % 7], 180.0);
            }
        }
        "proscons" => {
            let t = b.l("القرار: ...", "Decision: ...");
            b.title(0.0, -90.0, 1100.0, t, 36.0);
            let (x1, x2) = (b.rtl_x(0.0, 1100.0, 530.0), b.rtl_x(570.0, 1100.0, 530.0));
            let (t1, t2) = (b.l("👍 الإيجابيات", "👍 Pros"), b.l("👎 السلبيات", "👎 Cons"));
            b.frame(x1, 0.0, 530.0, 620.0, t1, Some("rgba(47,158,68,.07)".into()), Some("rgba(47,158,68,.5)".into()));
            b.frame(x2, 0.0, 530.0, 620.0, t2, Some("rgba(224,49,49,.07)".into()), Some("rgba(224,49,49,.5)".into()));
            let (s1, s2) = (b.rtl_x(40.0, 1100.0, 170.0), b.rtl_x(610.0, 1100.0, 170.0));
            b.sticky(s1, 70.0, String::new(), STICKY_COLORS[3], 170.0);
            b.sticky(s2, 70.0, String::new(), STICKY_COLORS[2], 170.0);
        }
        "bmc" => {
            let t = if ar {
                ["الشركاء الرئيسيون", "الأنشطة الرئيسية", "الموارد الرئيسية", "القيمة المقدمة", "العلاقة مع العملاء", "القنوات", "شرائح العملاء", "هيكل التكاليف", "مصادر الإيرادات"]
            } else {
                ["Key partners", "Key activities", "Key resources", "Value propositions", "Customer relationships", "Channels", "Customer segments", "Cost structure", "Revenue streams"]
            };
            let (w, cw) = (1500.0f32, 300.0f32);
            let cells: [(f32, f32, f32, f32, usize, &str); 9] = [
                (0.0, 0.0, cw, 700.0, 0, "#4f6bed"),
                (cw, 0.0, cw, 350.0, 1, "#4f6bed"),
                (cw, 350.0, cw, 350.0, 2, "#4f6bed"),
                (2.0 * cw, 0.0, cw, 700.0, 3, "#e03131"),
                (3.0 * cw, 0.0, cw, 350.0, 4, "#2f9e44"),
                (3.0 * cw, 350.0, cw, 350.0, 5, "#2f9e44"),
                (4.0 * cw, 0.0, cw, 700.0, 6, "#2f9e44"),
                (0.0, 700.0, w / 2.0, 260.0, 7, "#f08c00"),
                (w / 2.0, 700.0, w / 2.0, 260.0, 8, "#f08c00"),
            ];
            for (x, y, cw2, h, i, c) in cells {
                let rx = b.rtl_x(x, w, cw2);
                b.frame(rx, y, cw2, h, t[i].into(), Some(a(c, "10")), Some(a(c, "70")));
            }
        }
        "eisenhower" => {
            let q = if ar {
                [("عاجل ومهم: نفّذ الآن", "#e03131"), ("مهم غير عاجل: خطّط له", "#1971c2"), ("عاجل غير مهم: فوّض", "#f08c00"), ("غير عاجل وغير مهم: احذف", "#868e96")]
            } else {
                [("Urgent & important: Do", "#e03131"), ("Important, not urgent: Plan", "#1971c2"), ("Urgent, not important: Delegate", "#f08c00"), ("Neither: Eliminate", "#868e96")]
            };
            for (i, (title, c)) in q.iter().enumerate() {
                let x = b.rtl_x((i % 2) as f32 * 560.0, 1100.0, 540.0);
                b.frame(x, (i / 2) as f32 * 460.0, 540.0, 440.0, title.to_string(), Some(a(c, "12")), Some(a(c, "88")));
            }
        }
        "meeting" => {
            let t = b.l("اجتماع: ...      التاريخ: ...", "Meeting: ...      Date: ...");
            b.text(0.0, 0.0, 1200.0, t, 34.0, true, "#1f1f1f", false);
            let x = b.rtl_x(0.0, 1200.0, 580.0);
            let t = b.l("جدول الأعمال", "Agenda");
            b.frame(x, 80.0, 580.0, 380.0, t, None, None);
            let x = b.rtl_x(20.0, 1200.0, 540.0);
            b.text(x, 140.0, 540.0, "1. \n2. \n3. ".into(), 22.0, false, "#1f1f1f", false);
            let x = b.rtl_x(620.0, 1200.0, 580.0);
            let t = b.l("الملاحظات", "Notes");
            b.frame(x, 80.0, 580.0, 380.0, t, Some("rgba(245,159,0,.07)".into()), Some("rgba(245,159,0,.45)".into()));
            let head = if ar { strs(&["الإجراء", "المسؤول", "الموعد", "الحالة"]) } else { strs(&["Action", "Owner", "Due", "Status"]) };
            let mut cells = vec![head];
            for _ in 0..3 {
                cells.push(vec![String::new(); 4]);
            }
            b.table(0.0, 500.0, 1200.0, 260.0, cells, "#4f6bed");
        }
        "journey" => {
            let h = if ar { strs(&["المرحلة", "الوعي", "الاهتمام", "الشراء", "الاستخدام", "الولاء"]) } else { strs(&["Stage", "Awareness", "Consideration", "Purchase", "Use", "Loyalty"]) };
            let rows = if ar { ["أفعال العميل", "نقاط التواصل", "المشاعر", "الفرص"] } else { ["Customer actions", "Touchpoints", "Feelings", "Opportunities"] };
            let mut cells = vec![h];
            for r in rows {
                let mut row = vec![r.to_string()];
                row.extend(std::iter::repeat_n(String::new(), 5));
                cells.push(row);
            }
            let t = b.l("خريطة رحلة العميل", "Customer journey map");
            b.title(0.0, -80.0, 1500.0, t, 38.0);
            let ti = b.table(0.0, 0.0, 1500.0, 600.0, cells, "#7950f2");
            let Kind::Table(tb) = b.items[ti].kind.clone() else { unreachable!() };
            for (i, e) in ["🙂", "🤔", "😀", "😐", "😍"].iter().enumerate() {
                let c = table_cell_rect(&tb, 3, i + 1);
                b.stamp(c.x + c.w / 2.0 - 30.0, c.y + c.h / 2.0 - 30.0, 60.0, e);
            }
        }
        "dashboard" => {
            let p = presets(ar);
            let t = b.l("لوحة المؤشرات", "KPI dashboard");
            b.title(0.0, -80.0, 1500.0, t, 38.0);
            b.chart(0.0, 0.0, 740.0, 440.0, &p[1]);
            b.chart(760.0, 0.0, 740.0, 440.0, &p[2]);
            b.chart(0.0, 460.0, 490.0, 420.0, &p[3]);
            b.chart(505.0, 460.0, 490.0, 420.0, &p[4]);
            b.chart(1010.0, 460.0, 490.0, 420.0, &p[5]);
        }
        "fishbone" => {
            let (x0, x1, dir) = if ar { (1400.0f32, 300.0f32, -1.0f32) } else { (0.0, 1100.0, 1.0) };
            b.line(x0, 400.0, x1, 400.0, "#212529", 6.0, true, false);
            let t = b.l("المشكلة", "Problem");
            b.shape("roundrect", if ar { 20.0 } else { 1110.0 }, 330.0, 270.0, 140.0, t, "#ffe3e3", "#e03131", 2.5, 24.0, "#1f1f1f", true);
            let cats = if ar { ["الأفراد", "الأساليب", "المعدات", "المواد", "البيئة", "القياس"] } else { ["People", "Methods", "Machines", "Materials", "Environment", "Measurement"] };
            for (i, c) in cats.iter().enumerate() {
                let bx = x0 + dir * (200.0 + (i % 3) as f32 * 300.0);
                let up = i < 3;
                let ey = if up { 120.0 } else { 680.0 };
                b.line(bx - dir * 120.0, ey, bx + dir * 60.0, 400.0, "#495057", 3.0, false, false);
                b.shape("rect", bx - dir * 120.0 - 90.0, if up { ey - 60.0 } else { ey }, 180.0, 60.0, c.to_string(), "#d0ebff", "#1971c2", 2.5, 20.0, "#1f1f1f", true);
            }
        }
        _ => {}
    }
    b.items
}

/// The template's items, centered on (cx, cy).
pub fn instantiate(key: &str, ar: bool, cx: f32, cy: f32) -> Vec<Item> {
    let mut items = build(key, ar);
    if let Some(bb) = union_bb(&items) {
        let (dx, dy) = (cx - bb.cx(), cy - bb.cy());
        for it in &mut items {
            move_item(it, dx, dy);
        }
    }
    items
}

#[cfg(test)]
mod tests {
    #[test]
    fn every_template_builds() {
        for t in super::LIST {
            for ar in [false, true] {
                assert!(!super::build(t.key, ar).is_empty(), "{}", t.key);
            }
        }
    }
}

#[cfg(test)]
mod pictures {
    /// `INPUTFORGE_OUT=dir cargo test template_pictures -- --ignored`: every template as a PNG.
    #[test]
    #[ignore]
    fn template_pictures() {
        let out = std::path::PathBuf::from(std::env::var("INPUTFORGE_OUT").expect("INPUTFORGE_OUT"));
        let none = std::collections::HashMap::new();
        for t in super::LIST {
            for ar in [false, true] {
                let items = super::instantiate(t.key, ar, 0.0, 0.0);
                let o = crate::board::render::ExportOpts { scale: 1.0, pad: 40.0, fit: None, transparent: false };
                let start = std::time::Instant::now();
                let pm = crate::board::render::render_items(&items, &none, "#ffffff", &o).unwrap();
                println!("{} {} {:?}", t.key, if ar { "ar" } else { "en" }, start.elapsed());
                pm.save_png(out.join(format!("{}-{}.png", t.key, if ar { "ar" } else { "en" }))).unwrap();
            }
        }
    }
}

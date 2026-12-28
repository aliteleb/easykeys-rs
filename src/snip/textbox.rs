//! The box around a text on a screenshot: moving it, bigger letters by its
//! corners, shorter lines by its sides, the buttons over it, and writing.

use super::*;

/// The smallest and the biggest letters, in points of the screen's scale.
const SIZES: (f32, f32) = (9.0, 300.0);

fn within(f: Box4, x: f32, y: f32, more: f32) -> bool {
    x >= f.0 - more && x <= f.0 + f.2 + more && y >= f.1 - more && y <= f.1 + f.3 + more
}

/// The box's handles: its corners from the top left one, clockwise, then its
/// left and right side.
fn grips(f: Box4) -> [(f32, f32); 6] {
    let (l, t, r, b) = (f.0, f.1, f.0 + f.2, f.1 + f.3);
    [(l, t), (r, t), (r, b), (l, b), (l, (t + b) / 2.0), (r, (t + b) / 2.0)]
}

impl Snip {
    pub(super) fn picked(&self) -> Option<&Shape> {
        self.shapes.get(self.pick?)
    }

    /// Keeps the drawings as they are, to undo what comes next.
    pub(super) fn remember(&mut self, why: Why) {
        if why == Why::One || why != self.why {
            self.undo.push(self.shapes.clone());
            if self.undo.len() > 100 {
                self.undo.remove(0);
            }
        }
        self.why = why;
    }

    pub(super) fn undo(&mut self) {
        if let Some(before) = self.undo.pop() {
            self.shapes = before;
            // They're as they were, for the view of the picture then.
            let view = self.view();
            self.shapes.iter_mut().for_each(|s| s.see(view));
            self.shapes.retain(|s| s.tool != Tool::Text || !s.words.text.trim().is_empty());
        }
        (self.pick, self.typing, self.why) = (None, false, Why::One);
        self.annot_dirty = true;
    }

    /// Changes the text with the box, and lays it out again.
    fn change(&mut self, why: Why, f: impl FnOnce(&mut Shape)) {
        let Some(i) = self.pick else { return };
        self.remember(why);
        let sh = &mut self.shapes[i];
        f(sh);
        sh.relay();
        self.annot_dirty = true;
    }

    /// The smallest and the biggest letters, in window pixels.
    fn sizes(&self) -> (f32, f32) {
        let s = self.s * self.closer();
        (SIZES.0 * s, SIZES.1 * s)
    }

    /// Ends writing; an empty text goes.
    pub(super) fn stop_typing(&mut self) {
        if !std::mem::take(&mut self.typing) {
            return;
        }
        (self.half, self.why) = (None, Why::One);
        if let Some(i) = self.pick
            && self.shapes[i].words.text.trim().is_empty()
        {
            self.shapes.remove(i);
            self.pick = None;
            // It was never there: nothing to undo.
            if self.undo.last().is_some_and(|u| u.len() == self.shapes.len()) {
                self.undo.pop();
            }
        }
        self.annot_dirty = true;
    }

    /// Ends writing and takes the box away.
    pub(super) fn let_go(&mut self) {
        self.stop_typing();
        self.pick = None;
    }

    pub(super) fn new_text(&mut self, x: f32, y: f32) {
        self.remember(Why::One);
        // Its first letters belong to it, for undoing.
        self.why = Why::Type;
        let words = text::Words { rtl: text::keyboard_rtl(), bold: self.text_bold, back: self.text_back, ..Default::default() };
        let mut sh = Shape { tool: Tool::Text, color: COLORS[self.color], size: self.text_size, pts: vec![(x, y)], words, view: self.view() };
        sh.relay();
        sh.pts[0].1 -= sh.words.lay.line_h / 2.0;
        self.shapes.push(sh);
        (self.pick, self.typing, self.caret, self.mark) = (Some(self.shapes.len() - 1), true, 0, 0);
        self.annot_dirty = true;
    }

    /// The marked letters, or none: from the caret to the caret.
    fn marked(&self) -> (usize, usize) {
        (self.caret.min(self.mark), self.caret.max(self.mark))
    }

    /// Puts `with` in place of the letters `from..to`.
    fn edit(&mut self, from: usize, to: usize, with: &str) {
        let Some(i) = self.pick else { return };
        self.remember(Why::Type);
        let sel = self.sel.unwrap_or_default();
        let sh = &mut self.shapes[i];
        let before = text::direction(&sh.words.text);
        let byte = |t: &str, n: usize| t.char_indices().nth(n).map_or(t.len(), |c| c.0);
        let range = byte(&sh.words.text, from)..byte(&sh.words.text, to);
        sh.words.text.replace_range(range, with);
        // The first letter decides which way it grows; what's there stays in place.
        if before.is_none()
            && let Some(rtl) = text::direction(&sh.words.text)
            && rtl != sh.words.rtl
        {
            sh.pts[0].0 += if rtl { sh.words.lay.w } else { -sh.words.lay.w };
            sh.words.rtl = rtl;
        }
        sh.relay();
        sh.fit(&sel);
        self.caret = from + with.chars().count();
        self.mark = self.caret;
        self.annot_dirty = true;
    }

    fn insert(&mut self, with: &str) {
        let (from, to) = self.marked();
        self.edit(from, to, with);
    }

    /// The next letter, or word, before or after the caret.
    fn step(&self, forward: bool, word: bool) -> usize {
        let Some(sh) = self.picked() else { return 0 };
        let chars: Vec<char> = sh.words.text.chars().collect();
        let mut n = self.caret.min(chars.len());
        if !word {
            return if forward { (n + 1).min(chars.len()) } else { n.saturating_sub(1) };
        }
        if forward {
            n += chars[n..].iter().take_while(|c| !c.is_whitespace()).count();
            n + chars[n..].iter().take_while(|c| c.is_whitespace()).count()
        } else {
            n -= chars[..n].iter().rev().take_while(|c| c.is_whitespace()).count();
            n - chars[..n].iter().rev().take_while(|c| !c.is_whitespace()).count()
        }
    }

    fn caret_to(&mut self, to: usize, mark: bool) {
        self.caret = to;
        if !mark {
            self.mark = to;
        }
        // What's typed next is undone by itself.
        self.why = Why::One;
    }

    // ------------------------------------------------------------ keys

    /// A key while there's a box; false if it's for the rest of the tool.
    pub(super) fn text_key(&mut self, vk: VIRTUAL_KEY, ctrl: bool, shift: bool) -> bool {
        let Some(sh) = self.picked() else { return false };
        let (words, lay, len) = (sh.words.clone(), sh.words.lay.clone(), sh.words.text.chars().count());
        if !self.typing {
            let by = if shift { 10.0 } else { 1.0 };
            let mut nudge = |x: f32, y: f32| self.change(Why::Nudge, |sh| sh.pts[0] = (sh.pts[0].0 + x, sh.pts[0].1 + y));
            match vk {
                VK_ESCAPE => self.pick = None,
                VK_DELETE | VK_BACK => self.text_act(Act::Delete),
                VK_F2 => self.write_at(len),
                VK_LEFT => nudge(-by, 0.0),
                VK_RIGHT => nudge(by, 0.0),
                VK_UP => nudge(0.0, -by),
                VK_DOWN => nudge(0.0, by),
                _ => return false,
            }
            return true;
        }
        let (from, to) = self.marked();
        let line = lay.line_of(self.caret);
        match vk {
            VK_ESCAPE => self.stop_typing(),
            VK_RETURN if !shift => self.stop_typing(),
            VK_LEFT | VK_RIGHT => {
                let forward = (vk == VK_LEFT) == words.rtl;
                let next = if from != to && !shift { if forward { to } else { from } } else { self.step(forward, ctrl) };
                self.caret_to(next, shift);
            }
            VK_UP | VK_DOWN => {
                let (x, y) = lay.caret(self.caret, &words);
                let next = match vk {
                    VK_UP if line == 0 => 0,
                    VK_DOWN if line + 1 >= lay.lines.len() => len,
                    VK_UP => lay.at(x, y - lay.line_h / 2.0, &words),
                    _ => lay.at(x, y + lay.line_h * 1.5, &words),
                };
                self.caret_to(next, shift);
            }
            VK_HOME => self.caret_to(if ctrl { 0 } else { lay.lines.get(line).map_or(0, |l| l.from) }, shift),
            VK_END => {
                let end = lay.lines.get(line).map_or(len, |l| if lay.lines.get(line + 1).is_some_and(|n| n.from == l.to) { l.to - 1 } else { l.to });
                self.caret_to(if ctrl { len } else { end }, shift);
            }
            VK_DELETE if from != to => self.insert(""),
            VK_DELETE => {
                let end = self.step(true, ctrl);
                self.edit(from, end, "");
            }
            VK_BACK if ctrl => {
                let start = if from == to { self.step(false, true) } else { from };
                self.edit(start, to, "");
            }
            _ if ctrl => match vk.0 {
                0x41 => (self.mark, self.caret) = (0, len),
                0x43 | 0x58 if from != to => {
                    crate::picker::copy_text(&words.text.chars().skip(from).take(to - from).collect::<String>());
                    if vk.0 == 0x58 {
                        self.insert("");
                    }
                }
                0x56 => {
                    if let Some(t) = text::pasted() {
                        self.insert(&t);
                    }
                }
                0x5A => self.undo(),
                _ => {}
            },
            _ => {}
        }
        true
    }

    pub(super) fn char(&mut self, c: u16) {
        if !self.typing {
            return;
        }
        match c {
            8 => {
                let (from, to) = self.marked();
                let start = if from == to { from.saturating_sub(1) } else { from };
                if start < to {
                    self.edit(start, to, "");
                }
            }
            13 => self.insert("\n"),
            0xD800..=0xDBFF => self.half = Some(c),
            c if c >= 32 && c != 127 => {
                let whole = [self.half.take().unwrap_or(c), c];
                let whole = if whole[0] == c { &whole[1..] } else { &whole[..] };
                if let Some(Ok(ch)) = char::decode_utf16(whole.iter().copied()).next() {
                    self.insert(&ch.to_string());
                }
            }
            _ => return,
        }
        self.redraw();
    }

    // ------------------------------------------------------------ mouse

    /// The text under the pointer, the last one drawn first.
    fn text_at(&self, x: f32, y: f32) -> Option<usize> {
        self.shapes.iter().rposition(|s| s.tool == Tool::Text && within(s.frame(), x, y, 0.0))
    }

    fn grip_at(&self, x: f32, y: f32) -> Option<usize> {
        let f = self.picked()?.frame();
        let near = |g: &(f32, f32)| (g.0 - x).hypot(g.1 - y);
        let (i, g) = grips(f).into_iter().enumerate().min_by(|a, b| near(&a.1).total_cmp(&near(&b.1)))?;
        (near(&g) <= 9.0 * self.s).then_some(i)
    }

    /// The round grip under the box (over it at the screen's bottom).
    fn mover(&self, f: Box4) -> (f32, f32) {
        let below = f.1 + f.3 + 34.0 * self.s <= self.h as f32;
        (f.0 + f.2 / 2.0, if below { f.1 + f.3 + 20.0 * self.s } else { f.1 - 20.0 * self.s })
    }

    /// Whether the pointer is on what moves the box: its round grip, its edge,
    /// and all of it while it isn't being written in.
    fn moves(&self, x: f32, y: f32) -> bool {
        let Some(f) = self.picked().map(Shape::frame) else { return false };
        let g = self.mover(f);
        let edge = 5.0 * self.s;
        (g.0 - x).hypot(g.1 - y) <= 13.0 * self.s || within(f, x, y, edge) && (!self.typing || !within(f, x, y, -edge.min(f.3 / 6.0)))
    }

    fn letter_at(&self, x: f32, y: f32) -> usize {
        let Some(sh) = self.picked() else { return 0 };
        let (f, pad) = (sh.frame(), sh.pad());
        sh.words.lay.at(x - f.0 - pad.0, y - f.1 - pad.1, &sh.words)
    }

    fn write_at(&mut self, caret: usize) {
        self.typing = true;
        self.caret_to(caret, false);
        self.annot_dirty = true;
    }

    /// A press on a text or its box; false if it's on neither.
    pub(super) fn text_down(&mut self, x: i32, y: i32, shift: bool) -> bool {
        let (fx, fy) = (x as f32, y as f32);
        self.why = Why::One;
        if let Some(sh) = self.picked() {
            let (f, at, size, wrap) = (sh.frame(), sh.pts[0], sh.size, sh.words.wrap);
            if let Some(g) = self.grip_at(fx, fy) {
                self.drag = Drag::TextSize(g, f, size, wrap);
                return true;
            }
            if self.moves(fx, fy) {
                self.drag = Drag::TextMove((x, y), at, !self.typing && within(f, fx, fy, 0.0));
                return true;
            }
            if within(f, fx, fy, 0.0) {
                let at = self.letter_at(fx, fy);
                self.caret_to(at, shift);
                self.drag = Drag::TextMark;
                return true;
            }
        }
        if self.text_at(fx, fy).is_none() {
            return false;
        }
        // An empty one goes, and the others move up.
        self.let_go();
        let Some(i) = self.text_at(fx, fy) else { return true };
        self.pick = Some(i);
        self.drag = Drag::TextMove((x, y), self.shapes[i].pts[0], self.tool == Tool::Text);
        true
    }

    pub(super) fn text_moved(&mut self, x: i32, y: i32) {
        let sel = self.sel.unwrap_or_default();
        let sizes = self.sizes();
        let (fx, fy) = (x as f32, y as f32);
        match self.drag {
            Drag::TextMove(grab, at, _) => {
                if self.why != Why::Drag && (x - grab.0).abs().max((y - grab.1).abs()) < 4 {
                    return;
                }
                self.change(Why::Drag, |sh| {
                    sh.pts[0] = (at.0 + (x - grab.0) as f32, at.1 + (y - grab.1) as f32);
                    // Its middle stays in the area.
                    let f = sh.frame();
                    let (cx, cy) = (f.0 + f.2 / 2.0, f.1 + f.3 / 2.0);
                    sh.pts[0].0 += cx.clamp(sel.left as f32, sel.right as f32) - cx;
                    sh.pts[0].1 += cy.clamp(sel.top as f32, sel.bottom as f32) - cy;
                });
            }
            Drag::TextSize(g @ 0..=3, f, size, wrap) => {
                // The corner across from it stays where it is.
                let (corner, still) = (grips(f)[g], grips(f)[(g + 2) % 4]);
                let (dx, dy) = (corner.0 - still.0, corner.1 - still.1);
                let k = ((fx - still.0) * dx + (fy - still.1) * dy) / (dx * dx + dy * dy).max(1.0);
                let px = (size * k).clamp(sizes.0, sizes.1);
                self.change(Why::Drag, |sh| {
                    (sh.size, sh.words.wrap) = (px, wrap.map(|w| w * px / size));
                    sh.relay();
                    let new = sh.frame();
                    sh.put(if matches!(g, 0 | 3) { still.0 - new.2 } else { still.0 }, if matches!(g, 0 | 1) { still.1 - new.3 } else { still.1 });
                });
                self.text_size = px;
            }
            Drag::TextSize(g, f, ..) => self.change(Why::Drag, |sh| {
                let pad = sh.pad().0;
                let w = if g == 4 { f.0 + f.2 - fx } else { fx - f.0 } - 2.0 * pad;
                sh.words.wrap = Some(w.max(sh.size * 1.5));
                sh.relay();
                let new = sh.frame();
                sh.put(if g == 4 { f.0 + f.2 - new.2 } else { f.0 }, f.1);
            }),
            Drag::TextMark => {
                self.caret = self.letter_at(fx, fy);
            }
            _ => return,
        }
        self.redraw();
    }

    /// Let go of the box: a click without moving it writes there.
    pub(super) fn text_up(&mut self, drag: Drag, x: i32, y: i32) {
        if let Drag::TextMove(_, _, true) = drag
            && self.why != Why::Drag
        {
            let at = self.letter_at(x as f32, y as f32);
            self.write_at(at);
        }
        self.why = Why::One;
    }

    pub(super) fn text_cursor(&self, x: i32, y: i32) -> Option<PCWSTR> {
        let (fx, fy) = (x as f32, y as f32);
        if self.pick.is_some() {
            match self.grip_at(fx, fy) {
                Some(0 | 2) => return Some(IDC_SIZENWSE),
                Some(1 | 3) => return Some(IDC_SIZENESW),
                Some(_) => return Some(IDC_SIZEWE),
                None if self.moves(fx, fy) => return Some(IDC_SIZEALL),
                None => {}
            }
        }
        match self.text_at(fx, fy) {
            Some(i) if self.tool == Tool::Text || self.pick == Some(i) => Some(IDC_IBEAM),
            Some(_) => Some(IDC_SIZEALL),
            None => None,
        }
    }

    pub(super) fn text_wheel(&mut self, up: bool) {
        let sizes = self.sizes();
        self.change(Why::Size, |sh| {
            let by = (sh.size * 0.08).max(1.0).round();
            let to = (sh.size + if up { by } else { -by }).clamp(sizes.0, sizes.1);
            sh.words.wrap = sh.words.wrap.map(|w| w * to / sh.size);
            // Around its middle.
            let f = sh.frame();
            sh.size = to;
            sh.relay();
            let new = sh.frame();
            sh.put(f.0 + (f.2 - new.2) / 2.0, f.1 + (f.3 - new.3) / 2.0);
        });
        if let Some(size) = self.picked().map(|s| s.size) {
            self.text_size = size;
        }
    }

    // ------------------------------------------------------------ the buttons

    pub(super) fn text_act(&mut self, a: Act) {
        match a {
            Act::Smaller | Act::Bigger => self.text_wheel(a == Act::Bigger),
            Act::Bold | Act::Back => {
                let bold = a == Act::Bold;
                self.change(Why::One, |sh| if bold { sh.words.bold ^= true } else { sh.words.back ^= true });
                if let Some((b, k)) = self.picked().map(|s| (s.words.bold, s.words.back)) {
                    (self.text_bold, self.text_back) = (b, k);
                }
            }
            Act::Align => self.change(Why::One, |sh| sh.words.align = (sh.words.align + 1) % 3),
            Act::Delete => {
                self.stop_typing();
                if let Some(i) = self.pick.take() {
                    self.remember(Why::One);
                    self.shapes.remove(i);
                }
            }
            _ => {}
        }
        self.annot_dirty = true;
    }

    /// What the buttons over the box do: icon, name, and whether it's on.
    fn text_items(&self) -> Vec<(Act, &'static str, &'static str, bool)> {
        let Some(sh) = self.picked() else { return Vec::new() };
        let w = &sh.words;
        let mut v = vec![
            (Act::Smaller, I_LESS, crate::i18n::mark("Smaller"), false),
            (Act::Bigger, I_MORE, crate::i18n::mark("Bigger"), false),
            (Act::Bold, I_BOLD, crate::i18n::mark("Bold"), w.bold),
            (Act::Back, I_BACK, crate::i18n::mark("Background"), w.back),
        ];
        // One line is as wide as its box: there's nothing to align in it.
        if w.lay.lines.len() > 1 || w.wrap.is_some() {
            let icon = match (w.align, w.rtl) {
                (1, _) => I_CENTER,
                (0, false) | (2, true) => I_LEFT,
                _ => I_RIGHT,
            };
            v.push((Act::Align, icon, crate::i18n::mark("Align"), false));
        }
        v.push((Act::Delete, I_DELETE, crate::i18n::mark("Delete"), false));
        if crate::i18n::is_arabic() {
            v.reverse();
        }
        v
    }

    /// The buttons over the box, and their place.
    fn text_bar(&mut self) -> Option<(Dib, i32, i32)> {
        let f = self.picked()?.frame();
        let (s, look) = (self.s, self.look);
        let items = self.text_items();
        let first = self.buttons.len();
        let names: Vec<_> = items
            .iter()
            .map(|i| {
                let name = crate::i18n::tr(i.2);
                crate::overlay::text_mask_in(&name, (11.0 * s).round() as i32, 500, if has_arabic(&name) { crate::overlay::arabic_face() } else { "Segoe UI Variable Text" })
            })
            .collect();
        let widths: Vec<f32> = names.iter().map(|m| (m.0 as f32 + 14.0 * s).max(50.0 * s).round()).collect();
        let (pad, sp, cell) = ((5.0 * s).round(), (14.0 * s).round(), (46.0 * s).round());
        let (w, h) = (widths.iter().sum::<f32>() + 2.0 * pad, cell + 2.0 * pad);
        let mover = self.mover(f).1;
        let above = f.1.min(mover - 13.0 * s) - 12.0 * s - h;
        let below = (f.1 + f.3).max(mover + 13.0 * s) + 12.0 * s;
        let y = if above >= 0.0 { above } else if below + h <= self.h as f32 { below } else { f.1 + 12.0 * s }.round();
        let x = (f.0 + (f.2 - w) / 2.0).clamp(4.0 * s, (self.w as f32 - w - 4.0 * s).max(4.0 * s)).round();
        let mut pm = Pixmap::new((w + 2.0 * sp) as u32, (h + 2.0 * sp) as u32)?;
        crate::overlay::shadow(&mut pm, |g| crate::overlay::rounded(sp - g * 0.5, sp - g * 0.5, w + g, h + g, 8.0 * s + g * 0.5), 3.0 * s, 12.0 * s, 0.6);
        let p = crate::overlay::rounded(sp, sp, w, h, 8.0 * s)?;
        pm.fill_path(&p, &crate::overlay::paint(bgr(look.panel, 0xF6)), FillRule::Winding, Transform::identity(), None);
        pm.stroke_path(&p, &crate::overlay::paint(bgr(look.line, 0xFF)), &Stroke { width: 1.0 * s, ..Default::default() }, Transform::identity(), None);
        let mut cx = sp + pad;
        for (n, ((act, icon, _, on), (m, cw))) in items.into_iter().zip(names.iter().zip(widths)).enumerate() {
            let (left, top) = (x - sp + cx, y + pad);
            self.buttons.push((RECT { left: left as i32, top: top as i32, right: (left + cw) as i32, bottom: (top + cell) as i32 }, act));
            let hot = self.hot == Some(first + n);
            if (on || hot)
                && let Some(p) = crate::overlay::rounded(cx + 1.0 * s, sp + pad, cw - 2.0 * s, cell, 5.0 * s)
            {
                let c = if on { bgr(look.accent, 0x38) } else { bgr(look.panel3, 0xFF) };
                pm.fill_path(&p, &crate::overlay::paint(c), FillRule::Winding, Transform::identity(), None);
            }
            let c = if on { look.accent } else if act == Act::Delete && hot { (0xff, 0x5a, 0x6a) } else if hot { look.text } else { (0xc8, 0xca, 0xd0) };
            let size = 18.0 * s;
            crate::overlay::icon(&mut pm, icon, cx + (cw - size) / 2.0, sp + pad + 5.0 * s, size, bgr(c, 0xFF));
            crate::overlay::blit_text_color(&mut pm, m, (cx + (cw - m.0 as f32) / 2.0) as i32, (sp + pad + 34.0 * s - m.1 as f32 / 2.0).round() as i32, (c.2, c.1, c.0));
            cx += cw;
        }
        Some((Dib::from(&pm)?, (x - sp) as i32, (y - sp) as i32))
    }

    /// The box itself: its edge, handles, the caret and what's marked.
    fn text_frame(&self) -> Option<(Dib, i32, i32)> {
        let sh = self.picked()?;
        let (s, f, pad) = (self.s, sh.frame(), sh.pad());
        let mover = self.mover(f);
        let m = 36.0 * s;
        let (ox, oy) = ((f.0 - m).floor(), (f.1 - m).floor());
        let mut pm = Pixmap::new((f.2 + 2.0 * m).ceil() as u32 + 1, (f.3 + 2.0 * m).ceil() as u32 + 1)?;
        let accent = |a: u8| crate::overlay::paint(bgr(self.look.accent, a));
        let white = crate::overlay::paint(bgr((0xff, 0xff, 0xff), 0xFF));
        let (l, t) = (f.0 - ox, f.1 - oy);
        let (tx, ty) = (l + pad.0, t + pad.1);
        let lay = &sh.words.lay;
        if self.typing {
            let (from, to) = self.marked();
            for (a, b, y) in lay.marked(from, to, &sh.words) {
                if let Some(r) = tiny_skia::Rect::from_ltrb((tx + a).floor(), (ty + y).round(), (tx + b).ceil(), (ty + y + lay.line_h).round()) {
                    pm.fill_rect(r, &accent(0x60), Transform::identity(), None);
                }
            }
        }
        let edge = PathBuilder::from_rect(tiny_skia::Rect::from_xywh(l, t, f.2, f.3)?);
        // Dark under it, to be seen on any screen.
        pm.stroke_path(&edge, &crate::overlay::paint(bgr((0, 0, 0), 0x60)), &Stroke { width: 3.0 * s, ..Default::default() }, Transform::identity(), None);
        pm.stroke_path(&edge, &accent(0xFF), &Stroke { width: 1.5 * s, ..Default::default() }, Transform::identity(), None);
        if self.typing {
            let (x, y) = lay.caret(self.caret, &sh.words);
            let c = if sh.words.back { over(sh.color) } else { sh.color };
            let w = (1.5 * s).max(sh.size / 16.0).round();
            if let Some(r) = tiny_skia::Rect::from_xywh((tx + x - w / 2.0).round(), ty + y + lay.line_h * 0.06, w, lay.line_h * 0.88) {
                pm.fill_rect(r, &crate::overlay::paint(bgr(c, 0xFF)), Transform::identity(), None);
            }
        }
        for (i, g) in grips(f).into_iter().enumerate() {
            let (x, y) = (g.0 - ox, g.1 - oy);
            let (w, h) = if i < 4 { (10.0 * s, 10.0 * s) } else { (6.0 * s, (15.0 * s).min(f.3 * 0.45)) };
            if let Some(p) = crate::overlay::rounded(x - w / 2.0, y - h / 2.0, w, h, w / 2.0) {
                pm.fill_path(&p, &white, FillRule::Winding, Transform::identity(), None);
                pm.stroke_path(&p, &accent(0xFF), &Stroke { width: 1.5 * s, ..Default::default() }, Transform::identity(), None);
            }
        }
        let (x, y) = (mover.0 - ox, mover.1 - oy);
        crate::overlay::circle(&mut pm, x, y, 11.0 * s, bgr((0xff, 0xff, 0xff), 0xFF));
        crate::overlay::ring(&mut pm, x, y, 11.0 * s, 1.5 * s, bgr(self.look.accent, 0xFF));
        let size = 16.0 * s;
        crate::overlay::icon(&mut pm, I_MOVE, x - size / 2.0, y - size / 2.0, size, bgr((0x14, 0x15, 0x18), 0xFF));
        Some((Dib::from(&pm)?, ox as i32, oy as i32))
    }

    /// Draws the box over the screen, with its buttons unless it's dragged.
    pub(super) fn paint_text_box(&mut self, to: HDC) {
        if let Some((d, x, y)) = self.text_frame() {
            d.blend(to, x, y);
        }
        if matches!(self.drag, Drag::None | Drag::TextMark)
            && let Some((d, x, y)) = self.text_bar()
        {
            d.blend(to, x, y);
        }
    }
}

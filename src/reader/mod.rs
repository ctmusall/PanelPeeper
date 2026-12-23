//! Reader view: single/dual pages, RTL, zoom & pan, keyboard/mouse/touch, page-turn animations.

mod ambient;
mod curl;
mod sound;
pub use ambient::Ambience;

use crate::formats::Book;
use egui::{Color32, ColorImage, Key, Pos2, Rect, Sense, TextureHandle, TextureOptions, Vec2, pos2, vec2};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver, Sender};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    Single,
    Dual,
    /// Dual, with the cover shown on its own like a printed book.
    DualCover,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Anim {
    Curl,
    Slide,
    None,
}

#[derive(Clone, Copy, Debug)]
pub struct ReaderSettings {
    pub mode: Mode,
    pub rtl: bool,
    pub anim: Anim,
    /// Shadow down the spine between facing pages.
    pub shadow: bool,
    /// Light falling on the pages (sun and clouds, shade under a tree).
    pub ambience: Ambience,
    /// Ambient sound for the light's scene.
    pub sound: bool,
    /// Paper sound on every page turn.
    pub page_sound: bool,
}

impl ReaderSettings {
    pub fn encode(&self) -> String {
        format!("{:?},{},{:?},{},{:?},{},{}", self.mode, self.rtl, self.anim, self.shadow, self.ambience, self.sound, self.page_sound)
    }
    pub fn decode(s: &str) -> ReaderSettings {
        let mut it = s.split(',');
        let mode = match it.next() {
            Some("Dual") => Mode::Dual,
            Some("DualCover") => Mode::DualCover,
            _ => Mode::Single,
        };
        let rtl = it.next() == Some("true");
        let anim = match it.next() {
            Some("Slide") => Anim::Slide,
            Some("None") => Anim::None,
            _ => Anim::Curl,
        };
        let shadow = it.next() != Some("false");
        let ambience = match it.next() {
            Some("Beach") => Ambience::Beach,
            Some("Meadow") => Ambience::Meadow,
            Some("Woods") => Ambience::Woods,
            _ => Ambience::Off,
        };
        let sound = it.next() == Some("true");
        let page_sound = it.next() != Some("false");
        ReaderSettings { mode, rtl, anim, shadow, ambience, sound, page_sound }
    }
}

pub enum ReaderEvent {
    Progress { page: usize, finished: bool },
    SettingsChanged(ReaderSettings),
    Close,
    /// Open another library comic (the previous or next issue).
    Open(i64),
}

/// Reader options, drawn the same in the reader's sheet and Settings › Reader. `fit_width`: the reader's zoom
/// (Settings has none).
pub fn options_ui(ui: &mut egui::Ui, s: &mut ReaderSettings, fit_width: Option<&mut bool>) {
    fn seg<T: PartialEq + Copy>(ui: &mut egui::Ui, v: &mut T, opts: &[(T, &str, &str)]) {
        ui.horizontal_wrapped(|ui| {
            for &(o, label, hint) in opts {
                let r = ui.selectable_value(v, o, label);
                if !hint.is_empty() {
                    r.on_hover_text(hint);
                }
            }
        });
    }
    // A switch beside its label on phones too, where the form puts labels above their controls.
    fn switch_row(ui: &mut egui::Ui, label: &str, on: &mut bool, hint: &str) {
        let r = if crate::compact(ui.ctx()) {
            ui.horizontal(|ui| {
                ui.label(label);
                crate::widgets::switch(ui, on)
            })
            .inner
        } else {
            ui.label(label);
            crate::widgets::switch(ui, on)
        };
        if !hint.is_empty() {
            r.on_hover_text(hint);
        }
        ui.end_row();
    }
    const LIGHTS: [(Ambience, &str, &str); 4] = [
        (Ambience::Off, "Off", ""),
        (Ambience::Beach, "Beach", "Sun and passing clouds"),
        (Ambience::Meadow, "Meadow", "Shade, leaves in the wind"),
        (Ambience::Woods, "Woods", "Golden light, sun shafts"),
    ];
    crate::sortbar::form(ui, "reader_options", |ui| {
        ui.label("Layout");
        seg(ui, &mut s.mode, &[(Mode::Single, "Single", ""), (Mode::Dual, "Dual", ""), (Mode::DualCover, "Dual + cover", "")]);
        ui.end_row();
        ui.label("Direction");
        seg(ui, &mut s.rtl, &[(false, "Left to right", ""), (true, "Right to left", "")]);
        ui.end_row();
        if let Some(fit) = fit_width {
            ui.label("Zoom");
            seg(ui, fit, &[(false, "Fit page", ""), (true, "Fit width", "")]);
            ui.end_row();
        }
        ui.label("Page turn");
        seg(ui, &mut s.anim, &[(Anim::Curl, "Curl", ""), (Anim::Slide, "Slide", ""), (Anim::None, "None", "")]);
        ui.end_row();
        switch_row(ui, "Page sound", &mut s.page_sound, "Paper sound when a page turns");
        switch_row(ui, "Spine shadow", &mut s.shadow, "");
        ui.label("Light");
        ui.vertical(|ui| {
            seg(ui, &mut s.ambience, &LIGHTS);
            let desc = LIGHTS.iter().find(|l| l.0 == s.ambience).map_or("", |l| l.2);
            if !desc.is_empty() {
                ui.weak(desc);
            }
        });
        ui.end_row();
        if s.ambience != Ambience::Off {
            switch_row(ui, "Ambient sound", &mut s.sound, "");
        }
    });
}

/// Decodes pages on a worker thread that owns the `Book`. Newest requests are served first,
/// so scrubbing across the book doesn't queue up stale work.
struct Loader {
    req: Sender<(usize, u32)>,
    res: Receiver<(usize, u32, Result<ColorImage, String>)>,
}

impl Loader {
    fn spawn(path: PathBuf, ctx: egui::Context) -> Result<(Loader, usize), String> {
        let (req_tx, req_rx) = channel::<(usize, u32)>();
        let (res_tx, res_rx) = channel();
        let (open_tx, open_rx) = channel();
        std::thread::spawn(move || {
            let mut book = match Book::open(&path) {
                Ok(b) => {
                    let _ = open_tx.send(Ok(b.page_count()));
                    b
                }
                Err(e) => {
                    let _ = open_tx.send(Err(e));
                    return;
                }
            };
            while let Ok(first) = req_rx.recv() {
                let mut queue = vec![first];
                queue.extend(req_rx.try_iter());
                while let Some((i, h)) = queue.pop() {
                    queue.extend(req_rx.try_iter());
                    let img = book.page(i, h).map(|img| ColorImage::from_rgba_unmultiplied([img.width() as usize, img.height() as usize], img.as_raw()));
                    if res_tx.send((i, h, img)).is_err() {
                        return;
                    }
                    ctx.request_repaint();
                }
            }
        });
        let count = open_rx.recv().map_err(|_| "reader thread died".to_string())??;
        Ok((Loader { req: req_tx, res: res_rx }, count))
    }
}

struct TurnAnim {
    t0: f64,
    dur: f32,
    from: Vec2,
    to: Vec2,
    complete: bool,
    lift: bool,
}

/// A page turn in progress, in book terms like a printed book: the leaf folds over toward the spine
/// (`fold_left`, the next page), or the previous spread's leaf falls back. Right-to-left mirrors it on
/// screen, so there the left page lifts and turns to the right.
struct Turn {
    fold_left: bool,
    corner: Vec2,
    pointer: Vec2,
    anim: Option<TurnAnim>,
}


struct Slide {
    t0: f64,
    forward: bool,
    target: usize,
}

pub struct Reader {
    pub comic_id: i64,
    pub title: String,
    pages: usize,
    page: usize,
    pub settings: ReaderSettings,
    /// Ambient and page-turn sound while the reader is on screen; `sound_failed` stops retrying without a device.
    sound: Option<sound::Player>,
    sound_failed: bool,
    /// Page turns so far that make a sound, and until when the last one plays.
    flips: u32,
    flip_until: f64,
    loader: Loader,
    textures: HashMap<usize, TextureHandle>,
    /// Height each texture was requested at, so pages re-decode sharper when the window grows.
    decoded_at: HashMap<usize, u32>,
    failed: HashMap<usize, String>,
    pending: HashSet<usize>,
    decode_h: u32,
    zoom: f32,
    pan: Vec2,
    turn: Option<Turn>,
    slide: Option<Slide>,
    /// Bars pinned open (centre tap). Otherwise they show only while revealed.
    toolbar: bool,
    /// Bars stay visible until this time (hover near an edge, opening the comic).
    bars_until: f64,
    /// Measured heights of the top and bottom bars, for the hover zones.
    bar_h: (f32, f32),
    /// Horizontal distance of the current drag (egui forgets it on the release frame).
    drag_dx: f32,
    /// A second finger touched during this gesture: until every finger lifts it only zooms and pans, so the
    /// first finger's drag doesn't also curl or turn the page.
    pinch: bool,
    wheel_acc: f32,
    events: Vec<ReaderEvent>,
    /// Zoom is fit to width (kept across pages); otherwise fit to the page.
    fit_w: bool,
    /// The options sheet is open.
    sheet: bool,
    /// Tried to go past the last page: the app shows its end-of-issue card.
    pub end: bool,
    /// Show the tap zones until the first tap or key.
    pub hint: bool,
    /// Set by the app each frame: where Back goes ("Library"), and the previous and next issues (comic id, button label).
    pub back: &'static str,
    pub issues: [Option<(i64, String)>; 2],
}

const TURN_SECS: f32 = 0.45;
const SLIDE_SECS: f32 = 0.25;
const DEFAULT_ASPECT: f32 = 0.66;

/// Gutter shadow widths (left, right of the spine) at `page` of `pages`: the side holding more of
/// the book gets the wider shadow. Read pages lie on the left, or on the right reading right-to-left.
fn gutter_widths(page: usize, pages: usize, rtl: bool) -> (f32, f32) {
    let read = page as f32 / pages.saturating_sub(1).max(1) as f32;
    let (read_w, unread_w) = (4.0 + 18.0 * read, 4.0 + 18.0 * (1.0 - read));
    if rtl { (unread_w, read_w) } else { (read_w, unread_w) }
}

/// Pages close enough in shape for the curl to turn one onto the other.
fn similar_aspect(a: f32, b: f32) -> bool {
    (a / b - 1.0).abs() < 0.15
}

impl Reader {
    pub fn open(ctx: &egui::Context, comic_id: i64, title: String, path: PathBuf, start_page: usize, settings: ReaderSettings) -> Result<Reader, String> {
        let (loader, pages) = Loader::spawn(path, ctx.clone())?;
        let mut r = Reader {
            comic_id,
            title,
            pages,
            page: 0,
            settings,
            sound: None,
            sound_failed: false,
            flips: 0,
            flip_until: 0.0,
            loader,
            textures: HashMap::new(),
            decoded_at: HashMap::new(),
            failed: HashMap::new(),
            pending: HashSet::new(),
            decode_h: 1200,
            zoom: 1.0,
            pan: Vec2::ZERO,
            turn: None,
            slide: None,
            toolbar: false,
            bars_until: -1.0,
            bar_h: (48.0, 56.0),
            drag_dx: 0.0,
            pinch: false,
            wheel_acc: 0.0,
            events: Vec::new(),
            fit_w: false,
            sheet: false,
            end: false,
            hint: false,
            back: "Library",
            issues: [None, None],
        };
        r.page = r.spread_at(start_page.min(pages.saturating_sub(1))).0;
        Ok(r)
    }

    pub fn page_count(&self) -> usize {
        self.pages
    }

    // ---- spreads -------------------------------------------------------------------------

    /// (first page, page count) of the spread containing `p`, in reading order.
    fn spread_at(&self, p: usize) -> (usize, usize) {
        let p = p.min(self.pages.saturating_sub(1));
        let start = match self.settings.mode {
            Mode::Single => return (p, 1),
            Mode::Dual => p - p % 2,
            Mode::DualCover if p == 0 => return (0, 1),
            Mode::DualCover => 1 + (p - 1) / 2 * 2,
        };
        (start, (self.pages - start).min(2))
    }

    fn next_start(&self) -> Option<usize> {
        let (s, n) = self.spread_at(self.page);
        (s + n < self.pages).then_some(s + n)
    }

    fn prev_start(&self) -> Option<usize> {
        let (s, _) = self.spread_at(self.page);
        (s > 0).then(|| self.spread_at(s - 1).0)
    }

    fn set_page(&mut self, p: usize) {
        let p = self.spread_at(p).0;
        if p != self.page {
            self.page = p;
            self.end = false;
            self.zoom = 1.0;
            self.pan = Vec2::ZERO;
            let (s, n) = self.spread_at(p);
            self.events.push(ReaderEvent::Progress { page: s + n - 1, finished: s + n >= self.pages });
        }
    }

    // ---- textures ------------------------------------------------------------------------

    fn pump(&mut self, ctx: &egui::Context) {
        for (i, h, img) in self.loader.res.try_iter() {
            self.pending.remove(&i);
            match img {
                Ok(image) => {
                    // Replaces any lower-resolution texture in place, so there's no "Loading…" flash.
                    let tex = ctx.load_texture(format!("page-{}-{i}", self.comic_id), image, TextureOptions::LINEAR);
                    self.textures.insert(i, tex);
                    self.decoded_at.insert(i, h);
                }
                Err(e) => {
                    self.failed.insert(i, e);
                }
            }
        }
        // Keep the current spread plus neighbours; request nearest first (worker serves newest first).
        let (s, n) = self.spread_at(self.page);
        let lo = s.saturating_sub(4);
        let hi = (s + n + 4).min(self.pages);
        self.textures.retain(|&i, _| i + 6 >= s && i < s + n + 6);
        self.decoded_at.retain(|i, _| self.textures.contains_key(i));
        let mut wanted: Vec<usize> = (lo..hi).collect();
        wanted.sort_by_key(|&i| std::cmp::Reverse(if i < s { s - i } else { i.saturating_sub(s + n - 1) }));
        for i in wanted {
            let sharp = self.decoded_at.get(&i).is_some_and(|&h| h >= self.decode_h);
            if !sharp && !self.failed.contains_key(&i) && self.pending.insert(i) {
                let _ = self.loader.req.send((i, self.decode_h));
            }
        }
        self.pending.retain(|&i| i + 6 >= s && i < s + n + 6);
    }

    fn aspect(&self, i: usize) -> f32 {
        self.textures.get(&i).map(|t| {
            let [w, h] = t.size();
            w as f32 / h as f32
        }).unwrap_or(DEFAULT_ASPECT)
    }

    /// Screen rects of the pages of the spread starting at `start`, in reading order.
    fn layout(&self, avail: Rect, start: usize) -> Vec<(usize, Rect)> {
        let (s, n) = self.spread_at(start);
        let idx: Vec<usize> = (s..s + n).collect();
        let total_aspect: f32 = idx.iter().map(|&i| self.aspect(i)).sum();
        let h = avail.height().min(avail.width() / total_aspect);
        let base = Rect::from_center_size(avail.center(), vec2(h * total_aspect, h));
        let content = Rect::from_center_size(avail.center() - self.pan, base.size() * self.zoom);
        let mut x = content.left();
        let mut out: Vec<(usize, Rect)> = Vec::new();
        // Left to right on screen.
        let order: Vec<usize> = if self.settings.rtl { idx.iter().rev().copied().collect() } else { idx };
        for i in order {
            let w = content.height() * self.aspect(i);
            out.push((i, Rect::from_min_size(pos2(x, content.top()), vec2(w, content.height()))));
            x += w;
        }
        if self.settings.rtl {
            out.reverse();
        }
        out
    }

    fn paint_page(&self, painter: &egui::Painter, i: usize, rect: Rect) {
        match self.textures.get(&i) {
            Some(t) => {
                painter.image(t.id(), rect, Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0)), Color32::WHITE);
            }
            None => {
                painter.rect_filled(rect, 0.0, Color32::from_gray(28));
                let msg = self.failed.get(&i).map(|e| format!("Page {}: {e}", i + 1)).unwrap_or_else(|| "Loading…".into());
                painter.text(rect.center(), egui::Align2::CENTER_CENTER, msg, egui::FontId::proportional(16.0), Color32::GRAY);
            }
        }
    }

    // ---- sound ---------------------------------------------------------------------------

    fn update_sound(&mut self, now: f64, ctx: &egui::Context) {
        let scene = if self.settings.sound { self.settings.ambience } else { Ambience::Off };
        if scene == Ambience::Off && !self.settings.page_sound {
            self.sound = None;
            self.sound_failed = false;
        } else if let Some(p) = &mut self.sound {
            p.set_scene(scene);
            // Without ambient sound the output only runs while a page turns.
            let flipping = now < self.flip_until;
            p.run(scene != Ambience::Off || flipping);
            if flipping {
                ctx.request_repaint_after(std::time::Duration::from_secs_f64(self.flip_until - now));
            }
        } else if !self.sound_failed {
            match sound::Player::start(scene) {
                Ok(p) => self.sound = Some(p),
                Err(e) => {
                    eprintln!("reader sound: {e}");
                    self.sound_failed = true;
                }
            }
        }
    }

    /// The sound of a page turning.
    fn flip(&mut self, now: f64) {
        if !self.settings.page_sound {
            return;
        }
        self.flips += 1;
        self.flip_until = now + 1.0;
        if let Some(p) = &mut self.sound {
            p.flip();
        }
    }

    /// Jump to page `p` without the turn animation.
    fn jump(&mut self, p: usize, now: f64) {
        let from = self.page;
        self.set_page(p);
        if self.page != from {
            self.flip(now);
        }
    }

    /// Stop the sound while the reader is off screen; it resumes on the next frame shown.
    pub fn pause_sound(&mut self) {
        self.sound = None;
    }

    // ---- turning -------------------------------------------------------------------------

    /// Whether the curl can run between the current spread and its neighbour (both full spreads,
    /// or single mode). Otherwise turns fall back to the slide.
    fn curl_ok(&self, fold_left: bool) -> bool {
        if self.settings.anim != Anim::Curl || self.zoom > 1.01 {
            return false;
        }
        let Some(other) = self.spread_toward(fold_left) else { return false };
        let ((s, n), (o, m)) = (self.spread_at(self.page), self.spread_at(other));
        // Single pages each draw in their own rect (`draw_turn`). Facing pages share the current spread's
        // rects, so a differently shaped page would be squashed, then jump when the turn ends.
        let same_shape = (s..s + n).zip(o..o + m).all(|(a, b)| similar_aspect(self.aspect(a), self.aspect(b)));
        self.settings.mode == Mode::Single || (same_shape && n == 2 && m == 2)
    }

    /// Start of the spread a turn reveals. Turns work in book terms, the same both reading directions:
    /// `fold_left` folds the leaf over toward the spine (forward), which is leftward on screen left-to-right
    /// and rightward right-to-left (`curl::Leaf::mirror`).
    fn spread_toward(&self, fold_left: bool) -> Option<usize> {
        if fold_left { self.next_start() } else { self.prev_start() }
    }

    /// Rect of the turning leaf: the spread's second page in reading order (right on screen left-to-right,
    /// left right-to-left).
    fn leaf_rect(&self, avail: Rect) -> Rect {
        self.layout(avail, self.page).last().map_or(avail, |r| r.1)
    }

    pub fn turn(&mut self, forward: bool, now: f64, avail: Rect) {
        if self.turn.is_some() || self.slide.is_some() {
            return;
        }
        if !forward {
            self.end = false;
        }
        let Some(target) = (if forward { self.next_start() } else { self.prev_start() }) else {
            self.end |= forward;
            return;
        };
        self.flip(now);
        let fold_left = forward;
        if self.curl_ok(fold_left) {
            let leaf = self.leaf_rect(avail);
            let (w, h) = (leaf.width(), leaf.height());
            // Tap/key turns grab the middle of the edge, so the fold runs top-to-bottom like a real
            // page; a slight lift keeps it from looking mechanical.
            let corner = vec2(w, h * 0.5);
            let (from, to) = if fold_left { (corner, vec2(-w, corner.y)) } else { (vec2(-w, corner.y), corner) };
            self.turn = Some(Turn {
                fold_left,
                corner,
                pointer: from,
                anim: Some(TurnAnim { t0: now, dur: TURN_SECS, from, to, complete: true, lift: true }),
            });
        } else if self.settings.anim == Anim::None {
            self.set_page(target);
        } else {
            self.slide = Some(Slide { t0: now, forward, target });
        }
    }

    fn release_turn(&mut self, now: f64, w: f32) {
        let Some(turn) = &mut self.turn else { return };
        let complete = if turn.fold_left { turn.pointer.x < w * 0.6 } else { turn.pointer.x > -w * 0.6 };
        let to = if turn.fold_left == complete { vec2(-w, turn.corner.y) } else { turn.corner };
        let frac = (turn.pointer - to).length() / (2.0 * w);
        turn.anim = Some(TurnAnim { t0: now, dur: (TURN_SECS * frac).max(0.12), from: turn.pointer, to, complete, lift: false });
        if complete {
            self.flip(now);
        }
    }

    fn step_animations(&mut self, now: f64, ctx: &egui::Context) {
        if let Some(turn) = &mut self.turn
            && let Some(a) = &turn.anim
        {
            let t = ((now - a.t0) as f32 / a.dur).min(1.0);
            let e = curl::ease(t);
            turn.pointer = a.from + (a.to - a.from) * e;
            if a.lift {
                turn.pointer.y -= (e * std::f32::consts::PI).sin() * a.from.y.max(a.to.y) * 0.08;
            }
            if t >= 1.0 {
                let (fold_left, complete) = (turn.fold_left, a.complete);
                self.turn = None;
                if complete {
                    let target = self.spread_toward(fold_left);
                    if let Some(p) = target {
                        self.set_page(p);
                    }
                }
            }
            ctx.request_repaint();
        }
        if let Some(s) = &self.slide {
            if (now - s.t0) as f32 >= SLIDE_SECS {
                let target = s.target;
                self.slide = None;
                self.set_page(target);
            }
            ctx.request_repaint();
        }
    }

    // ---- zoom ----------------------------------------------------------------------------

    fn zoom_at(&mut self, avail: Rect, at: Pos2, new_zoom: f32) {
        let new_zoom = new_zoom.clamp(1.0, 5.0);
        let center = avail.center() - self.pan;
        let c = (at - center) * (new_zoom / self.zoom);
        self.pan = avail.center() - (at - c);
        self.zoom = new_zoom;
        self.clamp_pan(avail);
    }

    fn clamp_pan(&mut self, avail: Rect) {
        if self.zoom <= 1.0 {
            self.pan = Vec2::ZERO;
            return;
        }
        let rects = self.layout(avail, self.page);
        let content = rects.iter().fold(Rect::NOTHING, |a, r| a.union(r.1));
        // Unpanned content size, to compute how far it can move.
        let size = content.size();
        let max = ((size - avail.size()) / 2.0).max(Vec2::ZERO);
        self.pan = self.pan.clamp(-max, max);
    }

    fn fit_width(&mut self, avail: Rect) {
        self.zoom = 1.0;
        self.pan = Vec2::ZERO;
        let rects = self.layout(avail, self.page);
        let content = rects.iter().fold(Rect::NOTHING, |a, r| a.union(r.1));
        if content.width() > 0.0 {
            self.zoom = (avail.width() / content.width()).clamp(1.0, 5.0);
            self.clamp_pan(avail);
            self.pan.y = -((content.height() * self.zoom - avail.height()) / 2.0).max(0.0); // start at the top
        }
    }

    // ---- ui ------------------------------------------------------------------------------

    pub fn ui(&mut self, ui: &mut egui::Ui) -> Vec<ReaderEvent> {
        let ctx = ui.ctx().clone();
        let now = ctx.input(|i| i.time);
        // Decode at the size pages are actually shown (window height x zoom), growing only.
        let shown_px = ui.max_rect().height() * ctx.pixels_per_point() * self.zoom.min(2.5);
        let wanted = ((shown_px / 512.0).ceil() * 512.0).clamp(1200.0, 4096.0) as u32;
        if wanted > self.decode_h {
            self.decode_h = wanted;
        }
        self.pump(&ctx);
        self.update_sound(now, &ctx);
        self.step_animations(now, &ctx);

        let avail = ui.max_rect();
        let painter = ui.painter_at(avail);
        painter.rect_filled(avail, 0.0, Color32::from_gray(12));

        let resp = ui.interact(avail, ui.scope_id().with("reader"), Sense::click_and_drag());
        self.handle_input(&ctx, &resp, avail, now);
        // Fit width holds across pages and option changes, which reset the zoom; pinching in from it doesn't.
        if self.fit_w && self.zoom <= 1.0 && self.turn.is_none() && self.slide.is_none() {
            self.fit_width(avail);
        }

        // ---- draw
        let (_, n) = self.spread_at(self.page);
        if let Some(turn) = &self.turn {
            self.draw_turn(&painter, avail, turn);
        } else if let Some(s) = &self.slide {
            let t = curl::ease((now - s.t0) as f32 / SLIDE_SECS);
            let dir = if s.forward != self.settings.rtl { -1.0 } else { 1.0 };
            let shift = vec2(dir * t * avail.width(), 0.0);
            for (i, r) in self.layout(avail, self.page) {
                self.paint_page(&painter, i, r.translate(shift));
            }
            for (i, r) in self.layout(avail, s.target) {
                self.paint_page(&painter, i, r.translate(shift - vec2(dir * avail.width(), 0.0)));
            }
        } else {
            for (i, r) in self.layout(avail, self.page) {
                self.paint_page(&painter, i, r);
            }
            if n == 2 && self.settings.shadow {
                // Gutter shading between facing pages. The side holding more pages curves deeper into
                // the spine, so its shadow is wider: unread side at the start, read side near the end.
                let rects = self.layout(avail, self.page);
                let spine = if self.settings.rtl { rects[0].1.left() } else { rects[0].1.right() };
                let (left_w, right_w) = gutter_widths(self.page, self.pages, self.settings.rtl);
                let g = Rect::from_min_max(pos2(spine - left_w, rects[0].1.top()), pos2(spine + right_w, rects[0].1.bottom()));
                let mut m = egui::Mesh::default();
                let dark = Color32::from_black_alpha(70);
                let clear = Color32::TRANSPARENT;
                m.colored_vertex(g.left_top(), clear);
                m.colored_vertex(pos2(spine, g.top()), dark);
                m.colored_vertex(g.right_top(), clear);
                m.colored_vertex(g.left_bottom(), clear);
                m.colored_vertex(pos2(spine, g.bottom()), dark);
                m.colored_vertex(g.right_bottom(), clear);
                for (a, b, c) in [(0, 1, 4), (0, 4, 3), (1, 2, 5), (1, 5, 4)] {
                    m.add_triangle(a, b, c);
                }
                painter.add(egui::Shape::mesh(m));
            }
        }

        if self.settings.ambience != Ambience::Off {
            let pages = self.layout(avail, self.page).iter().fold(Rect::NOTHING, |a, r| a.union(r.1));
            ambient::paint(&painter, pages, self.settings.ambience, now);
            ctx.request_repaint_after(std::time::Duration::from_millis(33)); // ~30 fps is plenty for drifting light
        }

        if self.hint {
            self.paint_hint(&painter, avail);
        }
        // Bars hide while reading; hovering near the top/bottom edge shows them.
        if self.bars_until < 0.0 {
            self.bars_until = now + 2.5; // show briefly when a comic opens
        }
        let near_edge = ctx.input(|i| i.pointer.hover_pos()).is_some_and(|p| {
            avail.contains(p) && (p.y < avail.top() + self.bar_h.0 + 12.0 || p.y > avail.bottom() - self.bar_h.1 - 12.0)
        });
        if near_edge && !ctx.input(|i| i.any_touches()) {
            self.bars_until = self.bars_until.max(now + 1.0);
        }
        let before = self.settings.encode();
        if self.toolbar || now < self.bars_until {
            self.toolbar_ui(&ctx, avail);
            if !self.toolbar {
                ctx.request_repaint_after(std::time::Duration::from_secs_f64((self.bars_until - now).max(0.05)));
            }
        }
        // Drawn apart from the bars, which may hide while it is open.
        if self.sheet {
            self.options_sheet(&ctx);
        }
        if before != self.settings.encode() {
            self.turn = None;
            self.slide = None;
            (self.zoom, self.pan) = (1.0, Vec2::ZERO);
            self.page = self.spread_at(self.page).0;
            self.events.push(ReaderEvent::SettingsChanged(self.settings));
        }
        std::mem::take(&mut self.events)
    }

    fn draw_turn(&self, painter: &egui::Painter, avail: Rect, turn: &Turn) {
        let mut leaf = self.leaf_rect(avail);
        let (mut corner, mut pointer) = (turn.corner, turn.pointer);
        // Reading order: [1] is the leaf, [0] the page beside it (mirrored on screen right-to-left).
        let cur = self.layout(avail, self.page);
        let (base_pages, leaf_front, leaf_back): (Vec<(usize, Rect)>, usize, Option<usize>) = if turn.fold_left {
            let next = self.layout(avail, self.spread_toward(true).unwrap_or(self.page));
            match self.settings.mode {
                Mode::Single => (vec![next[0]], cur[0].0, None),
                _ => (vec![(cur[0].0, cur[0].1), (next[1].0, leaf)], cur[1].0, Some(next[0].0)),
            }
        } else {
            let prev_start = self.spread_toward(false).unwrap_or(self.page);
            let prev = self.layout(avail, prev_start);
            match self.settings.mode {
                Mode::Single => {
                    // The returning page curls in at its own size (a wide spread among single pages):
                    // the turn runs in the current page's units, so scale it onto that page's rect.
                    let s = prev[0].1.size() / leaf.size();
                    (corner, pointer, leaf) = (corner * s, pointer * s, prev[0].1);
                    (vec![cur[0]], prev[0].0, None)
                }
                _ => (vec![(prev[0].0, cur[0].1), (cur[1].0, leaf)], prev[1].0, Some(cur[0].0)),
            }
        };
        for (i, r) in &base_pages {
            self.paint_page(painter, *i, *r);
        }
        let (Some(front), back) = (self.textures.get(&leaf_front), leaf_back.and_then(|b| self.textures.get(&b))) else {
            return;
        };
        let leaf_spec = curl::Leaf { rect: leaf, front: front.id(), back: back.map(|t| t.id()), mirror: self.settings.rtl };
        curl::paint(painter, &leaf_spec, corner, pointer);
    }

    fn handle_input(&mut self, ctx: &egui::Context, resp: &egui::Response, avail: Rect, now: f64) {
        let rtl = self.settings.rtl;
        // The first tap or key only puts the tap-zone hint away.
        if self.hint {
            let key = ctx.input(|i| i.events.iter().any(|e| matches!(e, egui::Event::Key { pressed: true, .. })));
            if key || resp.clicked() || resp.secondary_clicked() || resp.drag_stopped() {
                self.hint = false;
            }
            return;
        }
        // Keyboard
        let (next_key, prev_key) = if rtl { (Key::ArrowLeft, Key::ArrowRight) } else { (Key::ArrowRight, Key::ArrowLeft) };
        let keys = ctx.input(|i| {
            (
                i.key_pressed(next_key) || i.key_pressed(Key::PageDown) || i.key_pressed(Key::Space),
                i.key_pressed(prev_key) || i.key_pressed(Key::PageUp),
                i.key_pressed(Key::Home),
                i.key_pressed(Key::End),
                i.key_pressed(Key::Escape),
                i.key_pressed(Key::BrowserBack),
                i.viewport().fullscreen.unwrap_or(false),
            )
        });
        let (next, prev, home, end, esc, back, fullscreen) = keys;
        // Escape/Back with the options sheet or a menu open closes that, not the reader.
        let free = ctx.memory(|m| m.top_modal_layer().is_none()) && !egui::Popup::is_any_open(ctx);
        if next {
            self.turn(true, now, avail);
        }
        if prev {
            self.turn(false, now, avail);
        }
        if home {
            self.jump(0, now);
        }
        if end {
            self.jump(self.pages.saturating_sub(1), now);
        }
        if back && free {
            self.events.push(ReaderEvent::Close);
        }
        if esc && free {
            if fullscreen {
                ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(false));
            } else {
                self.toggle_bars(now);
            }
        }
        if resp.secondary_clicked() {
            self.toggle_bars(now);
        }

        // Pinch (touch) or ctrl+wheel zoom.
        let (zoom_delta, scroll, multi) = ctx.input(|i| (i.zoom_delta(), i.smooth_scroll_delta(), i.multi_touch()));
        if (zoom_delta - 1.0).abs() > 1e-3 && resp.hovered() || multi.is_some() {
            let at = multi.map(|m| m.center_pos).or(resp.hover_pos()).unwrap_or(avail.center());
            if (zoom_delta - 1.0).abs() > 1e-3 {
                self.zoom_at(avail, at, self.zoom * zoom_delta);
            }
            if let Some(m) = multi
                && self.zoom > 1.01
            {
                self.pan -= m.translation_delta;
                self.clamp_pan(avail);
            }
        }
        if multi.is_some() && !self.pinch {
            self.pinch = true;
            self.drag_dx = 0.0;
            if self.turn.as_ref().is_some_and(|t| t.anim.is_none()) {
                self.turn = None; // the first finger had started a curl
            }
        }
        // Still set on the frame the last finger lifts, so that release isn't taken as a tap or a swipe.
        let pinching = self.pinch;
        if multi.is_none() && !ctx.input(|i| i.pointer.any_down()) {
            self.pinch = false;
        }
        let zoomed = self.zoom > 1.01;
        let busy = self.turn.as_ref().is_some_and(|t| t.anim.is_some())
            || self.slide.is_some();

        // Wheel: pan when zoomed, otherwise turn pages.
        if resp.hovered() && (zoom_delta - 1.0).abs() <= 1e-3 {
            if zoomed {
                self.pan -= scroll;
                self.clamp_pan(avail);
            } else if scroll.y != 0.0 && !busy {
                self.wheel_acc += scroll.y;
                if self.wheel_acc.abs() > 60.0 {
                    self.turn(self.wheel_acc < 0.0, now, avail);
                    self.wheel_acc = 0.0;
                }
            }
        }

        if pinching {
            // One finger left after a pinch: keep panning the zoomed page (two fingers pan through `multi`).
            if zoomed && multi.is_none() && resp.dragged() {
                self.pan -= resp.drag_delta();
                self.clamp_pan(avail);
            }
            return;
        }

        let press = ctx.input(|i| i.pointer.press_origin());
        // Taps: outer thirds turn, centre toggles toolbar, double-tap in centre zooms.
        if resp.double_clicked()
            && let Some(pos) = resp.interact_pointer_pos()
            && (pos.x - avail.center().x).abs() < avail.width() / 6.0
        {
            if zoomed {
                self.zoom = 1.0;
                self.pan = Vec2::ZERO;
            } else {
                self.zoom_at(avail, pos, 2.5);
            }
        } else if resp.clicked()
            && let Some(pos) = resp.interact_pointer_pos()
        {
            let third = avail.width() / 3.0;
            if pos.x < avail.left() + third && !zoomed {
                self.turn(rtl, now, avail);
            } else if pos.x > avail.right() - third && !zoomed {
                self.turn(!rtl, now, avail);
            } else {
                self.toggle_bars(now);
            }
        }

        // Drags: pan when zoomed; otherwise curl the page (or swipe for slide/none).
        if zoomed {
            if resp.dragged() {
                self.pan -= resp.drag_delta();
                self.clamp_pan(avail);
            }
            return;
        }
        if busy {
            return;
        }
        if let Some(d) = resp.total_drag_delta() {
            self.drag_dx = d.x;
        }
        let leaf = self.leaf_rect(avail);
        if resp.drag_started()
            && let Some(pos) = press
        {
            let local = curl::local_of(leaf, pos, rtl);
            // Like a printed book: drag left folds the right page over, drag right brings the left one back
            // (next/previous left-to-right, the other way round right-to-left). The whole drag so far decides.
            let fold_left = resp.total_drag_delta().map_or(local.x > 0.0, |d| (d.x < 0.0) != rtl);
            // The curl follows the finger when the grabbed page is the one that folds; other drags turn on release.
            if fold_left == (local.x > 0.0) && self.curl_ok(fold_left) {
                // Near a corner: curl that corner. Elsewhere on the edge: turn the whole edge.
                let h = leaf.height();
                let y = local.y.clamp(0.0, h);
                let corner_y = if y < h * 0.2 { 0.0 } else if y > h * 0.8 { h } else { y };
                let corner = vec2(leaf.width(), corner_y);
                self.turn = Some(Turn { fold_left, corner, pointer: if fold_left { corner } else { vec2(-leaf.width(), corner.y) }, anim: None });
            }
        }
        if let Some(turn) = &mut self.turn
            && turn.anim.is_none()
        {
            if let Some(pos) = resp.interact_pointer_pos() {
                let local = curl::local_of(leaf, pos, rtl);
                let corner_grab = turn.corner.y == 0.0 || turn.corner.y == leaf.height();
                // Edge grabs follow the finger vertically only a little, keeping the fold upright.
                let y = if corner_grab && turn.fold_left { local.y } else { turn.corner.y + (local.y - turn.corner.y) * 0.3 };
                let x = if turn.fold_left { local.x } else { local.x.min(leaf.width()) };
                turn.pointer = vec2(x, y);
            }
            if resp.drag_stopped() {
                self.release_turn(now, leaf.width());
            }
            ctx.request_repaint();
        } else if resp.drag_stopped() {
            let dx = std::mem::take(&mut self.drag_dx);
            if dx.abs() > 40.0 {
                self.turn((dx < 0.0) != rtl, now, avail);
            }
        }
    }

    /// Show the bars if hidden (pinned until toggled again), else hide them.
    fn toggle_bars(&mut self, now: f64) {
        self.toolbar = !(self.toolbar || now < self.bars_until);
        self.bars_until = 0.0;
    }

    /// "Page 3 of 20", "Page 2–3 of 20" for a spread; without "Page" when `short`.
    fn page_label(&self, short: bool) -> String {
        let (s, n) = self.spread_at(self.page);
        let pages = if n == 2 { format!("{}–{}", s + 1, s + 2) } else { (s + 1).to_string() };
        format!("{}{pages} of {}", if short { "" } else { "Page " }, self.pages)
    }

    /// Where taps go: the three zones, mirrored right to left, until the first tap.
    fn paint_hint(&self, painter: &egui::Painter, avail: Rect) {
        use crate::theme;
        painter.rect_filled(avail, 0.0, theme::SCRIM);
        let third = avail.width() / 3.0;
        let (left, right) = if self.settings.rtl { ("‹ Next", "Previous ›") } else { ("‹ Previous", "Next ›") };
        for (i, label) in [left, "Menu", right].into_iter().enumerate() {
            let x = avail.left() + third * i as f32;
            if i > 0 {
                painter.line_segment([pos2(x, avail.top()), pos2(x, avail.bottom())], egui::Stroke::new(1.0, theme::LINE));
            }
            painter.text(pos2(x + third / 2.0, avail.center().y), egui::Align2::CENTER_CENTER, label, egui::FontId::proportional(theme::HEADING), theme::TEXT);
        }
        let at = avail.center() + vec2(0.0, 48.0);
        painter.text(at, egui::Align2::CENTER_TOP, "Tap anywhere to start", egui::FontId::proportional(theme::BODY), theme::WEAK);
    }

    fn toolbar_ui(&mut self, ctx: &egui::Context, avail: Rect) {
        use crate::theme;
        let narrow = crate::compact(ctx) || avail.width() < 700.0;
        let top = egui::Area::new(egui::Id::unique("reader_top"))
            .fixed_pos(avail.left_top())
            .order(egui::Order::Middle) // under the full-page sheets
            .show(ctx, |ui| {
                egui::Frame::new().fill(theme::SCRIM).inner_margin(8.0).show(ui, |ui| {
                    ui.set_width(avail.width() - 16.0);
                    ui.horizontal(|ui| {
                        ui.set_min_height(crate::sortbar::ICON);
                        let back = if narrow { crate::sortbar::icon_button(ui, "‹") } else { ui.button(format!("‹ {}", self.back)) };
                        if back.clicked() {
                            self.events.push(ReaderEvent::Close);
                        }
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            crate::sortbar::activity_button(ui);
                            if crate::sortbar::icon_button(ui, "⚙").on_hover_text("Reader options").clicked() {
                                self.sheet = true;
                            }
                            ui.label(egui::RichText::new(self.page_label(narrow)).color(theme::WEAK));
                            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                                ui.add(egui::Label::new(egui::RichText::new(&self.title).strong().color(theme::TEXT)).truncate());
                            });
                        });
                    });
                });
            });
        let [prev, next] = self.issues.clone();
        // Right to left the book runs the other way: the next issue on the left, page 1 at the slider's right end.
        let rtl = self.settings.rtl;
        let (left, right) = if rtl { (next.map(|n| (n, "Next issue")), prev.map(|p| (p, "Previous issue"))) } else { (prev.map(|p| (p, "Previous issue")), next.map(|n| (n, "Next issue"))) };
        let bottom = egui::Area::new(egui::Id::unique("reader_bottom"))
            .pivot(egui::Align2::LEFT_BOTTOM)
            .fixed_pos(avail.left_bottom())
            .order(egui::Order::Middle) // under the full-page sheets
            .show(ctx, |ui| {
                egui::Frame::new().fill(theme::SCRIM).inner_margin(8.0).show(ui, |ui| {
                    ui.set_width(avail.width() - 16.0);
                    ui.horizontal(|ui| {
                        if let Some(((id, label), hint)) = left
                            && ui.button(format!("‹ {label}")).on_hover_text(hint).clicked()
                        {
                            self.events.push(ReaderEvent::Open(id));
                        }
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if let Some(((id, label), hint)) = right
                                && ui.button(format!("{label} ›")).on_hover_text(hint).clicked()
                            {
                                self.events.push(ReaderEvent::Open(id));
                            }
                            ui.label(egui::RichText::new(self.page_label(true)).color(theme::TEXT));
                            let mut p = self.page + 1;
                            ui.spacing_mut().slider_width = (ui.available_width() - 8.0).max(60.0);
                            if ui.add(egui::Slider::new(&mut p, if rtl { self.pages.max(1)..=1 } else { 1..=self.pages.max(1) }).show_value(false)).changed() {
                                self.jump(p - 1, ctx.input(|i| i.time));
                            }
                        });
                    });
                });
            });
        self.bar_h = (top.response.rect.height(), bottom.response.rect.height());
    }

    /// Reader options on a page of their own, on every layout.
    fn options_sheet(&mut self, ctx: &egui::Context) {
        let fit_before = self.fit_w;
        let page = crate::sortbar::page(ctx, egui::Id::unique("reader_options"), "Reader options", |ui| {
            options_ui(ui, &mut self.settings, Some(&mut self.fit_w));
            if !crate::MOBILE {
                let fs = ctx.input(|i| i.viewport().fullscreen.unwrap_or(false));
                if ui.button(if fs { "Exit full screen" } else { "Full screen" }).on_hover_text("F11").clicked() {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(!fs));
                }
            }
        });
        if self.fit_w != fit_before {
            (self.zoom, self.pan) = (1.0, Vec2::ZERO);
        }
        if page.closed {
            self.sheet = false;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gutter_shadow_leans_to_the_thicker_side() {
        let (l, r) = gutter_widths(0, 100, false);
        assert!(r > l, "start: unread pages on the right");
        assert_eq!(gutter_widths(0, 100, true), (r, l), "right-to-left mirrors");
        let (l, r) = gutter_widths(98, 100, false);
        assert!(l > r, "end: read pages on the left");
    }

    #[test]
    fn settings_round_trip() {
        let s = ReaderSettings { mode: Mode::DualCover, rtl: true, anim: Anim::Slide, shadow: false, ambience: Ambience::Woods, sound: true, page_sound: false };
        let d = ReaderSettings::decode(&s.encode());
        assert_eq!((d.mode, d.rtl, d.anim, d.shadow, d.ambience, d.sound, d.page_sound), (s.mode, s.rtl, s.anim, s.shadow, s.ambience, s.sound, s.page_sound));
        assert!(ReaderSettings::decode("Dual,true,Curl").shadow, "older saved settings keep the shadow");
    }

    /// Drives a real reader with egui input events, frame by frame, on a 1200x800 window.
    struct Harness {
        ctx: egui::Context,
        r: Reader,
        t: f64,
    }

    impl Harness {
        fn new(settings: ReaderSettings) -> Harness {
            use std::io::Write;
            let path = std::env::temp_dir().join(format!("comicreader_turns_{}.cbz", std::process::id()));
            let mut w = zip::ZipWriter::new(std::fs::File::create(&path).unwrap());
            let mut png = Vec::new();
            image::RgbaImage::new(2, 3).write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).unwrap();
            for i in 0..9 {
                w.start_file(format!("{i:02}.png"), zip::write::SimpleFileOptions::default()).unwrap();
                w.write_all(&png).unwrap();
            }
            w.finish().unwrap();
            let ctx = egui::Context::default();
            let r = Reader::open(&ctx, 1, "Test".into(), path, 0, settings).unwrap();
            let mut h = Harness { ctx, r, t: 0.0 };
            h.idle(3.0); // past the bars shown on opening
            h
        }

        fn frame(&mut self, events: Vec<egui::Event>) {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1200.0, 800.0))),
                time: Some(self.t),
                events,
                ..Default::default()
            };
            self.t += 0.05;
            let r = &mut self.r;
            let mut out = self.ctx.run_ui(input, |ui| {
                r.ui(ui);
            });
            out.textures_delta.clear();
        }

        /// Frames with no input for `secs`: animations finish, a tap isn't taken as half a double-tap.
        fn idle(&mut self, secs: f64) {
            for _ in 0..(secs / 0.05) as usize {
                self.frame(vec![]);
            }
        }

        fn key(&mut self, key: Key) {
            let ev = |pressed| egui::Event::Key { key, physical_key: None, pressed, repeat: false, modifiers: Default::default() };
            self.frame(vec![ev(true)]);
            self.frame(vec![ev(false)]);
            self.idle(1.0);
        }

        fn button(pos: Pos2, pressed: bool) -> egui::Event {
            egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() }
        }

        /// A tap (or click) at `x`, halfway down.
        fn tap(&mut self, x: f32) {
            let p = pos2(x, 400.0);
            self.frame(vec![egui::Event::PointerMoved(p), Self::button(p, true)]);
            self.frame(vec![Self::button(p, false)]);
            self.idle(1.0);
        }

        /// A finger or mouse drag from `from` to `to` (x), in steps.
        fn swipe(&mut self, from: f32, to: f32) {
            let at = |x: f32| pos2(x, 400.0);
            self.frame(vec![egui::Event::PointerMoved(at(from)), Self::button(at(from), true)]);
            for k in 1..=8 {
                self.frame(vec![egui::Event::PointerMoved(at(from + (to - from) * k as f32 / 8.0))]);
            }
            self.frame(vec![Self::button(at(to), false)]);
            self.frame(vec![egui::Event::PointerGone]);
            self.idle(1.0);
        }

        /// One wheel notch down (`down`) or up, over the page.
        fn wheel(&mut self, down: bool) {
            self.frame(vec![egui::Event::PointerMoved(pos2(600.0, 400.0))]);
            self.frame(vec![egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: vec2(0.0, if down { -120.0 } else { 120.0 }),
                phase: egui::TouchPhase::Move,
                source: egui::MouseWheelSource::Unknown,
                modifiers: Default::default(),
            }]);
            self.idle(1.0);
        }
    }

    /// Every way of turning (keys, taps, wheel, swipe) goes forward and back the right way for each layout,
    /// reading direction and page-turn animation.
    #[test]
    fn every_input_turns_the_right_way() {
        for mode in [Mode::Single, Mode::Dual, Mode::DualCover] {
            // Where the first forward turn lands: the next spread.
            let next = match mode {
                Mode::Single | Mode::DualCover => 1,
                Mode::Dual => 2,
            };
            for rtl in [false, true] {
                for anim in [Anim::None, Anim::Slide, Anim::Curl] {
                    let case = format!("{mode:?} {} {anim:?}", if rtl { "rtl" } else { "ltr" });
                    let mut h = Harness::new(ReaderSettings { mode, rtl, anim, shadow: true, ambience: Ambience::Off, sound: false, page_sound: false });
                    let turns = |what: &str, h: &mut Harness, forward: &dyn Fn(&mut Harness), back: &dyn Fn(&mut Harness)| {
                        forward(h);
                        assert_eq!(h.r.page, next, "{case}: {what} forward");
                        forward(h);
                        assert!(h.r.page > next, "{case}: {what} forward again");
                        back(h);
                        assert_eq!(h.r.page, next, "{case}: {what} back");
                        back(h);
                        assert_eq!(h.r.page, 0, "{case}: {what} back to the start");
                    };
                    // Reading right to left, the next page is to the left: left arrow, left third, swipe right.
                    let (next_key, prev_key) = if rtl { (Key::ArrowLeft, Key::ArrowRight) } else { (Key::ArrowRight, Key::ArrowLeft) };
                    turns("arrow keys", &mut h, &|h| h.key(next_key), &|h| h.key(prev_key));
                    turns("space / page up", &mut h, &|h| h.key(Key::Space), &|h| h.key(Key::PageUp));
                    turns("page down / page up", &mut h, &|h| h.key(Key::PageDown), &|h| h.key(Key::PageUp));
                    let (next_x, prev_x) = if rtl { (100.0, 1100.0) } else { (1100.0, 100.0) };
                    turns("taps", &mut h, &|h| h.tap(next_x), &|h| h.tap(prev_x));
                    turns("wheel", &mut h, &|h| h.wheel(true), &|h| h.wheel(false));
                    // Swipe the next page in from its side: right to left reading left to right.
                    turns("swipes", &mut h, &|h| h.swipe(next_x, prev_x), &|h| h.swipe(prev_x, next_x));
                    h.key(Key::End);
                    assert_eq!(h.r.spread_at(h.r.page), h.r.spread_at(8), "{case}: End");
                    h.key(Key::Home);
                    assert_eq!(h.r.page, 0, "{case}: Home");
                }
            }
        }
    }

    /// The bars' ⚙ opens the options over the bars without turning the page, again and again.
    #[test]
    fn options_cover_the_bars() {
        let mut h = Harness::new(ReaderSettings { mode: Mode::Single, rtl: false, anim: Anim::None, shadow: true, ambience: Ambience::Off, sound: false, page_sound: false });
        h.r.hint = false;
        h.r.toolbar = true;
        h.idle(0.5);
        for _ in 0..3 {
            let gear = pos2(1116.0, 30.0);
            h.frame(vec![egui::Event::PointerMoved(gear), Harness::button(gear, true)]);
            h.frame(vec![Harness::button(gear, false)]);
            h.idle(1.0);
            assert!(h.r.sheet, "opens");
            assert_eq!(h.r.page, 0, "the page stays");
            // The bars hide, then the pointer near the edge brings them back while the options are open.
            h.r.toolbar = false;
            h.frame(vec![egui::Event::PointerGone]);
            h.idle(3.0);
            h.frame(vec![egui::Event::PointerMoved(gear)]);
            h.idle(0.5);
            for at in [pos2(60.0, 30.0), gear, pos2(600.0, 780.0)] {
                assert_eq!(h.ctx.layer_id_at(at).map(|l| l.id), Some(egui::Id::unique("reader_options")), "on top at {at:?}");
            }
            h.key(Key::Escape);
            assert!(!h.r.sheet, "closes");
            h.r.toolbar = true;
            h.idle(0.5);
        }
    }

    /// One sound per turn, whatever turns the page; none at the ends of the book or with the sound off.
    #[test]
    fn every_turn_makes_one_sound() {
        for anim in [Anim::None, Anim::Slide, Anim::Curl] {
            let mut h = Harness::new(ReaderSettings { mode: Mode::Single, rtl: false, anim, shadow: true, ambience: Ambience::Off, sound: false, page_sound: false });
            h.key(Key::ArrowRight);
            assert_eq!((h.r.page, h.r.flips), (1, 0), "{anim:?}: off");
            h.r.sound_failed = true; // no audio device needed
            h.r.settings.page_sound = true;
            let mut turns = 0;
            for (what, act, page) in [
                ("key", &(|h: &mut Harness| h.key(Key::ArrowRight)) as &dyn Fn(&mut Harness), 2),
                ("tap", &|h| h.tap(1100.0), 3),
                ("swipe", &|h| h.swipe(1100.0, 100.0), 4),
                ("back", &|h| h.key(Key::ArrowLeft), 3),
                ("home", &|h| h.key(Key::Home), 0),
            ] {
                act(&mut h);
                turns += 1;
                assert_eq!((h.r.page, h.r.flips), (page, turns), "{anim:?}: {what}");
            }
            h.key(Key::ArrowLeft);
            h.key(Key::Home);
            assert_eq!(h.r.flips, turns, "{anim:?}: already at the start");
        }
    }

    #[test]
    fn spreads_dont_curl_onto_single_pages() {
        let (page, spread) = (1124.0 / 1600.0, 2133.0 / 1519.0);
        assert!(similar_aspect(page, 1100.0 / 1600.0), "small differences between scans still curl");
        assert!(!similar_aspect(page, spread));
        assert!(!similar_aspect(spread, page));
    }
}

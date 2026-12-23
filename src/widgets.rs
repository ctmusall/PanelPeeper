//! Pieces drawn the same way on every screen: cover cards, list rows, inline confirmations and empty states.

use crate::status::{FileStatus, ReadStatus};
use crate::theme;
use egui::{Color32, FontId, Rect, RichText, Sense, Stroke, Vec2, pos2, vec2};

/// A grid card on wide windows, and the height of its cover; [`crate::sortbar::scaled_card`] fits it to phones.
pub const CARD: Vec2 = vec2(176.0, 308.0);
pub const COVER_H: f32 = 258.0;
/// List row thumbnail.
pub const THUMB: Vec2 = vec2(40.0, 60.0);

/// A cover scaled into `rect`, on a placeholder until it loads.
pub fn paint_cover(painter: &egui::Painter, rect: Rect, tex: Option<&egui::TextureHandle>) {
    painter.rect_filled(rect, 4.0, theme::RAISED);
    if let Some(tex) = tex {
        let s = tex.size_vec2();
        let scale = (rect.width() / s.x).min(rect.height() / s.y);
        painter.image(tex.id(), Rect::from_center_size(rect.center(), s * scale), Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
    }
}

/// What a [`cover_card`] shows over and under its cover.
#[derive(Default)]
pub struct Card<'a> {
    pub title: &'a str,
    /// Second line under the title; without it the title gets two lines.
    pub subtitle: &'a str,
    /// Top-left badge: text and fill.
    pub status: Option<(&'a str, Color32)>,
    /// Top-right check mark.
    pub read: bool,
    /// Bottom-left kind badge (unless the pull pill is there): a row of books (a series) instead of an open book.
    pub series: bool,
    /// Reading progress along the bottom edge, 0 to 1.
    pub progress: Option<f32>,
    /// Gold outline: a pulled series.
    pub pulled: bool,
    /// A second card edge behind the cover, for groups and series.
    pub stacked: bool,
    /// "Pull" / "Pulled" pill at the bottom left: (id, pulled, looking the series up).
    pub pill: Option<(egui::Id, bool, bool)>,
    /// Text on the cover while there is no image.
    pub placeholder: &'a str,
    /// Round next-step button at the bottom right (see [`next_step`]).
    pub state: Option<&'a FileStatus>,
}

/// A cover card in a grid. Returns the card's response (click, context menu, hover text are the caller's),
/// whether the pull pill was clicked, and the state button's step if it was clicked. Badge slots: status top-left,
/// read top-right, kind or pull pill bottom-left, state button bottom-right, progress along the bottom.
pub fn cover_card(ui: &mut egui::Ui, tex: Option<&egui::TextureHandle>, card: &Card) -> (egui::Response, bool, Option<Next>) {
    let (size, cover_h) = crate::sortbar::scaled_card(ui.ctx(), CARD, COVER_H);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    if !ui.is_rect_visible(rect) {
        return (resp, false, None);
    }
    let cover = Rect::from_min_size(rect.min, vec2(size.x, cover_h));
    // Taller than the card: the stacked edge peeks out above it.
    let painter = ui.painter_at(rect.expand2(vec2(0.0, 6.0)));
    if card.stacked {
        painter.rect_filled(cover.translate(vec2(4.0, -4.0)), 4.0, theme::HI);
    }
    paint_cover(&painter, cover, tex);
    if tex.is_none() && !card.placeholder.is_empty() {
        painter.text(cover.center(), egui::Align2::CENTER_CENTER, card.placeholder, FontId::proportional(theme::SMALL), theme::WEAK);
    }
    if let Some((text, fill)) = card.status {
        badge(&painter, cover.left_top() + vec2(6.0, 6.0), text, fill);
    }
    if card.read {
        let c = cover.right_top() + vec2(-16.0, 16.0);
        painter.circle_filled(c, 10.0, theme::SCRIM);
        painter.add(egui::Shape::line(vec![c + vec2(-4.5, 0.0), c + vec2(-1.5, 3.5), c + vec2(4.5, -3.5)], Stroke::new(2.0, theme::TEXT)));
    }
    if card.pill.is_none() {
        kind_badge(&painter, cover, card.series);
    }
    if let Some(frac) = card.progress {
        let bar = Rect::from_min_size(cover.left_bottom() - vec2(0.0, 4.0), vec2(size.x, 4.0));
        painter.rect_filled(bar, 0.0, theme::SCRIM);
        painter.rect_filled(Rect::from_min_size(bar.min, vec2(size.x * frac.clamp(0.0, 1.0), 4.0)), 0.0, theme::ACCENT);
    }
    if card.pulled {
        painter.rect_stroke(cover, 4.0, Stroke::new(2.0, theme::PULLED), egui::StrokeKind::Inside);
    } else if resp.hovered() {
        painter.rect_stroke(cover, 4.0, Stroke::new(2.0, theme::ACCENT), egui::StrokeKind::Inside);
    }

    let text = Rect::from_min_max(pos2(rect.left(), cover.bottom() + 4.0), rect.max);
    let p = painter.with_clip_rect(text);
    let line = |s: &str, size: f32, color: Color32, rows: usize| {
        let mut job = egui::text::LayoutJob::simple(s.to_owned(), FontId::proportional(size), color, rect.width());
        job.wrap.max_rows = rows;
        p.layout_job(job)
    };
    let title = line(card.title, theme::BODY, ui.visuals().strong_text_color(), if card.subtitle.is_empty() { 2 } else { 1 });
    let h = title.size().y;
    p.galley(text.min, title, theme::TEXT);
    if !card.subtitle.is_empty() {
        p.galley(text.min + vec2(0.0, h + 2.0), line(card.subtitle, theme::SMALL, theme::WEAK, 1), theme::WEAK);
    }

    let mut pill_clicked = false;
    if let Some((id, on, busy)) = card.pill {
        let label = if on { "Pulled" } else { "Pull" };
        let font = FontId::proportional(theme::SMALL);
        let w = painter.layout_no_wrap(label.to_owned(), font.clone(), theme::TEXT).size().x + 20.0;
        let r = Rect::from_min_size(cover.left_bottom() + vec2(6.0, -30.0), vec2(w, 24.0));
        let b = ui.interact(r, id, if busy { Sense::hover() } else { Sense::click() });
        let (fill, ink) = match (on, busy) {
            (true, _) => (theme::PULLED, theme::INK_DARK),
            (false, true) => (theme::SCRIM, theme::WEAK),
            (false, false) if b.hovered() => (theme::HI, theme::PULLED),
            (false, false) => (theme::SCRIM, theme::PULLED),
        };
        painter.rect(r, 12.0, fill, Stroke::new(1.0, theme::PULLED.gamma_multiply(0.5)), egui::StrokeKind::Inside);
        painter.text(r.center(), egui::Align2::CENTER_CENTER, label, font, ink);
        pill_clicked = !busy && b.on_hover_text(if on { crate::pulls::UNPULL_HINT } else { crate::pulls::PULL_HINT }).clicked();
    }

    let mut step = None;
    if let Some(status) = card.state
        && let Some(next) = next_step(status)
    {
        let r = Rect::from_center_size(cover.right_bottom() + vec2(-20.0, -22.0), vec2(28.0, 28.0));
        let b = ui.interact(r, resp.id.with("state"), Sense::click());
        let fill = match status {
            FileStatus::Failed(_) => theme::FAILED,
            _ if b.hovered() => theme::HI,
            _ => theme::SCRIM,
        };
        painter.circle_filled(r.center(), 14.0, fill);
        paint_icon(&painter, r.center(), 6.0, icon(status, next), theme::TEXT);
        if b.on_hover_text(next.label()).clicked() {
            step = Some(next);
        }
    }
    (resp, pill_clicked, step)
}

/// What a state button does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Next {
    Download,
    Cancel,
    Retry,
    Read,
    /// Toggle the want mark (upcoming issues, rows only).
    Want,
    /// Look a tracker issue up on its download site; nothing is downloaded until it's found.
    Find,
    /// Not on the download site: pick a file for it.
    AddFile,
}

impl Next {
    fn label(self) -> &'static str {
        match self {
            Next::Download => "Download",
            Next::Cancel => "Cancel",
            Next::Retry => "Retry",
            Next::Read => "Read",
            Next::Want => "Want",
            Next::Find => "Find",
            Next::AddFile => "Add file…",
        }
    }
}

/// The next step for an issue with this status; covers offer nothing for upcoming issues.
pub fn next_step(s: &FileStatus) -> Option<Next> {
    match s {
        FileStatus::OnDevice | FileStatus::OnNetwork => Some(Next::Read),
        FileStatus::Queued | FileStatus::Downloading(_) => Some(Next::Cancel),
        FileStatus::Failed(_) => Some(Next::Retry),
        FileStatus::NotDownloaded | FileStatus::Available(_) => Some(Next::Download),
        FileStatus::Findable => Some(Next::Find),
        // Phones have no file picker: look again instead.
        FileStatus::Unavailable(_) if cfg!(any(target_os = "android", target_os = "ios")) => Some(Next::Find),
        FileStatus::Unavailable(_) => Some(Next::AddFile),
        FileStatus::Upcoming => None,
    }
}

#[derive(Clone, Copy)]
enum Icon {
    Down,
    Play,
    /// A progress ring (0 to 1) around a cross.
    Cancel(f32),
    Retry,
    Star,
    Find,
    Plus,
}

fn icon(s: &FileStatus, next: Next) -> Icon {
    match (next, s) {
        (Next::Cancel, FileStatus::Downloading(f)) => Icon::Cancel(*f),
        (Next::Cancel, _) => Icon::Cancel(0.0),
        (Next::Download, _) => Icon::Down,
        (Next::Retry, _) => Icon::Retry,
        (Next::Read, _) => Icon::Play,
        (Next::Want, _) => Icon::Star,
        (Next::Find, _) => Icon::Find,
        (Next::AddFile, _) => Icon::Plus,
    }
}

/// Points along a circle from angle `a` to `b` (radians, 0 = right, clockwise on screen).
fn arc(c: egui::Pos2, r: f32, a: f32, b: f32) -> Vec<egui::Pos2> {
    (0..=24).map(|i| a + (b - a) * i as f32 / 24.0).map(|t| c + r * vec2(t.cos(), t.sin())).collect()
}

/// Line icons drawn with shapes (no font glyphs); `r` is half their size.
fn paint_icon(p: &egui::Painter, c: egui::Pos2, r: f32, icon: Icon, color: Color32) {
    let s = Stroke::new(1.8, color);
    let top = -std::f32::consts::FRAC_PI_2;
    match icon {
        Icon::Down => {
            p.line_segment([c + vec2(0.0, -r), c + vec2(0.0, r * 0.4)], s);
            p.add(egui::Shape::line(vec![c + vec2(-r * 0.6, -r * 0.15), c + vec2(0.0, r * 0.45), c + vec2(r * 0.6, -r * 0.15)], s));
            p.line_segment([c + vec2(-r * 0.8, r), c + vec2(r * 0.8, r)], s);
        }
        Icon::Play => {
            let tri = vec![c + vec2(-r * 0.5, -r * 0.8), c + vec2(r * 0.8, 0.0), c + vec2(-r * 0.5, r * 0.8)];
            p.add(egui::Shape::convex_polygon(tri, color, Stroke::NONE));
        }
        Icon::Cancel(frac) => {
            let ring = r * 1.6;
            p.circle_stroke(c, ring, Stroke::new(2.5, Color32::from_white_alpha(64)));
            if frac > 0.0 {
                p.add(egui::Shape::line(arc(c, ring, top, top + std::f32::consts::TAU * frac.min(1.0)), Stroke::new(2.5, theme::ACCENT)));
            }
            let d = r * 0.55;
            p.line_segment([c + vec2(-d, -d), c + vec2(d, d)], s);
            p.line_segment([c + vec2(d, -d), c + vec2(-d, d)], s);
        }
        Icon::Retry => {
            p.add(egui::Shape::line(arc(c, r * 0.85, top, top + 5.0), s));
            let tip = c + vec2(0.0, -r * 0.85);
            p.add(egui::Shape::line(vec![tip + vec2(-r * 0.5, -r * 0.45), tip, tip + vec2(-r * 0.45, r * 0.5)], s));
        }
        Icon::Star => paint_star(p, c, r, color),
        Icon::Find => {
            p.circle_stroke(c + vec2(-r * 0.2, -r * 0.2), r * 0.6, s);
            p.line_segment([c + vec2(r * 0.25, r * 0.25), c + vec2(r * 0.9, r * 0.9)], s);
        }
        Icon::Plus => {
            p.line_segment([c + vec2(0.0, -r * 0.8), c + vec2(0.0, r * 0.8)], s);
            p.line_segment([c + vec2(-r * 0.8, 0.0), c + vec2(r * 0.8, 0.0)], s);
        }
    }
}

/// Filled five-point star, drawn as a triangle fan (the default font has no star glyph).
pub fn paint_star(painter: &egui::Painter, center: egui::Pos2, r: f32, color: Color32) {
    let mut mesh = egui::Mesh::default();
    mesh.colored_vertex(center, color);
    for k in 0..=10 {
        let angle = -std::f32::consts::FRAC_PI_2 + k as f32 * std::f32::consts::PI / 5.0;
        let radius = if k % 2 == 0 { r } else { r * 0.45 };
        mesh.colored_vertex(center + radius * vec2(angle.cos(), angle.sin()), color);
        if k > 0 {
            mesh.add_triangle(0, k, k + 1);
        }
    }
    painter.add(egui::Shape::mesh(mesh));
}

/// A list row's state button: Read / Continue, Download, a progress ring with cancel, Retry, or for upcoming
/// issues Want (`want`: Some(wanted now) where the want list applies). Returns the step when clicked.
pub fn state_pill(ui: &mut egui::Ui, s: &FileStatus, read: ReadStatus, want: Option<bool>) -> Option<Next> {
    let next = match (next_step(s), want) {
        (Some(n), _) => n,
        (None, Some(_)) => Next::Want,
        (None, None) => return None,
    };
    let text = match (next, s) {
        (Next::Read, _) if matches!(read, ReadStatus::Reading(_)) => "Continue".to_string(),
        (Next::Cancel, FileStatus::Downloading(f)) => format!("{:.0}%", f * 100.0),
        (Next::Cancel, _) => "Queued".into(),
        (Next::Want, _) if want == Some(true) => "Wanted".into(),
        (n, _) => n.label().into(),
    };
    // Quiet fills: a long list of rows each with a filled blue button drowned out the page's one primary button.
    let (fill, ink) = match next {
        Next::Download | Next::Find => (theme::RAISED, theme::ACCENT),
        Next::Retry => (theme::RAISED, theme::FAILED),
        Next::Want if want == Some(true) => (theme::PULLED, theme::INK_DARK),
        _ => (theme::RAISED, theme::TEXT),
    };
    let galley = ui.painter().layout_no_wrap(text, egui::TextStyle::Button.resolve(ui.style()), ink);
    let pad = ui.spacing().button_padding.x;
    let icon_r = 6.0;
    let size = vec2(pad * 2.0 + icon_r * 2.0 + 6.0 + galley.size().x, ui.spacing().interact_size.y);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    if ui.is_rect_visible(rect) {
        let stroke = Stroke::new(1.0, if resp.hovered() { theme::TEXT } else { theme::LINE });
        ui.painter().rect(rect, theme::RADIUS, fill, stroke, egui::StrokeKind::Inside);
        let c = pos2(rect.left() + pad + icon_r, rect.center().y);
        paint_icon(ui.painter(), c, if next == Next::Cancel { icon_r * 0.7 } else { icon_r }, icon(s, next), ink);
        ui.painter().galley(pos2(c.x + icon_r + 6.0, rect.center().y - galley.size().y / 2.0), galley, ink);
    }
    let hint = if next == Next::Cancel { "Cancel" } else { next.label() };
    resp.on_hover_text(hint).clicked().then_some(next)
}

/// The Activity button: a ring filled to the overall `progress` of the `count` active downloads, the count in a
/// badge, a down arrow inside. Highlighted while the Activity panel is `open`.
pub fn activity_button(ui: &mut egui::Ui, count: usize, progress: f32, open: bool) -> egui::Response {
    // As big as the icon buttons beside it, so they line up.
    let (rect, resp) = ui.allocate_exact_size(vec2(crate::sortbar::ICON, crate::sortbar::ICON), Sense::click());
    if ui.is_rect_visible(rect) {
        let p = ui.painter();
        if open || resp.hovered() {
            p.rect_filled(rect, theme::RADIUS, if open { theme::HI } else { theme::RAISED });
        }
        let c = rect.center();
        let r = 14.0;
        let busy = count > 0;
        p.circle_stroke(c, r, Stroke::new(2.0, if busy { Color32::from_white_alpha(64) } else { theme::LINE }));
        if busy && progress > 0.0 {
            let top = -std::f32::consts::FRAC_PI_2;
            p.add(egui::Shape::line(arc(c, r, top, top + std::f32::consts::TAU * progress.min(1.0)), Stroke::new(2.0, theme::ACCENT)));
        }
        paint_icon(p, c, 6.5, Icon::Down, if busy { theme::TEXT } else { theme::WEAK });
        if busy {
            let b = rect.right_top() + vec2(-6.0, 6.0);
            p.circle_filled(b, 7.0, theme::ACCENT);
            p.text(b, egui::Align2::CENTER_CENTER, count.min(99).to_string(), FontId::proportional(10.0), Color32::WHITE);
        }
    }
    resp.on_hover_text(if count > 0 { format!("Activity: {count} active") } else { "Activity".into() })
}

/// The main action of a page: a filled accent button.
pub fn primary(ui: &mut egui::Ui, label: &str) -> egui::Response {
    ui.add(egui::Button::new(RichText::new(label).color(Color32::WHITE)).fill(theme::ACCENT))
}

/// "n of m on device" with a bar filled in the On device colour, `width` wide.
pub fn meter(ui: &mut egui::Ui, on: usize, total: usize, width: f32) {
    let frac = if total > 0 { on as f32 / total as f32 } else { 0.0 };
    ui.add(egui::ProgressBar::new(frac).fill(theme::ON_DEVICE).desired_width(width).desired_height(6.0));
    ui.weak(format!("{on} of {total} on device"));
}

/// An on/off switch (label beside it is the caller's). The response is marked changed when flipped.
pub fn switch(ui: &mut egui::Ui, on: &mut bool) -> egui::Response {
    let (rect, mut resp) = ui.allocate_exact_size(vec2(44.0, ui.spacing().interact_size.y), Sense::click());
    if resp.clicked() {
        *on = !*on;
        resp.mark_changed();
    }
    if ui.is_rect_visible(rect) {
        let track = Rect::from_center_size(rect.center(), vec2(36.0, 20.0));
        let t = ui.ctx().animate_bool(resp.id, *on);
        let p = ui.painter();
        p.rect(track, 10.0, if *on { theme::ACCENT } else { theme::RAISED }, Stroke::new(1.0, if resp.hovered() { theme::TEXT } else { theme::LINE }), egui::StrokeKind::Inside);
        p.circle_filled(pos2(track.left() + 10.0 + 16.0 * t, track.center().y), 7.0, theme::TEXT);
    }
    resp
}

/// A small filled label on a cover.
fn badge(painter: &egui::Painter, at: egui::Pos2, text: &str, fill: Color32) {
    let g = painter.layout_no_wrap(text.to_owned(), FontId::proportional(theme::SMALL), theme::ink_on(fill));
    let r = Rect::from_min_size(at, vec2(g.size().x + 10.0, 20.0));
    painter.rect_filled(r, 4.0, fill);
    painter.galley(r.center() - g.size() / 2.0, g, theme::TEXT);
}

/// Bottom-left corner of a cover: an open book for a single comic, a row of books for a series.
fn kind_badge(painter: &egui::Painter, cover: Rect, series: bool) {
    let badge = Rect::from_min_size(cover.left_bottom() + vec2(6.0, -31.0), vec2(22.0, 20.0));
    painter.rect_filled(badge, 4.0, theme::SCRIM);
    let icon = if series { "📚" } else { "📖" };
    painter.text(badge.center(), egui::Align2::CENTER_CENTER, icon, FontId::proportional(theme::SMALL), theme::TEXT);
}

/// What a [`list_row`] shows beside its thumbnail.
#[derive(Default)]
pub struct Row<'a> {
    pub title: &'a str,
    pub subtitle: &'a str,
    /// Coloured status word before the subtitle.
    pub chip: Option<(&'a str, Color32)>,
    /// Shown under the subtitle in red, wrapped (touch screens can't hover for it).
    pub error: Option<&'a str>,
    pub selected: bool,
}

/// One list row: 40×60 thumbnail, title and subtitle, then `actions` right-aligned (added right to left).
/// Returns the thumbnail's response (paint the cover into its rect) and the title's; both sense clicks.
pub fn list_row(ui: &mut egui::Ui, row: Row, actions: impl FnOnce(&mut egui::Ui)) -> (egui::Response, egui::Response) {
    let h = THUMB.y.max(ui.spacing().interact_size.y);
    egui::Frame::NONE
        .inner_margin(egui::Margin::symmetric(4, 2))
        .corner_radius(theme::RADIUS)
        .fill(if row.selected { theme::RAISED } else { Color32::TRANSPARENT })
        .show(ui, |ui| {
            ui.allocate_ui_with_layout(vec2(ui.available_width(), h), egui::Layout::left_to_right(egui::Align::Center), |ui| {
                ui.set_min_height(h);
                let thumb = ui.allocate_exact_size(THUMB, Sense::click()).1;
                let title = ui
                    .with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        actions(ui);
                        ui.with_layout(egui::Layout::top_down(egui::Align::Min), |ui| {
                            let small = egui::TextStyle::Small.resolve(ui.style());
                            if row.error.is_none() {
                                // Centre the two lines on the thumbnail.
                                let text_h = ui.text_style_height(&egui::TextStyle::Body) + ui.spacing().item_spacing.y + small.size * 1.3;
                                ui.add_space(((h - text_h) / 2.0).max(0.0));
                            }
                            let title = ui.add(egui::Label::new(RichText::new(row.title).strong()).truncate().sense(Sense::click()));
                            let mut job = egui::text::LayoutJob::default();
                            if let Some((chip, color)) = row.chip {
                                job.append(chip, 0.0, egui::TextFormat::simple(small.clone(), color));
                                if !row.subtitle.is_empty() {
                                    job.append(" · ", 0.0, egui::TextFormat::simple(small.clone(), theme::WEAK));
                                }
                            }
                            job.append(row.subtitle, 0.0, egui::TextFormat::simple(small.clone(), theme::WEAK));
                            if !job.is_empty() {
                                ui.add(egui::Label::new(job).truncate());
                            }
                            if let Some(err) = row.error {
                                // At most three lines, so rows of a fixed-height list keep their size.
                                let mut job = egui::text::LayoutJob::simple(err.to_owned(), small, theme::FAILED, ui.available_width());
                                job.wrap.max_rows = 3;
                                ui.add(egui::Label::new(job)).on_hover_text(err);
                            }
                            title
                        })
                        .inner
                    })
                    .inner;
                (thumb, title)
            })
            .inner
        })
        .inner
}

/// Answer from a [`confirm`] card.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Confirm {
    Waiting,
    Cancel,
    /// Index into the `actions` given.
    Pick(usize),
}

/// An inline confirmation card: `title`, `detail`, one button per action (the last one red: the destructive
/// choice), then Cancel.
pub fn confirm(ui: &mut egui::Ui, title: &str, detail: &str, actions: &[&str]) -> Confirm {
    let mut out = Confirm::Waiting;
    egui::Frame::NONE
        .fill(theme::SURFACE)
        .stroke(Stroke::new(1.0, theme::FAILED))
        .corner_radius(theme::RADIUS)
        .inner_margin(12)
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.label(RichText::new(title).strong());
            if !detail.is_empty() {
                ui.label(detail);
            }
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                for (i, a) in actions.iter().enumerate() {
                    let b = if i + 1 == actions.len() {
                        egui::Button::new(RichText::new(*a).color(Color32::WHITE)).fill(theme::FAILED)
                    } else {
                        egui::Button::new(*a)
                    };
                    if ui.add(b).clicked() {
                        out = Confirm::Pick(i);
                    }
                }
                if ui.button("Cancel").clicked() {
                    out = Confirm::Cancel;
                }
            });
        });
    out
}

/// A page with nothing to show: a heading, one line, up to two buttons (the first the primary one). Returns the
/// index of the clicked button.
pub fn empty_state(ui: &mut egui::Ui, heading: &str, line: &str, buttons: &[&str]) -> Option<usize> {
    let mut out = None;
    ui.vertical_centered(|ui| {
        ui.add_space((ui.available_height() * 0.2).clamp(16.0, 160.0));
        ui.heading(heading);
        if !line.is_empty() {
            ui.add_space(4.0);
            ui.label(RichText::new(line).color(theme::WEAK));
        }
        ui.add_space(12.0);
        for (i, b) in buttons.iter().enumerate() {
            let button = if i == 0 { egui::Button::new(RichText::new(*b).color(Color32::WHITE)).fill(theme::ACCENT) } else { egui::Button::new(*b) };
            if ui.add(button).clicked() {
                out = Some(i);
            }
        }
    });
    out
}

/// Call after adding a text field. Android: while it has focus its text goes to the keyboard bridge
/// (`android::end_frame`; egui does not report it on focus), and a long press opens [`text_menu`].
pub fn typed(r: &egui::Response, text: &str) {
    typed_as(r, text, Kind::Text);
}

/// [`typed`] for a multiline field: the keyboard's Enter adds a line instead of finishing.
pub fn typed_multiline(r: &egui::Response, text: &str) {
    typed_as(r, text, Kind::Multiline);
}

/// [`typed`] for a password field: the keyboard switches to password mode and the menu offers no Copy or Cut.
pub fn secret(r: &egui::Response, text: &str) {
    typed_as(r, text, Kind::Password);
}

fn typed_as(r: &egui::Response, text: &str, kind: Kind) {
    let password = kind == Kind::Password;
    if !cfg!(target_os = "android") {
        return;
    }
    if r.long_touched() {
        r.request_focus();
        r.ctx.data_mut(|d| d.insert_temp(menu_id(), r.id));
    }
    if r.has_focus() {
        r.ctx.data_mut(|d| d.insert_temp(typed_id(), Typed { id: r.id, text: text.to_string(), kind }));
        // The keyboard shrinks the page from below and can cover the field: scroll it back into view (its clipped
        // interact rect is smaller than the field). Every screen's fields come through here.
        let keyboard_up = r.ctx.data(|d| d.get_temp::<bool>(egui::Id::NULL.with("keyboard_up")).unwrap_or(false));
        if keyboard_up && r.interact_rect.height() + 1.0 < r.rect.height() {
            r.scroll_to_me_animation(Some(egui::Align::Center), egui::style::ScrollAnimation::none());
        }
    }
    text_menu(r, text, password);
}

/// What kind of keyboard a text field wants (`TextBridge.show`'s mode: 0, 1, 2).
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Text,
    Password,
    Multiline,
}

/// The focused field as [`typed`] reported it this frame (read by the Android keyboard bridge).
#[derive(Clone)]
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
pub struct Typed {
    pub id: egui::Id,
    pub text: String,
    pub kind: Kind,
}

/// Where [`typed`] leaves the focused field's [`Typed`] for this frame.
pub fn typed_id() -> egui::Id {
    egui::Id::NULL.with("typed_text")
}

pub fn menu_id() -> egui::Id {
    egui::Id::NULL.with("text_menu")
}

/// What the long-press menu asked for: applied to the field at the start of the next frame (`android::sync_keyboard`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum MenuAction {
    Cut,
    Copy,
    Paste,
    SelectAll,
}

/// Paste the clipboard into the field `id` (focus it first): the Android clipboard there, the system one elsewhere.
pub fn paste_into(ctx: &egui::Context, id: egui::Id) {
    if cfg!(target_os = "android") {
        ctx.data_mut(|d| d.insert_temp(menu_action_id(), (id, MenuAction::Paste)));
        ctx.request_repaint();
    } else {
        ctx.send_viewport_cmd(egui::ViewportCommand::RequestPaste);
    }
}

/// A description at the top of a page: its first lines, the rest behind "More" so what follows stays in reach.
pub fn description(ui: &mut egui::Ui, salt: impl std::hash::Hash + std::fmt::Debug, text: &str) {
    let id = ui.make_persistent_id(("description", salt));
    let open = ui.data(|d| d.get_temp::<bool>(id).unwrap_or(false));
    let mut job = egui::text::LayoutJob::simple(text.to_string(), egui::TextStyle::Body.resolve(ui.style()), ui.visuals().text_color(), ui.available_width());
    if !open {
        job.wrap.max_rows = 4;
    }
    let galley = ui.painter().layout_job(job);
    let cut = galley.elided;
    ui.label(galley);
    if (open || cut) && ui.link(if open { "Less" } else { "More" }).clicked() {
        ui.data_mut(|d| d.insert_temp(id, !open));
    }
}

/// Where [`text_menu`] leaves (field id, action) for the next frame.
pub fn menu_action_id() -> egui::Id {
    egui::Id::NULL.with("text_menu_action")
}

/// The long-press menu above a text field: Cut, Copy, Paste, Select all, as Android's own fields offer.
fn text_menu(r: &egui::Response, text: &str, password: bool) {
    let ctx = &r.ctx;
    if ctx.data(|d| d.get_temp::<egui::Id>(menu_id())) != Some(r.id) {
        return;
    }
    let selected = egui::TextEdit::load_state(ctx, r.id).and_then(|s| s.cursor.char_range()).is_some_and(|c| !c.is_empty());
    let mut picked = None;
    let area = egui::Area::new(r.id.with("menu"))
        .order(egui::Order::Foreground)
        .pivot(egui::Align2::LEFT_BOTTOM)
        .fixed_pos(r.rect.left_top() - vec2(0.0, 6.0))
        .show(ctx, |ui| {
            egui::Frame::popup(ui.style()).show(ui, |ui| {
                ui.horizontal(|ui| {
                    for (action, label, show) in [
                        (MenuAction::Cut, "Cut", selected && !password),
                        (MenuAction::Copy, "Copy", selected && !password),
                        (MenuAction::Paste, "Paste", true),
                        (MenuAction::SelectAll, "Select all", !text.is_empty()),
                    ] {
                        if show && ui.button(label).clicked() {
                            picked = Some(action);
                        }
                    }
                });
            });
        });
    // A tap anywhere else closes it (the long press that opened it does not count).
    let away = ctx.input(|i| i.pointer.any_pressed()) && !area.response.contains_pointer() && !r.contains_pointer();
    // Select all keeps it open for Copy or Cut, as on Android.
    // Focus gone some other way (Done, Back, another field): close.
    let lost = !r.has_focus() && !area.response.contains_pointer() && !r.long_touched();
    if picked.is_some_and(|a| a != MenuAction::SelectAll) || away || lost {
        ctx.data_mut(|d| d.remove::<egui::Id>(menu_id()));
    }
    // egui drops a field's focus on a tap outside it, the menu included: not while the menu is open.
    let open = ctx.data(|d| d.get_temp::<egui::Id>(menu_id())).is_some();
    ctx.options_mut(|o| {
        o.input_options.surrender_focus_on = if open { egui::SurrenderFocusOn::Never } else { egui::SurrenderFocusOn::Clicks };
    });
    if let Some(a) = picked {
        // Keep the field (and the keyboard) focused: the tapped button would otherwise take focus.
        r.request_focus();
        ctx.data_mut(|d| d.insert_temp(menu_action_id(), (r.id, a)));
        ctx.request_repaint();
    }
}

/// `old` turned into `new`: the char range of `old` that changed and what replaced it, keeping the longest common
/// prefix and suffix. Used to apply an Android keyboard edit to an egui field as one replacement.
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
pub fn changed_span(old: &str, new: &str) -> (usize, usize, String) {
    let (o, n): (Vec<char>, Vec<char>) = (old.chars().collect(), new.chars().collect());
    let pre = o.iter().zip(&n).take_while(|(a, b)| a == b).count();
    let max_suf = o.len().min(n.len()) - pre;
    let suf = o.iter().rev().zip(n.iter().rev()).take(max_suf).take_while(|(a, b)| a == b).count();
    (pre, o.len() - suf, n[pre..n.len() - suf].iter().collect())
}

#[cfg(test)]
mod tests {
    use super::changed_span;

    #[test]
    fn changed_span_finds_the_edit() {
        assert_eq!(changed_span("batman", "batmen"), (4, 5, "e".into()));
        assert_eq!(changed_span("bat", "batman"), (3, 3, "man".into()));
        assert_eq!(changed_span("batman", "man"), (0, 3, String::new()));
        // Repeated letters: the suffix never overlaps the prefix.
        assert_eq!(changed_span("aa", "aaa"), (2, 2, "a".into()));
        assert_eq!(changed_span("aaa", "aa"), (2, 3, String::new()));
        assert_eq!(changed_span("", "x"), (0, 0, "x".into()));
        assert_eq!(changed_span("same", "same"), (4, 4, String::new()));
        // Chars, not bytes.
        assert_eq!(changed_span("café", "cafés"), (4, 4, "s".into()));
        assert_eq!(changed_span("naïve", "naive"), (2, 3, "i".into()));
    }
}


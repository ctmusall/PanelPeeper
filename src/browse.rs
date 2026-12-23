//! Browse (online listings/search) and Series (issue list + downloads) views.

use crate::metron::MSeries;
use crate::sources::{self, ListPage, ListSort, SeriesInfo};
use crate::status::{file_status, ReadStatus, Status};
use crate::widgets::{self, Next, CARD, COVER_H};
use crate::{app_dir, theme, App, Msg, View};
use egui::{Rect, vec2};
use std::hash::{Hash, Hasher};
use std::sync::mpsc::{channel, Sender};

#[derive(Default)]
pub struct BrowseState {
    pub(crate) source: usize,
    query: String,
    /// `None` = latest updates, `Some(q)` = search results.
    active_query: Option<String>,
    page: u32,
    sort: ListSort,
    /// Year range of loaded results as typed (blank = open end), applied on this side: sites can't filter by comic year.
    year_from: String,
    year_to: String,
    /// Publisher of loaded results; empty = any.
    publisher: String,
    /// Comic sites list one issue per post: show a card per series instead (setting "browse_by_series").
    pub(crate) by_series: bool,
    /// The current search is one series' issues (opened from a series card or an issue page): list them, ungrouped.
    series_search: bool,
    /// The results a series search replaced, to go back to as they were.
    saved: Option<Box<Saved>>,
    /// New results have arrived: show them from the top.
    to_top: bool,
    /// Items per request, sized to the first window (kept after, so page offsets stay consistent).
    per_page: u32,
    pub(crate) listing: Option<Result<ListPage, String>>,
    loading: bool,
    /// The request in flight adds the next page to `listing` (infinite scroll).
    appending: bool,
    req: u64,
    started: bool,
    pub series: Option<SeriesInfo>,
    series_loading: bool,
    series_err: Option<String>,
    series_req: u64,
    /// Cards whose Download is loading the post (by URL); removing one cancels it.
    pub(crate) finding: std::collections::HashSet<String>,
    /// Tracker series matching the search (Metron for comics, AniList for manga): the strip above the site's results.
    tracker: Option<Result<Vec<(MSeries, String)>, String>>,
    tracker_req: u64,
    tracker_loading: bool,
}

/// Results put aside by [`BrowseState::enter_series`].
struct Saved {
    listing: ListPage,
    query: String,
    active_query: Option<String>,
    page: u32,
    sort: ListSort,
    tracker: Option<Result<Vec<(MSeries, String)>, String>>,
}

/// Which tracker a Discover search also asks: AniList (`Some(true)`) for a manga site, Metron (`Some(false)`) when
/// there is a token. None for the Metron source, whose results are tracker series already.
fn tracker_for(source: &str, has_token: bool) -> Option<bool> {
    match source {
        "weebcentral" => Some(true),
        "metron" => None,
        _ => has_token.then_some(false),
    }
}

impl BrowseState {
    pub fn on_listing(&mut self, req: u64, res: Result<ListPage, String>) {
        if req != self.req {
            return;
        }
        self.loading = false;
        match (self.appending, res, &mut self.listing) {
            (true, Ok(more), Some(Ok(cur))) => {
                for item in more.items {
                    if !cur.items.iter().any(|i| i.url == item.url) {
                        cur.items.push(item);
                    }
                }
                cur.total_pages = more.total_pages;
            }
            // A failed "load more" keeps what is shown; stop asking for further pages.
            (true, Err(_), Some(Ok(cur))) => cur.total_pages = self.page,
            (_, res, _) => {
                self.listing = Some(res);
                self.to_top = true;
            }
        }
    }

    /// Search for one series' posts, putting the current results aside (unless they are about to be replaced).
    fn enter_series(&mut self, name: String) {
        let listing = self.listing.take();
        if !self.series_search {
            self.saved = match listing {
                Some(Ok(listing)) if !self.loading || self.appending => Some(Box::new(Saved {
                    listing,
                    query: std::mem::take(&mut self.query),
                    active_query: self.active_query.take(),
                    // The reply to a "load more" still on its way is dropped: ask for that page again.
                    page: self.page - self.loading as u32,
                    sort: self.sort,
                    tracker: self.tracker.take(),
                })),
                _ => None,
            };
        }
        self.query = name.clone();
        self.active_query = Some(name);
        self.series_search = true;
        self.clear_tracker();
    }

    /// Back from one series' posts to the results they were opened from. False when there are none.
    pub(crate) fn leave_series(&mut self) -> bool {
        let Some(s) = self.saved.take() else { return false };
        self.clear_tracker();
        (self.listing, self.query, self.active_query) = (Some(Ok(s.listing)), s.query, s.active_query);
        (self.page, self.sort, self.tracker) = (s.page, s.sort, s.tracker);
        self.series_search = false;
        // Drops a reply still on its way.
        self.req += 1;
        self.loading = false;
        self.appending = false;
        self.to_top = false;
        true
    }

    /// Back to how it was before any search. False when that needs the latest comics loaded again.
    fn clear_search(&mut self) -> bool {
        if self.leave_series() && self.active_query.is_none() {
            self.query.clear();
            return true;
        }
        self.query.clear();
        self.active_query = None;
        self.series_search = false;
        self.clear_tracker();
        self.page = 1;
        if self.sort == ListSort::Relevance {
            self.sort = ListSort::Newest;
        }
        false
    }

    fn filtered(&self) -> bool {
        parse_year(&self.year_from) != 0 || parse_year(&self.year_to) != 0 || !self.publisher.is_empty()
    }

    /// Loaded results that pass the year and publisher filters.
    fn shown(&self, items: &[sources::Listing]) -> Vec<sources::Listing> {
        let (from, to) = (parse_year(&self.year_from), parse_year(&self.year_to));
        items.iter().filter(|i| keep(i, from, to, &self.publisher)).cloned().collect()
    }

    /// Infinite scroll: more pages than are loaded (for open-ended sites, the last page came back full).
    fn has_more(&self) -> bool {
        matches!(&self.listing, Some(Ok(l)) if l.total_pages > self.page)
    }

    fn load_more(&mut self, tx: &Sender<Msg>, ctx: &egui::Context) {
        self.page += 1;
        self.fetch(tx, ctx, true);
    }

    pub fn on_tracker(&mut self, req: u64, res: Result<Vec<(MSeries, String)>, String>) {
        if req == self.tracker_req {
            self.tracker_loading = false;
            self.tracker = Some(res);
        }
    }

    /// No tracker strip; a reply still on its way is dropped.
    fn clear_tracker(&mut self) {
        self.tracker = None;
        self.tracker_loading = false;
        self.tracker_req += 1;
    }

    pub fn on_series(&mut self, req: u64, res: Result<SeriesInfo, String>) {
        if req == self.series_req {
            self.series_loading = false;
            match res {
                Ok(s) => self.series = Some(s),
                Err(e) => self.series_err = Some(e),
            }
        }
    }

    fn source(&self) -> &'static dyn sources::Source {
        let all = sources::all();
        all[self.source.min(all.len() - 1)]
    }

    fn load(&mut self, tx: &Sender<Msg>, ctx: &egui::Context) {
        // Every load starts over from the top; scrolling appends the following pages.
        self.page = 1;
        self.fetch(tx, ctx, false);
    }

    fn fetch(&mut self, tx: &Sender<Msg>, ctx: &egui::Context, append: bool) {
        self.appending = append;
        self.req += 1;
        self.loading = true;
        self.started = true;
        let (req, src, q, page, per, sort, tx, ctx) =
            (self.req, self.source(), self.active_query.clone(), self.page.max(1), self.per_page.max(1), self.sort, tx.clone(), ctx.clone());
        std::thread::spawn(move || {
            let res = match &q {
                Some(q) => src.search(q, page, per, sort),
                None => src.latest(page, per, sort),
            };
            let _ = tx.send(Msg::Listing(req, res.map_err(net_hint)));
            ctx.request_repaint();
        });
    }

    fn open_series(&mut self, url: String, tx: &Sender<Msg>, ctx: &egui::Context) {
        self.series_req += 1;
        self.series_loading = true;
        self.series_err = None;
        self.series = None;
        let (req, src, tx, ctx) = (self.series_req, self.source(), tx.clone(), ctx.clone());
        std::thread::spawn(move || {
            let _ = tx.send(Msg::Series(req, src.series(&url).map_err(net_hint)));
            ctx.request_repaint();
        });
    }
}

/// Whether a result passes the year range (0 = open end) and publisher filters. Undated results fail a year range.
fn keep(item: &sources::Listing, from: u32, to: u32, publisher: &str) -> bool {
    let years_ok = (from == 0 && to == 0)
        || sources::year_span(&item.title).is_some_and(|(a, b)| (from == 0 || b >= from) && (to == 0 || a <= to));
    years_ok && (publisher.is_empty() || sources::publisher_from_link(&item.url) == publisher)
}

/// A typed year; anything else (blank, partial) is an open end.
fn parse_year(s: &str) -> u32 {
    s.trim().parse().ok().filter(|y| (1900..2200).contains(y)).unwrap_or(0)
}

fn net_hint(e: String) -> String {
    if e.contains("error sending request") || e.contains("dns") || e.contains("connect") {
        format!("Can't reach the site (offline or blocked on this network). Your library still works offline.\n\n{e}")
    } else {
        e
    }
}

fn cache_path(url: &str) -> std::path::PathBuf {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    url.hash(&mut h);
    app_dir().join("webcache").join(format!("{:016x}", h.finish()))
}

/// Fetches cover thumbnails for the browser, newest request first, cached on disk.
pub fn spawn_thumb_loader(tx: Sender<Msg>, ctx: egui::Context) -> Sender<String> {
    let (req_tx, req_rx) = channel::<String>();
    std::thread::spawn(move || {
        while let Ok(first) = req_rx.recv() {
            let mut queue = vec![first];
            while let Some(url) = {
                queue.extend(req_rx.try_iter());
                queue.pop()
            } {
                let cached = cache_path(&url);
                let bytes = std::fs::read(&cached).ok().or_else(|| {
                    let b = sources::get_bytes(&url, &url).ok()?;
                    let _ = std::fs::write(&cached, &b);
                    Some(b)
                });
                let img = bytes.and_then(|b| image::load_from_memory(&b).ok()).map(|img| {
                    let rgba = img.thumbnail(300, 450).to_rgba8();
                    egui::ColorImage::from_rgba_unmultiplied([rgba.width() as usize, rgba.height() as usize], rgba.as_raw())
                });
                let _ = tx.send(Msg::Thumb(url, img));
                ctx.request_repaint();
            }
        }
    });
    req_tx
}

/// Cards that fill the browse area (full rows only, at least one row), below the tool bar.
fn per_page_for(area: egui::Vec2) -> u32 {
    let cols = ((area.x + 8.0) / (CARD.x + 8.0)).floor().max(1.0);
    let rows = ((area.y - 40.0) / (CARD.y + 8.0)).ceil().max(1.0);
    (cols * rows) as u32
}
impl App {
    pub(crate) fn thumb(&mut self, url: &str) -> Option<egui::TextureHandle> {
        if url.is_empty() {
            return None;
        }
        match self.thumbs.get(url) {
            Some(t) => t.clone(),
            None => {
                self.thumbs.insert(url.to_string(), None);
                let _ = self.thumb_tx.send(url.to_string());
                None
            }
        }
    }

    pub(crate) fn paint_cover(&mut self, ui: &egui::Ui, url: &str, rect: Rect) {
        let tex = self.thumb(url);
        widgets::paint_cover(&ui.painter_at(rect), rect, tex.as_ref());
    }

    /// The source picker: the title of the phone app bar, the start of the strip on wide windows.
    fn source_picker(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let before = self.browse.source;
        egui::ComboBox::from_id_salt("source").selected_text(self.browse.source().name()).show_ui(ui, |ui| {
            for (i, s) in sources::all().iter().enumerate() {
                ui.selectable_value(&mut self.browse.source, i, s.name());
            }
        });
        if before != self.browse.source {
            self.db.set_setting("browse_source", self.browse.source().id());
            self.browse.active_query = None;
            self.browse.series_search = false;
            self.browse.saved = None;
            self.browse.clear_tracker();
            self.browse.page = 1;
            self.browse.load(&self.tx, ctx);
        }
    }

    /// Discover's search on the tracker, beside the site search.
    fn search_tracker(&mut self, ctx: &egui::Context, q: String) {
        self.browse.clear_tracker();
        let Some(manga) = tracker_for(self.browse.source().id(), !self.metron_token.trim().is_empty()) else { return };
        self.browse.tracker_loading = true;
        let (req, token, tx, ctx) = (self.browse.tracker_req, self.metron_token.clone(), self.tx.clone(), ctx.clone());
        std::thread::spawn(move || {
            let res = if manga { crate::anilist::search_series(&q) } else { crate::metron::search_series(&token, &q) };
            let _ = tx.send(Msg::TrackerSearch(req, res));
            ctx.request_repaint();
        });
    }

    pub fn browse_ui(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let fits = per_page_for(ui.available_size());
        if !self.browse.started {
            self.browse.page = 1;
            // At least a couple of screens per request on small windows.
            self.browse.per_page = fits.max(24);
            self.browse.load(&self.tx, &ctx);
        }
        let manga = self.browse.source().id() == "weebcentral";
        // Sources whose cards are whole series rather than one post per issue.
        let series_source = manga || self.browse.source().id() == "metron";
        egui::Panel::top("browse_tools").frame(crate::sortbar::toolbar_frame(ui)).show(ui, |ui| {
            let mut go_home = false;
            let mut clear = false;
            let spec = crate::sortbar::BarSpec { search: true, sheet: true, back: self.browse.saved.is_some().then_some("Discover") };
            let bar = crate::sortbar::app_bar(ui, "browse_tools", spec, |ui, part| {
                let searching = self.browse.active_query.is_some();
                match part {
                    // Phones: the source picker is the title.
                    crate::sortbar::Part::Title if crate::sortbar::in_narrow_bar(ui) => self.source_picker(ui, &ctx),
                    crate::sortbar::Part::Title => crate::sortbar::title(ui, if self.browse.saved.is_some() { "Issues" } else { "Discover" }),
                    crate::sortbar::Part::Search => {
                        if !crate::sortbar::in_narrow_bar(ui) {
                            self.source_picker(ui, &ctx);
                        }
                        let (edit, cleared) = crate::sortbar::search_field(ui, &mut self.browse.query, "Search comics…", 240.0, 40.0);
                        clear |= cleared && searching;
                        let enter = edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                        go_home |= edit.has_focus() && searching && ui.input(|i| i.key_pressed(egui::Key::Escape));
                        if ui.button(if crate::sortbar::in_narrow_bar(ui) { "🔍" } else { "Search" }).clicked() || enter {
                            if self.browse.query.trim().is_empty() {
                                go_home |= searching; // searching for nothing = back to the latest comics
                            } else {
                                let q = self.browse.query.trim().to_string();
                                self.browse.active_query = Some(q.clone());
                                self.browse.series_search = false;
                                self.browse.saved = None;
                                self.browse.page = 1;
                                self.browse.load(&self.tx, &ctx);
                                self.search_tracker(&ctx, q);
                            }
                        }
                    }
                    crate::sortbar::Part::Actions if self.browse.loading || self.browse.tracker_loading => {
                        ui.spinner();
                    }
                    crate::sortbar::Part::More => {
                        crate::sortbar::group(ui, "Discover", |ui| {
                            if searching && ui.button("Clear search").clicked() {
                                clear = true;
                            }
                            if ui
                                .selectable_label(!searching, "Home")
                                .on_hover_text("Latest comics, no search")
                                .clicked()
                            {
                                clear = true;
                            }
                            if !series_source {
                                ui.horizontal(|ui| {
                                    let before = self.browse.by_series;
                                    ui.selectable_value(&mut self.browse.by_series, false, "Issues");
                                    ui.selectable_value(&mut self.browse.by_series, true, "Series").on_hover_text("One card per series");
                                    if before != self.browse.by_series {
                                        self.db.set_setting("browse_by_series", if self.browse.by_series { "true" } else { "false" });
                                    }
                                });
                            }
                            if ui.button("Refresh").clicked() {
                                self.browse.load(&self.tx, &ctx);
                            }
                            if ui.button("Open site in browser").clicked() {
                                ctx.open_url(egui::OpenUrl::new_tab(self.browse.source().home()));
                            }
                        });
                        crate::sortbar::group(ui, "Sort and filter", |ui| {
                            // A field and the one direction toggle; the site takes them as one order.
                            let before = self.browse.sort;
                            let (field, mut desc) = match before {
                                ListSort::Relevance => ("Best match", false),
                                ListSort::Newest => ("Date", true),
                                ListSort::Oldest => ("Date", false),
                                ListSort::TitleAz => ("Title", false),
                                ListSort::TitleZa => ("Title", true),
                            };
                            let mut picked = field;
                            let fields: &[&str] = if self.browse.active_query.is_some() { &["Best match", "Date", "Title"] } else { &["Date", "Title"] };
                            egui::ComboBox::from_id_salt("browse_sort").selected_text(format!("Sort: {field}")).show_ui(ui, |ui| {
                                for f in fields {
                                    ui.selectable_value(&mut picked, *f, *f);
                                }
                            });
                            if picked != field {
                                desc = picked == "Date"; // newest first, titles A–Z
                            } else if picked != "Best match" {
                                crate::sortbar::dir_toggle(ui, &mut desc, "Descending", "Ascending");
                            }
                            self.browse.sort = match (picked, desc) {
                                ("Best match", _) => ListSort::Relevance,
                                ("Date", true) => ListSort::Newest,
                                ("Date", false) => ListSort::Oldest,
                                (_, false) => ListSort::TitleAz,
                                (_, true) => ListSort::TitleZa,
                            };
                            if before != self.browse.sort {
                                self.browse.page = 1;
                                self.browse.load(&self.tx, &ctx);
                            }
                            // Its width up front, so it wraps as one piece.
                            ui.allocate_ui_with_layout(vec2(250.0, ui.spacing().interact_size.y), egui::Layout::left_to_right(egui::Align::Center), |ui| {
                                ui.label("Years");
                                ui.add(egui::TextEdit::singleline(&mut self.browse.year_from).hint_text("any").desired_width(72.0));
                                ui.label("–");
                                ui.add(egui::TextEdit::singleline(&mut self.browse.year_to).hint_text("any").desired_width(72.0));
                            })
                            .response
                            .on_hover_text("Release years in the titles, e.g. 2014–2014 for a pack spanning 2011–2024");
                            let mut publishers: Vec<String> = match &self.browse.listing {
                                Some(Ok(l)) => l.items.iter().map(|i| sources::publisher_from_link(&i.url)).filter(|p| !p.is_empty()).collect(),
                                _ => vec![],
                            };
                            publishers.sort();
                            publishers.dedup();
                            if !publishers.is_empty() || !self.browse.publisher.is_empty() {
                                let shown = if self.browse.publisher.is_empty() { "Any publisher" } else { self.browse.publisher.as_str() }.to_string();
                                egui::ComboBox::from_id_salt("browse_publisher").selected_text(shown).show_ui(ui, |ui| {
                                    ui.selectable_value(&mut self.browse.publisher, String::new(), "Any publisher");
                                    for p in publishers {
                                        ui.selectable_value(&mut self.browse.publisher, p.clone(), p);
                                    }
                                });
                            }
                            if self.browse.filtered() && ui.button("Clear filters").clicked() {
                                self.browse.year_from.clear();
                                self.browse.year_to.clear();
                                self.browse.publisher.clear();
                            }
                        });
                        crate::sortbar::group(ui, "Results", |ui| self.browse_pager(ui, &ctx));
                    }
                    _ => {}
                }
            });
            if bar.search_closed {
                self.browse.query.clear();
                clear |= self.browse.active_query.is_some();
            }
            // Back goes one step, from a series' posts to the results; clearing goes all the way.
            clear |= (go_home || bar.back) && !self.browse.leave_series();
            if clear && !self.browse.clear_search() {
                self.browse.load(&self.tx, &ctx);
            }
        });

        let mut open = None;
        let mut open_group = None;
        let mut pull: Option<(String, String)> = None;
        let mut see_series: Option<(String, String)> = None;
        let mut relink: Option<(String, String)> = None;
        let mut download: Option<(String, String)> = None;
        let mut cancel: Option<String> = None;
        let mut read: Option<i64> = None;
        let mut want_more = false;
        let mut tracker_pull: Option<(i64, bool)> = None;
        let mut tracker_open = None;
        let grouped = self.browse.by_series && !self.browse.series_search && !series_source;
        egui::CentralPanel::default().show(ui, |ui| {
            if self.browse.tracker.is_some() || self.browse.tracker_loading {
                // Runs overlapping the year range (an ongoing or undated end is open).
                let (from, to) = (parse_year(&self.browse.year_from) as i64, parse_year(&self.browse.year_to) as i64);
                let found = self.browse.tracker.clone().map(|r| {
                    r.map(|v| {
                        v.into_iter()
                            .filter(|(s, _)| (to == 0 || s.year_began <= to) && (from == 0 || s.year_end == 0 || s.year_end >= from))
                            .collect::<Vec<_>>()
                    })
                });
                let n = match &found {
                    Some(Ok(v)) => v.len().to_string(),
                    _ => String::new(),
                };
                ui.horizontal(|ui| {
                    ui.strong("Series on the tracker");
                    ui.weak(n);
                });
                match found {
                    None => {
                        ui.spinner();
                    }
                    Some(Err(e)) => {
                        ui.colored_label(theme::FAILED, e);
                    }
                    Some(Ok(v)) if v.is_empty() => {
                        ui.weak("No series found.");
                    }
                    Some(Ok(v)) => {
                        let pulled: std::collections::HashSet<i64> = self.db.pulls().into_iter().map(|p| p.0).collect();
                        egui::ScrollArea::horizontal().id_salt("tracker_strip").show(ui, |ui| {
                            ui.horizontal(|ui| {
                                for (s, cover) in &v {
                                    let on = pulled.contains(&s.id);
                                    let tex = self.thumb(cover);
                                    let (label, line) = (s.label(), crate::pulls::series_line(s));
                                    let card = widgets::Card {
                                        title: &label,
                                        subtitle: &line,
                                        series: true,
                                        stacked: true,
                                        pulled: on,
                                        pill: Some((ui.scope_id().with(("tracker_pull", s.id)), on, false)),
                                        placeholder: if cover.is_empty() { "No cover" } else { "" },
                                        ..Default::default()
                                    };
                                    let (resp, pill_clicked, _) = widgets::cover_card(ui, tex.as_ref(), &card);
                                    if pill_clicked {
                                        tracker_pull = Some((s.id, !on));
                                    }
                                    if resp.on_hover_text(&label).clicked() {
                                        tracker_open = Some(s.id);
                                    }
                                }
                            });
                        });
                    }
                }
                ui.add_space(4.0);
                ui.strong(format!("Issues on {}", self.browse.source().name()));
            }
            let shown = match &self.browse.listing {
                Some(Ok(l)) => self.browse.shown(&l.items),
                Some(Err(e)) => {
                    ui.colored_label(theme::FAILED, e);
                    return;
                }
                None => return,
            };
            let items = if grouped {
                series_cards(&shown)
            } else {
                shown.into_iter().map(|i| { let t = i.title.clone(); (i, None, t) }).collect::<Vec<_>>()
            };
            if items.is_empty() {
                // Filters can hide a whole page: let the user ask for the next rather than loading every page.
                let more = self.browse.filtered() && self.browse.has_more();
                let (line, buttons): (&str, &[&str]) = if more { ("None of the loaded results match the filters.", &["Load more"]) } else { ("", &[]) };
                want_more = widgets::empty_state(ui, "No results", line, buttons).is_some();
                return;
            }
            let (card, _) = crate::sortbar::scaled_card(ui.ctx(), CARD, COVER_H);
            let cols = ((ui.available_width() + 8.0) / (card.x + 8.0))
                .floor()
                .max(1.0) as usize;
            let rows = items.len().div_ceil(cols);
            let mut area = egui::ScrollArea::vertical().id_salt(("results", self.browse.series_search)).auto_shrink(false);
            if std::mem::take(&mut self.browse.to_top) {
                area = area.vertical_scroll_offset(0.0);
            }
            area.show_rows(
                ui,
                card.y + 8.0,
                rows,
                |ui, range| {
                    // Last row on screen (or the page doesn't fill the view yet): fetch the next page.
                    want_more = range.end + 1 >= rows;
                    for row in range {
                        ui.horizontal(|ui| {
                            for (item, group, pull_title) in items.iter().skip(row * cols).take(cols) {
                                // Manga listings are whole series; comic posts are issues unless grouped into a series card.
                                let is_series = series_source || group.is_some();
                                // A series card has no next step: its issues are on its page.
                                let st = if is_series {
                                    let hit = self.matcher.series(&sources::series_name(&item.title));
                                    Status { file: file_status(hit.as_ref(), None, false, false), read: ReadStatus::Unread, comic: None }
                                } else {
                                    self.listing_status(item)
                                };
                                let (on, busy) = self.source_pull_state(&item.url);
                                let tex = self.thumb(&item.cover);
                                let c = widgets::Card {
                                    title: &item.title,
                                    subtitle: &item.subtitle,
                                    status: st.file.badge(),
                                    read: st.read == ReadStatus::Read,
                                    progress: if let ReadStatus::Reading(f) = st.read { Some(f) } else { None },
                                    series: is_series,
                                    stacked: is_series,
                                    pill: Some((ui.scope_id().with(("browse_pull", &item.url)), on, busy)),
                                    state: (!is_series).then_some(&st.file),
                                    ..Default::default()
                                };
                                let (resp, pill_clicked, step) = widgets::cover_card(ui, tex.as_ref(), &c);
                                if pill_clicked {
                                    pull = Some((item.url.clone(), pull_title.clone()));
                                }
                                match step {
                                    Some(Next::Download | Next::Retry) => download = Some((item.url.clone(), item.title.clone())),
                                    Some(Next::Cancel) => cancel = Some(item.url.clone()),
                                    Some(Next::Read) => read = st.comic,
                                    Some(Next::Want | Next::Find | Next::AddFile) | None => {}
                                }
                                let resp = resp.on_hover_text(&item.title);
                                // Right-click or long-press (touch).
                                // Secondary actions only, each also on the post page.
                                resp.context_menu(|ui| {
                                    if ui.button("Series").clicked() {
                                        see_series = Some((item.url.clone(), pull_title.clone()));
                                    }
                                    if !series_source && ui.button("Link to a different series…").clicked() {
                                        relink = Some((item.url.clone(), pull_title.clone()));
                                    }
                                });
                                if resp.clicked() {
                                    // A series card opens its tracker page, the one place with every issue of one run;
                                    // without a tracker token, the site's posts of that name.
                                    match group {
                                        Some(name) if self.metron_token.trim().is_empty() => open_group = Some(name.clone()),
                                        Some(_) => see_series = Some((item.url.clone(), pull_title.clone())),
                                        None => open = Some(item.url.clone()),
                                    }
                                }
                            }
                        });
                    }
                },
            );
        });
        if want_more
            && self.browse.has_more()
            && !self.browse.loading
        {
            self.browse.load_more(&self.tx, &ctx);
        }
        if let Some(url) = open {
            match sources::metron_src::series_id(&url) {
                Some(id) => self.open_metron_series(&ctx, id),
                None => {
                    self.browse.open_series(url, &self.tx, &ctx);
                    self.view = View::Series;
                }
            }
        }
        if let Some(name) = open_group {
            self.browse_series_issues(&ctx, name);
        }
        if let Some(id) = tracker_open {
            self.open_metron_series(&ctx, id);
        }
        if let Some((id, on)) = tracker_pull {
            self.set_pull(&ctx, id, on);
        }
        if let Some((url, title)) = pull {
            self.toggle_source_pull(&ctx, &url, &title, manga);
        }
        if let Some((url, title)) = see_series {
            self.open_source_series(&ctx, &url, &title, manga);
        }
        if let Some((url, title)) = relink {
            self.relink_source_series(&ctx, &url, &title, manga);
        }
        if let Some(id) = read {
            self.open_comic(&ctx, id);
        }
        if let Some(url) = cancel {
            self.browse.finding.remove(&url);
            let keys: Vec<String> = self.downloads.iter().filter(|e| e.series.url == url && e.state.active()).map(|e| e.key.clone()).collect();
            for k in keys {
                self.cancel_download(&k);
            }
        }
        if let Some((url, title)) = download
            && self.browse.finding.insert(url.clone())
        {
            let (src, tx, ctx) = (self.browse.source(), self.tx.clone(), ctx.clone());
            self.status = format!("Looking for {title}…");
            std::thread::spawn(move || {
                let res = src.series(&url).map_err(net_hint);
                let _ = tx.send(Msg::BrowseDownload(url, res));
                ctx.request_repaint();
            });
        }
    }

    /// Issues of a post with no file and no download under way: what "Download" gets.
    fn not_downloaded(&self, s: &SeriesInfo) -> Vec<sources::Issue> {
        s.issues.iter().filter(|i| self.post_status(s, i).file.wants_download()).cloned().collect()
    }

    /// A Browse card's "Download" (`url`: the card): queue every issue of the post not downloaded yet.
    pub fn browse_download(&mut self, url: String, res: Result<SeriesInfo, String>) {
        // Cancelled while the post loaded.
        if !self.browse.finding.remove(&url) {
            return;
        }
        let s = match res {
            Ok(s) => s,
            Err(e) => {
                self.status = e;
                return;
            }
        };
        let missing = self.not_downloaded(&s);
        if missing.is_empty() {
            self.status = format!("Nothing to download for {}.", s.title);
        }
        for issue in &missing {
            self.queue_download(&s, issue);
        }
        if !missing.is_empty() {
            self.status = format!("Downloading {}", s.title);
        }
    }

    /// The post page: laid out like the tracker Series page. A header (cover, source and date, how many are on
    /// device, Download, Pull, the rest behind "…"), then the post's description and one row per issue.
    pub fn series_ui(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let mut pull = false;
        let mut see_series = false;
        let mut relink = false;
        let mut all_issues = None;
        egui::Panel::top("series_tools").frame(crate::sortbar::toolbar_frame(ui)).show(ui, |ui| {
            let title = self.browse.series.as_ref().map(|s| s.title.clone()).unwrap_or_default();
            let spec = crate::sortbar::BarSpec { back: Some("Discover"), ..Default::default() };
            let bar = crate::sortbar::app_bar(ui, "series_tools", spec, |ui, part| match part {
                crate::sortbar::Part::Title => crate::sortbar::title(ui, &title),
                crate::sortbar::Part::Actions if self.browse.series_loading => {
                    ui.spinner();
                }
                _ => {}
            });
            if bar.back {
                self.view = View::Browse;
            }
        });
        let Some(series) = self.browse.series.clone() else {
            egui::CentralPanel::default().show(ui, |ui| {
                if let Some(e) = &self.browse.series_err {
                    ui.colored_label(theme::FAILED, e);
                } else {
                    ui.spinner();
                }
            });
            return;
        };
        let manga = series.source == "weebcentral";
        let statuses: Vec<Status> = series.issues.iter().map(|i| self.post_status(&series, i)).collect();
        let on_device = statuses.iter().filter(|s| s.file.has_file()).count();
        let missing: Vec<sources::Issue> = series.issues.iter().zip(&statuses).filter(|(_, s)| s.file.wants_download()).map(|(i, _)| i.clone()).collect();
        let (pulled, resolving) = self.source_pull_state(&series.url);
        let mut open = None;
        let mut queue = Vec::new();
        let mut cancels = Vec::new();

        crate::sortbar::info_panel(ui, "series_info", 320.0).frame(crate::sortbar::toolbar_frame(ui).inner_margin(12)).show(ui, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| {
                let rect = crate::sortbar::info_head(ui, vec2(260.0, 390.0), |ui| {
                    let source = sources::by_id(&series.source).map_or(series.source.as_str(), |s| s.name());
                    let date = series.issues.first().map_or("", |i| i.date.as_str());
                    let when = if date.is_empty() { series.year.as_str() } else { date };
                    ui.label([source, series.publisher.as_str(), when].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" · "));
                    widgets::meter(ui, on_device, series.issues.len(), ui.available_width().min(260.0));
                    ui.horizontal_wrapped(|ui| {
                        if !missing.is_empty() && widgets::primary(ui, &format!("Download {} not downloaded", missing.len())).clicked() {
                            queue.extend(missing.iter().cloned());
                        }
                        if resolving {
                            ui.add_enabled(false, egui::Button::new("Pull"));
                        } else if crate::pulls::pull_button(ui, pulled).clicked() {
                            pull = true;
                        }
                        ui.menu_button("…", |ui| {
                            if ui.button("Series").on_hover_text("The series page: every issue, on device or not").clicked() {
                                see_series = true;
                            }
                            if !manga && ui.button("All issues on this site").on_hover_text(format!("Every post of {}", sources::series_name(&series.title))).clicked() {
                                all_issues = Some(sources::series_name(&series.title));
                            }
                            if ui.button("Open in browser").clicked() {
                                ui.ctx().open_url(egui::OpenUrl::new_tab(&series.url));
                            }
                            if ui.button("Link to a different series…").clicked() {
                                relink = true;
                            }
                        })
                        .response
                        .on_hover_text("More");
                    });
                });
                self.paint_cover(ui, &series.cover, rect);
            });
        });

        egui::CentralPanel::default().show(ui, |ui| {
            // Fixed-height rows (only those on screen are drawn), with room for three lines of error when a download failed.
            let failed = statuses.iter().any(|s| s.file.error().is_some());
            let error_h = if failed { 3.0 * ui.text_style_height(&egui::TextStyle::Small) + 8.0 } else { 0.0 };
            let row_h = 66.0f32.max(ui.spacing().interact_size.y + 4.0) + error_h;
            egui::ScrollArea::vertical().id_salt(&series.url).auto_shrink(false).show(ui, |ui| {
                if !series.description.is_empty() || !series.genres.is_empty() || !series.writers.is_empty() {
                    crate::sortbar::titled_card(ui, "About", |ui| {
                        if !series.writers.is_empty() {
                            ui.label(format!("Writer: {}", series.writers.join(", ")));
                        }
                        if !series.genres.is_empty() {
                            ui.weak(series.genres.join(", "));
                        }
                        if !series.description.is_empty() {
                            widgets::description(ui, &series.url, &series.description);
                        }
                    });
                    ui.add_space(8.0);
                }
                for (issue, st) in series.issues.iter().zip(&statuses) {
                    if !ui.is_rect_visible(Rect::from_min_size(ui.cursor().min, vec2(ui.available_width(), row_h))) {
                        ui.allocate_space(vec2(ui.available_width(), row_h));
                        continue;
                    }
                    let read = (st.read == ReadStatus::Read).then_some("Read");
                    let line = [read, Some(issue.size.as_str()), Some(issue.date.as_str())].into_iter().flatten().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" · ");
                    let chip = st.file.label();
                    let row = widgets::Row { title: &issue.title, subtitle: &line, chip: Some((&chip, st.file.color())), error: st.file.error(), ..Default::default() };
                    let (thumb, _) = ui
                        .allocate_ui_with_layout(vec2(ui.available_width(), row_h), egui::Layout::top_down(egui::Align::Min), |ui| {
                            ui.set_min_height(row_h);
                            widgets::list_row(ui, row, |ui| {
                                // Other hosts need a browser (captchas, wait pages): hand them to it.
                                if !issue.links.is_empty() {
                                    ui.menu_button("…", |ui| {
                                        for (label, url) in &issue.links {
                                            if ui.button(label).on_hover_text(url).clicked() {
                                                ui.ctx().open_url(egui::OpenUrl::new_tab(url));
                                            }
                                        }
                                    });
                                }
                                match widgets::state_pill(ui, &st.file, st.read, None) {
                                    Some(Next::Download | Next::Retry) => queue.push(issue.clone()),
                                    Some(Next::Cancel) => cancels.push(crate::dl_key(&series, issue)),
                                    Some(Next::Read) => open = st.comic,
                                    Some(Next::Want | Next::Find | Next::AddFile) | None => {}
                                }
                            })
                        })
                        .inner;
                    self.paint_cover(ui, &series.cover, thumb.rect);
                }
            });
        });

        if pull {
            self.toggle_source_pull(&ctx, &series.url, &series.title, manga);
        }
        if see_series {
            self.open_source_series(&ctx, &series.url, &series.title, manga);
        }
        if relink {
            self.relink_source_series(&ctx, &series.url, &series.title, manga);
        }
        if let Some(name) = all_issues {
            self.browse_series_issues(&ctx, name);
        }
        for issue in queue {
            self.queue_download(&series, &issue);
        }
        for key in cancels {
            self.cancel_download(&key);
        }
        if let Some(id) = open {
            self.open_comic(&ctx, id);
        }
    }
}

/// One card per series among the loaded posts, in order of first appearance: (card, series name, a post title for
/// pulling). The card shows the newest post's cover and the number of loaded posts. Posts without an issue number
/// (packs like "#1 – 150 (2011-2024)", trades) stay post cards: a pack is often an older run of the same name.
fn series_cards(items: &[sources::Listing]) -> Vec<(sources::Listing, Option<String>, String)> {
    // Key None: a post on its own.
    let mut groups: Vec<(Option<String>, String, Vec<&sources::Listing>)> = Vec::new();
    for item in items {
        let (name, number) = sources::split_title(&item.title);
        let key = (!number.is_empty()).then(|| sources::norm_series(&name));
        match groups.iter_mut().find(|g| key.is_some() && g.0 == key) {
            Some(g) => g.2.push(item),
            None => groups.push((key, name, vec![item])),
        }
    }
    groups
        .into_iter()
        .map(|(key, name, posts)| {
            if key.is_none() {
                return (posts[0].clone(), None, posts[0].title.clone());
            }
            let subtitle = if posts.len() == 1 { posts[0].subtitle.clone() } else { format!("{} posts", posts.len()) };
            let card = sources::Listing { title: name.clone(), url: posts[0].url.clone(), cover: posts[0].cover.clone(), subtitle };
            (card, Some(name), posts[0].title.clone())
        })
        .collect()
}

impl App {
    /// Browse the site's posts for one series (a site search for its name), listed as issues.
    fn browse_series_issues(&mut self, ctx: &egui::Context, name: String) {
        self.browse.enter_series(name);
        self.browse.load(&self.tx, ctx);
        self.view = View::Browse;
    }

    /// How many titles are loaded, and whether scrolling down loads more.
    fn browse_pager(&mut self, ui: &mut egui::Ui, _ctx: &egui::Context) {
        let n = match &self.browse.listing {
            Some(Ok(l)) => l.items.len(),
            _ => 0,
        };
        ui.weak(if self.browse.has_more() { format!("{n} loaded, scroll for more") } else { format!("{n} titles") });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn page_size_follows_window() {
        assert_eq!(per_page_for(vec2(1280.0, 800.0)), 7 * 3);
        assert_eq!(per_page_for(vec2(1920.0, 1100.0)), 10 * 4);
        assert_eq!(per_page_for(vec2(100.0, 50.0)), 1);
    }

    #[test]
    fn search_asks_the_matching_tracker() {
        assert_eq!(tracker_for("getcomics", true), Some(false), "comics: Metron");
        assert_eq!(tracker_for("getcomics", false), None, "no Metron token: no strip");
        assert_eq!(tracker_for("weebcentral", false), Some(true), "manga: AniList, no token needed");
        assert_eq!(tracker_for("metron", true), None, "the site is the tracker");
    }

    #[test]
    fn posts_group_into_series_cards() {
        let post = |t: &str, u: &str| sources::Listing { title: t.into(), url: u.into(), cover: format!("{u}.jpg"), subtitle: "Marvel".into() };
        let items = [post("Batman #3 (2026)", "b3"), post("Saga #1 (2026)", "s1"), post("Batman #2 (2026)", "b2")];
        let cards = series_cards(&items);
        let summary: Vec<_> = cards.iter().map(|(c, g, pull)| (c.title.as_str(), g.as_deref(), c.url.as_str(), c.subtitle.as_str(), pull.as_str())).collect();
        assert_eq!(
            summary,
            [("Batman", Some("Batman"), "b3", "2 posts", "Batman #3 (2026)"), ("Saga", Some("Saga"), "s1", "Marvel", "Saga #1 (2026)")]
        );
        let items = [post("TMNT #24 (2026)", "t24"), post("TMNT #1 – 150 + Annuals (2011-2024)", "pack"), post("TMNT #23 (2026)", "t23")];
        let cards = series_cards(&items);
        let summary: Vec<_> = cards.iter().map(|(c, g, _)| (c.title.as_str(), g.as_deref(), c.url.as_str())).collect();
        assert_eq!(summary, [("TMNT", Some("TMNT"), "t24"), ("TMNT #1 – 150 + Annuals (2011-2024)", None, "pack")], "a pack is its own post card");
    }

    #[test]
    fn filters_by_year_span_and_publisher() {
        let post = |t: &str, u: &str| sources::Listing { title: t.into(), url: u.into(), ..Default::default() };
        let pack = post("TMNT #1 – 150 + Annuals (2011-2024)", "https://getcomics.org/other-comics/tmnt-pack/");
        let new = post("TMNT #24 (2026)", "https://getcomics.org/other-comics/tmnt-24/");
        let bat = post("Batman #3 (2026)", "https://getcomics.org/dc/batman-3/");
        assert!(keep(&pack, 2014, 2014, "") && !keep(&new, 2014, 2014, ""), "inside a pack's span");
        assert!(keep(&new, 2025, 0, "") && !keep(&pack, 2025, 0, ""), "open end");
        assert!(!keep(&post("TMNT Omnibus", "x"), 2014, 0, ""), "undated fails a year range");
        assert!(keep(&bat, 0, 0, "DC Comics") && !keep(&new, 0, 0, "DC Comics"));
        assert_eq!((parse_year(" 2014 "), parse_year("201"), parse_year("")), (2014, 0, 0));
    }

    #[test]
    fn more_pages_append() {
        let item = |u: &str| sources::Listing { url: u.into(), ..Default::default() };
        let page = |urls: &[&str], total| Ok(ListPage { items: urls.iter().map(|u| item(u)).collect(), total_pages: total });
        let mut b = BrowseState { page: 1, req: 1, ..Default::default() };
        b.on_listing(1, page(&["a", "b"], 2));
        assert!(b.has_more());
        assert!(std::mem::take(&mut b.to_top), "fresh results start at the top");

        // Next page: appended, duplicates dropped; a short page ends the list.
        b.page = 2;
        b.appending = true;
        b.req = 2;
        b.on_listing(2, page(&["b", "c"], 2));
        let urls = |b: &BrowseState| b.listing.as_ref().unwrap().as_ref().unwrap().items.iter().map(|i| i.url.clone()).collect::<Vec<_>>();
        assert_eq!(urls(&b), ["a", "b", "c"]);
        assert!(!b.has_more());
        assert!(!b.to_top, "more results keep the place");

        // A stale reply is ignored; a failed "load more" keeps the list and stops paging.
        b.on_listing(1, page(&["x"], 9));
        assert_eq!(urls(&b), ["a", "b", "c"]);
        b.listing.as_mut().unwrap().as_mut().unwrap().total_pages = 3;
        b.page = 3;
        b.req = 3;
        b.on_listing(3, Err("timeout".into()));
        assert_eq!(urls(&b), ["a", "b", "c"]);
        assert!(!b.has_more());

        // A fresh (non-appending) load replaces.
        b.appending = false;
        b.req = 4;
        b.on_listing(4, page(&["z"], 1));
        assert_eq!(urls(&b), ["z"]);
    }

    #[test]
    fn series_posts_go_back_to_the_results() {
        let listing = || Some(Ok(ListPage { items: vec![sources::Listing { url: "a".into(), ..Default::default() }], total_pages: 9 }));
        // Page 3 is on its way when the series is opened.
        let mut b = BrowseState { page: 3, req: 5, loading: true, appending: true, listing: listing(), ..Default::default() };
        b.enter_series("Saga".into());
        assert!(b.series_search && b.listing.is_none() && b.active_query.as_deref() == Some("Saga"));
        // Another series from there keeps the first results.
        b.enter_series("Batman".into());
        (b.page, b.req) = (1, 6);
        assert!(b.leave_series());
        assert_eq!((b.page, b.loading, b.series_search, b.active_query.clone()), (2, false, false, None));
        b.on_listing(6, Err("late".into()));
        assert_eq!(b.listing.as_ref().unwrap().as_ref().unwrap().items.len(), 1, "a late reply is dropped");
        assert!(!b.to_top && !b.leave_series());

        // Clearing the search from a series opened on the home page restores that page; from a search, it reloads.
        let mut b = BrowseState { page: 2, listing: listing(), ..Default::default() };
        b.enter_series("Saga".into());
        assert!(b.clear_search() && b.listing.is_some() && b.page == 2);
        let mut b = BrowseState { page: 2, listing: listing(), query: "saga".into(), active_query: Some("saga".into()), sort: ListSort::Relevance, ..Default::default() };
        b.enter_series("Saga".into());
        assert!(!b.clear_search());
        assert_eq!((b.query.as_str(), &b.active_query, b.sort == ListSort::Newest, b.series_search, b.page), ("", &None, true, false, 1));

        // Results about to be replaced are not worth going back to.
        let mut b = BrowseState { page: 1, loading: true, listing: listing(), ..Default::default() };
        b.enter_series("Saga".into());
        assert!(!b.leave_series());
    }

    #[test]
    fn views_keep_their_own_scroll_position() {
        let ctx = egui::Context::default();
        let show = |view: View, set: Option<f32>, height: f32| {
            let mut at = 0.0;
            let mut out = ctx.run_ui(Default::default(), |ui| {
                ui.push_id(view, |ui| {
                    egui::CentralPanel::default().show(ui, |ui| {
                        let mut area = egui::ScrollArea::vertical().auto_shrink(false);
                        if let Some(y) = set {
                            area = area.vertical_scroll_offset(y);
                        }
                        at = area.show(ui, |ui| ui.allocate_space(vec2(10.0, height))).state.clamped_offset().y;
                    });
                });
            });
            out.textures_delta.clear();
            at
        };
        show(View::Browse, None, 90000.0);
        assert_eq!(show(View::Browse, Some(500.0), 90000.0), 500.0);
        assert_eq!(show(View::Series, None, 10.0), 0.0);
        assert_eq!(show(View::Browse, None, 90000.0), 500.0);
    }
}

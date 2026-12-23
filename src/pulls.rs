//! Tracker views backed by Metron: weekly releases, pull list, want list, series pages,
//! linking library series to Metron, and auto-downloading pulled issues from GetComics.

use crate::db::now;
use crate::lists::{add_to_list_menu, ListPick};
use crate::anilist;
use crate::metron::{self, Date, MIssue, MSeries};
use crate::sources::{Issue, SeriesInfo};
use crate::sortbar::{dir, filter_box, has, sort_bar};
use crate::status::{FileStatus, ReadStatus, Status};
use crate::widgets::{self, Next, CARD, COVER_H};
use crate::{theme, App, Msg, View};
use egui::{Sense, vec2};
use std::collections::{HashMap, HashSet};
use std::time::Duration;

/// What a tracker issue's state button asked for.
fn issue_step(is: &MIssue, st: &Status, next: Next, wanted: bool, acts: &mut Vec<Act>) {
    match next {
        Next::Download | Next::Retry | Next::Find => acts.push(Act::Download(is.clone())),
        Next::AddFile => acts.push(Act::ImportFile(is.clone())),
        Next::Cancel => acts.push(Act::Cancel(is.id)),
        Next::Read => acts.extend(st.comic.map(Act::Read)),
        Next::Want => acts.push(Act::Want(is.id, !wanted)),
    }
}

/// Where a found issue is: "On GetComics · 87 MB" or, for a file of a pack post, "In pack #16 – 26 · 484 MB".
fn found_text(i: &Issue) -> String {
    let at = if i.number.is_empty() {
        let range = i.title.rsplit_once(" #").map(|(_, r)| r.split(" (").next().unwrap_or(r)).unwrap_or(&i.title);
        format!("In pack #{range}")
    } else {
        "On GetComics".to_string()
    };
    if i.size.is_empty() { at } else { format!("{at} · {}", i.size) }
}

/// A tracker issue row's second line: read, wanted, release date.
fn issue_line(st: &Status, wanted: bool, date: &str) -> String {
    let read = (st.read == ReadStatus::Read).then_some("Read");
    let want = (wanted && !st.file.has_file()).then_some("Wanted");
    [read, want, Some(date)].into_iter().flatten().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" · ")
}

#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum Tab {
    #[default]
    Home,
    Week,
    Pulls,
    Want,
}

/// A tracker series card's second line: how many issues (volumes for manga) and the publisher.
pub(crate) fn series_line(s: &MSeries) -> String {
    let count = match (anilist::is_manga(s.id), s.issue_count) {
        (true, 0) => "Ongoing".to_string(), // AniList has no volume count until a series ends
        (true, n) => format!("{n} volumes"),
        (false, n) => format!("{n} issues"),
    };
    [count, s.publisher.clone()].into_iter().filter(|p| !p.is_empty()).collect::<Vec<_>>().join(" · ")
}

#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum IssueSort {
    #[default]
    Series,
    Released,
}

fn sort_issues(v: &mut [MIssue], sort: IssueSort, desc: bool) {
    let nat = crate::formats::natural_cmp;
    v.sort_by(|a, b| {
        let o = match sort {
            IssueSort::Series => nat(&a.series_name, &b.series_name).then_with(|| nat(&a.number, &b.number)),
            IssueSort::Released => a.store_date.cmp(&b.store_date).then_with(|| nat(&a.series_name, &b.series_name)),
        };
        dir(o, desc)
    });
}

#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum PullSort {
    #[default]
    Name,
    Latest,
    Next,
    NotDownloaded,
}

#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum StatusFilter {
    #[default]
    All,
    NotDownloaded,
    OnDevice,
    Read,
    Wanted,
    Upcoming,
}

#[derive(Default)]
pub struct PullsState {
    tab: Tab,
    week: Option<Date>,
    loading_weeks: HashSet<Date>,
    week_err: Option<String>,
    filter: String,
    /// The link card's series search, and its results with cover URLs.
    search: String,
    search_req: u64,
    search_loading: bool,
    search_results: Option<Result<Vec<(MSeries, String)>, String>>,
    loading_series: HashSet<i64>,
    series_err: HashMap<i64, String>,
    /// Issues being looked up on GetComics before their download is queued.
    pub(crate) finding: HashSet<i64>,
    /// What Find turned up per tracker issue this session: the post (or pack file) to download, or why not.
    found: HashMap<i64, Result<SeriesInfo, String>>,
    /// Per tracker series: its pack posts on GetComics (None while loading).
    packs: HashMap<i64, Option<Result<Vec<SeriesInfo>, String>>>,
    /// Library series being linked to Metron: (local series id, its name).
    pub linking: Option<(i64, String)>,
    /// Browse series (by URL) being looked up on Metron/AniList to pull.
    pub resolving: HashSet<String>,
    /// A Browse series whose match wasn't certain: the user picks from these.
    pub choosing: Option<Choosing>,
    /// Note being edited: (kind, ref, text). Saved on every change.
    note: Option<(String, i64, String)>,
    /// View to return to from a series page.
    pub back: Option<View>,
    /// Weeks still to load before the auto-download check runs.
    auto_pending: usize,
    // sort / filter state per view
    week_sort: IssueSort,
    week_desc: bool,
    pulls_filter: String,
    pulls_sort: PullSort,
    pulls_desc: bool,
    want_filter: String,
    want_sort: IssueSort,
    want_desc: bool,
    issue_status: StatusFilter,
    issues_newest_first: bool,
    /// Issue shown in the series page's details panel.
    selected_issue: Option<i64>,
    loading_details: HashSet<i64>,
    /// The link card searches manga (AniList) instead of comics (Metron).
    pub manga: bool,
    /// MangaDex chapters not in a volume yet, per manga series (from the last fetch).
    manga_loose: HashMap<i64, Vec<(String, String)>>,
}

/// Something a click asked for; applied after drawing so borrows stay simple.
enum Act {
    OpenSeries(i64),
    /// Download one file of a pack post (post, its file, tracker series).
    Pack(Box<(SeriesInfo, Issue)>, i64),
    Pull(i64, bool),
    Auto(i64, bool),
    /// Mark an issue owned outside the library and/or read: (issue, owned, read), None leaves it.
    MarkIssue(i64, Option<bool>, Option<bool>),
    /// A library comic's read state.
    ComicRead(i64, bool),
    Want(i64, bool),
    Download(MIssue),
    /// The user has the file already: pick it and link it to this issue.
    ImportFile(MIssue),
    Read(i64),
    AddToList(ListPick, i64),
    Week(i64),
    ThisWeek,
    RefreshWeek,
    RefreshSeries(i64),
    Rate(&'static str, i64, u8),
    Link(i64, i64),
    SelectIssue(Option<i64>),
    /// Look these up (nothing downloads).
    FindMany(Vec<MIssue>),
    /// Download these, each already found.
    DownloadMany(Vec<MIssue>),
    /// Stop an issue's search or download.
    Cancel(i64),
    Chapters(i64, Vec<(String, String)>),
}

const WEEK_TTL_CURRENT: i64 = 12 * 3600;
const WEEK_TTL_PAST: i64 = 7 * 24 * 3600;
const SERIES_TTL: i64 = 24 * 3600;
const AUTO_EVERY: f64 = 6.0 * 3600.0;

pub(crate) const PULL_HINT: &str = "Follow this series: new releases show up under Pulls";
pub(crate) const UNPULL_HINT: &str = "Click to stop pulling this series";

/// "Pull" / "Pulled" toggle button (series pages).
pub(crate) fn pull_button(ui: &mut egui::Ui, on: bool) -> egui::Response {
    let b = if on { egui::Button::new(egui::RichText::new("Pulled").color(theme::INK_DARK)).fill(theme::PULLED) } else { egui::Button::new("Pull") };
    ui.add(b).on_hover_text(if on { UNPULL_HINT } else { PULL_HINT })
}

/// What to do with a Browse series once it is matched to a tracker series.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Then {
    Pull,
    Open,
    /// Pick again, replacing the remembered match.
    Relink,
}

/// A Browse series looked up on Metron/AniList: one series with the same name, or candidates for the user to
/// pick from (best guess first; empty when nothing came close).
#[derive(Clone, Debug)]
pub enum SeriesMatch {
    Sure(MSeries),
    Choose(Vec<(MSeries, String)>),
}

/// The open "Which series is this?" dialog.
#[derive(Clone, Debug)]
pub struct Choosing {
    url: String,
    title: String,
    then: Then,
    candidates: Vec<(MSeries, String)>,
}

/// Search Metron (or AniList) for a Browse series. Certain only when a series has the same (folded) name; else
/// the candidates from the name search and, for "Series - Subtitle" names, a search for the subtitle (Metron's
/// search misses "Series: Subtitle" for "Series - Subtitle").
fn match_series(token: &str, name: &str, year: Option<i64>, number: Option<f64>, manga: bool) -> Result<SeriesMatch, String> {
    let mut found = if manga { anilist::search_series(name)? } else { metron::search_series(token, name)? };
    if let Some(s) = pick_series(&found, name, year, number, false) {
        return Ok(SeriesMatch::Sure(s));
    }
    let mut guess = None;
    if !manga && let Some(sub) = subtitle(name) {
        let more = metron::search_series(token, sub)?;
        if let Some(s) = pick_series(&more, name, year, number, false) {
            return Ok(SeriesMatch::Sure(s));
        }
        guess = pick_by_subtitle(&more, name, sub, year, number).map(|s| s.id);
        for m in more {
            if !found.iter().any(|f| f.0.id == m.0.id) {
                found.push(m);
            }
        }
    }
    if let Some(g) = guess.and_then(|id| found.iter().position(|f| f.0.id == id)) {
        let best = found.remove(g);
        found.insert(0, best);
    }
    Ok(SeriesMatch::Choose(found))
}

/// The tracker series a Browse series is: same name (folded), and for comics the run that started
/// closest before the post's year (or the newest run). Manga fall back to AniList's best match.
fn pick_series(results: &[(MSeries, String)], name: &str, year: Option<i64>, number: Option<f64>, manga: bool) -> Option<MSeries> {
    let want = crate::sources::norm_series(name);
    let same: Vec<&MSeries> = results.iter().map(|r| &r.0).filter(|s| crate::sources::norm_series(&s.name) == want).collect();
    pick_run(&same, year, number).or_else(|| if manga { results.first().map(|r| r.0.clone()) } else { None })
}

/// The run that started closest before `year`, or the newest run. A run too short for the issue number is
/// another run: "TMNT #150 (2024)" is the 2011 run's last issue, not the 2024 run's.
fn pick_run(same: &[&MSeries], year: Option<i64>, number: Option<f64>) -> Option<MSeries> {
    let long: Vec<&MSeries> = same.iter().copied().filter(|s| !number.is_some_and(|n| s.issue_count > 0 && n > s.issue_count as f64)).collect();
    let same = if long.is_empty() { same } else { &long };
    let best = match year {
        Some(y) => same.iter().filter(|s| s.year_began <= y).max_by_key(|s| s.year_began).or(same.first()),
        None => same.iter().max_by_key(|s| s.year_began),
    };
    best.map(|s| (*s).clone())
}

/// The part after a series name's last " - " or ": ", if it is long enough to search on its own.
fn subtitle(name: &str) -> Option<&str> {
    let sub = [" - ", " – ", " — ", ": "].iter().filter_map(|sep| name.rsplit_once(sep).map(|p| p.1.trim())).min_by_key(|s| s.len())?;
    (crate::sources::norm_series(sub).len() >= 4).then_some(sub)
}

/// From a search for the subtitle: the series with the full name if it is there, else one whose (folded) name
/// ends with the subtitle and contains every word before it, else any that ends with the subtitle.
/// "TMNT - Saturday Morning Adventures" must not land on "Dungeons & Dragons: Saturday Morning Adventures".
fn pick_by_subtitle(results: &[(MSeries, String)], name: &str, sub: &str, year: Option<i64>, number: Option<f64>) -> Option<MSeries> {
    let norm = crate::sources::norm_series;
    let (full, want) = (norm(name), norm(sub));
    let prefix: Vec<String> = norm(&name[..name.len() - sub.len()]).split(' ').filter(|w| !w.is_empty()).map(String::from).collect();
    let ends: Vec<&MSeries> = results.iter().map(|r| &r.0).filter(|s| { let n = norm(&s.name); n == want || n.ends_with(&format!(" {want}")) }).collect();
    let exact: Vec<&MSeries> = ends.iter().copied().filter(|s| norm(&s.name) == full).collect();
    let with_prefix: Vec<&MSeries> =
        ends.iter().copied().filter(|s| { let n = norm(&s.name); prefix.iter().all(|w| n.split(' ').any(|x| x == w)) }).collect();
    [exact, with_prefix, ends].into_iter().find(|v| !v.is_empty()).and_then(|v| pick_run(&v, year, number))
}

/// 1-5 clickable stars; clicking the current rating clears it.
pub fn stars(ui: &mut egui::Ui, rating: u8) -> Option<u8> {
    let mut out = None;
    let size = ui.spacing().interact_size.y.max(22.0);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        for n in 1..=5u8 {
            let (rect, r) = ui.allocate_exact_size(vec2(size, size), Sense::click());
            let lit = n <= rating || r.hovered();
            let color = if lit { theme::PULLED } else { theme::HI };
            widgets::paint_star(ui.painter(), rect.center(), size * 0.42, color);
            if r.on_hover_text(format!("{n} star{}", if n == 1 { "" } else { "s" })).clicked() {
                out = Some(if n == rating { 0 } else { n });
            }
        }
    });
    out
}

fn week_label(start: Date) -> String {
    const M: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    let end = start.add_days(6);
    format!("{} {} – {} {}, {}", M[start.m as usize - 1], start.d, M[end.m as usize - 1], end.d, end.y)
}

impl PullsState {
    /// The current tab's filter text.
    fn tab_filter(&mut self) -> Option<&mut String> {
        match self.tab {
            Tab::Home => None,
            Tab::Week => Some(&mut self.filter),
            Tab::Pulls => Some(&mut self.pulls_filter),
            Tab::Want => Some(&mut self.want_filter),
        }
    }
}

impl App {
    fn token(&self) -> String {
        self.metron_token.clone()
    }

    fn spawn(&self, ctx: &egui::Context, job: impl FnOnce() -> Msg + Send + 'static) {
        let (tx, ctx) = (self.tx.clone(), ctx.clone());
        std::thread::spawn(move || {
            let _ = tx.send(job());
            ctx.request_repaint();
        });
    }

    /// Fetch a week from Metron unless the cached copy is fresh (or `force`).
    fn ensure_week(&mut self, ctx: &egui::Context, start: Date, force: bool) -> bool {
        if self.pulls.loading_weeks.contains(&start) || self.metron_token.trim().is_empty() {
            return false;
        }
        let ttl = if start.add_days(6) < Date::today() { WEEK_TTL_PAST } else { WEEK_TTL_CURRENT };
        let fresh = self.db.week_fetched(&start.to_string()).is_some_and(|t| now() - t < ttl);
        if fresh && !force {
            return false;
        }
        self.pulls.loading_weeks.insert(start);
        let token = self.token();
        self.spawn(ctx, move || Msg::MWeek(start, metron::week(&token, start)));
        true
    }

    fn ensure_series(&mut self, ctx: &egui::Context, id: i64, force: bool) {
        let manga = anilist::is_manga(id);
        if self.pulls.loading_series.contains(&id) || (!manga && self.metron_token.trim().is_empty()) {
            return;
        }
        let fresh = self.db.series_info(id).is_some_and(|(_, t)| now() - t < SERIES_TTL);
        // Loose manga chapters are only kept in memory, so the first visit after start-up refetches.
        if fresh && !force && (!manga || self.pulls.manga_loose.contains_key(&id)) {
            return;
        }
        self.pulls.loading_series.insert(id);
        self.pulls.series_err.remove(&id);
        if manga {
            let linked = self.db.weebcentral_link(id);
            self.spawn(ctx, move || Msg::Manga(id, anilist::fetch(id, linked)));
        } else {
            let token = self.token();
            self.spawn(ctx, move || Msg::MSeries(id, metron::series_with_issues(&token, id)));
        }
    }

    /// Fetch one issue's credits/synopsis once (cached forever; they rarely change).
    fn ensure_issue_detail(&mut self, ctx: &egui::Context, id: i64) {
        if anilist::is_manga(id) || self.metron_token.trim().is_empty() || self.pulls.loading_details.contains(&id) || self.db.issue_detail(id).is_some() {
            return;
        }
        self.pulls.loading_details.insert(id);
        let token = self.token();
        self.spawn(ctx, move || Msg::MIssueDetail(id, metron::issue_detail(&token, id)));
    }

    /// Synopsis of a Metron issue (loads on first view; empty until then).
    pub(crate) fn issue_description(&mut self, ctx: &egui::Context, issue_id: i64) -> String {
        self.ensure_issue_detail(ctx, issue_id);
        self.db.issue_detail(issue_id).map(|d| d.description).unwrap_or_default()
    }

    /// Creators by role for a Metron issue (loads on first view).
    pub(crate) fn credits_ui(&mut self, ui: &mut egui::Ui, issue_id: i64) {
        let ctx = ui.ctx().clone();
        self.ensure_issue_detail(&ctx, issue_id);
        match self.db.issue_detail(issue_id) {
            Some(d) => {
                if d.credits.is_empty() {
                    ui.weak("No creator credits on Metron yet.");
                }
                egui::Grid::new(("credits", issue_id)).num_columns(2).spacing([10.0, 4.0]).show(ui, |ui| {
                    for line in &d.credits {
                        let (role, names) = line.split_once(": ").unwrap_or((line, ""));
                        ui.strong(role);
                        ui.add(egui::Label::new(names).wrap());
                        ui.end_row();
                    }
                    if d.pages > 0 {
                        ui.strong("Pages");
                        ui.label(d.pages.to_string());
                        ui.end_row();
                    }
                });
            }
            None if self.pulls.loading_details.contains(&issue_id) => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.weak("Loading credits…");
                });
            }
            None => {}
        }
    }

    pub fn open_metron_series(&mut self, ctx: &egui::Context, id: i64) {
        if !matches!(self.view, View::MetronSeries(_)) {
            self.pulls.back = Some(self.view);
        }
        self.view = View::MetronSeries(id);
        self.ensure_series(ctx, id, false);
    }

    /// What a tracker issue's row offers when there is no file: found (where), not found (why), or Find.
    pub(crate) fn lookup_status(&self, is: &MIssue) -> FileStatus {
        if anilist::is_manga(is.id) {
            // Weeb Central's chapter list is already known: no search needed.
            return match self.db.manga_chapters(is.id).len() {
                0 => FileStatus::Unavailable("Not on Weeb Central yet.".into()),
                n => FileStatus::Available(format!("On Weeb Central · {n} chapter{}", if n == 1 { "" } else { "s" })),
            };
        }
        match (self.found_post(is), self.pulls.found.get(&is.id)) {
            (Some((_, issue)), _) => FileStatus::Available(found_text(issue)),
            (None, Some(Err(e))) => FileStatus::Unavailable(e.clone()),
            _ => FileStatus::Findable,
        }
    }

    /// The post and file to download that Find turned up, or a listed pack file holding the issue.
    fn found_post(&self, is: &MIssue) -> Option<(&SeriesInfo, &Issue)> {
        if let Some(Ok(info)) = self.pulls.found.get(&is.id) {
            return info.issues.first().map(|i| (info, i));
        }
        let n: f64 = is.number.parse().ok()?;
        let near = |title: &str| is.year().is_none_or(|y| crate::sources::year_span(title).is_none_or(|(a, b)| (a as i32 - 1..=b as i32 + 1).contains(&y)));
        let Some(Some(Ok(posts))) = self.pulls.packs.get(&is.series_id) else { return None };
        posts.iter().find_map(|p| p.issues.iter().find(|i| crate::sources::in_range(&i.title, n) && near(&i.title)).map(|i| (p, i)))
    }

    /// Start loading a comic run's pack posts once per session.
    fn ensure_packs(&mut self, ctx: &egui::Context, id: i64) {
        if anilist::is_manga(id) || self.pulls.packs.contains_key(&id) {
            return;
        }
        self.pulls.packs.insert(id, None);
        let (name, began) = (self.db.series_info(id).map(|s| s.0.name).unwrap_or_default(), self.run_began(id));
        self.spawn(ctx, move || Msg::Packs(id, crate::sources::packs(&name, began)));
    }

    /// Packs on GetComics holding not-downloaded issues of this run: older runs are often only posted that way.
    fn packs_card(&mut self, ui: &mut egui::Ui, id: i64, missing: &[f64], acts: &mut Vec<Act>) {
        if missing.is_empty() {
            return;
        }
        let Some(state) = self.pulls.packs.get(&id) else { return };
        let parts: Vec<(&SeriesInfo, &Issue, usize)> = match state {
            None => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.weak("Looking for packs on GetComics…");
                });
                return;
            }
            Some(Err(e)) => {
                ui.colored_label(theme::FAILED, format!("GetComics search failed: {e}"));
                return;
            }
            Some(Ok(posts)) => posts
                .iter()
                .flat_map(|p| p.issues.iter().map(move |i| (p, i)))
                .map(|(p, i)| (p, i, missing.iter().filter(|n| crate::sources::in_range(&i.title, **n)).count()))
                .filter(|(_, _, n)| *n > 0)
                .collect(),
        };
        if parts.is_empty() {
            return;
        }
        crate::sortbar::titled_card(ui, "In packs on GetComics", |ui| {
            ui.weak("These issues have no post of their own. Each pack file holds a range of them.");
            for (post, part, n) in parts {
                ui.horizontal(|ui| {
                    if ui.button("Download").on_hover_text(&post.title).clicked() {
                        acts.push(Act::Pack(Box::new((post.clone(), part.clone())), id));
                    }
                    ui.vertical(|ui| {
                        ui.add(egui::Label::new(&part.title).wrap());
                        ui.weak(format!("{} · {n} not downloaded", part.size));
                    });
                });
            }
        });
        ui.add_space(8.0);
    }

    /// Pick a file from disk for a tracker issue; it is imported and linked like a download (desktop only).
    pub(crate) fn add_file_for(&mut self, ctx: &egui::Context, is: &MIssue) {
        let (series, issue) = self.tracker_item(is);
        #[cfg(not(any(target_os = "android", target_os = "ios")))]
        self.import_for_issue(ctx, series, issue, Some((is.series_id, is.id)));
        #[cfg(any(target_os = "android", target_os = "ios"))]
        let _ = (ctx, series, issue);
    }

    /// The year a tracker run began, when its series record is cached.
    fn run_began(&self, series_id: i64) -> Option<i32> {
        self.db.series_info(series_id).map(|(s, _)| s.year_began as i32).filter(|y| *y > 0)
    }

    /// Download what Find turned up for the issue; else look it up (auto-download queues what it finds, a manual
    /// Find only reports it: downloads depend on what the site has).
    pub(crate) fn find_and_download(&mut self, ctx: &egui::Context, is: MIssue, auto: bool) {
        if anilist::is_manga(is.id) {
            self.download_volume(&is, auto);
            return;
        }
        if let Some((info, issue)) = self.found_post(&is).map(|(p, i)| (p.clone(), i.clone())) {
            self.forget_dl(&format!("metron:{}", is.id));
            self.queue_download_linked(&info, &issue, Some((is.series_id, is.id)));
            self.status = format!("Downloading {}", issue.title);
            return;
        }
        if !self.pulls.finding.insert(is.id) {
            return;
        }
        if !auto {
            self.status = format!("Looking for {}…", is.label());
        }
        let began = self.run_began(is.series_id);
        self.spawn(ctx, move || {
            let res = crate::sources::find_issue(&is.series_name, is.year(), began, &is.number);
            Msg::Found(Box::new(is), auto, res)
        });
    }

    /// Look up many issues on GetComics one at a time (polite to the site); each result arrives as its own
    /// `Found` message (queued for download when `auto`).
    fn find_many(&mut self, ctx: &egui::Context, issues: Vec<MIssue>, auto: bool) {
        let (manga, issues): (Vec<MIssue>, Vec<MIssue>) = issues.into_iter().partition(|is| anilist::is_manga(is.id));
        for is in &manga {
            self.download_volume(is, auto);
        }
        let issues: Vec<MIssue> = issues.into_iter().filter(|is| self.pulls.finding.insert(is.id)).collect();
        if issues.is_empty() {
            return;
        }
        if !auto {
            self.status = format!("Looking for {} issue(s)…", issues.len());
        }
        let issues: Vec<(MIssue, Option<i32>)> = issues.into_iter().map(|is| { let b = self.run_began(is.series_id); (is, b) }).collect();
        let (tx, ctx) = (self.tx.clone(), ctx.clone());
        std::thread::spawn(move || {
            for (is, began) in issues {
                let res = crate::sources::find_issue(&is.series_name, is.year(), began, &is.number);
                if tx.send(Msg::Found(Box::new(is), auto, res)).is_err() {
                    return;
                }
                ctx.request_repaint();
                std::thread::sleep(std::time::Duration::from_millis(700));
            }
        });
    }

    pub(crate) fn on_metron_msg(&mut self, ctx: &egui::Context, msg: Msg) {
        match msg {
            Msg::MWeek(start, res) => {
                self.pulls.loading_weeks.remove(&start);
                match res {
                    Ok(issues) => {
                        self.db.cache_issues(&issues);
                        self.db.set_week_fetched(&start.to_string());
                        self.pulls.week_err = None;
                    }
                    Err(e) => self.pulls.week_err = Some(e),
                }
                if self.pulls.auto_pending > 0 {
                    self.pulls.auto_pending -= 1;
                    if self.pulls.auto_pending == 0 {
                        self.run_auto_download(ctx);
                    }
                }
            }
            Msg::MSeries(id, res) => {
                self.pulls.loading_series.remove(&id);
                match res {
                    Ok((series, issues)) => self.db.cache_series(&series, &issues),
                    Err(e) => {
                        self.pulls.series_err.insert(id, e);
                    }
                }
            }
            Msg::Manga(id, res) => {
                self.pulls.loading_series.remove(&id);
                match res {
                    Ok(m) => self.cache_manga(m),
                    Err(e) => {
                        self.pulls.series_err.insert(id, e);
                    }
                }
            }
            Msg::PullFound(url, title, then, res) => {
                self.pulls.resolving.remove(&url);
                match res {
                    Ok(SeriesMatch::Sure(s)) if then != Then::Relink => self.use_source_series(ctx, &url, then, &s),
                    Ok(SeriesMatch::Sure(s)) => self.pulls.choosing = Some(Choosing { url, title, then, candidates: vec![(s, String::new())] }),
                    Ok(SeriesMatch::Choose(c)) if c.is_empty() => {
                        self.status = "Couldn't find that series on Metron/AniList. Search for it in Discover.".into();
                    }
                    Ok(SeriesMatch::Choose(candidates)) => self.pulls.choosing = Some(Choosing { url, title, then, candidates }),
                    Err(e) => self.status = e,
                }
            }
            Msg::MIssueDetail(id, res) => {
                self.pulls.loading_details.remove(&id);
                match res {
                    Ok(d) => self.db.cache_issue_detail(&d),
                    Err(e) => self.status = format!("Couldn't load issue details: {e}"),
                }
            }
            Msg::MSearch(req, res) => {
                if req == self.pulls.search_req {
                    self.pulls.search_loading = false;
                    self.pulls.search_results = Some(res);
                }
            }
            Msg::Packs(id, res) => {
                self.pulls.packs.insert(id, Some(res));
            }
            Msg::Found(is, auto, res) => {
                // Not looked for any more: cancelled.
                if !self.pulls.finding.remove(&is.id) {
                    return;
                }
                if !auto {
                    // A Find: show what's there on the row; nothing downloads until asked.
                    self.forget_dl(&format!("metron:{}", is.id));
                    let found = match res {
                        Ok(Some(info)) if !info.issues.is_empty() => Ok(info),
                        Ok(_) => Err("Not on GetComics.".to_string()),
                        Err(e) => Err(format!("GetComics search failed: {e}")),
                    };
                    self.status = match &found {
                        Ok(info) => format!("{}: {}", is.label(), info.issues.first().map(found_text).unwrap_or_default()),
                        Err(e) => format!("{}: {e}", is.label()),
                    };
                    self.pulls.found.insert(is.id, found);
                    return;
                }
                let error = match res {
                    // Only inside a pack: say which, rather than fetch a whole range for one issue.
                    Ok(Some(info)) if info.issues.first().is_some_and(|i| i.number.is_empty()) => {
                        let part = &info.issues[0];
                        format!("Only in the pack \"{}\" ({}) on GetComics: download it under Not downloaded.", part.title, part.size)
                    }
                    Ok(Some(info)) if !info.issues.is_empty() => {
                        self.forget_dl(&format!("metron:{}", is.id));
                        let issue = info.issues[0].clone();
                        self.queue_download_linked(&info, &issue, Some((is.series_id, is.id)));
                        self.status = format!("{} {}", if auto { "Auto-downloading" } else { "Downloading" }, is.label());
                        return;
                    }
                    Ok(_) => format!("{} isn't on GetComics yet.", is.label()),
                    Err(e) => format!("GetComics search failed: {e}"),
                };
                self.lookup_failed(&is, auto, error);
            }
            _ => {}
        }
    }

    /// Every few hours: refresh this and last week, then queue pulled issues not owned yet.
    pub fn auto_tick(&mut self, ctx: &egui::Context) {
        if !self.auto_download {
            return;
        }
        let t = ctx.input(|i| i.time);
        if t < self.auto_next {
            ctx.request_repaint_after(Duration::from_secs_f64(self.auto_next - t));
            return;
        }
        self.auto_next = t + AUTO_EVERY;
        // Manga have no weekly feed: refetch pulled series so newly posted volumes show up (dated today).
        for (id, _) in self.db.pulls() {
            if anilist::is_manga(id) {
                self.ensure_series(ctx, id, true);
            }
        }
        let this = Date::today().week_start();
        self.pulls.auto_pending = 0;
        for w in [this, this.add_days(-7)] {
            if self.ensure_week(ctx, w, true) {
                self.pulls.auto_pending += 1;
            }
        }
        if self.pulls.auto_pending == 0 {
            self.run_auto_download(ctx);
        }
    }

    fn run_auto_download(&mut self, ctx: &egui::Context) {
        let today = Date::today();
        let retry_before = now() - 20 * 3600;
        let mut candidates = self.db.auto_candidates(&today.add_days(-14).to_string(), &today.to_string(), retry_before);
        if self.auto_wanted {
            for is in self.db.wanted_candidates(&today.to_string(), retry_before) {
                if !candidates.iter().any(|c| c.id == is.id) {
                    candidates.push(is);
                }
            }
        }
        // No file yet, and not marked owned or read by hand.
        candidates.retain(|is| self.matcher.issue(is).is_none() && !self.matcher.marked(is.id));
        for is in &candidates {
            self.db.record_attempt(is.id);
        }
        self.find_many(ctx, candidates, true);
    }

    /// Pull or stop pulling a tracker series; a new pull loads its issues.
    pub(crate) fn set_pull(&mut self, ctx: &egui::Context, id: i64, on: bool) {
        self.db.set_pull(id, on);
        if on {
            self.ensure_series(ctx, id, false);
        }
    }

    fn apply(&mut self, ctx: &egui::Context, acts: Vec<Act>) {
        for a in acts {
            match a {
                Act::OpenSeries(id) => self.open_metron_series(ctx, id),
                Act::Pull(id, on) => self.set_pull(ctx, id, on),
                Act::Auto(id, on) => self.db.set_pull_auto(id, on),
                Act::MarkIssue(id, owned, read) => {
                    let mut m = self.db.mark("issue", id);
                    m.owned = owned.unwrap_or(m.owned);
                    m.read = read.unwrap_or(m.read);
                    self.db.set_mark("issue", id, &m);
                    self.comics_dirty = true;
                }
                Act::ComicRead(comic, read) => {
                    self.db.set_read(comic, read);
                    self.comics_dirty = true;
                }
                Act::Want(id, on) => {
                    let mut m = self.db.mark("issue", id);
                    m.want = on;
                    self.db.set_mark("issue", id, &m);
                    if on {
                        self.db.clear_attempt(id);
                    }
                }
                Act::Download(is) => self.find_and_download(ctx, is, false),
                Act::Cancel(id) => self.cancel_issue(id),
                Act::ImportFile(is) => self.add_file_for(ctx, &is),
                Act::Read(comic) => self.open_comic(ctx, comic),
                Act::AddToList(pick, issue) => self.add_to_list(pick, "issue", issue),
                Act::Week(delta) => {
                    let w = self.pulls.week.unwrap_or_else(|| Date::today().week_start());
                    self.pulls.week = Some(w.add_days(7 * delta));
                }
                Act::ThisWeek => self.pulls.week = Some(Date::today().week_start()),
                Act::RefreshWeek => {
                    let w = self.pulls.week.unwrap_or_else(|| Date::today().week_start());
                    self.ensure_week(ctx, w, true);
                }
                Act::RefreshSeries(id) => self.ensure_series(ctx, id, true),
                Act::Rate(kind, r, stars) => {
                    let mut m = self.db.mark(kind, r);
                    m.rating = stars;
                    self.db.set_mark(kind, r, &m);
                }
                Act::SelectIssue(id) => self.pulls.selected_issue = id,
                Act::FindMany(list) => self.find_many(ctx, list, false),
                Act::DownloadMany(list) => {
                    for is in list {
                        self.find_and_download(ctx, is, false);
                    }
                }
                Act::Pack(pack, series_id) => {
                    let (post, part) = *pack;
                    // The download's library series joins this run through the post's link.
                    self.db.set_source_link(&post.url, series_id);
                    self.queue_download_linked(&post, &part, None);
                    self.status = format!("Downloading {}", part.title);
                }
                Act::Chapters(id, chapters) => self.download_chapters(id, chapters),
                Act::Link(local, metron) => {
                    self.db.link_series(local, metron);
                    self.pulls.linking = None;
                    self.comics_dirty = true;
                    self.open_metron_series(ctx, metron);
                }
            }
        }
    }

    /// Comics come from Metron, which needs a free account; manga (AniList) don't. Without a token,
    /// say so in a line and let everything else work. Returns whether the token is missing.
    fn metron_banner(&mut self, ui: &mut egui::Ui) -> bool {
        if !self.metron_token.trim().is_empty() {
            return false;
        }
        crate::sortbar::card(ui, |ui| {
            ui.label("Manga work without an account. For comics, create a free account at metron.cloud and paste your API token in Settings.");
            ui.horizontal_wrapped(|ui| {
                if ui.button("Open metron.cloud").clicked() {
                    ui.ctx().open_url(egui::OpenUrl::new_tab("https://metron.cloud/"));
                }
                if ui.button("Open Settings").clicked() {
                    self.view = View::Settings;
                }
            });
        });
        ui.add_space(6.0);
        true
    }

    /// Note editor bound to (kind, ref); keeps the text across frames and saves each change.
    pub(crate) fn note_editor(&mut self, ui: &mut egui::Ui, kind: &str, reference: i64) {
        if !matches!(&self.pulls.note, Some((k, r, _)) if k == kind && *r == reference) {
            self.pulls.note = Some((kind.to_string(), reference, self.db.mark(kind, reference).note));
        }
        let Some((_, _, text)) = &mut self.pulls.note else { return };
        let resp = ui.add(egui::TextEdit::multiline(text).hint_text("Your notes…").desired_rows(3).desired_width(f32::INFINITY));
        crate::widgets::typed_multiline(&resp, text);
        if resp.changed() {
            let mut m = self.db.mark(kind, reference);
            m.note = text.clone();
            self.db.set_mark(kind, reference, &m);
        }
    }

    // ---- Pulls tab -----------------------------------------------------------------------

    pub fn pulls_ui(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let mut acts = Vec::new();
        egui::Panel::top("pulls_tabs").frame(crate::sortbar::toolbar_frame(ui)).show(ui, |ui| {
            let compact = crate::sortbar::bar_narrow(ui);
            let pulls = if compact { "Pulls" } else { "My pulls" };
            let names = [(Tab::Home, "This week"), (Tab::Week, "Releases"), (Tab::Pulls, pulls), (Tab::Want, "Wants")];
            let spec = crate::sortbar::BarSpec { sheet: self.pulls.tab != Tab::Home, ..Default::default() };
            crate::sortbar::app_bar(ui, "pulls_tools", spec, |ui, part| match part {
                crate::sortbar::Part::Title => {
                    crate::sortbar::title(ui, "Pulls");
                    if !compact {
                        crate::sortbar::tabs(ui, &mut self.pulls.tab, &names);
                    }
                }
                crate::sortbar::Part::More => self.pulls_options(ui),
                // The filter is set in the options: show here that one is on, and take it off.
                crate::sortbar::Part::Actions => {
                    if let Some(f) = self.pulls.tab_filter().filter(|f| !f.is_empty())
                        && ui.button("× Clear search").on_hover_text(format!("Showing only \"{f}\"")).clicked()
                    {
                        f.clear();
                    }
                }
                _ => {}
            });
            if compact {
                crate::sortbar::tabs(ui, &mut self.pulls.tab, &names);
            }
        });
        egui::CentralPanel::default().show(ui, |ui| {
            self.metron_banner(ui);
            // Each tab keeps its own scroll position.
            ui.push_id(self.pulls.tab as u8, |ui| match self.pulls.tab {
                Tab::Home => self.home_ui(ui, &mut acts),
                Tab::Week => self.week_ui(ui, &mut acts),
                Tab::Pulls => self.my_pulls_ui(ui, &mut acts),
                Tab::Want => self.want_ui(ui, &mut acts),
            });
        });
        self.apply(&ctx, acts);
    }

    /// Filter and sort for the current tab: in the app bar's options.
    fn pulls_options(&mut self, ui: &mut egui::Ui) {
        let p = &mut self.pulls;
        match p.tab {
            Tab::Home => {}
            Tab::Week => crate::sortbar::group(ui, "Filter and sort", |ui| {
                filter_box(ui, &mut p.filter, "Filter…");
                sort_bar(ui, "week_sort", &[(IssueSort::Series, "Series"), (IssueSort::Released, "Release day")], &mut p.week_sort, &mut p.week_desc);
            }),
            Tab::Pulls => crate::sortbar::group(ui, "Filter and sort", |ui| {
                filter_box(ui, &mut p.pulls_filter, "Filter series…");
                let options = [(PullSort::Name, "Name"), (PullSort::Latest, "Latest release"), (PullSort::Next, "Next release"), (PullSort::NotDownloaded, "Not downloaded")];
                sort_bar(ui, "pulls_sort", &options, &mut p.pulls_sort, &mut p.pulls_desc);
            }),
            Tab::Want => crate::sortbar::group(ui, "Filter and sort", |ui| {
                filter_box(ui, &mut p.want_filter, "Filter…");
                sort_bar(ui, "want_sort", &[(IssueSort::Released, "Release date"), (IssueSort::Series, "Series")], &mut p.want_sort, &mut p.want_desc);
            }),
        }
    }

    fn search_metron(&mut self, ctx: &egui::Context, q: String) {
        self.pulls.search_req += 1;
        self.pulls.search_loading = true;
        let (req, token, manga) = (self.pulls.search_req, self.token(), self.pulls.manga);
        self.spawn(ctx, move || Msg::MSearch(req, if manga { anilist::search_series(&q) } else { metron::search_series(&token, &q) }));
    }

    /// The link card's search results: one row each, with a button that links library series `local` to it.
    fn link_results_ui(&mut self, ui: &mut egui::Ui, local: i64, acts: &mut Vec<Act>) {
        match self.pulls.search_results.clone() {
            None => {}
            Some(Err(e)) => {
                ui.colored_label(theme::FAILED, e);
            }
            Some(Ok(v)) if v.is_empty() => {
                ui.label("No series found.");
            }
            Some(Ok(v)) => {
                egui::ScrollArea::vertical().id_salt("series_results").max_height(420.0).show(ui, |ui| {
                    for (s, cover) in &v {
                        let (label, line) = (s.label(), series_line(s));
                        let (thumb, _) = widgets::list_row(ui, widgets::Row { title: &label, subtitle: &line, ..Default::default() }, |ui| {
                            if ui.button("Link to this series").clicked() {
                                acts.push(Act::Link(local, s.id));
                            }
                        });
                        self.paint_cover(ui, cover, thumb.rect);
                    }
                });
            }
        }
    }

    /// Empty This week and My pulls: how to pull a series, and a way to Discover.
    fn no_pulls(&mut self, ui: &mut egui::Ui, heading: &str) {
        let line = "Search for a series in Discover and press Pull: its new issues show up here and can download automatically.";
        if widgets::empty_state(ui, heading, line, &["Open Discover"]).is_some() {
            self.go_to(View::Browse);
        }
    }

    /// Dashboard: what's new for your pulls this week, what to read/get next, what's coming.
    fn home_ui(&mut self, ui: &mut egui::Ui, acts: &mut Vec<Act>) {
        let ctx = ui.ctx().clone();
        let today = Date::today();
        let this_week = today.week_start();
        self.ensure_week(&ctx, this_week, false);
        self.ensure_week(&ctx, this_week.add_days(7), false);
        let pulls = self.db.pulls();
        if pulls.is_empty() {
            self.no_pulls(ui, "Nothing pulled yet");
            return;
        }
        let pulled: HashSet<i64> = pulls.iter().map(|p| p.0).collect();
        for &(id, _) in &pulls {
            self.ensure_series(&ctx, id, false);
        }
        let wanted: HashSet<i64> = self.db.wanted().into_iter().collect();
        let lists = self.lists.cache.clone();
        let t = today.to_string();

        let mut new_this_week: Vec<MIssue> = self
            .db
            .issues_between(&this_week.to_string(), &this_week.add_days(6).to_string())
            .into_iter()
            .filter(|i| pulled.contains(&i.series_id))
            .collect();
        sort_issues(&mut new_this_week, IssueSort::Series, false);

        // Unread per pulled series: the first released issue you haven't read (with a file or not).
        let mut next_up: Vec<MIssue> = pulls
            .iter()
            .filter_map(|&(id, _)| {
                self.db
                    .series_issues(id)
                    .into_iter()
                    .filter(|i| !i.store_date.is_empty() && i.store_date <= t)
                    .find(|i| self.matcher.read(i) != ReadStatus::Read)
            })
            .collect();
        // Ready to read first, then by release date.
        let no_file = |i: &MIssue| self.matcher.issue(i).is_none();
        next_up.sort_by(|a, b| no_file(a).cmp(&no_file(b)).then(a.store_date.cmp(&b.store_date)));

        let mut coming: Vec<MIssue> = self
            .db
            .issues_between(&today.add_days(1).to_string(), &today.add_days(28).to_string())
            .into_iter()
            .filter(|i| pulled.contains(&i.series_id))
            .collect();
        sort_issues(&mut coming, IssueSort::Released, false);

        egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            ui.heading(format!("New for your pulls · {}", week_label(this_week)));
            if self.pulls.loading_weeks.contains(&this_week) {
                ui.spinner();
            }
            if new_this_week.is_empty() {
                ui.weak("None of your pulled series have a release this week.");
            }
            ui.horizontal_wrapped(|ui| {
                for is in &new_this_week {
                    self.issue_card(ui, is, true, wanted.contains(&is.id), &lists, acts);
                }
            });
            ui.add_space(8.0);
            ui.heading("Unread from your pulls");
            ui.weak("The next issue you haven't read in each pulled series. Ones on device first.");
            if next_up.is_empty() {
                ui.weak("You're all caught up.");
            }
            ui.horizontal_wrapped(|ui| {
                for is in &next_up {
                    self.issue_card(ui, is, true, wanted.contains(&is.id), &lists, acts);
                }
            });
            ui.add_space(8.0);
            ui.heading("Coming soon");
            if coming.is_empty() {
                ui.weak("No upcoming issues known for the next four weeks.");
            }
            for is in &coming {
                let label = is.label();
                let st = self.tracker_status(is);
                let w = wanted.contains(&is.id);
                let (line, chip) = (issue_line(&st, w, &is.store_date), st.file.label());
                let row = widgets::Row { title: &label, subtitle: &line, chip: Some((&chip, st.file.color())), error: st.file.error(), ..Default::default() };
                let (thumb, title) = widgets::list_row(ui, row, |ui| {
                    if let Some(next) = widgets::state_pill(ui, &st.file, st.read, Some(w)) {
                        issue_step(is, &st, next, w, acts);
                    }
                });
                self.paint_cover(ui, &is.image, thumb.rect);
                if title.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                    acts.push(Act::OpenSeries(is.series_id));
                }
            }
        });
    }

    fn week_ui(&mut self, ui: &mut egui::Ui, acts: &mut Vec<Act>) {
        let ctx = ui.ctx().clone();
        let start = *self.pulls.week.get_or_insert_with(|| Date::today().week_start());
        self.ensure_week(&ctx, start, false);
        // Wrapped: on a phone the week label and its buttons don't fit one row, and an overlong row widens the whole
        // page so the card grid below spills off the screen too.
        ui.horizontal_wrapped(|ui| {
            if ui.button("‹").on_hover_text("Previous week").clicked() {
                acts.push(Act::Week(-1));
            }
            ui.label(egui::RichText::new(week_label(start)).strong().size(theme::TITLE));
            if ui.button("›").on_hover_text("Next week").clicked() {
                acts.push(Act::Week(1));
            }
            if start != Date::today().week_start() && ui.button("This week").clicked() {
                acts.push(Act::ThisWeek);
            }
            if ui.button("Refresh").clicked() {
                acts.push(Act::RefreshWeek);
            }
            if self.pulls.loading_weeks.contains(&start) {
                ui.spinner();
                ui.weak("Loading releases from Metron…");
            }
        });
        if let Some(e) = &self.pulls.week_err {
            ui.colored_label(theme::FAILED, e);
        }
        let issues = self.db.issues_between(&start.to_string(), &start.add_days(6).to_string());
        let pulled: HashSet<i64> = self.db.pulls().into_iter().map(|p| p.0).collect();
        let wanted: HashSet<i64> = self.db.wanted().into_iter().collect();
        let f = self.pulls.filter.to_lowercase();
        let issues: Vec<MIssue> = issues.into_iter().filter(|i| f.is_empty() || i.label().to_lowercase().contains(&f)).collect();
        if issues.is_empty() && !self.pulls.loading_weeks.contains(&start) {
            if widgets::empty_state(ui, "No releases", "No releases cached for this week. Press Refresh to load them.", &["Refresh"]).is_some() {
                acts.push(Act::RefreshWeek);
            }
            return;
        }
        let mut issues = issues;
        sort_issues(&mut issues, self.pulls.week_sort, self.pulls.week_desc);
        let (mine, rest): (Vec<_>, Vec<_>) = issues.into_iter().partition(|i| pulled.contains(&i.series_id));
        let (want, rest): (Vec<_>, Vec<_>) = rest.into_iter().partition(|i| wanted.contains(&i.id));
        let lists = self.lists.cache.clone();
        egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            for (title, group) in [("Your pulls", &mine), ("Wanted", &want), ("All releases", &rest)] {
                if group.is_empty() {
                    continue;
                }
                ui.add_space(6.0);
                ui.heading(format!("{title} ({})", group.len()));
                ui.horizontal_wrapped(|ui| {
                    for is in group.iter() {
                        self.issue_card(ui, is, pulled.contains(&is.series_id), wanted.contains(&is.id), &lists, acts);
                    }
                });
            }
        });
    }

    fn issue_card(&mut self, ui: &mut egui::Ui, is: &MIssue, pulled: bool, wanted: bool, lists: &[(i64, String, i64)], acts: &mut Vec<Act>) {
        let st = self.tracker_status(is);
        let status = match st.file.badge() {
            None if wanted && matches!(st.file, FileStatus::NotDownloaded | FileStatus::Findable) => Some(("Wanted", theme::PULLED)),
            b => b,
        };
        let (size, _) = crate::sortbar::scaled_card(ui.ctx(), CARD, COVER_H);
        let tex = if ui.is_rect_visible(egui::Rect::from_min_size(ui.cursor().min, size)) { self.thumb(&is.image) } else { None };
        // Series on the first line, number on its own line: "Series name Vol. 3" cut off the number on phones.
        let short = if is.number.is_empty() { String::new() } else { is.short() };
        let progress = if let ReadStatus::Reading(f) = st.read { Some(f) } else { None };
        let card = widgets::Card { title: &is.series_name, subtitle: &short, status, read: st.read == ReadStatus::Read, progress, pulled, state: Some(&st.file), ..Default::default() };
        let (resp, _, step) = widgets::cover_card(ui, tex.as_ref(), &card);
        if !ui.is_rect_visible(resp.rect) {
            return;
        }
        if let Some(next) = step {
            issue_step(is, &st, next, wanted, acts);
        }
        let resp = resp.on_hover_text(format!("{}\nReleased {}", is.label(), is.store_date));
        if resp.clicked() {
            acts.push(Act::OpenSeries(is.series_id));
        }
        resp.context_menu(|ui| self.issue_menu(ui, is, pulled, wanted, lists, acts));
    }

    /// An issue card's context menu: secondary actions only (the state button is on the card), each also on the
    /// Series page and its issue panel.
    fn issue_menu(
        &self,
        ui: &mut egui::Ui,
        is: &MIssue,
        pulled: bool,
        wanted: bool,
        lists: &[(i64, String, i64)],
        acts: &mut Vec<Act>,
    ) {
        let st = self.tracker_status(is);
        if ui.button("Series").clicked() {
            acts.push(Act::OpenSeries(is.series_id));
            ui.close();
        }
        if ui.selectable_label(pulled, if pulled { "Pulled" } else { "Pull" }).clicked() {
            acts.push(Act::Pull(is.series_id, !pulled));
            ui.close();
        }
        if st.comic.is_none() && ui.button(if wanted { "Remove from want list" } else { "Want" }).clicked() {
            acts.push(Act::Want(is.id, !wanted));
            ui.close();
        }
        if let Some(pick) = add_to_list_menu(ui, lists) {
            acts.push(Act::AddToList(pick, is.id));
        }
        if st.comic.is_none() && cfg!(not(any(target_os = "android", target_os = "ios"))) && ui.button("Import file…").clicked() {
            acts.push(Act::ImportFile(is.clone()));
            ui.close();
        }
    }

    fn my_pulls_ui(&mut self, ui: &mut egui::Ui, acts: &mut Vec<Act>) {
        let pulls = self.db.pulls();
        if pulls.is_empty() {
            self.no_pulls(ui, "No pulls yet");
            return;
        }
        let today = Date::today().to_string();
        struct Row {
            id: i64,
            auto: bool,
            name: String,
            owned: usize,
            released: usize,
            latest: Option<MIssue>,
            next: Option<MIssue>,
            cover: String,
        }
        let mut rows: Vec<Row> = pulls
            .into_iter()
            .map(|(id, auto)| {
                let issues = self.db.series_issues(id);
                let released: Vec<&MIssue> = issues.iter().filter(|i| !i.store_date.is_empty() && i.store_date <= today).collect();
                Row {
                    id,
                    auto,
                    name: self.db.series_info(id).map(|s| s.0.label()).unwrap_or_else(|| format!("Series {id}")),
                    owned: released.iter().filter(|i| self.matcher.issue(i).is_some()).count(),
                    released: released.len(),
                    latest: released.last().map(|i| (*i).clone()),
                    next: issues.iter().find(|i| i.store_date > today).cloned(),
                    cover: released
                        .iter()
                        .rev()
                        .chain(issues.iter().collect::<Vec<_>>().iter())
                        .find(|i| !i.image.is_empty())
                        .map(|i| i.image.clone())
                        .unwrap_or_default(),
                }
            })
            .collect();
        let f = self.pulls.pulls_filter.to_lowercase();
        rows.retain(|r| has(&r.name, &f));
        let date = |i: &Option<MIssue>| i.as_ref().map(|i| i.store_date.clone()).unwrap_or_default();
        let nat = crate::formats::natural_cmp;
        rows.sort_by(|a, b| {
            let o = match self.pulls.pulls_sort {
                PullSort::Name => nat(&a.name, &b.name),
                PullSort::Latest => date(&a.latest).cmp(&date(&b.latest)),
                // Series with no known next issue go last.
                PullSort::Next => (a.next.is_none(), date(&a.next)).cmp(&(b.next.is_none(), date(&b.next))),
                PullSort::NotDownloaded => (a.released - a.owned).cmp(&(b.released - b.owned)),
            };
            dir(o, self.pulls.pulls_desc)
        });
        // Phones: one row per series in place of the table.
        if crate::compact(ui.ctx()) {
            egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                for r in &rows {
                    let line = format!("{} of {} on device", r.owned, r.released);
                    let (thumb, title) = widgets::list_row(ui, widgets::Row { title: &r.name, subtitle: &line, ..Default::default() }, |ui| {
                        if pull_button(ui, true).clicked() {
                            acts.push(Act::Pull(r.id, false));
                        }
                        let mut a = r.auto;
                        if widgets::switch(ui, &mut a).changed() {
                            acts.push(Act::Auto(r.id, a));
                        }
                        ui.weak("Auto-download");
                    });
                    self.paint_cover(ui, &r.cover, thumb.rect);
                    if thumb.clicked() || title.clicked() {
                        acts.push(Act::OpenSeries(r.id));
                    }
                }
            });
            return;
        }
        egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            egui::Grid::new("pulls").striped(true).num_columns(7).spacing([16.0, 8.0]).show(ui, |ui| {
                for h in ["", "Series", "On device", "Latest", "Next", "Auto-download", ""] {
                    ui.strong(h);
                }
                ui.end_row();
                for r in &rows {
                    let (rect, cover) = ui.allocate_exact_size(widgets::THUMB, Sense::click());
                    self.paint_cover(ui, &r.cover, rect);
                    if cover.on_hover_text("Series").clicked() {
                        acts.push(Act::OpenSeries(r.id));
                    }
                    if ui.link(&r.name).clicked() {
                        acts.push(Act::OpenSeries(r.id));
                    }
                    ui.label(format!("{} of {}", r.owned, r.released));
                    ui.label(r.latest.as_ref().map(|i| format!("{} · {}", i.short(), i.store_date)).unwrap_or_default());
                    ui.label(r.next.as_ref().map(|i| format!("{} · {}", i.short(), i.store_date)).unwrap_or_else(|| "—".into()));
                    let mut a = r.auto;
                    if widgets::switch(ui, &mut a).changed() {
                        acts.push(Act::Auto(r.id, a));
                    }
                    if pull_button(ui, true).clicked() {
                        acts.push(Act::Pull(r.id, false));
                    }
                    ui.end_row();
                }
            });
        });
    }

    fn want_ui(&mut self, ui: &mut egui::Ui, acts: &mut Vec<Act>) {
        let mut wanted: Vec<MIssue> = self.db.wanted().into_iter().filter_map(|id| self.db.issue(id)).collect();
        if wanted.is_empty() {
            let line = "Use Want on an issue that isn't downloaded: it downloads on release when auto-download for wanted issues is on.";
            if widgets::empty_state(ui, "Nothing wanted", line, &["Open Discover"]).is_some() {
                self.go_to(View::Browse);
            }
            return;
        }
        let f = self.pulls.want_filter.to_lowercase();
        wanted.retain(|i| has(&i.label(), &f));
        sort_issues(&mut wanted, self.pulls.want_sort, self.pulls.want_desc);
        egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            for is in &wanted {
                let label = is.label();
                let st = self.tracker_status(is);
                let (line, chip) = (issue_line(&st, false, &is.store_date), st.file.label());
                let row = widgets::Row { title: &label, subtitle: &line, chip: Some((&chip, st.file.color())), error: st.file.error(), ..Default::default() };
                let (thumb, title) = widgets::list_row(ui, row, |ui| {
                    if ui.button("Remove").clicked() {
                        acts.push(Act::Want(is.id, false));
                    }
                    // Upcoming: no step (Remove is the want toggle here).
                    if let Some(next) = widgets::state_pill(ui, &st.file, st.read, None) {
                        issue_step(is, &st, next, true, acts);
                    }
                });
                self.paint_cover(ui, &is.image, thumb.rect);
                if title.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                    acts.push(Act::OpenSeries(is.series_id));
                }
            }
        });
    }

    // ---- Series page ---------------------------------------------------------------------

    pub fn metron_series_ui(&mut self, ui: &mut egui::Ui, id: i64) {
        let ctx = ui.ctx().clone();
        let mut acts = Vec::new();
        self.ensure_series(&ctx, id, false);
        self.ensure_packs(&ctx, id);
        let info = self.db.series_info(id).map(|s| s.0);
        let issues = self.db.series_issues(id);
        let pulled = self.db.pulls().into_iter().find(|p| p.0 == id);
        let wanted: HashSet<i64> = self.db.wanted().into_iter().collect();
        let lists = self.lists.cache.clone();
        let today = Date::today().to_string();
        let manga = anilist::is_manga(id);
        let statuses: HashMap<i64, Status> = issues.iter().map(|i| (i.id, self.tracker_status(i))).collect();

        egui::Panel::top("mseries_top").frame(crate::sortbar::toolbar_frame(ui)).show(ui, |ui| {
            let title = info.as_ref().map(|s| s.label()).unwrap_or_else(|| "Series".into());
            let spec = crate::sortbar::BarSpec { back: Some(crate::view_name(self.pulls.back.unwrap_or(View::Pulls))), sheet: true, ..Default::default() };
            let loading = self.pulls.loading_series.contains(&id);
            let bar = crate::sortbar::app_bar(ui, "mseries_top", spec, |ui, part| match part {
                crate::sortbar::Part::Title => crate::sortbar::title(ui, &title),
                crate::sortbar::Part::Actions if loading => {
                    ui.spinner();
                }
                crate::sortbar::Part::More => crate::sortbar::group(ui, "Series", |ui| {
                    if ui.add_enabled(!loading, egui::Button::new("Refresh")).on_hover_text("Load its issues from the tracker again").clicked() {
                        acts.push(Act::RefreshSeries(id));
                    }
                }),
                _ => {}
            });
            if bar.back {
                self.view = self.pulls.back.take().unwrap_or(View::Pulls);
            }
        });
        // Cover, the facts, how many are on device, Pull, Auto-download and the one download button.
        crate::sortbar::info_panel(ui, "mseries_info", 300.0).frame(crate::sortbar::toolbar_frame(ui).inner_margin(12)).show(ui, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| {
                let released: Vec<&MIssue> = issues.iter().filter(|i| !i.store_date.is_empty() && i.store_date <= today).collect();
                let on_device = released.iter().filter(|i| statuses[&i.id].file.has_file()).count();
                let pick = |f: fn(&FileStatus) -> bool| released.iter().filter(|i| f(&statuses[&i.id].file)).map(|i| (*i).clone()).collect::<Vec<MIssue>>();
                let to_find = pick(FileStatus::wants_find);
                let available = pick(|f| matches!(f, FileStatus::Available(_)));
                let rect = crate::sortbar::info_head(ui, vec2(220.0, 330.0), |ui| {
                    if let Some(s) = &info {
                        let years = match (s.year_began, s.year_end) {
                            (0, _) => String::new(),
                            (b, 0) => format!("{b}–present"),
                            (b, e) => format!("{b}–{e}"),
                        };
                        ui.label([s.publisher.as_str(), years.as_str()].into_iter().filter(|x| !x.is_empty()).collect::<Vec<_>>().join(" · "));
                    }
                    widgets::meter(ui, on_device, released.len(), ui.available_width().min(220.0));
                    ui.horizontal_wrapped(|ui| {
                        let on = pulled.is_some();
                        if pull_button(ui, on).clicked() {
                            acts.push(Act::Pull(id, !on));
                        }
                        if let Some((_, auto)) = pulled {
                            let mut a = auto;
                            if widgets::switch(ui, &mut a).changed() {
                                acts.push(Act::Auto(id, a));
                            }
                            ui.label("Auto-download");
                        }
                    });
                    // Downloads depend on what the site has: look first, then download what was found.
                    if !to_find.is_empty()
                        && widgets::primary(ui, &format!("Find {} on GetComics", to_find.len()))
                            .on_hover_text("Looks each one up (one at a time) and shows what's there; nothing downloads yet")
                            .clicked()
                    {
                        acts.push(Act::FindMany(to_find));
                    }
                    if !available.is_empty()
                        && widgets::primary(ui, &format!("Download {} available", available.len()))
                            .on_hover_text(if manga { "Every volume whose chapters are on Weeb Central" } else { "Every issue found on GetComics (pack files once each)" })
                            .clicked()
                    {
                        acts.push(Act::DownloadMany(available));
                    }
                    if let Some(loose) = self.pulls.manga_loose.get(&id).filter(|l| !l.is_empty()).cloned() {
                        let (first, last) = (&loose[0].0, &loose[loose.len() - 1].0);
                        ui.weak(format!("{} chapter(s) not in a volume yet (ch. {first}–{last})", loose.len()));
                        if ui.button("Download new chapters").on_hover_text("One CBZ per chapter, from weebcentral").clicked() {
                            acts.push(Act::Chapters(id, loose));
                        }
                    }
                    if let Some(e) = self.pulls.series_err.get(&id) {
                        ui.colored_label(theme::FAILED, e);
                    }
                });
                if let Some(first) = issues.first() {
                    self.paint_cover(ui, &first.image, rect);
                }
            });
        });

        // The selected issue: a panel on the right on wide windows, a page on narrower ones. The panel is always there
        // (empty when closed): one that comes and goes shifts the automatic ids after it.
        let sel = self.pulls.selected_issue.and_then(|s| issues.iter().find(|i| i.id == s).cloned());
        // Also a page where the panel would leave the issue list too narrow to read.
        let compact = crate::compact(&ctx) || ui.available_width() < 700.0;
        if let Some(sel) = sel.as_ref().filter(|_| compact) {
            let page = crate::sortbar::page(&ctx, egui::Id::NULL.with(("issue_page", sel.id)), &sel.label(), |ui| {
                self.issue_panel(ui, sel, &statuses[&sel.id], wanted.contains(&sel.id), &lists, &mut acts);
            });
            if page.closed {
                acts.push(Act::SelectIssue(None));
            }
        }
        let wide_open = sel.is_some() && !compact;
        let panel = egui::Panel::right("issue_panel").resizable(false).show_separator_line(wide_open);
        let panel = if wide_open { panel.exact_size(340.0).frame(crate::sortbar::toolbar_frame(ui).inner_margin(12)) } else { panel.exact_size(0.0).frame(egui::Frame::NONE) };
        panel.show(ui, |ui| {
            if let Some(sel) = sel.as_ref().filter(|_| wide_open) {
                egui::ScrollArea::vertical().id_salt(("issue_panel", sel.id)).show(ui, |ui| {
                    if issue_head(ui, &sel.label()) {
                        acts.push(Act::SelectIssue(None));
                    }
                    self.issue_panel(ui, sel, &statuses[&sel.id], wanted.contains(&sel.id), &lists, &mut acts);
                });
            }
        });

        egui::CentralPanel::default().show(ui, |ui| {
            if !manga && self.metron_banner(ui) {
                return;
            }
            if issues.is_empty() {
                ui.label(if self.pulls.loading_series.contains(&id) { "Loading issues…" } else { "No issues cached." });
                return;
            }
            let shows = |f: StatusFilter, is: &MIssue| {
                let st = &statuses[&is.id];
                let upcoming = is.store_date.is_empty() || is.store_date > today;
                match f {
                    StatusFilter::All => true,
                    StatusFilter::NotDownloaded => !st.file.has_file() && !upcoming,
                    StatusFilter::OnDevice => st.file.has_file(),
                    StatusFilter::Read => st.read == ReadStatus::Read,
                    StatusFilter::Wanted => wanted.contains(&is.id),
                    StatusFilter::Upcoming => upcoming,
                }
            };
            ui.horizontal_wrapped(|ui| {
                for (f, label) in [
                    (StatusFilter::All, "All"),
                    (StatusFilter::NotDownloaded, "Not downloaded"),
                    (StatusFilter::OnDevice, "On device"),
                    (StatusFilter::Read, "Read"),
                    (StatusFilter::Wanted, "Wanted"),
                    (StatusFilter::Upcoming, "Upcoming"),
                ] {
                    let n = issues.iter().filter(|is| shows(f, is)).count();
                    ui.selectable_value(&mut self.pulls.issue_status, f, format!("{label} ({n})"));
                }
                ui.separator();
                crate::sortbar::dir_toggle(ui, &mut self.pulls.issues_newest_first, "Newest first", "Oldest first");
            });
            let status = self.pulls.issue_status;
            let pack_missing: Vec<f64> =
                if status == StatusFilter::NotDownloaded && !manga { issues.iter().filter(|is| shows(status, is)).filter_map(|is| is.number.parse().ok()).collect() } else { vec![] };
            let mut view: Vec<&MIssue> = issues.iter().filter(|is| shows(status, is)).collect();
            if self.pulls.issues_newest_first {
                view.reverse();
            }
            // Room for three lines of error under failed rows.
            let failed = view.iter().any(|is| statuses[&is.id].file.error().is_some());
            let error_h = if failed { 3.0 * ui.text_style_height(&egui::TextStyle::Small) + 8.0 } else { 0.0 };
            let row_h = 66.0f32.max(ui.spacing().interact_size.y + 4.0) + error_h;
            // Rows can't wrap (fixed height): narrower panes fold Want / Add to list into a "…" menu; phones also
            // drop the date.
            let narrow = ui.available_width() < 900.0;
            let tiny = ui.available_width() < 500.0;
            egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                if let Some(s) = info.as_ref().filter(|s| !s.genres.is_empty() || !s.description.is_empty()) {
                    crate::sortbar::titled_card(ui, "About this series", |ui| {
                        if !s.genres.is_empty() {
                            ui.weak(&s.genres);
                        }
                        if !s.description.is_empty() {
                            widgets::description(ui, id, &s.description);
                        }
                    });
                    ui.add_space(8.0);
                }
                self.packs_card(ui, id, &pack_missing, &mut acts);
                if view.is_empty() {
                    ui.label("No issues match.");
                }
                for &is in &view {
                    // Only rows on screen are drawn: long runs stay fast.
                    if !ui.is_rect_visible(egui::Rect::from_min_size(ui.cursor().min, vec2(ui.available_width(), row_h))) {
                        ui.allocate_space(vec2(ui.available_width(), row_h));
                        continue;
                    }
                    let st = &statuses[&is.id];
                    let is_wanted = wanted.contains(&is.id);
                    let selected = self.pulls.selected_issue == Some(is.id);
                    let label = is.label();
                    let line = issue_line(st, is_wanted, if tiny { "" } else { is.store_date.as_str() });
                    let chip = st.file.label();
                    let row = widgets::Row { title: &label, subtitle: &line, chip: Some((&chip, st.file.color())), error: st.file.error(), selected };
                    let (thumb, title) = ui
                        .allocate_ui_with_layout(vec2(ui.available_width(), row_h), egui::Layout::top_down(egui::Align::Min), |ui| {
                            ui.set_min_height(row_h);
                            widgets::list_row(ui, row, |ui| {
                                let mut more = |ui: &mut egui::Ui| {
                                    if let Some(pick) = add_to_list_menu(ui, &lists) {
                                        acts.push(Act::AddToList(pick, is.id));
                                    }
                                    // Upcoming rows have Want as their state button.
                                    if st.comic.is_none() && st.file != FileStatus::Upcoming && ui.selectable_label(is_wanted, "Want").clicked() {
                                        acts.push(Act::Want(is.id, !is_wanted));
                                    }
                                };
                                if narrow {
                                    ui.menu_button("…", more);
                                } else {
                                    more(ui);
                                }
                                if let Some(next) = widgets::state_pill(ui, &st.file, st.read, Some(is_wanted)) {
                                    issue_step(is, st, next, is_wanted, &mut acts);
                                }
                            })
                        })
                        .inner;
                    self.paint_cover(ui, &is.image, thumb.rect);
                    if thumb.on_hover_text("Details").clicked() || title.on_hover_text("Details and credits").clicked() {
                        acts.push(Act::SelectIssue(if selected { None } else { Some(is.id) }));
                    }
                }
                // Below the issues: your rating and notes.
                ui.add_space(12.0);
                crate::sortbar::titled_card(ui, "Your rating and notes", |ui| {
                    if let Some(r) = stars(ui, self.db.mark("series", id).rating) {
                        acts.push(Act::Rate("series", id, r));
                    }
                    self.note_editor(ui, "series", id);
                });
                crate::keep_focus_visible(ui);
            });
        });
        self.apply(&ctx, acts);
    }

    /// The selected issue on the Series page: its cover, status and description, the action bar (state button, Want, Add to
    /// list, Import file…), Own a copy and Mark read, rating, credits and notes.
    fn issue_panel(&mut self, ui: &mut egui::Ui, sel: &MIssue, st: &Status, wanted: bool, lists: &[(i64, String, i64)], acts: &mut Vec<Act>) {
        let w = ui.available_width().min(160.0);
        let (rect, _) = ui.allocate_exact_size(vec2(w, w * 1.5), Sense::hover());
        self.paint_cover(ui, &sel.image, rect);
        ui.weak(format!("Released {}", if sel.store_date.is_empty() { "TBA" } else { &sel.store_date }));
        ui.colored_label(st.file.color(), st.file.label());
        if let Some(e) = st.file.error() {
            ui.colored_label(theme::FAILED, e);
        }
        let about = self.issue_description(ui.ctx(), sel.id);
        if !about.is_empty() {
            widgets::description(ui, sel.id, &about);
            ui.add_space(4.0);
        }
        ui.horizontal_wrapped(|ui| {
            if let Some(next) = widgets::state_pill(ui, &st.file, st.read, Some(wanted)) {
                issue_step(sel, st, next, wanted, acts);
            }
            if st.comic.is_none() && st.file != FileStatus::Upcoming && ui.selectable_label(wanted, "Want").clicked() {
                acts.push(Act::Want(sel.id, !wanted));
            }
            if let Some(pick) = add_to_list_menu(ui, lists) {
                acts.push(Act::AddToList(pick, sel.id));
            }
            if st.comic.is_none()
                && cfg!(not(any(target_os = "android", target_os = "ios")))
                && ui.button("Import file…").on_hover_text("Have this issue as a file already? Pick it to link it here").clicked()
            {
                acts.push(Act::ImportFile(sel.clone()));
            }
        });
        // Read: the comic's own state, else marked by hand. Own a copy never changes the status.
        let m = self.db.mark("issue", sel.id);
        ui.horizontal(|ui| {
            let mut own = m.owned;
            if widgets::switch(ui, &mut own).changed() {
                acts.push(Act::MarkIssue(sel.id, Some(own), None));
            }
            ui.label("Own a copy").on_hover_text("A copy outside this app (paper, another app): auto-download skips it");
        });
        ui.horizontal(|ui| {
            let mut read = st.read == ReadStatus::Read;
            if widgets::switch(ui, &mut read).changed() {
                acts.push(match st.comic {
                    Some(comic) => Act::ComicRead(comic, read),
                    None => Act::MarkIssue(sel.id, None, Some(read)),
                });
            }
            ui.label("Mark read");
        });
        if let Some(r) = stars(ui, m.rating) {
            acts.push(Act::Rate("issue", sel.id, r));
        }
        ui.separator();
        self.credits_ui(ui, sel.id);
        ui.add_space(4.0);
        self.note_editor(ui, "issue", sel.id);
    }

    // ---- Manga downloads -------------------------------------------------------------------

    /// Cache a fetched manga: series, volumes (newly downloadable ones dated today) and their chapters.
    fn cache_manga(&mut self, m: anilist::Manga) {
        let id = m.series.id;
        let seen_before = self.db.series_info(id).is_some_and(|(_, t)| t > 0);
        let today = Date::today().to_string();
        let start = if m.series.year_began > 0 { format!("{}-01-01", m.series.year_began) } else { "1900-01-01".into() };
        let mut volumes = m.volumes;
        for v in &mut volumes {
            let was_available = !self.db.manga_chapters(v.issue.id).is_empty();
            let cached = self.db.issue(v.issue.id).map(|i| i.store_date).filter(|d| !d.is_empty());
            // A volume that just became downloadable counts as this week's release; otherwise keep its date.
            v.issue.store_date = if seen_before && !v.chapters.is_empty() && !was_available { today.clone() } else { cached.unwrap_or_else(|| start.clone()) };
        }
        let issues: Vec<MIssue> = volumes.iter().map(|v| v.issue.clone()).collect();
        self.db.cache_series(&m.series, &issues);
        self.db.set_manga_chapters(&volumes);
        self.pulls.manga_loose.insert(id, m.loose);
    }

    /// Library series info for a manga download (grouped under the AniList title).
    fn manga_series_info(&self, series_id: i64, cover: &str) -> SeriesInfo {
        let s = self.db.series_info(series_id).map(|s| s.0).unwrap_or_default();
        SeriesInfo {
            source: "weebcentral".into(),
            title: s.name,
            cover: cover.into(),
            description: s.description,
            genres: s.genres.split(", ").filter(|g| !g.is_empty()).map(String::from).collect(),
            writers: vec![s.publisher],
            year: if s.year_began > 0 { s.year_began.to_string() } else { String::new() },
            ..Default::default()
        }
    }

    /// Queue a manga volume: its weebcentral chapters, saved as one CBZ.
    fn download_volume(&mut self, is: &MIssue, auto: bool) {
        let chapters = self.db.manga_chapters(is.id);
        if chapters.is_empty() {
            self.lookup_failed(is, auto, format!("{} isn't on weebcentral yet.", is.label()));
            return;
        }
        self.forget_dl(&format!("metron:{}", is.id));
        let info = self.manga_series_info(is.series_id, &is.image);
        let issue = Issue { id: is.id.to_string(), title: is.label(), number: is.number.clone(), url: format!("weebcentral:{}", chapters.join(",")), ..Default::default() };
        self.queue_download_linked(&info, &issue, Some((is.series_id, is.id)));
        self.status = format!("{} {}", if auto { "Auto-downloading" } else { "Downloading" }, is.label());
    }

    /// An issue not found on the download site is a Failed row in Activity, automatic or not. Its row is the one
    /// Import file… uses for the issue; Retry looks it up again.
    fn lookup_failed(&mut self, is: &MIssue, auto: bool, error: String) {
        if !auto {
            self.status = error.clone();
        }
        let (series, issue) = self.tracker_item(is);
        let series = SeriesInfo { cover: is.image.clone(), ..series };
        self.add_dl(crate::DlEntry { key: crate::dl_key(&series, &issue), series, issue, metron: Some((is.series_id, is.id)), state: crate::DlState::Failed(error) });
    }

    /// A tracker issue as a download item ("metron:<issue id>"): filed under the library series already linked
    /// to its Metron series, so it groups with its issues.
    fn tracker_item(&self, is: &MIssue) -> (SeriesInfo, Issue) {
        let title = self.comics.iter().find(|c| c.series_metron_id == Some(is.series_id)).map(|c| c.series.clone()).unwrap_or_else(|| is.series_name.clone());
        let series = SeriesInfo { source: "metron".into(), title, ..Default::default() };
        (series, Issue { id: is.id.to_string(), title: is.label(), number: is.number.clone(), ..Default::default() })
    }

    /// Chapters past the last known volume: one CBZ each, not linked to a volume.
    fn download_chapters(&mut self, series_id: i64, chapters: Vec<(String, String)>) {
        let image = self.db.series_issues(series_id).first().map(|i| i.image.clone()).unwrap_or_default();
        let info = self.manga_series_info(series_id, &image);
        for (n, chapter_id) in chapters {
            let issue = Issue { id: format!("ch-{chapter_id}"), title: format!("{} Ch. {n}", info.title), url: format!("weebcentral:{chapter_id}"), ..Default::default() };
            self.queue_download_linked(&info, &issue, None);
        }
        self.status = "Downloading chapters from weebcentral…".into();
    }

    /// "Link to Metron" dialog for a library series, opened from the library details panel.
    /// Inline card for linking a library series to Metron/AniList (shown where the link was started).
    pub fn link_card(&mut self, ui: &mut egui::Ui) {
        let Some((local, name)) = self.pulls.linking.clone() else { return };
        let ctx = ui.ctx().clone();
        let ctx = &ctx;
        let mut open = true;
        let mut acts = Vec::new();
        crate::sortbar::card(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new(format!("Link “{name}” to Metron")).strong().size(theme::TITLE));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("Cancel").clicked() {
                        open = false;
                    }
                });
            });
            ui.add_space(4.0);
            self.metron_banner(ui);
            ui.horizontal_wrapped(|ui| {
                ui.selectable_value(&mut self.pulls.manga, false, "Comics");
                ui.selectable_value(&mut self.pulls.manga, true, "Manga");
                let edit = ui.add(egui::TextEdit::singleline(&mut self.pulls.search).desired_width(220.0));
                crate::widgets::typed(&edit, &self.pulls.search);
                if crate::sortbar::clear_button(ui, &mut self.pulls.search) {
                    // A reply still on its way is dropped.
                    self.pulls.search_req += 1;
                    self.pulls.search_loading = false;
                    self.pulls.search_results = None;
                }
                let enter = edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                if ui.button("Search").clicked() || enter {
                    self.search_metron(ctx, self.pulls.search.clone());
                }
                if self.pulls.search_loading {
                    ui.spinner();
                }
            });
            ui.weak("Pick the matching series (check the start year).");
            self.link_results_ui(ui, local, &mut acts);
        });
        if !open {
            self.pulls.linking = None;
        }
        self.apply(ctx, acts);
    }

    /// Tracker series a Browse series (by URL) was pulled as, and whether it is pulled now.
    pub fn source_pull_state(&self, url: &str) -> (bool, bool) {
        let on = self.source_series(url).is_some_and(|id| self.db.pulls().iter().any(|p| p.0 == id));
        (on, self.pulls.resolving.contains(url))
    }

    /// The tracker series of a Browse card: Metron cards carry it, others were matched before (or not yet).
    fn source_series(&self, url: &str) -> Option<i64> {
        crate::sources::metron_src::series_id(url).or_else(|| self.db.source_link(url))
    }

    /// Pull/unpull a Browse series. The first pull looks it up on Metron (comics) or AniList (manga) in the
    /// background; the match is remembered by URL.
    pub fn toggle_source_pull(&mut self, ctx: &egui::Context, url: &str, title: &str, manga: bool) {
        if let Some(id) = self.source_series(url) {
            let on = self.db.pulls().iter().any(|p| p.0 == id);
            self.db.set_pull(id, !on);
            if !on {
                self.ensure_series(ctx, id, false);
            }
            return;
        }
        self.find_source_series(ctx, url, title, manga, Then::Pull);
    }

    /// Pick the tracker series of a Browse series again (its remembered match was wrong).
    pub fn relink_source_series(&mut self, ctx: &egui::Context, url: &str, title: &str, manga: bool) {
        self.find_source_series(ctx, url, title, manga, Then::Relink);
    }

    /// Remember the match, then pull or open it.
    fn use_source_series(&mut self, ctx: &egui::Context, url: &str, then: Then, s: &MSeries) {
        let old = self.db.source_link(url);
        self.db.set_source_link(url, s.id);
        match then {
            Then::Open => {
                self.open_metron_series(ctx, s.id);
                if anilist::is_manga(s.id) {
                    self.ensure_series(ctx, s.id, true);
                }
            }
            Then::Pull => {
                self.db.set_pull(s.id, true);
                self.ensure_series(ctx, s.id, false);
                self.status = format!("Pulled {}", s.label());
            }
            Then::Relink => {
                // A pull of the wrong series moves to the right one.
                if let Some(old) = old.filter(|&o| o != s.id && self.db.pulls().iter().any(|p| p.0 == o)) {
                    self.db.set_pull(old, false);
                    self.db.set_pull(s.id, true);
                    self.ensure_series(ctx, s.id, false);
                }
                self.status = format!("Linked to {}", s.label());
            }
        }
    }

    /// "Which series is this?": the candidates of an uncertain match, one row each.
    pub fn choose_series_prompt(&mut self, ctx: &egui::Context) {
        let Some(c) = self.pulls.choosing.clone() else { return };
        let mut picked = None;
        let page = crate::sortbar::page(ctx, egui::Id::NULL.with(("choose_series", &c.url)), "Which series is this?", |ui| {
            ui.label(egui::RichText::new(&c.title).weak());
            ui.add_space(6.0);
            for (i, (s, cover)) in c.candidates.iter().enumerate() {
                let years = if s.year_began > 0 { s.year_began.to_string() } else { String::new() };
                let issues = if s.issue_count > 0 { format!("{} issues", s.issue_count) } else { String::new() };
                let line = [s.publisher.as_str(), years.as_str(), issues.as_str()].into_iter().filter(|x| !x.is_empty()).collect::<Vec<_>>().join(" · ");
                let best = i == 0 && c.candidates.len() > 1;
                let row = widgets::Row { title: &s.name, subtitle: &line, chip: best.then_some(("Best guess", theme::ACCENT)), ..Default::default() };
                let (thumb, _) = widgets::list_row(ui, row, |ui| {
                    if ui.button("This one").clicked() {
                        picked = Some(s.clone());
                    }
                });
                self.paint_cover(ui, cover, thumb.rect);
                if thumb.clicked() {
                    picked = Some(s.clone());
                }
                ui.separator();
            }
            ui.button("None of these").clicked()
        });
        if let Some(s) = picked {
            self.pulls.choosing = None;
            self.use_source_series(ctx, &c.url, c.then, &s);
        } else if page.inner || page.closed {
            self.pulls.choosing = None;
            self.status = "Not linked. Discover searches Metron by any name.".into();
        }
    }

    /// Open the Metron/AniList page of a Browse series without pulling it.
    pub fn open_source_series(&mut self, ctx: &egui::Context, url: &str, title: &str, manga: bool) {
        match self.source_series(url) {
            Some(id) => {
                self.open_metron_series(ctx, id);
                // The same chapters a tap on the card lists, not a day-old copy.
                if manga {
                    self.ensure_series(ctx, id, true);
                }
            }
            None => self.find_source_series(ctx, url, title, manga, Then::Open),
        }
    }

    /// Look a Browse series up on Metron (comics) or AniList (manga) in the background; the match is remembered
    /// by URL, then pulled or opened.
    fn find_source_series(&mut self, ctx: &egui::Context, url: &str, title: &str, manga: bool, then: Then) {
        if !manga && self.metron_token.trim().is_empty() {
            self.status = "Add your Metron API token in Settings to see or pull comic series.".into();
            return;
        }
        if !self.pulls.resolving.insert(url.to_string()) {
            return;
        }
        let (url, title, name, year, token) =
            (url.to_string(), title.to_string(), crate::sources::series_name(title), crate::sources::title_year(title), self.token());
        let number = crate::sources::split_title(&title).1.parse().ok();
        self.spawn(ctx, move || {
            let res = match_series(&token, &name, year, number, manga);
            Msg::PullFound(url, title, then, res)
        });
    }

    /// Start linking a library series: prefill and run the search.
    pub fn start_link(&mut self, ctx: &egui::Context, local_series_id: i64, name: &str) {
        self.pulls.linking = Some((local_series_id, name.to_string()));
        self.pulls.search = name.to_string();
        self.pulls.search_results = None;
        if self.pulls.manga || !self.metron_token.trim().is_empty() {
            self.search_metron(ctx, name.to_string());
        }
    }
}

/// The issue panel's first row: the title, wrapped beside Close. True when Close is clicked.
fn issue_head(ui: &mut egui::Ui, title: &str) -> bool {
    ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
        let close = ui.button("Close").clicked();
        ui.with_layout(egui::Layout::top_down(egui::Align::Min), |ui| {
            ui.add(egui::Label::new(egui::RichText::new(title).strong().size(theme::TITLE)).wrap());
        });
        close
    })
    .inner
}

#[cfg(test)]
mod tests {
    use super::*;

    /// GetComics writes "Series – Subtitle", Metron "Series: Subtitle".
    #[test]
    fn a_dash_matches_metrons_colon() {
        let name = crate::sources::series_name("Biker Mice from Mars – Scorch #1 (2026)");
        assert_eq!(subtitle(&name), Some("Scorch"));
        let hits = [(MSeries { id: 1, name: "Biker Mice from Mars".into(), ..Default::default() }, String::new()), (MSeries { id: 2, name: "Biker Mice from Mars: Scorch".into(), year_began: 2026, ..Default::default() }, String::new())];
        assert_eq!(pick_series(&hits, &name, Some(2026), Some(1.0), false).map(|s| s.id), Some(2));
    }

    #[test]
    fn a_long_title_fits_the_issue_panel() {
        let ctx = egui::Context::default();
        let mut wide = 0.0;
        let mut out = ctx.run_ui(Default::default(), |ui| {
            ui.allocate_ui_with_layout(vec2(316.0, 600.0), egui::Layout::top_down(egui::Align::Min), |ui| {
                issue_head(ui, "Teenage Mutant Ninja Turtles: Saturday Morning Adventures Continued #12");
                wide = ui.min_rect().width();
            });
        });
        out.textures_delta.clear();
        assert!(wide <= 316.0, "{wide} points wide");
    }

    #[test]
    fn found_issues_say_where_they_are() {
        let issue = |title: &str, number: &str, size: &str| Issue { title: title.into(), number: number.into(), size: size.into(), ..Default::default() };
        assert_eq!(found_text(&issue("Teenage Mutant Ninja Turtles #16 – 26 (2012-2013)", "", "484 MB")), "In pack #16 – 26 · 484 MB");
        assert_eq!(found_text(&issue("Batman #2 (2026)", "2", "87 MB")), "On GetComics · 87 MB");
        assert_eq!(found_text(&issue("Batman #2 (2026)", "2", "")), "On GetComics");
    }

    #[test]
    fn browse_series_pick_the_right_run() {
        let s = |id, name: &str, year| (MSeries { id, name: name.into(), year_began: year, ..Default::default() }, String::new());
        let all = vec![s(1, "Batman", 1940), s(2, "Batman", 2016), s(3, "Batman", 2025), s(4, "Batman Beyond", 2016)];
        assert_eq!(pick_series(&all, "Batman", Some(2024), None, false).map(|s| s.id), Some(2), "run that started before the post's year");
        assert_eq!(pick_series(&all, "Batman", None, None, false).map(|s| s.id), Some(3), "newest run without a year");
        assert_eq!(pick_series(&all, "Robin", None, None, false), None, "comics need a name match");
        let tmnt = |id, year, issue_count| (MSeries { id, name: "Teenage Mutant Ninja Turtles".into(), year_began: year, issue_count, ..Default::default() }, String::new());
        let runs = vec![tmnt(5785, 2011, 155), tmnt(7881, 2024, 24)];
        assert_eq!(pick_series(&runs, "Teenage Mutant Ninja Turtles", Some(2024), Some(150.0), false).map(|s| s.id), Some(5785), "#150 is past the 2024 run");
        assert_eq!(pick_series(&runs, "Teenage Mutant Ninja Turtles", Some(2024), Some(2.0), false).map(|s| s.id), Some(7881));
        let name = "Tales of the Teenage Mutant Ninja Turtles - Coastal Chaos";
        assert_eq!(subtitle(name), Some("Coastal Chaos"));
        assert_eq!(subtitle("Batman"), None);
        let found = vec![s(5, "TMNT: Coastal Chaos", 2026), s(6, "Coastal Chaos Annual Special", 2026), s(7, "Chaos", 2026)];
        assert_eq!(pick_by_subtitle(&found, name, "Coastal Chaos", Some(2026), None).map(|s| s.id), Some(5));
        // What Metron returns for "Saturday Morning Adventures": the newest run before 2026 is the wrong one.
        let sma = vec![
            s(15036, "Dungeons & Dragons: Saturday Morning Adventures", 2023),
            s(6884, "Dungeons & Dragons: Saturday Morning Adventures II", 2024),
            s(11745, "Teenage Mutant Ninja Turtles: Saturday Morning Adventures", 2022),
            s(5811, "Teenage Mutant Ninja Turtles: Saturday Morning Adventures", 2023),
            s(7817, "Teenage Mutant Ninja Turtles / Usagi Yojimbo: Saturday Morning Adventures", 2024),
        ];
        let name = "Teenage Mutant Ninja Turtles \u{2013} Saturday Morning Adventures";
        assert_eq!(pick_by_subtitle(&sma, name, subtitle(name).unwrap(), Some(2026), None).map(|s| s.id), Some(5811));
        assert_eq!(pick_series(&[s(-9, "Sousou no Frieren", 2020)], "Frieren - Beyond Journey's End", None, None, true).map(|s| s.id), Some(-9), "manga fall back to the best match");
    }

    #[test]
    fn week_labels() {
        assert_eq!(week_label(Date { y: 2026, m: 11, d: 29 }), "Nov 29 – Dec 5, 2026");
    }
}

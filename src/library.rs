//! Library view: offline grid of local comics, filters, import, metadata editing.

use crate::db::Comic;
use crate::lists::{add_to_list_menu, ListPick};
use crate::sortbar::{self, dir, sort_bar};
use crate::widgets::{self, CARD, COVER_H};
use crate::{app_dir, theme, App, View};
use egui::{Rect, Sense, vec2};

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub enum Filter {
    #[default]
    All,
    Unread,
    Reading,
    Read,
}

/// Where the file is: this device, or a network folder (read by streaming).
#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub enum Location {
    #[default]
    All,
    OnDevice,
    OnNetwork,
}

/// Library's two tabs.
#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
pub enum LibTab {
    #[default]
    Comics,
    Lists,
}

/// Comics, manga (right-to-left), or both.
#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub enum Kind {
    #[default]
    All,
    Comics,
    Manga,
}

/// Series fields being edited, plus credits to apply to the series' comics.
pub struct SeriesEdit {
    id: i64,
    meta: crate::db::SeriesMeta,
    writer: String,
    artist: String,
    only_empty: bool,
}

/// How the library is browsed: every comic, or grouped by a metadata field.
#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
pub enum GroupBy {
    Comics,
    #[default]
    Series,
    Writers,
    Artists,
    Publishers,
    Genres,
    Years,
}

const UNKNOWN: &str = "Unknown";

/// The groups a comic belongs to. Multi-value fields ("A, B") put it in several groups.
fn group_keys(c: &Comic, g: GroupBy) -> Vec<String> {
    let split = |s: &str| s.split([',', ';']).map(str::trim).filter(|s| !s.is_empty()).map(String::from).collect::<Vec<_>>();
    let keys = match g {
        GroupBy::Comics => return vec![],
        GroupBy::Series => vec![c.series.clone()],
        GroupBy::Writers => split(&c.writer),
        GroupBy::Artists => split(&c.penciller),
        GroupBy::Publishers => vec![c.publisher.clone()],
        GroupBy::Genres => split(&c.genres),
        GroupBy::Years => vec![c.year.clone()],
    };
    let keys: Vec<String> = keys.into_iter().filter(|k| !k.trim().is_empty()).collect();
    if keys.is_empty() { vec![UNKNOWN.into()] } else { keys }
}

/// Group name -> indices into `comics`, sorted by name (naturally; years newest first), "Unknown" last.
fn build_groups(comics: &[Comic], shown: &[usize], g: GroupBy) -> Vec<(String, Vec<usize>)> {
    let mut map: std::collections::HashMap<String, Vec<usize>> = Default::default();
    for &i in shown {
        for k in group_keys(&comics[i], g) {
            map.entry(k).or_default().push(i);
        }
    }
    let mut groups: Vec<_> = map.into_iter().collect();
    groups.sort_by(|a, b| {
        let by_name = crate::formats::natural_cmp(&a.0, &b.0);
        (a.0 == UNKNOWN).cmp(&(b.0 == UNKNOWN)).then(if g == GroupBy::Years { by_name.reverse() } else { by_name })
    });
    groups
}

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub enum ComicSort {
    #[default]
    Series,
    Title,
    Added,
    LastRead,
    Progress,
    Year,
    Publisher,
}

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub enum GroupSort {
    #[default]
    Name,
    Count,
    Unread,
}

fn progress(c: &Comic) -> f32 {
    if c.read { 1.0 } else if c.page_count == 0 { 0.0 } else { (c.last_page + 1) as f32 / c.page_count as f32 }
}

/// Order library indices for display.
fn sort_comics(comics: &[Comic], idx: &mut [usize], sort: ComicSort, desc: bool) {
    let nat = crate::formats::natural_cmp;
    idx.sort_by(|&a, &b| {
        let (x, y) = (&comics[a], &comics[b]);
        let by_series = || nat(&x.series, &y.series).then_with(|| nat(&x.number, &y.number));
        let o = match sort {
            ComicSort::Series => by_series(),
            ComicSort::Title => nat(&x.display_title(), &y.display_title()),
            ComicSort::Added => x.added.cmp(&y.added),
            ComicSort::LastRead => x.read_at.cmp(&y.read_at),
            ComicSort::Progress => progress(x).total_cmp(&progress(y)),
            ComicSort::Year => nat(&x.year, &y.year).then_with(by_series),
            ComicSort::Publisher => nat(&x.publisher, &y.publisher).then_with(by_series),
        };
        dir(o, desc)
    });
}

/// For each series you've started: the first unread, unstarted issue after the last one you read.
/// Most recently read series first.
fn next_up(comics: &[Comic]) -> Vec<usize> {
    let mut by_series: std::collections::HashMap<i64, Vec<usize>> = Default::default();
    for (i, c) in comics.iter().enumerate() {
        if let Some(s) = c.series_id {
            by_series.entry(s).or_default().push(i);
        }
    }
    let mut out: Vec<(Option<i64>, usize)> = Vec::new();
    for mut idx in by_series.into_values() {
        idx.sort_by(|&a, &b| crate::formats::natural_cmp(&comics[a].number, &comics[b].number));
        let Some(last_read) = idx.iter().rposition(|&i| comics[i].read) else { continue };
        if idx.iter().any(|&i| !comics[i].read && comics[i].last_page > 0) {
            continue; // already in "Continue reading"
        }
        if let Some(&next) = idx[last_read + 1..].iter().find(|&&i| !comics[i].read) {
            let recent = idx.iter().filter_map(|&i| comics[i].read_at).max();
            out.push((recent, next));
        }
    }
    out.sort_by_key(|&(recent, _)| std::cmp::Reverse(recent));
    out.into_iter().map(|(_, i)| i).collect()
}

/// The issues just before and after comic `id` in its series (indices into `comics`), by issue number as in Next up:
/// the nearest other numbers, so missing issues are skipped.
pub(crate) fn adjacent_issues(comics: &[Comic], id: i64) -> (Option<usize>, Option<usize>) {
    use std::cmp::Ordering::{Greater, Less};
    let nat = crate::formats::natural_cmp;
    let Some(cur) = comics.iter().find(|c| c.id == id).filter(|c| c.series_id.is_some() && !c.number.is_empty()) else { return (None, None) };
    let (mut prev, mut next): (Option<usize>, Option<usize>) = (None, None);
    for (i, c) in comics.iter().enumerate() {
        if c.series_id != cur.series_id || c.number.is_empty() {
            continue;
        }
        match nat(&c.number, &cur.number) {
            Less if prev.is_none_or(|p| nat(&c.number, &comics[p].number) == Greater) => prev = Some(i),
            Greater if next.is_none_or(|n| nat(&c.number, &comics[n].number) == Less) => next = Some(i),
            _ => {}
        }
    }
    (prev, next)
}

#[derive(Default)]
pub struct LibraryState {
    search: String,
    filter: Filter,
    location: Location,
    kind: Kind,
    sort: ComicSort,
    desc: bool,
    group_sort: GroupSort,
    group_desc: bool,
    group_by: GroupBy,
    /// Group currently opened (e.g. one series); `None` shows the list of groups.
    group: Option<String>,
    edit: Option<Comic>,
    series_edit: Option<SeriesEdit>,
    write_to_file: bool,
    confirm_remove: Option<i64>,
    pub tab: LibTab,
}

enum Action {
    Open(i64),
    Select(i64),
    SetRead(i64, bool),
    Edit(i64),
    /// Edit a library series (its id).
    EditSeries(i64),
    ShowInFolder(i64),
    Remove(i64),
    AddToList(ListPick, i64),
    /// Open the Metron series page.
    SeriesInfo(i64),
    /// Open a library series (local id).
    OpenSeries(i64),
    /// Link a library series (id, name) to Metron.
    Link(i64, String),
    Rate(i64, u8),
    /// Pull / unpull a Metron series.
    Pull(i64, bool),
    /// Copy a network comic into the library folder.
    Download(i64),
    /// Delete the downloaded copy of a network comic.
    RemoveDownload(i64),
}

/// Covers decoded per frame, so scrolling a big library stays smooth.
const COVER_LOADS_PER_FRAME: usize = 6;

fn matches(c: &Comic, filter: Filter, location: Location, kind: Kind, q: &str) -> bool {
    let kind_ok = match kind {
        Kind::All => true,
        Kind::Comics => !crate::is_manga(c),
        Kind::Manga => crate::is_manga(c),
    };
    let state_ok = kind_ok && match filter {
        Filter::All => true,
        Filter::Unread => !c.read && c.last_page == 0,
        Filter::Reading => !c.read && c.last_page > 0,
        Filter::Read => c.read,
    };
    let location_ok = match location {
        Location::All => true,
        Location::OnDevice => !c.streamed(),
        Location::OnNetwork => c.streamed(),
    };
    state_ok
        && location_ok
        && (q.is_empty()
            || [&c.series, &c.title, &c.publisher, &c.genres, &c.writer, &c.number]
                .iter()
                .any(|f| f.to_lowercase().contains(q)))
}

impl App {
    pub fn library_ui(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let mut actions = Vec::new();
        let lists_tab = self.lib.tab == LibTab::Lists;
        // Phones: an opened list fills the screen, with its name and a back button in the bar.
        let inside = self.open_list().filter(|_| lists_tab && crate::compact(&ctx));
        let title = inside.as_ref().map_or("Library", |l| l.1.as_str()).to_string();
        const TABS: [(LibTab, &str); 2] = [(LibTab::Comics, "Comics"), (LibTab::Lists, "Lists")];

        egui::Panel::top("lib_tools").frame(sortbar::toolbar_frame(ui)).show(ui, |ui| {
            let narrow = sortbar::bar_narrow(ui);
            let spec = sortbar::BarSpec { search: !lists_tab, sheet: !lists_tab, back: inside.as_ref().map(|_| "Lists") };
            let bar = sortbar::app_bar(ui, "lib_tools", spec, |ui, part| match part {
                sortbar::Part::Title => {
                    sortbar::title(ui, &title);
                    if !narrow {
                        sortbar::tabs(ui, &mut self.lib.tab, &TABS);
                    }
                }
                sortbar::Part::Search => {
                    sortbar::search_field(ui, &mut self.lib.search, "Search title, series, publisher, genre…", 260.0, 0.0);
                }
                sortbar::Part::More => self.library_options(ui, &ctx),
                _ => {}
            });
            if bar.search_closed {
                self.lib.search.clear();
            }
            if bar.back {
                self.close_list();
            }
            if narrow && inside.is_none() {
                sortbar::tabs(ui, &mut self.lib.tab, &TABS);
            }
        });
        if lists_tab {
            self.lists_body(ui);
            return;
        }

        egui::CentralPanel::default().show(ui, |ui| {
            if self.comics.is_empty() {
                self.empty_library(ui, &ctx);
                return;
            }
            let q = self.lib.search.to_lowercase();
            let mut shown: Vec<usize> =
                (0..self.comics.len()).filter(|&i| matches(&self.comics[i], self.lib.filter, self.lib.location, self.lib.kind, &q)).collect();
            let mut loads = 0;
            let grouped = self.lib.group_by != GroupBy::Comics;

            // An opened group (series have their own page; this is the rest): its comics under a back line.
            if grouped && let Some(name) = self.lib.group.clone() {
                shown.retain(|&i| group_keys(&self.comics[i], self.lib.group_by).contains(&name));
                ui.horizontal(|ui| {
                    if ui.button(format!("‹ All {:?}", self.lib.group_by).to_lowercase()).clicked() {
                        self.lib.group = None;
                    }
                    ui.heading(&name);
                    let unread = shown.iter().filter(|&&i| !self.comics[i].read).count();
                    ui.weak(format!("{} comics · {unread} unread", shown.len()));
                });
                ui.separator();
                sort_comics(&self.comics, &mut shown, self.lib.sort, self.lib.desc);
                egui::ScrollArea::vertical().id_salt(("group", &name)).auto_shrink(false).show(ui, |ui| self.comic_grid(ui, &shown, &mut loads, &mut actions));
                return;
            }

            let home = self.lib.filter == Filter::All && self.lib.kind == Kind::All && self.lib.location == Location::All && q.is_empty();
            let rows: Vec<(&str, Vec<Comic>)> = if home {
                let mut reading: Vec<&Comic> = self.comics.iter().filter(|c| !c.read && c.last_page > 0).collect();
                reading.sort_by_key(|c| std::cmp::Reverse(c.read_at));
                let next = next_up(&self.comics).into_iter().take(12).map(|i| self.comics[i].clone()).collect();
                let week_ago = crate::db::now() - 7 * 24 * 3600;
                let mut new: Vec<Comic> = self.comics.iter().filter(|c| c.added >= week_ago).cloned().collect();
                new.sort_by_key(|c| std::cmp::Reverse(c.added));
                new.truncate(24);
                vec![("Continue reading", reading.into_iter().take(12).cloned().collect()), ("Next up", next), ("Recently added", new)]
            } else {
                vec![]
            };

            // One scroll area for the home rows and the grid, so small windows can reach everything.
            egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                for (title, items) in &rows {
                    if items.is_empty() {
                        continue;
                    }
                    ui.strong(*title);
                    egui::ScrollArea::horizontal().id_salt(title).show(ui, |ui| {
                        ui.horizontal(|ui| {
                            for c in items {
                                self.card(ui, c, &mut loads, &mut actions);
                            }
                        });
                    });
                    ui.separator();
                }
                if !grouped {
                    sort_comics(&self.comics, &mut shown, self.lib.sort, self.lib.desc);
                    self.comic_grid(ui, &shown, &mut loads, &mut actions);
                    return;
                }
                let mut groups = build_groups(&self.comics, &shown, self.lib.group_by);
                let unread = |g: &(String, Vec<usize>)| g.1.iter().filter(|&&i| !self.comics[i].read).count();
                match self.lib.group_sort {
                    // Name order (with "Unknown" last) comes from build_groups.
                    GroupSort::Name if self.lib.group_desc => groups.reverse(),
                    GroupSort::Name => {}
                    GroupSort::Count => groups.sort_by(|a, b| dir(a.1.len().cmp(&b.1.len()), self.lib.group_desc)),
                    GroupSort::Unread => groups.sort_by(|a, b| dir(unread(a).cmp(&unread(b)), self.lib.group_desc)),
                }
                if home {
                    ui.horizontal(|ui| {
                        ui.strong(format!("{:?}", self.lib.group_by));
                        ui.weak(groups.len().to_string());
                    });
                }
                if let Some(name) = self.group_grid(ui, &groups, &mut loads) {
                    // A series opens its own page; comics without a series (and other groupings) open in place.
                    let series = groups.iter().find(|g| g.0 == name).and_then(|g| g.1.iter().find_map(|&i| self.comics[i].series_id));
                    match series.filter(|_| self.lib.group_by == GroupBy::Series) {
                        Some(id) => actions.push(Action::OpenSeries(id)),
                        None => self.lib.group = Some(name),
                    }
                }
            });
        });

        self.lib_apply(&ctx, actions);
    }

    /// One library series: its comics as a cover grid, with Pull, Edit series and Link in the bar.
    pub fn library_series_ui(&mut self, ui: &mut egui::Ui, id: i64) {
        let ctx = ui.ctx().clone();
        // Same-named series rows show together, as on the series grid.
        let Some(name) = self.comics.iter().find(|c| c.series_id == Some(id)).map(|c| c.series.clone()) else {
            self.view = View::Library;
            return;
        };
        let shown: Vec<usize> = (0..self.comics.len()).filter(|&i| self.comics[i].series == name).collect();
        let metron = shown.iter().find_map(|&i| self.comics[i].series_metron_id);
        let pulled = metron.is_some_and(|m| self.db.pulls().iter().any(|p| p.0 == m));
        let mut actions = Vec::new();
        egui::Panel::top("lib_series_top").frame(sortbar::toolbar_frame(ui)).show(ui, |ui| {
            let spec = sortbar::BarSpec { back: Some(crate::view_name(self.back_target())), ..Default::default() };
            let bar = sortbar::app_bar(ui, "lib_series_top", spec, |ui, part| match part {
                sortbar::Part::Title => sortbar::title(ui, &name),
                sortbar::Part::Actions => {
                    if let Some(m) = metron
                        && crate::pulls::pull_button(ui, pulled).clicked()
                    {
                        actions.push(Action::Pull(m, !pulled));
                    }
                    sortbar::overflow(ui, |ui| {
                        if ui.button("Edit series").on_hover_text("Publisher, year, genres, description, and writer/artist for its comics").clicked() {
                            actions.push(Action::EditSeries(id));
                            ui.close();
                        }
                        match metron {
                            Some(m) if ui.button("Series").on_hover_text("Its tracker page: every issue, and what's not downloaded").clicked() => {
                                actions.push(Action::SeriesInfo(m));
                                ui.close();
                            }
                            None if ui.button("Link to series…").on_hover_text("Find this series on Metron to track missing issues and pull it").clicked() => {
                                actions.push(Action::Link(id, name.clone()));
                                ui.close();
                            }
                            _ => {}
                        }
                    });
                }
                _ => {}
            });
            if bar.back {
                self.go_back();
            }
        });
        egui::CentralPanel::default().show(ui, |ui| {
            egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                let unread = shown.iter().filter(|&&i| !self.comics[i].read).count();
                ui.weak(series_subtitle(shown.len(), unread));
                if self.lib.series_edit.as_ref().is_some_and(|e| e.id == id) {
                    self.series_edit_card(ui);
                }
                if self.pulls.linking.as_ref().is_some_and(|l| l.0 == id) {
                    self.link_card(ui);
                }
                if let Some(about) = self.db.series_meta(id).map(|m| m.description).filter(|d| !d.is_empty()) {
                    ui.add_space(4.0);
                    sortbar::titled_card(ui, "About this series", |ui| crate::widgets::description(ui, id, &about));
                }
                ui.add_space(4.0);
                let mut loads = 0;
                self.comic_grid(ui, &shown, &mut loads, &mut actions);
                crate::keep_focus_visible(ui);
            });
        });
        self.lib_apply(&ctx, actions);
    }

    /// Cover cards of `shown`, wrapped to the width. Off-screen rows only reserve space: big libraries stay fast.
    fn comic_grid(&mut self, ui: &mut egui::Ui, shown: &[usize], loads: &mut usize, actions: &mut Vec<Action>) {
        let (card, _) = crate::sortbar::scaled_card(ui.ctx(), CARD, COVER_H);
        let cols = ((ui.available_width() + 8.0) / (card.x + 8.0)).floor().max(1.0) as usize;
        for row in shown.chunks(cols) {
            let row_rect = Rect::from_min_size(ui.cursor().min, vec2(ui.available_width(), card.y));
            if !ui.is_rect_visible(row_rect) {
                ui.allocate_space(vec2(ui.available_width(), card.y));
                continue;
            }
            ui.horizontal(|ui| {
                for &i in row {
                    let c = self.comics[i].clone();
                    self.card(ui, &c, loads, actions);
                }
            });
        }
    }

    /// Import files or a folder, or rescan: the Import menu (options) and "Add a folder" (empty library).
    fn import_menu(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        #[cfg(not(any(target_os = "android", target_os = "ios")))]
        if ui.button("Files…").clicked()
            && let Some(files) = rfd::FileDialog::new()
                .add_filter("Comics", crate::formats::BOOK_EXTS)
                .pick_files()
        {
            self.import_paths(files, ctx);
        }
        #[cfg(not(any(target_os = "android", target_os = "ios")))]
        if ui.button("Folder…").clicked()
            && let Some(dir) = rfd::FileDialog::new().pick_folder()
        {
            self.import_paths(crate::import::find_books(&dir), ctx);
        }
        if ui.button("Rescan folders").on_hover_text("Library folder and network folders").clicked() {
            self.rescan(ctx);
        }
    }

    /// Library filters, grouping, sort and import: the toolbar strip on wide windows, the options sheet on phones.
    fn library_options(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        sortbar::group(ui, "Show", |ui| {
            for (f, label) in [(Filter::All, "All"), (Filter::Unread, "Unread"), (Filter::Reading, "Reading"), (Filter::Read, "Read")] {
                ui.selectable_value(&mut self.lib.filter, f, label);
            }
        });
        sortbar::group(ui, "Location", |ui| {
            for (l, label) in [(Location::All, "All"), (Location::OnDevice, "On device"), (Location::OnNetwork, "On network")] {
                ui.selectable_value(&mut self.lib.location, l, label);
            }
        });
        sortbar::group(ui, "Kind", |ui| {
            for (k, label) in [
                (Kind::All, "Comics & manga"),
                (Kind::Comics, "Comics"),
                (Kind::Manga, "Manga"),
            ] {
                ui.selectable_value(&mut self.lib.kind, k, label);
            }
        });
        sortbar::group(ui, "View and sort", |ui| {
            let before = self.lib.group_by;
            egui::ComboBox::from_id_salt("group_by")
                .selected_text(format!("View: {:?}", self.lib.group_by))
                .show_ui(ui, |ui| {
                    for g in [
                        GroupBy::Comics,
                        GroupBy::Series,
                        GroupBy::Writers,
                        GroupBy::Artists,
                        GroupBy::Publishers,
                        GroupBy::Genres,
                        GroupBy::Years,
                    ] {
                        ui.selectable_value(
                            &mut self.lib.group_by,
                            g,
                            format!("{g:?}"),
                        );
                    }
                });
            if before != self.lib.group_by {
                self.lib.group = None;
            }
            if self.lib.group_by != GroupBy::Comics && self.lib.group.is_none() {
                sort_bar(
                    ui,
                    "group_sort",
                    &[
                        (GroupSort::Name, "Name"),
                        (GroupSort::Count, "Comics"),
                        (GroupSort::Unread, "Unread"),
                    ],
                    &mut self.lib.group_sort,
                    &mut self.lib.group_desc,
                );
            } else {
                sort_bar(
                    ui,
                    "comic_sort",
                    &[
                        (ComicSort::Series, "Series & number"),
                        (ComicSort::Title, "Title"),
                        (ComicSort::Added, "Date added"),
                        (ComicSort::LastRead, "Last read"),
                        (ComicSort::Progress, "Progress"),
                        (ComicSort::Year, "Year"),
                        (ComicSort::Publisher, "Publisher"),
                    ],
                    &mut self.lib.sort,
                    &mut self.lib.desc,
                );
            }
        });
        sortbar::group(ui, "Library", |ui| {
            if crate::MOBILE {
                if ui.button("⟳ Rescan folders").on_hover_text("Library folder and network folders").clicked() {
                    self.rescan(ctx);
                }
                return;
            }
            ui.menu_button("Import", |ui| {
                self.import_menu(ui, ctx);
                if ui.button("Network folders…").clicked() {
                    self.view = View::Settings;
                }
            });
        });
    }

    /// The same on desktop and phones: Discover, then a way to add a folder, then network folders.
    fn empty_library(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let line = if crate::MOBILE {
            format!("Copy comics into {}, or download them from Discover.", self.lib_dir.display())
        } else {
            "Import CBZ, CBR, PDF or EPUB files, or download issues from Discover.".to_string()
        };
        // Mobile has no file picker: the library folder is scanned, after Android lets the app read it.
        #[cfg(target_os = "android")]
        let allow = !crate::android::has_storage_access();
        #[cfg(not(target_os = "android"))]
        let allow = false;
        let buttons: &[&str] = match (crate::MOBILE, allow) {
            (false, _) => &["🔍 Discover comics"],
            (true, true) => &["🔍 Discover comics", "Allow file access"],
            (true, false) => &["🔍 Discover comics", "⟳ Rescan folders"],
        };
        match widgets::empty_state(ui, "Your library is empty", &line, buttons) {
            Some(0) => self.view = View::Browse,
            #[cfg(target_os = "android")]
            Some(_) if allow => {
                if let Err(e) = crate::android::request_storage_access() {
                    self.status = format!("Could not open the permission page: {e}");
                }
            }
            Some(_) => self.rescan(ctx),
            None => {}
        }
        ui.vertical_centered(|ui| {
            if !crate::MOBILE {
                ui.menu_button("Add a folder", |ui| self.import_menu(ui, ctx));
            }
            ui.add_space(4.0);
            if ui.add(egui::Button::new(egui::RichText::new("Add a network folder").color(theme::WEAK)).frame(false)).clicked() {
                self.view = View::Settings;
            }
        });
    }

    fn lib_apply(&mut self, ctx: &egui::Context, actions: Vec<Action>) {
        let ctx = ctx.clone();
        for a in actions {
            match a {
                Action::Open(id) => self.open_comic(&ctx, id),
                Action::Select(id) => self.view = View::Comic(id),
                Action::SetRead(id, r) => {
                    self.db.set_read(id, r);
                    self.comics_dirty = true;
                }
                Action::Edit(id) => {
                    self.lib.edit = self.comics.iter().find(|c| c.id == id).cloned();
                    self.lib.write_to_file = false;
                    self.view = View::Comic(id);
                }
                Action::ShowInFolder(id) => {
                    if let Some(c) = self.comics.iter().find(|c| c.id == id) {
                        let path = std::path::Path::new(&c.path);
                        let _ = if cfg!(windows) {
                            std::process::Command::new("explorer").arg(format!("/select,{}", c.path)).spawn()
                        } else {
                            // No portable "select file" on Linux; open the containing folder.
                            std::process::Command::new("xdg-open").arg(path.parent().unwrap_or(path)).spawn()
                        };
                    }
                }
                Action::Remove(id) => {
                    self.lib.confirm_remove = Some(id);
                    self.view = View::Comic(id);
                }
                Action::EditSeries(id) => self.start_series_edit(id),
                Action::AddToList(pick, id) => self.add_to_list(pick, "comic", id),
                Action::SeriesInfo(id) => self.open_metron_series(&ctx, id),
                Action::OpenSeries(id) => self.view = View::LibrarySeries(id),
                // The link card shows where the link was started: the comic page or the series page.
                Action::Link(local, name) => self.start_link(&ctx, local, &name),
                Action::Pull(m, on) => {
                    self.db.set_pull(m, on);
                    self.status = if on { "Added to your pull list.".into() } else { "Removed from your pull list.".into() };
                }
                Action::Download(id) => self.remote_fetch(&ctx, id, true),
                Action::RemoveDownload(id) => self.remove_download(id),
                Action::Rate(id, stars) => {
                    let mut m = self.db.mark("comic", id);
                    m.rating = stars;
                    self.db.set_mark("comic", id, &m);
                }
            }
        }
    }

    /// Grid of group cards (cover of the group's first comic, name, counts), inside the caller's scroll area.
    /// Series cards show a gold outline when pulled and "On network" when none of their comics is on the device.
    /// Returns the clicked group.
    fn group_grid(&mut self, ui: &mut egui::Ui, groups: &[(String, Vec<usize>)], loads: &mut usize) -> Option<String> {
        if groups.is_empty() {
            ui.label("Nothing matches.");
            return None;
        }
        let series = self.lib.group_by == GroupBy::Series;
        let pulls: Vec<i64> = if series { self.db.pulls().into_iter().map(|p| p.0).collect() } else { vec![] };
        let mut clicked = None;
        let (card, _) = crate::sortbar::scaled_card(ui.ctx(), CARD, COVER_H);
        let cols = ((ui.available_width() + 8.0) / (card.x + 8.0)).floor().max(1.0) as usize;
        for row in groups.chunks(cols) {
            // Off-screen rows only reserve space.
            let row_rect = Rect::from_min_size(ui.cursor().min, vec2(ui.available_width(), card.y));
            if !ui.is_rect_visible(row_rect) {
                ui.allocate_space(vec2(ui.available_width(), card.y));
                continue;
            }
            ui.horizontal(|ui| {
                for (name, members) in row {
                    let tex = self.cover(ui.ctx(), self.comics[members[0]].id, loads);
                    let unread = members.iter().filter(|&&i| !self.comics[i].read).count();
                    let comics = || members.iter().map(|&i| &self.comics[i]);
                    let sub = if series { series_subtitle(members.len(), unread) } else { format!("{} · {unread} unread", members.len()) };
                    let card = widgets::Card {
                        title: name,
                        subtitle: &sub,
                        series: true,
                        stacked: true,
                        read: series && unread == 0,
                        pulled: comics().any(|c| c.series_metron_id.is_some_and(|m| pulls.contains(&m))),
                        status: (series && comics().all(Comic::streamed)).then_some(("On network", theme::ON_NETWORK)),
                        ..Default::default()
                    };
                    let (resp, ..) = widgets::cover_card(ui, tex.as_ref(), &card);
                    if resp.on_hover_text(name).clicked() {
                        clicked = Some(name.clone());
                    }
                }
            });
        }
        clicked
    }

    /// A library comic's cover scaled into `rect` (dark placeholder until it loads).
    pub(crate) fn paint_comic_cover(
        &mut self,
        ui: &egui::Ui,
        id: i64,
        rect: Rect,
        loads: &mut usize,
    ) {
        let tex = self.cover(ui.ctx(), id, loads);
        widgets::paint_cover(&ui.painter_at(rect), rect, tex.as_ref());
    }

    fn cover(
        &mut self,
        ctx: &egui::Context,
        id: i64,
        loads: &mut usize,
    ) -> Option<egui::TextureHandle> {
        if let Some(t) = self.covers.get(&id) {
            return t.clone();
        }
        if *loads >= COVER_LOADS_PER_FRAME {
            ctx.request_repaint();
            return None;
        }
        *loads += 1;
        let tex = std::fs::read(app_dir().join("covers").join(format!("{id}.jpg")))
            .ok()
            .and_then(|b| image::load_from_memory(&b).ok())
            .map(|img| {
                let rgba = img.to_rgba8();
                let ci = egui::ColorImage::from_rgba_unmultiplied([rgba.width() as usize, rgba.height() as usize], rgba.as_raw());
                ctx.load_texture(format!("cover-{id}"), ci, egui::TextureOptions::LINEAR)
            });
        self.covers.insert(id, tex.clone());
        tex
    }

    fn card(&mut self, ui: &mut egui::Ui, c: &Comic, loads: &mut usize, actions: &mut Vec<Action>) {
        // Covers load only for cards on screen (the home rows scroll sideways).
        let (size, _) = crate::sortbar::scaled_card(ui.ctx(), CARD, COVER_H);
        let tex = if ui.is_rect_visible(Rect::from_min_size(ui.cursor().min, size)) { self.cover(ui.ctx(), c.id, loads) } else { None };
        // Series and number on separate lines, so the number survives truncation on phones.
        let (title, sub) = if c.series.is_empty() || c.number.is_empty() { (c.display_title(), String::new()) } else { (c.series.clone(), format!("#{}", c.number)) };
        let card = widgets::Card {
            title: &title,
            subtitle: &sub,
            status: c.streamed().then_some(("On network", theme::ON_NETWORK)),
            read: c.read,
            progress: (!c.read && c.last_page > 0 && c.page_count > 0).then(|| (c.last_page + 1) as f32 / c.page_count as f32),
            ..Default::default()
        };
        let (resp, ..) = widgets::cover_card(ui, tex.as_ref(), &card);
        if !ui.is_rect_visible(resp.rect) {
            return;
        }
        let resp = resp.on_hover_text(c.display_title());
        if resp.clicked() {
            actions.push(Action::Open(c.id));
        }
        // Right-click or long-press (touch).
        resp.context_menu(|ui| {
            let lists = self.lists.cache.clone();
            card_menu(ui, c, &lists, actions);
        });
    }

    /// Full-page details of one comic: cover on the left, cards on the right. Editing happens in place.
    pub fn comic_page_ui(&mut self, ui: &mut egui::Ui, id: i64) {
        let ctx = ui.ctx().clone();
        let Some(c) = self.comics.iter().find(|c| c.id == id).cloned() else {
            self.view = View::Library;
            return;
        };
        let mut actions = Vec::new();
        egui::Panel::top("comic_top").frame(sortbar::toolbar_frame(ui)).show(ui, |ui| {
            let spec = sortbar::BarSpec { back: Some(crate::view_name(self.back_target())), ..Default::default() };
            let title = c.display_title();
            if sortbar::app_bar(ui, "comic_top", spec, |ui, part| if part == sortbar::Part::Title { sortbar::title(ui, &title) }).back {
                self.go_back();
                self.lib.edit = None;
                self.lib.confirm_remove = None;
            }
        });
        egui::CentralPanel::default().show(ui, |ui| {
            egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                ui.add_space(4.0);
                if ui.available_width() >= 720.0 {
                    ui.horizontal_top(|ui| {
                        ui.vertical(|ui| {
                            ui.set_width(260.0);
                            self.comic_cover_column(ui, &c, &mut actions);
                        });
                        ui.add_space(12.0);
                        ui.vertical(|ui| self.comic_cards(ui, &c, &mut actions));
                    });
                } else {
                    self.comic_cover_column(ui, &c, &mut actions);
                    ui.add_space(8.0);
                    self.comic_cards(ui, &c, &mut actions);
                }
            });
        });
        self.lib_apply(&ctx, actions);
    }

    fn comic_cover_column(&mut self, ui: &mut egui::Ui, c: &Comic, actions: &mut Vec<Action>) {
        let w = ui.available_width().min(260.0);
        let (rect, resp) = ui.allocate_exact_size(vec2(w, w * 1.5), Sense::click());
        let mut loads = 0;
        self.paint_comic_cover(ui, c.id, rect, &mut loads);
        if resp.on_hover_text("Read").clicked() {
            actions.push(Action::Open(c.id));
        }
        ui.add_space(6.0);
        if c.read {
            ui.strong("Read");
        } else if c.page_count > 0 {
            let frac = if c.last_page > 0 { (c.last_page + 1) as f32 / c.page_count as f32 } else { 0.0 };
            // A thin bar under the words: a tall touch-sized bar with the text inside drew its first few percent as a
            // round blob over "Page".
            ui.label(format!("Page {} of {}", c.last_page + 1, c.page_count));
            ui.add(egui::ProgressBar::new(frac).fill(theme::ACCENT).desired_width(w).desired_height(6.0));
        }
        if let Some(r) = crate::pulls::stars(ui, self.db.mark("comic", c.id).rating) {
            actions.push(Action::Rate(c.id, r));
        }
    }

    fn comic_cards(&mut self, ui: &mut egui::Ui, c: &Comic, actions: &mut Vec<Action>) {
        let gap = 10.0;
        self.comic_action_bar(ui, c, actions);
        ui.add_space(6.0);
        self.comic_chips(ui, c);
        ui.add_space(gap);
        if self.lib.confirm_remove == Some(c.id) {
            self.remove_card(ui, c);
            ui.add_space(gap);
        }

        let summary = match c.metron_issue_id {
            Some(issue) if c.summary.is_empty() => self.issue_description(ui.ctx(), issue),
            _ => c.summary.clone(),
        };
        if !summary.is_empty() {
            sortbar::titled_card(ui, "Summary", |ui| crate::widgets::description(ui, c.id, &summary));
            ui.add_space(gap);
        }

        if self.lib.edit.as_ref().is_some_and(|e| e.id == c.id) {
            self.edit_card(ui);
        } else {
            sortbar::titled_card(ui, "Details", |ui| {
                egui::Grid::new("meta").num_columns(2).spacing([16.0, 6.0]).show(ui, |ui| {
                    for (k, v) in [
                        ("Series", &c.series),
                        ("Number", &c.number),
                        ("Title", &c.title),
                        ("Publisher", &c.publisher),
                        ("Year", &c.year),
                        ("Writer", &c.writer),
                        ("Artist", &c.penciller),
                        ("Genres", &c.genres),
                        ("Format", &c.format),
                    ] {
                        if !v.is_empty() {
                            ui.weak(k);
                            ui.label(v.as_str());
                            ui.end_row();
                        }
                    }
                });
            });
        }
        if c.series_id.is_some() && self.lib.series_edit.as_ref().is_some_and(|e| Some(e.id) == c.series_id) {
            ui.add_space(gap);
            self.series_edit_card(ui);
        }
        if c.series_id.is_some() && self.pulls.linking.as_ref().is_some_and(|l| Some(l.0) == c.series_id) {
            ui.add_space(gap);
            self.link_card(ui);
        }
        if let Some(issue) = c.metron_issue_id {
            ui.add_space(gap);
            sortbar::titled_card(ui, "Creators", |ui| self.credits_ui(ui, issue));
        }
        ui.add_space(gap);
        sortbar::titled_card(ui, "Notes", |ui| self.note_editor(ui, "comic", c.id));
        ui.add_space(gap);
        sortbar::titled_card(ui, "File", |ui| {
            ui.add(egui::Label::new(egui::RichText::new(&c.path).small().weak()).wrap());
        });
        ui.add_space(gap);
    }

    /// The one action bar under the title: the next step for its file, Mark read, Add to list, then the rest
    /// behind "…".
    fn comic_action_bar(&mut self, ui: &mut egui::Ui, c: &Comic, actions: &mut Vec<Action>) {
        let lists = self.lists.cache.clone();
        let error = match self.dl_state(&crate::remote_key(c.id)) {
            Some(crate::DlState::Failed(e)) if c.streamed() => Some(e.clone()),
            _ => None,
        };
        let (label, fill, action) = if c.streamed() {
            if self.remote_busy.contains(&c.id) {
                ("Downloading…".to_string(), theme::RAISED, None)
            } else if error.is_some() {
                ("Retry".into(), theme::FAILED, Some(Action::Download(c.id)))
            } else {
                ("Download".into(), theme::ACCENT, Some(Action::Download(c.id)))
            }
        } else if !c.read && c.last_page > 0 && c.page_count > 0 {
            (format!("Continue · page {} of {}", c.last_page + 1, c.page_count), theme::ACCENT, Some(Action::Open(c.id)))
        } else {
            ("Read".into(), theme::ACCENT, Some(Action::Open(c.id)))
        };
        ui.horizontal_wrapped(|ui| {
            let primary = egui::Button::new(egui::RichText::new(label).color(theme::ink_on(fill))).fill(fill);
            if ui.add_enabled(action.is_some(), primary).clicked() {
                actions.extend(action);
            }
            if ui.button(if c.read { "Mark unread" } else { "Mark read" }).clicked() {
                actions.push(Action::SetRead(c.id, !c.read));
            }
            if let Some(pick) = add_to_list_menu(ui, &lists) {
                actions.push(Action::AddToList(pick, c.id));
            }
            ui.menu_button("…", |ui| {
                edit_items(ui, c, actions);
                ui.separator();
                remove_item(ui, c, actions);
            })
            .response
            .on_hover_text("More");
        });
        if let Some(e) = error {
            ui.colored_label(theme::FAILED, e);
        }
    }

    /// Where the file is, whether its series is pulled, and the lists holding it.
    fn comic_chips(&self, ui: &mut egui::Ui, c: &Comic) {
        let pulled = c.series_metron_id.is_some_and(|m| self.db.pulls().iter().any(|p| p.0 == m));
        let chip = |ui: &mut egui::Ui, text: &str, color: egui::Color32| {
            egui::Frame::NONE
                .stroke(egui::Stroke::new(1.0, color))
                .corner_radius(theme::RADIUS)
                .inner_margin(egui::Margin::symmetric(8, 2))
                .show(ui, |ui| ui.label(egui::RichText::new(text).size(theme::SMALL).color(color)));
        };
        ui.horizontal_wrapped(|ui| {
            if c.streamed() {
                chip(ui, "On network", theme::ON_NETWORK);
            } else {
                chip(ui, "On device", theme::ON_DEVICE);
            }
            if pulled {
                chip(ui, "Pulled", theme::PULLED);
            }
            for name in self.db.lists_of("comic", c.id) {
                chip(ui, &format!("In list: {name}"), theme::WEAK);
            }
        });
    }

    /// Metadata of the comic being edited, as fields in place of the Details card.
    fn edit_card(&mut self, ui: &mut egui::Ui) {
        let Some(edit) = &mut self.lib.edit else { return };
        let (mut save, mut cancel) = (false, false);
        let is_cbz = matches!(edit.format.as_str(), "cbz" | "zip") && !edit.streamed();
        sortbar::titled_card(ui, "Edit details", |ui| {
            let w = (ui.available_width() - 110.0).clamp(160.0, 520.0);
            egui::Grid::new("edit").num_columns(2).spacing([16.0, 8.0]).show(ui, |ui| {
                for (k, v) in [
                    ("Series", &mut edit.series),
                    ("Number", &mut edit.number),
                    ("Title", &mut edit.title),
                    ("Publisher", &mut edit.publisher),
                    ("Year", &mut edit.year),
                    ("Writer", &mut edit.writer),
                    ("Artist", &mut edit.penciller),
                    ("Genres", &mut edit.genres),
                ] {
                    ui.weak(k);
                    let r = ui.add(egui::TextEdit::singleline(v).desired_width(w));
                    crate::widgets::typed(&r, v);
                    ui.end_row();
                }
                ui.weak("Summary");
                let r = ui.add(egui::TextEdit::multiline(&mut edit.summary).desired_width(w).desired_rows(4));
                crate::widgets::typed_multiline(&r, &edit.summary);
                ui.end_row();
            });
            ui.weak("Typing the name of a series you already have moves this comic into it.");
            ui.add_enabled(is_cbz, egui::Checkbox::new(&mut self.lib.write_to_file, "Also write ComicInfo.xml into the CBZ file"));
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                save = ui.button("Save").clicked();
                cancel = ui.button("Cancel").clicked();
            });
        });
        if save {
            let c = edit.clone();
            match self.db.update_comic(&c) {
                Ok(()) => self.status = "Metadata saved.".into(),
                Err(e) => self.status = format!("Save failed: {e}"),
            }
            if self.lib.write_to_file && is_cbz
                && let Err(e) = crate::meta::write_to_zip(std::path::Path::new(&c.path), &c.to_info())
            {
                self.status = format!("Saved to library, but writing the file failed: {e}");
            }
            self.comics_dirty = true;
            self.lib.edit = None;
        } else if cancel {
            self.lib.edit = None;
        }
    }

    /// Open the series editor, prefilled with the series fields and its comics' most common writer/artist.
    fn start_series_edit(&mut self, id: i64) {
        let Some(meta) = self.db.series_meta(id) else { return };
        let members: Vec<&Comic> = self.comics.iter().filter(|c| c.series_id == Some(id)).collect();
        let common = |f: fn(&Comic) -> &str| {
            let mut counts: std::collections::HashMap<&str, usize> = Default::default();
            for c in &members {
                if !f(c).is_empty() {
                    *counts.entry(f(c)).or_default() += 1;
                }
            }
            counts.into_iter().max_by_key(|e| e.1).map(|e| e.0.to_string()).unwrap_or_default()
        };
        let (writer, artist) = (common(|c| &c.writer), common(|c| &c.penciller));
        self.lib.series_edit = Some(SeriesEdit { id, meta, writer, artist, only_empty: true });
    }

    /// Inline series editor (shown on the series group page and the comic page).
    fn series_edit_card(&mut self, ui: &mut egui::Ui) {
        let Some(edit) = &mut self.lib.series_edit else { return };
        let (mut save, mut cancel) = (false, false);
        sortbar::titled_card(ui, "Edit series", |ui| {
            let w = (ui.available_width() - 110.0).clamp(160.0, 520.0);
            egui::Grid::new("series_edit").num_columns(2).spacing([16.0, 8.0]).show(ui, |ui| {
                for (k, v) in [
                    ("Series", &mut edit.meta.title),
                    ("Publisher", &mut edit.meta.publisher),
                    ("Year", &mut edit.meta.year),
                    ("Genres", &mut edit.meta.genres),
                    ("Writer", &mut edit.writer),
                    ("Artist", &mut edit.artist),
                ] {
                    ui.weak(k);
                    let r = ui.add(egui::TextEdit::singleline(v).desired_width(w));
                    crate::widgets::typed(&r, v);
                    ui.end_row();
                }
                ui.weak("Description");
                let r = ui.add(egui::TextEdit::multiline(&mut edit.meta.description).desired_width(w).desired_rows(4));
                crate::widgets::typed_multiline(&r, &edit.meta.description);
                ui.end_row();
            });
            ui.checkbox(&mut edit.only_empty, "Writer/artist: only fill comics that don't have one yet");
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                save = ui.button("Save").clicked();
                cancel = ui.button("Cancel").clicked();
            });
        });
        if save {
            let SeriesEdit { id, meta, writer, artist, only_empty } = self.lib.series_edit.take().unwrap();
            let result = self.db.update_series(id, &meta).and_then(|_| self.db.fill_series_creators(id, &writer, &artist, only_empty));
            self.status = match result {
                Ok(()) => "Series saved.".into(),
                Err(e) => format!("Save failed: {e}"),
            };
            self.comics_dirty = true;
        } else if cancel {
            self.lib.series_edit = None;
        }
    }

    /// Inline remove confirmation at the top of the comic page.
    fn remove_card(&mut self, ui: &mut egui::Ui, c: &Comic) {
        let title = format!("Remove {}?", c.display_title());
        let answer = if c.streamed() {
            widgets::confirm(ui, &title, "The file stays on the network folder.", &["Remove from library"])
        } else {
            let detail = "Removing from the library keeps the file on disk. Deleting the file is permanent and cannot be undone.";
            widgets::confirm(ui, &title, detail, &["Remove from library", "Remove and delete file"])
        };
        let choice = match answer {
            widgets::Confirm::Pick(i) => Some(i == 1),
            widgets::Confirm::Cancel => {
                self.lib.confirm_remove = None;
                None
            }
            widgets::Confirm::Waiting => None,
        };
        if let Some(delete_file) = choice {
            let p = std::path::Path::new(&c.path);
            if delete_file {
                let res = if p.is_dir() { std::fs::remove_dir_all(p) } else { std::fs::remove_file(p) };
                if let Err(e) = res {
                    self.status = format!("Could not delete {}: {e}", c.path);
                }
            } else if p.starts_with(&self.lib_dir) {
                // Kept on disk: the background scan would add it straight back.
                self.db.ignore_path(&c.path);
            }
            let id = c.id;
            self.db.remove_comic(id);
            let _ = std::fs::remove_file(app_dir().join("covers").join(format!("{id}.jpg")));
            self.covers.remove(&id);
            self.lib.confirm_remove = None;
            self.view = View::Library;
            self.comics_dirty = true;
        }
    }
}

/// "n issues · k unread", or "n issues · all read".
fn series_subtitle(n: usize, unread: usize) -> String {
    let issues = if n == 1 { "1 issue".to_string() } else { format!("{n} issues") };
    if unread == 0 { format!("{issues} · all read") } else { format!("{issues} · {unread} unread") }
}

fn button(ui: &mut egui::Ui, label: &str, a: Action, actions: &mut Vec<Action>) {
    if ui.button(label).clicked() {
        actions.push(a);
        ui.close();
    }
}

/// Details page overflow: the edit entries, then the file entries, in the order every comic menu uses.
fn edit_items(ui: &mut egui::Ui, c: &Comic, actions: &mut Vec<Action>) {
    button(ui, "Edit details", Action::Edit(c.id), actions);
    if let Some(local) = c.series_id {
        button(ui, "Edit series", Action::EditSeries(local), actions);
        if c.series_metron_id.is_none() {
            button(ui, "Link to series…", Action::Link(local, c.series.clone()), actions);
        }
    }
    file_items(ui, c, actions);
}

fn file_items(ui: &mut egui::Ui, c: &Comic, actions: &mut Vec<Action>) {
    if !crate::MOBILE && !c.streamed() {
        button(ui, "Show in folder", Action::ShowInFolder(c.id), actions);
    }
    // A network comic's local copy: the comic stays, read from the server again.
    if !c.streamed() && !c.remote.is_empty() {
        button(ui, "Remove download", Action::RemoveDownload(c.id), actions);
    }
}

fn remove_item(ui: &mut egui::Ui, c: &Comic, actions: &mut Vec<Action>) {
    if ui.button(egui::RichText::new("Remove…").color(theme::FAILED)).clicked() {
        actions.push(Action::Remove(c.id));
        ui.close();
    }
}

/// A library card's context menu: secondary actions only (a click reads), in the details page's order.
fn card_menu(ui: &mut egui::Ui, c: &Comic, lists: &[(i64, String, i64)], actions: &mut Vec<Action>) {
    button(ui, "Details", Action::Select(c.id), actions);
    button(ui, if c.read { "Mark unread" } else { "Mark read" }, Action::SetRead(c.id, !c.read), actions);
    if let Some(pick) = add_to_list_menu(ui, lists) {
        actions.push(Action::AddToList(pick, c.id));
    }
    button(ui, "Edit details", Action::Edit(c.id), actions);
    // Linked: its tracker page (every issue of that run); else the library's own series page.
    match (c.series_metron_id, c.series_id) {
        (Some(m), _) => button(ui, "Series", Action::SeriesInfo(m), actions),
        (None, Some(local)) => button(ui, "Series", Action::OpenSeries(local), actions),
        _ => {}
    }
    file_items(ui, c, actions);
    ui.separator();
    remove_item(ui, c, actions);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn comic(series: &str, writer: &str, year: &str) -> Comic {
        Comic { series: series.into(), writer: writer.into(), year: year.into(), ..Default::default() }
    }

    #[test]
    fn next_up_picks_issue_after_last_read() {
        let c = |id, series, number: &str, read, read_at| Comic {
            id,
            series_id: Some(series),
            number: number.into(),
            read,
            read_at,
            ..Default::default()
        };
        let comics = vec![
            c(1, 1, "1", true, Some(10)),
            c(2, 1, "10", false, None),
            c(3, 1, "2", true, Some(20)),
            c(4, 1, "3", false, None),
            c(5, 2, "1", false, None), // never started: no next up
            c(6, 3, "1", true, Some(30)),
            c(7, 3, "2", false, None),
        ];
        let ids: Vec<i64> = next_up(&comics).into_iter().map(|i| comics[i].id).collect();
        assert_eq!(ids, [7, 4], "series 3 read most recently; series 1 continues at #3, not #10");
    }

    #[test]
    fn adjacent_issues_skip_gaps_and_stop_at_the_ends() {
        let c = |id, series: Option<i64>, number: &str| Comic { id, series_id: series, number: number.into(), ..Default::default() };
        let comics = vec![c(1, Some(1), "10"), c(2, Some(1), "2"), c(3, Some(1), "1"), c(4, Some(1), "4"), c(5, Some(2), "3"), c(6, Some(1), "002"), c(7, None, "3"), c(8, Some(1), "")];
        let ids = |id| {
            let (p, n) = adjacent_issues(&comics, id);
            (p.map(|i| comics[i].id), n.map(|i| comics[i].id))
        };
        assert_eq!(ids(2), (Some(3), Some(4)), "#2: #1 before, #4 after (no #3 in this series), its duplicate skipped");
        assert_eq!(ids(4), (Some(2), Some(1)), "#4 then #10, not #3 of another series");
        assert_eq!(ids(3), (None, Some(2)), "first issue");
        assert_eq!(ids(1), (Some(4), None), "last issue");
        assert_eq!(ids(7), (None, None), "no series");
        assert_eq!(ids(8), (None, None), "no number");
    }

    #[test]
    fn comic_sorting() {
        let c = |id, series: &str, number: &str, added| Comic { id, series: series.into(), number: number.into(), added, ..Default::default() };
        let comics = vec![c(1, "Saga", "10", 5), c(2, "Saga", "2", 9), c(3, "Aliens", "1", 1)];
        let order = |s, d| {
            let mut idx = vec![0, 1, 2];
            sort_comics(&comics, &mut idx, s, d);
            idx.iter().map(|&i| comics[i].id).collect::<Vec<_>>()
        };
        assert_eq!(order(ComicSort::Series, false), [3, 2, 1]);
        assert_eq!(order(ComicSort::Added, true), [2, 1, 3]);
    }

    #[test]
    fn groups_split_multi_value_fields_and_put_unknown_last() {
        let comics = vec![comic("Saga", "Brian K. Vaughan", "2012"), comic("Paper Girls", "Brian K. Vaughan, Cliff Chiang", "2015"), comic("", "", "")];
        let all: Vec<usize> = (0..comics.len()).collect();
        let writers = build_groups(&comics, &all, GroupBy::Writers);
        let names: Vec<&str> = writers.iter().map(|g| g.0.as_str()).collect();
        assert_eq!(names, ["Brian K. Vaughan", "Cliff Chiang", "Unknown"]);
        assert_eq!(writers[0].1, [0, 1]);
        let years: Vec<String> = build_groups(&comics, &all, GroupBy::Years).into_iter().map(|g| g.0).collect();
        assert_eq!(years, ["2015", "2012", "Unknown"]);
    }
}

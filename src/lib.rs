mod anilist;
#[cfg(target_os = "android")]
mod android;
mod browse;
mod db;
mod downloads;
mod formats;
mod import;
mod library;
mod lists;
mod meta;
mod metron;
mod pulls;
mod reader;
mod remote;
mod sortbar;
mod sources;
mod status;
mod storage;
mod theme;
mod update;
mod widgets;

use db::{Comic, Db, SeriesMeta};
use egui::{ColorImage, TextureHandle};
use import::ImportItem;
use reader::{Reader, ReaderEvent, ReaderSettings};
use sources::{Issue, ListPage, SeriesInfo};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver, Sender};

/// "Panel Peeper 0.7.7": the rail, the phone More sheet and Settings > About.
const VERSION_LINE: &str = concat!("Panel Peeper ", env!("CARGO_PKG_VERSION"));

/// True on Android and iOS: no file dialogs, no "show in folder", no command-line file.
pub const MOBILE: bool = cfg!(any(target_os = "android", target_os = "ios"));

/// Phone layout (narrower than 600 points, a phone on its side: under 480 tall, or any portrait window such as an
/// upright tablet): bottom tab bar, one-column layouts, filters behind a button. Landscape tablets and desktop
/// windows get the side rail and wider layouts.
pub fn compact(ctx: &egui::Context) -> bool {
    let r = ctx.content_rect();
    r.width() < 600.0 || r.height() < 480.0 || r.height() > r.width()
}

/// Inside a scroll area, at the end of its contents: the soft keyboard shrinks the page from below, so a text field low
/// on it ends up under the keyboard. Scroll the focused field back into view.
pub fn keep_focus_visible(ui: &egui::Ui) {
    let ctx = ui.ctx();
    let keyboard_up = ui.data(|d| d.get_temp::<bool>(egui::Id::NULL.with("keyboard_up")).unwrap_or(false));
    if keyboard_up
        && let Some(field) = ctx.memory(|m| m.focused()).and_then(|id| ctx.read_response(id))
        && !ui.clip_rect().contains_rect(field.rect)
    {
        ui.scroll_to_rect_animation(field.rect, Some(egui::Align::Center), egui::style::ScrollAnimation::none());
    }
}

/// A new status shows over the bottom of the page for a few seconds, so actions like "Pull" visibly answer.
/// Lasting state (downloads, copies) lives in Activity.
fn status_toast(ctx: &egui::Context, status: &str) {
    let id = egui::Id::NULL.with("status_toast");
    let now = ctx.input(|i| i.time);
    let (shown, since) = ctx.data(|d| d.get_temp::<(String, f64)>(id)).unwrap_or_default();
    let since = if shown == status { since } else { now };
    ctx.data_mut(|d| d.insert_temp(id, (status.to_string(), since)));
    if status.is_empty() || now - since > 5.0 {
        return;
    }
    ctx.request_repaint_after(std::time::Duration::from_secs_f64(5.0 - (now - since)));
    // Clear of the phone tab bar.
    let lift = if compact(ctx) { 88.0 } else { 24.0 };
    egui::Area::new(id).anchor(egui::Align2::CENTER_BOTTOM, egui::vec2(0.0, -lift)).order(egui::Order::Tooltip).interactable(false).show(ctx, |ui| {
        egui::Frame::popup(ui.style()).show(ui, |ui| {
            ui.set_max_width((ctx.content_rect().width() - 32.0).min(480.0));
            ui.add(egui::Label::new(status).wrap());
        });
    });
}

/// Runs the app. `open` is a comic file to add to the library and open (desktop "Open with").
pub fn run(mut options: eframe::NativeOptions, open: Option<PathBuf>) -> eframe::Result {
    if MOBILE {
        options.persistence_path = Some(app_dir().join("app.ron"));
    }
    eframe::run_native(
        "Panel Peeper",
        options,
        Box::new(move |cc| Ok(Box::new(App::new(&cc.egui_ctx, open)))),
    )
}

#[cfg(target_os = "android")]
#[unsafe(no_mangle)]
fn android_main(app: winit::platform::android::activity::AndroidApp) {
    android::init_logging();
    android::init(&app);
    let options = eframe::NativeOptions {
        android_app: Some(app),
        ..Default::default()
    };
    if let Err(e) = run(options, None) {
        eprintln!("Panel Peeper: {e}");
    }
}

/// Per-user data folder: %APPDATA%\PanelPeeper on Windows, $XDG_DATA_HOME (or ~/.local/share)/PanelPeeper on Linux,
/// Library/Application Support/PanelPeeper in the iOS app container, and the app's internal storage on Android.
pub fn app_dir() -> PathBuf {
    let env = |k: &str| std::env::var_os(k).filter(|v| !v.is_empty()).map(PathBuf::from);
    let base = if cfg!(windows) {
        env("APPDATA")
    } else if cfg!(target_os = "ios") {
        env("HOME").map(|h| h.join("Library/Application Support"))
    } else if cfg!(target_os = "android") {
        android_data_dir()
    } else {
        env("XDG_DATA_HOME").or_else(|| env("HOME").map(|h| h.join(".local/share")))
    };
    let base = base.unwrap_or_else(|| PathBuf::from("."));
    let dir = base.join("PanelPeeper");
    // The app was called ComicReader before 0.7: carry its library over on first start.
    let old = base.join("ComicReader");
    if !dir.exists() && old.is_dir() {
        let _ = std::fs::rename(&old, &dir);
    }
    let _ = std::fs::create_dir_all(dir.join("covers"));
    let _ = std::fs::create_dir_all(dir.join("webcache"));
    dir
}

#[cfg(target_os = "android")]
fn android_data_dir() -> Option<PathBuf> {
    android::data_dir()
}

#[cfg(not(target_os = "android"))]
fn android_data_dir() -> Option<PathBuf> {
    None
}

/// Android: the database copy kept in the library folder, which outlives the app (see `App::restore_backup`).
#[cfg(target_os = "android")]
fn backup_path() -> PathBuf {
    default_library_dir().join(".panelpeeper/library.db")
}

/// iOS: the app's Documents folder, which the Files app shows under "On My iPhone > Panel Peeper".
/// Android: shared storage, so files copied there from a PC or file manager can be imported with "Rescan".
fn default_library_dir() -> PathBuf {
    if cfg!(target_os = "android") {
        return PathBuf::from("/storage/emulated/0/Comics");
    }
    let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" });
    let home = home.map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."));
    if cfg!(target_os = "ios") { home.join("Documents") } else { home.join("Comics") }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
enum View {
    Library,
    Browse,
    Series,
    Pulls,
    MetronSeries(i64),
    /// Full-page details of one library comic.
    Comic(i64),
    /// One library series (local series id): its comics, Pull, Edit, Link.
    LibrarySeries(i64),
    Reader,
    Settings,
    Storage,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum TouchMode {
    Auto,
    On,
    Off,
}

/// What a finished download contributes beyond the file itself.
pub struct DownloadContext {
    series: SeriesInfo,
    issue: Issue,
    /// (Metron series id, Metron issue id) when started from a tracker page.
    metron: Option<(i64, i64)>,
}

enum Msg {
    Imported(Result<ImportItem, String>, Option<Box<DownloadContext>>),
    ImportBatchDone,
    Listing(u64, Result<ListPage, String>),
    Series(u64, Result<SeriesInfo, String>),
    Thumb(String, Option<ColorImage>),
    DlProgress(String, usize, usize),
    DlFailed(String, String),
    /// A download finished and was added to the library by the downloader thread: (key, issue title).
    Downloaded(String, String),
    MWeek(metron::Date, Result<Vec<metron::MIssue>, String>),
    MSeries(i64, Result<(metron::MSeries, Vec<metron::MIssue>), String>),
    MSearch(u64, Result<Vec<(metron::MSeries, String)>, String>),
    /// Discover's search on the tracker: (request, series with cover URLs).
    TrackerSearch(u64, Result<Vec<(metron::MSeries, String)>, String>),
    MIssueDetail(i64, Result<metron::IssueDetail, String>),
    /// Tracker series found for a Browse series being pulled: (Browse URL, match).
    /// A Browse series looked up on Metron/AniList: (source URL, its post title, what to do with it, match).
    PullFound(String, String, pulls::Then, Result<pulls::SeriesMatch, String>),
    /// AniList series with its volumes and download sources.
    Manga(i64, Result<anilist::Manga, String>),
    /// GetComics lookup for a Metron issue: (issue, automatic?, post found).
    Found(Box<metron::MIssue>, bool, Result<Option<SeriesInfo>, String>),
    /// A tracker series' pack posts on GetComics.
    Packs(i64, Result<Vec<SeriesInfo>, String>),
    /// Books found on a network folder (URLs).
    RemoteListed(Result<Vec<String>, String>),
    /// Books found in the library folder by a background scan.
    LocalListed(Vec<PathBuf>),
    /// The post behind a Browse card's "Download": (card URL, post).
    BrowseDownload(String, Result<SeriesInfo, String>),
    /// A network comic being copied: (comic id, bytes done, total).
    RemoteProgress(i64, u64, u64),
    /// A network comic copied and scanned: (comic id, downloaded for offline? else cached for reading, scan).
    RemoteDone(i64, bool, Result<ImportItem, String>),
    /// The release check: the latest version and, if newer, its APK URL; whether the user asked for it.
    UpdateChecked(Result<(String, Option<String>), String>, bool),
    /// The update download downloading: (bytes done, total).
    UpdateProgress(u64, u64),
    /// The update download downloaded, ready to install.
    UpdateReady(Result<PathBuf, String>),
    /// The Storage page measured the files: (bytes per comic id, bytes of caches).
    StorageMeasured(HashMap<i64, u64>, u64),
}

#[derive(Clone, Debug, PartialEq)]
enum DlState {
    Queued,
    Running(usize, usize),
    Failed(String),
    Cancelled,
    Done,
}

impl DlState {
    fn active(&self) -> bool {
        matches!(self, DlState::Queued | DlState::Running(..))
    }

    /// How far along an active download is, 0 to 1.
    fn fraction(&self) -> Option<f32> {
        match self {
            DlState::Queued => Some(0.0),
            DlState::Running(d, t) => Some(if *t > 0 { *d as f32 / *t as f32 } else { 0.0 }),
            _ => None,
        }
    }
}

/// A download or import error in words people use. Unrecognised errors pass through unchanged.
fn friendly_error(e: &str, lib_dir: &std::path::Path) -> String {
    let l = e.to_lowercase();
    if l.contains("os error 13") || l.contains("permission denied") || l.contains("access is denied") {
        let fix = if MOBILE { " Allow \"All files access\" for Panel Peeper in Android Settings, then retry." } else { " Pick another download folder in Settings, or check that folder's permissions." };
        format!("Couldn't save the file: Panel Peeper isn't allowed to write to {}.{fix}", lib_dir.display())
    } else if l.contains("os error 28") || l.contains("no space") || l.contains("not enough space") {
        "Couldn't save the file: the device is out of storage space. Free some up and retry.".into()
    } else if l.contains("dns") || l.contains("failed to lookup") || l.contains("connection refused") || l.contains("error sending request") || l.contains("network is unreachable") {
        "Couldn't reach the download site. Check your internet connection and retry.".into()
    } else if l.contains("timed out") || l.contains("timeout") {
        "The download site took too long to answer. Retry in a moment.".into()
    } else if l.contains("404") {
        "The file isn't on the download site anymore (404).".into()
    } else {
        e.to_string()
    }
}

/// One row of the download manager.
#[derive(Clone)]
struct DlEntry {
    key: String,
    series: SeriesInfo,
    issue: Issue,
    metron: Option<(i64, i64)>,
    state: DlState,
}

struct DownloadJob {
    source: &'static dyn sources::Source,
    series: SeriesInfo,
    issue: Issue,
    metron: Option<(i64, i64)>,
    lib_dir: PathBuf,
}

pub struct App {
    db: Db,
    comics: Vec<Comic>,
    comics_dirty: bool,
    view: View,
    /// Views left, most recent last, for the Back key (Android Back, mouse back button).
    history: Vec<View>,
    last_view: View,
    /// A background library-folder scan is running.
    scanning: bool,
    /// Last view + open comic written to settings, restored on the next launch.
    saved_state: String,
    reader: Option<Reader>,
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
    dl_tx: Sender<DownloadJob>,
    thumb_tx: Sender<String>,
    status: String,
    importing: bool,

    // settings
    lib_dir: PathBuf,
    touch_mode: TouchMode,
    touch_seen: bool,
    touch_applied: Option<bool>,
    reader_settings: ReaderSettings,
    fullscreen: bool,
    /// Nav rail shows icons only (toggled by clicking the app icon).
    nav_collapsed: bool,
    /// Android: a download needs "All files access"; ask for it.
    need_storage: bool,
    /// A newer release (version, download URL), and whether it is downloading.
    update: Option<(String, String)>,
    updating: bool,
    /// Reads the releases of the private GitHub repository.
    github_token: String,
    /// What the last "Check for updates" found, shown under the button.
    update_note: String,
    /// Android: when to next look for "All files access" to restore a backup (see `App::restore_backup`), and the
    /// database's change count at the last backup.
    #[cfg_attr(not(target_os = "android"), allow(dead_code))]
    backup_next: f64,
    #[cfg_attr(not(target_os = "android"), allow(dead_code))]
    backed_up: i64,
    app_icon: Option<TextureHandle>,

    // library view
    covers: HashMap<i64, Option<TextureHandle>>,
    lib: library::LibraryState,

    // browse / series views
    browse: browse::BrowseState,
    thumbs: HashMap<String, Option<TextureHandle>>,
    downloads: Vec<DlEntry>,
    /// Keys the downloader thread should skip or abort.
    cancelled: Arc<Mutex<HashSet<String>>>,

    // tracker (Metron)
    metron_token: String,
    auto_download: bool,
    /// Auto-download also tries issues on the want list.
    auto_wanted: bool,
    /// `ctx.input().time` of the next automatic pull check.
    auto_next: f64,
    matcher: status::Matcher,
    pulls: pulls::PullsState,
    lists: lists::ListsState,
    storage: storage::StorageState,
    /// Activity lists oldest first.
    dl_oldest_first: bool,

    // network folders
    remote_folders: Vec<remote::Folder>,
    /// Settings form for a new network folder: address, user name, password.
    remote_form: [String; 3],
    /// Folder whose Remove was clicked once (asks again).
    remote_confirm: Option<i64>,
    /// Comics being copied from a network folder.
    remote_busy: HashSet<i64>,
}

impl App {
    fn new(ctx: &egui::Context, open: Option<PathBuf>) -> App {
        let db_path = app_dir().join("library.db");
        let fresh = !db_path.exists();
        let db = Db::open(&db_path).unwrap_or_else(|e| panic!("cannot open {}: {e}", db_path.display()));
        if fresh && cfg!(target_os = "android") {
            // A new install: look for a backup of the library before making any (see `App::backup`).
            db.set_setting("backup", "restore");
        }
        let (tx, rx) = channel();
        let lib_dir = db.setting("library_dir").map(PathBuf::from).unwrap_or_else(default_library_dir);
        let touch_mode = match db.setting("touch_mode").as_deref() {
            Some("On") => TouchMode::On,
            Some("Off") => TouchMode::Off,
            _ => TouchMode::Auto,
        };
        let reader_settings = ReaderSettings::decode(&db.setting("reader").unwrap_or_default());
        let cancelled = Arc::new(Mutex::new(HashSet::new()));
        let dl_tx = spawn_downloader(tx.clone(), ctx.clone(), cancelled.clone());
        let thumb_tx = browse::spawn_thumb_loader(tx.clone(), ctx.clone());
        let mut app = App {
            db,
            comics: Vec::new(),
            comics_dirty: true,
            view: View::Library,
            history: Vec::new(),
            last_view: View::Library,
            scanning: false,
            saved_state: String::new(),
            reader: None,
            tx,
            rx,
            dl_tx,
            thumb_tx,
            status: String::new(),
            importing: false,
            lib_dir,
            touch_mode,
            touch_seen: false,
            touch_applied: None,
            reader_settings,
            fullscreen: false,
            nav_collapsed: false,
            need_storage: false,
            update: None,
            updating: false,
            github_token: String::new(),
            update_note: String::new(),
            backup_next: 0.0,
            backed_up: -1,
            app_icon: None,
            covers: HashMap::new(),
            lib: Default::default(),
            browse: Default::default(),
            thumbs: HashMap::new(),
            downloads: Vec::new(),
            cancelled,
            metron_token: String::new(),
            auto_download: true,
            auto_wanted: true,
            auto_next: 5.0, // first check shortly after start-up
            matcher: Default::default(),
            pulls: Default::default(),
            lists: Default::default(),
            storage: Default::default(),
            dl_oldest_first: false,
            remote_folders: Vec::new(),
            remote_form: Default::default(),
            remote_confirm: None,
            remote_busy: HashSet::new(),
        };
        app.load_remote_folders();
        std::thread::spawn(|| remote::trim_cache(2 << 30));
        app.metron_token = app.db.setting("metron_token").unwrap_or_default();
        sources::metron_src::set_token(&app.metron_token);
        // Browse opens on the source picked last time.
        if let Some(id) = app.db.setting("browse_source")
            && let Some(i) = sources::all().iter().position(|s| s.id() == id)
        {
            app.browse.source = i;
        }
        app.browse.by_series = app.db.setting("browse_by_series").as_deref() == Some("true");
        // Without a Metron account only manga search works: start there.
        app.pulls.manga = app.metron_token.trim().is_empty();
        app.auto_download = app.db.setting("auto_download").as_deref() != Some("false");
        app.auto_wanted = app.db.setting("auto_wanted").as_deref() != Some("false");
        app.nav_collapsed = app.db.setting("nav_collapsed").as_deref() == Some("true");
        app.refresh_lists();
        app.db.repair_escaped_titles();
        app.reload();
        app.load_downloads();
        if let Some(path) = open.and_then(|p| std::path::absolute(&p).ok()) {
            app.open_path(ctx, &path);
        } else {
            app.restore_state(ctx);
        }
        app.background_scan(ctx);
        // A finished update's download.
        let _ = std::fs::remove_file(app_dir().join(update::ASSET));
        app.github_token = app.db.setting("github_token").unwrap_or_default();
        if !cfg!(target_os = "ios") {
            app.check_update(ctx, false);
        }
        app
    }

    /// Looks for a newer release in the background; `manual` also reports "up to date" and errors.
    fn check_update(&self, ctx: &egui::Context, manual: bool) {
        let (tx, ctx, token) = (self.tx.clone(), ctx.clone(), self.github_token.clone());
        std::thread::spawn(move || {
            let _ = tx.send(Msg::UpdateChecked(update::check(&token), manual));
            ctx.request_repaint();
        });
    }

    /// "view|comic id" of what's on screen; the comic is kept open behind other views ("Resume reading").
    fn state_key(&self) -> String {
        let view = match self.view {
            View::MetronSeries(id) => format!("MetronSeries:{id}"),
            View::Comic(id) => format!("Comic:{id}"),
            View::LibrarySeries(id) => format!("LibrarySeries:{id}"),
            View::Library if self.lib.tab == library::LibTab::Lists => "Lists".into(),
            View::Series => "Browse".into(), // the browsed series page isn't kept
            v => format!("{v:?}"),
        };
        format!("{view}|{}", self.reader.as_ref().map(|r| r.comic_id.to_string()).unwrap_or_default())
    }

    fn restore_state(&mut self, ctx: &egui::Context) {
        let saved = self.db.setting("last_state").unwrap_or_default();
        let (view, comic) = saved.split_once('|').unwrap_or((&saved, ""));
        if let Ok(id) = comic.parse() {
            self.open_comic(ctx, id);
        }
        self.view = parse_view(view, self.reader.is_some());
        if view == "Lists" {
            self.lib.tab = library::LibTab::Lists;
        }
        self.saved_state = self.state_key();
    }

    /// Where Back goes from this view (see [`App::go_back`]).
    fn back_target(&self) -> View {
        self.history.iter().rev().copied().find(|v| *v != self.view && *v != View::Reader).unwrap_or(View::Library)
    }

    fn open_path(&mut self, ctx: &egui::Context, path: &std::path::Path) {
        let key = path.to_string_lossy().into_owned();
        if !self.db.has_path(&key) {
            match import::scan(path) {
                Ok(item) => self.add_imported(item, None),
                Err(e) => {
                    self.status = e;
                    return;
                }
            }
            self.reload();
        }
        if let Some(id) = self.comics.iter().find(|c| c.path == key).map(|c| c.id) {
            self.open_comic(ctx, id);
        }
    }

    fn reload(&mut self) {
        match self.db.comics() {
            Ok(c) => self.comics = c,
            Err(e) => self.status = format!("Database error: {e}"),
        }
        self.matcher = status::Matcher::build(&self.comics, &self.db.marked_issues());
        self.comics_dirty = false;
        self.storage.stale = true;
    }

    /// Android: keeps a copy of the database in the library folder, which outlives the app, and restores it into a new
    /// install, so reinstalling keeps the library, read progress and where you were. A new install restores once "All
    /// files access" is on (checked every second until then).
    #[cfg(target_os = "android")]
    fn restore_backup(&mut self, ctx: &egui::Context) {
        if self.db.setting("backup").as_deref() != Some("restore") {
            return;
        }
        let now = ctx.input(|i| i.time);
        if now < self.backup_next {
            ctx.request_repaint_after(std::time::Duration::from_secs(1));
            return;
        }
        self.backup_next = now + 1.0;
        ctx.request_repaint_after(std::time::Duration::from_secs(1));
        if !android::has_storage_access() {
            return;
        }
        self.db.set_setting("backup", "on");
        let path = backup_path();
        if !path.exists() {
            return;
        }
        match self.db.restore_from(&path) {
            Ok(()) => {
                self.db.set_setting("backup", "on");
                *self = App::new(ctx, None);
                self.status = "Restored your library from its backup".into();
            }
            Err(e) => self.status = format!("Couldn't restore your library backup: {e}"),
        }
    }

    /// Right-to-left as last set for the comic's series, else for manga, else the default.
    fn series_rtl(&self, c: &Comic) -> bool {
        c.series_id.and_then(|sid| self.db.setting(&format!("rtl:{sid}"))).map_or(is_manga(c) || self.reader_settings.rtl, |v| v == "true")
    }

    fn open_comic(&mut self, ctx: &egui::Context, id: i64) {
        let Some(c) = self.comics.iter().find(|c| c.id == id).cloned() else { return };
        if c.streamed() {
            // Opening waits for the book: copy one that can't be streamed into the cache first, with progress.
            if !remote::streamable(&c.remote) && !remote::cache_path(&c.remote).exists() {
                self.remote_fetch(ctx, id, false);
                return;
            }
        } else if !std::path::Path::new(&c.path).exists() {
            self.status = format!("File not found: {}", c.path);
            return;
        }
        let start = if c.read && c.last_page + 1 >= c.page_count { 0 } else { c.last_page };
        let mut settings = self.reader_settings;
        settings.rtl = self.series_rtl(&c);
        match Reader::open(ctx, c.id, c.display_title(), PathBuf::from(&c.path), start, settings) {
            Ok(r) => {
                if r.page_count() != c.page_count {
                    self.db.set_page_count(c.id, r.page_count());
                    self.comics_dirty = true;
                }
                self.reader = Some(r);
                self.view = View::Reader;
                if self.db.setting("reader_hint_shown").is_none() {
                    self.db.set_setting("reader_hint_shown", "true");
                    if let Some(r) = &mut self.reader {
                        r.hint = true;
                    }
                }
            }
            Err(e) => self.status = format!("Cannot open {}: {e}", c.display_title()),
        }
    }

    /// Import (files, folder, Rescan): paths picked or scanned explicitly, so ones removed before come back.
    fn import_paths(&mut self, paths: Vec<PathBuf>, ctx: &egui::Context) {
        for p in &paths {
            self.db.unignore(&p.to_string_lossy());
        }
        let paths: Vec<PathBuf> = paths.into_iter().filter(|p| !self.db.has_path(&p.to_string_lossy())).collect();
        if paths.is_empty() {
            self.status = "Nothing new to import.".into();
            return;
        }
        self.status = format!("Importing {} item(s)…", paths.len());
        self.importing = true;
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            for p in paths {
                let _ = tx.send(Msg::Imported(import::scan(&p), None));
                ctx.request_repaint();
            }
            let _ = tx.send(Msg::ImportBatchDone);
            ctx.request_repaint();
        });
    }

    fn add_imported(&mut self, item: ImportItem, dl: Option<Box<DownloadContext>>) {
        match record_import(&self.db, &item, dl.as_deref()) {
            Ok(()) => self.comics_dirty = true,
            Err(e) => self.status = e,
        }
    }

    fn handle_messages(&mut self, ctx: &egui::Context) {
        while let Ok(msg) = self.rx.try_recv() {
            match msg {
                Msg::Imported(Ok(item), dl) => {
                    if let Some(d) = &dl {
                        self.set_dl(&dl_key(&d.series, &d.issue), DlState::Done);
                        self.status = format!("Downloaded {}", d.issue.title);
                    }
                    self.add_imported(item, dl);
                }
                Msg::Imported(Err(e), dl) => {
                    let e = friendly_error(&e, &self.lib_dir);
                    if let Some(d) = dl {
                        self.set_dl(&dl_key(&d.series, &d.issue), DlState::Failed(e.clone()));
                    }
                    self.status = e;
                }
                Msg::ImportBatchDone => {
                    self.importing = false;
                    if self.status.starts_with("Importing") {
                        self.status = "Import finished.".into();
                    }
                }
                Msg::Listing(req, res) => self.browse.on_listing(req, res),
                Msg::Series(req, res) => self.browse.on_series(req, res),
                Msg::TrackerSearch(req, res) => self.browse.on_tracker(req, res),
                Msg::Thumb(url, img) => {
                    let tex = img.map(|img| ctx.load_texture(&url, img, egui::TextureOptions::LINEAR));
                    self.thumbs.insert(url, tex);
                }
                Msg::DlProgress(key, done, total) => {
                    // A progress tick can arrive after the user cancelled; keep it cancelled.
                    if self.dl_state(&key) != Some(&DlState::Cancelled) {
                        self.set_dl(&key, DlState::Running(done, total));
                    }
                }
                Msg::Downloaded(key, title) => {
                    self.set_dl(&key, DlState::Done);
                    self.status = format!("Downloaded {title}");
                    self.comics_dirty = true;
                }
                Msg::DlFailed(key, e) => {
                    if e == sources::download::CANCELLED {
                        self.set_dl(&key, DlState::Cancelled);
                    } else {
                        let e = friendly_error(&e, &self.lib_dir);
                        self.status = format!("Download failed: {e}");
                        self.set_dl(&key, DlState::Failed(e));
                    }
                }
                Msg::RemoteListed(Ok(urls)) => self.import_paths(urls.into_iter().map(PathBuf::from).collect(), ctx),
                Msg::RemoteListed(Err(e)) => self.status = e,
                Msg::UpdateChecked(Ok((v, Some(url))), _) => {
                    self.status = format!("Panel Peeper {v} is available: update in Settings");
                    self.update_note = format!("Version {v} is available.");
                    self.update = Some((v, url));
                }
                Msg::UpdateChecked(Ok((v, None)), manual) => {
                    self.update_note = format!("Up to date: {v} is the latest release.");
                    if manual {
                        self.status = self.update_note.clone();
                    }
                }
                Msg::UpdateChecked(Err(e), manual) => {
                    #[cfg(target_os = "android")]
                    log::warn!("update check: {e}");
                    self.update_note = format!("Couldn't check for updates: {e}");
                    if manual {
                        self.status = self.update_note.clone();
                    }
                }
                Msg::UpdateProgress(done, total) => {
                    self.status = (done * 100).checked_div(total).map_or("Downloading update…".into(), |p| format!("Downloading update: {p}%"));
                }
                Msg::UpdateReady(r) => {
                    self.updating = false;
                    match r.and_then(|p| update::install(&p)) {
                        // Android shows its own install screen; the desktop installers replace the app and restart it.
                        Ok(true) if cfg!(target_os = "android") => self.status = String::new(),
                        Ok(true) => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
                        Ok(false) => self.status = "Allow Panel Peeper to install apps, then tap Update again".into(),
                        Err(e) => self.status = format!("Update failed: {e}"),
                    }
                }
                Msg::BrowseDownload(url, res) => self.browse_download(url, res),
                Msg::LocalListed(paths) => {
                    self.scanning = false;
                    let new = unseen_books(&self.db, paths);
                    if !new.is_empty() {
                        self.import_paths(new, ctx);
                    }
                }
                Msg::RemoteProgress(id, done, total) => {
                    let key = remote_key(id);
                    if self.dl_state(&key) != Some(&DlState::Cancelled) {
                        self.set_dl(&key, DlState::Running(done as usize, total as usize));
                    }
                }
                Msg::StorageMeasured(sizes, cache) => self.on_storage_measured(sizes, cache),
                Msg::RemoteDone(id, download, res) => self.on_remote_done(ctx, id, download, res),
                m @ (Msg::MWeek(..) | Msg::MSeries(..) | Msg::MSearch(..) | Msg::MIssueDetail(..) | Msg::Found(..) | Msg::Packs(..) | Msg::Manga(..) | Msg::PullFound(..)) => {
                    self.on_metron_msg(ctx, m)
                }
            }
        }
        if self.comics_dirty {
            self.reload();
        }
    }

    fn load_remote_folders(&mut self) {
        self.remote_folders = self.db.remote_folders();
        remote::set_folders(self.remote_folders.clone());
    }

    /// Quietly look for books added to the library folder outside the app (or removed from the library but kept
    /// on disk), so the library and pulls match what is on the device.
    fn background_scan(&mut self, ctx: &egui::Context) {
        if self.scanning || self.importing {
            return;
        }
        self.scanning = true;
        let (dir, tx, ctx) = (self.lib_dir.clone(), self.tx.clone(), ctx.clone());
        std::thread::spawn(move || {
            let _ = tx.send(Msg::LocalListed(import::find_books(&dir)));
            ctx.request_repaint();
        });
    }

    /// Library folder and every network folder.
    fn rescan(&mut self, ctx: &egui::Context) {
        let dir = self.lib_dir.clone();
        self.import_paths(import::find_books(&dir), ctx);
        self.scan_remote(ctx, self.remote_folders.clone());
    }

    /// List network folders in the background; new books are then imported like local ones.
    fn scan_remote(&mut self, ctx: &egui::Context, folders: Vec<remote::Folder>) {
        if folders.is_empty() {
            return;
        }
        self.status = "Looking for comics on your network folders…".into();
        let (tx, ctx) = (self.tx.clone(), ctx.clone());
        std::thread::spawn(move || {
            for f in folders {
                let _ = tx.send(Msg::RemoteListed(remote::list(&f)));
                ctx.request_repaint();
            }
        });
    }

    /// Copy a network comic into the library folder (`download`), or into the cache to read it.
    fn remote_fetch(&mut self, ctx: &egui::Context, id: i64, download: bool) {
        let Some(c) = self.comics.iter().find(|c| c.id == id) else { return };
        let url = c.remote.clone();
        let title = c.display_title();
        let series_title = c.series.clone();
        let dest = if download {
            #[cfg(target_os = "android")]
            if !android::has_storage_access() {
                self.need_storage = true;
                return;
            }
            match remote::download_path(&url, &self.lib_dir) {
                Ok(p) => p,
                Err(e) => {
                    self.status = e;
                    return;
                }
            }
        } else {
            remote::cache_path(&url)
        };
        if !self.remote_busy.insert(id) {
            return;
        }
        // Copies into the library show in Activity, with progress and Cancel.
        let key = remote_key(id);
        if download {
            self.cancelled.lock().unwrap().remove(&key);
            let series = SeriesInfo { title: series_title, ..Default::default() };
            let issue = Issue { title: title.clone(), ..Default::default() };
            self.add_dl(DlEntry { key: key.clone(), series, issue, metron: None, state: DlState::Queued });
        }
        self.status = format!("Copying {title}…");
        let (tx, ctx, cancelled) = (self.tx.clone(), ctx.clone(), self.cancelled.clone());
        std::thread::spawn(move || {
            let mut progress = |done, total| {
                let _ = tx.send(Msg::RemoteProgress(id, done, total));
                ctx.request_repaint();
                !cancelled.lock().unwrap().contains(&key)
            };
            let res = remote::fetch(&url, &dest, &mut progress).and_then(|_| import::scan(&dest));
            let _ = tx.send(Msg::RemoteDone(id, download, res));
            ctx.request_repaint();
        });
    }

    fn on_remote_done(&mut self, ctx: &egui::Context, id: i64, download: bool, res: Result<ImportItem, String>) {
        self.remote_busy.remove(&id);
        let key = remote_key(id);
        let item = match res {
            Ok(item) => item,
            // Cancelled from Activity: the row already says so.
            Err(_) if self.dl_state(&key) == Some(&DlState::Cancelled) => return,
            Err(e) => {
                let e = friendly_error(&e, &self.lib_dir);
                if download {
                    self.set_dl(&key, DlState::Failed(e));
                } else {
                    self.status = e;
                }
                return;
            }
        };
        // Books that couldn't be streamed were added without a page count or cover: fill them in now.
        if self.comics.iter().any(|c| c.id == id && c.page_count == 0) {
            self.db.set_page_count(id, item.info.page_count);
        }
        let cover = app_dir().join("covers").join(format!("{id}.jpg"));
        if !cover.exists()
            && let Some(jpg) = &item.cover_jpg
        {
            let _ = std::fs::write(&cover, jpg);
            self.covers.remove(&id);
        }
        if download {
            self.db.set_path(id, &item.path.to_string_lossy());
            self.set_dl(&key, DlState::Done);
            self.status = format!("Downloaded to {}", item.path.display());
        } else {
            self.status.clear();
        }
        self.reload();
        if !download {
            self.open_comic(ctx, id);
        }
    }

    /// Delete the local copy of a network comic; it's read from the server again.
    fn remove_download(&mut self, id: i64) {
        let Some(c) = self.comics.iter().find(|c| c.id == id && !c.remote.is_empty() && !c.streamed()) else { return };
        if let Err(e) = std::fs::remove_file(&c.path)
            && e.kind() != std::io::ErrorKind::NotFound
        {
            self.status = format!("Could not delete {}: {e}", c.path);
            return;
        }
        self.db.set_path(id, &c.remote);
        self.comics_dirty = true;
    }

    fn add_remote_folder(&mut self, ctx: &egui::Context) {
        let url = match remote::normalize(&self.remote_form[0]) {
            Ok(u) => u,
            Err(e) => {
                self.status = e;
                return;
            }
        };
        match self.db.add_remote_folder(&url, self.remote_form[1].trim(), &self.remote_form[2]) {
            Ok(_) => {
                self.load_remote_folders();
                self.remote_form = Default::default();
                let added = self.remote_folders.iter().filter(|f| f.url == url).cloned().collect();
                self.scan_remote(ctx, added);
            }
            Err(e) => self.status = format!("Database error: {e}"),
        }
    }

    fn remote_folders_ui(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        sortbar::titled_card(ui, "Network folders", |ui| {
            for f in self.remote_folders.clone() {
                ui.horizontal_wrapped(|ui| {
                    ui.monospace(&f.url);
                    if !f.user.is_empty() {
                        ui.weak(format!("as {}", f.user));
                    }
                    if ui.button("Rescan").clicked() {
                        self.scan_remote(&ctx, vec![f.clone()]);
                    }
                    if self.remote_confirm != Some(f.id) && ui.button("Remove").clicked() {
                        self.remote_confirm = Some(f.id);
                    }
                });
                if self.remote_confirm == Some(f.id) {
                    match widgets::confirm(ui, "Remove this network folder?", "Comics not downloaded from it leave the library.", &["Remove"]) {
                        widgets::Confirm::Pick(_) => {
                            for id in self.db.remove_remote_folder(f.id) {
                                let _ = std::fs::remove_file(app_dir().join("covers").join(format!("{id}.jpg")));
                                self.covers.remove(&id);
                            }
                            self.remote_confirm = None;
                            self.load_remote_folders();
                            self.comics_dirty = true;
                        }
                        widgets::Confirm::Cancel => self.remote_confirm = None,
                        widgets::Confirm::Waiting => {}
                    }
                }
            }
            ui.add_space(4.0);
            let mut add = false;
            sortbar::form(ui, "set_remote", |ui| {
                let w = ui.available_width().min(360.0);
                ui.label("Address");
                let r = ui.add(egui::TextEdit::singleline(&mut self.remote_form[0]).hint_text(r"\\nas\comics, ftp://host/path or https://host/dav").desired_width(w));
                crate::widgets::typed(&r, &self.remote_form[0]);
                add |= r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                ui.end_row();
                ui.label("User name");
                let r = ui.add(egui::TextEdit::singleline(&mut self.remote_form[1]).hint_text("blank for guest").desired_width(w));
                crate::widgets::typed(&r, &self.remote_form[1]);
                ui.end_row();
                ui.label("Password");
                let r = ui.add(egui::TextEdit::singleline(&mut self.remote_form[2]).password(true).desired_width(w));
                crate::widgets::secret(&r, &self.remote_form[2]);
                ui.end_row();
                ui.label("");
                add |= ui.add_enabled(!self.remote_form[0].trim().is_empty(), egui::Button::new("Add and scan")).clicked();
                ui.end_row();
            });
            if add {
                self.add_remote_folder(&ctx);
            }
            ui.weak(
                "Windows (SMB) shares, WebDAV and FTP. Their comics join your library and are read straight from the server; \
                 \"Download\" on a comic keeps a copy on this device. RAR, PDF and FTP comics are copied to a cache when opened.",
            );
        });
    }

    fn queue_download(&mut self, series: &SeriesInfo, issue: &Issue) {
        let metron = self.downloads.iter().find(|e| e.key == dl_key(series, issue)).and_then(|e| e.metron);
        self.queue_download_linked(series, issue, metron);
    }

    /// A file the user got elsewhere (browser, another host) stands in for this issue: copied into the
    /// library and linked exactly like a finished download.
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    fn import_for_issue(&mut self, ctx: &egui::Context, series: SeriesInfo, issue: Issue, metron: Option<(i64, i64)>) {
        let Some(src) = rfd::FileDialog::new().add_filter("Comics", formats::BOOK_EXTS).set_title(format!("File for {}", issue.title)).pick_file() else {
            return;
        };
        let dir = self.lib_dir.join(sources::download::sanitize(&series.title));
        let dest = dir.join(src.file_name().unwrap_or_default());
        let copied = if src.starts_with(&self.lib_dir) {
            Ok(src.clone())
        } else {
            std::fs::create_dir_all(&dir).and_then(|_| std::fs::copy(&src, &dest)).map(|_| dest)
        };
        let path = match copied {
            Ok(p) => p,
            Err(e) => {
                self.status = format!("Could not copy {}: {e}", src.display());
                return;
            }
        };
        let key = dl_key(&series, &issue);
        self.add_dl(DlEntry { key, series: series.clone(), issue: issue.clone(), metron, state: DlState::Running(0, 0) });
        self.status = format!("Importing {}…", issue.title);
        let (tx, ctx) = (self.tx.clone(), ctx.clone());
        std::thread::spawn(move || {
            let _ = tx.send(Msg::Imported(import::scan(&path), Some(Box::new(DownloadContext { series, issue, metron }))));
            ctx.request_repaint();
        });
    }

    /// Queue a download; `metron` links the resulting comic to a Metron series/issue.
    fn queue_download_linked(&mut self, series: &SeriesInfo, issue: &Issue, metron: Option<(i64, i64)>) {
        let Some(source) = sources::by_id(&series.source) else { return };
        // Without it the download fails at the very end with "permission denied"; ask first instead.
        #[cfg(target_os = "android")]
        if !android::has_storage_access() {
            self.need_storage = true;
            return;
        }
        let key = dl_key(series, issue);
        if self.dl_state(&key).is_some_and(DlState::active) {
            return;
        }
        self.cancelled.lock().unwrap().remove(&key);
        let metron = self.downloads.iter().find(|e| e.key == key).and_then(|e| e.metron).or(metron);
        self.add_dl(DlEntry { key, series: series.clone(), issue: issue.clone(), metron, state: DlState::Queued });
        self.send_job(source, series, issue, metron);
    }

    fn send_job(&self, source: &'static dyn sources::Source, series: &SeriesInfo, issue: &Issue, metron: Option<(i64, i64)>) {
        let job = DownloadJob { source, series: series.clone(), issue: issue.clone(), metron, lib_dir: self.lib_dir.clone() };
        QUEUED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let _ = self.dl_tx.send(job);
    }

    /// Android: explains why downloads need "All files access" and opens the setting.
    fn storage_prompt(&mut self, ctx: &egui::Context) {
        let page = sortbar::page(ctx, egui::Id::NULL.with("need_storage"), "Allow file access", |ui| {
            ui.label(format!(
                "Panel Peeper saves downloads to {}, where your file manager and PC can see them. Android only lets apps write there with \"All files access\".",
                self.lib_dir.display()
            ));
            ui.label("Turn it on for Panel Peeper, come back, and start the download again.");
            ui.add_space(8.0);
            ui.horizontal(|ui| (ui.button("Open settings").clicked(), ui.button("Not now").clicked())).inner
        });
        let (open, later) = page.inner;
        if open {
            #[cfg(target_os = "android")]
            if let Err(e) = android::request_storage_access() {
                self.status = format!("Could not open the permission page: {e}");
            }
        }
        if open || later || page.closed {
            self.need_storage = false;
        }
    }

    fn apply_touch_style(&mut self, ctx: &egui::Context) {
        if ctx.input(|i| i.events.iter().any(|e| matches!(e, egui::Event::Touch { .. }))) {
            self.touch_seen = true;
        }
        let touch = match self.touch_mode {
            TouchMode::On => true,
            TouchMode::Off => false,
            // Phones and tablets start touch-sized, instead of growing on the first tap.
            TouchMode::Auto => MOBILE || self.touch_seen,
        };
        if self.touch_applied == Some(touch) {
            return;
        }
        self.touch_applied = Some(touch);
        theme::apply(ctx, touch);
    }

    /// Main navigation: a left rail on wide windows (desktop, tablets), a bottom tab bar on phones.
    fn nav(&mut self, ui: &mut egui::Ui) {
        let frame = sortbar::toolbar_frame(ui);
        // The keyboard covers the tab bar, as in other Android apps, instead of pushing it up over the page.
        let keyboard_up = ui.data(|d| d.get_temp::<bool>(egui::Id::NULL.with("keyboard_up")).unwrap_or(false));
        if compact(ui.ctx()) {
            // Hidden by showing it empty, not by skipping it: skipping a panel shifts the automatic ids of
            // everything drawn after it, so the focused search field loses focus and the keyboard closes.
            if keyboard_up {
                egui::Panel::bottom("nav").frame(egui::Frame::NONE).exact_size(0.0).show_separator_line(false).show(ui, |_| {});
                return;
            }
            egui::Panel::bottom("nav")
                .frame(frame.inner_margin(egui::Margin::symmetric(4, 2)))
                .show(ui, |ui| self.tab_bar(ui));
        } else {
            let collapsed = self.nav_collapsed;
            let icon = self.app_icon(ui.ctx());
            egui::Panel::left("nav")
                .resizable(false)
                .exact_size(if collapsed { 72.0 } else { 228.0 })
                .frame(frame.inner_margin(10))
                .show(ui, |ui| {
                    // The app icon heads the rail; clicking it collapses the rail to icons (and back).
                    let header = |ui: &mut egui::Ui| {
                            // A clickable image, not a button: touch-mode button padding would make it wider
                            // than the collapsed rail.
                            let r = ui.add(
                                egui::Image::new(&icon)
                                    .fit_to_exact_size(egui::vec2(40.0, 40.0))
                                    .sense(egui::Sense::click()),
                            );
                            if !collapsed {
                                ui.label(egui::RichText::new("Panel Peeper").strong().size(theme::TITLE));
                            }
                            r
                    };
                    let toggle = if collapsed { ui.vertical_centered(header) } else { ui.horizontal(header) };
                    let toggle = toggle
                        .inner
                        .on_hover_text(if collapsed {
                            "Expand menu"
                        } else {
                            "Collapse menu"
                        });
                    if toggle.clicked() {
                        self.nav_collapsed = !collapsed;
                        self.db.set_setting(
                            "nav_collapsed",
                            if self.nav_collapsed { "true" } else { "false" },
                        );
                    }
                    ui.add_space(10.0);
                    self.nav_items(ui);
                    let (align, version) = if collapsed { (egui::Align::Center, env!("CARGO_PKG_VERSION")) } else { (egui::Align::Min, VERSION_LINE) };
                    ui.with_layout(egui::Layout::bottom_up(align), |ui| {
                        ui.label(egui::RichText::new(version).size(theme::SMALL).color(theme::WEAK));
                    });
                });
        }
    }

    /// The app icon as a texture, loaded once.
    fn app_icon(&mut self, ctx: &egui::Context) -> TextureHandle {
        self.app_icon
            .get_or_insert_with(|| {
                let img = image::load_from_memory(include_bytes!("../assets/icon.png")).map(|i| i.to_rgba8()).unwrap_or_default();
                let ci = ColorImage::from_rgba_unmultiplied([img.width() as usize, img.height() as usize], img.as_raw());
                ctx.load_texture("app-icon", ci, egui::TextureOptions::LINEAR)
            })
            .clone()
    }

    /// The four destinations, the same on the rail and the tab bar: (selected, glyph, label, view to open;
    /// None for More).
    fn destinations(&self) -> [(bool, &'static str, &'static str, Option<View>); 4] {
        let v = self.view;
        let browse = if self.browse.series.is_some() && v == View::Browse {
            View::Series
        } else {
            View::Browse
        };
        [
            (matches!(v, View::Library | View::Comic(_) | View::LibrarySeries(_)), "📚", "Library", Some(View::Library)),
            (matches!(v, View::Browse | View::Series), "🔍", "Discover", Some(browse)),
            (matches!(v, View::Pulls | View::MetronSeries(_)), "📅", "Pulls", Some(View::Pulls)),
            (matches!(v, View::Settings | View::Storage), "☰", "More", None),
        ]
    }

    /// More's entries (rail menu and phone page): Settings, Storage, Full screen (desktop), then the version.
    /// Returns the view picked; Full screen acts here.
    fn more_items(&mut self, ui: &mut egui::Ui, width: f32, h: f32) -> Option<View> {
        let mut go = None;
        let item = |ui: &mut egui::Ui, selected: bool, text: &str, right: &str| {
            ui.add(egui::Button::selectable(selected, egui::RichText::new(text).size(theme::NAV)).right_text(right).min_size(egui::vec2(width, h))).clicked()
        };
        if item(ui, self.view == View::Settings, "⚙   Settings", "") {
            go = Some(View::Settings);
        }
        if item(ui, self.view == View::Storage, "🗄   Storage", "") {
            // Files may have changed outside the app.
            self.storage.stale = true;
            go = Some(View::Storage);
        }
        if !MOBILE && item(ui, false, if self.fullscreen { "⛶   Exit full screen" } else { "⛶   Full screen" }, "F11") {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Fullscreen(!self.fullscreen));
        }
        ui.add_space(8.0);
        ui.vertical_centered(|ui| ui.label(egui::RichText::new(VERSION_LINE).size(theme::SMALL).color(theme::WEAK)));
        go
    }

    fn go_to(&mut self, view: View) {
        if view != self.view {
            // A half-finished link search doesn't follow you to other pages.
            self.pulls.linking = None;
        }
        self.view = view;
    }

    /// Phone tab bar: one equal-width tab per destination, glyph over a small label.
    fn tab_bar(&mut self, ui: &mut egui::Ui) {
        let dests = self.destinations();
        let more_id = egui::Id::NULL.with("more_sheet");
        let w = ui.available_width() / dests.len() as f32;
        let mut go = None;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            for (selected, glyph, label, view) in dests {
                let (rect, resp) =
                    ui.allocate_exact_size(egui::vec2(w, 54.0), egui::Sense::click());
                let v = ui.visuals();
                let color = if selected {
                    v.selection.stroke.color
                } else {
                    v.weak_text_color()
                };
                if selected {
                    let pill = egui::Rect::from_center_size(
                        rect.center_top() + egui::vec2(0.0, 18.0),
                        egui::vec2(52.0, 28.0),
                    );
                    ui.painter()
                        .rect_filled(pill, 14.0, v.selection.bg_fill.gamma_multiply(0.5));
                }
                ui.painter().text(
                    rect.center_top() + egui::vec2(0.0, 18.0),
                    egui::Align2::CENTER_CENTER,
                    glyph,
                    egui::FontId::proportional(theme::HEADING),
                    color,
                );
                ui.painter().text(
                    rect.center_bottom() - egui::vec2(0.0, 9.0),
                    egui::Align2::CENTER_CENTER,
                    label,
                    egui::FontId::proportional(theme::SMALL),
                    color,
                );
                if resp.clicked() {
                    match view {
                        Some(v) => go = Some(v),
                        None => {
                            ui.data_mut(|d| d.insert_temp(more_id, true));
                        }
                    }
                }
            }
        });
        if ui.data(|d| d.get_temp::<bool>(more_id).unwrap_or(false)) {
            let page = sortbar::page(ui.ctx(), more_id.with("page"), "More", |ui| self.more_items(ui, ui.available_width(), 48.0));
            go = go.or(page.inner);
            if go.is_some() || page.closed {
                ui.data_mut(|d| d.remove_temp::<bool>(more_id));
            }
        }
        if let Some(v) = go {
            self.go_to(v);
        }
    }

    /// Rail entries: the destinations; More opens its menu beside the rail.
    fn nav_items(&mut self, ui: &mut egui::Ui) {
        let width = ui.available_width();
        let icons_only = self.nav_collapsed;
        let mut go = None;
        for (selected, glyph, label, view) in self.destinations() {
            // Collapsed rails show the glyph with the label as a tooltip.
            let r = if icons_only {
                // Exact rail width (min_size adds the button padding and overhangs the rail), glyph centred under
                // the app icon by the grow atoms on both sides; no gap, or the atom gaps overflow the rail.
                ui.add_sized(
                    egui::vec2(width, 44.0),
                    egui::Button::selectable(selected, (egui::Atom::grow(), egui::RichText::new(glyph).size(theme::HEADING), egui::Atom::grow())).gap(0.0),
                )
                .on_hover_text(label)
            } else {
                ui.add(egui::Button::selectable(selected, egui::RichText::new(format!("{glyph}  {label}")).size(theme::NAV)).min_size(egui::vec2(width, 44.0)))
            };
            match view {
                Some(v) if r.clicked() => go = Some(v),
                Some(_) => {}
                None => {
                    egui::Popup::menu(&r).align(egui::RectAlign::RIGHT_START).show(|ui| {
                        if let Some(v) = self.more_items(ui, 220.0, 44.0) {
                            go = Some(v);
                        }
                    });
                }
            }
        }
        if let Some(v) = go {
            self.go_to(v);
        }
    }

    /// Activity: every download and network copy. A panel on the right on wide windows, a page on phones;
    /// opened by the Activity button in every app bar.
    fn activity(&mut self, ui: &mut egui::Ui) {
        let open_id = egui::Id::NULL.with("activity_open");
        let open = ui.data(|d| d.get_temp::<bool>(open_id).unwrap_or(false));
        let mut close = false;
        if open && compact(ui.ctx()) {
            close = sortbar::page(ui.ctx(), open_id.with("page"), "Activity", |ui| self.activity_list(ui)).closed;
        }
        // Always shown, empty when closed: a panel that comes and goes shifts the automatic ids after it.
        let wide_open = open && !compact(ui.ctx());
        let panel = egui::Panel::right("activity").resizable(false).show_separator_line(wide_open);
        let panel = if wide_open { panel.exact_size(420.0).frame(sortbar::toolbar_frame(ui)) } else { panel.exact_size(0.0).frame(egui::Frame::NONE) };
        panel.show(ui, |ui| {
            if !wide_open {
                return;
            }
            ui.horizontal(|ui| {
                ui.heading("Activity");
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| close = ui.button("×").on_hover_text("Close").clicked());
            });
            egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| self.activity_list(ui));
        });
        if close {
            ui.data_mut(|d| d.insert_temp(open_id, false));
        }
    }

    /// Over the last page when the reader tries to go on: Mark read, the next issue with its state, Back to series.
    fn end_card(&mut self, ctx: &egui::Context, id: i64) {
        use widgets::Next;
        let Some(c) = self.comics.iter().find(|c| c.id == id).cloned() else { return };
        let next = library::adjacent_issues(&self.comics, id).1.map(|i| self.comics[i].clone());
        // Not in the library: the tracker's next issue, when the series is linked.
        let tracker_next = match (&next, c.series_metron_id) {
            (None, Some(sid)) if !c.number.is_empty() => self
                .db
                .series_issues(sid)
                .into_iter()
                .filter(|is| formats::natural_cmp(&is.number, &c.number).is_gt())
                .min_by(|a, b| formats::natural_cmp(&a.number, &b.number)),
            _ => None,
        };
        let tracker_st = tracker_next.as_ref().map(|is| self.tracker_status(is));
        enum Act {
            Read(bool),
            Open(i64),
            Download(metron::MIssue),
            AddFile(metron::MIssue),
            Cancel(i64),
            Series,
        }
        let mut act = None;
        let page = sortbar::page(ctx, egui::Id::NULL.with(("end_of_issue", id)), "End of this issue", |ui| {
            ui.label(egui::RichText::new(c.display_title()).strong().size(theme::TITLE));
            ui.add_space(8.0);
            let read = ui.add(egui::Button::selectable(c.read, if c.read { "Read ✔" } else { "Mark read" }));
            if read.on_hover_text(if c.read { "Mark unread" } else { "Mark this issue read" }).clicked() {
                act = Some(Act::Read(!c.read));
            }
            ui.add_space(4.0);
            if let Some(n) = &next {
                ui.horizontal(|ui| {
                    ui.label(format!("Next: {}", n.display_title()));
                    let file = if n.streamed() { status::FileStatus::OnNetwork } else { status::FileStatus::OnDevice };
                    if widgets::state_pill(ui, &file, status::read_status(n), None).is_some() {
                        act = Some(Act::Open(n.id));
                    }
                });
            } else if let (Some(is), Some(st)) = (&tracker_next, &tracker_st) {
                ui.horizontal(|ui| {
                    ui.label(format!("Next: {} #{}", is.series_name, is.number));
                    match widgets::state_pill(ui, &st.file, st.read, None) {
                        Some(Next::Read) => act = st.comic.map(Act::Open),
                        Some(Next::Download | Next::Retry | Next::Find) => act = Some(Act::Download(is.clone())),
                        Some(Next::AddFile) => act = Some(Act::AddFile(is.clone())),
                        Some(Next::Cancel) => act = Some(Act::Cancel(is.id)),
                        Some(Next::Want) => {}
                        None => {
                            ui.label(egui::RichText::new(st.file.label()).color(st.file.color()));
                        }
                    }
                });
            }
            ui.add_space(8.0);
            ui.vertical_centered_justified(|ui| {
                if ui.button(if c.series_id.is_some() { "Back to series" } else { "Back to library" }).clicked() {
                    act = Some(Act::Series);
                }
            });
        });
        // Mark read and downloads keep the page up.
        if page.closed
            && let Some(r) = &mut self.reader
        {
            r.end = false;
        }
        match act {
            Some(Act::Read(read)) => {
                self.db.set_read(id, read);
                if let Some(c) = self.comics.iter_mut().find(|c| c.id == id) {
                    c.read = read;
                }
                self.comics_dirty = true;
            }
            Some(Act::Open(other)) => self.open_comic(ctx, other),
            Some(Act::Download(is)) => self.find_and_download(ctx, is, false),
            Some(Act::AddFile(is)) => self.add_file_for(ctx, &is),
            Some(Act::Cancel(issue)) => self.cancel_issue(issue),
            Some(Act::Series) => {
                self.reader = None;
                self.go_to(c.series_id.map_or(View::Library, View::LibrarySeries));
            }
            None => {}
        }
    }

    fn settings_ui(&mut self, ui: &mut egui::Ui) {
        egui::Panel::top("settings_top").frame(sortbar::toolbar_frame(ui)).show(ui, |ui| {
            sortbar::app_bar(ui, "settings_top", Default::default(), |ui, part| if part == sortbar::Part::Title { sortbar::title(ui, "Settings") });
        });
        egui::CentralPanel::default().show(ui, |ui| {
            egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                self.settings_contents(ui);
                keep_focus_visible(ui);
            });
        });
    }

    /// The GitHub token, "Check for updates", and installing a newer release.
    #[cfg(not(target_os = "ios"))]
    fn updates_card(&mut self, ui: &mut egui::Ui) {
        sortbar::titled_card(ui, "Updates", |ui| {
            ui.label(format!("This is Panel Peeper {}.", env!("CARGO_PKG_VERSION")));
            if let Some((v, url)) = self.update.clone() {
                if ui.add_enabled(!self.updating, egui::Button::new(format!("Update to {v}"))).clicked() {
                    self.updating = true;
                    let (tx, ctx, token) = (self.tx.clone(), ui.ctx().clone(), self.github_token.clone());
                    let path = app_dir().join(update::ASSET);
                    std::thread::spawn(move || {
                        let mut shown = u64::MAX;
                        let r = update::download(&url, &token, &path, |d, t| {
                            // Once per percent (per MB when the size is unknown).
                            let step = (d * 100).checked_div(t).unwrap_or(d >> 20);
                            if std::mem::replace(&mut shown, step) != step {
                                let _ = tx.send(Msg::UpdateProgress(d, t));
                                ctx.request_repaint();
                            }
                        });
                        let _ = tx.send(Msg::UpdateReady(r.map(|()| path)));
                        ctx.request_repaint();
                    });
                }
            } else if ui.button("Check for updates").clicked() {
                self.update_note = "Checking…".into();
                self.check_update(ui.ctx(), true);
            }
            if !self.update_note.is_empty() {
                ui.add(egui::Label::new(&self.update_note).wrap());
            }
            ui.add_space(6.0);
            // Only while the repository is private: a public one's releases need no token.
            egui::CollapsingHeader::new("GitHub token (private repository only)").default_open(!self.github_token.is_empty()).show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    let r = ui.add(egui::TextEdit::singleline(&mut self.github_token).password(true).desired_width(ui.available_width().min(320.0)));
                    crate::widgets::secret(&r, &self.github_token);
                    if r.changed() {
                        self.db.set_setting("github_token", self.github_token.trim());
                    }
                    // For touch (no Ctrl+V): replace the field with the clipboard contents.
                    if ui.button("Paste").clicked() {
                        self.github_token.clear();
                        r.request_focus();
                        crate::widgets::paste_into(ui.ctx(), r.id);
                    }
                    if !self.github_token.is_empty() && ui.button("Clear").clicked() {
                        self.github_token.clear();
                        self.db.set_setting("github_token", "");
                    }
                    if ui.button("Get a token").clicked() {
                        ui.ctx().open_url(egui::OpenUrl::new_tab(update::TOKEN_URL));
                    }
                });
                ui.weak(update::TOKEN_HELP);
            });
        });
    }

    fn settings_contents(&mut self, ui: &mut egui::Ui) {
        #[cfg(not(target_os = "ios"))]
        {
            self.updates_card(ui);
            ui.add_space(10.0);
        }
        {
            sortbar::titled_card(ui, "Library", |ui| {
                sortbar::form(ui, "set_library", |ui| {
                    ui.label("Library folder (downloads go here)");
                    ui.horizontal(|ui| {
                        ui.monospace(self.lib_dir.display().to_string());
                        #[cfg(not(any(target_os = "android", target_os = "ios")))]
                        if ui.button("Change…").clicked()
                            && let Some(dir) = rfd::FileDialog::new()
                                .set_directory(&self.lib_dir)
                                .pick_folder()
                        {
                            self.lib_dir = dir;
                            self.db
                                .set_setting("library_dir", &self.lib_dir.to_string_lossy());
                        }
                    });
                    ui.end_row();

                    #[cfg(target_os = "android")]
                    {
                        ui.label("Storage access");
                        if android::has_storage_access() {
                            ui.label("Granted");
                        } else if ui
                            .button("Grant \"All files access\"")
                            .on_hover_text("Needed to read and download into the Comics folder")
                            .clicked()
                            && let Err(e) = android::request_storage_access()
                        {
                            self.status = format!("Could not open the permission page: {e}");
                        }
                        ui.end_row();
                    }

                    ui.label("Data folder");
                    ui.monospace(app_dir().display().to_string());
                    ui.end_row();
                });
            });
            ui.add_space(10.0);
            self.remote_folders_ui(ui);
            ui.add_space(10.0);
            sortbar::titled_card(ui, "Reader", |ui| {
                let before = self.reader_settings.encode();
                reader::options_ui(ui, &mut self.reader_settings, None);
                let s = self.reader_settings;
                if before != s.encode() {
                    self.db.set_setting("reader", &s.encode());
                    // The comic left open ("Resume reading") picks the change up too, keeping its reading direction.
                    if let Some(r) = &mut self.reader {
                        r.settings = reader::ReaderSettings { rtl: r.settings.rtl, ..s };
                    }
                }
                ui.add_space(4.0);
                sortbar::form(ui, "set_reader", |ui| {
                    ui.label("PDF support");
                    if formats::pdfium_available() {
                        ui.label(format!("{} found", formats::PDFIUM_LIB));
                    } else {
                        ui.label(format!("{0} not found. Put {0} (from github.com/bblanchon/pdfium-binaries) next to the Panel Peeper executable.", formats::PDFIUM_LIB));
                    }
                    ui.end_row();
                });
            });
            ui.add_space(10.0);
            sortbar::titled_card(ui, "Display", |ui| {
                sortbar::form(ui, "set_display", |ui| {
                    ui.label("Touch mode");
                    ui.horizontal(|ui| {
                        let before = self.touch_mode;
                        ui.selectable_value(&mut self.touch_mode, TouchMode::Auto, "Auto");
                        ui.selectable_value(&mut self.touch_mode, TouchMode::On, "On");
                        ui.selectable_value(&mut self.touch_mode, TouchMode::Off, "Off");
                        if before != self.touch_mode {
                            self.db
                                .set_setting("touch_mode", &format!("{:?}", self.touch_mode));
                        }
                    });
                    ui.end_row();
                });
            });
            ui.add_space(10.0);
            sortbar::titled_card(ui, "Pulls and tracking", |ui| {
                sortbar::form(ui, "set_tracking", |ui| {
                    ui.label("Metron API token");
                    ui.vertical(|ui| {
                        ui.horizontal_wrapped(|ui| {
                            let r = ui.add(egui::TextEdit::singleline(&mut self.metron_token).password(true).desired_width(ui.available_width().min(320.0)));
                            crate::widgets::secret(&r, &self.metron_token);
                            if r.changed() {
                                self.db.set_setting("metron_token", self.metron_token.trim());
                                sources::metron_src::set_token(&self.metron_token);
                            }
                            // For touch (no Ctrl+V): replace the field with the clipboard contents.
                            if ui.button("Paste").clicked() {
                                self.metron_token.clear();
                                r.request_focus();
                                crate::widgets::paste_into(ui.ctx(), r.id);
                            }
                            if !self.metron_token.is_empty() && ui.button("Clear").clicked() {
                                self.metron_token.clear();
                                self.db.set_setting("metron_token", "");
                                sources::metron_src::set_token("");
                            }
                            if ui.button("Get a token").clicked() {
                                ui.ctx().open_url(egui::OpenUrl::new_tab("https://metron.cloud/"));
                            }
                        });
                        ui.weak("Free account at metron.cloud; the token is on your account page. Used for Pulls and series pages.");
                    });
                    ui.end_row();

                    ui.label("Pull list");
                    ui.vertical(|ui| {
                        if ui.checkbox(&mut self.auto_download, "Automatically download new issues of pulled series (checked every 6 hours)").changed() {
                            self.db.set_setting("auto_download", if self.auto_download { "true" } else { "false" });
                        }
                        ui.add_enabled_ui(self.auto_download, |ui| {
                            if ui.checkbox(&mut self.auto_wanted, "Also auto-download issues on your want list").changed() {
                                self.db.set_setting("auto_wanted", if self.auto_wanted { "true" } else { "false" });
                            }
                        });
                    });
                    ui.end_row();
                });
            });
            ui.add_space(10.0);
            sortbar::titled_card(ui, "About", |ui| {
                sortbar::form(ui, "set_about", |ui| {
                    ui.label("Version");
                    ui.label(VERSION_LINE);
                    ui.end_row();
                    ui.label("Platform");
                    ui.label(format!("{} {}", std::env::consts::OS, std::env::consts::ARCH));
                    ui.end_row();
                    ui.label("Data folder");
                    ui.monospace(app_dir().display().to_string());
                    ui.end_row();
                    ui.label("Comics");
                    ui.label(self.comics.len().to_string());
                    ui.end_row();
                });
            });
            ui.add_space(10.0);
        }
    }
}

impl eframe::App for App {
    /// eframe calls this every 30 seconds and when Android suspends the app (backgrounded, or the update screen).
    #[cfg(target_os = "android")]
    fn save(&mut self, _: &mut dyn eframe::Storage) {
        let changes = self.db.change_count();
        if changes == self.backed_up || self.db.setting("backup").as_deref() == Some("restore") || !android::has_storage_access() {
            return;
        }
        match self.db.backup_to(&backup_path()) {
            Ok(()) => self.backed_up = changes,
            Err(e) => log::warn!("library backup: {e}"),
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.handle_messages(&ctx);
        self.apply_touch_style(&ctx);
        #[cfg(target_os = "android")]
        android::sync_keyboard(&ctx);
        #[cfg(target_os = "android")]
        self.restore_backup(&ctx);
        // Back with a menu or sheet open closes just that, not the page underneath.
        let popup = egui::Popup::is_any_open(&ctx);
        if (popup || ctx.memory(|m| m.top_modal_layer().is_some())) && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::BrowserBack)) {
            if popup {
                egui::Popup::close_all(&ctx);
            } else {
                // Modals close on Escape.
                ctx.input_mut(|i| i.events.push(egui::Event::Key { key: egui::Key::Escape, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::NONE }));
            }
        }
        if self.need_storage {
            self.storage_prompt(&ctx);
        }
        if self.pulls.choosing.is_some() {
            self.choose_series_prompt(&ctx);
        }
        let state = self.state_key();
        if state != self.saved_state {
            self.db.set_setting("last_state", &state);
            self.saved_state = state;
        }

        // Full screen works in every view: F11 toggles. eframe's persistence restores it (with size,
        // position, maximized) on the next launch.
        let (f11, fullscreen) = ctx.input(|i| (i.key_pressed(egui::Key::F11), i.viewport().fullscreen));
        if f11 {
            ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(!fullscreen.unwrap_or(false)));
        }
        if let Some(fs) = fullscreen
            && fs != self.fullscreen
        {
            self.fullscreen = fs;
        }

        self.safe_area(ui);

        if self.view != self.last_view {
            self.history.retain(|v| *v != self.view);
            self.history.push(self.last_view);
            if self.history.len() > 30 {
                self.history.remove(0);
            }
            self.last_view = self.view;
            if matches!(self.view, View::Library | View::Pulls | View::MetronSeries(_) | View::Browse | View::Series) {
                self.background_scan(ui.ctx());
            }
        }

        // What the Activity button in every app bar (and the reader's) shows: active count and their overall progress.
        let active: Vec<f32> = self.downloads.iter().filter_map(|e| e.state.fraction()).collect();
        let progress = if active.is_empty() { 0.0 } else { active.iter().sum::<f32>() / active.len() as f32 };
        ctx.data_mut(|d| d.insert_temp(egui::Id::NULL.with("activity"), (active.len(), progress)));

        if self.view == View::Reader
            && let Some(id) = self.reader.as_ref().map(|r| r.comic_id)
        {
            self.activity(ui);
            let (prev, next) = library::adjacent_issues(&self.comics, id);
            let issue = |i: Option<usize>| i.map(|i| (self.comics[i].id, format!("#{}", self.comics[i].number)));
            let issues = [issue(prev), issue(next)];
            let back = view_name(self.back_target());
            let Some(reader) = &mut self.reader else { return };
            (reader.issues, reader.back) = (issues, back);
            let events = egui::CentralPanel::default().frame(egui::Frame::NONE).show(ui, |ui| reader.ui(ui)).inner;
            let end = reader.end;
            for ev in events {
                match ev {
                    ReaderEvent::Progress { page, finished } => {
                        self.db.set_progress(id, page, finished);
                        if let Some(c) = self.comics.iter_mut().find(|c| c.id == id) {
                            c.last_page = page;
                            c.read |= finished;
                            c.read_at = Some(db::now());
                        }
                    }
                    ReaderEvent::SettingsChanged(mut s) => {
                        // Reading direction belongs to the series (a manga added from a file isn't known to be one):
                        // don't make it the default for everything else.
                        if let Some(c) = self.comics.iter().find(|c| c.id == id) {
                            if let Some(sid) = c.series_id {
                                if s.rtl != self.series_rtl(c) {
                                    self.db.set_setting(&format!("rtl:{sid}"), &s.rtl.to_string());
                                }
                                s.rtl = self.reader_settings.rtl;
                            } else if is_manga(c) {
                                s.rtl = self.reader_settings.rtl;
                            }
                        }
                        self.reader_settings = s;
                        self.db.set_setting("reader", &s.encode());
                    }
                    ReaderEvent::Close => {
                        self.reader = None;
                        self.go_back();
                    }
                    ReaderEvent::Open(other) => self.open_comic(&ctx, other),
                }
            }
            if end && self.reader.as_ref().is_some_and(|r| r.comic_id == id) {
                self.end_card(&ctx, id);
            }
            return;
        }
        if self.view == View::Reader {
            self.view = View::Library;
        }
        if let Some(r) = &mut self.reader {
            r.pause_sound();
        }

        if ctx.input(|i| i.key_pressed(egui::Key::BrowserBack)) && !ctx.egui_wants_keyboard_input()
        {
            self.go_back();
        }

        self.auto_tick(&ctx);
        self.nav(ui);
        self.activity(ui);
        status_toast(&ctx, &self.status);
        // Every central panel has the same id: without one per view, all views share one scroll position.
        ui.push_id(self.view, |ui| match self.view {
            View::Library => self.library_ui(ui),
            View::Browse => self.browse_ui(ui),
            View::Series => self.series_ui(ui),
            View::Pulls => self.pulls_ui(ui),
            View::MetronSeries(id) => self.metron_series_ui(ui, id),
            View::Comic(id) => self.comic_page_ui(ui, id),
            View::LibrarySeries(id) => self.library_series_ui(ui, id),
            View::Settings => self.settings_ui(ui),
            View::Storage => self.storage_ui(ui),
            View::Reader => {}
        });
        #[cfg(target_os = "android")]
        android::end_frame(ui.ctx());
    }
}

impl App {
    /// Keeps content clear of the status bar, navigation bar, display cutout and soft keyboard (Android draws under them).
    fn safe_area(&self, ui: &mut egui::Ui) {
        #[cfg(target_os = "android")]
        {
            android::set_reading(self.view == View::Reader);
            let ppp = ui.ctx().pixels_per_point();
            let [l, t, r, b] = android::insets().map(|v| v / ppp);
            // Taller than any navigation bar: the on-screen keyboard is up.
            ui.data_mut(|d| {
                d.insert_temp(egui::Id::NULL.with("keyboard_up"), b > 150.0);
                d.insert_temp(sortbar::insets_id(), [l, t, r, b].map(|v| v.max(0.0)));
            });
            let fill = if self.view == View::Reader {
                egui::Color32::BLACK
            } else {
                sortbar::card_fill(ui)
            };
            let frame = egui::Frame::NONE.fill(fill);
            for (panel, size) in [
                (egui::Panel::top("inset_top"), t),
                (egui::Panel::bottom("inset_bottom"), b),
                (egui::Panel::left("inset_left"), l),
                (egui::Panel::right("inset_right"), r),
            ] {
                // Always shown, even at zero size: a panel that comes and goes with the keyboard shifts the automatic
                // ids of everything drawn after it, so the focused field loses focus and the keyboard closes again.
                panel
                    .resizable(false)
                    .exact_size(size.max(0.0))
                    .frame(frame)
                    .show_separator_line(false)
                    .show(ui, |_| {});
            }
        }
        #[cfg(not(target_os = "android"))]
        let _ = ui;
    }

    /// Back key outside the reader: previous view, or (Android) leave the app from the library.
    fn go_back(&mut self) {
        // Library › Lists with a list open: back to the list of lists.
        if self.view == View::Library && self.lib.tab == library::LibTab::Lists && self.open_list().is_some() {
            self.close_list();
            return;
        }
        // One series' posts in Discover: back to the results they were opened from.
        if self.view == View::Browse && self.browse.leave_series() {
            return;
        }
        while let Some(v) = self.history.pop() {
            if v != self.view && v != View::Reader {
                self.view = v;
                self.last_view = v;
                return;
            }
        }
        if self.view != View::Library {
            self.view = View::Library;
            self.last_view = View::Library;
        } else {
            #[cfg(target_os = "android")]
            android::move_to_back();
        }
    }
}

/// Manga (reads right-to-left): linked to an AniList series, or downloaded from a manga site.
pub(crate) fn is_manga(c: &Comic) -> bool {
    c.source == "weebcentral" || c.series_metron_id.is_some_and(anilist::is_manga) || c.metron_issue_id.is_some_and(anilist::is_manga)
}

fn dl_key(series: &SeriesInfo, issue: &Issue) -> String {
    format!("{}:{}", series.source, issue.id)
}

/// Activity key of a network comic being copied into the library.
fn remote_key(id: i64) -> String {
    format!("remote:{id}")
}

/// Books found by the background scan that are neither in the library nor removed from it by hand.
fn unseen_books(db: &Db, paths: Vec<PathBuf>) -> Vec<PathBuf> {
    paths
        .into_iter()
        .filter(|p| {
            let p = p.to_string_lossy();
            !db.has_path(&p) && !db.is_ignored(&p)
        })
        .collect()
}

/// Download jobs sent to the downloader and not yet started (for the Android notification).
static QUEUED: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// The view saved as "last_state" (see [`App::state_key`]); unknown or retired names ("Downloads") open the Library,
/// and "Lists" its Lists tab (set by [`App::restore_state`]).
fn parse_view(name: &str, reader_open: bool) -> View {
    match name {
        "Browse" => View::Browse,
        "Pulls" => View::Pulls,
        "Settings" => View::Settings,
        "Storage" => View::Storage,
        "Reader" if reader_open => View::Reader,
        v => match v.split_once(':') {
            Some(("MetronSeries", id)) => id.parse().map_or(View::Library, View::MetronSeries),
            Some(("Comic", id)) => id.parse().map_or(View::Library, View::Comic),
            Some(("LibrarySeries", id)) => id.parse().map_or(View::Library, View::LibrarySeries),
            _ => View::Library,
        },
    }
}

/// A view's name on a back button: "‹ Library".
fn view_name(v: View) -> &'static str {
    match v {
        View::Library => "Library",
        View::Browse => "Discover",
        View::Series => "Post",
        View::Pulls => "Pulls",
        View::MetronSeries(_) => "Series",
        View::Comic(_) => "Comic",
        View::LibrarySeries(_) => "Series",
        View::Reader => "Reader",
        View::Settings => "Settings",
        View::Storage => "Storage",
    }
}

/// One issue at a time: sites throttle bulk downloads, and sequential keeps progress readable.
/// Add a scanned book to the library, or link the copy already there to the issue it stands in for.
/// Takes the database rather than the app so the downloader thread can record finished downloads itself.
fn record_import(db: &Db, item: &ImportItem, dl: Option<&DownloadContext>) -> Result<(), String> {
    let path = item.path.to_string_lossy().into_owned();
    if db.has_path(&path) {
        // Already in the library (e.g. imported before): just link it to the issue it stands in for.
        if let Some((ms, mi)) = dl.and_then(|d| d.metron)
            && let Some((id, series_id)) = db.comic_by_path(&path)
        {
            if dl.is_some_and(|d| !d.issue.number.is_empty()) {
                db.link_comic(id, mi);
            }
            if let Some(sid) = series_id {
                db.link_series(sid, ms);
            }
        }
        return Ok(());
    }
    let mut info = item.info.clone();
    let key = dl.map(|d| dl_key(&d.series, &d.issue));
    let (series, chapter) = match dl {
        Some(d) => (
            // Grouped by series title (source_url left empty): sites post one issue per page.
            Some(SeriesMeta {
                title: d.series.title.clone(),
                source: d.series.source.clone(),
                publisher: d.series.publisher.clone(),
                year: d.series.year.clone(),
                description: d.series.description.clone(),
                genres: d.series.genres.join(", "),
                cover: d.series.cover.clone(),
                source_url: String::new(),
            }),
            key.as_deref(),
        ),
        None if !info.series.is_empty() => (
            Some(SeriesMeta {
                title: info.series.clone(),
                publisher: info.publisher.clone(),
                year: info.year.clone(),
                genres: info.genre.clone(),
                ..Default::default()
            }),
            None,
        ),
        None => (None, None),
    };
    // The tracker run: from the tracker page, else the run this post was linked to. Its start year keeps
    // runs of the same name apart; without one, the year in the post's title.
    let run = dl.and_then(|d| d.metron.map(|m| m.0).or_else(|| db.source_link(&d.series.url)));
    let year = run.and_then(|r| db.series_info(r)).map(|(s, _)| s.year_began).filter(|y| *y > 0).or_else(|| dl.and_then(|d| sources::title_year(&d.issue.title)));
    let series_id = match (series, dl) {
        (Some(mut s), Some(_)) => {
            if let Some(y) = year {
                s.year = y.to_string();
            }
            Some(db.download_series(&s, run, year))
        }
        (s, _) => s.map(|s| db.upsert_series(&s)),
    }
    .transpose()
    .map_err(|e| format!("Database error: {e}"))?;
    if let Some(d) = dl {
        if info.summary.is_empty() {
            info.summary = d.series.description.clone();
        }
        if info.number.is_empty() {
            info.number = d.issue.number.clone();
        }
    }
    let id = db.add_comic(series_id, &info, &path, &item.format, chapter).map_err(|e| format!("Cannot add {path}: {e}"))?;
    // A pack range holds many issues: link only the series; the matcher pairs each file with its issue.
    if let Some((_, metron_issue)) = dl.and_then(|d| d.metron).filter(|_| dl.is_some_and(|d| !d.issue.number.is_empty())) {
        db.link_comic(id, metron_issue);
    }
    if let (Some(run), Some(sid)) = (run, series_id) {
        db.link_series(sid, run);
    }
    if let Some(jpg) = &item.cover_jpg {
        let _ = std::fs::write(app_dir().join("covers").join(format!("{id}.jpg")), jpg);
    }
    if remote::is_remote(&path) {
        db.set_remote(id, &path);
    }
    Ok(())
}


fn spawn_downloader(tx: Sender<Msg>, ctx: egui::Context, cancelled: Arc<Mutex<HashSet<String>>>) -> Sender<DownloadJob> {
    let (job_tx, job_rx) = channel::<DownloadJob>();
    std::thread::spawn(move || {
        // Its own connection: finished downloads are recorded even while the app is in the background and its
        // UI loop isn't running (Android may end the process before the app is reopened).
        let db_path = app_dir().join("library.db");
        let db = Db::open(&db_path).map_err(|e| format!("cannot open {}: {e}", db_path.display()));
        loop {
            let job = match job_rx.try_recv() {
                Ok(job) => job,
                Err(std::sync::mpsc::TryRecvError::Empty) => {
                    #[cfg(target_os = "android")]
                    android::set_downloading(false);
                    match job_rx.recv() {
                        Ok(job) => job,
                        Err(_) => break,
                    }
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => break,
            };
            let left = QUEUED.fetch_sub(1, std::sync::atomic::Ordering::Relaxed).saturating_sub(1);
            #[cfg(not(target_os = "android"))]
            let _ = left;
            #[cfg(target_os = "android")]
            android::set_downloading(true);
            let key = dl_key(&job.series, &job.issue);
            if cancelled.lock().unwrap().remove(&key) {
                continue; // cancelled while queued
            }
            let progress = |done: usize, total: usize| {
                let _ = tx.send(Msg::DlProgress(key.clone(), done, total));
                ctx.request_repaint();
                #[cfg(target_os = "android")]
                android::download_progress(&job.issue.title, done, total, left);
                !cancelled.lock().unwrap().contains(&key)
            };
            // weebcentral chapters are page images, packed into a CBZ here; other sources serve files.
            let result = if job.source.id() == "weebcentral" {
                sources::weebcentral::download_issue(&job.series, &job.issue, &job.lib_dir, &progress)
            } else {
                sources::download::download_issue(job.source, &job.series, &job.issue, &job.lib_dir, &progress)
            };
            match result {
                Ok(paths) => {
                    let dl = DownloadContext { series: job.series.clone(), issue: job.issue.clone(), metron: job.metron };
                    let recorded = paths.iter().try_for_each(|path| {
                        let db = db.as_ref().map_err(Clone::clone)?;
                        let mut item = import::scan(path)?;
                        // A chapter's first page is often the scanlators' credits banner: the series cover instead.
                        if job.source.id() == "weebcentral"
                            && let Some(jpg) = sources::get_bytes(&job.series.cover, "https://weebcentral.com/")
                                .ok()
                                .and_then(|b| image::load_from_memory(&b).ok())
                                .and_then(|i| import::thumbnail_jpg(&i.to_rgba8()))
                        {
                            item.cover_jpg = Some(jpg);
                        }
                        record_import(db, &item, Some(&dl))
                    });
                    let _ = tx.send(match recorded {
                        Ok(()) => Msg::Downloaded(key, job.issue.title.clone()),
                        Err(e) => Msg::DlFailed(key, e),
                    });
                }
                Err(e) => {
                    cancelled.lock().unwrap().remove(&key);
                    let _ = tx.send(Msg::DlFailed(key, e));
                }
            }
            ctx.request_repaint();
        }
    });
    job_tx
}

#[cfg(test)]
mod tests {
    /// Every character in the app's string literals is in egui's built-in fonts (a missing one draws as a box).
    #[test]
    fn ui_text_has_glyphs() {
        let mut fonts = egui::epaint::text::Fonts::new(Default::default(), egui::FontDefinitions::default());
        let font = egui::FontId::proportional(14.0);
        let mut missing = Vec::new();
        let mut dirs = vec![std::path::PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/src"))];
        while let Some(dir) = dirs.pop() {
            for entry in std::fs::read_dir(dir).unwrap().flatten() {
                let path = entry.path();
                if path.is_dir() {
                    dirs.push(path);
                    continue;
                }
                let Ok(code) = std::fs::read_to_string(&path) else { continue };
                // Characters inside "..." literals, skipping comments and char literals like '"'.
                let (mut in_str, mut chars) = (false, code.chars().peekable());
                while let Some(c) = chars.next() {
                    match (in_str, c) {
                        (true, '\\') => {
                            chars.next();
                        }
                        (_, '"') => in_str = !in_str,
                        (false, '\'') if chars.peek() == Some(&'"') => {
                            chars.next();
                        }
                        (false, '/') if chars.peek() == Some(&'/') => while chars.next().is_some_and(|c| c != '\n') {},
                        (true, c) if !c.is_ascii() && !fonts.has_glyph(&font, c) => missing.push(format!("{} U+{:04X}", path.display(), c as u32)),
                        _ => {}
                    }
                }
            }
        }
        assert!(missing.is_empty(), "no glyph in egui's fonts: {missing:?}");
    }

    #[test]
    fn downloads_are_recorded_through_a_second_connection() {
        let path = std::env::temp_dir().join("panelpeeper_two_connections.db");
        let _ = std::fs::remove_file(&path);
        let ui = super::Db::open(&path).unwrap();
        let worker = super::Db::open(&path).unwrap();
        let dl = super::DownloadContext {
            series: super::SeriesInfo { title: "Saga".into(), source: "getcomics".into(), ..Default::default() },
            issue: super::Issue { id: "7".into(), title: "Saga #7".into(), number: "7".into(), ..Default::default() },
            metron: None,
        };
        let item = super::ImportItem { path: "C:/Comics/Saga/Saga 007.cbz".into(), format: "cbz".into(), info: Default::default(), cover_jpg: None };
        super::record_import(&worker, &item, Some(&dl)).unwrap();
        super::record_import(&worker, &item, Some(&dl)).unwrap(); // a repeat links instead of adding twice
        let comics = ui.comics().unwrap();
        assert_eq!(comics.len(), 1);
        assert_eq!((comics[0].series.as_str(), comics[0].number.as_str(), comics[0].source_key.as_str()), ("Saga", "7", "getcomics:7"));
        assert_eq!(ui.comic_by_source_key(&super::dl_key(&dl.series, &dl.issue)), Some(comics[0].id));
    }

    #[test]
    fn retired_downloads_view_opens_the_library() {
        assert_eq!(super::parse_view("Downloads", false), super::View::Library);
        assert_eq!(super::parse_view("Pulls", false), super::View::Pulls);
        assert_eq!(super::parse_view("Reader", false), super::View::Library);
        assert_eq!(super::parse_view("MetronSeries:12", false), super::View::MetronSeries(12));
        assert_eq!(super::parse_view("Lists", false), super::View::Library, "Lists is a Library tab now");
        assert_eq!(super::parse_view("LibrarySeries:3", false), super::View::LibrarySeries(3));
    }

    #[test]
    fn friendly_error_explains_common_failures() {
        let dir = std::path::Path::new("/storage/emulated/0/Comics");
        let denied = super::friendly_error("Permission denied (os error 13)", dir);
        assert!(denied.contains("isn't allowed to write to /storage/emulated/0/Comics"), "{denied}");
        assert!(super::friendly_error("No space left on device (os error 28)", dir).contains("out of storage space"));
        assert!(super::friendly_error("error sending request for url (https://x): dns error", dir).contains("internet connection"));
        assert_eq!(super::friendly_error("Site said no", dir), "Site said no");
    }
}

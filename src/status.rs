//! One status per issue: which comic file an issue is (the matcher), whether it is moving, and whether it is read.

use crate::db::Comic;
use crate::metron::{norm_number, MIssue};
use crate::sources::{norm_series, split_title, Issue, Listing, SeriesInfo};
use crate::{theme, App, DlState};
use egui::Color32;
use std::collections::HashMap;

/// Where an issue's file is, or what is happening to get one.
#[derive(Clone, Debug, PartialEq)]
pub enum FileStatus {
    OnDevice,
    OnNetwork,
    Queued,
    /// 0 to 1.
    Downloading(f32),
    Failed(String),
    NotDownloaded,
    /// A tracker issue not looked up on its download site yet.
    Findable,
    /// Found on the download site: where ("On GetComics · 87 MB", "In pack #16–26 · 484 MB").
    Available(String),
    /// Looked up and not there: why.
    Unavailable(String),
    Upcoming,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ReadStatus {
    Unread,
    /// 0 to 1.
    Reading(f32),
    Read,
}

impl FileStatus {
    pub fn label(&self) -> String {
        match self {
            FileStatus::Downloading(f) => format!("Downloading {:.0}%", f * 100.0),
            FileStatus::Available(at) => at.clone(),
            s => s.badge_text().to_string(),
        }
    }

    fn badge_text(&self) -> &'static str {
        match self {
            FileStatus::OnDevice => "On device",
            FileStatus::OnNetwork => "On network",
            FileStatus::Queued => "Queued",
            FileStatus::Downloading(_) => "Downloading",
            FileStatus::Failed(_) => "Failed",
            FileStatus::NotDownloaded | FileStatus::Findable => "Not downloaded",
            FileStatus::Available(_) => "Available",
            FileStatus::Unavailable(_) => "Not available",
            FileStatus::Upcoming => "Upcoming",
        }
    }

    pub fn color(&self) -> Color32 {
        match self {
            FileStatus::OnDevice => theme::ON_DEVICE,
            FileStatus::OnNetwork => theme::ON_NETWORK,
            FileStatus::Queued | FileStatus::Downloading(_) => theme::ACCENT,
            FileStatus::Failed(_) => theme::FAILED,
            FileStatus::Available(_) => theme::ACCENT,
            FileStatus::NotDownloaded | FileStatus::Findable | FileStatus::Unavailable(_) | FileStatus::Upcoming => theme::WEAK,
        }
    }

    /// Cover badge where most issues have no file (Browse, Pulls, Series). Nothing for that normal case, nor for a
    /// download in flight (the ring button shows it).
    pub fn badge(&self) -> Option<(&'static str, Color32)> {
        match self {
            FileStatus::OnDevice | FileStatus::OnNetwork | FileStatus::Failed(_) => Some((self.badge_text(), self.color())),
            FileStatus::Upcoming => Some((self.badge_text(), theme::SCRIM)),
            _ => None,
        }
    }

    pub fn has_file(&self) -> bool {
        matches!(self, FileStatus::OnDevice | FileStatus::OnNetwork)
    }

    /// Released with no file and nothing moving.
    pub fn wants_download(&self) -> bool {
        matches!(self, FileStatus::NotDownloaded | FileStatus::Findable | FileStatus::Available(_) | FileStatus::Unavailable(_) | FileStatus::Failed(_))
    }

    /// Worth a search: never looked up, or the last try failed.
    pub fn wants_find(&self) -> bool {
        matches!(self, FileStatus::Findable | FileStatus::Failed(_))
    }

    /// A line under the row: why it failed or isn't on the download site.
    pub fn error(&self) -> Option<&str> {
        match self {
            FileStatus::Failed(e) | FileStatus::Unavailable(e) => Some(e),
            _ => None,
        }
    }
}

/// The file first, then the download (or the search before it), then whether the issue is out yet.
pub(crate) fn file_status(hit: Option<&Hit>, dl: Option<&DlState>, searching: bool, upcoming: bool) -> FileStatus {
    match (hit, dl) {
        (Some(h), _) if h.streamed => FileStatus::OnNetwork,
        (Some(_), _) => FileStatus::OnDevice,
        (None, Some(DlState::Running(d, t))) => FileStatus::Downloading(if *t > 0 { *d as f32 / *t as f32 } else { 0.0 }),
        (None, Some(DlState::Queued)) => FileStatus::Queued,
        _ if searching => FileStatus::Queued,
        (None, Some(DlState::Failed(e))) => FileStatus::Failed(e.clone()),
        _ if upcoming => FileStatus::Upcoming,
        _ => FileStatus::NotDownloaded,
    }
}

pub fn read_status(c: &Comic) -> ReadStatus {
    if c.read {
        ReadStatus::Read
    } else if c.last_page > 0 && c.page_count > 0 {
        ReadStatus::Reading((c.last_page + 1) as f32 / c.page_count as f32)
    } else {
        ReadStatus::Unread
    }
}

/// The comic an issue resolved to.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Hit {
    pub comic: i64,
    pub streamed: bool,
    pub read: ReadStatus,
    /// Tracker series the comic's series is linked to.
    metron_series: Option<i64>,
    /// Release year in the file name ("TMNT (2024) 001 (2024).cbr"): tells runs of one name apart.
    year: Option<i64>,
}

/// Which library comic is this issue: by tracker issue, by site download (source key), or by series name and number.
#[derive(Default)]
pub struct Matcher {
    by_issue: HashMap<i64, Hit>,
    by_series_num: HashMap<(i64, String), Hit>,
    by_key: HashMap<String, Hit>,
    by_name: HashMap<(String, String), Vec<Hit>>,
    by_series: HashMap<String, Hit>,
    /// Tracker issues marked owned or read by hand: read.
    marked: HashMap<i64, bool>,
}

/// The file's release year (if known) within a year of the issue's (if known).
fn near(h: &Hit, year: Option<i32>) -> bool {
    h.year.zip(year).is_none_or(|(f, y)| (f - y as i64).abs() <= 1)
}

/// Keep the hit with a file on this device over one on a network folder.
fn put<K: std::hash::Hash + Eq>(map: &mut HashMap<K, Hit>, k: K, hit: Hit) {
    let e = map.entry(k).or_insert(hit);
    if e.streamed && !hit.streamed {
        *e = hit;
    }
}

fn best<'a>(hits: impl Iterator<Item = &'a Hit>) -> Option<Hit> {
    hits.min_by_key(|h| h.streamed).copied()
}

impl Matcher {
    /// From library comics and the tracker issues marked by hand (`marked`: issue id, read).
    pub fn build(comics: &[Comic], marked: &[(i64, bool)]) -> Matcher {
        let mut m = Matcher { marked: marked.iter().copied().collect(), ..Default::default() };
        for c in comics {
            let file = c.path.rsplit(['/', '\\']).next().unwrap_or_default();
            let hit = Hit { comic: c.id, streamed: c.streamed(), read: read_status(c), metron_series: c.series_metron_id, year: crate::sources::title_year(file) };
            if let Some(id) = c.metron_issue_id {
                put(&mut m.by_issue, id, hit);
            }
            if !c.source_key.is_empty() {
                put(&mut m.by_key, c.source_key.clone(), hit);
            }
            if let Some(sid) = c.series_metron_id
                && !c.number.is_empty()
            {
                put(&mut m.by_series_num, (sid, norm_number(&c.number)), hit);
            }
            let series = norm_series(&c.series);
            if series.is_empty() {
                continue;
            }
            if !c.number.is_empty() {
                m.by_name.entry((series.clone(), norm_number(&c.number))).or_default().push(hit);
            }
            put(&mut m.by_series, series, hit);
        }
        m
    }

    /// By series name and number. With `metron_series`, comics linked to another tracker series don't count; with
    /// `year` (the issue's release year), nor do files released years apart (another run of the same name).
    fn by_name(&self, series: &str, number: &str, metron_series: Option<i64>, year: Option<i32>) -> Option<Hit> {
        if number.is_empty() {
            return None;
        }
        let hits = self.by_name.get(&(norm_series(series), norm_number(number)))?;
        best(hits.iter().filter(|h| {
            (metron_series.is_none() || h.metron_series.is_none() || h.metron_series == metron_series)
                && near(h, year)
        }))
    }

    /// A Browse card for one post ("Saga #7 (2026)").
    pub fn title(&self, post_title: &str) -> Option<Hit> {
        let (series, number) = split_title(post_title);
        self.by_name(&series, &number, None, None)
    }

    /// A Browse card for a whole series: any comic of it.
    pub fn series(&self, name: &str) -> Option<Hit> {
        self.by_series.get(&norm_series(name)).copied()
    }

    /// One issue of a site post: downloaded from it, else the same series and number. Manga chapters only by
    /// download (chapter and volume numbers overlap).
    pub fn post_issue(&self, s: &SeriesInfo, issue: &Issue) -> Option<Hit> {
        self.by_key.get(&format!("{}:{}", s.source, issue.id)).copied().or_else(|| {
            if s.source == "weebcentral" {
                None
            } else if issue.number.is_empty() {
                self.title(&issue.title)
            } else {
                self.by_name(&s.title, &issue.number, None, None)
            }
        })
    }

    /// A tracker issue: linked to it, the same number in a linked series, else the same series name and number.
    /// A comic file released years from the issue is never it, even when linked (a wrong match made the link).
    pub fn issue(&self, is: &MIssue) -> Option<Hit> {
        if crate::anilist::is_manga(is.id) {
            return self.by_issue.get(&is.id).or_else(|| self.by_series_num.get(&(is.series_id, norm_number(&is.number)))).copied();
        }
        let year = is.year();
        [self.by_issue.get(&is.id), self.by_series_num.get(&(is.series_id, norm_number(&is.number)))]
            .into_iter()
            .flatten()
            .find(|h| near(h, year))
            .copied()
            .or_else(|| self.by_name(&is.series_name, &is.number, Some(is.series_id), year))
    }

    /// Read from the comic, else as marked by hand.
    pub fn read(&self, is: &MIssue) -> ReadStatus {
        match self.issue(is) {
            Some(h) => h.read,
            None if self.marked.get(&is.id) == Some(&true) => ReadStatus::Read,
            None => ReadStatus::Unread,
        }
    }

    /// Marked owned or read by hand: auto-download leaves it alone.
    pub fn marked(&self, issue_id: i64) -> bool {
        self.marked.contains_key(&issue_id)
    }
}

/// An issue as shown on a card or row.
pub struct Status {
    pub file: FileStatus,
    pub read: ReadStatus,
    /// The comic Read opens.
    pub comic: Option<i64>,
}

impl Status {
    fn new(hit: Option<Hit>, file: FileStatus, read: Option<ReadStatus>) -> Status {
        Status { file, read: read.or(hit.map(|h| h.read)).unwrap_or(ReadStatus::Unread), comic: hit.map(|h| h.comic) }
    }
}

impl App {
    /// A tracker issue (Pulls cards and rows, Series rows, lists, the want list).
    pub(crate) fn tracker_status(&self, is: &MIssue) -> Status {
        let hit = self.matcher.issue(is);
        let dl = self.issue_dl(is.id);
        let upcoming = is.store_date.is_empty() || is.store_date > crate::metron::Date::today().to_string();
        let file = match file_status(hit.as_ref(), dl.as_ref().map(|d| &d.1), self.pulls.finding.contains(&is.id), upcoming) {
            FileStatus::NotDownloaded => self.lookup_status(is),
            f => f,
        };
        Status::new(hit, file, Some(self.matcher.read(is)))
    }

    /// A Browse card for one post.
    pub(crate) fn listing_status(&self, item: &Listing) -> Status {
        let hit = self.matcher.title(&item.title);
        let dl = self.downloads.iter().rev().find(|e| e.series.url == item.url).map(|e| &e.state);
        Status::new(hit, file_status(hit.as_ref(), dl, self.browse.finding.contains(&item.url), false), None)
    }

    /// One issue row of a site post.
    pub(crate) fn post_status(&self, s: &SeriesInfo, issue: &Issue) -> Status {
        let hit = self.matcher.post_issue(s, issue);
        Status::new(hit, file_status(hit.as_ref(), self.dl_state(&crate::dl_key(s, issue)), false, false), None)
    }

    /// Stop a tracker issue's GetComics search or its download.
    pub(crate) fn cancel_issue(&mut self, issue_id: i64) {
        self.pulls.finding.remove(&issue_id);
        if let Some((key, _)) = self.issue_dl(issue_id) {
            self.cancel_download(&key);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn saga7(metron: Option<(i64, i64)>) -> Comic {
        Comic {
            id: 1,
            series: "Saga".into(),
            number: "7".into(),
            path: "C:/Comics/Saga/Saga 007.cbz".into(),
            source_key: "getcomics:77".into(),
            metron_issue_id: metron.map(|m| m.1),
            series_metron_id: metron.map(|m| m.0),
            ..Default::default()
        }
    }

    fn status(hit: Option<Hit>) -> FileStatus {
        file_status(hit.as_ref(), None, false, false)
    }

    #[test]
    fn a_browse_download_is_on_device_everywhere() {
        let post = SeriesInfo { source: "getcomics".into(), title: "Saga".into(), ..Default::default() };
        let issue = Issue { id: "77".into(), title: "Saga #7 (2026)".into(), number: "7".into(), ..Default::default() };
        let tracker = MIssue { id: 500, series_id: 9, series_name: "Saga".into(), number: "007".into(), ..Default::default() };
        for linked in [None, Some((9, 500))] {
            let m = Matcher::build(&[saga7(linked)], &[]);
            assert_eq!(status(m.title("Saga #7 (2026)")), FileStatus::OnDevice, "Browse card, linked {linked:?}");
            assert_eq!(status(m.post_issue(&post, &issue)), FileStatus::OnDevice, "post row, linked {linked:?}");
            assert_eq!(status(m.issue(&tracker)), FileStatus::OnDevice, "tracker issue, linked {linked:?}");
            assert_eq!(m.issue(&tracker).map(|h| h.comic), Some(1));
        }
        // Another post of the same issue, and nothing else.
        let m = Matcher::build(&[saga7(None)], &[]);
        assert_eq!(status(m.post_issue(&post, &Issue { id: "78".into(), number: "7".into(), ..Default::default() })), FileStatus::OnDevice);
        assert_eq!(status(m.title("Saga #8 (2026)")), FileStatus::NotDownloaded);
        assert_eq!(status(m.post_issue(&post, &Issue { id: "79".into(), number: "8".into(), ..Default::default() })), FileStatus::NotDownloaded);
        // Linked to another run of the same name: not this issue.
        let m = Matcher::build(&[saga7(Some((4, 400)))], &[]);
        assert_eq!(status(m.issue(&tracker)), FileStatus::NotDownloaded);
    }

    #[test]
    fn tracker_issue_by_link_or_series_number() {
        let comics = vec![
            Comic { id: 1, number: "001".into(), series_metron_id: Some(7), ..Default::default() },
            Comic { id: 2, read: true, metron_issue_id: Some(99), ..Default::default() },
        ];
        let m = Matcher::build(&comics, &[]);
        let issue = |id, series_id, number: &str| MIssue { id, series_id, number: number.into(), ..Default::default() };
        assert_eq!(m.issue(&issue(5, 7, "1")).map(|h| h.comic), Some(1), "same number in linked series");
        assert_eq!(m.issue(&issue(99, 3, "4")).map(|h| (h.comic, h.read)), Some((2, ReadStatus::Read)), "direct link");
        assert_eq!(m.issue(&issue(6, 7, "2")), None);
        assert_eq!(m.issue(&issue(5, 8, "1")), None, "other series");
    }

    #[test]
    fn a_network_comic_is_on_network() {
        let url = "smb://nas/comics/Saga 007.cbz";
        let m = Matcher::build(&[Comic { path: url.into(), remote: url.into(), source_key: String::new(), ..saga7(None) }], &[]);
        let tracker = MIssue { id: 500, series_id: 9, series_name: "Saga".into(), number: "7".into(), ..Default::default() };
        assert_eq!(status(m.title("Saga #7 (2026)")), FileStatus::OnNetwork);
        assert_eq!(status(m.issue(&tracker)), FileStatus::OnNetwork);
        assert_eq!(status(m.series("Saga")), FileStatus::OnNetwork);
    }

    #[test]
    fn a_namesake_run_is_not_this_issue() {
        let path = "C:/Comics/TMNT/Teenage Mutant Ninja Turtles (2024) 001 (2024) (digital).cbr";
        let m = Matcher::build(&[Comic { id: 7, series: "Teenage Mutant Ninja Turtles".into(), number: "1".into(), path: path.into(), ..Default::default() }], &[]);
        let is = |store: &str| MIssue { id: 1, series_id: 9, series_name: "Teenage Mutant Ninja Turtles".into(), number: "1".into(), store_date: store.into(), ..Default::default() };
        assert_eq!(status(m.issue(&is("2011-08-24"))), FileStatus::NotDownloaded, "2011 run");
        assert_eq!(status(m.issue(&is("2024-07-10"))), FileStatus::OnDevice, "2024 run");
        assert_eq!(status(m.issue(&is(""))), FileStatus::OnDevice, "undated issue");
        // Linked to the 2011 run (and its #1) by a wrong download: still not the 2011 issue.
        let linked = Comic { id: 7, series: "Teenage Mutant Ninja Turtles".into(), number: "1".into(), path: path.into(), series_metron_id: Some(9), metron_issue_id: Some(1), ..Default::default() };
        let m = Matcher::build(&[linked], &[]);
        assert_eq!(status(m.issue(&is("2011-08-24"))), FileStatus::NotDownloaded, "linked to the wrong run");
    }

    #[test]
    fn marked_by_hand_is_not_a_file() {
        let m = Matcher::build(&[], &[(600, true), (601, false)]);
        let is = |id| MIssue { id, series_id: 9, series_name: "Saga".into(), number: "1".into(), ..Default::default() };
        assert_eq!(status(m.issue(&is(600))), FileStatus::NotDownloaded, "read by hand");
        assert_eq!(m.read(&is(600)), ReadStatus::Read);
        assert_eq!(status(m.issue(&is(601))), FileStatus::NotDownloaded, "own a copy");
        assert!(m.marked(601) && !m.marked(602));
    }

    #[test]
    fn downloads_show_until_the_file_is_there() {
        let hit = Matcher::build(&[saga7(None)], &[]).title("Saga #7");
        assert_eq!(file_status(None, Some(&DlState::Running(1, 4)), false, false), FileStatus::Downloading(0.25));
        assert_eq!(file_status(None, None, true, false), FileStatus::Queued);
        assert_eq!(file_status(None, Some(&DlState::Failed("x".into())), false, true), FileStatus::Failed("x".into()));
        assert_eq!(file_status(None, Some(&DlState::Done), false, true), FileStatus::Upcoming);
        assert_eq!(file_status(hit.as_ref(), Some(&DlState::Failed("x".into())), false, false), FileStatus::OnDevice);
    }

    #[test]
    fn download_count_takes_not_downloaded_and_failed() {
        let all = [
            FileStatus::OnDevice,
            FileStatus::OnNetwork,
            FileStatus::Queued,
            FileStatus::Downloading(0.5),
            FileStatus::Failed("x".into()),
            FileStatus::NotDownloaded,
            FileStatus::Upcoming,
        ];
        let picked: Vec<_> = all.iter().filter(|s| s.wants_download()).cloned().collect();
        assert_eq!(picked, [FileStatus::Failed("x".into()), FileStatus::NotDownloaded]);
    }
}

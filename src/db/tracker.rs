//! Tracker tables: Metron cache, pull list, marks (rating / note / want), custom lists.

use super::{now, Db};
use crate::metron::{IssueDetail, MIssue, MSeries};
use rusqlite::{params, OptionalExtension, Row};

/// Rating (0 = none, 1-5), note and want flag for a comic, Metron issue or Metron series.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Mark {
    pub rating: u8,
    pub note: String,
    pub want: bool,
    /// Owned outside the library (a paper copy, another app); issues only.
    pub owned: bool,
    /// Read, marked by hand; issues only (library comics keep their own read state).
    pub read: bool,
}

/// One entry of a custom list: `kind` is "comic" (local comic id) or "issue" (Metron issue id).
#[derive(Clone, Debug, PartialEq)]
pub struct ListItem {
    pub position: i64,
    pub kind: String,
    pub reference: i64,
}

const ISSUE_COLS: &str = "i.id, i.series_id, COALESCE(s.name, ''), COALESCE(s.volume, 0), COALESCE(s.year_began, 0),
                          i.number, i.title, i.store_date, i.cover_date, i.image";

fn issue_row(r: &Row) -> rusqlite::Result<MIssue> {
    Ok(MIssue {
        id: r.get(0)?,
        series_id: r.get(1)?,
        series_name: r.get(2)?,
        volume: r.get(3)?,
        year_began: r.get(4)?,
        number: r.get(5)?,
        title: r.get(6)?,
        store_date: r.get(7)?,
        cover_date: r.get(8)?,
        image: r.get(9)?,
    })
}

fn series_row(r: &Row) -> rusqlite::Result<MSeries> {
    Ok(MSeries {
        id: r.get(0)?,
        name: r.get(1)?,
        volume: r.get(2)?,
        year_began: r.get(3)?,
        year_end: r.get(4)?,
        publisher: r.get(5)?,
        issue_count: r.get(6)?,
        description: r.get(7)?,
        genres: r.get(8)?,
    })
}

const SERIES_COLS: &str = "id, name, volume, year_began, year_end, publisher, issue_count, description, genres";

impl Db {
    // ---- Metron cache -------------------------------------------------------------------

    /// Cache issues (and the basic series info they carry) from any Metron list response.
    pub fn cache_issues(&self, issues: &[MIssue]) {
        let Ok(tx) = self.0.unchecked_transaction() else { return };
        for is in issues {
            if !is.series_name.is_empty() {
                let _ = tx.execute(
                    "INSERT INTO metron_series(id, name, volume, year_began) VALUES (?1, ?2, ?3, ?4)
                     ON CONFLICT(id) DO UPDATE SET name=excluded.name, volume=excluded.volume, year_began=excluded.year_began",
                    params![is.series_id, is.series_name, is.volume, is.year_began],
                );
            }
            let _ = tx.execute(
                "INSERT OR REPLACE INTO metron_issues(id, series_id, number, title, store_date, cover_date, image)
                 VALUES (?,?,?,?,?,?,?)",
                params![is.id, is.series_id, is.number, is.title, is.store_date, is.cover_date, is.image],
            );
        }
        let _ = tx.commit();
    }

    pub fn cache_series(&self, s: &MSeries, issues: &[MIssue]) {
        let _ = self.0.execute(
            "INSERT INTO metron_series(id, name, volume, year_began, year_end, publisher, issue_count, description, genres, fetched_at, issues_fetched_at)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?10)
             ON CONFLICT(id) DO UPDATE SET name=excluded.name, volume=excluded.volume, year_began=excluded.year_began,
                year_end=excluded.year_end, publisher=excluded.publisher, issue_count=excluded.issue_count,
                description=excluded.description, genres=excluded.genres, fetched_at=excluded.fetched_at,
                issues_fetched_at=excluded.issues_fetched_at",
            params![s.id, s.name, s.volume, s.year_began, s.year_end, s.publisher, s.issue_count, s.description, s.genres, now()],
        );
        self.cache_issues(issues);
    }

    /// When a week was last fetched (unix seconds).
    pub fn week_fetched(&self, start: &str) -> Option<i64> {
        self.0.query_row("SELECT fetched_at FROM metron_weeks WHERE week_start=?", [start], |r| r.get(0)).optional().ok().flatten()
    }

    pub fn set_week_fetched(&self, start: &str) {
        let _ = self.0.execute("INSERT OR REPLACE INTO metron_weeks(week_start, fetched_at) VALUES (?, ?)", params![start, now()]);
    }

    /// Cached issues with `first <= store_date <= last` (ISO dates compare as text).
    pub fn issues_between(&self, first: &str, last: &str) -> Vec<MIssue> {
        let sql = format!(
            "SELECT {ISSUE_COLS} FROM metron_issues i LEFT JOIN metron_series s ON s.id=i.series_id
             WHERE i.store_date BETWEEN ? AND ? ORDER BY s.name COLLATE NOCASE, i.number"
        );
        self.query(&sql, params![first, last], issue_row)
    }

    pub fn series_info(&self, id: i64) -> Option<(MSeries, i64)> {
        let sql = format!("SELECT {SERIES_COLS}, issues_fetched_at FROM metron_series WHERE id=?");
        self.0.query_row(&sql, [id], |r| Ok((series_row(r)?, r.get(9)?))).optional().ok().flatten()
    }

    pub fn series_issues(&self, series_id: i64) -> Vec<MIssue> {
        let sql = format!(
            "SELECT {ISSUE_COLS} FROM metron_issues i LEFT JOIN metron_series s ON s.id=i.series_id
             WHERE i.series_id=? ORDER BY i.store_date, i.cover_date, i.id"
        );
        let mut v = self.query(&sql, [series_id], issue_row);
        // Within a release date, order by issue number naturally ("2" before "10").
        v.sort_by(|a, b| a.store_date.cmp(&b.store_date).then_with(|| crate::formats::natural_cmp(&a.number, &b.number)));
        v
    }

    pub fn issue(&self, id: i64) -> Option<MIssue> {
        let sql = format!("SELECT {ISSUE_COLS} FROM metron_issues i LEFT JOIN metron_series s ON s.id=i.series_id WHERE i.id=?");
        self.0.query_row(&sql, [id], issue_row).optional().ok().flatten()
    }

    pub(super) fn query<P: rusqlite::Params, T>(&self, sql: &str, p: P, f: impl FnMut(&Row) -> rusqlite::Result<T>) -> Vec<T> {
        let Ok(mut st) = self.0.prepare(sql) else { return vec![] };
        st.query_map(p, f).map(|rows| rows.filter_map(Result::ok).collect()).unwrap_or_default()
    }

    /// Credits lines are stored newline-separated.
    pub fn cache_issue_detail(&self, d: &IssueDetail) {
        let _ = self.0.execute(
            "INSERT OR REPLACE INTO metron_issue_details(id, description, credits, pages, fetched_at) VALUES (?,?,?,?,?)",
            params![d.id, d.description, d.credits.join("
"), d.pages, now()],
        );
    }

    pub fn issue_detail(&self, id: i64) -> Option<IssueDetail> {
        self.0
            .query_row("SELECT description, credits, pages FROM metron_issue_details WHERE id=?", [id], |r| {
                let credits: String = r.get(1)?;
                Ok(IssueDetail {
                    id,
                    description: r.get(0)?,
                    credits: credits.lines().map(String::from).filter(|l| !l.is_empty()).collect(),
                    pages: r.get(2)?,
                })
            })
            .optional()
            .ok()
            .flatten()
    }

    // ---- pull list ----------------------------------------------------------------------

    /// Pulled series ids with their auto-download flag.
    pub fn pulls(&self) -> Vec<(i64, bool)> {
        self.query("SELECT series_id, auto_download FROM pulls ORDER BY added", [], |r| Ok((r.get(0)?, r.get(1)?)))
    }

    pub fn set_pull(&self, series_id: i64, on: bool) {
        let _ = if on {
            self.0.execute("INSERT OR IGNORE INTO pulls(series_id, added) VALUES (?, ?)", params![series_id, now()])
        } else {
            self.0.execute("DELETE FROM pulls WHERE series_id=?", [series_id])
        };
    }

    pub fn set_pull_auto(&self, series_id: i64, auto: bool) {
        let _ = self.0.execute("UPDATE pulls SET auto_download=? WHERE series_id=?", params![auto, series_id]);
    }

    /// Released issues of auto-download pulls in `[first, last]`, not tried since `retry_before`.
    pub fn auto_candidates(&self, first: &str, last: &str, retry_before: i64) -> Vec<MIssue> {
        let sql = format!(
            "SELECT {ISSUE_COLS} FROM metron_issues i LEFT JOIN metron_series s ON s.id=i.series_id
             JOIN pulls p ON p.series_id=i.series_id AND p.auto_download=1
             LEFT JOIN pull_attempts a ON a.issue_id=i.id
             WHERE i.store_date BETWEEN ? AND ? AND (a.last_try IS NULL OR a.last_try < ?)"
        );
        self.query(&sql, params![first, last, retry_before], issue_row)
    }

    /// Released wanted issues (store date on or before `today`) not tried since `retry_before`.
    pub fn wanted_candidates(&self, today: &str, retry_before: i64) -> Vec<MIssue> {
        let sql = format!(
            "SELECT {ISSUE_COLS} FROM metron_issues i LEFT JOIN metron_series s ON s.id=i.series_id
             JOIN marks m ON m.kind='issue' AND m.ref=i.id AND m.want=1
             LEFT JOIN pull_attempts a ON a.issue_id=i.id
             WHERE i.store_date <> '' AND i.store_date <= ? AND (a.last_try IS NULL OR a.last_try < ?)"
        );
        self.query(&sql, params![today, retry_before], issue_row)
    }

    pub fn record_attempt(&self, issue_id: i64) {
        let _ = self.0.execute("INSERT OR REPLACE INTO pull_attempts(issue_id, last_try) VALUES (?, ?)", params![issue_id, now()]);
    }

    /// A comic's file was deleted: auto-download leaves its tracker issue alone (until it is wanted again), and an issue
    /// that was read stays read.
    pub fn forget_file(&self, c: &super::Comic) {
        let by_number = || self.series_issues(c.series_metron_id?).into_iter().find(|i| !i.number.is_empty() && i.number == c.number).map(|i| i.id);
        let Some(id) = c.metron_issue_id.or_else(by_number) else { return };
        let _ = self.0.execute("INSERT OR REPLACE INTO pull_attempts(issue_id, last_try) VALUES (?, ?)", params![id, i64::MAX]);
        if c.read {
            self.set_mark("issue", id, &Mark { read: true, ..self.mark("issue", id) });
        }
    }

    /// Let auto-download try an issue again.
    pub fn clear_attempt(&self, issue_id: i64) {
        let _ = self.0.execute("DELETE FROM pull_attempts WHERE issue_id=?", [issue_id]);
    }

    // ---- marks (rating / note / want) ---------------------------------------------------

    pub fn mark(&self, kind: &str, reference: i64) -> Mark {
        self.0
            .query_row("SELECT rating, note, want, owned, read FROM marks WHERE kind=? AND ref=?", params![kind, reference], |r| {
                Ok(Mark { rating: r.get::<_, i64>(0)?.clamp(0, 5) as u8, note: r.get(1)?, want: r.get(2)?, owned: r.get(3)?, read: r.get(4)? })
            })
            .optional()
            .ok()
            .flatten()
            .unwrap_or_default()
    }

    pub fn set_mark(&self, kind: &str, reference: i64, m: &Mark) {
        let _ = if *m == Mark::default() {
            self.0.execute("DELETE FROM marks WHERE kind=? AND ref=?", params![kind, reference])
        } else {
            self.0.execute(
                "INSERT OR REPLACE INTO marks(kind, ref, rating, note, want, owned, read) VALUES (?,?,?,?,?,?,?)",
                params![kind, reference, m.rating, m.note, m.want, m.owned, m.read],
            )
        };
    }

    /// Metron issues marked owned or read by hand: (issue id, read).
    pub fn marked_issues(&self) -> Vec<(i64, bool)> {
        self.query("SELECT ref, read FROM marks WHERE kind='issue' AND (owned=1 OR read=1)", [], |r| Ok((r.get(0)?, r.get(1)?)))
    }

    /// Ids of wanted Metron issues.
    pub fn wanted(&self) -> Vec<i64> {
        self.query("SELECT ref FROM marks WHERE kind='issue' AND want=1", [], |r| r.get(0))
    }

    // ---- custom lists -------------------------------------------------------------------

    /// (id, name, item count), newest first.
    pub fn lists(&self) -> Vec<(i64, String, i64)> {
        self.query(
            "SELECT l.id, l.name, (SELECT COUNT(*) FROM list_items WHERE list_id=l.id) FROM lists l ORDER BY l.created DESC, l.id DESC",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
    }

    pub fn create_list(&self, name: &str) -> i64 {
        let _ = self.0.execute("INSERT INTO lists(name, created) VALUES (?, ?)", params![name, now()]);
        self.0.last_insert_rowid()
    }

    pub fn rename_list(&self, id: i64, name: &str) {
        let _ = self.0.execute("UPDATE lists SET name=? WHERE id=?", params![name, id]);
    }

    pub fn delete_list(&self, id: i64) {
        let _ = self.0.execute("DELETE FROM list_items WHERE list_id=?", [id]);
        let _ = self.0.execute("DELETE FROM lists WHERE id=?", [id]);
    }

    /// Names of the lists holding this comic or issue.
    pub fn lists_of(&self, kind: &str, reference: i64) -> Vec<String> {
        self.query(
            "SELECT DISTINCT l.name FROM lists l JOIN list_items i ON i.list_id=l.id WHERE i.kind=? AND i.ref=? ORDER BY l.name",
            params![kind, reference],
            |r| r.get(0),
        )
    }

    pub fn list_items(&self, list_id: i64) -> Vec<ListItem> {
        self.query("SELECT position, kind, ref FROM list_items WHERE list_id=? ORDER BY position", [list_id], |r| {
            Ok(ListItem { position: r.get(0)?, kind: r.get(1)?, reference: r.get(2)? })
        })
    }

    /// Append to the end of a list (no-op if already present).
    pub fn add_to_list(&self, list_id: i64, kind: &str, reference: i64) {
        let _ = self.0.execute(
            "INSERT INTO list_items(list_id, position, kind, ref)
             SELECT ?1, COALESCE((SELECT MAX(position) FROM list_items WHERE list_id=?1), 0) + 1, ?2, ?3
             WHERE NOT EXISTS (SELECT 1 FROM list_items WHERE list_id=?1 AND kind=?2 AND ref=?3)",
            params![list_id, kind, reference],
        );
    }

    pub fn remove_from_list(&self, list_id: i64, position: i64) {
        let _ = self.0.execute("DELETE FROM list_items WHERE list_id=? AND position=?", params![list_id, position]);
    }

    /// Swap an item with its neighbour (`up` = towards the start). No-op at the ends.
    pub fn move_in_list(&self, list_id: i64, position: i64, up: bool) {
        let items = self.list_items(list_id);
        let Some(i) = items.iter().position(|it| it.position == position) else { return };
        let j = if up { i.checked_sub(1) } else { Some(i + 1).filter(|&j| j < items.len()) };
        let Some(j) = j else { return };
        let (a, b) = (items[i].position, items[j].position);
        let Ok(tx) = self.0.unchecked_transaction() else { return };
        let _ = tx.execute("UPDATE list_items SET position=-1 WHERE list_id=? AND position=?", params![list_id, a]);
        let _ = tx.execute("UPDATE list_items SET position=? WHERE list_id=? AND position=?", params![a, list_id, b]);
        let _ = tx.execute("UPDATE list_items SET position=? WHERE list_id=? AND position=-1", params![b, list_id]);
        let _ = tx.commit();
    }

    // ---- manga download sources -----------------------------------------------------------

    /// Store each volume's weebcentral chapter ids.
    pub fn set_manga_chapters(&self, volumes: &[crate::anilist::Volume]) {
        let Ok(tx) = self.0.unchecked_transaction() else { return };
        for v in volumes {
            let _ = tx.execute("INSERT OR REPLACE INTO manga_chapters(issue_id, chapters) VALUES (?, ?)", params![v.issue.id, v.chapters.join(",")]);
        }
        let _ = tx.commit();
    }

    /// weebcentral chapter ids of a manga volume (empty: unknown or none available).
    pub fn manga_chapters(&self, issue_id: i64) -> Vec<String> {
        let s: Option<String> = self.0.query_row("SELECT chapters FROM manga_chapters WHERE issue_id=?", [issue_id], |r| r.get(0)).optional().ok().flatten();
        s.unwrap_or_default().split(',').filter(|c| !c.is_empty()).map(String::from).collect()
    }

    pub fn source_link(&self, url: &str) -> Option<i64> {
        self.0.query_row("SELECT series_id FROM source_links WHERE url=?", [url], |r| r.get(0)).optional().ok().flatten()
    }

    /// A weebcentral series linked to this tracker series (the one picked in Browse), if any.
    pub fn weebcentral_link(&self, series_id: i64) -> Option<String> {
        self.0
            .query_row("SELECT url FROM source_links WHERE series_id=? AND url LIKE 'https://weebcentral.com/series/%'", [series_id], |r| r.get(0))
            .optional()
            .ok()
            .flatten()
    }

    pub fn set_source_link(&self, url: &str, series_id: i64) {
        let _ = self.0.execute("INSERT OR REPLACE INTO source_links(url, series_id) VALUES (?, ?)", params![url, series_id]);
    }

    // ---- links between the library and Metron ------------------------------------------

    pub fn link_series(&self, local_series_id: i64, metron_series_id: i64) {
        let _ = self.0.execute("UPDATE series SET metron_id=? WHERE id=?", params![metron_series_id, local_series_id]);
    }

    pub fn link_comic(&self, comic_id: i64, metron_issue_id: i64) {
        let _ = self.0.execute("UPDATE comics SET metron_issue_id=? WHERE id=?", params![metron_issue_id, comic_id]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn issue(id: i64, series_id: i64, number: &str, date: &str) -> MIssue {
        MIssue {
            id,
            series_id,
            series_name: "Saga".into(),
            number: number.into(),
            store_date: date.into(),
            ..Default::default()
        }
    }

    #[test]
    fn cache_and_week_queries() {
        let db = Db::memory().unwrap();
        db.cache_issues(&[issue(1, 7, "10", "2026-11-25"), issue(2, 7, "2", "2026-11-25"), issue(3, 7, "11", "2026-12-02")]);
        let week: Vec<i64> = db.issues_between("2026-11-22", "2026-11-28").iter().map(|i| i.id).collect();
        assert_eq!(week.len(), 2);
        let all: Vec<String> = db.series_issues(7).into_iter().map(|i| i.number).collect();
        assert_eq!(all, ["2", "10", "11"]);
        assert_eq!(db.series_info(7).unwrap().0.name, "Saga");
    }

    #[test]
    fn pulls_and_auto_candidates_respect_attempts() {
        let db = Db::memory().unwrap();
        db.cache_issues(&[issue(1, 7, "1", "2026-11-25"), issue(2, 8, "1", "2026-11-25")]);
        db.set_pull(7, true);
        assert_eq!(db.pulls(), vec![(7, true)]);
        let c: Vec<i64> = db.auto_candidates("2026-11-01", "2026-12-01", now()).iter().map(|i| i.id).collect();
        assert_eq!(c, [1], "only pulled series");
        db.record_attempt(1);
        assert!(db.auto_candidates("2026-11-01", "2026-12-01", now() - 60).is_empty(), "tried recently");
        db.set_pull_auto(7, false);
        assert!(db.auto_candidates("2026-11-01", "2026-12-01", now() + 60).is_empty(), "auto off");
    }

    #[test]
    fn issue_details_round_trip() {
        let db = Db::memory().unwrap();
        let d = IssueDetail { id: 9, description: "x".into(), credits: vec!["Writer: A".into(), "Artist: B".into()], pages: 24 };
        db.cache_issue_detail(&d);
        assert_eq!(db.issue_detail(9), Some(d));
        assert_eq!(db.issue_detail(10), None);
    }

    #[test]
    fn deleted_files_are_not_downloaded_again() {
        let db = Db::memory().unwrap();
        db.cache_issues(&[issue(1, 7, "1", "2026-11-25"), issue(2, 7, "2", "2026-11-25"), issue(3, 7, "3", "2026-11-25")]);
        db.set_pull(7, true);
        let ids = |db: &Db| db.auto_candidates("2026-11-20", "2026-12-01", i64::MAX - 1).iter().map(|i| i.id).collect::<Vec<_>>();
        assert_eq!(ids(&db), [1, 2, 3]);
        db.forget_file(&crate::db::Comic { metron_issue_id: Some(1), read: true, ..Default::default() });
        db.forget_file(&crate::db::Comic { series_metron_id: Some(7), number: "2".into(), ..Default::default() });
        assert_eq!(ids(&db), [3], "linked by issue, and by series and number");
        assert_eq!(db.marked_issues(), [(1, true)], "only the read one stays read");
        db.clear_attempt(1);
        assert_eq!(ids(&db), [1, 3]);
    }

    #[test]
    fn wanted_candidates_are_released_and_not_recently_tried() {
        let db = Db::memory().unwrap();
        db.cache_issues(&[issue(1, 7, "1", "2026-11-25"), issue(2, 7, "2", "2027-01-06"), issue(3, 7, "3", "2026-11-25")]);
        for id in [1, 2] {
            db.set_mark("issue", id, &Mark { want: true, ..Default::default() });
        }
        let ids = |db: &Db, before| db.wanted_candidates("2026-12-01", before).iter().map(|i| i.id).collect::<Vec<_>>();
        assert_eq!(ids(&db, now()), [1], "unreleased #2 and unwanted #3 excluded");
        db.record_attempt(1);
        assert!(ids(&db, now() - 60).is_empty());
    }

    #[test]
    fn manga_chapters_round_trip() {
        let db = Db::memory().unwrap();
        let mut v = crate::anilist::Volume { chapters: vec!["a".into(), "b".into()], ..Default::default() };
        v.issue.id = -7001;
        db.set_manga_chapters(&[v]);
        assert_eq!(db.manga_chapters(-7001), ["a", "b"]);
        assert!(db.manga_chapters(-7002).is_empty());
    }

    #[test]
    fn marks_round_trip_and_clear() {
        let db = Db::memory().unwrap();
        let m = Mark { rating: 4, note: "great".into(), want: true, owned: true, read: false };
        db.set_mark("issue", 5, &m);
        assert_eq!(db.mark("issue", 5), m);
        assert_eq!(db.wanted(), vec![5]);
        assert_eq!(db.marked_issues(), vec![(5, false)], "owned by hand");
        db.set_mark("issue", 5, &Mark::default());
        assert!(db.wanted().is_empty());
    }

    #[test]
    fn list_order_add_move_remove() {
        let db = Db::memory().unwrap();
        let l = db.create_list("Reading order");
        for r in [10, 20, 30] {
            db.add_to_list(l, "issue", r);
        }
        db.add_to_list(l, "issue", 20); // duplicate ignored
        let refs = |db: &Db| db.list_items(l).iter().map(|i| i.reference).collect::<Vec<_>>();
        assert_eq!(refs(&db), [10, 20, 30]);
        let pos30 = db.list_items(l)[2].position;
        db.move_in_list(l, pos30, true);
        assert_eq!(refs(&db), [10, 30, 20]);
        db.move_in_list(l, db.list_items(l)[0].position, true); // already first
        assert_eq!(refs(&db), [10, 30, 20]);
        db.remove_from_list(l, db.list_items(l)[1].position);
        assert_eq!(refs(&db), [10, 20]);
        assert_eq!(db.lists()[0].2, 2);
        db.delete_list(l);
        assert!(db.lists().is_empty());
    }
}

//! SQLite library database. Used only from the UI thread.

use crate::meta::ComicInfo;
use rusqlite::{params, Connection, OptionalExtension};
use std::path::Path;

const MIGRATIONS: &[&str] = &[
    // v1
    "CREATE TABLE series(
        id INTEGER PRIMARY KEY,
        title TEXT NOT NULL,
        source TEXT,
        source_url TEXT UNIQUE,
        publisher TEXT NOT NULL DEFAULT '',
        year TEXT NOT NULL DEFAULT '',
        description TEXT NOT NULL DEFAULT '',
        genres TEXT NOT NULL DEFAULT '',
        cover TEXT NOT NULL DEFAULT '');
     CREATE TABLE comics(
        id INTEGER PRIMARY KEY,
        series_id INTEGER REFERENCES series(id) ON DELETE SET NULL,
        number TEXT NOT NULL DEFAULT '',
        title TEXT NOT NULL,
        path TEXT NOT NULL UNIQUE,
        format TEXT NOT NULL DEFAULT '',
        page_count INTEGER NOT NULL DEFAULT 0,
        last_page INTEGER NOT NULL DEFAULT 0,
        read INTEGER NOT NULL DEFAULT 0,
        added INTEGER NOT NULL,
        read_at INTEGER,
        source_chapter_id TEXT,
        writer TEXT NOT NULL DEFAULT '',
        penciller TEXT NOT NULL DEFAULT '',
        summary TEXT NOT NULL DEFAULT '');
     CREATE INDEX comics_series ON comics(series_id);
     CREATE TABLE settings(key TEXT PRIMARY KEY, value TEXT NOT NULL);",
    // v2: tracker (Metron cache, pulls, marks, lists) and links from the library to Metron.
    "CREATE TABLE metron_series(
        id INTEGER PRIMARY KEY,
        name TEXT NOT NULL,
        volume INTEGER NOT NULL DEFAULT 0,
        year_began INTEGER NOT NULL DEFAULT 0,
        year_end INTEGER NOT NULL DEFAULT 0,
        publisher TEXT NOT NULL DEFAULT '',
        issue_count INTEGER NOT NULL DEFAULT 0,
        description TEXT NOT NULL DEFAULT '',
        genres TEXT NOT NULL DEFAULT '',
        fetched_at INTEGER NOT NULL DEFAULT 0,
        issues_fetched_at INTEGER NOT NULL DEFAULT 0);
     CREATE TABLE metron_issues(
        id INTEGER PRIMARY KEY,
        series_id INTEGER NOT NULL,
        number TEXT NOT NULL DEFAULT '',
        title TEXT NOT NULL DEFAULT '',
        store_date TEXT NOT NULL DEFAULT '',
        cover_date TEXT NOT NULL DEFAULT '',
        image TEXT NOT NULL DEFAULT '');
     CREATE INDEX metron_issues_series ON metron_issues(series_id);
     CREATE INDEX metron_issues_store ON metron_issues(store_date);
     CREATE TABLE metron_weeks(week_start TEXT PRIMARY KEY, fetched_at INTEGER NOT NULL);
     CREATE TABLE pulls(series_id INTEGER PRIMARY KEY, added INTEGER NOT NULL, auto_download INTEGER NOT NULL DEFAULT 1);
     CREATE TABLE marks(
        kind TEXT NOT NULL,
        ref INTEGER NOT NULL,
        rating INTEGER NOT NULL DEFAULT 0,
        note TEXT NOT NULL DEFAULT '',
        want INTEGER NOT NULL DEFAULT 0,
        PRIMARY KEY(kind, ref));
     CREATE TABLE lists(id INTEGER PRIMARY KEY, name TEXT NOT NULL, created INTEGER NOT NULL);
     CREATE TABLE list_items(
        list_id INTEGER NOT NULL REFERENCES lists(id) ON DELETE CASCADE,
        position INTEGER NOT NULL,
        kind TEXT NOT NULL,
        ref INTEGER NOT NULL);
     CREATE TABLE pull_attempts(issue_id INTEGER PRIMARY KEY, last_try INTEGER NOT NULL);
     ALTER TABLE series ADD COLUMN metron_id INTEGER;
     ALTER TABLE comics ADD COLUMN metron_issue_id INTEGER;",
    // v3: per-issue credits and synopsis (Metron issue detail endpoint).
    "CREATE TABLE metron_issue_details(
        id INTEGER PRIMARY KEY,
        description TEXT NOT NULL DEFAULT '',
        credits TEXT NOT NULL DEFAULT '',
        pages INTEGER NOT NULL DEFAULT 0,
        fetched_at INTEGER NOT NULL);",
    // v4: weebcentral chapter ids (comma-separated) of each manga volume (negative tracker id).
    "CREATE TABLE manga_chapters(issue_id INTEGER PRIMARY KEY, chapters TEXT NOT NULL DEFAULT '');",
    // v5: pre-release builds created a different v4 table; replace it.
    "DROP TABLE IF EXISTS manga_links;
     CREATE TABLE IF NOT EXISTS manga_chapters(issue_id INTEGER PRIMARY KEY, chapters TEXT NOT NULL DEFAULT '');",
    // v6: which tracker series a Browse series (by URL) was pulled as.
    "CREATE TABLE source_links(url TEXT PRIMARY KEY, series_id INTEGER NOT NULL);",
    // v7: network library folders; `comics.remote` is the URL of a comic found on one (its `path` until downloaded).
    // ponytail: passwords stored in plain text like the Metron token; use the OS keyring if that matters.
    "CREATE TABLE remote_folders(
        id INTEGER PRIMARY KEY,
        url TEXT NOT NULL UNIQUE,
        username TEXT NOT NULL DEFAULT '',
        password TEXT NOT NULL DEFAULT '');
     ALTER TABLE comics ADD COLUMN remote TEXT;
     CREATE INDEX comics_remote ON comics(remote);",
    // v8: issues marked owned (a copy outside the library) or read by hand.
    "ALTER TABLE marks ADD COLUMN owned INTEGER NOT NULL DEFAULT 0;
     ALTER TABLE marks ADD COLUMN read INTEGER NOT NULL DEFAULT 0;",
    // v9: the download queue and its history; `item` is the JSON of the post (without its issue list) and issue.
    "CREATE TABLE downloads(
        key TEXT PRIMARY KEY,
        item TEXT NOT NULL,
        metron_series INTEGER,
        metron_issue INTEGER,
        state TEXT NOT NULL,
        error TEXT NOT NULL DEFAULT '',
        updated INTEGER NOT NULL);",
    // v10: series added from Metron without comics ("shelved") become pulls with auto-download off; files removed
    // from the library folder that the background scan leaves alone.
    "INSERT OR IGNORE INTO pulls(series_id, added, auto_download)
        SELECT DISTINCT metron_id, CAST(strftime('%s', 'now') AS INTEGER), 0 FROM series s
        WHERE source='metron' AND metron_id IS NOT NULL AND NOT EXISTS (SELECT 1 FROM comics c WHERE c.series_id=s.id);
     DELETE FROM series WHERE source='metron' AND NOT EXISTS (SELECT 1 FROM comics c WHERE c.series_id=series.id);
     CREATE TABLE ignored_paths(path TEXT PRIMARY KEY);",
];

/// A saved download: (key, item JSON, Metron series and issue, state, error).
pub type SavedDownload = (String, String, Option<(i64, i64)>, String, String);

#[derive(Clone, Debug, Default)]
pub struct Comic {
    pub id: i64,
    pub series_id: Option<i64>,
    pub series: String,
    pub number: String,
    pub title: String,
    pub path: String,
    pub format: String,
    pub page_count: usize,
    pub last_page: usize,
    pub read: bool,
    /// When it was added to the library (unix seconds).
    pub added: i64,
    pub read_at: Option<i64>,
    pub writer: String,
    pub penciller: String,
    pub summary: String,
    pub publisher: String,
    pub year: String,
    pub genres: String,
    pub web: String,
    /// Metron issue this comic was downloaded as (or linked to).
    pub metron_issue_id: Option<i64>,
    /// Metron series the comic's series is linked to.
    pub series_metron_id: Option<i64>,
    /// Online source of the comic's series ("getcomics", "weebcentral"), empty for local imports.
    pub source: String,
    /// URL on a network folder; empty for local comics. `path` equals it until the comic is downloaded.
    pub remote: String,
    /// "source:issue id" of the site download it came from; empty otherwise.
    pub source_key: String,
}

impl Comic {
    /// On a network folder and not downloaded: read from the server.
    pub fn streamed(&self) -> bool {
        !self.remote.is_empty() && self.path == self.remote
    }

    pub fn display_title(&self) -> String {
        match (self.series.is_empty(), self.number.is_empty()) {
            (false, false) => format!("{} #{}", self.series, self.number),
            (false, true) if self.title.is_empty() => self.series.clone(),
            _ => self.title.clone(),
        }
    }

    pub fn to_info(&self) -> ComicInfo {
        ComicInfo {
            series: self.series.clone(),
            number: self.number.clone(),
            title: self.title.clone(),
            summary: self.summary.clone(),
            year: self.year.clone(),
            publisher: self.publisher.clone(),
            writer: self.writer.clone(),
            penciller: self.penciller.clone(),
            genre: self.genres.clone(),
            web: self.web.clone(),
            page_count: self.page_count,
        }
    }
}

/// Series-level data from a source, stored alongside downloaded issues.
#[derive(Clone, Debug, Default)]
pub struct SeriesMeta {
    pub title: String,
    pub source: String,
    pub source_url: String,
    pub publisher: String,
    pub year: String,
    pub description: String,
    pub genres: String,
    pub cover: String,
}

pub struct Db(Connection);

mod tracker;

pub fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

impl Db {
    pub fn open(path: &Path) -> rusqlite::Result<Db> {
        Self::init(Connection::open(path)?)
    }

    #[cfg(test)]
    pub fn memory() -> rusqlite::Result<Db> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(conn: Connection) -> rusqlite::Result<Db> {
        // busy_timeout: the downloader thread writes through its own connection. secure_delete: a cleared token or
        // password is overwritten, not left in free pages (and in the library backup, see `backup_to`).
        conn.execute_batch("PRAGMA journal_mode=WAL; PRAGMA foreign_keys=ON; PRAGMA busy_timeout=5000; PRAGMA secure_delete=ON;")?;
        let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        for (i, sql) in MIGRATIONS.iter().enumerate().skip(version as usize) {
            let tx = conn.unchecked_transaction()?;
            tx.execute_batch(sql)?;
            tx.execute_batch(&format!("PRAGMA user_version = {}", i + 1))?;
            tx.commit()?;
        }
        Ok(Db(conn))
    }

    #[cfg_attr(not(target_os = "android"), allow(dead_code))]
    /// Changes so far by this connection plus commits by others (the downloader's): unchanged means nothing to back up.
    pub fn change_count(&self) -> i64 {
        let others: i64 = self.0.query_row("PRAGMA data_version", [], |r| r.get(0)).unwrap_or(0);
        self.0.total_changes() as i64 + others
    }

    #[cfg_attr(not(target_os = "android"), allow(dead_code))]
    /// Copies the whole database to `path` (written beside it, then renamed, so a copy is never half written).
    pub fn backup_to(&self, path: &Path) -> Result<(), String> {
        let tmp = path.with_extension("tmp");
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        self.0.backup(rusqlite::MAIN_DB, &tmp, None::<fn(rusqlite::backup::Progress)>).map_err(|e| e.to_string())?;
        std::fs::rename(&tmp, path).map_err(|e| e.to_string())
    }

    #[cfg_attr(not(target_os = "android"), allow(dead_code))]
    /// Replaces the database's contents with the copy at `path`, then brings its schema up to date.
    pub fn restore_from(&mut self, path: &Path) -> Result<(), String> {
        self.0.restore(rusqlite::MAIN_DB, path, None::<fn(rusqlite::backup::Progress)>).map_err(|e| e.to_string())?;
        let conn = std::mem::replace(&mut self.0, Connection::open_in_memory().map_err(|e| e.to_string())?);
        *self = Self::init(conn).map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn setting(&self, key: &str) -> Option<String> {
        self.0.query_row("SELECT value FROM settings WHERE key=?", [key], |r| r.get(0)).optional().ok().flatten()
    }

    pub fn set_setting(&self, key: &str, value: &str) {
        let _ = self.0.execute("INSERT OR REPLACE INTO settings(key, value) VALUES (?, ?)", [key, value]);
    }

    pub fn comics(&self) -> rusqlite::Result<Vec<Comic>> {
        let mut st = self.0.prepare(
            "SELECT c.id, c.series_id, COALESCE(s.title, ''), c.number, c.title, c.path, c.format, c.page_count,
                    c.last_page, c.read, c.added, c.read_at, c.writer, c.penciller, c.summary,
                    COALESCE(s.publisher, ''), COALESCE(s.year, ''), COALESCE(s.genres, ''), COALESCE(s.source_url, ''),
                    c.metron_issue_id, s.metron_id, COALESCE(s.source, ''), COALESCE(c.remote, ''), COALESCE(c.source_chapter_id, '')
             FROM comics c LEFT JOIN series s ON s.id = c.series_id",
        )?;
        let rows = st.query_map([], |r| {
            Ok(Comic {
                id: r.get(0)?,
                series_id: r.get(1)?,
                series: r.get(2)?,
                number: r.get(3)?,
                title: r.get(4)?,
                path: r.get(5)?,
                format: r.get(6)?,
                page_count: r.get::<_, i64>(7)? as usize,
                last_page: r.get::<_, i64>(8)? as usize,
                read: r.get(9)?,
                added: r.get(10)?,
                read_at: r.get(11)?,
                writer: r.get(12)?,
                penciller: r.get(13)?,
                summary: r.get(14)?,
                publisher: r.get(15)?,
                year: r.get(16)?,
                genres: r.get(17)?,
                web: r.get(18)?,
                metron_issue_id: r.get(19)?,
                series_metron_id: r.get(20)?,
                source: r.get(21)?,
                remote: r.get(22)?,
                source_key: r.get(23)?,
            })
        })?;
        let mut v = rows.collect::<rusqlite::Result<Vec<_>>>()?;
        v.sort_by(|a, b| {
            crate::formats::natural_cmp(&a.series, &b.series)
                .then_with(|| crate::formats::natural_cmp(&a.number, &b.number))
                .then_with(|| crate::formats::natural_cmp(&a.title, &b.title))
        });
        Ok(v)
    }

    /// Decode leftover URL escapes ("Pixar%27s") in comic and series titles. Cheap when nothing matches.
    pub fn repair_escaped_titles(&self) {
        let fix = |table: &str, col: &str| {
            let sql = format!("SELECT id, {col} FROM {table} WHERE {col} LIKE '%\\%__%' ESCAPE '\\'");
            let rows: Vec<(i64, String)> = match self.0.prepare(&sql) {
                Ok(mut st) => st.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).map(|r| r.filter_map(Result::ok).collect()).unwrap_or_default(),
                Err(_) => vec![],
            };
            for (id, text) in rows {
                let decoded = crate::sources::percent_decode(&text);
                if decoded != text {
                    let _ = self.0.execute(&format!("UPDATE {table} SET {col}=? WHERE id=?"), params![decoded, id]);
                }
            }
        };
        fix("comics", "title");
        fix("series", "title");
    }

    /// In the library already, as that path or (downloaded or not) as that network URL.
    pub fn has_path(&self, path: &str) -> bool {
        self.0.query_row("SELECT 1 FROM comics WHERE path=?1 OR remote=?1", [path], |_| Ok(())).optional().ok().flatten().is_some()
    }

    pub fn set_path(&self, id: i64, path: &str) {
        let _ = self.0.execute("UPDATE comics SET path=? WHERE id=?", params![path, id]);
    }

    pub fn set_remote(&self, id: i64, url: &str) {
        let _ = self.0.execute("UPDATE comics SET remote=? WHERE id=?", params![url, id]);
    }

    pub fn remote_folders(&self) -> Vec<crate::remote::Folder> {
        let Ok(mut st) = self.0.prepare("SELECT id, url, username, password FROM remote_folders ORDER BY url") else { return vec![] };
        st.query_map([], |r| Ok(crate::remote::Folder { id: r.get(0)?, url: r.get(1)?, user: r.get(2)?, password: r.get(3)? }))
            .map(|rows| rows.filter_map(Result::ok).collect())
            .unwrap_or_default()
    }

    pub fn add_remote_folder(&self, url: &str, user: &str, password: &str) -> rusqlite::Result<i64> {
        self.0.execute(
            "INSERT INTO remote_folders(url, username, password) VALUES (?1, ?2, ?3)
             ON CONFLICT(url) DO UPDATE SET username=?2, password=?3",
            params![url, user, password],
        )?;
        self.0.query_row("SELECT id FROM remote_folders WHERE url=?", [url], |r| r.get(0))
    }

    /// Forget a network folder and its comics that weren't downloaded (returned, for their covers).
    /// Downloaded ones stay as local comics.
    pub fn remove_remote_folder(&self, id: i64) -> Vec<i64> {
        let Ok(url) = self.0.query_row("SELECT url FROM remote_folders WHERE id=?", [id], |r| r.get::<_, String>(0)) else { return vec![] };
        let prefix = format!("{url}/");
        let ids: Vec<i64> = match self.0.prepare("SELECT id FROM comics WHERE path=remote AND substr(remote, 1, length(?1)) = ?1") {
            Ok(mut st) => st.query_map([&prefix], |r| r.get(0)).map(|r| r.filter_map(Result::ok).collect()).unwrap_or_default(),
            Err(_) => vec![],
        };
        for &c in &ids {
            let _ = self.0.execute("DELETE FROM comics WHERE id=?", [c]);
        }
        let _ = self.0.execute("DELETE FROM remote_folders WHERE id=?", [id]);
        self.drop_empty_series();
        ids
    }

    /// (comic id, series id) of the comic at `path`.
    pub fn comic_by_path(&self, path: &str) -> Option<(i64, Option<i64>)> {
        self.0.query_row("SELECT id, series_id FROM comics WHERE path=?", [path], |r| Ok((r.get(0)?, r.get(1)?))).optional().ok().flatten()
    }

    /// Find a series by source URL (downloads) or, for local imports, by title among local series.
    pub fn upsert_series(&self, s: &SeriesMeta) -> rusqlite::Result<i64> {
        let existing: Option<i64> = if s.source_url.is_empty() {
            self.0
                .query_row("SELECT id FROM series WHERE source_url IS NULL AND title=? COLLATE NOCASE", [&s.title], |r| r.get(0))
                .optional()?
        } else {
            self.0.query_row("SELECT id FROM series WHERE source_url=?", [&s.source_url], |r| r.get(0)).optional()?
        };
        let url = (!s.source_url.is_empty()).then_some(&s.source_url);
        let source = (!s.source.is_empty()).then_some(&s.source);
        if let Some(id) = existing {
            // Only fill blanks: never clobber metadata the user edited.
            self.0.execute(
                "UPDATE series SET
                    publisher = CASE WHEN publisher='' THEN ?2 ELSE publisher END,
                    year = CASE WHEN year='' THEN ?3 ELSE year END,
                    description = CASE WHEN description='' THEN ?4 ELSE description END,
                    genres = CASE WHEN genres='' THEN ?5 ELSE genres END,
                    cover = CASE WHEN cover='' THEN ?6 ELSE cover END
                 WHERE id=?1",
                params![id, s.publisher, s.year, s.description, s.genres, s.cover],
            )?;
            return Ok(id);
        }
        self.0.execute(
            "INSERT INTO series(title, source, source_url, publisher, year, description, genres, cover) VALUES (?,?,?,?,?,?,?,?)",
            params![s.title, source, url, s.publisher, s.year, s.description, s.genres, s.cover],
        )?;
        Ok(self.0.last_insert_rowid())
    }

    /// Library series for a download. Runs of the same name stay apart: the series linked to this tracker run,
    /// else a same-titled one that is unlinked (or this download has no run) and began no later than `year`;
    /// else a new series, titled "Name (year)" when the plain name is taken.
    pub fn download_series(&self, s: &SeriesMeta, metron: Option<i64>, year: Option<i64>) -> rusqlite::Result<i64> {
        if let Some(m) = metron
            && let Some(id) = self.0.query_row("SELECT id FROM series WHERE metron_id=?", [m], |r| r.get(0)).optional()?
        {
            return Ok(id);
        }
        let mut st = self.0.prepare(
            "SELECT id, year FROM series WHERE source_url IS NULL AND (metron_id IS NULL OR ?2 IS NULL)
             AND (title=?1 COLLATE NOCASE OR title LIKE ?1 || ' (%)') ORDER BY id",
        )?;
        let same: Vec<(i64, String)> = st.query_map(params![s.title, metron], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<Result<_, _>>()?;
        let began = |sy: &str| sy.get(..4).and_then(|y| y.parse::<i64>().ok());
        // The run that began closest before this year.
        let best = same.iter().filter(|(_, sy)| !matches!((year, began(sy)), (Some(y), Some(b)) if y < b - 1)).max_by_key(|(_, sy)| began(sy));
        if let Some((id, _)) = best {
            return self.upsert_series(&SeriesMeta { title: self.series_meta(*id).map(|m| m.title).unwrap_or_default(), ..s.clone() });
        }
        let taken: bool = self.0.query_row("SELECT EXISTS(SELECT 1 FROM series WHERE title=? COLLATE NOCASE)", [&s.title], |r| r.get(0))?;
        let title = match year {
            Some(y) if taken => format!("{} ({y})", s.title),
            _ => s.title.clone(),
        };
        self.upsert_series(&SeriesMeta { title, ..s.clone() })
    }

    pub fn add_comic(&self, series_id: Option<i64>, info: &ComicInfo, path: &str, format: &str, chapter_id: Option<&str>) -> rusqlite::Result<i64> {
        self.0.execute(
            "INSERT INTO comics(series_id, number, title, path, format, page_count, added, source_chapter_id, writer, penciller, summary)
             VALUES (?,?,?,?,?,?,?,?,?,?,?)",
            params![series_id, info.number, info.title, path, format, info.page_count as i64, now(), chapter_id, info.writer, info.penciller, info.summary],
        )?;
        Ok(self.0.last_insert_rowid())
    }

    pub fn set_progress(&self, id: i64, page: usize, read: bool) {
        let _ = self.0.execute(
            "UPDATE comics SET last_page=?2, read = MAX(read, ?3), read_at=?4 WHERE id=?1",
            params![id, page as i64, read, now()],
        );
    }

    pub fn set_read(&self, id: i64, read: bool) {
        let _ = self.0.execute(
            "UPDATE comics SET read=?2, last_page = CASE WHEN ?2 THEN last_page ELSE 0 END, read_at=?3 WHERE id=?1",
            params![id, read, now()],
        );
    }

    pub fn set_page_count(&self, id: i64, n: usize) {
        let _ = self.0.execute("UPDATE comics SET page_count=? WHERE id=?", params![n as i64, id]);
    }

    /// Save edited metadata. The comic joins the series with that title (a Metron-linked one first);
    /// only a series this comic has to itself is renamed. Renaming a whole series is `update_series`.
    pub fn update_comic(&self, c: &Comic) -> rusqlite::Result<()> {
        let title = c.series.trim();
        let series_id = if title.is_empty() {
            None
        } else {
            let existing: Option<i64> = self
                .0
                .query_row("SELECT id FROM series WHERE title=? COLLATE NOCASE ORDER BY metron_id IS NULL, id LIMIT 1", [title], |r| r.get(0))
                .optional()?;
            let alone = |id: i64| -> rusqlite::Result<bool> {
                self.0.query_row("SELECT COUNT(*) = 0 FROM comics WHERE series_id=?1 AND id<>?2", params![id, c.id], |r| r.get(0))
            };
            let id = match (existing, c.series_id) {
                (Some(id), _) => id,
                (None, Some(own)) if alone(own)? => {
                    self.0.execute("UPDATE series SET title=?2 WHERE id=?1", params![own, title])?;
                    own
                }
                (None, _) => {
                    self.0.execute("INSERT INTO series(title) VALUES (?)", [title])?;
                    self.0.last_insert_rowid()
                }
            };
            self.0.execute("UPDATE series SET publisher=?2, year=?3, genres=?4 WHERE id=?1", params![id, c.publisher, c.year, c.genres])?;
            Some(id)
        };
        self.0.execute(
            "UPDATE comics SET series_id=?2, number=?3, title=?4, writer=?5, penciller=?6, summary=?7 WHERE id=?1",
            params![c.id, series_id, c.number, c.title, c.writer, c.penciller, c.summary],
        )?;
        self.drop_empty_series();
        Ok(())
    }

    fn drop_empty_series(&self) {
        let _ = self.0.execute("DELETE FROM series WHERE id NOT IN (SELECT DISTINCT series_id FROM comics WHERE series_id IS NOT NULL)", []);
    }

    /// Series-level fields of a library series.
    pub fn series_meta(&self, id: i64) -> Option<SeriesMeta> {
        self.0
            .query_row("SELECT title, publisher, year, description, genres FROM series WHERE id=?", [id], |r| {
                Ok(SeriesMeta { title: r.get(0)?, publisher: r.get(1)?, year: r.get(2)?, description: r.get(3)?, genres: r.get(4)?, ..Default::default() })
            })
            .optional()
            .ok()
            .flatten()
    }

    pub fn update_series(&self, id: i64, s: &SeriesMeta) -> rusqlite::Result<()> {
        self.0.execute(
            "UPDATE series SET title=?2, publisher=?3, year=?4, description=?5, genres=?6 WHERE id=?1",
            params![id, s.title, s.publisher, s.year, s.description, s.genres],
        )?;
        Ok(())
    }

    /// Set writer / artist on every comic of a series (empty values are skipped); `only_empty` keeps credits already there.
    pub fn fill_series_creators(&self, id: i64, writer: &str, artist: &str, only_empty: bool) -> rusqlite::Result<()> {
        for (col, value) in [("writer", writer), ("penciller", artist)] {
            if !value.trim().is_empty() {
                self.0.execute(
                    &format!("UPDATE comics SET {col}=?2 WHERE series_id=?1 AND (?3 = 0 OR {col} = '')"),
                    params![id, value.trim(), only_empty],
                )?;
            }
        }
        Ok(())
    }

    pub fn remove_comic(&self, id: i64) {
        let _ = self.0.execute("DELETE FROM comics WHERE id=?", [id]);
        self.drop_empty_series();
    }

    /// A file removed from the library: the background scan skips it until an explicit Import or Rescan.
    pub fn ignore_path(&self, path: &str) {
        let _ = self.0.execute("INSERT OR IGNORE INTO ignored_paths(path) VALUES (?)", [path]);
    }

    pub fn is_ignored(&self, path: &str) -> bool {
        self.0.query_row("SELECT 1 FROM ignored_paths WHERE path=?", [path], |_| Ok(())).optional().ok().flatten().is_some()
    }

    pub fn unignore(&self, path: &str) {
        let _ = self.0.execute("DELETE FROM ignored_paths WHERE path=?", [path]);
    }

    /// Library comic downloaded from a source issue (key "source:issue id"), if any.
    pub fn comic_by_source_key(&self, key: &str) -> Option<i64> {
        self.0.query_row("SELECT id FROM comics WHERE source_chapter_id=? LIMIT 1", [key], |r| r.get(0)).optional().ok().flatten()
    }

    /// Insert or update a download; the row keeps its place in the list.
    pub fn save_download(&self, d: &SavedDownload) {
        let (key, item, metron, state, error) = d;
        let _ = self.0.execute(
            "INSERT INTO downloads(key, item, metron_series, metron_issue, state, error, updated) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT(key) DO UPDATE SET item=?2, metron_series=?3, metron_issue=?4, state=?5, error=?6, updated=?7",
            params![key, item, metron.map(|m| m.0), metron.map(|m| m.1), state, error, now()],
        );
    }

    pub fn forget_download(&self, key: &str) {
        let _ = self.0.execute("DELETE FROM downloads WHERE key=?", [key]);
    }

    /// Saved downloads, oldest first.
    pub fn saved_downloads(&self) -> Vec<SavedDownload> {
        let Ok(mut st) = self.0.prepare("SELECT key, item, metron_series, metron_issue, state, error FROM downloads ORDER BY rowid") else { return Vec::new() };
        st.query_map([], |r| {
            let metron = match (r.get::<_, Option<i64>>(2)?, r.get::<_, Option<i64>>(3)?) {
                (Some(s), Some(i)) => Some((s, i)),
                _ => None,
            };
            Ok((r.get(0)?, r.get(1)?, metron, r.get(4)?, r.get(5)?))
        })
        .map(|rows| rows.flatten().collect())
        .unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn migrating_v1_to_v2_keeps_comics() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(MIGRATIONS[0]).unwrap();
        conn.execute_batch("PRAGMA user_version = 1;
             INSERT INTO series(title) VALUES ('Saga');
             INSERT INTO comics(series_id, number, title, path, added) VALUES (1, '1', 'Saga #1', 'C:/saga1.cbz', 0);").unwrap();
        let db = Db::init(conn).unwrap();
        let c = &db.comics().unwrap()[0];
        assert_eq!((c.series.as_str(), c.metron_issue_id, c.series_metron_id), ("Saga", None, None));
        let v: i64 = db.0.query_row("PRAGMA user_version", [], |r| r.get(0)).unwrap();
        assert_eq!(v as usize, MIGRATIONS.len());
    }

    #[test]
    fn backup_restores_progress_into_a_fresh_database() {
        let dir = std::env::temp_dir().join(format!("panelpeeper_backup_{}", std::process::id()));
        let backup = dir.join("library.db");
        let db = Db::memory().unwrap();
        db.0.execute_batch("INSERT INTO comics(title, path, added) VALUES ('Saga #1', 'C:/saga1.cbz', 0);").unwrap();
        let id = db.comics().unwrap()[0].id;
        db.set_progress(id, 7, false);
        db.set_setting("last_state", "Reader|1");
        db.backup_to(&backup).unwrap();
        db.set_progress(id, 9, false);
        db.backup_to(&backup).unwrap(); // over an earlier copy

        let mut fresh = Db::memory().unwrap();
        fresh.restore_from(&backup).unwrap();
        assert_eq!(fresh.comics().unwrap()[0].last_page, 9);
        assert_eq!(fresh.setting("last_state").as_deref(), Some("Reader|1"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn shelved_series_become_pulls() {
        let conn = Connection::open_in_memory().unwrap();
        for sql in &MIGRATIONS[..9] {
            conn.execute_batch(sql).unwrap();
        }
        conn.execute_batch(
            "PRAGMA user_version = 9;
             INSERT INTO series(id, title, source, metron_id) VALUES (1, 'Shelved', 'metron', 5), (2, 'Pulled', 'metron', 6), (3, 'Has comics', 'metron', 7);
             INSERT INTO pulls(series_id, added, auto_download) VALUES (6, 1, 1);
             INSERT INTO comics(series_id, title, path, added) VALUES (3, 'Has comics #1', 'C:/h1.cbz', 0);",
        )
        .unwrap();
        let db = Db::init(conn).unwrap();
        assert_eq!(db.pulls(), vec![(6, true), (5, false)], "shelved series pulled with auto-download off; existing pull kept as is");
        let left: Vec<i64> = db.query("SELECT id FROM series ORDER BY id", [], |r| r.get(0));
        assert_eq!(left, [3], "only the series with comics stays");
    }

    #[test]
    fn removed_library_files_stay_out_of_the_scan_until_imported() {
        let db = Db::memory().unwrap();
        let (kept, removed) = (std::path::PathBuf::from("C:/Comics/a.cbz"), std::path::PathBuf::from("C:/Comics/b.cbz"));
        db.ignore_path(&removed.to_string_lossy());
        assert_eq!(crate::unseen_books(&db, vec![kept.clone(), removed.clone()]), std::slice::from_ref(&kept));
        db.unignore(&removed.to_string_lossy()); // what Import and Rescan do for the paths they cover
        assert_eq!(crate::unseen_books(&db, vec![kept.clone(), removed.clone()]), [kept, removed]);
    }

    #[test]
    fn escaped_titles_are_repaired() {
        let db = Db::memory().unwrap();
        let info = ComicInfo { title: "Disney and Pixar%27s Cars".into(), ..Default::default() };
        let sid = db.upsert_series(&SeriesMeta { title: "Pixar%27s".into(), ..Default::default() }).unwrap();
        db.add_comic(Some(sid), &info, "C:/x.cbz", "cbz", None).unwrap();
        db.add_comic(None, &ComicInfo { title: "100% Pure".into(), ..Default::default() }, "C:/y.cbz", "cbz", None).unwrap();
        db.repair_escaped_titles();
        let titles: Vec<String> = db.comics().unwrap().into_iter().map(|c| c.title).collect();
        assert!(titles.contains(&"Disney and Pixar's Cars".to_string()));
        assert!(titles.contains(&"100% Pure".to_string()), "a lone % is left alone");
        assert_eq!(db.comics().unwrap().iter().find(|c| c.series_id == Some(sid)).unwrap().series, "Pixar's");
    }

    #[test]
    fn migrate_is_idempotent_and_versioned() {
        let path = std::env::temp_dir().join("comicreader_db_test.db");
        let _ = std::fs::remove_file(&path);
        drop(Db::open(&path).unwrap());
        let db = Db::open(&path).unwrap(); // second open runs no migrations
        let v: i64 = db.0.query_row("PRAGMA user_version", [], |r| r.get(0)).unwrap();
        assert_eq!(v as usize, MIGRATIONS.len());
    }

    #[test]
    fn series_edit_fills_missing_creators() {
        let db = Db::memory().unwrap();
        let sid = db.upsert_series(&SeriesMeta { title: "Saga".into(), ..Default::default() }).unwrap();
        let credited = ComicInfo { title: "Saga #1".into(), writer: "Brian K. Vaughan".into(), ..Default::default() };
        db.add_comic(Some(sid), &credited, "C:/s1.cbz", "cbz", None).unwrap();
        db.add_comic(Some(sid), &ComicInfo { title: "Saga #2".into(), ..Default::default() }, "C:/s2.cbz", "cbz", None).unwrap();
        db.update_series(sid, &SeriesMeta { title: "Saga".into(), publisher: "Image".into(), description: "Space opera.".into(), ..Default::default() }).unwrap();
        db.fill_series_creators(sid, "BKV", "Fiona Staples", true).unwrap();
        let comics = db.comics().unwrap();
        let by_title = |t: &str| comics.iter().find(|c| c.title == t).unwrap().clone();
        assert_eq!((by_title("Saga #1").writer.as_str(), by_title("Saga #2").writer.as_str()), ("Brian K. Vaughan", "BKV"), "only empty writers filled");
        assert_eq!(by_title("Saga #1").penciller, "Fiona Staples");
        assert_eq!(db.series_meta(sid).unwrap().description, "Space opera.");
        db.fill_series_creators(sid, "BKV", "", false).unwrap();
        assert_eq!(db.comics().unwrap().iter().filter(|c| c.writer == "BKV").count(), 2, "overwrite when asked");
    }

    #[test]
    fn downloads_of_runs_with_one_name_stay_apart() {
        let db = Db::memory().unwrap();
        let meta = SeriesMeta { title: "Teenage Mutant Ninja Turtles".into(), source: "getcomics".into(), ..Default::default() };
        let new_run = db.download_series(&SeriesMeta { year: "2024".into(), ..meta.clone() }, None, Some(2024)).unwrap();
        assert_eq!(db.download_series(&meta, None, Some(2026)).unwrap(), new_run, "a later issue of the same run");
        let old_run = db.download_series(&SeriesMeta { year: "2011".into(), ..meta.clone() }, Some(5785), Some(2011)).unwrap();
        assert_ne!(old_run, new_run, "a run that began years before is another series");
        assert_eq!(db.series_meta(old_run).unwrap().title, "Teenage Mutant Ninja Turtles (2011)");
        db.link_series(old_run, 5785);
        assert_eq!(db.download_series(&meta, Some(5785), Some(2011)).unwrap(), old_run, "found by its tracker run");
        assert_eq!(db.download_series(&meta, None, Some(2013)).unwrap(), old_run, "unlinked: the run that began closest before");
    }

    #[test]
    fn editing_series_joins_the_linked_series() {
        let db = Db::memory().unwrap();
        let linked = db.upsert_series(&SeriesMeta { title: "Teenage Mutant Ninja Turtles".into(), source: "getcomics".into(), ..Default::default() }).unwrap();
        db.link_series(linked, 42);
        db.add_comic(Some(linked), &ComicInfo { number: "2".into(), title: "TMNT #2".into(), ..Default::default() }, "C:/t2.cbz", "cbz", None).unwrap();
        // A file imported from disk lands in its own series, whatever its file name said.
        let own = db.upsert_series(&SeriesMeta { title: "TMNT".into(), ..Default::default() }).unwrap();
        let id = db.add_comic(Some(own), &ComicInfo { number: "1".into(), title: "TMNT 001".into(), ..Default::default() }, "C:/t1.cbr", "cbr", None).unwrap();

        let mut c = db.comics().unwrap().into_iter().find(|c| c.id == id).unwrap();
        c.series = "teenage mutant ninja turtles".into();
        db.update_comic(&c).unwrap();

        let c = db.comics().unwrap().into_iter().find(|c| c.id == id).unwrap();
        assert_eq!((c.series_id, c.series_metron_id), (Some(linked), Some(42)), "moved into the linked series");
        assert!(db.series_meta(own).is_none(), "the emptied series is removed");
    }

    #[test]
    fn editing_series_of_a_shared_series_moves_only_that_comic() {
        let db = Db::memory().unwrap();
        let sid = db.upsert_series(&SeriesMeta { title: "Saga".into(), ..Default::default() }).unwrap();
        let a = db.add_comic(Some(sid), &ComicInfo { title: "Saga #1".into(), ..Default::default() }, "C:/a.cbz", "cbz", None).unwrap();
        db.add_comic(Some(sid), &ComicInfo { title: "Saga #2".into(), ..Default::default() }, "C:/b.cbz", "cbz", None).unwrap();
        let mut c = db.comics().unwrap().into_iter().find(|c| c.id == a).unwrap();
        c.series = "Paper Girls".into();
        db.update_comic(&c).unwrap();
        let series: Vec<String> = db.comics().unwrap().into_iter().map(|c| c.series).collect();
        assert_eq!(series, ["Paper Girls", "Saga"]);
        // Alone in its series now: a rename keeps the row.
        let mut c = db.comics().unwrap().into_iter().find(|c| c.id == a).unwrap();
        let before = c.series_id;
        c.series = "Paper Girls (2015)".into();
        db.update_comic(&c).unwrap();
        assert_eq!(db.comics().unwrap().into_iter().find(|c| c.id == a).unwrap().series_id, before);
    }

    #[test]
    fn progress_and_series_flow() {
        let db = Db::memory().unwrap();
        let meta = SeriesMeta { title: "Saga".into(), source_url: "https://x/1-saga.html".into(), ..Default::default() };
        let sid = db.upsert_series(&meta).unwrap();
        assert_eq!(db.upsert_series(&meta).unwrap(), sid);
        let info = ComicInfo { number: "2".into(), title: "Saga #2".into(), page_count: 20, ..Default::default() };
        let id = db.add_comic(Some(sid), &info, "C:/c/saga2.cbz", "cbz", Some("getcomics:77")).unwrap();
        db.set_progress(id, 19, true);
        db.set_progress(id, 3, false); // re-reading keeps it marked read
        let c = &db.comics().unwrap()[0];
        assert_eq!((c.series.as_str(), c.last_page, c.read), ("Saga", 3, true));
        assert_eq!(db.comic_by_source_key("getcomics:77"), Some(id));
        db.remove_comic(id);
        assert!(db.comics().unwrap().is_empty());
        let n: i64 = db.0.query_row("SELECT COUNT(*) FROM series", [], |r| r.get(0)).unwrap();
        assert_eq!(n, 0);
    }

    #[test]
    fn removing_a_network_folder_keeps_downloaded_comics() {
        let db = Db::memory().unwrap();
        let fid = db.add_remote_folder("smb://nas/comics", "me", "pw").unwrap();
        db.add_remote_folder("smb://nas/comics2", "", "").unwrap();
        let add = |url: &str| {
            let id = db.add_comic(None, &ComicInfo { title: url.into(), ..Default::default() }, url, "cbz", None).unwrap();
            db.set_remote(id, url);
            id
        };
        let streamed = add("smb://nas/comics/a.cbz");
        let downloaded = add("smb://nas/comics/b.cbz");
        db.set_path(downloaded, "C:/Comics/comics/b.cbz");
        let other = add("smb://nas/comics2/c.cbz");
        assert!(db.has_path("smb://nas/comics/b.cbz"), "a downloaded comic is still known by its URL");
        assert_eq!(db.remove_remote_folder(fid), vec![streamed]);
        let left: Vec<(i64, bool)> = db.comics().unwrap().iter().map(|c| (c.id, c.streamed())).collect();
        assert_eq!(left, vec![(downloaded, false), (other, true)]);
        assert_eq!(db.remote_folders().len(), 1);
    }
}

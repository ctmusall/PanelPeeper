//! Metron (metron.cloud) comic database: weekly releases, series and issue lists.
//! Network calls run on worker threads; results are cached in SQLite by the UI thread (`db::tracker`).
//! API facts (auth, limits, fields) are from the official client "mokkari", read 2026-12-01.

use serde_json::Value;
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const API: &str = "https://metron.cloud/api";
/// Safety cap on pagination (a week is a few hundred issues).
const MAX_PAGES: usize = 40;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct MIssue {
    pub id: i64,
    pub series_id: i64,
    pub series_name: String,
    pub volume: i64,
    pub year_began: i64,
    pub number: String,
    /// Display name, e.g. "Batman (2016) #150".
    pub title: String,
    pub store_date: String,
    pub cover_date: String,
    pub image: String,
}

impl MIssue {
    pub fn label(&self) -> String {
        if self.number.is_empty() { self.series_name.clone() } else { format!("{} {}", self.series_name, self.short()) }
    }
    /// "#12" for comics, "Vol. 12" for manga volumes (negative ids, see `anilist`).
    pub fn short(&self) -> String {
        if crate::anilist::is_manga(self.id) { format!("Vol. {}", self.number) } else { format!("#{}", self.number) }
    }
    /// Release year, for telling volumes apart when matching downloads.
    pub fn year(&self) -> Option<i32> {
        self.store_date.get(..4).or(self.cover_date.get(..4)).and_then(|y| y.parse().ok())
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct MSeries {
    pub id: i64,
    pub name: String,
    pub volume: i64,
    pub year_began: i64,
    pub year_end: i64,
    pub publisher: String,
    pub issue_count: i64,
    pub description: String,
    pub genres: String,
}

impl MSeries {
    pub fn label(&self) -> String {
        if self.year_began > 0 { format!("{} ({})", self.name, self.year_began) } else { self.name.clone() }
    }
}

// ---- dates (std only) ----------------------------------------------------------------------

/// A calendar date. Day numbers use Howard Hinnant's civil-days algorithm.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct Date {
    pub y: i32,
    pub m: u32,
    pub d: u32,
}

impl Date {
    pub fn days(self) -> i64 {
        let y = if self.m <= 2 { self.y - 1 } else { self.y } as i64;
        let era = y.div_euclid(400);
        let yoe = y - era * 400;
        let m = self.m as i64;
        let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + self.d as i64 - 1;
        let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
        era * 146097 + doe - 719468
    }

    pub fn from_days(z: i64) -> Date {
        let z = z + 719468;
        let era = z.div_euclid(146097);
        let doe = z - era * 146097;
        let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
        let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
        Date { y: (yoe + era * 400 + i64::from(m <= 2)) as i32, m, d }
    }

    pub fn today() -> Date {
        let secs = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
        Date::from_days(secs.div_euclid(86_400))
    }

    pub fn add_days(self, n: i64) -> Date {
        Date::from_days(self.days() + n)
    }

    /// Sunday starting this date's week (League of Comic Geeks-style weeks run Sunday..Saturday).
    pub fn week_start(self) -> Date {
        // 1970-01-01 was a Thursday, so days+4 mod 7 is the weekday with Sunday = 0.
        self.add_days(-(self.days() + 4).rem_euclid(7))
    }
}

impl std::fmt::Display for Date {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "{:04}-{:02}-{:02}", self.y, self.m, self.d)
    }
}

/// "001" == "1", "1.MU" stays as is; lowercase so "1a" == "1A".
pub fn norm_number(n: &str) -> String {
    let n = n.trim().trim_start_matches('#').to_lowercase();
    let t = n.trim_start_matches('0');
    if t.is_empty() {
        "0".into()
    } else if t.starts_with(|c: char| c.is_ascii_digit()) {
        t.to_string()
    } else {
        n // "0a", "½": leading zero is part of the label
    }
}

// ---- HTTP --------------------------------------------------------------------------------

/// Earliest time the next request may go out, from the server's rate-limit headers or a 429.
static NEXT_ALLOWED: Mutex<Option<Instant>> = Mutex::new(None);

fn header_i64(resp: &reqwest::blocking::Response, name: &str) -> Option<i64> {
    resp.headers().get(name)?.to_str().ok()?.trim().parse().ok()
}

fn get_json(token: &str, url: &str) -> Result<Value, String> {
    if token.trim().is_empty() {
        return Err("Add your Metron API token in Settings.".into());
    }
    for _attempt in 0..4 {
        // Serialize requests and honour the last known limit window.
        let mut next = NEXT_ALLOWED.lock().unwrap();
        if let Some(t) = *next {
            std::thread::sleep(t.saturating_duration_since(Instant::now()));
        }
        let resp = crate::sources::client()
            .get(url)
            .bearer_auth(token.trim())
            .timeout(Duration::from_secs(30))
            .send()
            .map_err(|e| {
                // Without the address: its escaped series name reads as if the name were the problem.
                if e.is_connect() || e.is_timeout() { "Can't reach Metron right now. Try again later.".to_string() } else { format!("Metron: {}", e.without_url()) }
            })?;
        let status = resp.status().as_u16();
        // Burst window nearly used up: wait for its reset before the next call.
        *next = match (header_i64(&resp, "X-RateLimit-Burst-Remaining"), header_i64(&resp, "X-RateLimit-Burst-Reset")) {
            (Some(rem), Some(reset)) if rem <= 1 => {
                let now = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
                Some(Instant::now() + Duration::from_secs((reset - now).clamp(1, 120) as u64))
            }
            _ => None,
        };
        match status {
            200 => {
                let body = resp.text().map_err(|e| format!("Metron: {e}"))?;
                return serde_json::from_str(&body).map_err(|e| format!("Metron: bad response: {e}"));
            }
            401 | 403 => return Err("Metron rejected the API token. Check it in Settings.".into()),
            404 => return Err("Not found on Metron.".into()),
            429 => {
                let wait = header_i64(&resp, "Retry-After").unwrap_or(60).clamp(1, 3600) as u64;
                *next = Some(Instant::now() + Duration::from_secs(wait));
            }
            s => return Err(format!("Metron returned HTTP {s}")),
        }
    }
    Err("Metron rate limit: try again in a few minutes.".into())
}

/// All `results` of a paginated list, following `next` links.
fn get_all(token: &str, url: &str) -> Result<Vec<Value>, String> {
    let mut out = Vec::new();
    let mut next = Some(url.to_string());
    for _ in 0..MAX_PAGES {
        let Some(url) = next.take() else { break };
        let page = get_json(token, &url)?;
        out.extend(page["results"].as_array().cloned().unwrap_or_default());
        next = page["next"].as_str().map(String::from);
    }
    Ok(out)
}

// ---- parsing -----------------------------------------------------------------------------

fn s(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        _ => String::new(),
    }
}

fn i(v: &Value) -> i64 {
    v.as_i64().or_else(|| v.as_str().and_then(|s| s.parse().ok())).unwrap_or(0)
}

/// `{"name": ..}` object or plain string.
fn name_of(v: &Value) -> String {
    if v.is_object() { s(&v["name"]) } else { s(v) }
}

pub fn parse_issue(v: &Value) -> MIssue {
    let series = &v["series"];
    MIssue {
        id: i(&v["id"]),
        series_id: i(&series["id"]),
        series_name: s(&series["name"]),
        volume: i(&series["volume"]),
        year_began: i(&series["year_began"]),
        number: s(&v["number"]),
        title: s(&v["issue"]),
        store_date: s(&v["store_date"]),
        cover_date: s(&v["cover_date"]),
        image: s(&v["image"]),
    }
}

/// Series from a list item (name under "series") or a detail response (name under "name").
pub fn parse_series(v: &Value) -> MSeries {
    let mut name = s(&v["name"]);
    if name.is_empty() {
        // List items carry a display name like "Batman (2016)"; drop the year suffix.
        let display = s(&v["series"]);
        name = match display.rfind(" (") {
            Some(i) if display.ends_with(')') => display[..i].to_string(),
            _ => display,
        };
    }
    MSeries {
        id: i(&v["id"]),
        name,
        volume: i(&v["volume"]),
        year_began: i(&v["year_began"]),
        year_end: i(&v["year_end"]),
        publisher: name_of(&v["publisher"]),
        issue_count: i(&v["issue_count"]),
        description: s(&v["desc"]),
        genres: v["genres"].as_array().map(|g| g.iter().map(name_of).collect::<Vec<_>>().join(", ")).unwrap_or_default(),
    }
}

// ---- API ---------------------------------------------------------------------------------

/// Issues released in the week starting `start` (Sunday..Saturday).
pub fn week(token: &str, start: Date) -> Result<Vec<MIssue>, String> {
    let url = format!("{API}/issue/?store_date_range_after={start}&store_date_range_before={}", start.add_days(6));
    Ok(get_all(token, &url)?.iter().map(parse_issue).collect())
}

/// Series matching `name`, each with a cover URL (its issue #1, when Metron has one).
/// Series records carry no image, so one extra request fetches the #1 issues of matching series.
pub fn search_series(token: &str, name: &str) -> Result<Vec<(MSeries, String)>, String> {
    let q = crate::sources::encode(name.trim());
    let series: Vec<MSeries> =
        get_json(token, &format!("{API}/series/?name={q}"))?["results"].as_array().map(|a| a.iter().map(parse_series).collect()).unwrap_or_default();
    // Covers are a nicety: a failed cover lookup still returns the series.
    let covers: std::collections::HashMap<i64, String> = get_json(token, &format!("{API}/issue/?series_name={q}&number=1"))
        .ok()
        .and_then(|v| v["results"].as_array().cloned())
        .unwrap_or_default()
        .iter()
        .map(parse_issue)
        .filter(|i| !i.image.is_empty())
        .map(|i| (i.series_id, i.image))
        .collect();
    Ok(series.into_iter().map(|s| { let c = covers.get(&s.id).cloned().unwrap_or_default(); (s, c) }).collect())
}

/// Credits, synopsis and page count of one issue (only the detail endpoint has them).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct IssueDetail {
    pub id: i64,
    pub description: String,
    /// One line per role, in Metron's order: "Writer: A, B".
    pub credits: Vec<String>,
    pub pages: i64,
}

pub fn parse_issue_detail(v: &Value) -> IssueDetail {
    // credits: [{"creator": "Name", "role": [{"name": "Writer"}, ...]}, ...] -> grouped by role.
    let mut roles: Vec<(String, Vec<String>)> = Vec::new();
    for c in v["credits"].as_array().into_iter().flatten() {
        let who = name_of(&c["creator"]);
        for r in c["role"].as_array().into_iter().flatten() {
            let role = name_of(r);
            match roles.iter_mut().find(|(n, _)| *n == role) {
                Some((_, names)) => names.push(who.clone()),
                None => roles.push((role, vec![who.clone()])),
            }
        }
    }
    IssueDetail {
        id: i(&v["id"]),
        description: s(&v["desc"]),
        credits: roles.into_iter().map(|(role, names)| format!("{role}: {}", names.join(", "))).collect(),
        pages: i(&v["page"]),
    }
}

pub fn issue_detail(token: &str, id: i64) -> Result<IssueDetail, String> {
    Ok(parse_issue_detail(&get_json(token, &format!("{API}/issue/{id}/"))?))
}

/// Series detail plus its full issue list.
pub fn series_with_issues(token: &str, id: i64) -> Result<(MSeries, Vec<MIssue>), String> {
    let series = parse_series(&get_json(token, &format!("{API}/series/{id}/"))?);
    let mut issues: Vec<MIssue> = get_all(token, &format!("{API}/series/{id}/issue_list/"))?.iter().map(parse_issue).collect();
    // issue_list items may omit the series object; fill it from the detail.
    for is in &mut issues {
        is.series_id = id;
        if is.series_name.is_empty() {
            is.series_name = series.name.clone();
            is.volume = series.volume;
            is.year_began = series.year_began;
        }
    }
    Ok((series, issues))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_round_trip_and_weeks() {
        for d in [Date { y: 1970, m: 1, d: 1 }, Date { y: 2000, m: 2, d: 29 }, Date { y: 2026, m: 12, d: 31 }] {
            assert_eq!(Date::from_days(d.days()), d);
        }
        assert_eq!(Date { y: 1970, m: 1, d: 1 }.days(), 0);
        // 2026-12-02 is a Wednesday; its week starts Sunday 2026-11-29.
        assert_eq!(Date { y: 2026, m: 12, d: 2 }.week_start(), Date { y: 2026, m: 11, d: 29 });
        assert_eq!(Date { y: 2026, m: 11, d: 29 }.week_start(), Date { y: 2026, m: 11, d: 29 });
        // Week crossing a year boundary: Fri 2027-01-01 -> Sun 2026-12-27.
        assert_eq!(Date { y: 2027, m: 1, d: 1 }.week_start(), Date { y: 2026, m: 12, d: 27 });
        assert_eq!(Date { y: 2026, m: 3, d: 5 }.to_string(), "2026-03-05");
    }

    #[test]
    fn numbers_normalize() {
        assert_eq!(norm_number("001"), "1");
        assert_eq!(norm_number("#12"), "12");
        assert_eq!(norm_number("000"), "0");
        assert_eq!(norm_number("1A"), "1a");
        assert_eq!(norm_number("½"), "½");
    }

    #[test]
    fn issue_credits_grouped_by_role() {
        let v: Value = serde_json::from_str(
            r#"{"id":5,"desc":"Synopsis.","page":32,"credits":[
                {"id":1,"creator":"Writer One","role":[{"id":1,"name":"Writer"}]},
                {"id":2,"creator":"Artist Two","role":[{"id":2,"name":"Artist"},{"id":3,"name":"Cover"}]},
                {"id":3,"creator":"Writer Three","role":[{"id":1,"name":"Writer"}]}]}"#,
        )
        .unwrap();
        let d = parse_issue_detail(&v);
        assert_eq!(d.credits, ["Writer: Writer One, Writer Three", "Artist: Artist Two", "Cover: Artist Two"]);
        assert_eq!((d.pages, d.description.as_str()), (32, "Synopsis."));
    }

    #[test]
    fn parses_list_and_detail_shapes() {
        let item: Value = serde_json::from_str(
            r#"{"id":160101,"series":{"id":2222,"name":"Batman","volume":3,"year_began":2016},"number":"150",
                "issue":"Batman (2016) #150","cover_date":"2025-01-01","store_date":"2024-11-27",
                "image":"https://static.metron.cloud/media/issue/2024/11/x.jpg","cover_hash":"x","modified":"2024-11-20T00:00:00Z"}"#,
        )
        .unwrap();
        let is = parse_issue(&item);
        assert_eq!((is.id, is.series_id, is.series_name.as_str(), is.number.as_str()), (160101, 2222, "Batman", "150"));
        assert_eq!(is.label(), "Batman #150");
        assert_eq!(is.year(), Some(2024));

        let list: Value = serde_json::from_str(r#"{"id":2222,"series":"Batman (2016)","year_began":2016,"issue_count":160,"volume":3}"#).unwrap();
        let sl = parse_series(&list);
        assert_eq!((sl.name.as_str(), sl.year_began, sl.issue_count), ("Batman", 2016, 160));

        let detail: Value = serde_json::from_str(
            r#"{"id":2222,"name":"Batman","volume":3,"year_began":2016,"year_end":null,"issue_count":160,
                "publisher":{"id":2,"name":"DC Comics"},"desc":"The Dark Knight.","genres":[{"id":1,"name":"Superhero"}]}"#,
        )
        .unwrap();
        let sd = parse_series(&detail);
        assert_eq!((sd.publisher.as_str(), sd.genres.as_str(), sd.year_end), ("DC Comics", "Superhero", 0));
        assert_eq!(sd.label(), "Batman (2016)");
    }
}

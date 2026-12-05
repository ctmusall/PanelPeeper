//! Online comic sources. Each site is one file implementing `Source`; everything else is shared.

pub mod download;
mod getcomics;
pub mod mangadex;
pub mod metron_src;
pub mod weebcentral;
pub use getcomics::{find_issue, in_range, packs};

use std::sync::OnceLock;
use std::time::Duration;

#[derive(Clone, Debug, Default)]
pub struct Listing {
    pub title: String,
    pub url: String,
    pub cover: String,
    pub subtitle: String,
}

#[derive(Clone, Debug, Default)]
pub struct ListPage {
    pub items: Vec<Listing>,
    /// Sites that don't report a total give this page plus one more if this one was full.
    pub total_pages: u32,
}

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Issue {
    pub id: String,
    pub title: String,
    pub number: String,
    /// Direct download link (may redirect); empty when the post only offers file hosts.
    pub url: String,
    pub size: String,
    pub date: String,
    /// Other download hosts, opened in the user's browser: (label, url).
    pub links: Vec<(String, String)>,
}

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct SeriesInfo {
    pub source: String,
    pub title: String,
    pub url: String,
    pub cover: String,
    pub description: String,
    pub genres: Vec<String>,
    pub publisher: String,
    pub writers: Vec<String>,
    pub year: String,
    /// In the order the site lists them.
    pub issues: Vec<Issue>,
}

/// Server-side order for listings and searches.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum ListSort {
    #[default]
    Newest,
    Oldest,
    TitleAz,
    TitleZa,
    /// Best match first (searches only; listings fall back to newest).
    Relevance,
}

pub trait Source: Send + Sync {
    fn id(&self) -> &'static str;
    fn name(&self) -> &'static str;
    /// Site home page, for "Open in browser".
    fn home(&self) -> &'static str;
    /// `per_page` is sized to what fits on screen; sources clamp it to their own limits.
    fn latest(&self, page: u32, per_page: u32, sort: ListSort) -> Result<ListPage, String>;
    fn search(&self, query: &str, page: u32, per_page: u32, sort: ListSort) -> Result<ListPage, String>;
    fn series(&self, url: &str) -> Result<SeriesInfo, String>;
    /// Referer sent with every request to this site.
    fn referer(&self) -> &'static str;
}

pub fn all() -> Vec<&'static dyn Source> {
    vec![&getcomics::GetComics, &weebcentral::WeebCentral, &metron_src::Metron]
}

pub(crate) use getcomics::{norm_series, publisher_from_link, split_title};

/// Year in a post title: "Batman #2 (2026)" -> 2026.
pub fn title_year(title: &str) -> Option<i64> {
    title.match_indices('(').filter_map(|(i, _)| title.get(i + 1..i + 5)?.parse().ok()).rfind(|y| (1900..2200).contains(y))
}

/// Years a post title covers: "Batman #2 (2026)" -> 2026..2026, "TMNT #1 – 150 (2011-2024)" -> 2011..2024.
pub fn year_span(title: &str) -> Option<(u32, u32)> {
    let years: Vec<u32> = title
        .split('(')
        .skip(1)
        .flat_map(|part| part.split(')').next().unwrap_or_default().split(|c: char| !c.is_ascii_digit()))
        .filter(|d| d.len() == 4)
        .filter_map(|d| d.parse().ok())
        .filter(|y| (1900..2200).contains(y))
        .collect();
    Some((*years.iter().min()?, *years.iter().max()?))
}

/// Series name from a post title: "Batman #2 (2026)" -> "Batman".
pub fn series_name(title: &str) -> String {
    getcomics::split_title(title).0
}

pub fn by_id(id: &str) -> Option<&'static dyn Source> {
    all().into_iter().find(|s| s.id() == id)
}

/// Shared client. No overall timeout (comic files can be hundreds of MB); page requests set their own.
pub(crate) fn client() -> &'static reqwest::blocking::Client {
    static CLIENT: OnceLock<reqwest::blocking::Client> = OnceLock::new();
    CLIENT.get_or_init(|| {
        let builder = reqwest::blocking::Client::builder()
            .user_agent(concat!("PanelPeeper/", env!("CARGO_PKG_VERSION")))
            .connect_timeout(Duration::from_secs(15))
            .timeout(None);
        #[cfg(target_os = "android")]
        let builder = builder.tls_certs_only(crate::android::root_certs());
        builder
            .build()
            .expect("HTTP client")
    })
}

fn get(url: &str, referer: &str) -> Result<reqwest::blocking::Response, String> {
    client()
        .get(url)
        .header(reqwest::header::REFERER, referer)
        .timeout(Duration::from_secs(30))
        .send()
        .and_then(|r| r.error_for_status())
        .map_err(|e| e.to_string())
}

pub fn get_bytes(url: &str, referer: &str) -> Result<Vec<u8>, String> {
    get(url, referer)?.bytes().map(|b| b.to_vec()).map_err(|e| e.to_string())
}

/// Body text plus one response header (e.g. a total-pages header).
pub fn get_text_and_header(url: &str, referer: &str, header: &str) -> Result<(String, Option<String>), String> {
    let resp = get(url, referer)?;
    let value = resp.headers().get(header).and_then(|v| v.to_str().ok()).map(String::from);
    Ok((resp.text().map_err(|e| e.to_string())?, value))
}

/// Percent-encode a value for use in a URL path segment or query string.
pub fn encode(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// Decode `%XX` escapes (as UTF-8). Malformed escapes are kept as-is.
pub fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let hex = |c: u8| (c as char).to_digit(16);
        if b[i] == b'%'
            && i + 2 < b.len()
            && let (Some(h), Some(l)) = (hex(b[i + 1]), hex(b[i + 2]))
        {
            out.push((h * 16 + l) as u8);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Plain text of an HTML fragment: tags stripped, entities decoded, whitespace collapsed.
pub fn html_text(html: &str) -> String {
    scraper::Html::parse_fragment(html).root_element().text().collect::<String>().split_whitespace().collect::<Vec<_>>().join(" ")
}

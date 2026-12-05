//! getcomics.org via its WordPress REST API. Each post is one issue (or a pack) offered as a file:
//! "DOWNLOAD NOW" (`/dls/...`) redirects to the file itself; other hosts are browser-only links.
//! Structure verified 2026-11-30.

use super::{encode, get_text_and_header, html_text, Issue, ListPage, ListSort, Listing, SeriesInfo, Source};
use scraper::{Html, Selector};
use serde::Deserialize;

const API: &str = "https://getcomics.org/wp-json/wp/v2/posts";
const FIELDS: &str = "_fields=id,date,link,title,content,jetpack_featured_media_url";
/// WordPress REST caps per_page at 100.
const MAX_PER_PAGE: u32 = 100;

pub struct GetComics;

#[derive(Deserialize)]
struct Rendered {
    rendered: String,
}

#[derive(Deserialize)]
struct Post {
    id: u64,
    date: String,
    link: String,
    title: Rendered,
    content: Rendered,
    #[serde(default)]
    jetpack_featured_media_url: String,
}

impl Source for GetComics {
    fn id(&self) -> &'static str {
        "getcomics"
    }
    fn name(&self) -> &'static str {
        "GetComics"
    }
    fn home(&self) -> &'static str {
        "https://getcomics.org/"
    }
    fn referer(&self) -> &'static str {
        "https://getcomics.org/"
    }

    fn latest(&self, page: u32, per_page: u32, sort: ListSort) -> Result<ListPage, String> {
        let order = order_params(if sort == ListSort::Relevance { ListSort::Newest } else { sort });
        self.list(&format!("{API}?page={}&per_page={}&{order}&{FIELDS}", page.max(1), per_page.clamp(1, MAX_PER_PAGE)))
    }

    fn search(&self, query: &str, page: u32, per_page: u32, sort: ListSort) -> Result<ListPage, String> {
        let per_page = per_page.clamp(1, MAX_PER_PAGE);
        let order = order_params(sort);
        self.list(&format!("{API}?search={}&page={}&per_page={per_page}&{order}&{FIELDS}", encode(query.trim()), page.max(1)))
    }

    fn series(&self, url: &str) -> Result<SeriesInfo, String> {
        let slug = url.trim_end_matches('/').rsplit('/').next().unwrap_or_default();
        let (body, _) = get_text_and_header(&format!("{API}?slug={}&{FIELDS}", encode(slug)), self.referer(), "x-wp-total")?;
        let post = parse_posts(&body)?.into_iter().next().ok_or("post not found")?;
        Ok(to_series(&post))
    }
}

impl GetComics {
    fn list(&self, url: &str) -> Result<ListPage, String> {
        let (body, total) = get_text_and_header(url, self.referer(), "x-wp-totalpages")?;
        let items = parse_posts(&body)?.iter().map(to_listing).collect();
        Ok(ListPage { items, total_pages: total.and_then(|t| t.parse().ok()).unwrap_or(1) })
    }
}

/// WordPress REST `orderby`/`order` for a sort.
fn order_params(sort: ListSort) -> &'static str {
    match sort {
        ListSort::Newest => "orderby=date&order=desc",
        ListSort::Oldest => "orderby=date&order=asc",
        ListSort::TitleAz => "orderby=title&order=asc",
        ListSort::TitleZa => "orderby=title&order=desc",
        ListSort::Relevance => "orderby=relevance&order=desc",
    }
}

/// Series name folded for comparison: lowercase, punctuation/dashes to spaces, "&" = "and", no leading "the".
pub(crate) fn norm_series(s: &str) -> String {
    let s = s.to_lowercase().replace('&', " and ");
    let s: String = s.chars().map(|c| if c.is_alphanumeric() { c } else { ' ' }).collect();
    let words: Vec<&str> = s.split_whitespace().collect();
    let words = if words.first() == Some(&"the") { &words[1..] } else { &words[..] };
    words.join(" ")
}

/// Whether a GetComics post title is this issue: same series (normalized) and same number.
fn matches_issue(post_title: &str, series_name: &str, number: &str) -> bool {
    let (series, num) = split_title(post_title);
    !num.is_empty()
        && crate::metron::norm_number(&num) == crate::metron::norm_number(number)
        && norm_series(&series) == norm_series(series_name)
}

/// Find a specific issue on GetComics and load its post (with the download link).
/// `year` (the release year) breaks ties between volumes that share a name; `began` (the run's first year)
/// finds packs of older runs.
pub fn find_issue(series_name: &str, year: Option<i32>, began: Option<i32>, number: &str) -> Result<Option<SeriesInfo>, String> {
    let page = GetComics.search(&format!("{series_name} #{number}"), 1, 30, ListSort::Relevance)?;
    let mut hits: Vec<&Listing> = page.items.iter().filter(|l| matches_issue(&l.title, series_name, number)).collect();
    if let Some(y) = year {
        // A post dated years away is another run of the same name (TMNT #2 (2024) is not TMNT #2 of 2011).
        hits.retain(|l| near_year(&l.title, y));
        // Prefer posts tagged with the release year (or the year before, for late-December releases).
        hits.sort_by_key(|l| !(l.title.contains(&format!("({y})")) || l.title.contains(&format!("({})", y - 1))));
    }
    match hits.first() {
        Some(l) => GetComics.series(&l.url).map(Some),
        None => find_in_pack(series_name, year, began, number),
    }
}

/// Older runs are often only posted as packs ("#1 – 150 (2011-2024)", one file per range): the range
/// holding the issue, as the post's only issue.
fn find_in_pack(series_name: &str, year: Option<i32>, began: Option<i32>, number: &str) -> Result<Option<SeriesInfo>, String> {
    let Ok(n) = number.parse::<f64>() else { return Ok(None) };
    let near = |title: &str| year.is_none_or(|y| super::year_span(title).is_none_or(|(a, b)| (a as i32 - 1..=b as i32 + 1).contains(&y)));
    for mut info in packs(series_name, began.or(year))? {
        if let Some(part) = info.issues.iter().find(|i| in_range(&i.title, n) && near(&i.title)).cloned() {
            info.issues = vec![part];
            return Ok(Some(info));
        }
    }
    Ok(None)
}

/// A run's pack posts (up to three), each with its files (ranges) as issues. `began` is the run's first year.
pub fn packs(series_name: &str, began: Option<i32>) -> Result<Vec<SeriesInfo>, String> {
    // Search finds a pack by the year its title starts with ("TMNT 2011" finds "(2011-2024)"), not by later years.
    let page = GetComics.search(&format!("{series_name} {}", began.map(|y| y.to_string()).unwrap_or_default()), 1, 30, ListSort::Relevance)?;
    page.items
        .iter()
        .filter(|l| {
            let (series, num) = split_title(&l.title);
            num.is_empty()
                && l.title.contains(" #")
                && norm_series(&series) == norm_series(series_name)
                && began.is_none_or(|y| super::year_span(&l.title).is_some_and(|(a, b)| (a as i32 - 1..=b as i32 + 1).contains(&y)))
        })
        .take(3)
        .map(|l| GetComics.series(&l.url))
        .collect()
}

/// "Title #1 – 15 (2011-2012)" holds issue 1 to 15.
pub fn in_range(title: &str, n: f64) -> bool {
    let Some((_, rest)) = title.rsplit_once(" #") else { return false };
    let num = |s: &str| s.chars().take_while(|c| c.is_ascii_digit() || *c == '.').collect::<String>();
    let a = num(rest);
    let after = rest[a.len()..].trim_start().trim_start_matches(['-', '–', '—']).trim_start();
    match (a.parse::<f64>(), num(after).parse::<f64>()) {
        (Ok(a), Ok(b)) => (a..=b).contains(&n),
        _ => false,
    }
}

/// A post's year (if it has one) within a year of an issue's release: the same run, not a namesake.
fn near_year(post_title: &str, year: i32) -> bool {
    super::title_year(post_title).is_none_or(|py| (py - year as i64).abs() <= 1)
}

fn parse_posts(json: &str) -> Result<Vec<Post>, String> {
    serde_json::from_str(json).map_err(|e| format!("unexpected API response: {e}"))
}

/// Text of each paragraph, one per line, so info fields don't run into the buttons after them.
fn paragraphs(html: &str) -> String {
    let doc = Html::parse_fragment(html);
    let p = Selector::parse("p").unwrap();
    doc.select(&p).map(|e| e.text().collect::<String>().split_whitespace().collect::<Vec<_>>().join(" ")).collect::<Vec<_>>().join("
")
}

/// Value after a "Label :" in the post's info line ("Year : 2026 | Size : 87 MB").
fn info_field(text: &str, label: &str) -> String {
    let Some(i) = text.find(&format!("{label} :")) else { return String::new() };
    let rest = &text[i + label.len() + 2..];
    let end = rest.find(['|', '\n']).unwrap_or(rest.len());
    rest[..end].trim_matches(|c: char| c.is_whitespace()).chars().take(40).collect()
}

fn to_listing(p: &Post) -> Listing {
    let text = paragraphs(&p.content.rendered);
    let meta: Vec<String> = [info_field(&text, "Year"), info_field(&text, "Size"), p.date.chars().take(10).collect()]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect();
    Listing { title: html_text(&p.title.rendered), url: p.link.clone(), cover: p.jetpack_featured_media_url.clone(), subtitle: meta.join(" · ") }
}

/// "Batman – Bad Seeds #2 (2026)" -> ("Batman – Bad Seeds", "2"). Packs keep their whole title; a range
/// ("#1 – 150 + Annuals", "#1-3") is a pack too: its series, no number.
pub(crate) fn split_title(title: &str) -> (String, String) {
    if let Some((series, rest)) = title.rsplit_once(" #") {
        let number: String = rest.chars().take_while(|c| !c.is_whitespace() && *c != '(').collect();
        let after = rest[number.len()..].trim_start();
        let range = number.chars().skip(1).any(|c| matches!(c, '-' | '–' | '—'))
            || after.starts_with(['-', '–', '—', '+', '&']);
        return (series.trim().to_string(), if range { String::new() } else { number });
    }
    let series = match title.rfind(" (") {
        Some(i) if title[i + 2..].starts_with(|c: char| c.is_ascii_digit()) => &title[..i],
        _ => title,
    };
    (series.trim().to_string(), String::new())
}

pub(crate) fn publisher_from_link(link: &str) -> String {
    let seg = link.split('/').nth(3).unwrap_or_default();
    match seg {
        "dc" => "DC Comics".into(),
        "marvel" => "Marvel".into(),
        "image" => "Image Comics".into(),
        "dark-horse" => "Dark Horse".into(),
        "idw" => "IDW".into(),
        "boom" => "BOOM! Studios".into(),
        _ => String::new(),
    }
}

fn to_series(p: &Post) -> SeriesInfo {
    let title = html_text(&p.title.rendered);
    let (series_title, number) = split_title(&title);
    let doc = Html::parse_fragment(&p.content.rendered);
    let text = paragraphs(&p.content.rendered);

    // Synopsis: the paragraph after the "The Story" heading, minus its "Title :" lead-in.
    let mut description = String::new();
    let h2 = Selector::parse("h2").unwrap();
    if let Some(h) = doc.select(&h2).find(|h| h.text().collect::<String>().contains("The Story"))
        && let Some(p) = h.next_siblings().filter_map(scraper::ElementRef::wrap).find(|e| e.value().name() == "p")
    {
        let t = p.text().collect::<String>().split_whitespace().collect::<Vec<_>>().join(" ");
        description = t.split_once(" : ").map(|(_, d)| d.to_string()).unwrap_or(t);
    }

    let mut url = String::new();
    let mut links = Vec::new();
    for a in doc.select(&Selector::parse(r#"a[class^="aio-"]"#).unwrap()) {
        let href = a.value().attr("href").unwrap_or_default().to_string();
        let label = a.value().attr("title").map(String::from).unwrap_or_else(|| a.text().collect());
        if url.is_empty() && label.eq_ignore_ascii_case("DOWNLOAD NOW") && href.contains("/dls/") {
            url = href.replacen("http://", "https://", 1);
        } else if !href.is_empty() {
            links.push((label, href));
        }
    }

    let year = info_field(&text, "Year");
    let date: String = p.date.chars().take(10).collect();
    let parts = pack_parts(&doc, p.id, &date);
    let mut issues = Vec::new();
    // A pack whose files are only in its list: the list is the download, not the post's own "Read Online".
    if !url.is_empty() || parts.is_empty() {
        issues.push(Issue { id: p.id.to_string(), title: title.clone(), number, url, size: info_field(&text, "Size"), date, links });
    }
    issues.extend(parts);
    SeriesInfo {
        source: "getcomics".into(),
        title: series_title,
        url: p.link.clone(),
        cover: p.jetpack_featured_media_url.clone(),
        description,
        genres: vec![],
        publisher: publisher_from_link(&p.link),
        writers: vec![],
        year: year.chars().filter(|c| c.is_ascii_digit()).take(4).collect(),
        issues,
    }
}

/// A pack post's list of files: one `<li>` per range or issue ("Title #1 – 15 (2011-2012) (467 MB) :" then
/// Main Server | TERABOX | … | PIXELDRAIN). The first getcomics `/dls/` link is the file; the rest are mirrors.
fn pack_parts(doc: &Html, post_id: u64, date: &str) -> Vec<Issue> {
    let (li, a) = (Selector::parse("li").unwrap(), Selector::parse("a").unwrap());
    let mut out = Vec::new();
    for item in doc.select(&li) {
        let anchors: Vec<(String, String)> = item
            .select(&a)
            .map(|e| (e.text().collect::<String>().trim().to_string(), e.value().attr("href").unwrap_or_default().replacen("http://", "https://", 1)))
            .collect();
        let Some(main) = anchors.iter().position(|(_, h)| h.contains("getcomics.org/dls/")) else { continue };
        let text = item.text().collect::<String>().split_whitespace().collect::<Vec<_>>().join(" ");
        let label = text.split(" :").next().unwrap_or_default().trim();
        // "Title (2011-2012) (467 MB)": the last parenthesis is the size when it ends in B.
        let (title, size) = match label.rsplit_once(" (") {
            Some((t, s)) if s.ends_with("B)") => (t.trim(), s.trim_end_matches(')')),
            _ => (label, ""),
        };
        let mut links = anchors.clone();
        let (_, url) = links.remove(main);
        out.push(Issue {
            id: format!("{post_id}:{}", out.len()),
            title: title.to_string(),
            number: split_title(title).1,
            url,
            size: size.to_string(),
            date: date.to_string(),
            links: links.into_iter().filter(|(_, h)| !h.is_empty()).collect(),
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Shape copied from the live API (2026-11-30), trimmed.
    const POSTS: &str = r#"[{"id":411797,"date":"2026-11-25T11:58:54","link":"https:\/\/getcomics.org\/dc\/batman-bad-seeds-gotham-general-2-2026\/",
      "title":{"rendered":"Batman &#8211; Bad Seeds &#8211; Gotham General #2 (2026)"},
      "content":{"rendered":"\n<h2>The Story &#8211; Batman &#8211; Bad Seeds &#8211; Gotham General #2 (2026)<\/h2>\n<p style=\"text-align: justify;\"><strong>Batman &#8211; Bad Seeds &#8211; Gotham General #2 (2026) : <\/strong>A hero is delivered to the ED.<\/p>\n<h2>Download<\/h2>\n<p style=\"text-align: center;\"><strong>Batman &#8211; Bad Seeds &#8211; Gotham General #2<\/strong><br \/>\n<strong>Language :<\/strong> English | <strong>Image Format :<\/strong> JPG | <strong>Year :<\/strong> 2026 | <strong>Size :<\/strong> 87 MB<\/p>\n<div class=\"aio-button-center\"><div class=\"aio-pulse\"><a rel=\"nofollow\" href=\"http:\/\/getcomics.org\/dls\/0JZ3OZlK+Nk9\" class=\"aio-red\" title=\"DOWNLOAD NOW\"><i class=\"glyphicons\"><\/i>DOWNLOAD NOW<\/a><\/div><\/div>\n<div class=\"aio-button-center\"><div class=\"aio-pulse\"><a href=\"https:\/\/vikingfile.com\/f\/CXzj\" class=\"aio-purple\" title=\"VIKINGFILE\" rel=\"nofollow\">VIKINGFILE<\/a><\/div><\/div>\n<div class=\"aio-button-center\"><div class=\"aio-pulse\"><a href=\"https:\/\/readcomicsonline.ru\/comic\/x\/2\" class=\"aio-red\" title=\"READ ONLINE\" rel=\"nofollow\">READ ONLINE<\/a><\/div><\/div>"},
      "jetpack_featured_media_url":"https:\/\/i0.wp.com\/getcomics.org\/share\/uploads\/2026\/11\/x.jpg?fit=400%2C615&ssl=1"}]"#;

    #[test]
    fn listing_from_api() {
        let posts = parse_posts(POSTS).unwrap();
        let l = to_listing(&posts[0]);
        assert_eq!(l.title, "Batman – Bad Seeds – Gotham General #2 (2026)");
        assert_eq!(l.subtitle, "2026 · 87 MB · 2026-11-25");
        assert!(l.cover.starts_with("https://i0.wp.com/"));
    }

    #[test]
    fn series_from_post() {
        let s = to_series(&parse_posts(POSTS).unwrap()[0]);
        assert_eq!(s.title, "Batman – Bad Seeds – Gotham General");
        assert_eq!((s.year.as_str(), s.publisher.as_str()), ("2026", "DC Comics"));
        assert_eq!(s.description, "A hero is delivered to the ED.");
        let i = &s.issues[0];
        assert_eq!((i.number.as_str(), i.size.as_str(), i.id.as_str()), ("2", "87 MB", "411797"));
        assert_eq!(i.url, "https://getcomics.org/dls/0JZ3OZlK+Nk9");
        assert_eq!(i.links.iter().map(|l| l.0.as_str()).collect::<Vec<_>>(), ["VIKINGFILE", "READ ONLINE"]);
    }

    #[test]
    fn matching_metron_issues_to_posts() {
        assert!(matches_issue("Batman – Bad Seeds – Gotham General #2 (2026)", "Batman: Bad Seeds - Gotham General", "2"));
        assert!(matches_issue("The Amazing Spider-Man #1 (2026)", "Amazing Spider-Man", "001"));
        assert!(matches_issue("Fantastic Four & Friends #3 (2026)", "Fantastic Four and Friends", "3"));
        assert!(!matches_issue("Saga #66 (2026)", "Saga", "6"));
        assert!(!matches_issue("Batman Beyond #2 (2026)", "Batman", "2"));
        assert!(!matches_issue("Saga Vol. 12 (2026)", "Saga", "12"), "trades are not issues");
    }

    #[test]
    fn titles() {
        assert_eq!(split_title("Saga #66 (2026)"), ("Saga".into(), "66".into()));
        assert_eq!(split_title("X-Men Omnibus Vol. 2 (2024)"), ("X-Men Omnibus Vol. 2".into(), "".into()));
        assert_eq!(split_title("Absolute Batman #12.5 (2026)"), ("Absolute Batman".into(), "12.5".into()));
        let tmnt = ("Teenage Mutant Ninja Turtles".to_string(), String::new());
        assert_eq!(split_title("Teenage Mutant Ninja Turtles #1 – 150 + Annuals (2011-2024)"), tmnt, "range pack");
        assert_eq!(split_title("Teenage Mutant Ninja Turtles #1-3 (2024)"), tmnt);
        assert_eq!(split_title("Teenage Mutant Ninja Turtles #1 + Annual (2024)"), tmnt);
        assert_eq!(split_title("Spider-Man #-1 (1997)"), ("Spider-Man".into(), "-1".into()), "issue minus one");
        assert!(near_year("TMNT #2 (2012)", 2011) && near_year("TMNT #2", 2011) && !near_year("TMNT #2 (2024)", 2011));
        assert!(!matches_issue("Teenage Mutant Ninja Turtles #1 – 150 + Annuals (2011-2024)", "Teenage Mutant Ninja Turtles", "1"));
    }

    /// The TMNT pack post (live 2026-12-05), trimmed to two of its list items and the notes list.
    const PACK: &str = r#"[{"id":12345,"date":"2018-08-24T10:00:00","link":"https:\/\/getcomics.org\/other-comics\/teenage-mutant-ninja-turtles-1-45-annual\/",
      "title":{"rendered":"Teenage Mutant Ninja Turtles #1 &#8211; 150 + Annuals (2011-2024)"},
      "content":{"rendered":"<p style=\"text-align: center;\"><strong>Teenage Mutant Ninja Turtles #1 &#8211; 85 + Annuals (2011-2018)<\/strong><br \/>\n<strong>Language :<\/strong> English | <strong>Year :<\/strong> 2011-2018 | <strong>Size :<\/strong> 4.3 GB<\/p>\n<p><div class=\"aio-button-center\"><div class=\"aio-pulse\"><a href=\"https:\/\/readcomicsonline.ru\/comic\/tmnt\" class=\"aio-red\" title=\"Read Online\" rel=\"nofollow\">Read Online<\/a><\/div><\/div>\n<ul>\n<li>Teenage Mutant Ninja Turtles #1 &#8211; 15 (2011-2012) (467 MB)<strong> :<\/strong><br \/>\n<strong><a rel=\"nofollow\" href=\"http:\/\/getcomics.org\/dls\/AAA\"><span>Main Server<\/span><\/a> | <a href=\"https:\/\/vikingfile.com\/f\/N6\"> <span>VIKINGFILE<\/span><\/a> | <a rel=\"nofollow\" href=\"http:\/\/getcomics.org\/dls\/BBB\"><span>PIXELDRAIN<\/span><\/a><\/strong><\/li>\n<li>Teenage Mutant Ninja Turtles #16 &#8211; 26 (2012-2013) (484 MB)<strong> :<\/strong><br \/>\n<strong><a rel=\"nofollow\" href=\"http:\/\/getcomics.org\/dls\/CCC\"><span>Main Server<\/span><\/a><\/strong><\/li>\n<\/ul>\n<ul>\n<li>If you have any difficulties, see <a href=\"https:\/\/getcomics.info\/how-to-download\/\">this page<\/a>.<\/li>\n<\/ul>"},
      "jetpack_featured_media_url":""}]"#;

    #[test]
    #[ignore = "live: hits getcomics.org"]
    fn live_issue_only_in_a_pack() {
        let info = find_issue("Teenage Mutant Ninja Turtles", Some(2012), Some(2011), "16").unwrap().expect("found in the pack");
        assert_eq!(info.issues.len(), 1);
        assert!(in_range(&info.issues[0].title, 16.0), "{}", info.issues[0].title);
        assert!(info.issues[0].url.contains("/dls/"));
    }

    #[test]
    fn issue_ranges() {
        assert!(in_range("Teenage Mutant Ninja Turtles #1 – 15 (2011-2012)", 1.0));
        assert!(in_range("Teenage Mutant Ninja Turtles #1 – 15 (2011-2012)", 15.0));
        assert!(!in_range("Teenage Mutant Ninja Turtles #1 – 15 (2011-2012)", 16.0));
        assert!(!in_range("Teenage Mutant Ninja Turtles #24 (2026)", 24.0), "a single issue is not a range");
    }

    #[test]
    fn pack_lists_each_file() {
        let s = to_series(&parse_posts(PACK).unwrap()[0]);
        assert_eq!(s.title, "Teenage Mutant Ninja Turtles");
        let rows: Vec<_> = s.issues.iter().map(|i| (i.id.as_str(), i.title.as_str(), i.number.as_str(), i.size.as_str(), i.url.as_str())).collect();
        assert_eq!(
            rows,
            [
                ("12345:0", "Teenage Mutant Ninja Turtles #1 – 15 (2011-2012)", "", "467 MB", "https://getcomics.org/dls/AAA"),
                ("12345:1", "Teenage Mutant Ninja Turtles #16 – 26 (2012-2013)", "", "484 MB", "https://getcomics.org/dls/CCC"),
            ]
        );
        assert_eq!(s.issues[0].links, [("VIKINGFILE".into(), "https://vikingfile.com/f/N6".into()), ("PIXELDRAIN".into(), "https://getcomics.org/dls/BBB".into())]);
    }
}

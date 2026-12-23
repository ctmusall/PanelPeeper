//! Storage page: what the library's files take up on this device, by series, and quick removal.

use crate::db::Comic;
use crate::widgets::{self, Confirm, Row, THUMB};
use crate::{app_dir, sortbar, App, Msg};
use egui::vec2;
use std::collections::{HashMap, HashSet};
use std::path::Path;

/// Downloaded caches that refill themselves: online covers and network books kept while reading.
const CACHES: [&str; 2] = ["webcache", "remotecache"];

#[derive(Default)]
pub struct StorageState {
    /// Bytes per comic id; files that are gone are left out. None until first measured.
    sizes: Option<HashMap<i64, u64>>,
    cache: u64,
    measuring: bool,
    /// The library changed since the last measurement.
    pub stale: bool,
    /// Series opened to show their issues.
    open: HashSet<i64>,
    /// What a Delete button asked for, waiting for the confirmation.
    confirm: Option<Ask>,
}

/// Comics to delete: a series group, one comic, or everything read.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Ask {
    Group(i64),
    Comic(i64),
    Read,
}

/// Comics of one series, or a comic without one. `key`: the series id, else minus the comic id.
struct Group {
    key: i64,
    bytes: u64,
    comics: Vec<Comic>,
}

/// Comics with a known size, by series, the largest series first; issues in number order.
fn groups(comics: &[Comic], sizes: &HashMap<i64, u64>) -> Vec<Group> {
    let mut out: Vec<Group> = Vec::new();
    let mut at: HashMap<i64, usize> = HashMap::new();
    for c in comics {
        let Some(size) = sizes.get(&c.id) else { continue };
        let key = c.series_id.unwrap_or(-c.id);
        let i = *at.entry(key).or_insert_with(|| {
            out.push(Group { key, bytes: 0, comics: Vec::new() });
            out.len() - 1
        });
        out[i].bytes += size;
        out[i].comics.push(c.clone());
    }
    for g in &mut out {
        let number = |c: &Comic| c.number.parse::<f64>().unwrap_or(f64::MAX);
        g.comics.sort_by(|a, b| number(a).total_cmp(&number(b)).then_with(|| a.title.cmp(&b.title)));
    }
    out.sort_by_key(|g| std::cmp::Reverse(g.bytes));
    out
}

/// "87 MB", "1.2 GB".
fn size_text(bytes: u64) -> String {
    let mb = bytes as f64 / (1 << 20) as f64;
    if mb >= 1024.0 {
        format!("{:.1} GB", mb / 1024.0)
    } else if mb >= 10.0 {
        format!("{mb:.0} MB")
    } else {
        format!("{mb:.1} MB")
    }
}

fn issues_text(n: usize) -> String {
    if n == 1 { "1 issue".into() } else { format!("{n} issues") }
}

/// Size of a file, or of a folder with everything in it. None when it is gone.
fn size_of(path: &Path) -> Option<u64> {
    let m = std::fs::metadata(path).ok()?;
    if !m.is_dir() {
        return Some(m.len());
    }
    Some(std::fs::read_dir(path).ok()?.flatten().filter_map(|e| size_of(&e.path())).sum())
}

impl App {
    /// Files the app keeps: in the library folder, downloaded, or copied from a network folder. Comics opened in place
    /// from elsewhere are the user's own files and aren't offered for deletion here.
    fn stored(&self, c: &Comic) -> bool {
        !c.streamed() && (Path::new(&c.path).starts_with(&self.lib_dir) || !c.source_key.is_empty() || !c.remote.is_empty())
    }

    /// Measure every stored file in the background.
    fn measure_storage(&mut self, ctx: &egui::Context) {
        self.storage.stale = false;
        self.storage.measuring = true;
        let files: Vec<(i64, String)> = self.comics.iter().filter(|c| self.stored(c)).map(|c| (c.id, c.path.clone())).collect();
        let (tx, ctx) = (self.tx.clone(), ctx.clone());
        std::thread::spawn(move || {
            let sizes = files.into_iter().filter_map(|(id, p)| Some((id, size_of(Path::new(&p))?))).collect();
            let cache = CACHES.iter().filter_map(|d| size_of(&app_dir().join(d))).sum();
            let _ = tx.send(Msg::StorageMeasured(sizes, cache));
            ctx.request_repaint();
        });
    }

    pub fn on_storage_measured(&mut self, sizes: HashMap<i64, u64>, cache: u64) {
        self.storage.measuring = false;
        self.storage.sizes = Some(sizes);
        self.storage.cache = cache;
    }

    pub fn storage_ui(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        if (self.storage.stale || self.storage.sizes.is_none()) && !self.storage.measuring {
            self.measure_storage(&ctx);
        }
        egui::Panel::top("storage_top").frame(sortbar::toolbar_frame(ui)).show(ui, |ui| {
            sortbar::app_bar(ui, "storage_top", Default::default(), |ui, part| if part == sortbar::Part::Title { sortbar::title(ui, "Storage") });
        });
        let mut delete: Option<Vec<Comic>> = None;
        egui::CentralPanel::default().show(ui, |ui| {
            let Some(sizes) = &self.storage.sizes else {
                ui.spinner();
                return;
            };
            let groups = groups(&self.comics, sizes);
            let read: Vec<Comic> = groups.iter().flat_map(|g| &g.comics).filter(|c| c.read).cloned().collect();
            let read_bytes: u64 = read.iter().map(|c| sizes[&c.id]).sum();
            let sizes = sizes.clone();
            egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                sortbar::titled_card(ui, "On this device", |ui| {
                    let n = groups.iter().map(|g| g.comics.len()).sum();
                    ui.label(format!("{} in {}", size_text(groups.iter().map(|g| g.bytes).sum()), issues_text(n)));
                    ui.horizontal_wrapped(|ui| {
                        if !read.is_empty() && ui.button(format!("Delete read · {} · {}", issues_text(read.len()), size_text(read_bytes))).clicked() {
                            self.storage.confirm = Some(Ask::Read);
                        }
                        let idle = self.remote_busy.is_empty();
                        let clear = egui::Button::new(format!("Clear cache · {}", size_text(self.storage.cache)));
                        if self.storage.cache > 0 && ui.add_enabled(idle, clear).on_hover_text("Online covers and network comics kept while reading; they load again when needed").clicked() {
                            self.clear_caches();
                        }
                    });
                });
                ui.add_space(8.0);
                if self.storage.confirm == Some(Ask::Read) {
                    self.confirm_delete(ui, "every read issue", &read, read_bytes, &mut delete);
                }
                if groups.is_empty() {
                    widgets::empty_state(ui, "Nothing stored", "Downloaded and imported comics show here.", &[]);
                }
                let row_h = THUMB.y.max(ui.spacing().interact_size.y) + 4.0;
                let mut loads = 0;
                for g in &groups {
                    let first = &g.comics[0];
                    let single = first.series_id.is_none();
                    let title = if single { first.display_title() } else { first.series.clone() };
                    let unread = g.comics.iter().filter(|c| !c.read).count();
                    let state = if unread == 0 { "all read".to_string() } else { format!("{unread} unread") };
                    let line = format!("{} · {} · {state}", size_text(g.bytes), issues_text(g.comics.len()));
                    let ask = Ask::Group(g.key);
                    let open = self.storage.open.contains(&g.key);
                    if self.storage_row(ui, first.id, &title, &line, open, row_h, ask, &mut loads) && !single && !self.storage.open.remove(&g.key) {
                        self.storage.open.insert(g.key);
                    }
                    if self.storage.confirm == Some(ask) {
                        self.confirm_delete(ui, &title, &g.comics, g.bytes, &mut delete);
                    }
                    if open {
                        ui.indent(g.key, |ui| {
                            for c in &g.comics {
                                let title = c.display_title();
                                let line = format!("{}{}", size_text(sizes[&c.id]), if c.read { " · Read" } else { "" });
                                let ask = Ask::Comic(c.id);
                                self.storage_row(ui, c.id, &title, &line, false, row_h, ask, &mut loads);
                                if self.storage.confirm == Some(ask) {
                                    self.confirm_delete(ui, &title, std::slice::from_ref(c), sizes[&c.id], &mut delete);
                                }
                            }
                        });
                    }
                }
            });
        });
        for c in delete.into_iter().flatten() {
            self.delete_comic(&c);
        }
    }

    /// One row with its Delete button; true when the row itself is clicked. Rows off screen only take their space.
    #[allow(clippy::too_many_arguments)]
    fn storage_row(&mut self, ui: &mut egui::Ui, cover: i64, title: &str, line: &str, open: bool, row_h: f32, ask: Ask, loads: &mut usize) -> bool {
        let size = vec2(ui.available_width(), row_h);
        if !ui.is_rect_visible(egui::Rect::from_min_size(ui.cursor().min, size)) {
            ui.allocate_space(size);
            return false;
        }
        let (thumb, name) = widgets::list_row(ui, Row { title, subtitle: line, selected: open, ..Default::default() }, |ui| {
            if ui.button("Delete").clicked() {
                self.storage.confirm = Some(ask);
            }
        });
        let tex = self.cover(ui.ctx(), cover, loads);
        widgets::paint_cover(&ui.painter_at(thumb.rect), thumb.rect, tex.as_ref());
        thumb.clicked() || name.clicked()
    }

    fn confirm_delete(&mut self, ui: &mut egui::Ui, what: &str, comics: &[Comic], bytes: u64, delete: &mut Option<Vec<Comic>>) {
        let title = format!("Delete {what}? {} · {}", issues_text(comics.len()), size_text(bytes));
        let remote = comics.iter().filter(|c| !c.remote.is_empty()).count();
        let detail = if remote == comics.len() {
            "Deletes the copies on this device. The comics stay readable from the network folder."
        } else if remote > 0 {
            "Deletes the files for good and takes the comics out of the library. Copies of network comics stay readable from the network folder."
        } else {
            "Deletes the files for good and takes the comics out of the library."
        };
        match widgets::confirm(ui, &title, detail, &["Delete"]) {
            Confirm::Pick(_) => {
                *delete = Some(comics.to_vec());
                self.storage.confirm = None;
            }
            Confirm::Cancel => self.storage.confirm = None,
            Confirm::Waiting => {}
        }
    }

    /// Delete a comic's file and take it out of the library; a copy of a network comic is only dropped back to
    /// reading from the network. A file that can't be deleted keeps its comic.
    pub(crate) fn delete_comic(&mut self, c: &Comic) {
        // The open book holds its file.
        if self.reader.as_ref().is_some_and(|r| r.comic_id == c.id) {
            self.reader = None;
        }
        if !c.remote.is_empty() {
            self.remove_download(c.id);
            return;
        }
        let p = Path::new(&c.path);
        let res = if p.is_dir() { std::fs::remove_dir_all(p) } else { std::fs::remove_file(p) };
        if let Err(e) = res
            && e.kind() != std::io::ErrorKind::NotFound
        {
            self.status = format!("Could not delete {}: {e}", c.path);
            return;
        }
        // The series folder goes with its last comic (only an empty folder can be removed this way).
        if let Some(dir) = p.parent().filter(|d| d.starts_with(&self.lib_dir) && *d != self.lib_dir) {
            let _ = std::fs::remove_dir(dir);
        }
        self.db.forget_file(c);
        self.drop_comic(c.id);
    }

    /// Take a comic out of the library, leaving its file alone.
    pub(crate) fn drop_comic(&mut self, id: i64) {
        self.db.remove_comic(id);
        let _ = std::fs::remove_file(app_dir().join("covers").join(format!("{id}.jpg")));
        self.covers.remove(&id);
        self.comics_dirty = true;
    }

    fn clear_caches(&mut self) {
        for dir in CACHES {
            for f in std::fs::read_dir(app_dir().join(dir)).into_iter().flatten().flatten() {
                let _ = std::fs::remove_file(f.path());
            }
        }
        self.storage.stale = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn groups_by_series_largest_first() {
        let c = |id, series: Option<i64>, number: &str| Comic { id, series_id: series, number: number.into(), ..Default::default() };
        let comics = [c(1, Some(7), "10"), c(2, Some(7), "2"), c(3, None, ""), c(4, Some(8), "1"), c(5, Some(8), "2")];
        // 5 has no size: streamed, or its file is gone.
        let sizes = HashMap::from([(1, 10), (2, 20), (3, 100), (4, 5)]);
        let got: Vec<_> = groups(&comics, &sizes).iter().map(|g| (g.key, g.bytes, g.comics.iter().map(|c| c.id).collect::<Vec<_>>())).collect();
        assert_eq!(got, [(-3, 100, vec![3]), (7, 30, vec![2, 1]), (8, 5, vec![4])]);
    }

    #[test]
    fn sizes_files_and_folders() {
        let dir = std::env::temp_dir().join(format!("panelpeeper-size-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("in")).unwrap();
        std::fs::write(dir.join("a"), [0; 10]).unwrap();
        std::fs::write(dir.join("in/b"), [0; 5]).unwrap();
        assert_eq!((size_of(&dir), size_of(&dir.join("a")), size_of(&dir.join("gone"))), (Some(15), Some(10), None));
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!((size_text(3 << 19), size_text(87 << 20), size_text(1229 << 20)), ("1.5 MB".into(), "87 MB".into(), "1.2 GB".into()));
    }
}

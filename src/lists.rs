//! Custom lists (reading orders, favourites…) of local comics and Metron issues.

use crate::metron::MIssue;
use crate::status::{FileStatus, ReadStatus, Status};
use crate::widgets::Next;
use crate::{theme, widgets, App};

/// Choice from an "Add to list" menu.
#[derive(Clone, Copy, Debug)]
pub enum ListPick {
    Existing(i64),
    New,
}

#[derive(Default)]
pub struct ListsState {
    /// (id, name, item count), kept in sync with the database for menus.
    pub cache: Vec<(i64, String, i64)>,
    selected: Option<i64>,
    rename: String,
    new_name: String,
    confirm_delete: bool,
}

/// "Add to list" submenu. Returns the picked list, if any.
pub fn add_to_list_menu(ui: &mut egui::Ui, lists: &[(i64, String, i64)]) -> Option<ListPick> {
    let mut pick = None;
    ui.menu_button("Add to list…", |ui| {
        for (id, name, _) in lists {
            if ui.button(name).clicked() {
                pick = Some(ListPick::Existing(*id));
                ui.close();
            }
        }
        if !lists.is_empty() {
            ui.separator();
        }
        if ui.button("New list…").clicked() {
            pick = Some(ListPick::New);
            ui.close();
        }
    });
    pick
}

enum Act {
    Select(i64),
    Create,
    Rename(i64),
    Delete(i64),
    Move(i64, bool),
    Remove(i64),
    ReadComic(i64),
    OpenSeries(i64),
    Download(MIssue),
    AddFile(MIssue),
    Cancel(i64),
    Want(i64, bool),
}

impl App {
    pub fn refresh_lists(&mut self) {
        self.lists.cache = self.db.lists();
    }

    /// Add a comic ("comic") or Metron issue ("issue") to a list; `New` creates "List N" first.
    pub fn add_to_list(&mut self, pick: ListPick, kind: &str, reference: i64) {
        let id = match pick {
            ListPick::Existing(id) => id,
            ListPick::New => {
                let id = self
                    .db
                    .create_list(&format!("List {}", self.lists.cache.len() + 1));
                self.lists.selected = Some(id);
                id
            }
        };
        self.db.add_to_list(id, kind, reference);
        self.refresh_lists();
        let name = self
            .lists
            .cache
            .iter()
            .find(|l| l.0 == id)
            .map(|l| l.1.clone())
            .unwrap_or_default();
        self.status = format!("Added to “{name}”");
    }

    /// The list that is open, if it still exists.
    pub fn open_list(&self) -> Option<(i64, String)> {
        self.lists.selected.and_then(|id| self.lists.cache.iter().find(|l| l.0 == id)).map(|l| (l.0, l.1.clone()))
    }

    pub fn close_list(&mut self) {
        self.lists.selected = None;
    }

    /// Library's Lists tab under its app bar. Phones: the list of lists fills the screen until one is opened; the
    /// app bar then shows the list's name and a back button.
    pub fn lists_body(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let mut acts = Vec::new();
        let compact = crate::compact(ui.ctx());
        let open = self.open_list().map(|l| l.0);
        let side = if compact && open.is_none() {
            egui::Panel::left("lists_side")
                .exact_size(ui.available_width())
                .resizable(false)
        } else {
            egui::Panel::left("lists_side").default_size(240.0)
        };
        if !compact || open.is_none() {
            side.frame(crate::sortbar::toolbar_frame(ui).inner_margin(12))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        let edit = ui.add(
                            egui::TextEdit::singleline(&mut self.lists.new_name)
                                .hint_text("New list name")
                                .desired_width(150.0),
                        );
                        crate::widgets::typed(&edit, &self.lists.new_name);
                        let enter =
                            edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                        if (ui.button("Create").clicked() || enter)
                            && !self.lists.new_name.trim().is_empty()
                        {
                            acts.push(Act::Create);
                        }
                    });
                    ui.separator();
                    egui::ScrollArea::vertical().show(ui, |ui| {
                        for (id, name, count) in &self.lists.cache {
                            if ui
                                .selectable_label(
                                    self.lists.selected == Some(*id),
                                    format!("{name}  ({count})"),
                                )
                                .clicked()
                            {
                                acts.push(Act::Select(*id));
                            }
                        }
                        if self.lists.cache.is_empty() {
                            widgets::empty_state(ui, "No lists yet", "Create one here, or use “Add to list” on any comic.", &[]);
                        }
                    });
                });
        }

        egui::CentralPanel::default().show(ui, |ui| {
            let Some(list) = self.lists.selected.filter(|id| self.lists.cache.iter().any(|l| l.0 == *id)) else {
                if !self.lists.cache.is_empty() {
                    widgets::empty_state(ui, "No list open", "Select a list.", &[]);
                }
                return;
            };
            ui.horizontal_wrapped(|ui| {
                let w = if compact { ui.available_width() } else { 260.0 };
                let r = ui.add(egui::TextEdit::singleline(&mut self.lists.rename).desired_width(w).font(egui::TextStyle::Heading));
                crate::widgets::typed(&r, &self.lists.rename);
                if r.lost_focus() && !self.lists.rename.trim().is_empty() {
                    acts.push(Act::Rename(list));
                }
                if !self.lists.confirm_delete && ui.button("Delete list").clicked() {
                    self.lists.confirm_delete = true;
                }
            });
            if self.lists.confirm_delete {
                match widgets::confirm(ui, "Delete this list?", "Comics stay in your library.", &["Delete"]) {
                    widgets::Confirm::Pick(_) => acts.push(Act::Delete(list)),
                    widgets::Confirm::Cancel => self.lists.confirm_delete = false,
                    widgets::Confirm::Waiting => {}
                }
            }
            ui.separator();
            let items = self.db.list_items(list);
            if items.is_empty() {
                widgets::empty_state(ui, "Empty list", "Add comics with “Add to list” from the Library, Pulls or a series page.", &[]);
            }
            let mut loads = 0;
            let wanted: Vec<i64> = self.db.wanted();
            egui::ScrollArea::vertical().id_salt(("list", list)).auto_shrink(false).show(ui, |ui| {
                for (n, it) in items.iter().enumerate() {
                    // Title, status, the tracker issue, and the series the title opens.
                    let (title, st, issue, series) = match it.kind.as_str() {
                        "comic" => match self.comics.iter().find(|c| c.id == it.reference) {
                            Some(c) => {
                                let file = if c.streamed() { FileStatus::OnNetwork } else { FileStatus::OnDevice };
                                (c.display_title(), Some(Status { file, read: crate::status::read_status(c), comic: Some(c.id) }), None, None)
                            }
                            None => (String::new(), None, None, None),
                        },
                        _ => match self.db.issue(it.reference) {
                            Some(is) => (is.label(), Some(self.tracker_status(&is)), Some(is.clone()), Some(is.series_id)),
                            None => (format!("Metron issue {}", it.reference), None, None, None),
                        },
                    };
                    let title = format!("{}. {title}", n + 1);
                    let want = issue.as_ref().map(|is| wanted.contains(&is.id));
                    let (chip, subtitle) = match &st {
                        Some(st) => {
                            let date = issue.as_ref().filter(|_| !st.file.has_file()).map(|i| i.store_date.as_str()).unwrap_or_default();
                            let read = if st.read == ReadStatus::Read { "Read" } else { "" };
                            (st.file.label(), [read, date].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" · "))
                        }
                        None if it.kind == "comic" => ("Removed from library".to_string(), String::new()),
                        None => (String::new(), String::new()),
                    };
                    let color = st.as_ref().map_or(theme::WEAK, |s| s.file.color());
                    let error = st.as_ref().and_then(|s| s.file.error());
                    let row = widgets::Row { title: &title, subtitle: &subtitle, chip: (!chip.is_empty()).then_some((&chip, color)), error, ..Default::default() };
                    let (thumb, title) = widgets::list_row(ui, row, |ui| {
                        if ui.button("Remove").clicked() {
                            acts.push(Act::Remove(it.position));
                        }
                        if ui.add_enabled(n + 1 < items.len(), egui::Button::new("Down")).clicked() {
                            acts.push(Act::Move(it.position, false));
                        }
                        if ui.add_enabled(n > 0, egui::Button::new("Up")).clicked() {
                            acts.push(Act::Move(it.position, true));
                        }
                        if let Some(st) = &st
                            && let Some(next) = widgets::state_pill(ui, &st.file, st.read, want)
                        {
                            match (next, &issue) {
                                (Next::Read, _) => acts.extend(st.comic.map(Act::ReadComic)),
                                (Next::Download | Next::Retry | Next::Find, Some(is)) => acts.push(Act::Download(is.clone())),
                                (Next::AddFile, Some(is)) => acts.push(Act::AddFile(is.clone())),
                                (Next::Cancel, Some(is)) => acts.push(Act::Cancel(is.id)),
                                (Next::Want, Some(is)) => acts.push(Act::Want(is.id, want != Some(true))),
                                _ => {}
                            }
                        }
                    });
                    match it.kind.as_str() {
                        "comic" => self.paint_comic_cover(ui, it.reference, thumb.rect, &mut loads),
                        _ => {
                            let image = self.db.issue(it.reference).map(|i| i.image).unwrap_or_default();
                            self.paint_cover(ui, &image, thumb.rect);
                        }
                    }
                    if let Some(s) = series
                        && title.on_hover_cursor(egui::CursorIcon::PointingHand).clicked()
                    {
                        acts.push(Act::OpenSeries(s));
                    }
                }
            });
        });

        for a in acts {
            match a {
                Act::Select(id) => {
                    self.lists.selected = Some(id);
                    self.lists.confirm_delete = false;
                    self.lists.rename = self.lists.cache.iter().find(|l| l.0 == id).map(|l| l.1.clone()).unwrap_or_default();
                }
                Act::Create => {
                    let id = self.db.create_list(self.lists.new_name.trim());
                    self.lists.new_name.clear();
                    self.refresh_lists();
                    self.lists.selected = Some(id);
                    self.lists.rename = self.lists.cache.iter().find(|l| l.0 == id).map(|l| l.1.clone()).unwrap_or_default();
                }
                Act::Rename(id) => {
                    self.db.rename_list(id, self.lists.rename.trim());
                    self.refresh_lists();
                }
                Act::Delete(id) => {
                    self.db.delete_list(id);
                    self.lists.selected = None;
                    self.lists.confirm_delete = false;
                    self.refresh_lists();
                }
                Act::Move(pos, up) => {
                    if let Some(l) = self.lists.selected {
                        self.db.move_in_list(l, pos, up);
                    }
                }
                Act::Remove(pos) => {
                    if let Some(l) = self.lists.selected {
                        self.db.remove_from_list(l, pos);
                        self.refresh_lists();
                    }
                }
                Act::ReadComic(id) => self.open_comic(&ctx, id),
                Act::OpenSeries(id) => self.open_metron_series(&ctx, id),
                Act::Download(is) => self.find_and_download(&ctx, is, false),
                Act::AddFile(is) => self.add_file_for(&ctx, &is),
                Act::Cancel(id) => self.cancel_issue(id),
                Act::Want(id, on) => {
                    let mut m = self.db.mark("issue", id);
                    m.want = on;
                    self.db.set_mark("issue", id, &m);
                }
            }
        }
        // Keep the rename box in sync when a list was picked from elsewhere (e.g. "New list…").
        if let Some(id) = self.lists.selected
            && self.lists.rename.is_empty()
        {
            self.lists.rename = self.lists.cache.iter().find(|l| l.0 == id).map(|l| l.1.clone()).unwrap_or_default();
        }
    }
}

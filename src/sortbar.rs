//! Shared sort and filter controls used by every list/grid view.

use std::cmp::Ordering;

/// "Sort: <field>" dropdown plus an Ascending/Descending toggle. Returns true when either changed.
pub fn sort_bar<T: Copy + PartialEq>(ui: &mut egui::Ui, id: &str, options: &[(T, &str)], current: &mut T, desc: &mut bool) -> bool {
    let mut changed = false;
    let label = options.iter().find(|o| o.0 == *current).map(|o| o.1).unwrap_or("");
    egui::ComboBox::from_id_salt(id).selected_text(format!("Sort: {label}")).show_ui(ui, |ui| {
        for (value, name) in options {
            changed |= ui.selectable_value(current, *value, *name).changed();
        }
    });
    changed | dir_toggle(ui, desc, "Descending", "Ascending")
}

/// The one sort-direction toggle, next to Sort: shows `on` while set, `off` otherwise. Returns true when flipped.
pub fn dir_toggle(ui: &mut egui::Ui, value: &mut bool, on: &str, off: &str) -> bool {
    let flip = ui.button(if *value { on } else { off }).on_hover_text("Reverse the order").clicked();
    if flip {
        *value = !*value;
    }
    flip
}

/// Text filter box with a Clear button once it has text.
pub fn filter_box(ui: &mut egui::Ui, text: &mut String, hint: &str) -> bool {
    let r = ui.add(egui::TextEdit::singleline(text).hint_text(hint).desired_width(180.0));
    crate::widgets::typed(&r, text);
    r.changed() | clear_button(ui, text)
}

/// × beside a search box with something in it: empties it. True when clicked.
pub fn clear_button(ui: &mut egui::Ui, text: &mut String) -> bool {
    let clicked = !text.is_empty() && ui.button("×").on_hover_text("Clear search").clicked();
    if clicked {
        text.clear();
    }
    clicked
}

/// Card fill: one step up from the window background, so grouped content reads as a surface.
pub fn card_fill(_ui: &egui::Ui) -> egui::Color32 {
    crate::theme::SURFACE
}

/// A raised, rounded surface that groups related controls or information. Fills the available width.
pub fn card<R>(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    egui::Frame::NONE
        .fill(card_fill(ui))
        .stroke(ui.visuals().widgets.noninteractive.bg_stroke)
        .corner_radius(8)
        .inner_margin(12)
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            add(ui)
        })
        .inner
}

/// A card with a heading line.
pub fn titled_card<R>(ui: &mut egui::Ui, title: &str, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    card(ui, |ui| {
        ui.label(egui::RichText::new(title).strong().size(crate::theme::TITLE));
        ui.add_space(4.0);
        add(ui)
    })
}

/// Frame for a view's toolbar panel: card-colored strip with even padding.
pub fn toolbar_frame(ui: &egui::Ui) -> egui::Frame {
    egui::Frame::NONE.fill(card_fill(ui)).inner_margin(egui::Margin::symmetric(12, 8))
}

/// Apply a descending flag to an ascending comparison.
pub fn dir(o: Ordering, desc: bool) -> Ordering {
    if desc { o.reverse() } else { o }
}

/// Case-insensitive "contains" for filters; an empty needle matches everything.
pub fn has(haystack: &str, needle_lower: &str) -> bool {
    needle_lower.is_empty() || haystack.to_lowercase().contains(needle_lower)
}

/// Size of a cover card in a grid, and the height of its cover: `card`/`cover_h` on wide windows; on phones scaled
/// so three columns fill the width (two on very narrow screens). The text under the cover wraps into more lines
/// at that width, so its area grows by a third.
pub fn scaled_card(ctx: &egui::Context, card: egui::Vec2, cover_h: f32) -> (egui::Vec2, f32) {
    if !crate::compact(ctx) {
        return (card, cover_h);
    }
    // Central panel margins (8 a side), the scroll bar and the gaps between cards, from the live style: touch
    // sizing widens the gaps, and a fixed guess let the last column spill past the screen edge.
    let style = ctx.global_style();
    let gap = style.spacing.item_spacing.x;
    let avail = ctx.content_rect().width() - 16.0 - style.spacing.scroll.bar_width - 4.0;
    // 3 across a phone held upright (2 on tiny ones); on its side, as many ~140 point cards as fit.
    let cols = if avail < 330.0 { 2.0 } else { (avail / 140.0).floor().max(3.0) };
    let w = ((avail - gap * (cols - 1.0)) / cols).floor();
    let s = w / card.x;
    (
        egui::vec2(w, cover_h * s + (card.y - cover_h) * 1.35),
        cover_h * s,
    )
}

/// Which part of an [`app_bar`] is asking for.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Part {
    /// Filters, sort and settings, laid out in [`group`]s: in the strip on wide windows, in a sheet on phones.
    More,
    /// [`app_bar`] on phones: the title (a heading, or a picker such as the browse source).
    Title,
    /// [`app_bar`]: the search field ([`search_field`]) and its buttons. Phones show it full width after 🔍.
    Search,
    /// [`app_bar`]: buttons that stay in the bar (on phones laid out right to left, after ⚙); see [`overflow`].
    Actions,
}

/// Whether a view's bar takes the one-row phone layout: on phones, and wherever the bar is under 700 points wide
/// (a tablet held upright, beside the rail). Call it where the bar goes, before [`app_bar`].
pub fn bar_narrow(ui: &egui::Ui) -> bool {
    crate::compact(ui.ctx()) || ui.available_width() < 700.0
}

fn narrow_id() -> egui::Id {
    egui::Id::NULL.with("bar_narrow")
}

/// Inside an [`app_bar`] (and the tabs under it): whether that bar took the phone layout.
pub fn in_narrow_bar(ui: &egui::Ui) -> bool {
    ui.data(|d| d.get_temp::<bool>(narrow_id())).unwrap_or_else(|| crate::compact(ui.ctx()))
}

/// What [`app_bar`] lays out besides the title.
#[derive(Clone, Copy, Default)]
pub struct BarSpec {
    /// A back button before the title, naming where it goes: "‹ Library" on wide windows, "‹" on phones.
    pub back: Option<&'static str>,
    /// A search field (`Part::Search`); phones open it with 🔍.
    pub search: bool,
    /// Options in a sheet (`Part::More`); phones open it with ⚙.
    pub sheet: bool,
}

/// What happened in an [`app_bar`].
#[derive(Clone, Copy, Default)]
pub struct Bar {
    pub back: bool,
    /// The phone search field was closed with ×: clear the query.
    pub search_closed: bool,
}

/// The Activity button at the right end of every app bar: the count and progress the app stored this frame;
/// a click opens or closes the Activity panel.
pub fn activity_button(ui: &mut egui::Ui) {
    let (count, progress) = ui.data(|d| d.get_temp::<(usize, f32)>(egui::Id::NULL.with("activity"))).unwrap_or_default();
    let open_id = egui::Id::NULL.with("activity_open");
    let open = ui.data(|d| d.get_temp::<bool>(open_id).unwrap_or(false));
    if crate::widgets::activity_button(ui, count, progress, open).clicked() {
        ui.data_mut(|d| d.insert_temp(open_id, !open));
    }
}

/// Side of the icon buttons in app bars.
pub const ICON: f32 = 44.0;

/// A frameless button showing one glyph (app bars).
pub fn icon_button(ui: &mut egui::Ui, glyph: &str) -> egui::Response {
    ui.add(egui::Button::new(egui::RichText::new(glyph).size(28.0)).frame(false).min_size(egui::vec2(ICON, ICON)))
}

/// A view's top bar: back, title, search, actions, options, then Activity at the right end. Wide windows: one
/// wrapped strip with the options inline. Phones: one row with the title and icon buttons (🔍 search, ⚙ options
/// sheet, actions); 🔍 turns the whole row into the search field.
pub fn app_bar(ui: &mut egui::Ui, id: &str, spec: BarSpec, mut add: impl FnMut(&mut egui::Ui, Part)) -> Bar {
    let mut bar = Bar::default();
    let narrow = bar_narrow(ui);
    ui.data_mut(|d| d.insert_temp(narrow_id(), narrow));
    let search_id = ui.make_persistent_id(id).with("search_open");
    let sheet_id = ui.make_persistent_id(id).with("options_open");
    let mut searching = spec.search && ui.data(|d| d.get_temp::<bool>(search_id).unwrap_or(false));
    let mut open = ui.data(|d| d.get_temp::<bool>(sheet_id).unwrap_or(false));
    let icon = icon_button;
    if !narrow {
        // Options go in the same sheet as on phones: inline they wrapped into three rows of unlabelled choices.
        ui.horizontal(|ui| {
            ui.set_min_height(ICON);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                activity_button(ui);
                if spec.sheet && icon(ui, "⚙").on_hover_text("Options").clicked() {
                    open = true;
                }
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center).with_main_wrap(true), |ui| {
                    if let Some(parent) = spec.back {
                        bar.back = ui.button(format!("‹ {parent}")).clicked();
                    }
                    add(ui, Part::Title);
                    if spec.search {
                        add(ui, Part::Search);
                    }
                    add(ui, Part::Actions);
                });
            });
        });
        searching = false;
    } else {
    ui.horizontal(|ui| {
        ui.set_min_height(ICON);
        if searching {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if icon(ui, "×").clicked() {
                    searching = false;
                    bar.search_closed = true;
                }
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| add(ui, Part::Search));
            });
            return;
        }
        if spec.back.is_some() && icon(ui, "‹").clicked() {
            bar.back = true;
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            activity_button(ui);
            if spec.sheet && icon(ui, "⚙").clicked() {
                open = true;
            }
            add(ui, Part::Actions);
            if spec.search && icon(ui, "🔍").clicked() {
                searching = true;
                ui.data_mut(|d| d.insert_temp(egui::Id::NULL.with("focus_search"), true));
            }
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| add(ui, Part::Title));
        });
    });
    }
    if open {
        open = !page(ui.ctx(), sheet_id.with("sheet"), "Options", |ui| add(ui, Part::More)).closed;
    }
    ui.data_mut(|d| {
        d.insert_temp(search_id, searching);
        d.insert_temp(sheet_id, open);
    });
    bar
}

/// What came out of a [`page`].
pub struct Page<R> {
    pub inner: R,
    /// It has slid out after ‹, Back or Escape: stop showing it.
    pub closed: bool,
}

/// Where the app leaves the screen insets [left, top, right, bottom] for pages drawn over everything.
pub fn insets_id() -> egui::Id {
    egui::Id::NULL.with("insets")
}

/// How long a [`page`] slides, in seconds.
const SLIDE: f64 = 0.2;

#[derive(Clone, Copy)]
struct Slide {
    opened: f64,
    closing: Option<f64>,
    /// Last frame it was shown in; a gap means it is opening again.
    frame: u64,
}

/// A page over the whole window that slides in from the right, with ‹ and `title` above the scrolling `body`.
/// Call it every frame while it is open. A modal underneath, so nothing behind it reacts.
pub fn page<R>(ctx: &egui::Context, id: egui::Id, title: &str, body: impl FnOnce(&mut egui::Ui) -> R) -> Page<R> {
    let (now, frame) = (ctx.input(|i| i.time), ctx.cumulative_frame_nr());
    let mut slide = ctx.data(|d| d.get_temp::<Slide>(id)).filter(|s| s.frame + 1 >= frame).unwrap_or(Slide { opened: now, closing: None, frame });
    slide.frame = frame;
    let done = |since: f64| ((now - since) / SLIDE).clamp(0.0, 1.0) as f32;
    let shown = match slide.closing {
        Some(since) => 1.0 - egui::emath::easing::cubic_in(done(since)),
        None => egui::emath::easing::cubic_out(done(slide.opened)),
    };
    let screen = ctx.content_rect();
    let dx = screen.width() * (1.0 - shown);
    let [left, top, right, bottom] = ctx.data(|d| d.get_temp::<[f32; 4]>(insets_id())).unwrap_or_default();
    let fill = ctx.global_style().visuals.panel_fill;
    let area = egui::Modal::default_area(id).anchor(egui::Align2::LEFT_TOP, egui::vec2(dx, 0.0)).constrain(false).fade_in(false);
    let modal = egui::Modal::new(id)
        .area(area)
        .frame(egui::Frame::NONE.fill(fill))
        .backdrop_color(egui::Color32::from_black_alpha((100.0 * shown) as u8))
        .show(ctx, |ui| {
            ui.set_width(screen.width());
            ui.set_height(screen.height());
            let mut rect = screen.translate(egui::vec2(dx, 0.0));
            rect.min += egui::vec2(left, top);
            rect.max -= egui::vec2(right, bottom);
            ui.scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| {
                let back = toolbar_frame(ui)
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.set_min_width(ui.available_width());
                            let back = icon_button(ui, "‹").on_hover_text("Back").clicked();
                            self::title(ui, title);
                            back
                        })
                        .inner
                    })
                    .inner;
                let inner = egui::Frame::NONE
                    .inner_margin(12)
                    .show(ui, |ui| {
                        egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                            // A readable column in the middle of wide windows.
                            let all = ui.available_rect_before_wrap();
                            let column = all.shrink2(egui::vec2(((all.width() - 640.0) / 2.0).max(0.0), 0.0));
                            let inner = ui.scope_builder(egui::UiBuilder::new().max_rect(column), body).inner;
                            crate::keep_focus_visible(ui);
                            inner
                        })
                        .inner
                    })
                    .inner;
                (back, inner)
            })
            .inner
        });
    let (back, inner) = modal.inner;
    let escape = || ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
    if slide.closing.is_none() && (back || (modal.is_top_modal && !modal.any_popup_open && escape())) {
        slide.closing = Some(now);
    }
    let closed = slide.closing.is_some_and(|since| now - since >= SLIDE);
    if closed {
        ctx.data_mut(|d| d.remove::<Slide>(id));
    } else {
        ctx.data_mut(|d| d.insert_temp(id, slide));
    }
    if slide.closing.is_some() || shown < 1.0 {
        ctx.request_repaint();
    }
    Page { inner, closed }
}

/// A view's search box: `wide` points wide on wide windows, the rest of the row on phones (keeping `keep` points
/// for buttons after it), and its × on wide windows (the phone bar has its own). Takes the keyboard focus when the
/// phone app bar has just opened it. Returns the box, and whether × was clicked.
pub fn search_field(ui: &mut egui::Ui, text: &mut String, hint: &str, wide: f32, keep: f32) -> (egui::Response, bool) {
    let w = if in_narrow_bar(ui) { (ui.available_width() - keep).max(80.0) } else { wide };
    let r = ui.add(egui::TextEdit::singleline(text).hint_text(hint).desired_width(w));
    crate::widgets::typed(&r, text);
    if ui.data_mut(|d| d.remove_temp::<bool>(egui::Id::NULL.with("focus_search"))).unwrap_or(false) {
        r.request_focus();
    }
    let cleared = !in_narrow_bar(ui) && clear_button(ui, text);
    (r, cleared)
}

/// Less-used actions: a "…" menu on phones, plain buttons in the strip on wide windows.
pub fn overflow(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui)) {
    if in_narrow_bar(ui) {
        ui.menu_button(egui::RichText::new("…").size(crate::theme::HEADING), add);
    } else {
        add(ui);
    }
}

/// A view's title in its app bar.
pub fn title(ui: &mut egui::Ui, text: &str) {
    ui.add(egui::Label::new(egui::RichText::new(text).heading()).truncate());
}

/// One section of a toolbar's `More` part: inline after a separator in the wide strip, or a titled row of
/// wrapped controls in the phone sheet.
pub fn group(ui: &mut egui::Ui, title: &str, add: impl FnOnce(&mut egui::Ui)) {
    if ui.layout().main_dir().is_horizontal() {
        ui.separator();
        add(ui);
    } else {
        ui.add_space(6.0);
        ui.label(egui::RichText::new(title).strong());
        ui.horizontal_wrapped(add);
    }
}

/// A detail page's info column (cover, description): a left panel on wide windows, a scrolling strip over the
/// content on phones, where a side column would leave no room.
pub fn info_panel(ui: &egui::Ui, id: &str, wide: f32) -> egui::Panel {
    if crate::compact(ui.ctx()) {
        // Own id: a shared one would hand the full-width top strip's size to the left panel after rotating.
        let h = ui.ctx().content_rect().height() * 0.25;
        egui::Panel::top(format!("{id}_top")).resizable(false).default_size(h).max_size(h)
    } else {
        egui::Panel::left(id).default_size(wide).max_size(ui.ctx().content_rect().width() * 0.4)
    }
}

/// A detail page's cover with `rest` (title, facts, buttons) under it on wide windows; on phones a small
/// cover with `rest` beside it, so the info strip stays short. Returns the cover's rect to paint into.
pub fn info_head(ui: &mut egui::Ui, wide: egui::Vec2, rest: impl FnOnce(&mut egui::Ui)) -> egui::Rect {
    if crate::compact(ui.ctx()) {
        ui.horizontal_top(|ui| {
            let (rect, _) = ui.allocate_exact_size(wide * 0.4, egui::Sense::hover());
            ui.vertical(rest);
            rect
        })
        .inner
    } else {
        let (rect, _) = ui.allocate_exact_size(wide, egui::Sense::hover());
        rest(ui);
        rect
    }
}

/// Label/control rows: a two-column grid on wide windows; on phones each label sits above its control.
/// Rows end with `ui.end_row()` either way.
pub fn form(ui: &mut egui::Ui, id: &str, add: impl FnOnce(&mut egui::Ui)) {
    if crate::compact(ui.ctx()) {
        ui.vertical(add);
    } else {
        egui::Grid::new(id)
            .num_columns(2)
            .spacing([24.0, 10.0])
            .min_col_width(170.0)
            .show(ui, add);
    }
}

/// Sub-tabs of a view. Phones get one full-width row of equal segments, so they never wrap.
pub fn tabs<T: Copy + PartialEq>(ui: &mut egui::Ui, current: &mut T, options: &[(T, &str)]) {
    if !in_narrow_bar(ui) {
        for (v, label) in options {
            ui.selectable_value(current, *v, egui::RichText::new(*label).size(crate::theme::NAV));
        }
        return;
    }
    let w = (ui.available_width() - ui.spacing().item_spacing.x * (options.len() as f32 - 1.0))
        / options.len() as f32;
    ui.horizontal(|ui| {
        for (v, label) in options {
            let b =
                egui::Button::selectable(*current == *v, egui::RichText::new(*label).size(crate::theme::BODY))
                    .min_size(egui::vec2(w, 40.0));
            if ui.add_sized(egui::vec2(w, 40.0), b).clicked() {
                *current = *v;
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn page_closes_after_sliding_out() {
        let ctx = egui::Context::default();
        let run = |time: f64, escape: bool| {
            let mut input = egui::RawInput { time: Some(time), ..Default::default() };
            if escape {
                input.events.push(egui::Event::Key { key: egui::Key::Escape, physical_key: None, pressed: true, repeat: false, modifiers: Default::default() });
            }
            let mut closed = false;
            ctx.run_ui(input, |ui| closed = page(ui.ctx(), egui::Id::NULL.with("p"), "Page", |ui| ui.label("x")).closed).textures_delta.clear();
            closed
        };
        assert!(!run(0.0, false) && !run(1.0, false), "stays open");
        assert!(!run(1.1, true), "Escape starts the slide");
        assert!(!run(1.2, false), "still sliding");
        assert!(run(1.4, false), "gone");
        assert!(!run(1.5, false), "opens again");
    }

    /// × shows beside a search box with text in it, and empties it.
    #[test]
    fn the_x_clears_a_search() {
        let ctx = egui::Context::default();
        let mut text = "batman".to_string();
        // One frame of the bar on a wide window: where the box ends, and whether × was clicked.
        let run = |text: &mut String, events: Vec<egui::Event>| {
            let input = egui::RawInput { events, screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1200.0, 800.0))), ..Default::default() };
            let mut got = (egui::Pos2::ZERO, false, 0.0);
            ctx.run_ui(input, |ui| {
                app_bar(ui, "bar", BarSpec { search: true, ..Default::default() }, |ui, part| {
                    if part == Part::Search {
                        let (r, cleared) = search_field(ui, text, "Search", 240.0, 0.0);
                        got = (r.rect.right_center() + egui::vec2(ui.spacing().item_spacing.x + 8.0, 0.0), cleared, ui.cursor().left());
                    }
                });
            })
            .textures_delta
            .clear();
            got
        };
        run(&mut text, vec![]);
        let (pos, cleared, with_x) = run(&mut text, vec![]);
        assert!(!cleared && text == "batman");
        let (button, modifiers) = (egui::PointerButton::Primary, egui::Modifiers::NONE);
        let click = [true, false].map(|pressed| egui::Event::PointerButton { pos, button, pressed, modifiers });
        let events = [egui::Event::PointerMoved(pos)].into_iter().chain(click).collect();
        assert!(run(&mut text, events).1 && text.is_empty(), "cleared");
        assert!(run(&mut text, vec![]).2 < with_x, "no × without text");
    }

    #[test]
    fn a_tap_right_after_closing_reaches_the_view() {
        let ctx = egui::Context::default();
        let mut open = false;
        let mut run = |time: f64, events: Vec<egui::Event>| {
            let input = egui::RawInput { time: Some(time), events, screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(400.0, 800.0))), ..Default::default() };
            let mut out = ctx.run_ui(input, |ui| {
                if ui.add_sized([100.0, 100.0], egui::Button::new("open")).clicked() {
                    open = true;
                }
                if open {
                    open = !page(ui.ctx(), egui::Id::NULL.with("p"), "Page", |ui| ui.label("x")).closed;
                }
            });
            out.textures_delta.clear();
            let again = out.viewport_output.values().any(|v| v.repaint_delay.is_zero());
            (open, again)
        };
        let tap = || {
            let (pos, button, modifiers) = (egui::pos2(50.0, 50.0), egui::PointerButton::Primary, egui::Modifiers::NONE);
            vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton { pos, button, pressed: true, modifiers },
                egui::Event::PointerButton { pos, button, pressed: false, modifiers },
                egui::Event::PointerGone,
            ]
        };
        let escape = || vec![egui::Event::Key { key: egui::Key::Escape, physical_key: None, pressed: true, repeat: false, modifiers: Default::default() }];
        let mut t = 0.0;
        // Frames as the app gets them: only while something asks for a repaint.
        let mut settle = |events: Vec<egui::Event>| {
            t += 1.0;
            let (mut open, mut again) = run(t, events);
            while again {
                t += 0.05;
                (open, again) = run(t, vec![]);
            }
            open
        };
        settle(vec![]);
        for _ in 0..3 {
            assert!(settle(tap()), "opens");
            assert!(!settle(escape()), "closes");
        }
    }
}

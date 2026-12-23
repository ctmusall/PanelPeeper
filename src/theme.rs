//! The app's one look: a dark palette, a five-step type scale and the egui style built from them.

use egui::{Color32, CornerRadius, Stroke};

/// Page background.
pub const BG: Color32 = Color32::from_rgb(0x0e, 0x0f, 0x12);
/// Cards, bars, the rail.
pub const SURFACE: Color32 = Color32::from_rgb(0x17, 0x19, 0x1d);
/// Buttons, fields, cover placeholders.
pub const RAISED: Color32 = Color32::from_rgb(0x20, 0x23, 0x2a);
/// Hovered and selected controls.
pub const HI: Color32 = Color32::from_rgb(0x34, 0x39, 0x44);
/// Borders and separators.
pub const LINE: Color32 = Color32::from_rgb(0x2b, 0x2f, 0x37);
pub const TEXT: Color32 = Color32::from_rgb(0xec, 0xee, 0xf2);
pub const WEAK: Color32 = Color32::from_rgb(0x95, 0x9b, 0xa6);
/// Progress, primary buttons, links.
pub const ACCENT: Color32 = Color32::from_rgb(0x4f, 0x8d, 0xff);
pub const ON_DEVICE: Color32 = Color32::from_rgb(0x3e, 0xcf, 0x8e);
pub const ON_NETWORK: Color32 = Color32::from_rgb(0xa1, 0x8f, 0xff);
/// Failures and destructive actions.
pub const FAILED: Color32 = Color32::from_rgb(0xff, 0x5d, 0x52);
/// Pulled series, wanted issues.
pub const PULLED: Color32 = Color32::from_rgb(0xe6, 0xb4, 0x22);
/// Text on a light badge fill.
pub const INK_DARK: Color32 = Color32::from_rgb(0x08, 0x09, 0x0b);
/// Badge fill over a cover when the badge has no status colour.
pub const SCRIM: Color32 = Color32::from_black_alpha(180);

/// Type scale.
pub const SMALL: f32 = 14.0;
pub const BODY: f32 = 16.0;
/// Navigation: the rail's destinations and a view's tabs.
pub const NAV: f32 = 18.0;
pub const TITLE: f32 = 20.0;
pub const HEADING: f32 = 24.0;

pub const RADIUS: u8 = 8;

/// Text colour that reads on a badge `fill`: dark on light colours, white on dark ones, normal text on a scrim.
pub fn ink_on(fill: Color32) -> Color32 {
    if fill.a() < 255 {
        return TEXT;
    }
    let l = (fill.r() as u32 * 299 + fill.g() as u32 * 587 + fill.b() as u32 * 114) / 1000;
    if l > 150 { INK_DARK } else { Color32::WHITE }
}

/// Dark theme and sizes. `touch` keeps 44 point hit targets; text is the same size either way.
pub fn apply(ctx: &egui::Context, touch: bool) {
    ctx.set_theme(egui::Theme::Dark);
    ctx.style_mut_of(egui::Theme::Dark, |s| {
        let d = egui::Style::default();
        s.spacing = d.spacing.clone();
        use egui::{FontFamily::*, FontId, TextStyle};
        s.text_styles = [
            (TextStyle::Small, FontId::new(SMALL, Proportional)),
            (TextStyle::Body, FontId::new(BODY, Proportional)),
            (TextStyle::Button, FontId::new(BODY, Proportional)),
            (TextStyle::Heading, FontId::new(HEADING, Proportional)),
            (TextStyle::Monospace, FontId::new(BODY, Monospace)),
        ]
        .into();
        if touch {
            s.spacing.interact_size = egui::vec2(44.0, 44.0);
            s.spacing.item_spacing = egui::vec2(12.0, 12.0);
            s.spacing.button_padding = egui::vec2(16.0, 12.0);
            s.spacing.scroll.bar_width = 16.0;
        } else {
            s.spacing.item_spacing = egui::vec2(8.0, 8.0);
            s.spacing.button_padding = egui::vec2(12.0, 6.0);
            s.spacing.interact_size.y = 32.0;
        }
        s.spacing.window_margin = egui::Margin::same(if touch { 16 } else { 12 });
        s.visuals = visuals();
    });
}

fn visuals() -> egui::Visuals {
    let mut v = egui::Visuals::dark();
    let r = CornerRadius::same(RADIUS);
    let w = |fill: Color32, stroke: Stroke, fg: f32| egui::style::WidgetVisuals {
        bg_fill: fill,
        weak_bg_fill: fill,
        bg_stroke: stroke,
        corner_radius: r,
        fg_stroke: Stroke::new(fg, TEXT),
        expansion: 0.0,
    };
    v.widgets.noninteractive = w(SURFACE, Stroke::new(1.0, LINE), 1.0);
    v.widgets.inactive = w(RAISED, Stroke::new(1.0, LINE), 1.0);
    v.widgets.hovered = w(HI, Stroke::new(1.0, HI), 1.5);
    v.widgets.active = w(HI, Stroke::new(1.0, ACCENT), 2.0);
    v.widgets.open = w(HI, Stroke::new(1.0, LINE), 1.0);
    v.weak_text_color = Some(WEAK);
    v.selection.bg_fill = HI;
    // Also the text colour of selected buttons and of progress bar labels, so not the accent.
    v.selection.stroke = Stroke::new(1.0, TEXT);
    v.hyperlink_color = ACCENT;
    v.faint_bg_color = SURFACE;
    v.extreme_bg_color = BG;
    v.text_edit_bg_color = Some(BG);
    v.code_bg_color = RAISED;
    v.warn_fg_color = PULLED;
    v.error_fg_color = FAILED;
    v.window_corner_radius = r;
    v.menu_corner_radius = r;
    v.window_fill = SURFACE;
    v.window_stroke = Stroke::new(1.0, LINE);
    v.panel_fill = BG;
    v
}

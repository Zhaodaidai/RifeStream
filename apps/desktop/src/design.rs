//! Cinema tokens and native CPUI component composition (pinned CPUI 0.1.4).
use cpui::{Color, FontSet, FontSpec, IconName, Options, Style, Theme, Ui};
pub const BG: Color = Color::hex(0x0a101a);
pub const SIDE: Color = Color::hex(0x101927);
// Queue surfaces stay quieter than content panels, with a raised now-playing card.
pub const QUEUE: Color = Color::hex(0x0d1622);
pub const QUEUE_CARD: Color = Color::hex(0x142536);
pub const QUEUE_ACTIVE_HOVER: Color = Color::hex(0x245363);
pub const PANEL: Color = Color::hex(0x172438);
pub const HOVER: Color = Color::hex(0x20344a);
pub const SELECTED: Color = Color::hex(0x1c4050);
pub const TEXT: Color = Color::hex(0xf1f6ff);
pub const SECONDARY: Color = Color::hex(0xa6b7cb);
pub const QUIET: Color = Color::hex(0x8197b1);
pub const ACCENT: Color = Color::hex(0x55dfce);
pub const SUCCESS: Color = Color::hex(0x3ebf91);
pub const WARNING: Color = Color::hex(0xe5b567);
pub const ERROR: Color = Color::hex(0xe56b76);
pub const LINE: Color = Color::hex(0x243449);
pub fn theme() -> Theme {
    Theme {
        background: BG,
        foreground: TEXT,
        surface: PANEL,
        muted: HOVER,
        muted_foreground: SECONDARY,
        border: LINE,
        border_strong: QUIET,
        accent: ACCENT,
        accent_hover: Color::hex(0x83f1e2),
        accent_active: Color::hex(0x39c3b6),
        accent_foreground: BG,
        secondary: SELECTED,
        secondary_foreground: TEXT,
        danger: ERROR,
        danger_hover: Color::hex(0xec7e88),
        danger_active: Color::hex(0xd85d68),
        danger_foreground: BG,
        success: SUCCESS,
        success_foreground: BG,
        warning: WARNING,
        warning_foreground: BG,
        ring: ACCENT.alpha(0.5),
        shadow: BG.alpha(0.),
        scrim: BG.alpha(0.72),
        tooltip: SELECTED,
        tooltip_foreground: TEXT,
        selection: SELECTED,
        font_size: 13.,
        font_size_sm: 11.,
        font_size_heading: 15.,
        font_size_title: 23.,
        radius_sm: 4.,
        radius: 7.,
        radius_lg: 10.,
        control_height_sm: 26.,
        control_height: 30.,
        control_height_lg: 34.,
        row_height: 32.,
        spacing: 8.,
        motion: 0.,
        ..Theme::dark()
    }
}
pub fn fonts() -> FontSet {
    let mut fonts = FontSet::default();
    fonts.ui = vec![
        FontSpec::Name("Segoe UI".into()),
        FontSpec::Name("Microsoft YaHei UI".into()),
    ];
    fonts
}
pub fn logo() -> &'static cpui::Bitmap {
    static ICON: std::sync::OnceLock<cpui::Bitmap> = std::sync::OnceLock::new();
    ICON.get_or_init(|| cpui::Bitmap::from_png(include_bytes!("../assets/rife.png")).unwrap())
}
pub fn options() -> Options {
    Options::new("rife")
        .icon(logo().clone())
        .decorations(false)
        .size(1240, 820)
        .min_size(800, 600)
        .theme(theme())
        .fonts(fonts())
}
pub fn rail() -> Style {
    Style::column().w(192).h_fill().bg(SIDE).p(12).gap(4)
}
pub fn icon_button(ui: &mut Ui<'_>, icon: IconName, label: &str) -> bool {
    ui.button(label)
        .ghost()
        .small()
        .icon(icon)
        .icon_only()
        .tooltip(label)
        .clicked()
}
pub fn tag(ui: &mut Ui<'_>, text: &str, color: Color) {
    ui.row()
        .bg(PANEL)
        .rounded(4)
        .px(8)
        .py(4)
        .gap(6)
        .children(|ui| {
            ui.icon(IconName::Circle).size(10).text_color(color);
            ui.text(text).text_sm().text_color(color);
        });
}
pub fn section(ui: &mut Ui<'_>, title: &str, description: &str) {
    ui.column().w_fill().gap(4).pt(8).children(|ui| {
        ui.heading(title).font_semibold();
        if !description.is_empty() {
            ui.text(description).text_sm().muted();
        }
    });
}
pub fn phase(value: &str) -> (&'static str, Color) {
    match value {
        "ready" => ("播放就绪", SUCCESS),
        "preparing" => ("正在准备", WARNING),
        "failed" => ("播放失败", ERROR),
        _ => ("空闲", SECONDARY),
    }
}
pub fn clock(seconds: f64) -> String {
    let t = seconds.max(0.) as u64;
    format!("{:02}:{:02}:{:02}", t / 3600, t / 60 % 60, t % 60)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn compact_dark_tokens() {
        let t = theme();
        assert_eq!(t.background, BG);
        assert_eq!(t.font_size, 13.);
        assert_eq!(t.motion, 0.);
        assert_eq!(t.control_height, 30.);
        assert_eq!(fonts().ui.len(), 2);
        assert_eq!(clock(391.266), "00:06:31");
    }
}

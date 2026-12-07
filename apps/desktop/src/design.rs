//! Linear-inspired tokens and native CPUI component composition (pinned CPUI 0.1.4).
use cpui::{Color, FontSet, FontSpec, IconName, Options, Style, Theme, Ui};
pub const BG: Color = Color::hex(0x101114);
pub const SIDE: Color = Color::hex(0x17181d);
pub const PANEL: Color = Color::hex(0x191a20);
pub const HOVER: Color = Color::hex(0x25262e);
pub const SELECTED: Color = Color::hex(0x292a35);
pub const TEXT: Color = Color::hex(0xe8e8ed);
pub const SECONDARY: Color = Color::hex(0x92939e);
pub const QUIET: Color = Color::hex(0x666875);
pub const ACCENT: Color = Color::hex(0x8585ff);
pub const SUCCESS: Color = Color::hex(0x3ebf91);
pub const WARNING: Color = Color::hex(0xe5b567);
pub const ERROR: Color = Color::hex(0xe56b76);
pub const LINE: Color = Color::hex(0x292a31);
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
        accent_hover: Color::hex(0x9393ff),
        accent_active: Color::hex(0x7777ec),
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
        font_size_title: 20.,
        radius_sm: 4.,
        radius: 5.,
        radius_lg: 6.,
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
pub fn options() -> Options {
    Options::new("rife")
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

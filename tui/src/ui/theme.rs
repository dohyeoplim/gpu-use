use ratatui::style::Color;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ThemeMode {
    Dark,
    Light,
}

impl ThemeMode {
    pub fn toggle(self) -> Self {
        match self {
            ThemeMode::Dark => ThemeMode::Light,
            ThemeMode::Light => ThemeMode::Dark,
        }
    }
}

pub struct Palette {
    pub bar_bg: Color,
    pub bar_fg: Color,
    pub badge_bg: Color,
    pub badge_fg: Color,
    pub border: Color,
    pub border_focus: Color,
    pub text: Color,
    pub muted: Color,
    pub accent: Color,
    pub ephemeral: Color,
    pub ok: Color,
    pub warn: Color,
    pub err: Color,
    pub high_util: Color,
    pub select_bg: Color,
    pub select_fg: Color,
}

pub fn palette(mode: ThemeMode) -> Palette {
    match mode {
        ThemeMode::Dark => Palette {
            bar_bg: Color::Rgb(24, 28, 36),
            bar_fg: Color::Rgb(220, 226, 236),
            badge_bg: Color::Cyan,
            badge_fg: Color::Black,
            border: Color::DarkGray,
            border_focus: Color::Cyan,
            text: Color::Rgb(228, 232, 240),
            muted: Color::Rgb(135, 145, 160),
            accent: Color::Cyan,
            ephemeral: Color::LightMagenta,
            ok: Color::Green,
            warn: Color::Yellow,
            err: Color::LightRed,
            high_util: Color::LightMagenta,
            select_bg: Color::Rgb(38, 49, 68),
            select_fg: Color::White,
        },
        ThemeMode::Light => Palette {
            bar_bg: Color::Rgb(232, 236, 243),
            bar_fg: Color::Rgb(28, 34, 45),
            badge_bg: Color::Rgb(15, 118, 110),
            badge_fg: Color::White,
            border: Color::Rgb(165, 175, 190),
            border_focus: Color::Rgb(15, 118, 110),
            text: Color::Rgb(28, 34, 45),
            muted: Color::Rgb(105, 115, 130),
            accent: Color::Rgb(14, 116, 144),
            ephemeral: Color::Rgb(147, 51, 234),
            ok: Color::Rgb(21, 128, 61),
            warn: Color::Rgb(180, 83, 9),
            err: Color::Rgb(185, 28, 28),
            high_util: Color::Rgb(147, 51, 234),
            select_bg: Color::Rgb(214, 229, 248),
            select_fg: Color::Rgb(15, 23, 42),
        },
    }
}

pub fn util_color(pct: u8, p: &Palette) -> Color {
    if pct >= 80 {
        p.high_util
    } else if pct >= 30 {
        p.warn
    } else if pct > 0 {
        p.accent
    } else {
        p.ok
    }
}

pub fn temp_color(temp_c: u8, p: &Palette) -> Color {
    if temp_c >= 75 {
        p.err
    } else if temp_c >= 58 {
        p.warn
    } else {
        p.ok
    }
}

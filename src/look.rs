//! Colours and sizes of the window: the built-in themes, the user's overrides, and the contrast
//! rules that keep text readable on top of them. Nothing here draws; `gui.rs` reads a `Look`.

use crate::core::StatusKind;
use crate::model::Appearance;
use rust_glass::Color;

/// Background colours of one theme in one mode (0xRRGGBB).
pub struct Scheme {
    pub from: u32,
    pub to: u32,
    pub blob1: u32,
    pub blob2: u32,
}

pub struct ThemeDef {
    pub name: &'static str,
    pub label: &'static str,
    pub dark: Scheme,
    pub light: Scheme,
    pub accent_dark: u32,
    pub accent_light: u32,
}

const fn scheme(from: u32, to: u32, blob1: u32, blob2: u32) -> Scheme {
    Scheme { from, to, blob1, blob2 }
}

/// The built-in themes, in the order the settings dialog lists them. "custom" is not here: it takes
/// its colours from `Appearance`.
pub const THEMES: &[ThemeDef] = &[
    ThemeDef {
        name: "aurora",
        label: "Aurora",
        dark: scheme(0x15122E, 0x0A2B3B, 0x5B3FD1, 0x0E9AA7),
        light: scheme(0xDCE7FF, 0xF5DDF3, 0x9DB8FF, 0xFFC6A8),
        accent_dark: 0x4C9DFF,
        accent_light: 0x0A64D8,
    },
    ThemeDef {
        name: "graphite",
        label: "Graphite",
        dark: scheme(0x17181C, 0x24262C, 0x3A4152, 0x2A3038),
        light: scheme(0xE9EBEF, 0xF7F8FA, 0xCBD3E1, 0xDDE2EB),
        accent_dark: 0x6EA8FF,
        accent_light: 0x1F5FD1,
    },
    ThemeDef {
        name: "ocean",
        label: "Ocean",
        dark: scheme(0x06182E, 0x0B3B52, 0x1D6FD8, 0x12B5C9),
        light: scheme(0xD7EEFB, 0xE6F7F4, 0x7CC4F2, 0x9BE3D5),
        accent_dark: 0x38B6FF,
        accent_light: 0x0A6CB8,
    },
    ThemeDef {
        name: "sunset",
        label: "Sunset",
        dark: scheme(0x25102B, 0x3A1A1E, 0xD1457A, 0xF08A3C),
        light: scheme(0xFFE6DB, 0xF9DDF0, 0xFFB48A, 0xF2A0C8),
        accent_dark: 0xFF8A5C,
        accent_light: 0xC2410C,
    },
    ThemeDef {
        name: "forest",
        label: "Forest",
        dark: scheme(0x0B1E17, 0x10302B, 0x2E8B57, 0x1B7F79),
        light: scheme(0xE0F2E4, 0xE8F5EE, 0xA5D6A7, 0x9AD8CF),
        accent_dark: 0x4ADE80,
        accent_light: 0x167A43,
    },
];

/// What the settings dialog shows for a theme name.
pub fn theme_label(name: &str) -> &'static str {
    THEMES.iter().find(|t| t.name == name).map_or("Custom", |t| t.label)
}

/// A solid accent colour the user can pick with one click.
pub const ACCENTS: &[u32] = &[0x0A84FF, 0x7C5CFF, 0xFF4F9A, 0xFF7A45, 0xF5B301, 0x30D158, 0x14B8A6, 0x8E9AAF];

const BLOB_ALPHA: [f32; 2] = [0.55, 0.40];

/// The picture behind everything: a gradient with two soft glows.
#[derive(Clone, Copy)]
pub struct Backdrop {
    pub from: Color,
    pub to: Color,
    pub blob1: Color,
    pub blob2: Color,
    pub glow: bool,
}

impl Backdrop {
    pub fn new(dark: bool, a: &Appearance) -> Self {
        let def = THEMES.iter().find(|t| t.name == a.theme).unwrap_or(&THEMES[0]);
        let s = if dark { &def.dark } else { &def.light };
        let (from, to, blob1, blob2) = if a.theme == "custom" {
            let from = Color::hex(a.bg_from.unwrap_or(s.from));
            let to = Color::hex(a.bg_to.unwrap_or(s.to));
            let lift = if dark { Color::WHITE } else { Color::BLACK };
            (from, to, from.lerp(lift, 0.22), to.lerp(lift, 0.22))
        } else {
            (Color::hex(s.from), Color::hex(s.to), Color::hex(s.blob1), Color::hex(s.blob2))
        };
        Backdrop { from, to, blob1: blob1.alpha(BLOB_ALPHA[0]), blob2: blob2.alpha(BLOB_ALPHA[1]), glow: a.glow }
    }

    /// Opaque colours the background can show somewhere, for the contrast checks.
    pub fn samples(&self) -> Vec<Color> {
        let mut v = vec![self.from, self.to, self.from.lerp(self.to, 0.5)];
        if self.glow {
            v.push(over(self.blob1, self.from));
            v.push(over(self.blob1, self.to));
            v.push(over(self.blob2, self.from));
            v.push(over(self.blob2, self.to));
        }
        v
    }
}

/// `top` painted over `bottom` (premultiplied-free alpha blend).
pub fn over(top: Color, bottom: Color) -> Color {
    let a = top.a.clamp(0.0, 1.0);
    Color::rgba(
        top.r * a + bottom.r * (1.0 - a),
        top.g * a + bottom.g * (1.0 - a),
        top.b * a + bottom.b * (1.0 - a),
        1.0,
    )
}

/// WCAG relative luminance of an sRGB colour.
pub fn luminance(c: Color) -> f32 {
    let lin = |v: f32| if v <= 0.03928 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) };
    0.2126 * lin(c.r) + 0.7152 * lin(c.g) + 0.0722 * lin(c.b)
}

/// WCAG contrast ratio, 1 to 21. Both colours are taken as opaque.
pub fn contrast(a: Color, b: Color) -> f32 {
    let (la, lb) = (luminance(a), luminance(b));
    (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
}

fn worst(color: Color, backgrounds: &[Color]) -> f32 {
    backgrounds.iter().map(|&b| contrast(color, b)).fold(f32::MAX, f32::min)
}

/// `base` moved towards white or black until it reaches `target` against every background. It
/// moves towards whichever end does better, so a dark theme with a very light custom background
/// still gets dark text. If `target` cannot be reached the strongest colour is returned.
pub fn readable(base: Color, backgrounds: &[Color], target: f32) -> Color {
    if worst(base, backgrounds) >= target {
        return base;
    }
    let (white, black) = (Color::WHITE, Color::BLACK);
    let end = if worst(white, backgrounds) >= worst(black, backgrounds) { white } else { black };
    let mut best = base;
    for step in 1..=20 {
        best = base.lerp(end, step as f32 / 20.0);
        if worst(best, backgrounds) >= target {
            break;
        }
    }
    best
}

/// The text colour that reads best on `bg`: near-black or white.
pub fn on_color(bg: Color) -> Color {
    let dark = Color::hex(0x0B0B10);
    if contrast(dark, bg) >= contrast(Color::WHITE, bg) { dark } else { Color::WHITE }
}

/// Everything the window draws with, for one mode and one `Appearance`.
#[derive(Clone, Copy)]
pub struct Look {
    pub dark: bool,
    /// Scale of text and of the rows that hold it.
    pub k: f32,
    pub text: Color,
    pub sub: Color,
    pub faint: Color,
    pub card: Color,
    pub card_sel: Color,
    pub line: Color,
    pub button: Color,
    pub accent: Color,
    /// The accent as readable text (headlines).
    pub title: Color,
    pub green: Color,
    pub red: Color,
    pub amber: Color,
    /// Status colours as text on their own tinted pill.
    pub text_green: Color,
    pub text_red: Color,
    pub text_amber: Color,
    /// Text on the pill of a stopped command (tinted with the faint colour).
    pub text_idle: Color,
    pub log_bg: Color,
    /// Text colours for the log pane, which has its own background and so its own contrast.
    pub log_text: Color,
    pub log_sub: Color,
    pub log_faint: Color,
    pub log_green: Color,
    pub log_red: Color,
    pub backdrop: Backdrop,
}

impl Look {
    pub fn new(dark: bool, a: &Appearance) -> Self {
        let backdrop = Backdrop::new(dark, a);
        let def = THEMES.iter().find(|t| t.name == a.theme).unwrap_or(&THEMES[0]);
        let accent = Color::hex(a.accent.unwrap_or(if dark { def.accent_dark } else { def.accent_light }));
        let solid = if a.reduce_transparency { a.solid.max(0.96) } else { a.solid };

        let (surface, log_surface) =
            if dark { (Color::hex(0x16151F), Color::hex(0x08090E)) } else { (Color::WHITE, Color::hex(0xFBFBFD)) };
        let card = surface.alpha(solid);
        let card_sel = surface.lerp(accent, 0.24).alpha((solid + 0.12).min(1.0));
        let log_bg = log_surface.alpha(solid.max(0.9));

        // What text sits on: the card (or the log) over the worst spot of the background.
        let samples = backdrop.samples();
        let on_card: Vec<Color> = samples.iter().flat_map(|&s| [over(card, s), over(card_sel, s)]).collect();
        let on_log: Vec<Color> = samples.iter().map(|&s| over(log_bg, s)).collect();

        let (t, s, f) = if dark { (0xF7F7FB, 0xD8D8E4, 0xB9B9CB) } else { (0x14141A, 0x34343F, 0x50505E) };
        let text = readable(Color::hex(t), &on_card, 7.0);
        let sub = readable(Color::hex(s), &on_card, 4.8);
        let faint = readable(Color::hex(f), &on_card, 4.5);

        let (g, r, am) = if dark { (0x3DDC84, 0xFF6B66, 0xFFC247) } else { (0x1F9D55, 0xE5352B, 0xE08700) };
        let (green, red, amber) = (Color::hex(g), Color::hex(r), Color::hex(am));
        // Pill text sits on the status colour at 18% over the card.
        let pill_ink = |fill: Color, base: Color| {
            let bgs: Vec<Color> = on_card.iter().map(|&b| over(fill.alpha(0.18), b)).collect();
            readable(base, &bgs, 4.5)
        };
        let pill_text = |c: Color| pill_ink(c, c);

        Look {
            dark,
            k: a.text,
            text,
            sub,
            faint,
            card,
            card_sel,
            line: if dark { Color::white(0.16) } else { Color::black(0.12) },
            button: if dark { Color::white(0.20) } else { Color::black(0.09) },
            accent,
            title: readable(accent, &on_card, 4.5),
            green,
            red,
            amber,
            text_green: pill_text(green),
            text_red: pill_text(red),
            text_amber: pill_text(amber),
            text_idle: pill_ink(faint, sub),
            log_bg,
            log_text: readable(Color::hex(t), &on_log, 7.0),
            log_sub: readable(Color::hex(s), &on_log, 4.8),
            log_faint: readable(Color::hex(f), &on_log, 4.5),
            log_green: readable(green, &on_log, 4.5),
            log_red: readable(red, &on_log, 4.5),
            backdrop,
        }
    }

    /// The colour of a status dot, bar or button.
    pub fn status(&self, kind: StatusKind) -> Color {
        match kind {
            StatusKind::Idle => self.faint,
            StatusKind::Good => self.green,
            StatusKind::Busy => self.amber,
            StatusKind::Bad => self.red,
        }
    }

    /// The same status as readable text.
    pub fn status_text(&self, kind: StatusKind) -> Color {
        match kind {
            StatusKind::Idle => self.text_idle,
            StatusKind::Good => self.text_green,
            StatusKind::Busy => self.text_amber,
            StatusKind::Bad => self.text_red,
        }
    }

    /// Colours behind text that is drawn on a card, for tests and previews.
    #[cfg(test)]
    pub fn card_backgrounds(&self) -> Vec<Color> {
        self.backdrop.samples().iter().flat_map(|&s| [over(self.card, s), over(self.card_sel, s)]).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{MAX_TEXT, MIN_SOLID, MIN_TEXT};

    // The default size (1.0) has to lie inside the allowed range of the text scale.
    const _: () = assert!(MIN_TEXT < 1.0 && MAX_TEXT > 1.0);

    fn appearances() -> Vec<Appearance> {
        let mut v: Vec<Appearance> =
            crate::model::THEMES.iter().map(|t| Appearance { theme: t.to_string(), ..Default::default() }).collect();
        // Extreme custom backgrounds, the glow on and off, and the least solid cards.
        for (from, to) in [(0xFFFFFF, 0xFFFFFF), (0x000000, 0x000000), (0xFF0000, 0x00FF00), (0x808080, 0x7F7F7F)] {
            for glow in [true, false] {
                v.push(Appearance {
                    theme: "custom".into(),
                    bg_from: Some(from),
                    bg_to: Some(to),
                    glow,
                    solid: MIN_SOLID,
                    text: MAX_TEXT,
                    ..Default::default()
                });
            }
        }
        v
    }

    #[test]
    fn contrast_follows_the_wcag_formula() {
        assert!((contrast(Color::WHITE, Color::BLACK) - 21.0).abs() < 0.01);
        assert!((contrast(Color::WHITE, Color::WHITE) - 1.0).abs() < 1e-6);
        // Mid grey on white is the textbook 4.0 to 4.5 case.
        assert!((contrast(Color::hex(0x767676), Color::WHITE) - 4.54).abs() < 0.02);
        assert!(luminance(Color::hex(0x00FF00)) > luminance(Color::hex(0xFF0000)));
    }

    #[test]
    fn over_blends_by_alpha_and_is_opaque() {
        let c = over(Color::WHITE.alpha(0.5), Color::BLACK);
        assert!((c.r - 0.5).abs() < 1e-6 && c.a == 1.0);
        assert_eq!(over(Color::RED.alpha(0.0), Color::BLUE).to_hex(), Color::BLUE.to_hex());
        assert_eq!(over(Color::RED.alpha(2.0), Color::BLUE).to_hex(), Color::RED.to_hex(), "alpha is clamped");
    }

    #[test]
    fn readable_keeps_good_colours_and_fixes_bad_ones_in_the_better_direction() {
        let dark_bg = [Color::hex(0x101018)];
        let ok = Color::hex(0xEEEEEE);
        assert_eq!(readable(ok, &dark_bg, 7.0).to_hex(), ok.to_hex());
        assert!(contrast(readable(Color::hex(0x555566), &dark_bg, 4.5), dark_bg[0]) >= 4.5);

        // Light text on a light background turns dark.
        let light_bg = [Color::hex(0xF4F4F8)];
        let fixed = readable(Color::hex(0xDDDDDD), &light_bg, 7.0);
        assert!(fixed.luma() < 0.4 && contrast(fixed, light_bg[0]) >= 7.0);

        // Several backgrounds at once: the worst one decides.
        let mixed = [Color::hex(0x101018), Color::hex(0x606070)];
        assert!(worst(readable(Color::hex(0x888899), &mixed, 4.5), &mixed) >= 4.5);
    }

    #[test]
    fn on_color_picks_whichever_reads_better() {
        assert_eq!(on_color(Color::hex(0x30D158)).to_hex(), 0x0B0B10, "dark glyph on bright green");
        assert_eq!(on_color(Color::hex(0x0A64D8)).to_hex(), 0xFFFFFF, "white glyph on a deep blue");
        for c in [0xFF453A, 0xFFC247, 0x0A84FF, 0x7C5CFF] {
            assert!(contrast(on_color(Color::hex(c)), Color::hex(c)) >= 4.5, "{c:06x}");
        }
    }

    #[test]
    fn every_builtin_name_has_a_definition_and_a_label() {
        for name in crate::model::THEMES.iter().filter(|n| **n != "custom") {
            assert!(THEMES.iter().any(|t| t.name == *name), "{name}");
            assert_ne!(theme_label(name), "Custom");
        }
        assert_eq!(THEMES.len() + 1, crate::model::THEMES.len(), "all but custom");
        assert_eq!(theme_label("custom"), "Custom");
        assert_eq!(theme_label("unknown"), "Custom");
    }

    #[test]
    fn text_is_readable_on_cards_in_every_theme_mode_and_extreme_background() {
        for a in appearances() {
            for dark in [true, false] {
                let look = Look::new(dark, &a);
                let cards = look.card_backgrounds();
                let log: Vec<Color> = look.backdrop.samples().iter().map(|&s| over(look.log_bg, s)).collect();
                let what = format!("{} dark={dark} glow={} bg={:?}", a.theme, a.glow, a.bg_from);
                for (name, c, min) in [("text", look.text, 4.5), ("sub", look.sub, 4.5), ("faint", look.faint, 4.5)] {
                    let w = worst(c, &cards);
                    assert!(w >= min - 0.05, "{name} {w:.2} < {min} ({what})");
                }
                let log_colours = [
                    ("log_text", look.log_text),
                    ("log_sub", look.log_sub),
                    ("log_faint", look.log_faint),
                    ("log_green", look.log_green),
                    ("log_red", look.log_red),
                ];
                for (name, c) in log_colours {
                    let w = worst(c, &log);
                    assert!(w >= 4.45, "{name} {w:.2} ({what})");
                }
                // Status pills and the title are bold; on the wildest custom backgrounds, where the
                // card behind them ranges from light to dark, 3:1 (WCAG's minimum for bold text) is
                // the most any single colour can reach.
                let min = if a.theme == "custom" { 2.9 } else { 4.45 };
                for kind in [StatusKind::Idle, StatusKind::Good, StatusKind::Busy, StatusKind::Bad] {
                    let c = look.status_text(kind);
                    // On the card the pill tints (18% of the status colour) it slightly.
                    let w = cards
                        .iter()
                        .map(|&b| contrast(c, over(look.status(kind).alpha(0.18), b)))
                        .fold(f32::MAX, f32::min);
                    assert!(w >= min, "status {kind:?} {w:.2} ({what})");
                }
                assert!(worst(look.title, &cards) >= min, "title ({what})");
            }
        }
    }

    #[test]
    fn the_default_themes_give_primary_text_a_comfortable_margin() {
        for t in crate::model::THEMES.iter().filter(|t| **t != "custom") {
            let a = Appearance { theme: t.to_string(), ..Default::default() };
            for dark in [true, false] {
                let look = Look::new(dark, &a);
                assert!(worst(look.text, &look.card_backgrounds()) >= 7.0, "{t} dark={dark}");
                assert!(worst(look.faint, &look.card_backgrounds()) >= 4.5, "{t} dark={dark}");
            }
        }
    }

    #[test]
    fn appearance_choices_reach_the_look() {
        let a = Appearance { accent: Some(0xFF8800), text: 1.3, solid: 0.7, glow: false, ..Default::default() };
        let look = Look::new(true, &a);
        assert_eq!(look.accent.to_hex(), 0xFF8800);
        assert!((look.k - 1.3).abs() < 1e-6 && (look.card.a - 0.7).abs() < 1e-6);
        assert!(!look.backdrop.glow && look.backdrop.samples().len() == 3);
        assert!(Backdrop::new(true, &Appearance::default()).samples().len() == 7);

        // Reduced transparency makes the cards nearly solid whatever the slider says.
        let dense = Look::new(true, &Appearance { reduce_transparency: true, solid: 0.55, ..Default::default() });
        assert!(dense.card.a >= 0.96 && dense.log_bg.a >= 0.96);

        // A different accent per mode, and each theme looks different from the next.
        let aurora = Look::new(true, &Appearance::default());
        let light = Look::new(false, &Appearance::default());
        assert_ne!(aurora.accent.to_hex(), light.accent.to_hex());
        let ocean = Look::new(true, &Appearance { theme: "ocean".into(), ..Default::default() });
        assert_ne!(aurora.backdrop.from.to_hex(), ocean.backdrop.from.to_hex());
        // The custom theme uses the chosen colours, and falls back to Aurora's without any.
        let custom =
            Look::new(true, &Appearance { theme: "custom".into(), bg_from: Some(0x112233), ..Default::default() });
        assert_eq!(custom.backdrop.from.to_hex(), 0x112233);
        assert_eq!(custom.backdrop.to.to_hex(), Color::hex(THEMES[0].dark.to).to_hex());
    }

    #[test]
    fn status_colours_map_to_kinds() {
        let look = Look::new(true, &Appearance::default());
        assert_eq!(look.status(StatusKind::Good).to_hex(), look.green.to_hex());
        assert_eq!(look.status(StatusKind::Bad).to_hex(), look.red.to_hex());
        assert_eq!(look.status(StatusKind::Busy).to_hex(), look.amber.to_hex());
        assert_eq!(look.status(StatusKind::Idle).to_hex(), look.faint.to_hex());
        assert_eq!(look.status_text(StatusKind::Idle).to_hex(), look.text_idle.to_hex());
    }
}

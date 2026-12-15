//! ANSI escape handling for log lines, independent of any UI toolkit.

/// A foreground color.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rgb(pub u8, pub u8, pub u8);

/// A run of text drawn in one color; `None` means the caller's default text color.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Segment {
    pub text: String,
    pub color: Option<Rgb>,
}

const DARK: [(u8, u8, u8); 16] = [
    (0x45, 0x47, 0x5a),
    (0xf3, 0x8b, 0xa8),
    (0xa6, 0xe3, 0xa1),
    (0xf9, 0xe2, 0xaf),
    (0x89, 0xb4, 0xfa),
    (0xf5, 0xc2, 0xe7),
    (0x94, 0xe2, 0xd5),
    (0xba, 0xc2, 0xde),
    (0x58, 0x5b, 0x70),
    (0xf3, 0x77, 0x99),
    (0xb6, 0xf0, 0xb1),
    (0xfa, 0xe8, 0xb9),
    (0x9c, 0xc6, 0xff),
    (0xf8, 0xd0, 0xee),
    (0xa6, 0xf0, 0xe3),
    (0xcd, 0xd6, 0xf4),
];

const LIGHT: [(u8, u8, u8); 16] = [
    (0x5c, 0x5f, 0x77),
    (0xd2, 0x0f, 0x39),
    (0x40, 0xa0, 0x2b),
    (0xdf, 0x8e, 0x1d),
    (0x1e, 0x66, 0xf5),
    (0xea, 0x76, 0xcb),
    (0x17, 0x92, 0x99),
    (0xac, 0xb0, 0xbe),
    (0x6c, 0x6f, 0x85),
    (0xe6, 0x45, 0x53),
    (0x2d, 0x8a, 0x1b),
    (0xc9, 0x7a, 0x10),
    (0x2a, 0x6b, 0xf0),
    (0xf0, 0x8a, 0xd5),
    (0x1f, 0xa3, 0xaa),
    (0x4c, 0x4f, 0x69),
];

fn indexed(n: u32, dark: bool) -> Rgb {
    let (r, g, b) = match n {
        0..=15 => {
            if dark {
                DARK[n as usize]
            } else {
                LIGHT[n as usize]
            }
        }
        16..=231 => {
            let n = n - 16;
            let c = |v: u32| if v == 0 { 0 } else { (55 + 40 * v) as u8 };
            (c(n / 36), c((n / 6) % 6), c(n % 6))
        }
        _ => {
            let v = (8 + 10 * (n.min(255) - 232)) as u8;
            (v, v, v)
        }
    };
    Rgb(r, g, b)
}

/// Operands after a 38/48/58: `5;n` (palette) or `2;r;g;b` (truecolor).
/// Returns how many operands were consumed and the color, if well formed.
fn extended_color(ops: &[u32], dark: bool) -> (usize, Option<Rgb>) {
    match ops {
        [5, n, ..] if *n <= 255 => (2, Some(indexed(*n, dark))),
        // A palette index that is not a number 0-255: skip the code, keep what we had.
        [5, ..] => (2, None),
        [2, r, g, b, ..] => (4, Some(Rgb((*r).min(255) as u8, (*g).min(255) as u8, (*b).min(255) as u8))),
        _ => (0, None),
    }
}

/// Apply SGR parameters; only foreground colors and reset are honored.
fn apply_sgr(params: &str, color: &mut Option<Rgb>, dark: bool) {
    // An empty parameter means 0 (reset). Anything else that is not a plain number (colon
    // sub-parameters such as `4:3`, private markers like `>1`) is ignored rather than read as a
    // reset, which would drop the current color.
    let nums: Vec<u32> =
        params.split(';').map(|p| if p.is_empty() { 0 } else { p.parse().unwrap_or(u32::MAX) }).collect();
    let mut i = 0;
    while i < nums.len() {
        match nums[i] {
            0 | 39 => *color = None,
            n @ 30..=37 => *color = Some(indexed(n - 30, dark)),
            n @ 90..=97 => *color = Some(indexed(n - 90 + 8, dark)),
            // Extended colors: 38 is the foreground we honor; 48 (background) and 58 (underline)
            // are skipped, but their operands must be consumed so `48;5;31` does not leak a `31`.
            code @ (38 | 48 | 58) => {
                let (used, c) = extended_color(&nums[i + 1..], dark);
                if let (38, Some(c)) = (code, c) {
                    *color = Some(c);
                }
                i += used;
            }
            _ => {}
        }
        i += 1;
    }
}

/// Split one log line into colored runs, honoring ANSI colors and dropping other escape sequences.
pub fn parse(text: &str, dark: bool) -> Vec<Segment> {
    // A carriage return inside a line is a progress-bar redraw; keep the last frame.
    let text = text.rsplit('\r').find(|s| !s.is_empty()).unwrap_or("");

    let mut out: Vec<Segment> = Vec::new();
    let mut color: Option<Rgb> = None;
    let mut buf = String::new();
    let mut chars = text.chars().peekable();

    let flush = |out: &mut Vec<Segment>, buf: &mut String, color: Option<Rgb>| {
        if !buf.is_empty() {
            out.push(Segment { text: std::mem::take(buf), color });
        }
    };

    while let Some(c) = chars.next() {
        if c != '\x1b' {
            buf.push(c);
            continue;
        }
        if chars.peek() == Some(&']') {
            // OSC (window title, hyperlinks...): runs to BEL or ST (ESC \), nothing to display.
            chars.next();
            while let Some(ch) = chars.next() {
                if ch == '\x07' || (ch == '\x1b' && chars.peek() == Some(&'\\')) {
                    if ch == '\x1b' {
                        chars.next();
                    }
                    break;
                }
            }
            continue;
        }
        if chars.peek() != Some(&'[') {
            continue;
        }
        chars.next();
        let mut params = String::new();
        let mut fin = None;
        for ch in chars.by_ref() {
            if ('\x40'..='\x7e').contains(&ch) {
                fin = Some(ch);
                break;
            }
            params.push(ch);
        }
        if fin == Some('m') {
            flush(&mut out, &mut buf, color);
            apply_sgr(&params, &mut color, dark);
        }
    }
    flush(&mut out, &mut buf, color);
    out
}

/// Test view of `parse`: the joined text and one color per segment, defaults filled in.
#[cfg(test)]
pub(crate) struct Job {
    pub text: String,
    pub colors: Vec<Rgb>,
}

#[cfg(test)]
pub(crate) fn layout(text: &str, default: Rgb, dark: bool) -> Job {
    let segs = parse(text, dark);
    Job {
        text: segs.iter().map(|s| s.text.as_str()).collect(),
        colors: segs.iter().map(|s| s.color.unwrap_or(default)).collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colors_strip_and_progress_redraw() {
        let d = Rgb(255, 255, 255);
        let job = layout("\x1b[31mred\x1b[0m plain \x1b[2K\x1b[38;2;1;2;3mrgb", d, true);
        assert_eq!(job.text, "red plain rgb");
        assert_eq!(job.colors[0], indexed(1, true));
        assert_eq!(job.colors[1], d);
        assert_eq!(job.colors[2], Rgb(1, 2, 3));
        assert_eq!(layout("10%\r50%\r100%", d, true).text, "100%");
    }
}

#[cfg(test)]
mod more_tests {
    use super::*;

    const D: Rgb = Rgb(9, 9, 9);

    fn job(text: &str, dark: bool) -> Job {
        layout(text, D, dark)
    }

    /// Color of the first section after `seq` is applied to "x".
    fn color_after(seq: &str, dark: bool) -> Rgb {
        let j = job(&format!("{seq}x"), dark);
        assert_eq!(j.text, "x", "{seq:?}");
        assert_eq!(j.colors.len(), 1);
        j.colors[0]
    }

    #[test]
    fn plain_text_is_one_section_with_default_color() {
        let j = job("hello world", true);
        assert_eq!(j.text, "hello world");
        assert_eq!(j.colors.len(), 1);
        assert_eq!(j.colors[0], D);
    }

    #[test]
    fn empty_input_yields_empty_job() {
        let j = job("", true);
        assert!(j.text.is_empty() && j.colors.is_empty());
        assert!(job("\r", true).colors.is_empty());
        // Escape-only input has no text either.
        assert!(job("\x1b[31m", true).colors.is_empty());
    }

    #[test]
    fn standard_and_bright_colors_follow_the_palette() {
        for n in 0..8u32 {
            assert_eq!(color_after(&format!("\x1b[{}m", 30 + n), true), indexed(n, true));
            assert_eq!(color_after(&format!("\x1b[{}m", 90 + n), true), indexed(n + 8, true));
        }
        assert_eq!(color_after("\x1b[31m", true), Rgb(0xf3, 0x8b, 0xa8));
        assert_eq!(color_after("\x1b[97m", true), Rgb(0xcd, 0xd6, 0xf4));
    }

    #[test]
    fn light_and_dark_palettes_differ() {
        assert_eq!(color_after("\x1b[31m", false), Rgb(0xd2, 0x0f, 0x39));
        for n in 0..16 {
            assert_ne!(indexed(n, true), indexed(n, false), "{n}");
        }
        assert_eq!(color_after("\x1b[38;5;15m", false), Rgb(0x4c, 0x4f, 0x69));
    }

    #[test]
    fn reset_codes_restore_default() {
        for reset in ["0", "39", ""] {
            let j = job(&format!("\x1b[31ma\x1b[{reset}mb"), true);
            assert_eq!(j.text, "ab");
            assert_eq!(j.colors[0], indexed(1, true));
            assert_eq!(j.colors[1], D, "reset {reset:?}");
        }
    }

    #[test]
    fn indexed_256_colors_cover_palette_cube_and_grayscale() {
        assert_eq!(color_after("\x1b[38;5;1m", true), indexed(1, true));
        assert_eq!(color_after("\x1b[38;5;15m", true), indexed(15, true));
        // Cube: 16 is black, 231 is white, 196 is pure red.
        assert_eq!(color_after("\x1b[38;5;16m", true), Rgb(0, 0, 0));
        assert_eq!(color_after("\x1b[38;5;231m", true), Rgb(255, 255, 255));
        assert_eq!(color_after("\x1b[38;5;196m", true), Rgb(255, 0, 0));
        assert_eq!(color_after("\x1b[38;5;21m", true), Rgb(0, 0, 255));
        assert_eq!(color_after("\x1b[38;5;17m", true), Rgb(0, 0, 95));
        // Grayscale ramp.
        assert_eq!(color_after("\x1b[38;5;232m", true), Rgb(8, 8, 8));
        assert_eq!(color_after("\x1b[38;5;255m", true), Rgb(238, 238, 238));
        // A palette index outside 0-255 is not a color: the code is skipped, the previous color stays.
        assert_eq!(color_after("\x1b[38;5;999m", true), D);
        assert_eq!(color_after("\x1b[31m\x1b[38;5;999m", true), indexed(1, true));
        assert_eq!(color_after("\x1b[38;5;256m", true), D);
    }

    #[test]
    fn truecolor_sets_rgb() {
        assert_eq!(color_after("\x1b[38;2;10;20;30m", true), Rgb(10, 20, 30));
        // Same regardless of theme.
        assert_eq!(color_after("\x1b[38;2;10;20;30m", false), Rgb(10, 20, 30));
    }

    #[test]
    fn extended_sequence_does_not_swallow_following_params() {
        assert_eq!(color_after("\x1b[38;5;196;1m", true), Rgb(255, 0, 0));
        assert_eq!(color_after("\x1b[38;2;1;2;3;0m", true), D);
        assert_eq!(color_after("\x1b[1;32m", true), indexed(2, true));
        assert_eq!(color_after("\x1b[0;38;5;1m", true), indexed(1, true));
    }

    #[test]
    fn malformed_or_partial_38_sequences_are_ignored() {
        for seq in
            ["\x1b[38m", "\x1b[38;5m", "\x1b[38;2m", "\x1b[38;2;1m", "\x1b[38;2;1;2m", "\x1b[38;9;1m", "\x1b[38;;m"]
        {
            assert_eq!(color_after(seq, true), D, "{seq:?}");
        }
        // A malformed 38 keeps an earlier color rather than resetting it.
        let j = job("\x1b[32ma\x1b[38;5mb", true);
        assert_eq!(j.colors[1], indexed(2, true));
    }

    #[test]
    fn unknown_codes_are_ignored() {
        for seq in ["\x1b[1m", "\x1b[4m", "\x1b[7m", "\x1b[40m", "\x1b[48;5;1m", "\x1b[29m", "\x1b[98m"] {
            let j = job(&format!("\x1b[33ma{seq}b"), true);
            assert_eq!(j.text, "ab", "{seq:?}");
            assert_eq!(*j.colors.last().unwrap(), indexed(3, true), "{seq:?}");
        }
    }

    #[test]
    fn non_m_csi_sequences_are_stripped_without_changing_color() {
        let j = job("\x1b[31ma\x1b[2Kb\x1b[1;5Hc\x1b[?25ld", true);
        assert_eq!(j.text, "abcd");
        assert_eq!(j.colors.len(), 1);
        assert_eq!(j.colors[0], indexed(1, true));
    }

    #[test]
    fn lone_escape_is_dropped_and_next_char_kept() {
        assert_eq!(job("a\x1bb", true).text, "ab");
        assert_eq!(job("a\x1b", true).text, "a");
        // ESC followed by another non-CSI character: only the ESC is dropped.
        assert_eq!(job("a\x1bPb", true).text, "aPb");
        // An OSC (ESC ]) is a whole sequence and is removed, not printed.
        assert_eq!(job("\x1b]0;title\x07rest", true).text, "rest");
    }

    #[test]
    fn csi_ends_at_first_final_byte_even_if_a_letter() {
        // 'a' is a valid final byte (0x40..=0x7e), so the sequence ends there and the rest is text.
        assert_eq!(job("\x1b[abc", true).text, "bc");
    }

    #[test]
    fn unterminated_csi_swallows_the_rest() {
        let j = job("ok\x1b[31", true);
        assert_eq!(j.text, "ok");
    }

    #[test]
    fn carriage_return_keeps_last_non_empty_segment() {
        assert_eq!(job("10%\r50%\r100%", true).text, "100%");
        assert_eq!(job("10%\r50%\r", true).text, "50%");
        assert_eq!(job("abc\r\r", true).text, "abc");
        assert_eq!(job("\r\rlast", true).text, "last");
        // Colors in the kept segment still apply.
        let j = job("old\r\x1b[32mnew", true);
        assert_eq!(j.text, "new");
        assert_eq!(j.colors[0], indexed(2, true));
    }

    #[test]
    fn color_changes_split_sections_and_empty_runs_are_skipped() {
        let j = job("\x1b[31m\x1b[32mgreen\x1b[0m\x1b[34mblue", true);
        assert_eq!(j.text, "greenblue");
        assert_eq!(j.colors.len(), 2);
        assert_eq!(j.colors[0], indexed(2, true));
        assert_eq!(j.colors[1], indexed(4, true));
    }

    #[test]
    fn indexed_boundaries() {
        assert_eq!(indexed(0, true), Rgb(0x45, 0x47, 0x5a));
        assert_eq!(indexed(15, false), Rgb(0x4c, 0x4f, 0x69));
        assert_eq!(indexed(231, true), Rgb(255, 255, 255));
        assert_eq!(indexed(232, true), Rgb(8, 8, 8));
        assert_eq!(indexed(u32::MAX, true), Rgb(238, 238, 238));
    }

    /// Background color operands (48;5;n / 48;2;r;g;b) must not be re-read as standalone codes:
    /// a value that happens to be 30-37 or 90-97 would otherwise recolor the foreground.
    #[test]
    fn background_color_operands_do_not_recolor_the_foreground() {
        assert_eq!(color_after("\x1b[48;5;31m", true), D);
        assert_eq!(color_after("\x1b[48;2;0;0;0m", true), D);
    }

    #[test]
    fn background_and_underline_colors_do_not_leak_into_the_foreground() {
        let d = Rgb(255, 255, 255);
        for seq in ["\x1b[48;5;31mtext", "\x1b[48;2;1;2;3mtext", "\x1b[58;5;31mtext", "\x1b[48;5;31;1mtext"] {
            let job = layout(seq, d, true);
            assert_eq!(job.text, "text", "{seq:?}");
            assert_eq!(job.colors[0], d, "{seq:?}");
        }
        // A foreground after a background in the same sequence still applies.
        let job = layout("\x1b[48;5;31;32mgreen", d, true);
        assert_eq!(job.colors[0], indexed(2, true));
        // Out-of-range truecolor components clamp instead of wrapping.
        let job = layout("\x1b[38;2;300;0;0mred", d, true);
        assert_eq!(job.colors[0], Rgb(255, 0, 0));
    }

    #[test]
    fn unparsable_parameters_do_not_reset_the_color() {
        let d = Rgb(255, 255, 255);
        // colon sub-parameters and private markers are ignored, the red stays
        for seq in ["\x1b[31m\x1b[4:3mx", "\x1b[31m\x1b[>1mx", "\x1b[31m\x1b[38:2::1:2:3mx", "\x1b[31m\x1b[?25hx"] {
            let job = layout(seq, d, true);
            assert_eq!(job.text, "x", "{seq:?}");
            assert_eq!(job.colors[0], indexed(1, true), "{seq:?}");
        }
        // an empty parameter is still a reset: ESC[m and ESC[;m
        for seq in ["\x1b[31m\x1b[mx", "\x1b[31m\x1b[;mx"] {
            assert_eq!(layout(seq, d, true).colors[0], d, "{seq:?}");
        }
    }

    #[test]
    fn osc_sequences_are_dropped_not_printed() {
        let d = Rgb(255, 255, 255);
        let bel = layout("a\x1b]0;evil title\x07b", d, true);
        assert_eq!(bel.text, "ab");
        let st = layout("a\x1b]8;;http://x\x1b\\link\x1b]8;;\x1b\\z", d, true);
        assert_eq!(st.text, "alinkz");
        // unterminated: swallows the rest instead of printing it
        assert_eq!(layout("a\x1b]0;never ends", d, true).text, "a");
    }

    #[test]
    fn parse_returns_none_for_the_default_color_and_runs_in_order() {
        let segs = parse("a\x1b[31mb\x1b[0mc", true);
        assert_eq!(
            segs,
            vec![
                Segment { text: "a".into(), color: None },
                Segment { text: "b".into(), color: Some(indexed(1, true)) },
                Segment { text: "c".into(), color: None },
            ]
        );
        assert!(parse("", false).is_empty());
    }
}

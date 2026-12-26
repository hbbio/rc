//! Asks the terminal which colors it draws with.

use rc_ui::{Rgb, TerminalPalette};

/// Returns `None` when the terminal cannot report its text and background colors.
///
/// Call this only from the thread that reads terminal input.
#[cfg(unix)]
pub(crate) fn query() -> Option<TerminalPalette> {
    use std::io::{IsTerminal, stdin, stdout};
    use std::sync::atomic::{AtomicBool, Ordering};

    // Avoid paying the timeout again on a terminal that never answers.
    static UNANSWERED: AtomicBool = AtomicBool::new(false);

    let true_color = supports_true_color(
        std::env::var("TERM").ok().as_deref(),
        std::env::var("COLORTERM").ok().as_deref(),
    )?;
    if UNANSWERED.load(Ordering::Relaxed) || !stdin().is_terminal() || !stdout().is_terminal() {
        return None;
    }
    let mut request = String::from("\x1b]10;?\x1b\\\x1b]11;?\x1b\\");
    for index in 0..8 {
        request.push_str(&format!("\x1b]4;{index};?\x1b\\"));
    }
    match crate::terminal_input::exchange(&request) {
        Ok((replies, answered)) => {
            if !answered {
                UNANSWERED.store(true, Ordering::Relaxed);
                tracing::debug!("terminal did not answer the color query");
            }
            parse_replies(&replies, true_color)
        }
        Err(error) => {
            tracing::debug!("terminal color query failed: {error}");
            None
        }
    }
}

#[cfg(not(unix))]
pub(crate) fn query() -> Option<TerminalPalette> {
    None
}

/// Returns `None` for terminals limited to the 16 ANSI colors.
fn supports_true_color(term: Option<&str>, color_term: Option<&str>) -> Option<bool> {
    let term = term.unwrap_or_default();
    if matches!(term, "" | "dumb" | "linux") {
        return None;
    }
    if matches!(color_term, Some("truecolor" | "24bit")) || term.ends_with("-direct") {
        return Some(true);
    }
    term.contains("256color").then_some(false)
}

/// Parses OSC payloads such as `11;rgb:1e1e/1e1e/2e2e` and `4;1;rgb:b2b2/1818/1818`.
fn parse_replies(replies: &[String], true_color: bool) -> Option<TerminalPalette> {
    let (mut foreground, mut background, mut ansi) = (None, None, [None; 8]);
    for reply in replies {
        let Some((target, color)) = reply.rsplit_once(';') else {
            continue;
        };
        let Some(color) = parse_color(color) else {
            continue;
        };
        match target {
            "10" => foreground = Some(color),
            "11" => background = Some(color),
            _ => {
                if let Some(slot) = target
                    .strip_prefix("4;")
                    .and_then(|index| index.parse::<usize>().ok())
                    .and_then(|index| ansi.get_mut(index))
                {
                    *slot = Some(color);
                }
            }
        }
    }
    Some(TerminalPalette {
        foreground: foreground?,
        background: background?,
        ansi,
        true_color,
    })
}

/// Parses X11 `rgb:R/G/B` with one to four hex digits per channel.
fn parse_color(value: &str) -> Option<Rgb> {
    let channels = value
        .strip_prefix("rgb:")
        .or_else(|| value.strip_prefix("rgba:"))?;
    let mut channels = channels.split('/').map(|digits| {
        if !matches!(digits.len(), 1..=4) {
            return None;
        }
        let maximum = (1_u32 << (4 * digits.len())) - 1;
        let value = u32::from_str_radix(digits, 16).ok()?;
        u8::try_from((value * 255 + maximum / 2) / maximum).ok()
    });
    Some((channels.next()??, channels.next()??, channels.next()??))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(replies: &[&str]) -> Option<TerminalPalette> {
        parse_replies(
            &replies.iter().map(ToString::to_string).collect::<Vec<_>>(),
            true,
        )
    }

    #[test]
    fn parses_default_and_ansi_colors() {
        let palette = parse(&[
            "10;rgb:cdcd/d6d6/f4f4",
            "11;rgb:1e/1e/2e",
            "4;1;rgb:b2b2/1818/1818",
            "4;9;rgb:ffff/0000/0000",
        ])
        .expect("replies should parse");

        assert_eq!(palette.foreground, (0xcd, 0xd6, 0xf4));
        assert_eq!(palette.background, (0x1e, 0x1e, 0x2e));
        assert_eq!(palette.ansi[1], Some((0xb2, 0x18, 0x18)));
        assert_eq!(palette.ansi.iter().flatten().count(), 1);
    }

    #[test]
    fn requires_both_default_colors() {
        assert_eq!(parse(&[]), None);
        assert_eq!(parse(&["11;rgb:0000/0000/0000"]), None);
        assert_eq!(parse(&["11;rgb:0000/0000/0000", "10;rgb:ffff/ff"]), None);
    }

    #[test]
    fn scales_channels_and_rejects_malformed_colors() {
        assert_eq!(parse_color("rgb:f/8/0"), Some((255, 136, 0)));
        assert_eq!(parse_color("rgb:fff/800/000"), Some((255, 128, 0)));
        assert_eq!(parse_color("rgba:ffff/8080/0000/ffff"), Some((255, 128, 0)));
        for malformed in [
            "rgb:ff/ff",
            "rgb:/ff/ff",
            "rgb:fffff/0/0",
            "rgb:gg/0/0",
            "?",
        ] {
            assert_eq!(parse_color(malformed), None, "{malformed}");
        }
    }

    #[test]
    fn detects_color_depth() {
        let depth = supports_true_color;
        assert_eq!(depth(Some("xterm-256color"), Some("truecolor")), Some(true));
        assert_eq!(depth(Some("xterm-256color"), None), Some(false));
        assert_eq!(depth(Some("xterm"), None), None);
        assert_eq!(depth(Some("linux"), Some("truecolor")), None);
        assert_eq!(depth(None, None), None);
    }
}

//! Generates the `auto` skin from the colors reported by the terminal.
//!
//! Named ANSI colors are never emitted: themes remap them freely, and some
//! terminals report a palette other than the one they draw with. Every color is
//! concrete, so the contrast checked here is the contrast on screen.

use crate::indexed_color_rgb;
use ratatui::style::{Color, Style};
use std::collections::HashMap;

pub(crate) const TEMPLATE: &str = include_str!("../assets/auto.ini");

/// WCAG AA contrast ratio for normal text.
const MIN_CONTRAST: f32 = 4.5;
/// Keeps the cursor bar distinct from the panel behind it.
const MIN_BAR_CONTRAST: f32 = 3.0;
const MIX_STEPS: u8 = 20;

const BLACK: Rgb = (0, 0, 0);
const WHITE: Rgb = (255, 255, 255);
/// Stands in for palette entries the terminal does not report.
const STANDARD_ANSI: [Rgb; 8] = [
    (0, 0, 0),
    (205, 49, 49),
    (13, 188, 121),
    (229, 229, 16),
    (36, 114, 200),
    (188, 63, 188),
    (17, 168, 205),
    (229, 229, 229),
];

pub type Rgb = (u8, u8, u8);

/// Colors reported by the terminal.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TerminalPalette {
    pub foreground: Rgb,
    pub background: Rgb,
    /// The eight normal ANSI colors, where reported.
    pub ansi: [Option<Rgb>; 8],
    /// Whether the terminal accepts 24-bit colors; otherwise the 256-color cube is used.
    pub true_color: bool,
}

impl TerminalPalette {
    pub(crate) fn aliases(&self) -> HashMap<String, String> {
        let (text, base) = (self.foreground, self.background);
        let ansi = |index: usize| {
            let color = self.ansi[index].unwrap_or(STANDARD_ANSI[index]);
            self.readable(color, base, MIN_BAR_CONTRAST)
        };
        let (red, yellow) = (ansi(1), ansi(3));
        [
            ("text", text),
            ("base", base),
            ("surface", mix(base, text, 0.14)),
            ("field", mix(base, text, 0.26)),
            ("muted", mix(text, base, 0.35)),
            ("red", red),
            ("green", ansi(2)),
            ("yellow", yellow),
            ("orange", mix(red, yellow, 0.5)),
            ("accent", ansi(4)),
            ("magenta", ansi(5)),
            ("cyan", ansi(6)),
        ]
        .into_iter()
        .map(|(name, color)| (name.to_string(), self.color_spec(color)))
        .collect()
    }

    /// Replaces foregrounds that are hard to read on their effective background.
    pub(crate) fn correct_contrast(&self, styles: &mut HashMap<String, HashMap<String, Style>>) {
        let panel = section_default(styles, "core").unwrap_or_default();
        for entries in styles.values_mut() {
            let default = entries.get("_default_").copied().unwrap_or(panel);
            for style in entries.values_mut() {
                let effective = default.patch(*style);
                let foreground = resolve(effective.fg, self.foreground);
                let background = resolve(effective.bg, self.background);
                if contrast(foreground, background) < MIN_CONTRAST {
                    let readable = self.readable(foreground, background, MIN_CONTRAST);
                    style.fg = Some(self.color(readable));
                }
            }
        }
    }

    /// Moves `color` toward a legible color until it reaches `minimum` contrast.
    fn readable(&self, color: Rgb, background: Rgb, minimum: f32) -> Rgb {
        let legible = |candidate| contrast(candidate, background) >= minimum;
        // Black or white always exceeds 4.5:1, whatever the background.
        let extreme = if is_light(background) { BLACK } else { WHITE };
        let target = [self.foreground, self.background]
            .into_iter()
            .find(|candidate| legible(self.displayed(*candidate)))
            .unwrap_or(extreme);
        (0..=MIX_STEPS)
            .map(|step| {
                let amount = f32::from(step) / f32::from(MIX_STEPS);
                self.displayed(mix(color, target, amount))
            })
            .find(|candidate| legible(*candidate))
            .unwrap_or(extreme)
    }

    /// Makes a syntax color readable on the viewer background.
    pub(crate) fn readable_syntax_color(&self, color: Rgb, background: Rgb) -> Rgb {
        self.readable(color, background, MIN_CONTRAST)
    }

    /// The color the terminal actually draws for `color`.
    fn displayed(&self, color: Rgb) -> Rgb {
        if self.true_color {
            color
        } else {
            indexed_color_rgb(nearest_index(color))
        }
    }

    /// Encodes `color` in the depth the terminal supports.
    pub(crate) fn color(&self, color: Rgb) -> Color {
        if self.true_color {
            Color::Rgb(color.0, color.1, color.2)
        } else {
            Color::Indexed(nearest_index(color))
        }
    }

    fn color_spec(&self, color: Rgb) -> String {
        if self.true_color {
            format!("#{:02x}{:02x}{:02x}", color.0, color.1, color.2)
        } else {
            format!("color{}", nearest_index(color))
        }
    }
}

pub(crate) fn is_light(color: Rgb) -> bool {
    contrast(color, BLACK) > contrast(color, WHITE)
}

fn section_default(
    styles: &HashMap<String, HashMap<String, Style>>,
    section: &str,
) -> Option<Style> {
    styles.get(section)?.get("_default_").copied()
}

fn resolve(color: Option<Color>, terminal_default: Rgb) -> Rgb {
    match color {
        Some(Color::Rgb(r, g, b)) => (r, g, b),
        Some(Color::Indexed(index)) => indexed_color_rgb(index),
        _ => terminal_default,
    }
}

/// Skips indices 0 to 15, which themes redefine.
fn nearest_index(color: Rgb) -> u8 {
    let distance = |index: &u8| {
        let (r, g, b) = indexed_color_rgb(*index);
        [(r, color.0), (g, color.1), (b, color.2)]
            .into_iter()
            .map(|(left, right)| u32::from(left.abs_diff(right)).pow(2))
            .sum::<u32>()
    };
    (16..=255).min_by_key(distance).unwrap_or(16)
}

fn mix(from: Rgb, to: Rgb, amount: f32) -> Rgb {
    let channel = |from: u8, to: u8| {
        (f32::from(from) + (f32::from(to) - f32::from(from)) * amount).round() as u8
    };
    (
        channel(from.0, to.0),
        channel(from.1, to.1),
        channel(from.2, to.2),
    )
}

pub(crate) fn contrast(left: Rgb, right: Rgb) -> f32 {
    let (left, right) = (luminance(left), luminance(right));
    (left.max(right) + 0.05) / (left.min(right) + 0.05)
}

/// WCAG relative luminance.
fn luminance((r, g, b): Rgb) -> f32 {
    let linear = |channel: u8| {
        let value = f32::from(channel) / 255.0;
        if value <= 0.04045 {
            value / 12.92
        } else {
            ((value + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * linear(r) + 0.7152 * linear(g) + 0.0722 * linear(b)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::skin::UiSkin;

    fn palette(foreground: u32, background: u32, ansi: [u32; 8]) -> TerminalPalette {
        let rgb = |value: u32| {
            let [_, r, g, b] = value.to_be_bytes();
            (r, g, b)
        };
        TerminalPalette {
            foreground: rgb(foreground),
            background: rgb(background),
            ansi: ansi.map(|value| Some(rgb(value))),
            true_color: true,
        }
    }

    fn palettes() -> Vec<(&'static str, TerminalPalette)> {
        let konsole_default = [
            0x000000, 0xb21818, 0x18b218, 0xb26818, 0x1818b2, 0xb218b2, 0x18b2b2, 0xb2b2b2,
        ];
        let solarized = [
            0x073642, 0xdc322f, 0x859900, 0xb58900, 0x268bd2, 0xd33682, 0x2aa198, 0xeee8d5,
        ];
        let mut palettes = vec![
            (
                "catppuccin mocha",
                palette(
                    0xcdd6f4,
                    0x1e1e2e,
                    [
                        0x45475a, 0xf38ba8, 0xa6e3a1, 0xf9e2af, 0x89b4fa, 0xf5c2e7, 0x94e2d5,
                        0xa6adc8,
                    ],
                ),
            ),
            (
                "catppuccin latte",
                palette(
                    0x4c4f69,
                    0xeff1f5,
                    [
                        0x5c5f77, 0xd20f39, 0x40a02b, 0xdf8e1d, 0x1e66f5, 0xea76cb, 0x179299,
                        0xacb0be,
                    ],
                ),
            ),
            // Konsole reports this palette whatever scheme is active.
            (
                "mocha in konsole",
                palette(0xcdd6f4, 0x1e1e2e, konsole_default),
            ),
            (
                "latte in konsole",
                palette(0x4c4f69, 0xeff1f5, konsole_default),
            ),
            ("solarized dark", palette(0x839496, 0x002b36, solarized)),
            ("solarized light", palette(0x657b83, 0xfdf6e3, solarized)),
            ("mid gray", palette(0xffffff, 0x777777, konsole_default)),
            ("black on white", palette(0x000000, 0xffffff, [0xffffff; 8])),
            ("white on black", palette(0xffffff, 0x000000, [0x000000; 8])),
        ];
        let mut unreported = palettes[0].1.clone();
        unreported.ansi = [None; 8];
        palettes.push(("no ansi replies", unreported));
        palettes
    }

    #[test]
    fn every_generated_pair_is_readable() {
        for (name, mut palette) in palettes() {
            for true_color in [true, false] {
                palette.true_color = true_color;
                let skin = UiSkin::from_terminal_palette(&palette).expect("skin should generate");
                let panel = skin.style("core", "_default_");
                for (section, key) in skin.style_keys() {
                    let style = panel.patch(skin.style(section, key));
                    let ratio = contrast(
                        resolve(style.fg, palette.foreground),
                        resolve(style.bg, palette.background),
                    );
                    assert!(
                        ratio >= MIN_CONTRAST,
                        "{name} (true color: {true_color}): {section}.{key} is {ratio:.2}:1"
                    );
                }
            }
        }
    }

    #[test]
    fn generated_colors_never_depend_on_the_ansi_palette() {
        for (name, mut palette) in palettes() {
            for true_color in [true, false] {
                palette.true_color = true_color;
                let skin = UiSkin::from_terminal_palette(&palette).expect("skin should generate");
                for (section, key) in skin.style_keys() {
                    let style = skin.style(section, key);
                    for color in [style.fg, style.bg].into_iter().flatten() {
                        let concrete = match color {
                            Color::Reset => true,
                            Color::Rgb(..) => true_color,
                            Color::Indexed(index) => !true_color && index >= 16,
                            _ => false,
                        };
                        assert!(concrete, "{name}: {section}.{key} uses {color:?}");
                    }
                }
            }
        }
    }

    #[test]
    fn panels_keep_the_terminal_background_and_readable_theme_colors() {
        let (_, mocha) = palettes().remove(0);
        let skin = UiSkin::from_terminal_palette(&mocha).expect("skin should generate");

        assert_eq!(skin.name(), "auto");
        assert_eq!(skin.style("core", "_default_").bg, Some(Color::Reset));
        assert_eq!(
            skin.style("core", "selected").bg,
            Some(Color::Rgb(0x89, 0xb4, 0xfa))
        );
        assert_eq!(
            skin.style("filehighlight", "executable").fg,
            Some(Color::Rgb(0xa6, 0xe3, 0xa1))
        );
    }

    #[test]
    fn default_text_is_corrected_only_when_it_is_hard_to_read() {
        for (name, palette) in palettes() {
            let skin = UiSkin::from_terminal_palette(&palette).expect("skin should generate");
            let panel = skin.style("core", "_default_");
            let legible = contrast(palette.foreground, palette.background) >= MIN_CONTRAST;
            assert_eq!(panel.fg == Some(Color::Reset), legible, "{name}");
            assert_eq!(panel.bg, Some(Color::Reset), "{name}");
        }
    }

    #[test]
    fn cursor_bar_stands_out_from_the_panel() {
        for (name, palette) in palettes() {
            let skin = UiSkin::from_terminal_palette(&palette).expect("skin should generate");
            for key in ["selected", "markselect"] {
                let bar = resolve(skin.style("core", key).bg, palette.background);
                assert!(
                    contrast(bar, palette.background) >= MIN_BAR_CONTRAST,
                    "{name}: {key} blends into the panel"
                );
            }
        }
    }
}

//! The colors of a message, and how they look in the user's theme.
//!
//! Senders pick their colors for a white page. In a dark theme light areas
//! turn dark, as in other mail programs, and text that could be read on its
//! background before stays readable on the new one.

/// How much text and background differ at least (WCAG level AA).
const READABLE: f32 = 4.5;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Color {
    pub red: u8,
    pub green: u8,
    pub blue: u8,
}

impl Color {
    pub const BLACK: Self = Self::new(0, 0, 0);
    pub const WHITE: Self = Self::new(255, 255, 255);

    pub const fn new(red: u8, green: u8, blue: u8) -> Self {
        Self { red, green, blue }
    }

    fn channels(self) -> [f32; 3] {
        [self.red, self.green, self.blue].map(|channel| f32::from(channel) / 255.)
    }

    fn from_channels(channels: [f32; 3]) -> Self {
        let [red, green, blue] = channels.map(|channel| (channel.clamp(0., 1.) * 255.).round() as u8);
        Self { red, green, blue }
    }

    /// This color with `alpha` over another.
    fn over(self, alpha: f32, below: Self) -> Self {
        let (top, below) = (self.channels(), below.channels());
        Self::from_channels(std::array::from_fn(|i| top[i] * alpha + below[i] * (1. - alpha)))
    }

    /// Relative luminance as WCAG defines it.
    fn luminance(self) -> f32 {
        let [red, green, blue] =
            self.channels().map(|c| if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) });
        0.2126 * red + 0.7152 * green + 0.0722 * blue
    }

    pub fn is_dark(self) -> bool {
        self.luminance() < 0.18
    }

    /// The lighter and darker of the channels give the lightness of HSL.
    fn lightness(self) -> f32 {
        let channels = self.channels();
        (channels.iter().copied().fold(0., f32::max) + channels.iter().copied().fold(1., f32::min)) / 2.
    }

    /// The same hue and saturation with another lightness.
    fn with_lightness(self, lightness: f32) -> Self {
        let old = self.lightness();
        let room = |lightness: f32| 1. - (2. * lightness - 1.).abs();
        let scale = if room(old) > 0.001 { room(lightness) / room(old) } else { 0. };
        Self::from_channels(self.channels().map(|c| (c - old) * scale + lightness))
    }

    fn hex(self) -> String {
        format!("#{:02x}{:02x}{:02x}", self.red, self.green, self.blue)
    }
}

impl std::fmt::Display for Color {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.hex())
    }
}

/// How well two colors can be told apart, from 1 to 21.
pub fn contrast(a: Color, b: Color) -> f32 {
    let (a, b) = (a.luminance() + 0.05, b.luminance() + 0.05);
    a.max(b) / a.min(b)
}

/// The colors of the user's theme.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Palette {
    pub background: Color,
    pub text: Color,
    pub link: Color,
}

/// What text stands on: as the sender sees it and as the user does.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Surface {
    sent: Color,
    pub(super) shown: Color,
    /// The page of the theme, not a color of the sender.
    page: bool,
}

impl Palette {
    pub(super) fn page(&self) -> Surface {
        Surface { sent: Color::WHITE, shown: self.background, page: true }
    }

    /// An area of the sender's `color` with `alpha` on another surface.
    pub(super) fn surface(&self, color: Color, alpha: f32, below: Surface) -> Surface {
        let sent = color.over(alpha, below.sent);
        if below.page && sent == Color::WHITE {
            return below;
        }
        Surface { sent, shown: self.area(sent), page: false }
    }

    fn area(&self, color: Color) -> Color {
        const LIGHT: f32 = 0.65;
        let lightness = color.lightness();
        if !self.background.is_dark() || lightness < LIGHT {
            return color;
        }
        // White is the page itself, and a bit darker is a bit lighter now.
        let page = self.background.lightness();
        let lighter = (1. - lightness) * 0.9;
        let channels = color.channels();
        let tint = channels.iter().copied().fold(0., f32::max) - channels.iter().copied().fold(1., f32::min);
        // What looks grey is the page with more light. The little color in it
        // would come out much stronger in the dark.
        if tint < 0.06 {
            Color::WHITE.over(lighter / (1. - page), self.background)
        } else {
            color.with_lightness(page + lighter)
        }
    }

    /// Text in the sender's `color`, or without one in that of the theme.
    pub(super) fn text(&self, color: Option<Color>, on: Surface) -> Color {
        match color {
            // Almost black is what everyone means by "text".
            None if on.page => self.text,
            Some(color) if on.page && color.lightness() < 0.2 => self.text,
            color => readable(color.unwrap_or(Color::BLACK), on),
        }
    }

    pub(super) fn link(&self, color: Option<Color>, on: Surface) -> Color {
        match color {
            Some(color) => readable(color, on),
            None => {
                // The link of the theme, wherever it can be read.
                if contrast(self.link, on.shown) >= 3. { self.link } else { towards(self.link, on.shown, READABLE) }
            }
        }
    }
}

/// Text that can be read as well as before. What the sender made hard to
/// read, such as white on white, stays so.
fn readable(color: Color, on: Surface) -> Color {
    let wanted = contrast(color, on.sent).min(READABLE);
    if contrast(color, on.shown) >= wanted {
        return color;
    }
    let flipped = color.with_lightness(1. - color.lightness());
    if contrast(flipped, on.shown) >= wanted { flipped } else { towards(flipped, on.shown, wanted) }
}

/// Moves a color away from a background until it stands out enough.
fn towards(color: Color, background: Color, wanted: f32) -> Color {
    let lighter = contrast(Color::WHITE, background) > contrast(Color::BLACK, background);
    let from = color.lightness();
    (1..=20)
        .map(|step| {
            let share = step as f32 / 20.;
            color.with_lightness(if lighter { from + (1. - from) * share } else { from * (1. - share) })
        })
        .find(|color| contrast(*color, background) >= wanted)
        .unwrap_or(if lighter { Color::WHITE } else { Color::BLACK })
}

/// Reads a color and how opaque it is. `None` if it is none or not known.
pub(super) fn parse(value: &str) -> Option<(Color, f32)> {
    let value = value.trim();
    let new = |(red, green, blue)| Color::new(red, green, blue);
    if let Some(hex) = value.strip_prefix('#') {
        return cssparser::color::parse_hash_color(hex.as_bytes())
            .ok()
            .map(|(red, green, blue, alpha)| (new((red, green, blue)), alpha));
    }
    if let Some(inner) = value.strip_prefix("rgb").and_then(|v| v.trim_start_matches('a').strip_prefix('(')) {
        let parts: Vec<&str> = inner
            .split(')')
            .next()?
            .split(|c: char| c == ',' || c == '/' || c.is_whitespace())
            .filter(|part| !part.is_empty())
            .collect();
        let number = |part: &str, of: f32| -> Option<f32> {
            let number = match part.strip_suffix('%') {
                Some(share) => share.parse::<f32>().ok()? / 100. * of,
                None => part.parse().ok()?,
            };
            number.is_finite().then_some(number)
        };
        let [red, green, blue, rest @ ..] = parts.as_slice() else { return None };
        let channel = |part: &str| number(part, 255.).map(|n| n.round().clamp(0., 255.) as u8);
        let alpha = rest.first().map_or(Some(1.), |alpha| number(alpha, 1.))?;
        return Some((Color::new(channel(red)?, channel(green)?, channel(blue)?), alpha.clamp(0., 1.)));
    }
    if let Ok(named) = cssparser::color::parse_named_color(value) {
        return Some((new(named), 1.));
    }
    // `bgcolor="ffffff"`, as old programs write it.
    (value.len() == 6)
        .then(|| cssparser::color::parse_hash_color(value.as_bytes()).ok())
        .flatten()
        .map(|(red, green, blue, _)| (new((red, green, blue)), 1.))
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIGHT: Palette =
        Palette { background: Color::WHITE, text: Color::new(10, 10, 10), link: Color::new(37, 99, 235) };
    const DARK: Palette =
        Palette { background: Color::new(24, 24, 27), text: Color::new(250, 250, 250), link: Color::new(96, 165, 250) };

    #[test]
    fn light_grey_keeps_the_tone_of_a_dark_page() {
        let palette = Palette { background: Color::new(15, 18, 30), ..DARK };
        let shown = palette.surface(Color::new(248, 249, 250), 1., palette.page()).shown;
        assert!(shown.blue > shown.red && shown.blue > shown.green, "{shown}");
        assert!(shown.lightness() > palette.background.lightness(), "{shown}");
        assert_eq!(
            palette.surface(Color::WHITE, 1., palette.surface(Color::BLACK, 1., palette.page())).shown,
            palette.background
        );
    }

    #[test]
    fn reads_colors() {
        for (text, expected) in [
            ("#fff", Some((Color::WHITE, 1.))),
            ("#0b57d0", Some((Color::new(11, 87, 208), 1.))),
            ("rgb(1, 2,3)", Some((Color::new(1, 2, 3), 1.))),
            ("rgba(1,2,3,.5)", Some((Color::new(1, 2, 3), 0.5))),
            ("rgb(100% 0% 0% / 50%)", Some((Color::new(255, 0, 0), 0.5))),
            ("white", Some((Color::WHITE, 1.))),
            ("ffffff", Some((Color::WHITE, 1.))),
            ("transparent", None),
            ("inherit", None),
            ("rgb(1,2)", None),
            ("#ggg", None),
            ("", None),
        ] {
            assert_eq!(parse(text), expected, "{text}");
        }
    }

    #[test]
    fn a_light_theme_shows_the_colors_as_they_were_sent() {
        let card = LIGHT.surface(Color::new(232, 234, 237), 1., LIGHT.page());
        assert_eq!(card.shown, Color::new(232, 234, 237));
        assert_eq!(LIGHT.text(Some(Color::new(95, 99, 104)), card), Color::new(95, 99, 104));
        assert_eq!(LIGHT.text(Some(Color::WHITE), LIGHT.page()), Color::WHITE, "hidden text stays hidden");
    }

    #[test]
    fn text_stays_readable_in_a_dark_theme() {
        let page = DARK.page();
        assert_eq!(DARK.surface(Color::WHITE, 1., page).shown, DARK.background);
        let areas =
            [Color::WHITE, Color::new(232, 234, 237), Color::new(255, 235, 59), Color::new(11, 87, 208), Color::BLACK];
        let texts =
            [Color::BLACK, Color::new(95, 99, 104), Color::new(11, 87, 208), Color::new(180, 0, 0), Color::WHITE];
        for area in areas {
            let surface = DARK.surface(area, 1., page);
            for text in texts {
                let before = contrast(text, area);
                let shown = DARK.text(Some(text), surface);
                let after = contrast(shown, surface.shown);
                assert!(after >= before.min(READABLE) - 0.01, "{text} on {area}: {before} became {after}");
            }
            let least = contrast(Color::BLACK, area).min(READABLE) - 0.01;
            assert!(contrast(DARK.text(None, surface), surface.shown) >= least, "{area}");
            assert!(contrast(DARK.link(None, surface), surface.shown) >= 3., "{area}");
        }
    }

    #[test]
    fn a_dark_theme_keeps_cards_apart_from_the_page() {
        let card = DARK.surface(Color::new(232, 234, 237), 1., DARK.page());
        assert!(card.shown.is_dark() && card.shown.lightness() > DARK.background.lightness());
        // A colored button stays as it is.
        assert_eq!(DARK.surface(Color::new(11, 87, 208), 1., card).shown, Color::new(11, 87, 208));
    }

    #[test]
    fn colors_that_let_light_through_mix_with_what_is_below() {
        let half = LIGHT.surface(Color::BLACK, 0.5, LIGHT.page());
        assert_eq!(half.shown, Color::new(128, 128, 128));
    }
}

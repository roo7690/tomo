//! Project colours (AGENTS.md §5.1): the provider's calendar or list colour
//! when there is one, else a palette colour picked from the project name.
//! Derived text colours are darkened until they reach 4.5:1 contrast.

use slint::Color;

/// Colours used to draw one project.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ProjectColors {
    /// Accent (dots, current cycle dot).
    pub accent: Color,
    /// Block card background.
    pub bg: Color,
    /// Meta text on `bg`.
    pub fg2: Color,
    /// Task separators inside the card.
    pub rule: Color,
}

/// The three project accents of the design, with their tuned companions.
const PALETTE: [(u32, u32, u32, u32); 3] = [
    (0xFFC83D, 0xFFF6DC, 0x5E5A4E, 0xF0E4BC),
    (0x8FA8FF, 0xEEF2FF, 0x4D5677, 0xDCE3FA),
    (0x7BC8A4, 0xE8F5EE, 0x3D5E4F, 0xCDE9DA),
];

fn rgb(c: u32) -> Color {
    Color::from_rgb_u8((c >> 16) as u8, (c >> 8) as u8, c as u8)
}

fn mix(a: u32, b: u32, t: f32) -> u32 {
    let ch = |s: u32| {
        let x = ((a >> s) & 0xFF) as f32;
        let y = ((b >> s) & 0xFF) as f32;
        ((x + (y - x) * t).round() as u32) << s
    };
    ch(16) | ch(8) | ch(0)
}

fn luminance(c: u32) -> f32 {
    let lin = |v: u32| {
        let v = v as f32 / 255.0;
        if v <= 0.03928 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * lin((c >> 16) & 0xFF) + 0.7152 * lin((c >> 8) & 0xFF) + 0.0722 * lin(c & 0xFF)
}

/// WCAG 2 contrast ratio.
pub fn contrast(a: u32, b: u32) -> f32 {
    let (la, lb) = (luminance(a), luminance(b));
    (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
}

fn hash(s: &str) -> usize {
    s.bytes()
        .fold(5381usize, |h, b| h.wrapping_mul(33) ^ usize::from(b))
}

pub fn project(color: Option<u32>, project: &str) -> ProjectColors {
    if let Some(c) = color
        && let Some(p) = PALETTE.iter().find(|p| p.0 == c)
    {
        return from_palette(*p);
    }
    match color {
        Some(c) => derived(c),
        None => from_palette(PALETTE[hash(&project.to_lowercase()) % PALETTE.len()]),
    }
}

fn from_palette(p: (u32, u32, u32, u32)) -> ProjectColors {
    ProjectColors {
        accent: rgb(p.0),
        bg: rgb(p.1),
        fg2: rgb(p.2),
        rule: rgb(p.3),
    }
}

fn derived(c: u32) -> ProjectColors {
    let bg = mix(c, 0xFFFFFF, 0.86);
    let mut t = 0.4;
    let mut fg2 = mix(c, 0x000000, t);
    while contrast(fg2, bg) < 4.5 && t < 1.0 {
        t += 0.05;
        fg2 = mix(c, 0x000000, t);
    }
    ProjectColors {
        accent: rgb(c),
        bg: rgb(bg),
        fg2: rgb(fg2),
        rule: rgb(mix(c, 0xFFFFFF, 0.65)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(c: Color) -> u32 {
        (u32::from(c.red()) << 16) | (u32::from(c.green()) << 8) | u32::from(c.blue())
    }

    #[test]
    fn palette_text_meets_contrast() {
        for p in PALETTE {
            assert!(contrast(p.2, p.1) >= 4.5, "{:06X} on {:06X}", p.2, p.1);
        }
    }

    #[test]
    fn derived_text_meets_contrast() {
        for c in [0x0082C9, 0xFF0000, 0xFFFF00, 0x00FF00, 0x9E69AF, 0x333333] {
            let p = project(Some(c), "x");
            assert!(contrast(hex(p.fg2), hex(p.bg)) >= 4.5, "{c:06X}");
        }
    }

    #[test]
    fn known_colour_uses_design_values() {
        let p = project(Some(0xFFC83D), "Work");
        assert_eq!(hex(p.bg), 0xFFF6DC);
        assert_eq!(hex(p.fg2), 0x5E5A4E);
    }

    #[test]
    fn fallback_is_stable() {
        assert_eq!(project(None, "Work"), project(None, "work"));
    }
}

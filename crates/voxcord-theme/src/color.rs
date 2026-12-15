//! Color parsing (`#RGB`, `#RGBA`, `#RRGGBB`, `#RRGGBBAA`, `rgb()`, `rgba()`, `hsl()`, `hsla()`)
//! into packed `0xRRGGBBAA` `u32` (matching Discord Phoenix's `mana-gpui-tokens` table verified in Exp 0.4)
//! and GPUI `Hsla` (`f32` × 4).

use thiserror::Error;

#[derive(Debug, Error, PartialEq, Eq)]
pub enum ColorError {
    #[error("invalid color syntax: '{0}'")]
    Invalid(String),
}

/// 8-bit sRGB + Alpha color packed into `0xRRGGBBAA` `u32`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RgbaColor {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

/// GPUI-compatible normalized HSLA color (`h, s, l, a` in `0.0..=1.0`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HslaColor {
    pub h: f32,
    pub s: f32,
    pub l: f32,
    pub a: f32,
}

impl RgbaColor {
    pub const fn new(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self { r, g, b, a }
    }

    /// Packs into `0xRRGGBBAA` `u32`, matching `mana-gpui-tokens` in-memory representation (`Exp 0.4`).
    pub const fn to_packed_u32(self) -> u32 {
        ((self.r as u32) << 24) | ((self.g as u32) << 16) | ((self.b as u32) << 8) | (self.a as u32)
    }

    /// Formats as lowercase `#rrggbb` (when opaque) or `#rrggbbaa`.
    pub fn to_hex(self) -> String {
        if self.a == 0xFF {
            format!("#{:02x}{:02x}{:02x}", self.r, self.g, self.b)
        } else {
            format!("#{:02x}{:02x}{:02x}{:02x}", self.r, self.g, self.b, self.a)
        }
    }

    /// Converts sRGB RGBA into normalized HSLA (`0.0..=1.0`).
    pub fn to_hsla(self) -> HslaColor {
        let r = self.r as f32 / 255.0;
        let g = self.g as f32 / 255.0;
        let b = self.b as f32 / 255.0;
        let a = self.a as f32 / 255.0;

        let max = r.max(g).max(b);
        let min = r.min(g).min(b);
        let l = (max + min) * 0.5;
        let d = max - min;

        if d == 0.0 {
            return HslaColor {
                h: 0.0,
                s: 0.0,
                l,
                a,
            };
        }

        let s = if l > 0.5 {
            d / (2.0 - max - min)
        } else {
            d / (max + min)
        };

        let mut h = if (max - r).abs() < f32::EPSILON {
            (g - b) / d + if g < b { 6.0 } else { 0.0 }
        } else if (max - g).abs() < f32::EPSILON {
            (b - r) / d + 2.0
        } else {
            (r - g) / d + 4.0
        };
        h /= 6.0;

        HslaColor { h, s, l, a }
    }

    /// Parses `#RGB`, `#RGBA`, `#RRGGBB`, `#RRGGBBAA`, `rgb()`, `rgba()`, `hsl()`, `hsla()`.
    pub fn parse(raw: &str) -> Result<Self, ColorError> {
        let s = raw.trim();
        if let Some(hex) = s.strip_prefix('#') {
            return parse_hex(hex, s);
        }
        let lower = s.to_ascii_lowercase();
        if let Some(inner) = lower
            .strip_prefix("rgba(")
            .or_else(|| lower.strip_prefix("rgb("))
            .and_then(|x| x.strip_suffix(')'))
        {
            return parse_rgb_fn(inner, s);
        }
        if let Some(inner) = lower
            .strip_prefix("hsla(")
            .or_else(|| lower.strip_prefix("hsl("))
            .and_then(|x| x.strip_suffix(')'))
        {
            return parse_hsl_fn(inner, s);
        }
        Err(ColorError::Invalid(s.to_string()))
    }
}

fn parse_hex(hex: &str, orig: &str) -> Result<RgbaColor, ColorError> {
    let err = || ColorError::Invalid(orig.to_string());
    match hex.len() {
        3 => {
            let r = u8::from_str_radix(&hex[0..1], 16).map_err(|_| err())? * 17;
            let g = u8::from_str_radix(&hex[1..2], 16).map_err(|_| err())? * 17;
            let b = u8::from_str_radix(&hex[2..3], 16).map_err(|_| err())? * 17;
            Ok(RgbaColor::new(r, g, b, 0xFF))
        }
        4 => {
            let r = u8::from_str_radix(&hex[0..1], 16).map_err(|_| err())? * 17;
            let g = u8::from_str_radix(&hex[1..2], 16).map_err(|_| err())? * 17;
            let b = u8::from_str_radix(&hex[2..3], 16).map_err(|_| err())? * 17;
            let a = u8::from_str_radix(&hex[3..4], 16).map_err(|_| err())? * 17;
            Ok(RgbaColor::new(r, g, b, a))
        }
        6 => {
            let r = u8::from_str_radix(&hex[0..2], 16).map_err(|_| err())?;
            let g = u8::from_str_radix(&hex[2..4], 16).map_err(|_| err())?;
            let b = u8::from_str_radix(&hex[4..6], 16).map_err(|_| err())?;
            Ok(RgbaColor::new(r, g, b, 0xFF))
        }
        8 => {
            let r = u8::from_str_radix(&hex[0..2], 16).map_err(|_| err())?;
            let g = u8::from_str_radix(&hex[2..4], 16).map_err(|_| err())?;
            let b = u8::from_str_radix(&hex[4..6], 16).map_err(|_| err())?;
            let a = u8::from_str_radix(&hex[6..8], 16).map_err(|_| err())?;
            Ok(RgbaColor::new(r, g, b, a))
        }
        _ => Err(err()),
    }
}

fn parse_alpha(s: &str, orig: &str) -> Result<u8, ColorError> {
    let t = s.trim();
    let f = if let Some(pct) = t.strip_suffix('%') {
        pct.trim()
            .parse::<f32>()
            .map_err(|_| ColorError::Invalid(orig.to_string()))?
            / 100.0
    } else {
        t.parse::<f32>()
            .map_err(|_| ColorError::Invalid(orig.to_string()))?
    };
    Ok((f.clamp(0.0, 1.0) * 255.0).round() as u8)
}

fn parse_rgb_fn(inner: &str, orig: &str) -> Result<RgbaColor, ColorError> {
    let err = || ColorError::Invalid(orig.to_string());
    let parts: Vec<&str> = inner
        .split(|c: char| c == ',' || c == '/' || c.is_whitespace())
        .filter(|s| !s.is_empty())
        .collect();
    if parts.len() != 3 && parts.len() != 4 {
        return Err(err());
    }
    let r = parts[0]
        .parse::<f32>()
        .map_err(|_| err())?
        .clamp(0.0, 255.0)
        .round() as u8;
    let g = parts[1]
        .parse::<f32>()
        .map_err(|_| err())?
        .clamp(0.0, 255.0)
        .round() as u8;
    let b = parts[2]
        .parse::<f32>()
        .map_err(|_| err())?
        .clamp(0.0, 255.0)
        .round() as u8;
    let a = if parts.len() == 4 {
        parse_alpha(parts[3], orig)?
    } else {
        0xFF
    };
    Ok(RgbaColor::new(r, g, b, a))
}

fn parse_hsl_fn(inner: &str, orig: &str) -> Result<RgbaColor, ColorError> {
    let err = || ColorError::Invalid(orig.to_string());
    let parts: Vec<&str> = inner
        .split(|c: char| c == ',' || c == '/' || c.is_whitespace())
        .filter(|s| !s.is_empty())
        .collect();
    if parts.len() != 3 && parts.len() != 4 {
        return Err(err());
    }
    let h_deg = parts[0]
        .trim_end_matches("deg")
        .parse::<f32>()
        .map_err(|_| err())?;
    let s_pct = parts[1]
        .strip_suffix('%')
        .ok_or_else(err)?
        .parse::<f32>()
        .map_err(|_| err())?;
    let l_pct = parts[2]
        .strip_suffix('%')
        .ok_or_else(err)?
        .parse::<f32>()
        .map_err(|_| err())?;
    let a = if parts.len() == 4 {
        parse_alpha(parts[3], orig)?
    } else {
        0xFF
    };

    let h = ((h_deg % 360.0) + 360.0) % 360.0 / 360.0;
    let s = (s_pct / 100.0).clamp(0.0, 1.0);
    let l = (l_pct / 100.0).clamp(0.0, 1.0);

    let (r, g, b) = if s == 0.0 {
        (l, l, l)
    } else {
        let q = if l < 0.5 {
            l * (1.0 + s)
        } else {
            l + s - l * s
        };
        let p = 2.0 * l - q;
        (
            hue_to_rgb(p, q, h + 1.0 / 3.0),
            hue_to_rgb(p, q, h),
            hue_to_rgb(p, q, h - 1.0 / 3.0),
        )
    };
    Ok(RgbaColor::new(
        (r * 255.0).round() as u8,
        (g * 255.0).round() as u8,
        (b * 255.0).round() as u8,
        a,
    ))
}

fn hue_to_rgb(p: f32, q: f32, mut t: f32) -> f32 {
    if t < 0.0 {
        t += 1.0;
    }
    if t > 1.0 {
        t -= 1.0;
    }
    if t < 1.0 / 6.0 {
        return p + (q - p) * 6.0 * t;
    }
    if t < 0.5 {
        return q;
    }
    if t < 2.0 / 3.0 {
        return p + (q - p) * (2.0 / 3.0 - t) * 6.0;
    }
    p
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_hex_rgb_and_hsl_into_packed_rgba() {
        let c = RgbaColor::parse("#5865f2").unwrap();
        assert_eq!(c.to_packed_u32(), 0x5865_f2ff);
        assert_eq!(c.to_hex(), "#5865f2");

        let c2 = RgbaColor::parse("rgba(30, 30, 46, 0.5)").unwrap();
        assert_eq!((c2.r, c2.g, c2.b, c2.a), (30, 30, 46, 128));

        let c3 = RgbaColor::parse("hsl(0, 100%, 50%)").unwrap();
        assert_eq!((c3.r, c3.g, c3.b, c3.a), (255, 0, 0, 255));
    }
}

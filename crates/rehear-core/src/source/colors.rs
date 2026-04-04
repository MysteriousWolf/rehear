use image::RgbImage;
use palette_extract::get_palette_rgb;

const DEFAULT_PRIMARY: [u8; 3] = [233, 69, 96];
const DEFAULT_SECONDARY: [u8; 3] = [78, 204, 163];
const DEFAULT_BACKGROUND: [u8; 3] = [26, 26, 46];
const TARGET_PALETTE_SIZE: usize = 5;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AccentColors {
    pub primary: [u8; 3],
    pub secondary: [u8; 3],
    pub background: [u8; 3],
}

impl Default for AccentColors {
    fn default() -> Self {
        Self {
            primary: DEFAULT_PRIMARY,
            secondary: DEFAULT_SECONDARY,
            background: DEFAULT_BACKGROUND,
        }
    }
}

pub fn extract_accent_colors(image_bytes: &[u8]) -> AccentColors {
    let image = match image::load_from_memory(image_bytes) {
        Ok(image) => image.into_rgb8(),
        Err(_) => return AccentColors::default(),
    };

    let palette = extract_palette(&image);
    if palette.is_empty() {
        return AccentColors::default();
    }

    let background = palette
        .iter()
        .copied()
        .min_by(|a, b| luminance(*a).total_cmp(&luminance(*b)))
        .map(|rgb| clamp_luminance(rgb, 0.08, 0.24))
        .unwrap_or(DEFAULT_BACKGROUND);

    let primary_idx = palette
        .iter()
        .position(|&rgb| is_vibrant_candidate(rgb))
        .unwrap_or(0);
    let primary = normalize_primary(palette[primary_idx], background);

    let secondary = palette
        .iter()
        .enumerate()
        .find_map(|(idx, &rgb)| {
            if idx == primary_idx {
                return None;
            }

            let normalized = normalize_secondary(rgb, background);
            has_enough_contrast(primary, normalized).then_some(normalized)
        })
        .or_else(|| {
            palette
                .iter()
                .enumerate()
                .filter(|(idx, _)| *idx != primary_idx)
                .map(|(_, &rgb)| normalize_secondary(rgb, background))
                .max_by(|a, b| color_distance(primary, *a).total_cmp(&color_distance(primary, *b)))
        })
        .unwrap_or_else(|| shifted_variant(primary, background));

    AccentColors {
        primary,
        secondary,
        background,
    }
}

fn extract_palette(image: &RgbImage) -> Vec<[u8; 3]> {
    get_palette_rgb(image.as_raw())
        .into_iter()
        .take(TARGET_PALETTE_SIZE)
        .map(|rgb| [rgb.r, rgb.g, rgb.b])
        .collect()
}

fn normalize_primary(rgb: [u8; 3], background: [u8; 3]) -> [u8; 3] {
    let mut color = saturate(rgb, 0.18);
    color = clamp_luminance(color, 0.28, 0.82);
    if contrast_ratio(color, background) < 2.8 {
        color = adjust_towards_contrast(color, background, 2.8);
    }
    color
}

fn normalize_secondary(rgb: [u8; 3], background: [u8; 3]) -> [u8; 3] {
    let mut color = saturate(rgb, 0.10);
    color = clamp_luminance(color, 0.24, 0.78);
    if contrast_ratio(color, background) < 2.4 {
        color = adjust_towards_contrast(color, background, 2.4);
    }
    color
}

fn is_vibrant_candidate(rgb: [u8; 3]) -> bool {
    let lum = luminance(rgb);
    let sat = saturation(rgb);
    (0.08..=0.92).contains(&lum) && sat >= 0.28
}

fn has_enough_contrast(a: [u8; 3], b: [u8; 3]) -> bool {
    contrast_ratio(a, b) >= 1.35 || color_distance(a, b) >= 0.24
}

fn shifted_variant(primary: [u8; 3], background: [u8; 3]) -> [u8; 3] {
    let (h, s, l) = rgb_to_hsl(primary);
    let shifted_h = (h + 0.14) % 1.0;
    let shifted_s = (s * 0.92).clamp(0.22, 0.75);
    let shifted_l = if l > 0.55 {
        l * 0.72
    } else {
        (l + 0.18).clamp(0.28, 0.76)
    };
    let color = hsl_to_rgb(shifted_h, shifted_s, shifted_l);
    normalize_secondary(color, background)
}

fn adjust_towards_contrast(mut color: [u8; 3], against: [u8; 3], min_contrast: f32) -> [u8; 3] {
    let against_lum = luminance(against);
    for _ in 0..6 {
        if contrast_ratio(color, against) >= min_contrast {
            break;
        }
        let (_, s, l) = rgb_to_hsl(color);
        let next_l = if against_lum < 0.5 {
            (l + 0.08).clamp(0.0, 0.9)
        } else {
            (l - 0.08).clamp(0.12, 1.0)
        };
        color = hsl_to_rgb(rgb_to_hsl(color).0, s, next_l);
    }
    color
}

fn clamp_luminance(rgb: [u8; 3], min_lum: f32, max_lum: f32) -> [u8; 3] {
    let (h, s, l) = rgb_to_hsl(rgb);
    let adjusted = if l < min_lum {
        min_lum
    } else if l > max_lum {
        max_lum
    } else {
        l
    };
    hsl_to_rgb(h, s, adjusted)
}

fn saturate(rgb: [u8; 3], amount: f32) -> [u8; 3] {
    let (h, s, l) = rgb_to_hsl(rgb);
    hsl_to_rgb(h, (s + amount).clamp(0.0, 1.0), l)
}

fn saturation(rgb: [u8; 3]) -> f32 {
    rgb_to_hsl(rgb).1
}

fn color_distance(a: [u8; 3], b: [u8; 3]) -> f32 {
    let dr = a[0] as f32 / 255.0 - b[0] as f32 / 255.0;
    let dg = a[1] as f32 / 255.0 - b[1] as f32 / 255.0;
    let db = a[2] as f32 / 255.0 - b[2] as f32 / 255.0;
    (dr * dr + dg * dg + db * db).sqrt()
}

fn luminance(rgb: [u8; 3]) -> f32 {
    let [r, g, b] = rgb.map(|channel| {
        let value = channel as f32 / 255.0;
        if value <= 0.04045 {
            value / 12.92
        } else {
            ((value + 0.055) / 1.055).powf(2.4)
        }
    });

    0.2126 * r + 0.7152 * g + 0.0722 * b
}

fn contrast_ratio(a: [u8; 3], b: [u8; 3]) -> f32 {
    let lum_a = luminance(a);
    let lum_b = luminance(b);
    let (lighter, darker) = if lum_a >= lum_b {
        (lum_a, lum_b)
    } else {
        (lum_b, lum_a)
    };
    (lighter + 0.05) / (darker + 0.05)
}

fn rgb_to_hsl(rgb: [u8; 3]) -> (f32, f32, f32) {
    let r = rgb[0] as f32 / 255.0;
    let g = rgb[1] as f32 / 255.0;
    let b = rgb[2] as f32 / 255.0;

    let max = r.max(g.max(b));
    let min = r.min(g.min(b));
    let delta = max - min;
    let l = (max + min) * 0.5;

    if delta.abs() < f32::EPSILON {
        return (0.0, 0.0, l);
    }

    let s = delta / (1.0 - (2.0 * l - 1.0).abs());
    let h = if (max - r).abs() < f32::EPSILON {
        ((g - b) / delta).rem_euclid(6.0)
    } else if (max - g).abs() < f32::EPSILON {
        (b - r) / delta + 2.0
    } else {
        (r - g) / delta + 4.0
    } / 6.0;

    (h, s, l)
}

fn hsl_to_rgb(h: f32, s: f32, l: f32) -> [u8; 3] {
    if s <= f32::EPSILON {
        let value = (l * 255.0).round() as u8;
        return [value, value, value];
    }

    let q = if l < 0.5 {
        l * (1.0 + s)
    } else {
        l + s - l * s
    };
    let p = 2.0 * l - q;

    [
        hue_to_rgb(p, q, h + 1.0 / 3.0),
        hue_to_rgb(p, q, h),
        hue_to_rgb(p, q, h - 1.0 / 3.0),
    ]
    .map(|channel| (channel * 255.0).round() as u8)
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
    if t < 1.0 / 2.0 {
        return q;
    }
    if t < 2.0 / 3.0 {
        return p + (q - p) * (2.0 / 3.0 - t) * 6.0;
    }
    p
}

//! Image filters applied to a whole layer or to its selected part.

/// A filter with its settings.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Filter {
    /// Both from -1 to 1; zero changes nothing.
    BrightnessContrast {
        brightness: f32,
        contrast: f32,
    },
    /// `hue` in degrees, the others from -1 to 1; zero changes nothing.
    HueSaturation {
        hue: f32,
        saturation: f32,
        lightness: f32,
    },
    Invert,
    Grayscale,
    /// Reduces each colour channel to this many levels.
    Posterize {
        levels: u32,
    },
    /// Gaussian blur reaching this many pixels.
    Blur {
        radius: f32,
    },
    /// Zero changes nothing.
    Sharpen {
        amount: f32,
    },
    /// Squares of one colour with this side in pixels.
    Mosaic {
        size: u32,
    },
    /// Gives each pixel the colour the gradient has at that pixel's
    /// brightness: its start for black, its end for white.
    GradientMap(crate::Gradient),
}

impl Filter {
    pub const MAX_BLUR_RADIUS: f32 = 64.0;
    pub const MAX_SHARPEN: f32 = 4.0;
    pub const POSTERIZE_LEVELS: std::ops::RangeInclusive<u32> = 2..=16;
    pub const MOSAIC_SIZE: std::ops::RangeInclusive<u32> = 2..=128;

    /// One of each kind, with settings that are a sensible place to start.
    pub const ALL: [Filter; 9] = [
        Filter::BrightnessContrast { brightness: 0.0, contrast: 0.0 },
        Filter::HueSaturation { hue: 0.0, saturation: 0.0, lightness: 0.0 },
        Filter::Blur { radius: 6.0 },
        Filter::Sharpen { amount: 1.0 },
        Filter::Mosaic { size: 12 },
        Filter::Posterize { levels: 4 },
        Filter::GradientMap(crate::Gradient::PRESETS[1].1),
        Filter::Grayscale,
        Filter::Invert,
    ];

    /// The same filter with every setting inside what it supports.
    pub fn sanitized(self) -> Self {
        let signed = |value: f32| if value.is_finite() { value.clamp(-1.0, 1.0) } else { 0.0 };
        let within = |value: f32, max: f32| if value.is_finite() { value.clamp(0.0, max) } else { 0.0 };
        match self {
            Filter::BrightnessContrast { brightness, contrast } => {
                Filter::BrightnessContrast { brightness: signed(brightness), contrast: signed(contrast) }
            }
            Filter::HueSaturation { hue, saturation, lightness } => Filter::HueSaturation {
                hue: if hue.is_finite() { hue.clamp(-180.0, 180.0) } else { 0.0 },
                saturation: signed(saturation),
                lightness: signed(lightness),
            },
            Filter::Posterize { levels } => Filter::Posterize {
                levels: levels.clamp(*Self::POSTERIZE_LEVELS.start(), *Self::POSTERIZE_LEVELS.end()),
            },
            Filter::Blur { radius } => Filter::Blur { radius: within(radius, Self::MAX_BLUR_RADIUS) },
            Filter::Sharpen { amount } => Filter::Sharpen { amount: within(amount, Self::MAX_SHARPEN) },
            Filter::Mosaic { size } => {
                Filter::Mosaic { size: size.clamp(*Self::MOSAIC_SIZE.start(), *Self::MOSAIC_SIZE.end()) }
            }
            Filter::GradientMap(gradient) => Filter::GradientMap(gradient.sanitized()),
            Filter::Invert | Filter::Grayscale => self,
        }
    }

    /// Whether applying the filter would leave every pixel as it is.
    pub fn is_identity(self) -> bool {
        match self.sanitized() {
            Filter::BrightnessContrast { brightness, contrast } => brightness == 0.0 && contrast == 0.0,
            Filter::HueSaturation { hue, saturation, lightness } => {
                hue == 0.0 && saturation == 0.0 && lightness == 0.0
            }
            Filter::Blur { radius } => radius < 0.5,
            Filter::Sharpen { amount } => amount == 0.0,
            Filter::Invert
            | Filter::Grayscale
            | Filter::Posterize { .. }
            | Filter::Mosaic { .. }
            | Filter::GradientMap(_) => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_are_brought_into_range() {
        assert_eq!(
            Filter::BrightnessContrast { brightness: 9.0, contrast: f32::NAN }.sanitized(),
            Filter::BrightnessContrast { brightness: 1.0, contrast: 0.0 }
        );
        assert_eq!(
            Filter::Blur { radius: 1e9 }.sanitized(),
            Filter::Blur { radius: Filter::MAX_BLUR_RADIUS }
        );
        assert_eq!(Filter::Posterize { levels: 0 }.sanitized(), Filter::Posterize { levels: 2 });
        assert_eq!(Filter::Mosaic { size: 100_000 }.sanitized(), Filter::Mosaic { size: 128 });
    }

    #[test]
    fn neutral_settings_are_recognised() {
        assert!(Filter::ALL[0].is_identity() && Filter::ALL[1].is_identity());
        assert!(Filter::Blur { radius: 0.0 }.is_identity() && Filter::Sharpen { amount: 0.0 }.is_identity());
        assert!(!Filter::Invert.is_identity() && !Filter::Blur { radius: 3.0 }.is_identity());
    }
}

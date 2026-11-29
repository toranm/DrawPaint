//! A set of colour swatches, readable and writable as a GIMP palette
//! (`.gpl`), which most painting programs understand.

/// Most colours a palette holds.
pub const MAX_COLORS: usize = 512;

/// Straight sRGB colours, in the order the user added them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Palette {
    colors: Vec<[u8; 3]>,
}

impl Default for Palette {
    /// A small general-purpose set to start from.
    fn default() -> Self {
        const STARTER: [[u8; 3]; 16] = [
            [0, 0, 0],
            [255, 255, 255],
            [128, 128, 128],
            [200, 200, 200],
            [220, 50, 47],
            [240, 130, 40],
            [250, 210, 60],
            [120, 190, 70],
            [40, 140, 90],
            [60, 180, 200],
            [50, 110, 210],
            [110, 80, 200],
            [200, 90, 170],
            [250, 200, 180],
            [190, 130, 90],
            [110, 70, 50],
        ];
        Self { colors: STARTER.to_vec() }
    }
}

impl Palette {
    pub fn empty() -> Self {
        Self { colors: Vec::new() }
    }

    pub fn colors(&self) -> &[[u8; 3]] {
        &self.colors
    }

    /// Adds a colour at the end unless the palette already has it or is
    /// full. Returns whether it was added.
    pub fn add(&mut self, color: [u8; 3]) -> bool {
        let fits = self.colors.len() < MAX_COLORS && !self.colors.contains(&color);
        if fits {
            self.colors.push(color);
        }
        fits
    }

    /// Removes the colour at `index`. Returns whether there was one.
    pub fn remove(&mut self, index: usize) -> bool {
        let exists = index < self.colors.len();
        if exists {
            self.colors.remove(index);
        }
        exists
    }

    /// The palette as the text of a GIMP palette file.
    pub fn to_gpl(&self, name: &str) -> String {
        let name: String = name.chars().filter(|c| !c.is_control()).collect();
        let mut text = format!("GIMP Palette\nName: {name}\nColumns: 8\n#\n");
        for [r, g, b] in &self.colors {
            text.push_str(&format!("{r:3} {g:3} {b:3}\t#{r:02x}{g:02x}{b:02x}\n"));
        }
        text
    }

    /// Reads the text of a GIMP palette file. Returns `None` if it is not
    /// one. Lines that are not colours are skipped, as GIMP does.
    pub fn from_gpl(text: &str) -> Option<Self> {
        let mut lines = text.lines();
        if lines.next()?.trim() != "GIMP Palette" {
            return None;
        }
        let mut palette = Self::empty();
        for line in lines {
            let mut fields = line.split_whitespace();
            let mut channel = || fields.next()?.parse::<u8>().ok();
            if let (Some(r), Some(g), Some(b)) = (channel(), channel(), channel()) {
                palette.add([r, g, b]);
            }
        }
        Some(palette)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colours_are_added_once_and_removed() {
        let mut palette = Palette::empty();
        assert!(palette.add([1, 2, 3]));
        assert!(!palette.add([1, 2, 3]));
        assert!(palette.add([4, 5, 6]));
        assert!(palette.remove(0));
        assert!(!palette.remove(5));
        assert_eq!(palette.colors(), &[[4, 5, 6]]);
        for index in 0..MAX_COLORS * 2 {
            palette.add([(index % 256) as u8, (index / 256) as u8, 9]);
        }
        assert_eq!(palette.colors().len(), MAX_COLORS);
    }

    #[test]
    fn gimp_palettes_round_trip() {
        let palette = Palette::default();
        let text = palette.to_gpl("Mi\npaleta");
        assert!(text.starts_with("GIMP Palette\nName: Mipaleta\n"));
        assert_eq!(Palette::from_gpl(&text), Some(palette));
    }

    #[test]
    fn foreign_palettes_are_read_leniently() {
        let text = "GIMP Palette\r\nName: Other\r\nColumns: 4\r\n# comment\r\n  0   0   0\tBlack\r\n\
                    255 128 0 Orange peel\r\nnot a colour\r\n300 0 0 out of range\r\n12 34\r\n10 20 30\r\n";
        let palette = Palette::from_gpl(text).unwrap();
        assert_eq!(palette.colors(), &[[0, 0, 0], [255, 128, 0], [10, 20, 30]]);
        assert_eq!(Palette::from_gpl("JASC-PAL\n0100\n"), None);
        assert_eq!(Palette::from_gpl(""), None);
    }
}

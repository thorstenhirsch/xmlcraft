//! What makes an invoice the sender's own: a logo, an accent colour, lines of their own in the footer and the payment code.
//!
//! None of it comes from the invoice: the caller gives it, from the user's settings.
//!
//! A logo is a PNG or a JPEG. It is bounded ([`MAX_LOGO_BYTES`], [`MAX_LOGO_PIXELS`]) and either read whole or refused with the
//! reason; a JPEG is embedded as it is, a PNG is decoded (its transparency becomes the image's soft mask).

/// The largest logo file read.
pub const MAX_LOGO_BYTES: usize = 4 * 1024 * 1024;
/// The most pixels of a logo.
pub const MAX_LOGO_PIXELS: u64 = 16_000_000;
/// The most lines of the user's own footer text.
pub const MAX_FOOTER_LINES: usize = 6;

/// What the sender adds to the invoice.
#[derive(Clone, Copy, Debug, Default)]
pub struct Branding<'a> {
    /// The bytes of a PNG or JPEG file, shown where the template has `<logo/>`.
    pub logo: Option<&'a [u8]>,
    /// The colour of titles, headings and their rules, instead of the template's.
    pub accent: Option<Rgb>,
    /// Lines of the sender's own at the top of every page's footer (the register court, the managing directors …).
    pub footer: &'a str,
    /// Whether to show the SEPA payment QR code (GiroCode) where the template has `<payment-code/>`.
    pub payment_code: bool,
}

/// A colour of the sRGB space.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rgb(pub u8, pub u8, pub u8);

impl Rgb {
    /// `#rrggbb` or `#rgb`.
    pub fn parse(value: &str) -> Option<Rgb> {
        let hex = value.trim().strip_prefix('#')?;
        if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let pair = |at: usize| hex.get(at..at.checked_add(2)?).and_then(|h| u8::from_str_radix(h, 16).ok());
        match hex.len() {
            6 => Some(Rgb(pair(0)?, pair(2)?, pair(4)?)),
            3 => {
                let one = |at: usize| hex.get(at..at.checked_add(1)?).and_then(|h| u8::from_str_radix(h, 16).ok()).map(|v| v * 17);
                Some(Rgb(one(0)?, one(1)?, one(2)?))
            }
            _ => None,
        }
    }

    /// How light the colour looks, 0 (black) to 1 (white).
    pub fn lightness(self) -> f64 {
        (0.2126 * f64::from(self.0) + 0.7152 * f64::from(self.1) + 0.0722 * f64::from(self.2)) / 255.0
    }
}

/// The samples of a logo as the PDF holds them.
#[derive(Clone, Debug, PartialEq)]
pub enum Samples {
    /// A JPEG file, embedded unchanged.
    Jpeg(Vec<u8>),
    /// Eight bits a component, row by row.
    Raw(Vec<u8>),
}

/// A logo ready to be placed.
#[derive(Clone, Debug, PartialEq)]
pub struct Logo {
    pub width: u32,
    pub height: u32,
    /// One component (gray) rather than three (RGB).
    pub gray: bool,
    pub samples: Samples,
    /// The opacity of every pixel, when the picture has any that is not opaque.
    pub alpha: Option<Vec<u8>>,
}

impl Logo {
    /// The logo in gray, for an output intent that is not RGB. A JPEG is not decoded, so an RGB JPEG cannot be.
    pub fn to_gray(&self) -> Option<Logo> {
        if self.gray {
            return Some(self.clone());
        }
        let Samples::Raw(rgb) = &self.samples else { return None };
        let gray = rgb.as_chunks::<3>().0.iter().map(|[r, g, b]| (Rgb(*r, *g, *b).lightness() * 255.0).round().clamp(0.0, 255.0) as u8).collect();
        Some(Logo { gray: true, samples: Samples::Raw(gray), ..self.clone() })
    }
}

/// Read a logo from the bytes of a PNG or a JPEG.
pub fn logo(bytes: &[u8]) -> Result<Logo, String> {
    if bytes.len() > MAX_LOGO_BYTES {
        return Err(format!("the logo is larger than {} MiB", MAX_LOGO_BYTES / (1024 * 1024)));
    }
    if bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        png_logo(bytes)
    } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        jpeg_logo(bytes)
    } else {
        Err("the logo is no PNG or JPEG file".into())
    }
}

fn check_size(width: u32, height: u32) -> Result<(), String> {
    if width == 0 || height == 0 {
        return Err("the logo has no size".into());
    }
    if u64::from(width).saturating_mul(u64::from(height)) > MAX_LOGO_PIXELS {
        return Err(format!("the logo has more than {} million pixels", MAX_LOGO_PIXELS / 1_000_000));
    }
    Ok(())
}

/// The size and components of a JPEG from its frame header (ISO/IEC 10918-1 §B.2.2). Only baseline, extended and progressive
/// frames of eight bits with one or three components: what a PDF's `DCTDecode` reads.
fn jpeg_logo(bytes: &[u8]) -> Result<Logo, String> {
    let broken = || "the JPEG logo is damaged".to_owned();
    let byte = |at: usize| bytes.get(at).copied().ok_or_else(broken);
    let word = |at: usize| Ok::<u16, String>(u16::from_be_bytes([byte(at)?, byte(at.saturating_add(1))?]));
    let mut at = 2usize;
    let frame = loop {
        if byte(at)? != 0xFF {
            return Err(broken());
        }
        let marker = byte(at.saturating_add(1))?;
        match marker {
            // A fill byte before a marker.
            0xFF => at = at.saturating_add(1),
            // Markers without a segment.
            0x01 | 0xD0..=0xD8 => at = at.saturating_add(2),
            0xC0..=0xC2 => break at.saturating_add(4),
            0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF => return Err("this kind of JPEG cannot be shown in a PDF; save it as PNG".into()),
            0xD9 | 0xDA => return Err(broken()),
            _ => {
                let length = usize::from(word(at.saturating_add(2))?);
                if length < 2 {
                    return Err(broken());
                }
                at = at.saturating_add(2).saturating_add(length);
            }
        }
    };
    if byte(frame)? != 8 {
        return Err("the JPEG logo does not have eight bits a colour; save it as PNG".into());
    }
    let height = u32::from(word(frame.saturating_add(1))?);
    let width = u32::from(word(frame.saturating_add(3))?);
    let gray = match byte(frame.saturating_add(5))? {
        1 => true,
        3 => false,
        _ => return Err("the JPEG logo is in CMYK; save it in RGB".into()),
    };
    check_size(width, height)?;
    if !bytes.ends_with(&[0xFF, 0xD9]) && !bytes.windows(2).rev().take(1024).any(|w| w == [0xFF, 0xD9]) {
        return Err(broken());
    }
    Ok(Logo { width, height, gray, samples: Samples::Jpeg(bytes.to_vec()), alpha: None })
}

fn png_logo(bytes: &[u8]) -> Result<Logo, String> {
    let broken = |e: png::DecodingError| format!("the PNG logo cannot be read: {e}");
    let mut decoder = png::Decoder::new_with_limits(std::io::Cursor::new(bytes), png::Limits { bytes: 128 * 1024 * 1024 });
    // Palettes and low bit depths become eight bits a sample, and a transparent colour an alpha channel.
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let header = decoder.read_header_info().map_err(broken)?;
    check_size(header.width, header.height)?;
    let mut reader = decoder.read_info().map_err(broken)?;
    let size = reader.output_buffer_size().ok_or_else(|| "the PNG logo is too large".to_owned())?;
    let mut buffer = vec![0u8; size];
    let info = reader.next_frame(&mut buffer).map_err(broken)?;
    buffer.truncate(info.buffer_size());
    let (colors, has_alpha) = match info.color_type {
        png::ColorType::Grayscale => (1usize, false),
        png::ColorType::GrayscaleAlpha => (1, true),
        png::ColorType::Rgb => (3, false),
        png::ColorType::Rgba => (3, true),
        png::ColorType::Indexed => return Err("the PNG logo's palette cannot be read".into()),
    };
    let (mut samples, mut alpha) = (buffer, None);
    if has_alpha {
        let pixel = colors.saturating_add(1);
        let mut plain = Vec::with_capacity(samples.len() / pixel * colors);
        let mut mask = Vec::with_capacity(samples.len() / pixel);
        for p in samples.chunks_exact(pixel) {
            plain.extend_from_slice(p.get(..colors).unwrap_or_default());
            mask.push(p.get(colors).copied().unwrap_or(255));
        }
        samples = plain;
        alpha = mask.iter().any(|a| *a != 255).then_some(mask);
    }
    Ok(Logo { width: info.width, height: info.height, gray: colors == 1, samples: Samples::Raw(samples), alpha })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(width: u32, height: u32, color: png::ColorType, data: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut encoder = png::Encoder::new(&mut out, width, height);
        encoder.set_color(color);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().expect("header");
        writer.write_image_data(data).expect("data");
        writer.finish().expect("done");
        out
    }

    #[test]
    fn a_png_with_transparency_has_a_mask_and_an_opaque_one_has_none() {
        let see_through = logo(&png(2, 1, png::ColorType::Rgba, &[255, 0, 0, 255, 0, 0, 255, 0])).expect("reads");
        assert_eq!((see_through.width, see_through.height, see_through.gray), (2, 1, false));
        assert_eq!(see_through.samples, Samples::Raw(vec![255, 0, 0, 0, 0, 255]));
        assert_eq!(see_through.alpha, Some(vec![255, 0]));
        let opaque = logo(&png(1, 1, png::ColorType::Rgba, &[1, 2, 3, 255])).expect("reads");
        assert_eq!(opaque.alpha, None);
        let gray = see_through.to_gray().expect("raw samples");
        assert!(gray.gray && matches!(&gray.samples, Samples::Raw(s) if s.len() == 2));
    }

    #[test]
    fn a_jpeg_is_taken_as_it_is_and_others_are_refused() {
        // SOI, an APP0, a baseline frame header of 40x20 RGB, EOI.
        let mut jpeg = vec![0xFF, 0xD8, 0xFF, 0xE0, 0, 4, 0, 0, 0xFF, 0xC0, 0, 17, 8, 0, 20, 0, 40, 3];
        jpeg.extend_from_slice(&[1, 0x22, 0, 2, 0x11, 1, 3, 0x11, 1, 0xFF, 0xD9]);
        let read = logo(&jpeg).expect("reads");
        assert_eq!((read.width, read.height, read.gray), (40, 20, false));
        assert_eq!(read.samples, Samples::Jpeg(jpeg.clone()));
        assert!(read.to_gray().is_none());
        // Every truncation is an error, never a panic.
        for n in 0..jpeg.len() {
            assert!(logo(jpeg.get(..n).unwrap_or_default()).is_err(), "{n}");
        }
        let mut cmyk = jpeg.clone();
        cmyk[17] = 4;
        assert!(logo(&cmyk).expect_err("CMYK").contains("CMYK"));
        for bad in [&b"GIF89a"[..], b"", b"<svg/>", &[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0, 0]] {
            assert!(logo(bad).is_err());
        }
    }

    #[test]
    fn a_huge_picture_is_refused_before_it_is_decoded() {
        let mut huge = png(1, 1, png::ColorType::Grayscale, &[0]);
        // The width and height in the IHDR chunk (bytes 16..24); the checksum is then wrong, which is also an error.
        huge[16..24].copy_from_slice(&[0, 0, 0x27, 0x10, 0, 0, 0x27, 0x10]);
        assert!(logo(&huge).is_err());
        assert!(logo(&vec![0xFF; MAX_LOGO_BYTES + 1]).expect_err("large").contains("MiB"));
    }

    #[test]
    fn colors() {
        assert_eq!(Rgb::parse("#1a5FB4"), Some(Rgb(0x1a, 0x5f, 0xb4)));
        assert_eq!(Rgb::parse(" #f0a "), Some(Rgb(0xff, 0x00, 0xaa)));
        for bad in ["", "#", "#12345", "123456", "#gggggg", "#+1+2+3", "#é12345", "blue"] {
            assert_eq!(Rgb::parse(bad), None, "{bad}");
        }
        assert!(Rgb(255, 255, 0).lightness() > 0.7 && Rgb(0x1a, 0x5f, 0xb4).lightness() < 0.5);
    }
}

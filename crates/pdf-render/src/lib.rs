#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

//! One page of a PDF as pixels, within limits: what the preview of an invoice PDF draws. And the text of the pages as they are
//! drawn ([`text`]), which the XML of a hybrid invoice is held against.
//!
//! - **Layer:** L4, no UI, no threads and no I/O, so it compiles for the web. A caller that must not wait renders on a thread of its
//!   own ([`STACK_BYTES`]) and sets the `cancel` flag when it gives up.
//! - **The renderer** is `hayro`, through craft-libs' `craft-pdf` (its `raster` feature), which reads the file and draws it.
//! - **The file is a stranger's.** Its size, its pages, the size of a page and the pixels drawn are capped before anything is
//!   allocated for them; a failure, and a panic inside the renderer, is an [`Error`]. The renderer's own limits (decoded streams and
//!   images, nesting) apply inside it.

pub mod text;

use std::io::Cursor;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use craft_pdf::interpret::InterpreterSettings;
use craft_pdf::raster::{self, RenderCache};
use craft_pdf::syntax::{Cancellation, DecodeLimits, LoadPdfError};
use craft_pdf::{CancellableOpenError, OpenError, OpenOptions};

/// The largest PDF that is read.
pub const MAX_FILE_BYTES: usize = 64 * 1024 * 1024;
/// The most pages a PDF may have to be drawn (an invoice has a few).
pub const MAX_PAGES: usize = 2_000;
/// The largest side of a page, in points (1/72 inch): the PDF specification's own limit of 14,400 units.
pub const MAX_PAGE_POINTS: f32 = 14_400.0;
/// The widest and the tallest picture, in pixels.
pub const MAX_SIDE: u32 = 4096;
/// The most pixels of one picture (four bytes each).
pub const MAX_PIXELS: u64 = 12_000_000;
/// The finest resolution asked for.
pub const MAX_DPI: f32 = 1200.0;
/// The stack a thread that renders needs (the interpreter recurses into forms and patterns, to its own depth limit).
pub const STACK_BYTES: usize = 8 * 1024 * 1024;

/// The most bytes one stream of the file may decode to, one image may decode to, and pixels one image may have.
const MAX_STREAM_BYTES: usize = 64 * 1024 * 1024;
const MAX_IMAGE_BYTES: u64 = 256 * 1024 * 1024;
const MAX_IMAGE_PIXELS: u64 = 64_000_000;
/// The most anti-aliasing values the rasterizer keeps of one page.
const MAX_COVERAGE: usize = 64_000_000;
/// How far from the start a file may begin its `%PDF-` header, and from the end its `%%EOF`.
const SLACK: usize = 1024;

/// How large the picture of a page is to be.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Scale {
    /// Pixels per inch of the page (72 points).
    Dpi(f32),
    /// The page this many pixels wide.
    Width(u32),
}

/// What to draw.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Request {
    /// The page, from 0.
    pub page: usize,
    pub scale: Scale,
    /// The widest and tallest picture wanted, in pixels (at most [`MAX_SIDE`]): a graphics card's texture limit, say.
    pub max_side: u32,
}

impl Request {
    /// Page `page` (from 0) at `scale`, up to [`MAX_SIDE`] pixels.
    pub fn new(page: usize, scale: Scale) -> Self {
        Self { page, scale, max_side: MAX_SIDE }
    }
}

/// What may be missing from a picture.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Note {
    /// An image could not be decoded.
    ImageMissing,
    /// A font could not be used.
    FontUnsupported,
    /// The page has more content than is drawn, or a part of it could not be read.
    ContentCut,
    /// The file has no end marker: it seems cut off, and is shown as far as it could be read.
    CutOff,
}

/// The picture of one page.
#[derive(Clone, PartialEq)]
pub struct Page {
    /// The page, from 0.
    pub index: usize,
    /// How many pages the file has.
    pub pages: usize,
    /// The size of the picture in pixels.
    pub width: u32,
    pub height: u32,
    /// `width * height * 4` bytes, row by row, red, green, blue and alpha; opaque (the page is drawn on white).
    pub rgba: Vec<u8>,
    /// The size of the page in points, as it is read (crop box, rotation and `UserUnit`).
    pub points: (f32, f32),
    /// The picture is smaller than asked for, to keep within the limits.
    pub limited: bool,
    pub notes: Vec<Note>,
}

impl Page {
    /// The pixels per inch of the picture.
    pub fn dpi(&self) -> f32 {
        let (width, _) = self.points;
        if width > 0.0 { self.width as f32 * 72.0 / width } else { 0.0 }
    }
}

impl std::fmt::Debug for Page {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Page")
            .field("index", &self.index)
            .field("pages", &self.pages)
            .field("size", &(self.width, self.height))
            .field("points", &self.points)
            .field("limited", &self.limited)
            .field("notes", &self.notes)
            .finish_non_exhaustive()
    }
}

/// Why a page was not drawn.
#[derive(Clone, Debug, PartialEq)]
pub enum Error {
    /// The file is larger than [`MAX_FILE_BYTES`].
    FileTooLarge {
        bytes: usize,
    },
    /// It does not start with a PDF header.
    NotAPdf,
    /// It is encrypted with a password.
    Encrypted,
    /// The renderer cannot read it.
    Unreadable,
    /// It has no page.
    NoPages,
    TooManyPages {
        pages: usize,
    },
    NoSuchPage {
        page: usize,
        pages: usize,
    },
    /// The page is empty or larger than [`MAX_PAGE_POINTS`].
    PageSize {
        width: f32,
        height: f32,
    },
    /// The scale is not a positive number.
    Scale,
    /// The caller cancelled it.
    Cancelled,
    /// There is not the memory for the picture.
    Memory,
    /// The renderer failed (a bug in it).
    Internal,
    /// Writing the picture as PNG failed.
    Png(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::FileTooLarge { bytes } => {
                write!(f, "the PDF is {bytes} bytes; at most {} MB are drawn", MAX_FILE_BYTES / (1024 * 1024))
            }
            Error::NotAPdf => f.write_str("this is not a PDF file"),
            Error::Encrypted => f.write_str("this PDF is encrypted with a password, and is not drawn"),
            Error::Unreadable => f.write_str("the PDF is damaged and cannot be read"),
            Error::NoPages => f.write_str("the PDF has no page that can be read"),
            Error::TooManyPages { pages } => write!(f, "the PDF has {pages} pages; at most {MAX_PAGES} are drawn"),
            Error::NoSuchPage { page, pages } => write!(f, "there is no page {}: the PDF has {pages}", page.saturating_add(1)),
            Error::PageSize { width, height } => {
                write!(f, "the page is {width:.0} by {height:.0} points; pages of 1 to {MAX_PAGE_POINTS:.0} points a side are drawn")
            }
            Error::Scale => f.write_str("the resolution is a number above zero"),
            Error::Cancelled => f.write_str("drawing was stopped"),
            Error::Memory => f.write_str("there is not enough memory to draw the page"),
            Error::Internal => f.write_str("the renderer failed on this PDF"),
            Error::Png(why) => write!(f, "the picture was not written: {why}"),
        }
    }
}

impl std::error::Error for Error {}

/// Run `work`, a panic inside it becoming [`Error::Internal`] (a third party's renderer reads a stranger's file).
fn guard<T>(work: impl FnOnce() -> Result<T, Error>) -> Result<T, Error> {
    catch_unwind(AssertUnwindSafe(work)).unwrap_or(Err(Error::Internal))
}

/// Draw one page of the PDF in `bytes`. Setting `cancel` (from another thread) stops it at the next step, and it returns
/// [`Error::Cancelled`].
pub fn render(bytes: Arc<Vec<u8>>, request: &Request, cancel: Arc<AtomicBool>) -> Result<Page, Error> {
    guard(|| draw(bytes, request, cancel))
}

fn cancelled(flag: &AtomicBool) -> Result<(), Error> {
    if flag.load(Ordering::Relaxed) { Err(Error::Cancelled) } else { Ok(()) }
}

/// Whether `needle` is in `haystack`.
fn holds(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len().max(1)).any(|w| w == needle)
}

/// Read the structure of the file, within the limits.
fn open(bytes: Arc<Vec<u8>>, cancel: &Arc<AtomicBool>) -> Result<craft_pdf::syntax::Pdf, Error> {
    cancelled(cancel)?;
    let length = bytes.len();
    if length > MAX_FILE_BYTES {
        return Err(Error::FileTooLarge { bytes: length });
    }
    if !holds(bytes.get(..length.min(SLACK)).unwrap_or_default(), b"%PDF-") {
        return Err(Error::NotAPdf);
    }
    let limits = DecodeLimits::default()
        .with_max_decoded_stream(MAX_STREAM_BYTES)
        .with_max_decoded_image(MAX_IMAGE_BYTES)
        .with_max_image_pixels(MAX_IMAGE_PIXELS);
    let options = OpenOptions { max_input_bytes: MAX_FILE_BYTES, decode_limits: limits };
    let stop = cancel.clone();
    let opening = Cancellation::new(move || stop.load(Ordering::Relaxed));
    craft_pdf::open_with_options_and_cancel(bytes, None, &options, &opening).map_err(open_error)
}

fn draw(bytes: Arc<Vec<u8>>, request: &Request, cancel: Arc<AtomicBool>) -> Result<Page, Error> {
    let length = bytes.len();
    let cut_off = !holds(bytes.get(length.saturating_sub(SLACK)..).unwrap_or_default(), b"%%EOF");
    let pdf = open(bytes, &cancel)?;

    let all = pdf.pages();
    let pages = all.len();
    if pages == 0 {
        return Err(Error::NoPages);
    }
    if pages > MAX_PAGES {
        return Err(Error::TooManyPages { pages });
    }
    let page = all.get(request.page).ok_or(Error::NoSuchPage { page: request.page, pages })?;

    let (width_points, height_points) = page.render_dimensions();
    let size = Size::of(width_points, height_points, request)?;
    cancelled(&cancel)?;

    let settings = InterpreterSettings { cancelled: Some(cancel.clone()), ..InterpreterSettings::default() };
    let render_options = raster::Options {
        scale: [size.scale, size.scale],
        size: Some([size.width, size.height]),
        background: [255; 4],
        max_coverage: Some(MAX_COVERAGE),
        ..raster::Options::default()
    };
    let drawn = raster::render(page, &RenderCache::new(), &settings, &render_options).map_err(|e| match e {
        raster::Error::InvalidPage => Error::PageSize { width: width_points, height: height_points },
        raster::Error::Cancelled => Error::Cancelled,
        raster::Error::Allocation | raster::Error::OutputLimit => Error::Memory,
        raster::Error::InvalidOptions => Error::Scale,
        raster::Error::BufferLength | raster::Error::BackendPanic => Error::Internal,
    })?;
    cancelled(&cancel)?;

    let diagnostics = drawn.diagnostics;
    let mut notes = Vec::new();
    for (there, note) in [
        (diagnostics.image_decode_failed, Note::ImageMissing),
        (diagnostics.unsupported_font, Note::FontUnsupported),
        (diagnostics.content_truncated, Note::ContentCut),
        (cut_off, Note::CutOff),
    ] {
        if there {
            notes.push(note);
        }
    }
    Ok(Page {
        index: request.page,
        pages,
        width: drawn.width,
        height: drawn.height,
        rgba: drawn.bytes().to_vec(),
        points: (width_points, height_points),
        limited: size.limited,
        notes,
    })
}

fn open_error(error: CancellableOpenError) -> Error {
    match error {
        CancellableOpenError::Cancelled => Error::Cancelled,
        CancellableOpenError::Open(OpenError::InputLimit { .. }) => Error::Unreadable,
        CancellableOpenError::Open(OpenError::Allocation) => Error::Memory,
        CancellableOpenError::Open(OpenError::BackendPanic) => Error::Internal,
        CancellableOpenError::Open(OpenError::Load(LoadPdfError::Decryption(_))) => Error::Encrypted,
        CancellableOpenError::Open(OpenError::Load(LoadPdfError::Invalid)) => Error::Unreadable,
    }
}

/// The pixels of a page and the factor from points to them.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Size {
    width: u32,
    height: u32,
    scale: f32,
    limited: bool,
}

impl Size {
    /// The size of the picture of a page of `width` by `height` points: what `request` asks for, made smaller where it passes
    /// [`MAX_SIDE`], the request's own side or [`MAX_PIXELS`].
    fn of(width: f32, height: f32, request: &Request) -> Result<Self, Error> {
        let fits = |side: f32| side.is_finite() && (1.0..=MAX_PAGE_POINTS).contains(&side);
        if !fits(width) || !fits(height) {
            return Err(Error::PageSize { width, height });
        }
        let wanted = match request.scale {
            Scale::Dpi(dpi) => {
                if !(dpi.is_finite() && dpi > 0.0) {
                    return Err(Error::Scale);
                }
                dpi.min(MAX_DPI) / 72.0
            }
            Scale::Width(0) => return Err(Error::Scale),
            Scale::Width(pixels) => pixels.min(MAX_SIDE) as f32 / width,
        };
        let side = request.max_side.clamp(1, MAX_SIDE);
        let largest = (side as f32 / width).min(side as f32 / height).min((MAX_PIXELS as f32 / (width * height)).sqrt());
        let limited = wanted > largest * (1.0 + 1e-4);
        let scale = wanted.min(largest);
        if !(scale.is_finite() && scale > 0.0) {
            return Err(Error::Scale);
        }
        // (A float cast saturates, and both are kept from 1 to `side`.)
        let pixels = |points: f32| ((points * scale).floor() as u32).clamp(1, side);
        let (width, height) = (pixels(width), pixels(height));
        if u64::from(width) * u64::from(height) > MAX_PIXELS {
            return Err(Error::Memory);
        }
        Ok(Self { width, height, scale, limited })
    }
}

/// The picture as a PNG.
pub fn png(page: &Page) -> Result<Vec<u8>, Error> {
    let failed = |e: ::png::EncodingError| Error::Png(e.to_string());
    let mut out = Vec::new();
    let mut encoder = ::png::Encoder::new(Cursor::new(&mut out), page.width, page.height);
    encoder.set_color(::png::ColorType::Rgba);
    encoder.set_depth(::png::BitDepth::Eight);
    // So a viewer shows the page at the size it has on paper.
    let per_metre = (page.dpi() / 0.0254).round().clamp(1.0, 1.0e6) as u32;
    encoder.set_pixel_dims(Some(::png::PixelDimensions { xppu: per_metre, yppu: per_metre, unit: ::png::Unit::Meter }));
    let mut writer = encoder.write_header().map_err(failed)?;
    writer.write_image_data(&page.rgba).map_err(failed)?;
    writer.finish().map_err(failed)?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_panic_in_the_renderer_is_an_error() {
        let result: Result<(), Error> = guard(|| {
            let none: Option<u8> = None;
            // A stand-in for a bug in the third party's code.
            assert!(none.is_some(), "boom");
            Ok(())
        });
        assert_eq!(result, Err(Error::Internal));
    }

    fn request(scale: Scale) -> Request {
        Request::new(0, scale)
    }

    #[test]
    fn a_picture_keeps_within_the_limits() {
        // A4 at 144 dpi is twice its points.
        let a4 = Size::of(595.0, 842.0, &request(Scale::Dpi(144.0))).expect("A4");
        assert_eq!((a4.width, a4.height, a4.limited), (1190, 1684, false));
        let fit = Size::of(595.0, 842.0, &request(Scale::Width(400))).expect("fits");
        assert_eq!(fit.width, 400);
        // Too fine a resolution is made to fit, and says so.
        let fine = Size::of(595.0, 842.0, &request(Scale::Dpi(1200.0))).expect("limited");
        assert!(fine.limited && fine.height <= MAX_SIDE && u64::from(fine.width) * u64::from(fine.height) <= MAX_PIXELS, "{fine:?}");
        // A very long page at the width asked for.
        let strip = Size::of(1.0, MAX_PAGE_POINTS, &request(Scale::Width(800))).expect("a strip");
        assert!(strip.limited && strip.height <= MAX_SIDE && strip.width >= 1, "{strip:?}");
        // The request's own side.
        let small = Size::of(595.0, 842.0, &Request { max_side: 100, ..request(Scale::Dpi(72.0)) }).expect("small");
        assert!(small.width <= 100 && small.height <= 100, "{small:?}");
    }

    #[test]
    fn a_page_or_a_resolution_that_cannot_be_is_refused() {
        for (w, h) in [(14_401.0, 10.0), (10.0, f32::INFINITY), (f32::NAN, 10.0), (0.0, 10.0), (-5.0, 10.0), (0.5, 10.0)] {
            assert!(matches!(Size::of(w, h, &request(Scale::Dpi(72.0))), Err(Error::PageSize { .. })), "{w} x {h}");
        }
        for scale in [Scale::Dpi(0.0), Scale::Dpi(-1.0), Scale::Dpi(f32::NAN), Scale::Dpi(f32::INFINITY), Scale::Width(0)] {
            assert_eq!(Size::of(100.0, 100.0, &request(scale)), Err(Error::Scale), "{scale:?}");
        }
    }
}

//! The text of the pages as they are drawn: every glyph the interpreter reports, with where it is, put together into lines. It is
//! what a person sees on the page, which is what the XML of a hybrid invoice is held against. Text that is in the file and not
//! painted (invisible rendering mode, full transparency, outside the page) is left out of the lines and counted.

use std::ops::Range;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use craft_pdf::interpret::font::Glyph;
use craft_pdf::interpret::hayro_cmap::BfString;
use craft_pdf::interpret::{
    BlendMode, ClipPath, Context, Device, GlyphDrawMode, Image, InterpreterCache, InterpreterSettings, InterpreterWarning, Paint, PathDrawMode,
    RectExt, SoftMask, TransformExt,
};
use kurbo::{Affine, BezPath, Point};

use crate::{Error, cancelled, guard, open};

/// The most pages whose text is read.
pub const MAX_TEXT_PAGES: usize = 100;
/// The most glyphs that are kept, over all pages.
pub const MAX_GLYPHS: usize = 400_000;
/// The width, in thousandths of the font size, taken for a glyph whose font gives none.
const DEFAULT_ADVANCE: f32 = 500.0;

/// One line of text, left to right.
#[derive(Clone, Debug, PartialEq)]
pub struct Line {
    pub text: String,
    /// The left and right edge of each character of `text`, in points from the left of the page.
    pub spans: Vec<(f32, f32)>,
    /// The top and the bottom of the line, in points from the top of the page.
    pub top: f32,
    pub bottom: f32,
}

impl Line {
    /// The box around the characters `chars` of the line: left, top, right, bottom.
    pub fn rect(&self, chars: Range<usize>) -> Option<[f32; 4]> {
        let spans = self.spans.get(chars)?;
        let left = spans.iter().map(|s| s.0).reduce(f32::min)?;
        let right = spans.iter().map(|s| s.1).reduce(f32::max)?;
        Some([left, self.top, right, self.bottom])
    }
}

/// The lines of one page, top to bottom.
#[derive(Clone, Debug, PartialEq)]
pub struct PageText {
    /// The width and the height of the page in points.
    pub points: (f32, f32),
    pub lines: Vec<Line>,
}

/// The text of a file's pages.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DocumentText {
    pub pages: Vec<PageText>,
    /// Glyphs that are in the file and not painted on a page.
    pub hidden: usize,
    /// Painted glyphs whose characters the file does not say.
    pub unreadable: usize,
    /// Not everything was read: the file has more pages or glyphs than are kept, or a part could not be read.
    pub truncated: bool,
}

/// A glyph where it is painted.
struct Mark {
    text: String,
    left: f32,
    right: f32,
    /// The baseline, from the top of the page.
    base: f32,
    size: f32,
}

#[derive(Default)]
struct Collector {
    marks: Vec<Mark>,
    room: usize,
    width: f32,
    height: f32,
    hidden: usize,
    unreadable: usize,
    full: bool,
}

impl<'a> Device<'a> for Collector {
    fn set_soft_mask(&mut self, _: Option<SoftMask<'a>>) {}
    fn set_blend_mode(&mut self, _: BlendMode) {}
    fn draw_path(&mut self, _: &BezPath, _: Affine, _: &Paint<'a>, _: &PathDrawMode) {}
    fn push_clip_path(&mut self, _: &ClipPath) {}
    fn push_transparency_group(&mut self, _: f32, _: Option<SoftMask<'a>>, _: BlendMode) {}
    fn draw_image(&mut self, _: Image<'a, '_>, _: Affine) {}
    fn pop_clip_path(&mut self) {}
    fn pop_transparency_group(&mut self) {}

    fn draw_glyph(&mut self, glyph: &Glyph<'a>, transform: Affine, glyph_transform: Affine, paint: &Paint<'a>, mode: &GlyphDrawMode) {
        let unseen = matches!(mode, GlyphDrawMode::Invisible | GlyphDrawMode::Clip)
            || matches!(paint, Paint::Color(color) if color.to_rgba().to_rgba8()[3] == 0);
        if unseen {
            self.hidden = self.hidden.saturating_add(1);
            return;
        }
        let text = match glyph.as_unicode() {
            Some(BfString::Char(c)) => c.to_string(),
            Some(BfString::String(s)) => s,
            None => {
                self.unreadable = self.unreadable.saturating_add(1);
                return;
            }
        };
        let all = transform * glyph_transform;
        let advance = match glyph {
            Glyph::Outline(g) => g.advance_width(),
            Glyph::Type3(g) => g.advance_width(),
        }
        .filter(|a| a.is_finite() && *a > 0.0)
        .unwrap_or(DEFAULT_ADVANCE);
        let origin = all * Point::ZERO;
        let end = all * Point::new(f64::from(advance), 0.0);
        let up = all * Point::new(0.0, 1000.0);
        // (Coordinates of a page fit a float; what does not is off the page.)
        let (x, y) = (origin.x as f32, origin.y as f32);
        let right = end.x as f32;
        let size = origin.distance(up) as f32;
        if !(x.is_finite() && y.is_finite() && right.is_finite() && size.is_finite()) {
            return;
        }
        if x < -size || x > self.width + size || y < -size || y > self.height + size {
            self.hidden = self.hidden.saturating_add(1);
            return;
        }
        if self.marks.len() >= self.room {
            self.full = true;
            return;
        }
        // Type 3 fonts have no common em: their height is judged from the width.
        let size = match glyph {
            Glyph::Outline(_) => size,
            Glyph::Type3(_) => (right - x).abs() * 2.0,
        };
        self.marks.push(Mark { text, left: x.min(right), right: x.max(right), base: y, size: size.clamp(1.0, 1000.0) });
    }
}

/// Put the glyphs of a page into lines: those on one baseline, left to right, with a space where there is a gap.
fn lines(mut marks: Vec<Mark>) -> Vec<Line> {
    marks.sort_by(|a, b| a.base.total_cmp(&b.base).then(a.left.total_cmp(&b.left)));
    let mut rows: Vec<Vec<Mark>> = Vec::new();
    let mut baseline = f32::NEG_INFINITY;
    for mark in marks {
        match rows.last_mut() {
            Some(row) if mark.base - baseline <= mark.size * 0.4 => row.push(mark),
            _ => {
                baseline = mark.base;
                rows.push(vec![mark]);
            }
        }
    }
    rows.into_iter().map(line).collect()
}

fn line(mut row: Vec<Mark>) -> Line {
    row.sort_by(|a, b| a.left.total_cmp(&b.left));
    let mut out = Line { text: String::new(), spans: Vec::new(), top: f32::INFINITY, bottom: f32::NEG_INFINITY };
    let mut last: Option<&Mark> = None;
    for mark in &row {
        if let Some(before) = last {
            // The same character painted twice in one place (to look bold) is one character.
            if before.text == mark.text && (mark.left - before.left).abs() < mark.size * 0.1 {
                continue;
            }
            let gap = mark.left - before.right;
            if gap > mark.size.min(before.size) * 0.18 && !out.text.ends_with(' ') && !mark.text.starts_with(' ') {
                out.text.push(' ');
                out.spans.push((before.right, mark.left));
            }
        }
        // A glyph that stands for several characters gives each a part of its width.
        let count = mark.text.chars().count().max(1);
        let step = (mark.right - mark.left) / count as f32;
        for (i, c) in mark.text.chars().enumerate() {
            out.text.push(if c.is_whitespace() || c.is_control() { ' ' } else { c });
            let left = mark.left + step * i as f32;
            out.spans.push((left, left + step));
        }
        out.top = out.top.min(mark.base - mark.size * 0.8);
        out.bottom = out.bottom.max(mark.base + mark.size * 0.25);
        last = Some(mark);
    }
    out
}

/// The text of the pages of the PDF in `bytes`. Setting `cancel` (from another thread) stops it at the next step.
pub fn text(bytes: Arc<Vec<u8>>, cancel: Arc<AtomicBool>) -> Result<DocumentText, Error> {
    guard(|| read(bytes, cancel))
}

fn read(bytes: Arc<Vec<u8>>, cancel: Arc<AtomicBool>) -> Result<DocumentText, Error> {
    let pdf = open(bytes, &cancel)?;
    let all = pdf.pages();
    if all.is_empty() {
        return Err(Error::NoPages);
    }
    let cut = Arc::new(AtomicBool::new(false));
    let flag = cut.clone();
    let settings = InterpreterSettings {
        cancelled: Some(cancel.clone()),
        warning_sink: Arc::new(move |warning| {
            if matches!(warning, InterpreterWarning::ContentTruncated) {
                flag.store(true, Ordering::Relaxed);
            }
        }),
        ..InterpreterSettings::default()
    };
    let cache = InterpreterCache::new();
    let mut out = DocumentText { truncated: all.len() > MAX_TEXT_PAGES, ..DocumentText::default() };
    let mut room = MAX_GLYPHS;
    for page in all.iter().take(MAX_TEXT_PAGES) {
        cancelled(&cancel)?;
        let (width, height) = page.render_dimensions();
        let crop = page.intersected_crop_box().to_kurbo();
        let start = page.initial_transform(true).to_kurbo();
        let mut context = Context::new(start, crop, &cache, pdf.xref(), settings.clone());
        let mut device = Collector { room, width, height, ..Collector::default() };
        craft_pdf::interpret_page(page, &mut context, &mut device).map_err(|_| Error::Internal)?;
        room = room.saturating_sub(device.marks.len());
        out.hidden = out.hidden.saturating_add(device.hidden);
        out.unreadable = out.unreadable.saturating_add(device.unreadable);
        out.truncated |= device.full;
        out.pages.push(PageText { points: (width, height), lines: lines(device.marks) });
    }
    cancelled(&cancel)?;
    out.truncated |= cut.load(Ordering::Relaxed);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mark(text: &str, left: f32, width: f32, base: f32) -> Mark {
        Mark { text: text.to_owned(), left, right: left + width, base, size: 10.0 }
    }

    #[test]
    fn glyphs_are_put_into_lines_left_to_right_with_spaces_at_the_gaps() {
        let marks = vec![
            mark("9", 200.0, 5.0, 50.0),
            mark("H", 10.0, 5.0, 20.0),
            mark("i", 15.0, 3.0, 21.0),
            // Painted twice to look bold.
            mark("i", 15.3, 3.0, 21.0),
            mark("ﬁ", 18.0, 6.0, 20.0),
            mark("A", 10.0, 5.0, 50.0),
        ];
        let made = lines(marks);
        let texts: Vec<&str> = made.iter().map(|l| l.text.as_str()).collect();
        assert_eq!(texts, ["Hiﬁ", "A 9"]);
        assert!(made.iter().all(|l| l.text.chars().count() == l.spans.len()));
        let [left, top, right, bottom] = made[1].rect(2..3).expect("the digit");
        assert!((left - 200.0).abs() < 0.01 && (right - 205.0).abs() < 0.01 && top < 50.0 && bottom > 50.0);
        assert_eq!(made[1].rect(5..6), None);
        assert_eq!(made[1].rect(1..1), None);
    }
}

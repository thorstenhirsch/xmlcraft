//! The editor's look: the colours of the text of XML, and the bridge from the lexer's classes to the widget's styler.

use egui::Color32;
use std::ops::Range;

use std::sync::Arc;
use xmlcraft_code_editor::{EditorColors, FoldRegion, Highlight, LineStyler, Mark, StyleSpan};
use xmlcraft_editor::Editor;
use xmlcraft_editor::find::Matcher;
use xmlcraft_engine::folding::FoldRange;
use xmlcraft_json_syntax::{JsonClass, Mode as JsonMode, highlight_line as json_line};
use xmlcraft_syntax::{FarJump, HighlightClass, Highlighter, Severity};
use xmlcraft_text::{Buffer, Shift, Side};
use xmlcraft_yaml_syntax::{Mode as YamlMode, highlight_line as yaml_line};

use crate::theme::{ThemeKind, Tokens};

/// The colours of the parts of an XML document. Contrast against the editor background is at least 4.5:1 for everything meant to be read.
#[derive(Clone, Copy, Debug)]
pub struct SyntaxTokens {
    pub punctuation: Color32,
    pub element: Color32,
    pub attribute: Color32,
    pub value: Color32,
    pub reference: Color32,
    pub comment: Color32,
    pub cdata_markup: Color32,
    pub cdata_text: Color32,
    pub processing_instruction: Color32,
    pub declaration: Color32,
    pub literal: Color32,
    pub error: Color32,
    pub warning: Color32,
    pub info: Color32,
    /// The background of a search match.
    pub search_match: Color32,
    /// The background of the selection Find is kept in.
    pub search_scope: Color32,
    /// The background of the names of the two tags of an element, when the caret is in or next to one of them.
    pub tag_match: Color32,
    /// The background of the places an XSLT back-mapping marks: what was written, and what wrote it.
    pub origin: Color32,
}

impl SyntaxTokens {
    pub fn for_kind(kind: ThemeKind) -> Self {
        let rgb = |r, g, b| Color32::from_rgb(r, g, b);
        match kind {
            ThemeKind::Light => Self {
                punctuation: rgb(0x6B, 0x6B, 0x73),
                element: rgb(0x17, 0x55, 0xC4),
                attribute: rgb(0x0B, 0x6E, 0x69),
                value: rgb(0x9A, 0x4A, 0x0A),
                reference: rgb(0xB0, 0x1E, 0x55),
                comment: rgb(0x5E, 0x6B, 0x78),
                cdata_markup: rgb(0x6B, 0x6B, 0x73),
                cdata_text: rgb(0x6A, 0x3F, 0x93),
                processing_instruction: rgb(0x7A, 0x3E, 0xA8),
                declaration: rgb(0x7A, 0x3E, 0xA8),
                literal: rgb(0x9A, 0x4A, 0x0A),
                error: rgb(0xC6, 0x28, 0x28),
                warning: rgb(0x9A, 0x62, 0x00),
                info: rgb(0x1B, 0x63, 0xE0),
                search_match: Color32::from_rgba_unmultiplied(0xFF, 0xC8, 0x00, 0x50),
                search_scope: Color32::from_rgba_unmultiplied(0x1B, 0x63, 0xE0, 0x18),
                tag_match: Color32::from_rgba_unmultiplied(0x1B, 0x63, 0xE0, 0x18),
                origin: Color32::from_rgba_unmultiplied(0x0E, 0x9F, 0x86, 0x34),
            },
            ThemeKind::Dark => Self {
                punctuation: rgb(0x9A, 0x9A, 0xA3),
                element: rgb(0x7A, 0xB0, 0xFF),
                attribute: rgb(0x5F, 0xD0, 0xC4),
                value: rgb(0xE5, 0xA9, 0x6E),
                reference: rgb(0xF0, 0x80, 0xA8),
                comment: rgb(0x8A, 0x98, 0xA6),
                cdata_markup: rgb(0x9A, 0x9A, 0xA3),
                cdata_text: rgb(0xC3, 0xA0, 0xE8),
                processing_instruction: rgb(0xC3, 0xA0, 0xE8),
                declaration: rgb(0xC3, 0xA0, 0xE8),
                literal: rgb(0xE5, 0xA9, 0x6E),
                error: rgb(0xFF, 0x7B, 0x7B),
                warning: rgb(0xE5, 0xB0, 0x4A),
                info: rgb(0x7A, 0xB0, 0xFF),
                search_match: rgb(0x38, 0x2E, 0x08), // dark enough that the lightest text keeps 4.5:1 (a translucent amber would not)
                search_scope: rgb(0x26, 0x2E, 0x48),
                tag_match: rgb(0x1C, 0x2C, 0x48),
                origin: rgb(0x11, 0x49, 0x40),
            },
        }
    }

    /// The colour of a problem of this severity.
    pub fn severity(&self, severity: Severity) -> Color32 {
        match severity {
            Severity::Error => self.error,
            Severity::Warning => self.warning,
            Severity::Info => self.info,
        }
    }

    /// The colour for a part of a line of JSON.
    pub fn json_color(&self, class: JsonClass) -> Color32 {
        match class {
            JsonClass::Punctuation => self.punctuation,
            JsonClass::Key => self.element,
            JsonClass::String => self.value,
            JsonClass::Number => self.literal,
            JsonClass::Keyword => self.declaration,
            JsonClass::Comment => self.comment,
            JsonClass::Error => self.error,
        }
    }

    /// The colour for a class of XML, or `None` for plain text.
    pub fn color(&self, class: HighlightClass) -> Option<Color32> {
        Some(match class {
            HighlightClass::Plain => return None,
            HighlightClass::Punctuation => self.punctuation,
            HighlightClass::ElementName => self.element,
            HighlightClass::AttributeName | HighlightClass::DeclarationName => self.attribute,
            HighlightClass::AttributeValue | HighlightClass::DeclarationValue => self.value,
            HighlightClass::Reference => self.reference,
            HighlightClass::Comment => self.comment,
            HighlightClass::CdataMarkup => self.cdata_markup,
            HighlightClass::CdataText => self.cdata_text,
            HighlightClass::ProcessingInstruction => self.processing_instruction,
            HighlightClass::Declaration => self.declaration,
            HighlightClass::Literal => self.literal,
            HighlightClass::Error => self.error,
        })
    }
}

/// The editor's colours from the theme.
pub fn editor_colors(tokens: &Tokens) -> EditorColors {
    let base = match tokens.kind {
        ThemeKind::Light => EditorColors::light(),
        ThemeKind::Dark => EditorColors::dark(),
    };
    EditorColors {
        background: tokens.card,
        text: tokens.text,
        caret: tokens.accent,
        gutter_background: tokens.panel,
        gutter_border: tokens.divider,
        bookmark: tokens.accent,
        ..base
    }
}

/// The longest line searched for highlights when matches are looked for line by line.
const MAX_LINE_SEARCH: usize = 64 * 1024;
/// The most matches highlighted on one line when matches are looked for line by line.
const MAX_LINE_MATCHES: usize = 1000;

/// What the find bar has the editor highlight.
#[derive(Clone)]
pub enum Matches {
    /// Every match of the whole text, as byte ranges in order: the ones the bar counts and goes to.
    Ranges(Arc<Vec<Range<usize>>>),
    /// A text too large to find every match in at once: what is on each line (up to [`MAX_LINE_SEARCH`] bytes long) is looked for when
    /// the line is drawn, so a match across lines is not shown and a long line has none.
    Lines(Arc<Matcher>),
}

/// The part of `range` that is on the line `line` (a range across lines is highlighted on each of them), as bytes of the line.
fn on_line(range: &Range<usize>, line: &Range<usize>) -> Option<Range<usize>> {
    let (start, end) = (range.start.max(line.start), range.end.min(line.end));
    (start < end).then(|| start - line.start..end - line.start)
}

/// Colours XML for the editor widget: the lexer's classes, mapped through [`SyntaxTokens`].
pub struct XmlStyler {
    highlighter: Highlighter,
    tokens: SyntaxTokens,
    /// The problems to underline: byte ranges of the whole text, sorted by start.
    problems: Vec<(Range<usize>, Severity)>,
    /// For each problem, how far any problem up to it reaches (the largest end so far, at least one past its start): it never goes
    /// down, so the problems that can touch a line are found by searching, not by looking at every earlier one.
    reach: Vec<usize>,
    /// What the find bar looks for, highlighted where it is in view.
    matches: Option<Matches>,
    /// The selection Find is kept in (bytes of the whole text), tinted under the matches.
    search_scope: Option<Range<usize>>,
    /// The names of the two tags of the element the caret is at (byte ranges of the whole text), highlighted.
    tag_match: Option<[Range<usize>; 2]>,
    /// The places an XSLT back-mapping marks (byte ranges of the whole text, in order, not overlapping).
    origins: Vec<Range<usize>>,
    /// What the last analysis says can be folded, in the order of the text, with a place on the first and on the last line of each
    /// (`Analysis::fold_anchors`).
    folds: Vec<FoldRange>,
    fold_anchors: Vec<(usize, usize)>,
    /// The version of the text that was analysed, the version the text has now been followed to, and how its places moved in between.
    /// Problems and folds are kept in the places of the analysed text and moved when they are asked for, so typing costs nothing for
    /// each of them.
    analysed: Option<u64>,
    followed: u64,
    shift: Shift,
    /// The text is JSON: coloured by its own line rules, with the mode each line starts in (known for the lines before `json_modes.len()`).
    json: bool,
    json_modes: Vec<JsonMode>,
    /// The same for YAML.
    yaml: bool,
    yaml_modes: Vec<YamlMode>,
    /// The same for XQuery.
    xquery: bool,
    xquery_modes: Vec<xmlcraft_xquery::highlight::LineMode>,
    /// The text is a DTD file, coloured by XML's rules from among declarations.
    dtd: bool,
    /// The text is in the compact syntax of RELAX NG; what each line is in when it starts, as far as it has been read.
    rnc: bool,
    rnc_modes: Vec<xmlcraft_engine::relaxng::highlight::LineMode>,
}

/// Whose rules colour a text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Colouring {
    Xml,
    /// A DTD file: XML's colours, from the top level of an external subset.
    Dtd,
    Json,
    Yaml,
    XQuery,
    /// A RELAX NG schema in the compact syntax.
    RelaxNgCompact,
}

/// A line this many lines past the lines whose mode is known is coloured as if no comment were open, instead of reading all that is
/// between (a block comment that long is rare, and an estimate is better than a pause).
const MAX_JSON_MODE_WALK: usize = 100_000;

impl XmlStyler {
    pub fn new(kind: ThemeKind) -> Self {
        Self {
            highlighter: Highlighter::new(),
            tokens: SyntaxTokens::for_kind(kind),
            problems: Vec::new(),
            reach: Vec::new(),
            matches: None,
            search_scope: None,
            tag_match: None,
            origins: Vec::new(),
            folds: Vec::new(),
            fold_anchors: Vec::new(),
            analysed: None,
            followed: 0,
            shift: Shift::default(),
            json: false,
            json_modes: Vec::new(),
            yaml: false,
            yaml_modes: Vec::new(),
            xquery: false,
            xquery_modes: Vec::new(),
            dtd: false,
            rnc: false,
            rnc_modes: Vec::new(),
        }
    }

    /// Colour the text as JSON (or as XML again). Returns whether that changed: the caller then bumps the view's `highlight_version`.
    pub fn set_json(&mut self, json: bool) -> bool {
        self.set_syntax(if json { Colouring::Json } else { Colouring::Xml })
    }

    /// Colour the text by the rules of one language. Returns whether that changed.
    pub fn set_syntax(&mut self, colouring: Colouring) -> bool {
        let (json, yaml, xquery) = (colouring == Colouring::Json, colouring == Colouring::Yaml, colouring == Colouring::XQuery);
        let (dtd, rnc) = (colouring == Colouring::Dtd, colouring == Colouring::RelaxNgCompact);
        if self.json == json && self.yaml == yaml && self.xquery == xquery && self.dtd == dtd && self.rnc == rnc {
            return false;
        }
        (self.dtd, self.rnc) = (dtd, rnc);
        self.highlighter.set_dtd_file(dtd);
        (self.json, self.yaml, self.xquery) = (json, yaml, xquery);
        self.json_modes.clear();
        self.yaml_modes.clear();
        self.xquery_modes.clear();
        self.rnc_modes.clear();
        self.highlighter.reset();
        true
    }

    /// Switch to another theme's colours. The caller bumps the view's `highlight_version` so cached lines are laid out again.
    pub fn set_theme(&mut self, kind: ThemeKind) {
        self.tokens = SyntaxTokens::for_kind(kind);
    }

    /// Start over (another document was loaded).
    pub fn reset(&mut self) {
        self.highlighter.reset();
        self.json_modes.clear();
        self.yaml_modes.clear();
        self.xquery_modes.clear();
        self.rnc_modes.clear();
        self.problems.clear();
        self.reach.clear();
        self.folds.clear();
        self.fold_anchors.clear();
        self.analysed = None;
        self.shift = Shift::default();
    }

    /// Highlight these matches; `None` for no highlights.
    pub fn set_matches(&mut self, matches: Option<Matches>) {
        self.matches = matches;
    }

    /// Tint the part of the text Find is kept in; `None` when it looks through all of it.
    pub fn set_search_scope(&mut self, scope: Option<Range<usize>>) {
        self.search_scope = scope;
    }

    /// Highlight these two tag names (ranges of the whole text); `None` for none.
    pub fn set_tag_match(&mut self, names: Option<[Range<usize>; 2]>) {
        self.tag_match = names;
    }

    /// Mark these places (in order, not overlapping): what an XSLT back-mapping shows.
    pub fn set_origins(&mut self, places: Vec<Range<usize>>) {
        self.origins = places;
    }

    /// The places marked by [`Self::set_origins`].
    pub fn origins(&self) -> &[Range<usize>] {
        &self.origins
    }

    /// What can be folded (replacing the last): the ranges of an analysis and their places.
    pub fn set_folds(&mut self, folds: Vec<FoldRange>, anchors: Vec<(usize, usize)>) {
        self.folds = folds;
        self.fold_anchors = anchors;
    }

    /// The problems and folds that are set next are those of version `version` of the text.
    pub fn set_analysed(&mut self, version: u64) {
        (self.analysed, self.followed) = (Some(version), version);
        self.shift = Shift::default();
    }

    /// How the places of the analysed text have moved to where they are in `editor`'s text now.
    pub fn shift_for(&self, editor: &Editor) -> Shift {
        let Some(analysed) = self.analysed else { return Shift::default() };
        if self.followed == editor.version() {
            return self.shift.clone();
        }
        editor.shift_since(analysed).unwrap_or_else(Shift::lost)
    }

    /// The underlines as they are on `editor`'s text: the problems moved to where their text is now, without those whose text is gone.
    pub fn underlines(&self, editor: &Editor) -> Vec<(Range<usize>, Severity)> {
        let shift = self.shift_for(editor);
        self.problems.iter().filter_map(|(range, severity)| Some((shift.map_span(range)?, *severity))).collect()
    }

    /// The tag names highlighted now.
    pub fn tag_match(&self) -> Option<&[Range<usize>; 2]> {
        self.tag_match.as_ref()
    }

    /// The problems to underline (replacing the last ones). Ranges are in bytes of the whole text; they may be empty (a problem at a
    /// point).
    pub fn problems(&self) -> &[(Range<usize>, Severity)] {
        &self.problems
    }

    pub fn set_problems(&mut self, mut problems: Vec<(Range<usize>, Severity)>) {
        problems.sort_by_key(|(range, _)| (range.start, range.end));
        let mut farthest = 0;
        self.reach = problems
            .iter()
            .map(|(range, _)| {
                farthest = farthest.max(range.end.max(range.start.saturating_add(1)));
                farthest
            })
            .collect();
        self.problems = problems;
    }
}

impl XmlStyler {
    /// The mode line `line` starts in, worked out from the lines before it that are not known yet.
    fn json_mode_at(&mut self, buffer: &Buffer, line: usize) -> JsonMode {
        if self.json_modes.is_empty() {
            self.json_modes.push(JsonMode::Normal);
        }
        if line.saturating_sub(self.json_modes.len()) > MAX_JSON_MODE_WALK {
            return JsonMode::Normal;
        }
        while self.json_modes.len() <= line {
            let at = self.json_modes.len() - 1;
            let mode = self.json_modes.get(at).copied().unwrap_or_default();
            let next = match buffer.line_range_with_break(at).and_then(|r| buffer.slice(r).ok()) {
                Some(text) => json_line(&text, mode).1,
                None => JsonMode::Normal,
            };
            self.json_modes.push(next);
        }
        self.json_modes.get(line).copied().unwrap_or_default()
    }

    /// The mode line `line` starts in, for YAML.
    fn yaml_mode_at(&mut self, buffer: &Buffer, line: usize) -> YamlMode {
        if self.yaml_modes.is_empty() {
            self.yaml_modes.push(YamlMode::Normal);
        }
        if line.saturating_sub(self.yaml_modes.len()) > MAX_JSON_MODE_WALK {
            return YamlMode::Normal;
        }
        while self.yaml_modes.len() <= line {
            let at = self.yaml_modes.len() - 1;
            let mode = self.yaml_modes.get(at).copied().unwrap_or_default();
            let next = match buffer.line_range_with_break(at).and_then(|r| buffer.slice(r).ok()) {
                Some(text) => yaml_line(&text, mode).1,
                None => YamlMode::Normal,
            };
            self.yaml_modes.push(next);
        }
        self.yaml_modes.get(line).copied().unwrap_or_default()
    }

    fn style_yaml_line(&mut self, buffer: &Buffer, line: usize) -> Vec<StyleSpan> {
        let mode = self.yaml_mode_at(buffer, line);
        let Some(text) = buffer.line_range(line).and_then(|r| buffer.slice(r).ok()) else { return Vec::new() };
        let (spans, _) = yaml_line(&text, mode);
        spans.into_iter().map(|(range, class)| StyleSpan { range, color: self.tokens.json_color(class) }).collect()
    }

    /// The mode line `line` starts in, for XQuery.
    fn xquery_mode_at(&mut self, buffer: &Buffer, line: usize) -> xmlcraft_xquery::highlight::LineMode {
        use xmlcraft_xquery::highlight::{LineMode, highlight_line};
        if self.xquery_modes.is_empty() {
            self.xquery_modes.push(LineMode::Normal);
        }
        if line.saturating_sub(self.xquery_modes.len()) > MAX_JSON_MODE_WALK {
            return LineMode::Normal;
        }
        while self.xquery_modes.len() <= line {
            let at = self.xquery_modes.len() - 1;
            let mode = self.xquery_modes.get(at).copied().unwrap_or_default();
            let next = match buffer.line_range(at).and_then(|r| buffer.slice(r).ok()) {
                Some(text) => highlight_line(&text, mode).1,
                None => LineMode::Normal,
            };
            self.xquery_modes.push(next);
        }
        self.xquery_modes.get(line).copied().unwrap_or_default()
    }

    fn style_xquery_line(&mut self, buffer: &Buffer, line: usize) -> Vec<StyleSpan> {
        let mode = self.xquery_mode_at(buffer, line);
        let Some(text) = buffer.line_range(line).and_then(|r| buffer.slice(r).ok()) else { return Vec::new() };
        let (spans, _) = xmlcraft_xquery::highlight::highlight_line(&text, mode);
        spans.into_iter().filter_map(|(range, class)| self.tokens.color(class).map(|color| StyleSpan { range, color })).collect()
    }

    fn style_rnc_line(&mut self, buffer: &Buffer, line: usize) -> Vec<StyleSpan> {
        use xmlcraft_engine::relaxng::highlight::{LineMode, highlight_line};
        let read = |at: usize| buffer.line_range(at).and_then(|r| buffer.slice(r).ok());
        if self.rnc_modes.is_empty() {
            self.rnc_modes.push(LineMode::Normal);
        }
        // (A line far past what is known is coloured as if no string were open, as for XQuery.)
        let far = line.saturating_sub(self.rnc_modes.len()) > MAX_JSON_MODE_WALK;
        while !far && self.rnc_modes.len() <= line {
            let at = self.rnc_modes.len() - 1;
            let mode = self.rnc_modes.get(at).copied().unwrap_or_default();
            let next = read(at).map_or(LineMode::Normal, |text| highlight_line(&text, mode).1);
            self.rnc_modes.push(next);
        }
        let mode = if far { LineMode::Normal } else { self.rnc_modes.get(line).copied().unwrap_or_default() };
        let Some(text) = read(line) else { return Vec::new() };
        let (spans, _) = highlight_line(&text, mode);
        spans.into_iter().filter_map(|(range, class)| self.tokens.color(class).map(|color| StyleSpan { range, color })).collect()
    }

    fn style_json_line(&mut self, buffer: &Buffer, line: usize) -> Vec<StyleSpan> {
        let mode = self.json_mode_at(buffer, line);
        // The spans are of the line without its break (the break is read for the modes only).
        let Some(text) = buffer.line_range(line).and_then(|r| buffer.slice(r).ok()) else { return Vec::new() };
        let (spans, _) = json_line(&text, mode);
        spans.into_iter().map(|(range, class)| StyleSpan { range, color: self.tokens.json_color(class) }).collect()
    }
}

impl LineStyler for XmlStyler {
    fn follow(&mut self, editor: &Editor) {
        if self.analysed.is_some() && self.followed != editor.version() {
            self.shift = self.shift_for(editor);
            self.followed = editor.version();
        }
    }

    fn text_changed(&mut self, first_line: usize) {
        self.highlighter.invalidate_from(first_line);
        self.json_modes.truncate(first_line.saturating_add(1));
        self.yaml_modes.truncate(first_line.saturating_add(1));
        self.xquery_modes.truncate(first_line.saturating_add(1));
        self.rnc_modes.truncate(first_line.saturating_add(1));
    }

    fn style_line(&mut self, buffer: &Buffer, line: usize, _text: &str) -> Vec<StyleSpan> {
        if self.json {
            return self.style_json_line(buffer, line);
        }
        if self.yaml {
            return self.style_yaml_line(buffer, line);
        }
        if self.xquery {
            return self.style_xquery_line(buffer, line);
        }
        if self.rnc {
            return self.style_rnc_line(buffer, line);
        }
        // A very large text is coloured at a place far from what has been looked at from an estimate, not by reading all that is before.
        self.highlighter.set_far_jump(FarJump::for_len(buffer.len()));
        self.highlighter
            .spans(buffer, line)
            .into_iter()
            .filter_map(|(range, class)| self.tokens.color(class).map(|color| StyleSpan { range, color }))
            .collect()
    }

    fn highlights(&mut self, buffer: &Buffer, line: usize) -> Vec<Highlight> {
        let Some(line_range) = buffer.line_range(line) else { return Vec::new() };
        let color = self.tokens.search_match;
        let mut out: Vec<Highlight> = match &self.matches {
            Some(Matches::Ranges(matches)) => {
                // The matches are sorted and do not overlap: from the first that ends after the line starts to the last that starts before it ends.
                let first = matches.partition_point(|m| m.end <= line_range.start);
                matches
                    .get(first..)
                    .unwrap_or_default()
                    .iter()
                    .take_while(|m| m.start < line_range.end || (m.start == line_range.end && m.is_empty()))
                    .filter_map(|m| on_line(m, &line_range).map(|range| Highlight { range, color }))
                    .collect()
            }
            Some(Matches::Lines(matcher)) if line_range.len() <= MAX_LINE_SEARCH => match buffer.slice(line_range.clone()) {
                Ok(text) => {
                    let (found, _) = matcher.find_all(&text, 0..text.len(), MAX_LINE_MATCHES);
                    found.into_iter().filter(|range| !range.is_empty()).map(|range| Highlight { range, color }).collect()
                }
                Err(_) => Vec::new(),
            },
            Some(Matches::Lines(_)) | None => Vec::new(),
        };
        // Under the matches: the selection Find is kept in.
        if let Some(range) = self.search_scope.as_ref().and_then(|scope| on_line(scope, &line_range)) {
            out.insert(0, Highlight { range, color: self.tokens.search_scope });
        }
        // The tag names come last, so they are painted over a match that has them inside.
        let color = self.tokens.tag_match;
        out.extend(self.tag_match.iter().flatten().filter_map(|name| on_line(name, &line_range).map(|range| Highlight { range, color })));
        let color = self.tokens.origin;
        let first = self.origins.partition_point(|m| m.end <= line_range.start);
        out.extend(
            self.origins
                .get(first..)
                .unwrap_or_default()
                .iter()
                .take_while(|m| m.start < line_range.end)
                .take(MAX_LINE_MATCHES)
                .filter_map(|m| on_line(m, &line_range).map(|range| Highlight { range, color })),
        );
        out
    }

    fn fold_at(&mut self, buffer: &Buffer, line: usize) -> Option<FoldRegion> {
        if self.shift.is_identity() {
            let at = self.folds.partition_point(|range| range.first_line < line);
            return self.folds.get(at).filter(|range| range.first_line == line).map(|range| FoldRegion { last_line: range.last_line });
        }
        // The text has changed since the analysis: find the fold whose first line is here now.
        let around = self.shift.old_around(&buffer.line_range_with_break(line)?);
        let from = self.fold_anchors.partition_point(|(first, _)| *first < around.start);
        for &(first, last) in self.fold_anchors.get(from..)?.iter().take_while(|(first, _)| *first <= around.end) {
            let Some(now) = self.shift.map_span(&(first..first.saturating_add(1))) else { continue };
            if buffer.line_of(now.start) != line {
                continue;
            }
            let last_line = buffer.line_of(self.shift.map(last, Side::After));
            return (last_line > line).then_some(FoldRegion { last_line });
        }
        None
    }

    fn marks(&mut self, buffer: &Buffer, line: usize) -> Vec<Mark> {
        let Some(range) = buffer.line_range(line) else { return Vec::new() };
        let text_len = buffer.len();
        // Problems are sorted by start: those that start after the line's end cannot touch it, and neither can the ones before the first
        // that reaches into it. They are places of the analysed text: the line is looked for there, and what is found is moved here.
        let around = if self.shift.is_identity() { range.clone() } else { self.shift.old_around(&range) };
        let end = self.problems.partition_point(|(r, _)| r.start <= around.end);
        let first = self.reach.partition_point(|reach| *reach < around.start);
        self.problems
            .get(first..end)
            .unwrap_or_default()
            .iter()
            .filter_map(|(r, severity)| Some((self.shift.map_span(r)?, severity)))
            .filter(|(r, _)| r.end.max(r.start.saturating_add(1)) > range.start && r.start <= range.end && r.start <= text_len)
            .map(|(r, severity)| {
                let start = r.start.max(range.start) - range.start;
                let finish = r.end.min(range.end).max(r.start.max(range.start)) - range.start;
                Mark { range: start..finish.max(start), color: self.tokens.severity(*severity) }
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// WCAG relative luminance and contrast ratio.
    fn luminance(c: Color32) -> f64 {
        let channel = |v: u8| {
            let v = f64::from(v) / 255.0;
            if v <= 0.03928 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
        };
        0.2126 * channel(c.r()) + 0.7152 * channel(c.g()) + 0.0722 * channel(c.b())
    }

    fn contrast(a: Color32, b: Color32) -> f64 {
        let (la, lb) = (luminance(a), luminance(b));
        (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
    }

    #[test]
    fn every_class_that_is_read_has_enough_contrast_in_both_themes() {
        use HighlightClass::*;
        for kind in [ThemeKind::Light, ThemeKind::Dark] {
            let tokens = Tokens::for_kind(kind);
            let background = editor_colors(&tokens).background;
            let syntax = SyntaxTokens::for_kind(kind);
            for class in [
                Punctuation,
                ElementName,
                AttributeName,
                AttributeValue,
                Reference,
                Comment,
                CdataMarkup,
                CdataText,
                ProcessingInstruction,
                Declaration,
                Literal,
                Error,
            ] {
                let color = syntax.color(class).expect("coloured");
                let ratio = contrast(color, background);
                assert!(ratio >= 4.5, "{class:?} in {kind:?}: {ratio:.2}:1");
            }
            assert_eq!(syntax.color(Plain), None);
            for severity in [Severity::Error, Severity::Warning, Severity::Info] {
                let ratio = contrast(syntax.severity(severity), background);
                assert!(ratio >= 4.5, "{severity:?} in {kind:?}: {ratio:.2}:1");
            }
        }
    }

    #[test]
    fn the_styler_colours_lines_and_forgets_on_change() {
        let buffer = Buffer::from_text("<a b=\"1\">\n<!-- c\n-->");
        let mut styler = XmlStyler::new(ThemeKind::Light);
        let tokens = SyntaxTokens::for_kind(ThemeKind::Light);
        let first = styler.style_line(&buffer, 0, "");
        assert_eq!(first.first().map(|s| s.color), Some(tokens.punctuation));
        assert!(first.iter().any(|s| s.color == tokens.element) && first.iter().any(|s| s.color == tokens.value));
        // The comment started on line 1 runs on to line 2.
        let third = styler.style_line(&buffer, 2, "");
        assert_eq!(third, vec![StyleSpan { range: 0..3, color: tokens.comment }]);
        // After an edit that turns the comment opener into text, line 2 is plain markup again.
        let edited = Buffer::from_text("<a b=\"1\">\nx\n-->");
        styler.text_changed(1);
        let third = styler.style_line(&edited, 2, "");
        assert!(third.is_empty(), "`-->` outside a comment is plain text, not colour: {third:?}");
    }

    #[test]
    fn marks_found_by_search_are_the_ones_a_look_at_every_problem_finds() {
        // Many problems of every length, some far longer than a line: the search must not miss one that starts early and reaches far.
        let text: String = (0..300).map(|i| format!("<line n=\"{i}\"/>\n")).collect();
        let buffer = Buffer::from_text(&text);
        let len = text.len();
        let mut problems = Vec::new();
        let mut seed = 12345u64;
        for _ in 0..2000 {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            let start = (seed >> 33) as usize % len;
            let length = match (seed >> 20) % 5 {
                0 => 0,
                1 => 3,
                2 => 40,
                3 => 900,
                _ => 6000,
            };
            problems.push((start..(start + length).min(len), if seed & 1 == 0 { Severity::Error } else { Severity::Warning }));
        }
        let mut styler = XmlStyler::new(ThemeKind::Light);
        styler.set_problems(problems.clone());
        for line in 0..buffer.line_count() {
            let range = buffer.line_range(line).expect("a line");
            let mut expected: Vec<Range<usize>> = problems
                .iter()
                .filter(|(r, _)| r.start <= range.end && r.end.max(r.start + 1) > range.start)
                .map(|(r, _)| {
                    let start = r.start.max(range.start) - range.start;
                    start..(r.end.min(range.end).max(r.start.max(range.start)) - range.start).max(start)
                })
                .collect();
            let mut found: Vec<Range<usize>> = styler.marks(&buffer, line).into_iter().map(|m| m.range).collect();
            expected.sort_by_key(|r| (r.start, r.end));
            found.sort_by_key(|r| (r.start, r.end));
            assert_eq!(found, expected, "line {line}");
        }
    }

    #[test]
    #[allow(clippy::single_range_in_vec_init)] // a list of ranges with one range in it is what is being compared
    fn search_matches_are_highlighted_on_the_lines_that_have_them() {
        let buffer = Buffer::from_text("<a b=\"ab\">\nxx\nab ab\nab\ncd\n");
        let mut styler = XmlStyler::new(ThemeKind::Light);
        fn ranges(styler: &mut XmlStyler, buffer: &Buffer, line: usize) -> Vec<Range<usize>> {
            styler.highlights(buffer, line).into_iter().map(|h| h.range).collect()
        }
        assert!(ranges(&mut styler, &buffer, 0).is_empty(), "no matches, no highlights");
        // The matches of the whole text (what the find bar counts): ranges of the text, in order.
        let text = buffer.text();
        let matches: Vec<Range<usize>> = text.match_indices("ab").map(|(i, s)| i..i + s.len()).collect();
        styler.set_matches(Some(Matches::Ranges(Arc::new(matches))));
        assert_eq!(ranges(&mut styler, &buffer, 0), [6..8]);
        assert!(ranges(&mut styler, &buffer, 1).is_empty());
        assert_eq!(ranges(&mut styler, &buffer, 2), [0..2, 3..5], "ranges are bytes of the line, not of the text");
        assert!(ranges(&mut styler, &buffer, 99).is_empty(), "a line that does not exist has none");
        let color = styler.highlights(&buffer, 2)[0].color;
        assert_eq!(color, SyntaxTokens::for_kind(ThemeKind::Light).search_match);
        // A match across lines is highlighted on each line it is on, and an empty match is not drawn.
        let across = text.find("ab\nab").expect("there");
        styler.set_matches(Some(Matches::Ranges(Arc::new(vec![0..0, across..across + 5]))));
        assert_eq!(ranges(&mut styler, &buffer, 2), [3..5]);
        assert_eq!(ranges(&mut styler, &buffer, 3), [0..2]);
        assert!(ranges(&mut styler, &buffer, 0).is_empty());
        styler.set_matches(None);
        assert!(ranges(&mut styler, &buffer, 2).is_empty());
    }

    #[test]
    #[allow(clippy::single_range_in_vec_init)] // a list of ranges with one range in it is what is being compared
    fn a_text_too_large_to_find_everything_in_is_highlighted_line_by_line() {
        use xmlcraft_editor::find::Query;
        let long_line = format!("{}ab", "x".repeat(MAX_LINE_SEARCH));
        let text = format!("ab ab\nxx\nab\nab\nab\n{long_line}\n");
        let buffer = Buffer::from_text(&text);
        let mut styler = XmlStyler::new(ThemeKind::Light);
        styler.set_matches(Some(Matches::Lines(Arc::new(Matcher::new(&Query::text("ab")).expect("compiles")))));
        let ranges = |styler: &mut XmlStyler, line| styler.highlights(&buffer, line).into_iter().map(|h| h.range).collect::<Vec<_>>();
        assert_eq!(ranges(&mut styler, 0), [0..2, 3..5], "ranges are bytes of the line");
        assert!(ranges(&mut styler, 1).is_empty());
        assert_eq!(ranges(&mut styler, 2), [0..2]);
        assert!(ranges(&mut styler, 5).is_empty(), "a line longer than the search limit has no highlights");
        assert!(ranges(&mut styler, 99).is_empty());
        // The anchors of a regular expression mean the line.
        let anchored = Matcher::new(&Query { pattern: "^ab$".into(), regex: true, case_sensitive: true, whole_word: false }).expect("compiles");
        styler.set_matches(Some(Matches::Lines(Arc::new(anchored))));
        assert!(ranges(&mut styler, 0).is_empty());
        assert_eq!(ranges(&mut styler, 3), [0..2]);
    }

    #[test]
    fn fold_marks_move_with_their_lines_and_go_with_their_text() {
        use xmlcraft_engine::folding::{FoldKind, fold_anchors};
        let range = |first, last| FoldRange { first_line: first, last_line: last, end_line: last + 1, level: 1, kind: FoldKind::Element };
        let text = "<r>\n<a>\nx\n</a>\n<b>\ny\n</b>\n</r>\n";
        let folds = vec![range(1, 2), range(4, 5)];
        let mut editor = Editor::new(text);
        let mut styler = XmlStyler::new(ThemeKind::Light);
        assert_eq!(styler.fold_at(editor.buffer(), 1), None, "before there is an analysis");
        styler.set_analysed(editor.version());
        styler.set_folds(folds.clone(), fold_anchors(text, &folds));
        let marked = |styler: &mut XmlStyler, editor: &Editor| {
            (0..editor.buffer().line_count())
                .filter_map(|line| styler.fold_at(editor.buffer(), line).map(|r| (line, r.last_line)))
                .collect::<Vec<_>>()
        };
        assert_eq!(marked(&mut styler, &editor), [(1, 2), (4, 5)]);
        // Two lines typed at the top: both marks move with their elements.
        editor.set_selection(3, 3);
        editor.paste("\n\n");
        styler.follow(&editor);
        assert_eq!(marked(&mut styler, &editor), [(3, 4), (6, 7)]);
        // A line typed inside the first: its fold grows.
        let x = editor.text().find('x').expect("there");
        editor.set_selection(x, x);
        editor.paste("z\n");
        styler.follow(&editor);
        assert_eq!(marked(&mut styler, &editor), [(3, 5), (7, 8)]);
        // The first element deleted: its mark goes, the other stays with its own.
        let (from, to) = (editor.text().find("<a>").expect("there"), editor.text().find("<b>").expect("there"));
        editor.set_selection(from, to);
        editor.delete_forward();
        styler.follow(&editor);
        assert_eq!(marked(&mut styler, &editor), [(3, 4)]);
        styler.reset();
        assert_eq!(marked(&mut styler, &editor), [], "another text was loaded: what was worked out for the last one is gone");
    }

    #[test]
    fn underlines_stay_on_their_characters_while_the_text_is_typed_in() {
        let text = "<a>\n  <b></c>\n</a>\n";
        let at = text.find("</c").expect("there");
        let mut editor = Editor::new(text);
        let mut styler = XmlStyler::new(ThemeKind::Light);
        styler.set_analysed(editor.version());
        styler.set_problems(vec![(at..at + 3, Severity::Error)]);
        let underlined = |styler: &mut XmlStyler, editor: &Editor| {
            (0..editor.buffer().line_count())
                .flat_map(|line| {
                    let start = editor.buffer().line_start(line).unwrap_or(0);
                    let marks = styler.marks(editor.buffer(), line);
                    marks.into_iter().map(move |m| (line, start + m.range.start..start + m.range.end))
                })
                .map(|(line, range)| (line, editor.buffer().slice(range).expect("inside")))
                .collect::<Vec<_>>()
        };
        for (place, typed) in [(0, "<!-- é -->\n\n"), (0, "x")] {
            editor.set_selection(place, place);
            editor.paste(typed);
            styler.follow(&editor);
            assert_eq!(underlined(&mut styler, &editor), [(3, "</c".to_owned())]);
        }
        editor.undo();
        editor.undo();
        styler.follow(&editor);
        assert_eq!(underlined(&mut styler, &editor), [(1, "</c".to_owned())], "undone");
        editor.redo();
        styler.follow(&editor);
        assert_eq!(underlined(&mut styler, &editor), [(3, "</c".to_owned())], "redone");
        let (from, all) = (editor.text().find("<b>").expect("there"), editor.buffer().len());
        editor.set_selection(from, all);
        editor.delete_forward();
        styler.follow(&editor);
        assert_eq!(underlined(&mut styler, &editor), [], "the text it was about is gone");
    }

    /// `over` (a translucent colour) painted on `under`.
    fn composite(over: Color32, under: Color32) -> Color32 {
        let [r, g, b, a] = over.to_srgba_unmultiplied();
        let alpha = f32::from(a) / 255.0;
        let mix = |top: u8, bottom: u8| (f32::from(top) * alpha + f32::from(bottom) * (1.0 - alpha)).round() as u8;
        Color32::from_rgb(mix(r, under.r()), mix(g, under.g()), mix(b, under.b()))
    }

    #[test]
    fn text_is_still_readable_on_a_search_match_and_on_matching_tag_names() {
        use HighlightClass::*;
        for (kind, which) in
            [ThemeKind::Light, ThemeKind::Dark].into_iter().flat_map(|k| [(k, "search match"), (k, "tag match"), (k, "search scope")])
        {
            let tokens = Tokens::for_kind(kind);
            let colors = editor_colors(&tokens);
            let syntax = SyntaxTokens::for_kind(kind);
            let tint = match which {
                "search match" => syntax.search_match,
                "tag match" => syntax.tag_match,
                _ => syntax.search_scope,
            };
            let shown = composite(tint, colors.background);
            let mut readable = vec![colors.text];
            readable.extend(
                [
                    Punctuation,
                    ElementName,
                    AttributeName,
                    AttributeValue,
                    Reference,
                    Comment,
                    CdataMarkup,
                    CdataText,
                    ProcessingInstruction,
                    Declaration,
                    Literal,
                    Error,
                ]
                .into_iter()
                .filter_map(|class| syntax.color(class)),
            );
            for color in readable {
                let ratio = contrast(color, shown);
                assert!(ratio >= 4.5, "{color:?} on a {which} in {kind:?}: {ratio:.2}:1");
            }
        }
    }

    #[test]
    #[allow(clippy::single_range_in_vec_init)] // a list of ranges with one range in it is what is being compared
    fn the_names_of_a_matching_pair_are_highlighted_over_the_matches() {
        let buffer = Buffer::from_text("<a>\n<b>text</b>\n</a>");
        let mut styler = XmlStyler::new(ThemeKind::Light);
        let tokens = SyntaxTokens::for_kind(ThemeKind::Light);
        styler.set_tag_match(Some([5..6, 13..14]));
        let line = |styler: &mut XmlStyler, n| styler.highlights(&buffer, n).into_iter().map(|h| (h.range, h.color)).collect::<Vec<_>>();
        assert!(line(&mut styler, 0).is_empty());
        // Line 1 is bytes 4..16: the names are at 1 and 9 of the line.
        assert_eq!(line(&mut styler, 1), [(1..2, tokens.tag_match), (9..10, tokens.tag_match)]);
        // Together with search matches: the names come after, so they are painted on top.
        styler.set_matches(Some(Matches::Ranges(Arc::new(vec![5..9]))));
        let both = line(&mut styler, 1);
        assert_eq!(both.iter().map(|(r, _)| r.clone()).collect::<Vec<_>>(), [1..5, 1..2, 9..10]);
        assert_eq!(both[0].1, tokens.search_match);
        styler.set_tag_match(None);
        assert_eq!(line(&mut styler, 1).len(), 1);
    }

    #[test]
    fn problems_become_marks_on_the_lines_they_touch() {
        let buffer = Buffer::from_text("<a>\n<b>text</b>\n</a>");
        let mut styler = XmlStyler::new(ThemeKind::Light);
        styler.set_problems(vec![(8..12, Severity::Warning), (0..0, Severity::Error), (2..9, Severity::Error)]);
        let tokens = SyntaxTokens::for_kind(ThemeKind::Light);
        let first = styler.marks(&buffer, 0);
        assert_eq!(first.iter().map(|m| m.range.clone()).collect::<Vec<_>>(), [0..0, 2..3], "a point, and the start of a long one");
        assert_eq!(first[1].color, tokens.error);
        let second = styler.marks(&buffer, 1);
        // Line 1 is bytes 4..15 (the line break is not part of it): the long problem (2..9) covers its first five bytes; the warning (8..12) the next four.
        assert_eq!(second.iter().map(|m| m.range.clone()).collect::<Vec<_>>(), [0..5, 4..8]);
        assert!(styler.marks(&buffer, 2).is_empty());
        assert!(styler.marks(&buffer, 99).is_empty(), "a line that does not exist has no marks");
    }
}

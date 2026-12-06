//! The interface's last fallback: a font already installed on this machine, for scripts the embedded faces lack.
//!
//! Inter and JetBrains Mono (and egui's own faces behind them) draw Latin, Greek and Cyrillic. XML, JSON and YAML documents
//! routinely hold Chinese, Japanese, Korean, Arabic, Hebrew, Indic and other text, which would otherwise draw as boxes. As in
//! PdfCraft, a face already installed on the machine is read at run time and appended as the last fallback of every family; it is
//! never embedded, shipped, committed or copied (AGENTS.md §1.4).
//!
//! The pinned egui asks a [`FontProvider`] for a font only when it lays out a character no installed face has, at most once per
//! family and character. So nothing is scanned: the characters actually drawn (in a document, a file name, an Outline row, a
//! message) are the ones asked about, and a found face is appended to the family's chain without reloading the other fonts.
//! [`script_of`] puts the character in a script; each script has a fixed list of installed files per platform
//! ([`candidates`]), the first that parses and maps the script's probe character is used, and its face in a collection (`.ttc`)
//! is chosen by region and weight. Its glyphs are moved onto the baseline of the family's own face, and the row keeps that face's
//! height, so lines in the editor stay on its grid ([`insert_for`]). A file is read at most once per process and shared ([`Arc`]); files over [`MAX_BYTES`],
//! special files and unparsable fonts are skipped. A character outside every listed script gets no face (egui draws its box).
//!
//! Turned off with `XMLCRAFT_SYSTEM_FONTS=0` or the Preferences switch, and on the web (there are no installed files to read).
//! Nothing here touches the network.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use egui::FontFamily;
use egui::epaint::text::{FallbackAlign, FallbackRequest, FontData, FontInsert, FontPriority, FontProvider, FontTweak, InsertFontFamily};

/// Larger files are not read: a font path is untrusted input, and the big CJK collections are tens of megabytes (Apple SD
/// Gothic Neo is 55 MB).
pub const MAX_BYTES: u64 = 96 << 20;
/// Faces looked at in a collection (`.ttc`).
#[cfg(not(target_arch = "wasm32"))]
const MAX_FACES: u32 = 32;
/// Downloaded font assets looked at per kind on macOS.
#[cfg(not(target_arch = "wasm32"))]
const MAX_ASSETS: usize = 512;
/// The environment variable that turns the fallback off (`XMLCRAFT_SYSTEM_FONTS=0`).
pub const KILL_SWITCH: &str = "XMLCRAFT_SYSTEM_FONTS";

/// A writing system the embedded faces lack, with its own installed face.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Script {
    Hebrew,
    Arabic,
    Armenian,
    Georgian,
    Devanagari,
    Bengali,
    Gurmukhi,
    Gujarati,
    Oriya,
    Tamil,
    Telugu,
    Kannada,
    Malayalam,
    Sinhala,
    Thai,
    Lao,
    Khmer,
    Myanmar,
    Ethiopic,
    Hangul,
    /// Hiragana and katakana.
    Kana,
    /// Han ideographs, CJK punctuation and symbols, fullwidth forms, bopomofo.
    Han,
}

impl Script {
    pub const ALL: [Script; 22] = [
        Script::Hebrew,
        Script::Arabic,
        Script::Armenian,
        Script::Georgian,
        Script::Devanagari,
        Script::Bengali,
        Script::Gurmukhi,
        Script::Gujarati,
        Script::Oriya,
        Script::Tamil,
        Script::Telugu,
        Script::Kannada,
        Script::Malayalam,
        Script::Sinhala,
        Script::Thai,
        Script::Lao,
        Script::Khmer,
        Script::Myanmar,
        Script::Ethiopic,
        Script::Hangul,
        Script::Kana,
        Script::Han,
    ];

    /// A common letter of the script that a face must map to be used for it.
    pub fn probe(self) -> char {
        match self {
            Script::Hebrew => '\u{05D0}',     // א
            Script::Arabic => '\u{0639}',     // ع
            Script::Armenian => '\u{0531}',   // Ա
            Script::Georgian => '\u{10D0}',   // ა
            Script::Devanagari => '\u{0915}', // क
            Script::Bengali => '\u{0995}',    // ক
            Script::Gurmukhi => '\u{0A15}',   // ਕ
            Script::Gujarati => '\u{0A95}',   // ક
            Script::Oriya => '\u{0B15}',      // କ
            Script::Tamil => '\u{0B95}',      // க
            Script::Telugu => '\u{0C15}',     // క
            Script::Kannada => '\u{0C95}',    // ಕ
            Script::Malayalam => '\u{0D15}',  // ക
            Script::Sinhala => '\u{0D9A}',    // ක
            Script::Thai => '\u{0E01}',       // ก
            Script::Lao => '\u{0E81}',        // ກ
            Script::Khmer => '\u{1780}',      // ក
            Script::Myanmar => '\u{1000}',    // က
            Script::Ethiopic => '\u{1200}',   // ሀ
            Script::Hangul => '\u{D55C}',     // 한
            Script::Kana => '\u{3042}',       // あ
            Script::Han => '\u{4E2D}',        // 中
        }
    }

    /// Words in a face's family name that pick the face for the right region out of a collection holding several (PingFang SC,
    /// TC and HK share one file; Noto Sans CJK holds JP, KR, SC, TC and HK).
    fn region(self) -> &'static [&'static str] {
        match self {
            Script::Han => &["SC", "GB"],
            Script::Kana => &["JP", "Japanese"],
            Script::Hangul => &["KR", "Korean"],
            _ => &[],
        }
    }
}

/// The script of `c`, when it is one the embedded faces lack and an installed face may supply. Latin, Greek, Cyrillic, symbols,
/// emoji, private use and unassigned code points give `None`.
pub fn script_of(c: char) -> Option<Script> {
    let script = match u32::from(c) {
        0x0530..=0x058F | 0xFB13..=0xFB17 => Script::Armenian,
        0x0590..=0x05FF | 0xFB1D..=0xFB4F => Script::Hebrew,
        0x0600..=0x06FF | 0x0750..=0x077F | 0x0870..=0x08FF | 0xFB50..=0xFDFF | 0xFE70..=0xFEFC => Script::Arabic,
        0x0900..=0x097F | 0xA8E0..=0xA8FF => Script::Devanagari,
        0x0980..=0x09FF => Script::Bengali,
        0x0A00..=0x0A7F => Script::Gurmukhi,
        0x0A80..=0x0AFF => Script::Gujarati,
        0x0B00..=0x0B7F => Script::Oriya,
        0x0B80..=0x0BFF => Script::Tamil,
        0x0C00..=0x0C7F => Script::Telugu,
        0x0C80..=0x0CFF => Script::Kannada,
        0x0D00..=0x0D7F => Script::Malayalam,
        0x0D80..=0x0DFF => Script::Sinhala,
        0x0E00..=0x0E7F => Script::Thai,
        0x0E80..=0x0EFF => Script::Lao,
        0x1000..=0x109F | 0xA9E0..=0xA9FF | 0xAA60..=0xAA7F => Script::Myanmar,
        0x10A0..=0x10FF | 0x1C90..=0x1CBF | 0x2D00..=0x2D2F => Script::Georgian,
        0x1100..=0x11FF | 0x3130..=0x318F | 0xA960..=0xA97F | 0xAC00..=0xD7FF | 0xFFA0..=0xFFDC => Script::Hangul,
        0x1200..=0x139F | 0x2D80..=0x2DDF | 0xAB00..=0xAB2F => Script::Ethiopic,
        0x1780..=0x17FF | 0x19E0..=0x19FF => Script::Khmer,
        0x3040..=0x30FF | 0x31F0..=0x31FF | 0xFF65..=0xFF9F | 0x1B000..=0x1B16F => Script::Kana,
        0x2E80..=0x2FDF
        | 0x3000..=0x303F
        | 0x3100..=0x312F
        | 0x31A0..=0x31EF
        | 0x3200..=0x33FF
        | 0x3400..=0x4DBF
        | 0x4E00..=0x9FFF
        | 0xF900..=0xFAFF
        | 0xFE30..=0xFE4F
        | 0xFF00..=0xFF64
        | 0xFFE0..=0xFFEE
        | 0x20000..=0x2FA1F
        | 0x30000..=0x323AF => Script::Han,
        _ => return None,
    };
    Some(script)
}

/// Whether the fallback may be used at all: not on the web, and not with `XMLCRAFT_SYSTEM_FONTS=0`.
pub fn allowed() -> bool {
    !cfg!(target_arch = "wasm32") && switch_allows(std::env::var_os(KILL_SWITCH).as_deref())
}

/// What the kill switch's value says: only `0` turns the fallback off (unset, empty or anything else leaves it on).
fn switch_allows(value: Option<&std::ffi::OsStr>) -> bool {
    value.is_none_or(|v| v != "0")
}

/// Turn the fallback on or off for `ctx` (it stays off where [`allowed`] says no). Takes effect at the next pass; turning it off
/// drops the faces found so far from the families, turning it on lets egui ask again.
pub fn install(ctx: &egui::Context, on: bool) {
    let providers: Vec<Arc<dyn FontProvider>> = if on && allowed() { vec![Arc::new(InstalledFonts)] } else { Vec::new() };
    ctx.set_font_providers(providers);
}

/// The installed face chosen for a script.
#[derive(Clone)]
struct Face {
    path: PathBuf,
    index: u32,
    family: String,
    bytes: Arc<Vec<u8>>,
}

/// What was looked for so far in this process: each script asked about, with the family name and file of the face found for
/// it (`None` when no candidate fits). In script order.
pub fn in_use() -> Vec<(Script, Option<(String, PathBuf)>)> {
    let faces = FACES.lock().unwrap_or_else(PoisonError::into_inner);
    let mut list: Vec<_> = faces.iter().flat_map(|m| m.iter()).map(|(s, f)| (*s, f.as_ref().map(|f| (f.family.clone(), f.path.clone())))).collect();
    list.sort_by_key(|(s, _)| *s);
    list
}

/// The installed face for `script` on this machine (its family name and file), looking for it now if nobody asked yet; `None`
/// where there is none or the fallback is not [`allowed`].
pub fn lookup(script: Script) -> Option<(String, PathBuf)> {
    face_for(script).map(|f| (f.family, f.path))
}

/// The face of each script asked about, `None` for one that has none here.
static FACES: Mutex<Option<HashMap<Script, Option<Face>>>> = Mutex::new(None);

/// The primary face of a family, whose baseline the installed face is moved onto.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Primary {
    /// Inter: the text families (regular, medium, semibold share its vertical metrics).
    Text,
    /// JetBrains Mono: the code family.
    Code,
}

impl Primary {
    fn of(family: &FontFamily) -> Self {
        if *family == FontFamily::Monospace { Primary::Code } else { Primary::Text }
    }

    /// Ascent and row height (ascent − descent + line gap) in em, as egui reads them.
    fn metrics(self) -> Option<(f32, f32)> {
        static TEXT: std::sync::OnceLock<Option<(f32, f32)>> = std::sync::OnceLock::new();
        static CODE: std::sync::OnceLock<Option<(f32, f32)>> = std::sync::OnceLock::new();
        match self {
            Primary::Text => *TEXT.get_or_init(|| em_metrics(crate::theme::INTER_REGULAR_BYTES, 0)),
            Primary::Code => *CODE.get_or_init(|| em_metrics(crate::theme::JETBRAINS_MONO_BYTES, 0)),
        }
    }
}

/// The font name a script's face is installed under in egui: one per primary face, as each is moved onto a different baseline.
fn face_name(script: Script, primary: Primary) -> String {
    match primary {
        Primary::Text => format!("system:{script:?}"),
        Primary::Code => format!("system:{script:?}:mono"),
    }
}

/// The discovering [`FontProvider`] that egui asks for a character no installed face has.
struct InstalledFonts;

impl FontProvider for InstalledFonts {
    fn font_for(&self, request: &FallbackRequest<'_>) -> Option<FontInsert> {
        let c = request.cluster.chars().next()?;
        let script = script_of(c)?;
        let face = face_for(script)?;
        // A rare character of the script that this face lacks: nothing to add (egui would only warn and draw its box).
        if !maps(&face.bytes, face.index, c) {
            return None;
        }
        Some(insert_for(script, &face, request.family))
    }
}

/// The face installed for `script` as the last fallback of `family`, its glyphs moved onto the baseline of the family's primary
/// face.
///
/// egui centres a fallback face's row in the primary's (`FallbackAlign::Center`), so a face with other metrics sits higher or
/// lower than the Latin beside it; the offset puts it back on the baseline and keeps the row as tall as the primary's, so lines
/// in the editor stay on its grid. (`FallbackAlign::Baseline` would grow the row instead, and in the pinned egui a section
/// holding such a face then sits on another baseline than the sections around it in the same row.)
fn insert_for(script: Script, face: &Face, family: &FontFamily) -> FontInsert {
    let primary = Primary::of(family);
    let mut data = FontData::from_blob(Arc::clone(&face.bytes) as egui::epaint::text::Blob, face.index);
    let y_offset_factor = match (primary.metrics(), em_metrics(&face.bytes, face.index)) {
        (Some(primary), Some(fallback)) => baseline_offset(primary, fallback),
        _ => 0.0,
    };
    data.tweak = FontTweak { fallback_align: FallbackAlign::Center, y_offset_factor, ..FontTweak::default() };
    let families = vec![InsertFontFamily { family: family.clone(), priority: FontPriority::Lowest }];
    FontInsert::new(&face_name(script, primary), data, families)
}

/// How far down (in em) to move a face with the fallback's metrics, centred in the primary's row, so its baseline is the
/// primary's: the primary's ascent minus where the centred face puts its baseline. Both are `(ascent, row height)` in em. Kept
/// within one em, and zero for metrics that are not numbers.
fn baseline_offset(primary: (f32, f32), fallback: (f32, f32)) -> f32 {
    let (ascent, height) = primary;
    let (face_ascent, face_height) = fallback;
    let offset = ascent - (face_ascent + 0.5 * (height - face_height));
    if offset.is_finite() { offset.clamp(-1.0, 1.0) } else { 0.0 }
}

/// Ascent and row height (ascent − descent + line gap) of face `index` of `bytes`, in em, read as egui reads them (unscaled, at
/// the default location). `None` for a font that does not parse or has no units per em.
#[cfg(not(target_arch = "wasm32"))]
fn em_metrics(bytes: &[u8], index: u32) -> Option<(f32, f32)> {
    use skrifa::MetadataProvider as _;
    let font = skrifa::FontRef::from_index(bytes, index).ok()?;
    let m = font.metrics(skrifa::instance::Size::unscaled(), skrifa::instance::LocationRef::default());
    let em = f32::from(m.units_per_em);
    if em <= 0.0 {
        return None;
    }
    let (ascent, height) = (m.ascent / em, (m.ascent - m.descent + m.leading) / em);
    (ascent.is_finite() && height.is_finite()).then_some((ascent, height))
}

#[cfg(target_arch = "wasm32")]
fn em_metrics(_: &[u8], _: u32) -> Option<(f32, f32)> {
    None
}

/// The installed face for `script`, looked for once per process.
fn face_for(script: Script) -> Option<Face> {
    if !allowed() {
        return None;
    }
    let mut faces = FACES.lock().unwrap_or_else(PoisonError::into_inner);
    faces
        .get_or_insert_with(HashMap::new)
        .entry(script)
        .or_insert_with(|| {
            let found = candidates(script).iter().find_map(|path| read_face(path, script));
            match &found {
                Some(face) => log::info!("installed font for {script:?}: {} (face {})", face.path.display(), face.index),
                None => log::info!("no installed font for {script:?}"),
            }
            found
        })
        .clone()
}

/// The face of the file at `path` that suits `script`, if the file is a usable font.
fn read_face(path: &Path, script: Script) -> Option<Face> {
    let bytes = file_bytes(path)?;
    let (index, family) = pick_face(&bytes, script.probe(), script.region())?;
    Some(Face { path: path.to_path_buf(), index, family, bytes })
}

/// The bytes of an installed font file, read once for the whole process and shared: one collection is the candidate of several
/// scripts (Arial Unicode, Noto Sans CJK). A file that cannot be used is remembered too, so it is not tried again.
fn file_bytes(path: &Path) -> Option<Arc<Vec<u8>>> {
    type Files = HashMap<PathBuf, Option<Arc<Vec<u8>>>>;
    static FILES: Mutex<Option<Files>> = Mutex::new(None);
    let mut files = FILES.lock().unwrap_or_else(PoisonError::into_inner);
    files.get_or_insert_with(HashMap::new).entry(path.to_path_buf()).or_insert_with(|| read_file(path, MAX_BYTES).map(Arc::new)).clone()
}

/// A regular file of at most `max` bytes, or `None`: a font path is untrusted input.
#[cfg(not(target_arch = "wasm32"))]
fn read_file(path: &Path, max: u64) -> Option<Vec<u8>> {
    use std::io::Read as _;
    // Special files are refused before they are opened (a FIFO can block on open).
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > max {
        return None;
    }
    let file = std::fs::File::open(path).ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() || meta.len() > max {
        return None;
    }
    // The read is bounded too: the file may have grown since.
    let mut bytes = Vec::new();
    file.take(max.saturating_add(1)).read_to_end(&mut bytes).ok()?;
    (bytes.len() as u64 <= max).then_some(bytes)
}

#[cfg(target_arch = "wasm32")]
fn read_file(_: &Path, _: u64) -> Option<Vec<u8>> {
    None
}

/// Whether face `index` of `bytes` maps `c`.
#[cfg(not(target_arch = "wasm32"))]
fn maps(bytes: &[u8], index: u32, c: char) -> bool {
    use skrifa::MetadataProvider as _;
    skrifa::FontRef::from_index(bytes, index).is_ok_and(|font| font.charmap().map(c).is_some())
}

#[cfg(target_arch = "wasm32")]
fn maps(_: &[u8], _: u32, _: char) -> bool {
    false
}

/// The best face of the file that parses and maps `probe`, with its family name: the region's face when the file has one, then
/// the regular weight, then the first.
#[cfg(not(target_arch = "wasm32"))]
fn pick_face(bytes: &[u8], probe: char, region: &[&str]) -> Option<(u32, String)> {
    use skrifa::MetadataProvider as _;
    use skrifa::string::StringId;
    let mut best: Option<(u32, u32, String)> = None;
    for index in 0..MAX_FACES {
        let Ok(font) = skrifa::FontRef::from_index(bytes, index) else { continue };
        if font.charmap().map(probe).is_none() {
            continue;
        }
        let name = |id: StringId| font.localized_strings(id).next().map(|s| s.chars().collect::<String>()).unwrap_or_default();
        let family = name(StringId::FAMILY_NAME);
        let style = name(StringId::SUBFAMILY_NAME).to_ascii_lowercase();
        let mut score = 1;
        if region.iter().any(|r| family.split_whitespace().any(|w| w == *r)) {
            score += 4;
        }
        let weighty = ["bold", "semibold", "heavy", "black", "light", "thin"].iter().any(|w| style.contains(w));
        if !weighty && (style.is_empty() || style.contains("regular") || style.contains("normal") || style.contains("medium")) {
            score += 2;
        }
        if best.as_ref().is_none_or(|(_, s, _)| score > *s) {
            best = Some((index, score, family));
        }
    }
    best.map(|(index, _, family)| (index, family))
}

#[cfg(target_arch = "wasm32")]
fn pick_face(_: &[u8], _: char, _: &[&str]) -> Option<(u32, String)> {
    None
}

/// The installed files to try for `script`, in preference order, on this platform. Only fixed names: nothing a document says
/// ever becomes a path.
pub fn candidates(script: Script) -> Vec<PathBuf> {
    if cfg!(target_arch = "wasm32") {
        Vec::new()
    } else if cfg!(windows) {
        let dir = windows_fonts();
        windows_names(script).iter().map(|f| dir.join(f)).collect()
    } else if cfg!(target_os = "macos") {
        // The system folders first, then the downloaded font assets: on recent macOS a face such as PingFang lives in
        // `/System/Library/AssetsV2/com_apple_MobileAsset_Font*/<id>.asset/AssetData`.
        let mut dirs =
            vec![PathBuf::from("/System/Library/Fonts"), PathBuf::from("/System/Library/Fonts/Supplemental"), PathBuf::from("/Library/Fonts")];
        dirs.extend(macos_font_asset_dirs().iter().cloned());
        macos_names(script).iter().flat_map(|f| dirs.iter().map(move |d| d.join(f))).collect()
    } else {
        linux_candidates(script)
    }
}

fn macos_names(script: Script) -> &'static [&'static str] {
    match script {
        Script::Hebrew => &["ArialHB.ttc", "SFHebrew.ttf", "Raanana.ttc", "Arial Unicode.ttf"],
        Script::Arabic => &["GeezaPro.ttc", "SFArabic.ttf", "Baghdad.ttc", "Arial Unicode.ttf"],
        Script::Armenian => &["NotoSansArmenian.ttc", "SFArmenian.ttf", "Mshtakan.ttc", "Arial Unicode.ttf"],
        Script::Georgian => &["SFGeorgian.ttf", "Arial Unicode.ttf"],
        Script::Devanagari => &["Kohinoor.ttc", "DevanagariMT.ttc", "ITFDevanagari.ttc", "Arial Unicode.ttf"],
        Script::Bengali => &["KohinoorBangla.ttc", "Bangla MN.ttc", "Bangla Sangam MN.ttc"],
        Script::Gurmukhi => &["Gurmukhi MN.ttc", "Gurmukhi Sangam MN.ttc", "Gurmukhi.ttf", "Arial Unicode.ttf"],
        Script::Gujarati => &["KohinoorGujarati.ttc", "GujaratiMT.ttc", "Gujarati Sangam MN.ttc", "Arial Unicode.ttf"],
        Script::Oriya => &["NotoSansOriya.ttc", "Oriya MN.ttc", "Oriya Sangam MN.ttc"],
        Script::Tamil => &["Tamil MN.ttc", "Tamil Sangam MN.ttc", "Arial Unicode.ttf"],
        Script::Telugu => &["KohinoorTelugu.ttc", "Telugu MN.ttc", "Telugu Sangam MN.ttc"],
        Script::Kannada => &["NotoSansKannada.ttc", "Kannada MN.ttc", "Kannada Sangam MN.ttc", "Arial Unicode.ttf"],
        Script::Malayalam => &["Malayalam MN.ttc", "Malayalam Sangam MN.ttc"],
        Script::Sinhala => &["Sinhala MN.ttc", "Sinhala Sangam MN.ttc"],
        Script::Thai => &["ThonburiUI.ttc", "Thonburi.ttc", "Arial Unicode.ttf"],
        Script::Lao => &["Lao MN.ttc", "Lao Sangam MN.ttf"],
        Script::Khmer => &["Khmer MN.ttc", "Khmer Sangam MN.ttf"],
        Script::Myanmar => &["NotoSansMyanmar.ttc", "Myanmar MN.ttc", "Myanmar Sangam MN.ttc"],
        Script::Ethiopic => &["Kefa.ttc", "KefaIII.ttf"],
        Script::Hangul => &["AppleSDGothicNeo.ttc", "AppleGothic.ttf", "Arial Unicode.ttf"],
        Script::Kana => &["ヒラギノ角ゴシック W3.ttc", "PingFang.ttc", "Hiragino Sans GB.ttc", "Arial Unicode.ttf"],
        Script::Han => &["PingFang.ttc", "Hiragino Sans GB.ttc", "STHeiti Light.ttc", "ヒラギノ角ゴシック W3.ttc", "Arial Unicode.ttf"],
    }
}

fn windows_names(script: Script) -> &'static [&'static str] {
    match script {
        Script::Hebrew | Script::Arabic => &["segoeui.ttf", "arial.ttf", "tahoma.ttf"],
        Script::Armenian | Script::Georgian => &["segoeui.ttf", "sylfaen.ttf"],
        Script::Devanagari => &["Nirmala.ttc", "Nirmala.ttf", "mangal.ttf"],
        Script::Bengali => &["Nirmala.ttc", "Nirmala.ttf", "vrinda.ttf"],
        Script::Gurmukhi => &["Nirmala.ttc", "Nirmala.ttf", "raavi.ttf"],
        Script::Gujarati => &["Nirmala.ttc", "Nirmala.ttf", "shruti.ttf"],
        Script::Oriya => &["Nirmala.ttc", "Nirmala.ttf", "kalinga.ttf"],
        Script::Tamil => &["Nirmala.ttc", "Nirmala.ttf", "latha.ttf"],
        Script::Telugu => &["Nirmala.ttc", "Nirmala.ttf", "gautami.ttf"],
        Script::Kannada => &["Nirmala.ttc", "Nirmala.ttf", "tunga.ttf"],
        Script::Malayalam => &["Nirmala.ttc", "Nirmala.ttf", "kartika.ttf"],
        Script::Sinhala => &["Nirmala.ttc", "Nirmala.ttf", "iskpota.ttf"],
        Script::Thai => &["LeelawUI.ttf", "leelawad.ttf", "tahoma.ttf"],
        Script::Lao => &["LeelawUI.ttf", "LaoUI.ttf"],
        Script::Khmer => &["LeelawUI.ttf", "KhmerUI.ttf"],
        Script::Myanmar => &["mmrtext.ttf"],
        Script::Ethiopic => &["ebrima.ttf", "nyala.ttf"],
        Script::Hangul => &["malgun.ttf", "gulim.ttc"],
        Script::Kana => &["YuGothR.ttc", "meiryo.ttc", "msgothic.ttc"],
        Script::Han => &["msyh.ttc", "YuGothR.ttc", "simsun.ttc", "msjh.ttc"],
    }
}

/// Noto first (its file name, in the folders Debian, Fedora and Arch put it in), then the older families distributions carry,
/// then DejaVu Sans for the scripts it covers.
fn linux_candidates(script: Script) -> Vec<PathBuf> {
    const ROOTS: [&str; 2] = ["/usr/share/fonts", "/usr/local/share/fonts"];
    const NOTO_DIRS: [&str; 5] = ["truetype/noto", "noto", "google-noto", "google-noto-vf", "TTF"];
    const CJK_DIRS: [&str; 5] = ["opentype/noto", "noto-cjk", "google-noto-cjk", "google-noto-sans-cjk-fonts", "OTF"];
    const DEJAVU_DIRS: [&str; 4] = ["truetype/dejavu", "dejavu", "dejavu-sans-fonts", "TTF"];
    let noto: &[&str] = match script {
        Script::Hebrew => &["NotoSansHebrew-Regular.ttf"],
        Script::Arabic => &["NotoSansArabic-Regular.ttf", "NotoNaskhArabic-Regular.ttf"],
        Script::Armenian => &["NotoSansArmenian-Regular.ttf"],
        Script::Georgian => &["NotoSansGeorgian-Regular.ttf"],
        Script::Devanagari => &["NotoSansDevanagari-Regular.ttf"],
        Script::Bengali => &["NotoSansBengali-Regular.ttf"],
        Script::Gurmukhi => &["NotoSansGurmukhi-Regular.ttf"],
        Script::Gujarati => &["NotoSansGujarati-Regular.ttf"],
        Script::Oriya => &["NotoSansOriya-Regular.ttf"],
        Script::Tamil => &["NotoSansTamil-Regular.ttf"],
        Script::Telugu => &["NotoSansTelugu-Regular.ttf"],
        Script::Kannada => &["NotoSansKannada-Regular.ttf"],
        Script::Malayalam => &["NotoSansMalayalam-Regular.ttf"],
        Script::Sinhala => &["NotoSansSinhala-Regular.ttf"],
        Script::Thai => &["NotoSansThai-Regular.ttf"],
        Script::Lao => &["NotoSansLao-Regular.ttf"],
        Script::Khmer => &["NotoSansKhmer-Regular.ttf"],
        Script::Myanmar => &["NotoSansMyanmar-Regular.ttf"],
        Script::Ethiopic => &["NotoSansEthiopic-Regular.ttf"],
        Script::Hangul | Script::Kana | Script::Han => &[],
    };
    let mut files: Vec<String> = noto.iter().flat_map(|f| NOTO_DIRS.iter().map(move |d| format!("{d}/{f}"))).collect();
    if matches!(script, Script::Hangul | Script::Kana | Script::Han) {
        for name in ["NotoSansCJK-Regular.ttc", "NotoSansCJKsc-Regular.otf", "NotoSansCJK-VF.otf.ttc"] {
            files.extend(CJK_DIRS.iter().map(|d| format!("{d}/{name}")));
        }
        files.extend(
            [
                "truetype/wqy/wqy-microhei.ttc",
                "wenquanyi/wqy-microhei/wqy-microhei.ttc",
                "wqy-microhei/wqy-microhei.ttc",
                "truetype/wqy/wqy-zenhei.ttc",
                "wqy-zenhei/wqy-zenhei.ttc",
                "truetype/droid/DroidSansFallbackFull.ttf",
                "google-droid-sans-fonts/DroidSansFallbackFull.ttf",
            ]
            .map(str::to_owned),
        );
        if script == Script::Hangul {
            files.extend(["truetype/nanum/NanumGothic.ttf", "nanum/NanumGothic.ttf"].map(str::to_owned));
        }
    }
    if matches!(script, Script::Hebrew | Script::Arabic | Script::Armenian | Script::Georgian | Script::Thai | Script::Lao) {
        files.extend(DEJAVU_DIRS.iter().map(|d| format!("{d}/DejaVuSans.ttf")));
    }
    ROOTS.iter().flat_map(|root| files.iter().map(move |f| Path::new(root).join(f))).collect()
}

/// The `AssetData` folders of the downloaded font assets of macOS, found once. Their names change with each asset version, so
/// they are listed rather than named; at most [`MAX_ASSETS`] per kind are looked at.
#[cfg(not(target_arch = "wasm32"))]
fn macos_font_asset_dirs() -> &'static [PathBuf] {
    static DIRS: std::sync::OnceLock<Vec<PathBuf>> = std::sync::OnceLock::new();
    DIRS.get_or_init(|| {
        if !cfg!(target_os = "macos") {
            return Vec::new();
        }
        let Ok(kinds) = std::fs::read_dir("/System/Library/AssetsV2") else { return Vec::new() };
        let mut dirs = Vec::new();
        for kind in kinds.flatten().filter(|k| k.file_name().to_string_lossy().starts_with("com_apple_MobileAsset_Font")) {
            let Ok(assets) = std::fs::read_dir(kind.path()) else { continue };
            for asset in assets.flatten().take(MAX_ASSETS) {
                let data = asset.path().join("AssetData");
                if data.is_dir() {
                    dirs.push(data);
                }
            }
        }
        dirs
    })
}

#[cfg(target_arch = "wasm32")]
fn macos_font_asset_dirs() -> &'static [PathBuf] {
    &[]
}

/// The Windows Fonts folder: `WINDIR`, then `SystemRoot`, then `C:\Windows`. Reads still check the file kind and size.
fn windows_fonts() -> PathBuf {
    let dir = std::env::var_os("WINDIR").or_else(|| std::env::var_os("SystemRoot")).map_or_else(|| PathBuf::from(r"C:\Windows"), PathBuf::from);
    dir.join("Fonts")
}

#[cfg(test)]
mod tests {
    use super::*;

    const INTER: &[u8] = include_bytes!("../../../assets/fonts/Inter-Regular.ttf");
    #[cfg(not(target_arch = "wasm32"))]
    const JETBRAINS: &[u8] = include_bytes!("../../../assets/fonts/JetBrainsMono-Regular.ttf");

    /// Every code point: no panic, and a script only for the blocks it was given. Latin, Greek, Cyrillic, ASCII and the private use
    /// area stay with the embedded faces (or nobody).
    #[test]
    fn every_code_point_has_at_most_one_script_and_the_covered_ones_none() {
        let mut counted: HashMap<Script, usize> = HashMap::new();
        for cp in 0..=0x10FFFFu32 {
            let Some(c) = char::from_u32(cp) else { continue };
            if let Some(script) = script_of(c) {
                *counted.entry(script).or_default() += 1;
            }
        }
        for script in Script::ALL {
            assert!(counted.get(&script).is_some_and(|n| *n > 0), "{script:?} has no characters");
        }
        for c in ['a', 'Z', '0', 'é', 'ß', 'Ω', 'ж', 'ѝ', '€', '→', '\u{E000}', '\u{F8FF}', '\u{1F600}', '\n', '\u{FEFF}'] {
            assert_eq!(script_of(c), None, "{c:?} (U+{:04X})", u32::from(c));
        }
        // FEFF is the BOM, not an Arabic presentation form.
        assert_eq!(script_of('\u{FEFC}'), Some(Script::Arabic));
    }

    #[test]
    fn each_probe_is_a_letter_of_its_own_script() {
        for script in Script::ALL {
            assert_eq!(script_of(script.probe()), Some(script), "{script:?}");
        }
        for (c, script) in [
            ('中', Script::Han),
            ('、', Script::Han),
            ('Ａ', Script::Han),
            ('𠀀', Script::Han),
            ('ア', Script::Kana),
            ('ｱ', Script::Kana),
            ('ㄱ', Script::Hangul),
            ('ש', Script::Hebrew),
            ('ﷺ', Script::Arabic),
            ('ि', Script::Devanagari),
            ('ქ', Script::Georgian),
            ('ำ', Script::Thai),
        ] {
            assert_eq!(script_of(c), Some(script), "{c:?}");
        }
    }

    /// Candidates are absolute font files on every native platform, for every script, and never come from anything but the fixed
    /// lists; the web has none (it reads no installed fonts), and the fallback is never allowed there.
    #[test]
    fn every_script_has_absolute_font_file_candidates() {
        for script in Script::ALL {
            let list = candidates(script);
            if cfg!(target_arch = "wasm32") {
                assert!(list.is_empty() && !allowed(), "{script:?}");
                continue;
            }
            assert!(!list.is_empty(), "{script:?}");
            for path in list {
                assert!(path.is_absolute(), "{}", path.display());
                assert!(path.extension().is_some_and(|e| e == "ttf" || e == "ttc" || e == "otf"), "{}", path.display());
            }
        }
        for script in Script::ALL {
            assert!(!macos_names(script).is_empty() && !windows_names(script).is_empty() && !linux_candidates(script).is_empty(), "{script:?}");
        }
    }

    /// The CJK collections hold the regional faces apart: the Chinese list leads with the SC face.
    #[test]
    fn the_regional_words_pick_the_face_out_of_a_collection() {
        assert_eq!(Script::Han.region(), &["SC", "GB"]);
        assert_eq!(Script::Kana.region(), &["JP", "Japanese"]);
        assert!(Script::Hebrew.region().is_empty());
    }

    #[test]
    fn broken_missing_and_special_files_are_skipped() {
        assert_eq!(pick_face(b"", '中', &[]), None);
        assert_eq!(pick_face(b"not a font at all", '中', &[]), None);
        assert_eq!(pick_face(&[0u8; 4096], '中', &[]), None);
        // A collection header that claims faces it does not have.
        let mut ttc = b"ttcf\x00\x01\x00\x00\x00\x00\x00\x20".to_vec();
        ttc.extend([0xFFu8; 64]);
        assert_eq!(pick_face(&ttc, '中', &[]), None);
        assert!(read_face(Path::new("definitely/not/here.ttc"), Script::Han).is_none());
        assert!(read_face(&std::env::temp_dir(), Script::Han).is_none(), "a folder is not a font");
        assert!(!maps(b"junk", 0, 'a'));
        assert!(!maps(INTER, 7, 'a'), "no face 7 in a single font");
    }

    #[test]
    fn only_zero_turns_the_kill_switch_on() {
        use std::ffi::OsStr;
        assert!(!switch_allows(Some(OsStr::new("0"))));
        for value in ["1", "", "off", "00", " 0"] {
            assert!(switch_allows(Some(OsStr::new(value))), "{value:?}");
        }
        assert!(switch_allows(None));
    }

    #[cfg(not(target_arch = "wasm32"))] // reads files and font tables, which the web build does not
    #[test]
    fn a_file_over_the_cap_is_not_read() {
        let inter = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../../assets/fonts/Inter-Regular.ttf"));
        assert!(read_file(inter, MAX_BYTES).is_some());
        assert!(read_file(inter, 1024).is_none());
    }

    #[cfg(not(target_arch = "wasm32"))] // reads files and font tables, which the web build does not
    #[test]
    fn one_installed_file_is_read_once_and_shared() {
        let inter = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../../assets/fonts/Inter-Regular.ttf"));
        let first = file_bytes(inter).expect("readable");
        let second = file_bytes(inter).expect("readable");
        assert!(Arc::ptr_eq(&first, &second), "one allocation for the file");
        let missing = Path::new("definitely/not/here.ttc");
        assert!(file_bytes(missing).is_none() && file_bytes(missing).is_none());
    }

    /// A Latin face is refused for every script even though it parses: coverage, not parsing, decides.
    #[cfg(not(target_arch = "wasm32"))] // reads files and font tables, which the web build does not
    #[test]
    fn a_latin_face_is_refused_for_every_script() {
        for script in Script::ALL {
            assert_eq!(pick_face(INTER, script.probe(), script.region()), None, "{script:?}");
        }
        assert_eq!(pick_face(INTER, 'A', &[]).map(|(i, _)| i), Some(0));
    }

    /// The face goes last in the family that asked, centred and moved onto that family's primary baseline, under one name per
    /// script and primary face; the file's bytes are shared, not copied.
    #[cfg(not(target_arch = "wasm32"))] // reads files and font tables, which the web build does not
    #[test]
    fn the_face_is_the_last_fallback_of_the_family_on_its_primary_baseline() {
        let face = Face { path: PathBuf::from("/x.ttf"), index: 0, family: "X".into(), bytes: Arc::new(JETBRAINS.to_vec()) };
        let text = insert_for(Script::Hebrew, &face, &FontFamily::Proportional);
        let code = insert_for(Script::Hebrew, &face, &FontFamily::Monospace);
        let medium = insert_for(Script::Hebrew, &face, &FontFamily::Name("medium".into()));
        assert_eq!((text.name.as_str(), code.name.as_str(), medium.name.as_str()), ("system:Hebrew", "system:Hebrew:mono", "system:Hebrew"));
        for insert in [&text, &code] {
            assert_eq!(insert.data.tweak.fallback_align, FallbackAlign::Center);
            assert_eq!(insert.families.len(), 1);
            assert!(insert.families.iter().all(|f| f.priority == FontPriority::Lowest));
            assert!(std::ptr::eq(insert.data.bytes().as_ptr(), face.bytes.as_ptr()));
        }
        // JetBrains Mono as the fallback of itself needs no move; under Inter it does (their metrics differ a little).
        assert_eq!(code.data.tweak.y_offset_factor, 0.0);
        assert!(text.data.tweak.y_offset_factor.abs() > 0.001, "{}", text.data.tweak.y_offset_factor);
        assert_eq!(text.data.tweak, medium.data.tweak);
    }

    /// The offset puts the centred face's baseline on the primary's, for any metrics; nonsense metrics move nothing.
    #[test]
    fn the_offset_lands_the_centred_face_on_the_primary_baseline() {
        for primary in [(0.97, 1.21), (1.02, 1.32), (0.8, 1.0)] {
            for fallback in [(0.88, 1.0), (1.16, 1.5), (0.5, 0.6), (1.0, 1.32)] {
                let offset = baseline_offset(primary, fallback);
                let baseline = fallback.0 + 0.5 * (primary.1 - fallback.1) + offset;
                assert!((baseline - primary.0).abs() < 1e-5, "{primary:?} {fallback:?}");
            }
        }
        assert_eq!(baseline_offset((1.0, 1.2), (1.0, 1.2)), 0.0);
        assert_eq!(baseline_offset((f32::NAN, 1.0), (1.0, 1.0)), 0.0);
        assert_eq!(baseline_offset((1.0, f32::INFINITY), (1.0, 1.0)), 0.0);
        assert_eq!(baseline_offset((100.0, 1.0), (0.0, 1.0)), 1.0, "clamped");
        assert!(em_metrics(b"junk", 0).is_none());
        // The web build reads no font tables.
        assert_eq!(em_metrics(INTER, 0).is_some_and(|(a, h)| a > 0.5 && h > a), !cfg!(target_arch = "wasm32"));
    }

    /// On this machine, where a candidate exists, the face found maps the script's letters; where none does, nothing is claimed.
    #[test]
    fn an_installed_face_maps_its_script_where_one_exists() {
        for script in Script::ALL {
            let Some(face) = candidates(script).iter().find_map(|p| read_face(p, script)) else {
                eprintln!("no installed font for {script:?} here: skipped");
                continue;
            };
            assert!(maps(&face.bytes, face.index, script.probe()), "{script:?} {}", face.path.display());
        }
    }

    /// Every macOS ships faces for these scripts in its system folders, so the lists must find one (and the regional one in a CJK
    /// collection: a Japanese face for kana, a Chinese one for Han).
    #[cfg(target_os = "macos")]
    #[test]
    fn macos_finds_a_face_for_the_common_scripts() {
        for script in [
            Script::Han,
            Script::Kana,
            Script::Hangul,
            Script::Arabic,
            Script::Hebrew,
            Script::Devanagari,
            Script::Bengali,
            Script::Tamil,
            Script::Thai,
            Script::Armenian,
            Script::Georgian,
        ] {
            let face = candidates(script).iter().find_map(|p| read_face(p, script));
            assert!(face.is_some(), "{script:?}: none of {:?}", macos_names(script));
        }
        let kana = candidates(Script::Kana).iter().find_map(|p| read_face(p, Script::Kana)).map(|f| f.family);
        assert!(kana.as_deref().is_some_and(|f| f.contains("Hiragino") || f.contains("JP")), "{kana:?}");
    }
}

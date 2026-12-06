//! Text in scripts the app's own fonts lack (Chinese, Japanese, Korean, Arabic, Hebrew, Devanagari) is drawn with a font already
//! installed on the machine, found when the editor first draws it. Where the machine has no candidate for a script, that script
//! is skipped with a message (CI runners have few fonts); the document is synthetic.

use egui::{FontFamily, FontId};
use egui_kittest::Harness;
use xmlcraft_ui_egui::XmlCraftApp;
use xmlcraft_ui_egui::system_fonts::{self, Script};

const DOCUMENT: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<greetings>\n  <zh>你好，世界</zh>\n  <ja>こんにちは</ja>\n  <ko>안녕하세요</ko>\n  \
                        <ar>مرحبا بالعالم</ar>\n  <he>שלום עולם</he>\n  <hi>नमस्ते दुनिया</hi>\n</greetings>\n";

const SCRIPTS: [Script; 6] = [Script::Han, Script::Kana, Script::Hangul, Script::Arabic, Script::Hebrew, Script::Devanagari];

/// The app with the synthetic document open and drawn. Missing glyphs draw boxes instead of failing the frame: whether they are
/// missing is what the tests look at.
fn shell() -> Harness<'static, XmlCraftApp> {
    let mut h = Harness::builder().with_size(egui::vec2(1280.0, 800.0)).allow_missing_glyphs().build_eframe(|cc| XmlCraftApp::new(cc));
    h.run_steps(4);
    h.state_mut().session.open(Some("/x/scripts.xml".into()), DOCUMENT.as_bytes(), None).expect("opens");
    h.run_steps(6);
    // The Outline (the text family) is drawn once the analysis, on a worker, has answered: wait for its rows, then draw them.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while h.state().outline_rows().is_empty() {
        assert!(std::time::Instant::now() < deadline, "the Outline was not filled within 10 s");
        std::thread::sleep(std::time::Duration::from_millis(20));
        h.run_steps(1);
    }
    h.run_steps(3);
    h
}

/// The installed face this machine has for `script`, as the fallback chooses it (`None` where it has none). Found without egui.
fn installed(script: Script) -> Option<String> {
    system_fonts::lookup(script).map(|(family, _)| family)
}

/// The fonts this context's text layout asked the fallback for and was given, by name (`system:Han`).
fn discovered(h: &Harness<'static, XmlCraftApp>) -> Vec<String> {
    h.ctx.fonts(|f| f.discovered_fonts().iter().map(|insert| insert.name.clone()).collect())
}

fn has_glyph(h: &Harness<'static, XmlCraftApp>, family: FontFamily, c: char) -> bool {
    h.ctx.fonts_mut(|f| f.has_glyph(&FontId::new(14.0, family), c))
}

/// The face that draws `c` in `family` now: the first face of the family's chain that has it, without asking the fallback. One
/// installed face may cover several scripts (DejaVu Sans or Segoe UI have Arabic and Hebrew): then the face found for the first
/// of them draws the others too, and no face of their own is looked for.
fn drawing_face(h: &Harness<'static, XmlCraftApp>, family: &FontFamily, c: char) -> Option<String> {
    h.ctx.fonts_mut(|f| f.characters(family).get(&c).and_then(|faces| faces.first().cloned()))
}

#[test]
fn drawing_the_document_finds_an_installed_face_for_each_script_and_both_families_then_have_its_letters() {
    if !system_fonts::allowed() {
        eprintln!("XMLCRAFT_SYSTEM_FONTS=0: skipped");
        return;
    }
    let h = shell();
    // What the frames drew asked for: read before anything below asks egui itself.
    let found = discovered(&h);
    // The editor draws in the code family, the Outline in the text family.
    for family in [FontFamily::Monospace, FontFamily::Proportional] {
        for script in SCRIPTS {
            let probe = script.probe();
            match drawing_face(&h, &family, probe) {
                Some(face) if face.starts_with("system:") => {
                    assert!(found.contains(&face), "{family:?} {script:?}: {face} draws {probe:?}, so drawing found it: {found:?}");
                    assert!(has_glyph(&h, family.clone(), probe), "{family:?} {script:?}: {face} has {probe:?}");
                }
                Some(face) => eprintln!("{family:?} {script:?}: the app's own {face} draws {probe:?}"),
                None => {
                    let installed = installed(script);
                    assert!(
                        installed.is_none(),
                        "{family:?} {script:?}: {installed:?} is installed here, yet after drawing the document no face draws {probe:?}: {found:?}"
                    );
                    eprintln!("no installed font for {script:?} on this machine: skipped");
                }
            }
        }
    }
}

/// A row holding fallback letters is as tall as one without, and the letters (as painted: their glyph position plus the offset
/// of the face that draws them) sit on the Latin baseline, in both families: lines in the editor do not jump.
#[test]
fn fallback_letters_sit_on_the_latin_baseline_and_keep_the_row_height() {
    if !system_fonts::allowed() {
        eprintln!("XMLCRAFT_SYSTEM_FONTS=0: skipped");
        return;
    }
    let h = shell();
    for family in [FontFamily::Monospace, FontFamily::Proportional] {
        let font = FontId::new(20.0, family.clone());
        let plain = h.ctx.fonts_mut(|f| f.layout_no_wrap("Hx".to_owned(), font.clone(), egui::Color32::WHITE));
        for script in SCRIPTS {
            let text = format!("H{}x", script.probe());
            let galley = h.ctx.fonts_mut(|f| f.layout_no_wrap(text.clone(), font.clone(), egui::Color32::WHITE));
            let Some(face) = drawing_face(&h, &family, script.probe()).filter(|f| f.starts_with("system:")) else {
                eprintln!("{family:?} {script:?}: no installed font draws it on this machine: skipped");
                continue;
            };
            let offsets: Vec<(String, f32)> =
                h.ctx.fonts(|f| f.discovered_fonts().iter().map(|i| (i.name.clone(), i.data.tweak.y_offset_factor * font.size)).collect());
            let offset = offsets.iter().find(|(n, _)| *n == face).map(|(_, o)| *o);
            let offset = offset.unwrap_or_else(|| panic!("{face} draws {script:?} but was not discovered: {offsets:?}"));
            let row = &galley.rows[0];
            let latin = row.glyphs.iter().find(|g| g.chr == 'H').map(|g| g.pos.y).expect("H");
            let other = row.glyphs.iter().find(|g| g.chr == script.probe()).map(|g| g.pos.y).expect("the letter");
            assert!(
                (other + offset - latin).abs() <= 1.0,
                "{family:?} {script:?} ({face}): the letter's baseline {other} + {offset} is not the Latin one {latin}"
            );
            assert_eq!(galley.size().y, plain.size().y, "{family:?} {script:?}: the row keeps its height");
        }
    }
}

#[test]
fn turning_the_fallback_off_in_preferences_leaves_the_letters_without_a_face_and_on_brings_them_back() {
    if !system_fonts::allowed() {
        eprintln!("XMLCRAFT_SYSTEM_FONTS=0: skipped");
        return;
    }
    let mut h = shell();
    // A script that an installed face draws here (not one the app's own faces have).
    let Some(script) = SCRIPTS.into_iter().find(|s| drawing_face(&h, &FontFamily::Monospace, s.probe()).is_some_and(|f| f.starts_with("system:")))
    else {
        eprintln!("no installed font for any of the scripts on this machine: skipped");
        return;
    };
    assert!(h.state().system_fonts(), "on by default");
    h.state_mut().set_system_fonts(false);
    h.run_steps(3);
    assert!(!has_glyph(&h, FontFamily::Monospace, script.probe()), "{script:?} has no face with the fallback off");
    assert!(discovered(&h).is_empty(), "nothing is looked for while it is off");
    h.state_mut().set_system_fonts(true);
    h.run_steps(3);
    assert!(has_glyph(&h, FontFamily::Monospace, script.probe()), "{script:?} is drawn again");
}

#[test]
fn the_switch_in_preferences_turns_the_fallback_off_and_on() {
    use egui_kittest::kittest::Queryable;
    let mut h = shell();
    assert!(h.state_mut().execute("app.preferences"));
    h.run_steps(3);
    if !system_fonts::allowed() {
        assert!(h.query_by_label_contains("XMLCRAFT_SYSTEM_FONTS=0").is_some());
        return;
    }
    h.get_by_label("Use installed fonts").click();
    h.run_steps(2);
    assert!(!h.state().system_fonts());
    h.get_by_label("Use installed fonts").click();
    h.run_steps(2);
    assert!(h.state().system_fonts());
}

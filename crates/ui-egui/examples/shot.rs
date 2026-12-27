//! Headless screenshot of the real XmlCraft shell (egui_kittest + wgpu, no window needed).
//!
//! ```text
//! cargo run -p xmlcraft-ui-egui --example shot -- out.png [--size 1440x900] [--scale 2] [--theme light|dark|system]
//!     [--tabs a.xml,b.xml] [--active 0] [--width 1200] [--open FILE.xml [--find TEXT] [--goto LINE:COL] [--command ID]...]
//!     [--panes outline,entry_helpers,problems,search] [--right entry_helpers] [--search TEXT [--search-in DIR]]
//!     [--activate problems] [--project DIR] [--also FILE]... [--type LABEL=TEXT]... [--click LABEL]... [--right-click LABEL]... [--hover LINE:COL] [--rest LABEL] [--wait TEXT [--wait-secs N]] [--wait-before TEXT]...
//! ```
//! `--bookmarks 3,8` bookmarks those lines (from 1) of the `--open` file before the commands run.
//! `--pick PATH` (repeatable) is what the first file panel a command opens answers with (no panel is shown).
//! `--activate PANEL` makes that panel the shown tab of its group; `--click LABEL` (repeatable) clicks the widget with that accessible
//! name once everything else is done (`--click "Collapse book b1"` collapses a row of the Outline), and `--right-click LABEL` opens its
//! menu (the two run in the order given). `--until LABEL::TEXT` (repeatable, after
//! the waits) clicks the first widget whose name contains LABEL until a label contains TEXT (stepping a debugger to a place).
//! `--caret TEXT` puts the caret, once all of that is done, after the first character of TEXT in the document then shown (a result
//! that a click made), or else in the first open document that has TEXT, which is then shown.
//! `--also FILE` (repeatable) opens another file before `--open` (which stays in front). `--type LABEL=TEXT` types TEXT into the field with
//! that accessible name, `--wait TEXT` waits (ten seconds at most, `--wait-secs N` for longer work such as the rules of an invoice) until a label contains TEXT; both run around the clicks. `--wait-before TEXT` waits the same way before the typing and the clicks (for a control that appears once a worker has answered).
//! `--panes` shows exactly the panels named (the others are hidden), `--right` moves the panels named to a dock on the right edge.
//! `--search TEXT` runs Find in Files for TEXT in the folder of the `--open` file (or the working directory) and waits for the hits.
//! `--search-in DIR` searches DIR instead, as typed (`.` keeps the machine's paths out of the picture).
//! `--project DIR` opens DIR as the project folder before any file is opened (use a synthetic folder).
//! `--width N` downscales the image to N pixels wide (README screenshots). `--tabs` shows sample document tabs (the engine's
//! documents replace them with milestone M1.12). `--open` reads a real file from disk and opens it (use a synthetic one), and `--find`,
//! which needs `--open`, opens the find bar with that text; `--goto`, also with `--open`, puts the caret at a line and column (from 1), and `--command`, also with `--open` (repeatable), runs registered commands (`edit.fold_all`) in order once the file has been analysed. Only synthetic names and files are ever shown.

use std::time::Duration;

use egui_kittest::Harness;
use xmlcraft_ui_egui::theme::ThemePreference;
use xmlcraft_ui_egui::{Network, Panel, TabInfo, XmlCraftApp};

/// A web that is never asked: the pictures show the app online, as a person normally has it, and the documents they are made from name
/// schemas that are files.
struct NoWeb;

impl xmlcraft_resolve::Fetcher for NoWeb {
    fn fetch(
        &self,
        _: &str,
        _: &xmlcraft_resolve::Conditions,
        _: &xmlcraft_resolve::FetchLimits,
    ) -> Result<xmlcraft_resolve::FetchOutcome, xmlcraft_resolve::FetchError> {
        Err(xmlcraft_resolve::FetchError::Network("this picture is made without the web".to_owned()))
    }
}

/// `outline,entry_helpers,problems` as panels (any panel by its key).
fn panels(list: &str) -> Result<Vec<Panel>, String> {
    list.split(',').filter(|n| !n.is_empty()).map(|n| Panel::from_name(n).ok_or(format!("unknown panel {n:?}"))).collect()
}

fn main() -> Result<(), String> {
    let mut args = std::env::args().skip(1);
    let out = args.next().ok_or(
        "usage: shot <out.png> [--size WxH] [--scale N] [--theme light|dark|system] [--tabs a,b] [--active N] [--width N] [--open FILE [--find TEXT] [--goto LINE:COL] [--command ID]]",
    )?;
    let (mut size, mut scale) = (egui::vec2(1440.0, 900.0), 2.0f32);
    let (mut width, mut theme, mut tabs, mut active): (Option<u32>, Option<ThemePreference>, Vec<TabInfo>, Option<usize>) =
        (None, None, Vec::new(), None);
    let mut open: Option<std::path::PathBuf> = None;
    let mut find: Option<String> = None;
    let mut goto: Option<(usize, usize)> = None;
    let mut commands: Vec<String> = Vec::new();
    let mut picks: Vec<std::path::PathBuf> = Vec::new();
    let mut bookmarks: Vec<usize> = Vec::new();
    let mut panes: Option<Vec<Panel>> = None;
    let mut right: Vec<Panel> = Vec::new();
    let mut search: Option<String> = None;
    let mut search_in: Option<String> = None;
    let mut activate: Vec<Panel> = Vec::new();
    // What is clicked, in order: the accessible name, and whether with the right button.
    let mut clicks: Vec<(String, bool)> = Vec::new();
    let mut hover: Option<(usize, usize)> = None;
    let mut rest: Option<String> = None;
    let mut also: Vec<std::path::PathBuf> = Vec::new();
    let mut project: Option<std::path::PathBuf> = None;
    let mut types: Vec<(String, String)> = Vec::new();
    let mut waits: Vec<String> = Vec::new();
    let mut waits_before: Vec<String> = Vec::new();
    let mut wait_secs: u64 = 10;
    let mut untils: Vec<(String, String)> = Vec::new();
    let mut caret: Option<String> = None;
    while let Some(a) = args.next() {
        match a.strip_prefix("--") {
            Some("size") => {
                let v = args.next().unwrap_or_default();
                let (w, h) = v.split_once('x').ok_or("--size WxH")?;
                size = egui::vec2(w.parse().map_err(|_| "bad width")?, h.parse().map_err(|_| "bad height")?);
            }
            Some("open") => open = Some(args.next().ok_or("--open needs a file")?.into()),
            Some("find") => find = Some(args.next().ok_or("--find needs the text to look for")?),
            Some("panes") => panes = Some(panels(&args.next().unwrap_or_default())?),
            Some("right") => right = panels(&args.next().ok_or("--right needs panels")?)?,
            Some("command") => commands.push(args.next().ok_or("--command needs a command id")?),
            Some("pick") => picks.push(args.next().ok_or("--pick needs a path")?.into()),
            Some("bookmarks") => {
                for line in args.next().ok_or("--bookmarks needs lines")?.split(',') {
                    bookmarks.push(line.trim().parse().map_err(|_| format!("--bookmarks: {line:?} is not a line number"))?);
                }
            }
            Some("search") => search = Some(args.next().ok_or("--search needs the text to look for")?),
            Some("activate") => activate = panels(&args.next().ok_or("--activate needs panels")?)?,
            Some("also") => also.push(args.next().ok_or("--also needs a file")?.into()),
            Some("project") => project = Some(args.next().ok_or("--project needs a folder")?.into()),
            Some("type") => {
                let v = args.next().ok_or("--type needs LABEL=TEXT")?;
                let (label, text) = v.split_once('=').ok_or("--type LABEL=TEXT")?;
                types.push((label.to_owned(), text.to_owned()));
            }
            Some("wait") => waits.push(args.next().ok_or("--wait needs the text of a label")?),
            Some("wait-before") => waits_before.push(args.next().ok_or("--wait-before needs the text of a label")?),
            Some("wait-secs") => wait_secs = args.next().and_then(|v| v.parse().ok()).ok_or("bad --wait-secs")?,
            Some("until") => {
                let v = args.next().ok_or("--until needs LABEL::TEXT")?;
                let (label, text) = v.split_once("::").ok_or("--until LABEL::TEXT")?;
                untils.push((label.to_owned(), text.to_owned()));
            }
            Some("click") => clicks.push((args.next().ok_or("--click needs an accessible name")?, false)),
            Some("right-click") => clicks.push((args.next().ok_or("--right-click needs an accessible name")?, true)),
            Some("rest") => rest = Some(args.next().ok_or("--rest needs an accessible name")?),
            Some("hover") => {
                let v = args.next().unwrap_or_default();
                let (line, column) = v.split_once(':').ok_or("--hover LINE:COL")?;
                let place = (line.parse::<usize>().map_err(|_| "bad line")?, column.parse::<usize>().map_err(|_| "bad column")?);
                if place.0 == 0 || place.1 == 0 {
                    return Err("--hover counts lines and columns from 1".into());
                }
                hover = Some(place);
            }
            Some("search-in") => search_in = Some(args.next().ok_or("--search-in needs a folder")?),
            Some("caret") => caret = Some(args.next().ok_or("--caret needs a text of the document")?),
            Some("goto") => {
                let v = args.next().unwrap_or_default();
                let (line, column) = v.split_once(':').ok_or("--goto LINE:COL")?;
                let (line, column): (usize, usize) = (line.parse().map_err(|_| "bad line")?, column.parse().map_err(|_| "bad column")?);
                if line == 0 || column == 0 {
                    return Err("--goto counts lines and columns from 1".into());
                }
                goto = Some((line, column));
            }
            Some("scale") => scale = args.next().and_then(|v| v.parse().ok()).ok_or("bad --scale")?,
            Some("width") => width = Some(args.next().and_then(|v| v.parse().ok()).ok_or("bad --width")?),
            Some("active") => active = Some(args.next().and_then(|v| v.parse().ok()).ok_or("bad --active")?),
            Some("tabs") => {
                // A trailing `*` marks a tab with unsaved changes.
                tabs = args
                    .next()
                    .unwrap_or_default()
                    .split(',')
                    .filter(|n| !n.is_empty())
                    .map(|n| TabInfo { name: n.trim_end_matches('*').to_owned(), dirty: n.ends_with('*') })
                    .collect();
            }
            Some("theme") => {
                theme = Some(match args.next().as_deref() {
                    Some("light") => ThemePreference::Light,
                    Some("dark") => ThemePreference::Dark,
                    Some("system") => ThemePreference::System,
                    other => return Err(format!("--theme light|dark|system, not {other:?}")),
                });
            }
            _ => return Err(format!("unexpected argument {a}")),
        }
    }
    if (find.is_some() || goto.is_some() || !commands.is_empty()) && open.is_none() {
        return Err("--find, --goto and --command need --open FILE: they work on that file".into());
    }
    let mut harness = Harness::builder().with_size(size).with_pixels_per_point(scale).build_eframe(move |cc| {
        let network = Network::new(Some(std::sync::Arc::new(NoWeb)), None, std::sync::Arc::new(xmlcraft_resolve::FixedClock(0)));
        let mut app = XmlCraftApp::with_network(cc, network);
        if let Some(theme) = theme {
            app.theme_preference = theme;
        }
        // The document index of each tab named: a repeated name is the same document (the session opens a file once), so `--active N`
        // goes through this list rather than counting tabs.
        let mut documents: Vec<Option<usize>> = Vec::new();
        for tab in &tabs {
            let opened = app.session.open(Some(std::path::PathBuf::from(&tab.name)), b"", None).ok();
            if opened.is_some()
                && tab.dirty
                && let Some(doc) = app.session.active_document_mut()
            {
                doc.editor_mut().type_text(" ");
            }
            documents.push(opened);
        }
        app.session.set_active(active.and_then(|i| documents.get(i).copied().flatten()));
        app
    });
    // Let fonts install and layout settle; hover and press washes ease for a moment.
    harness.run_steps(8);
    if let Some(folder) = &project {
        if !harness.state_mut().open_project_folder(folder) {
            return Err(format!("could not open the folder {}", folder.display()));
        }
        harness.run_steps(4);
    }
    for path in &also {
        if !harness.state_mut().open_path(path) {
            return Err(format!("could not open {}", path.display()));
        }
        harness.run_steps(6);
    }
    if let Some(path) = &open {
        use egui_kittest::kittest::Queryable;
        if !harness.state_mut().open_path(path) {
            return Err(format!("could not open {}", path.display()));
        }
        harness.run_steps(6);
        if let Some((line, column)) = goto
            && let Some(doc) = harness.state_mut().session.active_document_mut()
        {
            let at = doc.editor().buffer().offset_of(xmlcraft_text::Position { line: line.saturating_sub(1), col: column.saturating_sub(1) });
            doc.editor_mut().place_caret(at, false);
        }
        if let Some(query) = &find {
            harness.state_mut().execute("edit.find");
            harness.run_steps(3);
            harness.get_by_label("Find").type_text(query);
            harness.run_steps(4);
        }
        // The analysis runs on another thread: wait until the problems of the file are in (five seconds at most).
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while harness.state().problems().is_none() && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
            harness.run_steps(1);
        }
        if !commands.is_empty() && harness.state().problems().is_none() {
            return Err("the analysis of the file did not arrive in five seconds: a command that needs it would not have run".into());
        }
        harness.run_steps(4);
        if let Some(doc) = harness.state_mut().session.active_document_mut() {
            for line in &bookmarks {
                doc.editor_mut().add_bookmark(line.saturating_sub(1)).map_err(|e| e.to_string())?;
            }
        }
        if !picks.is_empty() {
            harness.state_mut().pick_override = Some(picks);
        }
        for id in &commands {
            if !harness.state_mut().execute(id) {
                return Err(format!("the command {id} is not known or not enabled"));
            }
            harness.run_steps(4);
        }
    }
    if let Some(shown) = &panes {
        for panel in Panel::tools() {
            harness.state_mut().set_panel_visible(panel, shown.contains(&panel));
        }
    }
    for panel in right {
        let to = craft_ui::docking::Target::NewDock { side: craft_ui::docking::Side::End };
        let action = match harness.state().panel_place(panel) {
            // A second panel joins the right dock as a new group below the first.
            Some(xmlcraft_ui_egui::Place::Right) => continue,
            _ => craft_ui::docking::Action::MovePanel { panel, to },
        };
        harness.state_mut().apply_layout(vec![action])?;
    }
    harness.run_steps(4);
    if let Some(text) = &search {
        use egui_kittest::kittest::Queryable;
        if !harness.state_mut().execute("edit.find_in_files") {
            return Err("Find in Files did not run".into());
        }
        harness.run_steps(3);
        if let Some(folder) = &search_in {
            // A folder as typed (`.`), so the picture shows no path of the machine it was made on.
            harness.get_by_label("The folder to search").focus();
            harness.run_steps(1);
            harness.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
            harness.get_by_label("The folder to search").type_text(folder);
            harness.run_steps(1);
            harness.get_by_label("What to find").focus();
        }
        harness.get_by_label("What to find").type_text(text);
        harness.run_steps(2);
        harness.key_press(egui::Key::Enter);
        // The search runs on another thread: wait for its summary (ten seconds at most).
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while harness.query_by_label_contains("files searched").is_none() {
            if std::time::Instant::now() > deadline {
                return Err("the search did not finish in ten seconds".into());
            }
            std::thread::sleep(Duration::from_millis(20));
            harness.run_steps(1);
        }
        // The pointer is put away from the hits, and the keyboard taken from the field, so the picture has no hover or caret.
        harness.hover_at(egui::pos2(1.0, 1.0));
        harness.run_steps(2);
    }
    for panel in activate {
        harness.state_mut().apply_layout(vec![craft_ui::docking::Action::Activate { panel }])?;
        harness.run_steps(2);
    }
    let wait = |harness: &mut Harness<'_, XmlCraftApp>, text: &str| -> Result<(), String> {
        use egui_kittest::kittest::Queryable;
        let deadline = std::time::Instant::now() + Duration::from_secs(wait_secs);
        while harness.query_all_by_label_contains(text).next().is_none() {
            if std::time::Instant::now() > deadline {
                return Err(format!("nothing labelled {text:?} appeared in {wait_secs} seconds"));
            }
            std::thread::sleep(Duration::from_millis(20));
            harness.run_steps(1);
        }
        harness.run_steps(3);
        Ok(())
    };
    for text in &waits_before {
        wait(&mut harness, text)?;
    }
    for (label, text) in &types {
        use egui_kittest::kittest::Queryable;
        harness.get_by_label(label).focus();
        harness.run_steps(2);
        harness.get_by_label(label).type_text(text);
        harness.run_steps(2);
    }
    for (label, secondary) in &clicks {
        use egui_kittest::kittest::Queryable;
        harness.run_steps(2);
        if *secondary {
            harness.get_by_label(label).click_secondary();
        } else {
            harness.get_by_label(label).click();
        }
        harness.run_steps(3);
    }
    for text in &waits {
        wait(&mut harness, text)?;
    }
    // `--until`: click the first widget whose name contains LABEL until a label contains TEXT (each click waits for the app to answer).
    for (label, text) in &untils {
        use egui_kittest::kittest::Queryable;
        let deadline = std::time::Instant::now() + Duration::from_secs(wait_secs);
        while harness.query_all_by_label_contains(text).next().is_none() {
            if std::time::Instant::now() > deadline {
                return Err(format!("nothing labelled {text:?} appeared in {wait_secs} seconds of clicking {label:?}"));
            }
            if let Some(node) = harness.query_all_by_label_contains(label).next() {
                node.click();
            }
            for _ in 0..10 {
                std::thread::sleep(Duration::from_millis(15));
                harness.run_steps(1);
            }
        }
        harness.run_steps(3);
    }
    if !clicks.is_empty() || !types.is_empty() || !waits.is_empty() || !untils.is_empty() || !waits_before.is_empty() {
        harness.hover_at(egui::pos2(1.0, 1.0));
    }
    if let Some(text) = &caret {
        let session = &mut harness.state_mut().session;
        let has = |d: &xmlcraft_engine::Document| d.editor().text().contains(text.as_str());
        if !session.active_document().is_some_and(has)
            && let Some(index) = session.documents().iter().position(has)
        {
            session.set_active(Some(index));
        }
        // (Frames first, so that the app has seen where the caret was.)
        harness.run_steps(4);
        let Some(doc) = harness.state_mut().session.active_document_mut() else { return Err("--caret: no document is shown".into()) };
        let Some(at) = doc.editor().text().find(text.as_str()) else { return Err(format!("--caret: {text:?} is not in the document")) };
        let at = at + text.chars().next().map_or(0, char::len_utf8);
        doc.editor_mut().set_selection(at, at);
        harness.run_steps(6);
    }
    std::thread::sleep(Duration::from_millis(250));
    harness.run_steps(4);
    // `--hover`: the pointer rests on a character of the first screen of the editor, until its tip is up.
    if let Some((line, column)) = hover {
        let geometry = harness.state().editor_geometry().ok_or("--hover: no editor is drawn")?;
        let at = egui::pos2(
            geometry.text_x + geometry.column_width * (column as f32 - 0.5),
            geometry.origin.y + geometry.row_height * (line as f32 - 0.5),
        );
        harness.hover_at(at);
        for _ in 0..60 {
            std::thread::sleep(Duration::from_millis(20));
            harness.run_steps(1);
        }
    }
    // `--rest`: the pointer rests on a named control, until its tip is up.
    if let Some(label) = &rest {
        use egui_kittest::kittest::Queryable;
        // (The last of that name: a panel below another lists what the one above names too.)
        let found = harness.query_all_by_label(label).last().map(|node| node.rect().center());
        let at = found.ok_or_else(|| format!("--rest: nothing is named {label:?}"))?;
        harness.hover_at(at);
        for _ in 0..60 {
            std::thread::sleep(Duration::from_millis(20));
            harness.run_steps(1);
        }
    }
    let mut image = harness.render()?;
    if let Some(w) = width.filter(|w| *w < image.width()) {
        let h = (f64::from(image.height()) * f64::from(w) / f64::from(image.width())).round() as u32;
        image = image::imageops::resize(&image, w, h, image::imageops::FilterType::Lanczos3);
    }
    image.save(&out).map_err(|e| e.to_string())?;
    eprintln!("shot: wrote {out} ({}×{})", image.width(), image.height());
    Ok(())
}

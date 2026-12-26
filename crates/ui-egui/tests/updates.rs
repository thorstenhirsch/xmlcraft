//! Help ▸ Check for Updates in the real shell, with a stand-in for GitHub (nothing goes to the real one): nothing is asked until it is
//! chosen, and the window says what came back.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use xmlcraft_resolve::{Conditions, FetchError, FetchLimits, FetchOutcome, Fetched, FixedClock, MemoryCache};
use xmlcraft_ui_egui::{Network, XmlCraftApp};

struct GitHub {
    asked: Mutex<Vec<String>>,
    answer: Result<String, FetchError>,
}

impl xmlcraft_resolve::Fetcher for GitHub {
    fn fetch(&self, url: &str, _: &Conditions, _: &FetchLimits) -> Result<FetchOutcome, FetchError> {
        self.asked.lock().expect("lock").push(url.to_owned());
        let body = self.answer.clone()?.into_bytes();
        Ok(FetchOutcome::Fresh(Fetched { body, final_url: url.to_owned(), etag: None, last_modified: None }))
    }
}

fn shell(answer: Result<String, FetchError>) -> (Arc<GitHub>, Harness<'static, XmlCraftApp>) {
    let github = Arc::new(GitHub { asked: Mutex::new(Vec::new()), answer });
    let network = Network::new(Some(github.clone()), Some(Arc::new(MemoryCache::new())), Arc::new(FixedClock(1_000)));
    let mut h = Harness::builder().with_size(egui::vec2(1280.0, 800.0)).build_eframe(move |cc| XmlCraftApp::with_network(cc, network.clone()));
    h.run_steps(4);
    (github, h)
}

/// Run frames until something on the screen says `text`.
fn wait_for(h: &mut Harness<'static, XmlCraftApp>, text: &str) {
    let started = Instant::now();
    while h.query_by_label_contains(text).is_none() {
        assert!(started.elapsed() < Duration::from_secs(10), "waiting for {text}");
        h.run_steps(1);
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn release(tag: &str) -> Result<String, FetchError> {
    Ok(format!(r#"{{"tag_name": "{tag}"}}"#))
}

#[test]
fn a_newer_release_is_announced_and_its_page_is_opened_on_request_only() {
    let (github, mut h) = shell(release("v99.0.0"));
    assert!(github.asked.lock().expect("lock").is_empty(), "starting asks nobody");
    assert!(h.state_mut().execute("help.check_updates"));
    wait_for(&mut h, "XmlCraft 99.0.0 is available.");
    assert_eq!(*github.asked.lock().expect("lock"), [xmlcraft_engine::update::LATEST_RELEASE_API]);
    h.get_by_label("Open Release Page").click_accesskit();
    h.step();
    let opened: Vec<String> = h
        .output()
        .platform_output
        .commands
        .iter()
        .filter_map(|c| match c {
            egui::OutputCommand::OpenUrl(open) => Some(open.url.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(opened, [xmlcraft_engine::update::RELEASES_PAGE]);
    h.run_steps(3);
    assert!(h.query_by_label_contains("is available").is_none(), "the window closed");
}

#[test]
fn being_up_to_date_and_not_getting_an_answer_are_said_too() {
    let (_, mut h) = shell(release(&format!("v{}", xmlcraft_ui_egui::VERSION)));
    assert!(h.state_mut().execute("help.check_updates"));
    wait_for(&mut h, "is the newest version.");
    assert!(h.query_by_label("Open Release Page").is_none());

    let (_, mut h) = shell(Err(FetchError::Status(403)));
    assert!(h.state_mut().execute("help.check_updates"));
    wait_for(&mut h, "try again later");
}

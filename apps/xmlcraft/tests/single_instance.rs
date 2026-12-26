//! The program itself, started with a file while a window takes files: it hands the file over and ends without opening a window. The
//! window is played by the test, which holds the lock the way the app does.
//!
//! Unix only: there the app's folders follow `HOME` and `XDG_DATA_HOME`, so that nothing of the person running the test is touched.
#![cfg(unix)]

use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use xmlcraft_platform::instance::{self, Launch};

/// Where the app keeps the lock, for a home folder that is `home`.
fn instance_dir(home: &Path) -> std::path::PathBuf {
    if cfg!(target_os = "macos") { home.join("Library/Application Support/XmlCraft/instance") } else { home.join("data/xmlcraft/instance") }
}

#[test]
fn a_second_launch_hands_its_file_to_the_open_window_and_ends() {
    let home = tempfile::tempdir().expect("temp dir");
    let work = tempfile::tempdir().expect("temp dir");
    let work = work.path().canonicalize().expect("work folder");
    let Launch::Open(first) = instance::launch(&instance_dir(home.path()), &[], Duration::ZERO).expect("first launch") else {
        panic!("a launch without files opens a window");
    };
    assert!(first.takes_files());
    let watch = first.watch(|| {});

    let mut second = Command::new(env!("CARGO_BIN_EXE_xmlcraft"))
        .arg("orders.xml")
        .current_dir(&work)
        .env("HOME", home.path())
        .env("XDG_DATA_HOME", home.path().join("data"))
        .env("XMLCRAFT_LOG_FILE", home.path().join("xmlcraft.log"))
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("starts");

    let started = Instant::now();
    let mut taken = None;
    while started.elapsed() < Duration::from_secs(30) && second.try_wait().is_ok_and(|status| status.is_none()) {
        if let Some(request) = watch.arrived().into_iter().next() {
            taken = request.take();
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    // A launch that is still running is stopped (which its status then shows), and every one is waited for.
    let _ = second.kill();
    let status = second.wait().expect("wait");
    assert_eq!(taken, Some(vec![work.join("orders.xml")]), "the window is given the file with its full name");
    assert!(status.success(), "and the second launch ends by itself: {status:?}");
}

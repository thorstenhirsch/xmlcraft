//! The program itself, started with arguments that are not UTF-8 (a Linux file name can be anything): it says what is wrong instead of
//! panicking on the way in.
#![cfg(unix)]

use std::ffi::OsString;
use std::os::unix::ffi::OsStringExt as _;
use std::process::Command;

fn run(args: &[&[u8]]) -> (Option<i32>, String) {
    let home = tempfile::tempdir().expect("temp dir");
    let output = Command::new(env!("CARGO_BIN_EXE_xmlcraft-cli"))
        .args(args.iter().map(|a| OsString::from_vec(a.to_vec())))
        .env("HOME", home.path())
        .current_dir(home.path())
        .output()
        .expect("starts");
    (output.status.code(), String::from_utf8_lossy(&output.stderr).into_owned())
}

#[test]
fn an_argument_that_is_not_utf_8_gets_a_message_not_a_panic() {
    let (code, err) = run(&[b"check", b"bad-\xff.xml"]);
    assert_eq!(code, Some(1), "{err}");
    assert!(err.contains("not valid UTF-8"), "{err}");
    let (code, err) = run(&[b"run", b"\xff"]);
    assert_eq!(code, Some(2), "{err}");
    assert!(err.contains("the tool name is not valid UTF-8"), "{err}");
}

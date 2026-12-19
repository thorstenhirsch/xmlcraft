//! The program itself, started with a file name that is not UTF-8 (a Linux file name can be anything): it reads the command line instead
//! of panicking on the way in. (`--version` ends it before a window is opened.)
#![cfg(unix)]

use std::ffi::OsString;
use std::os::unix::ffi::OsStringExt as _;
use std::process::Command;

#[test]
fn a_file_name_that_is_not_utf_8_does_not_stop_the_program_at_its_command_line() {
    let home = tempfile::tempdir().expect("temp dir");
    let output = Command::new(env!("CARGO_BIN_EXE_xmlcraft"))
        .arg(OsString::from_vec(b"bad-\xff.xml".to_vec()))
        .arg("--version")
        // Nothing of the person running the test is read or written.
        .env("HOME", home.path())
        .env("XDG_DATA_HOME", home.path().join("data"))
        .env("XMLCRAFT_LOG_FILE", home.path().join("xmlcraft.log"))
        .output()
        .expect("starts");
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), concat!("xmlcraft ", env!("CARGO_PKG_VERSION")));
}

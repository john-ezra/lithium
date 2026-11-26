//! A panic's message is formatted from whatever the program had in hand, so once a program has called
//! `log_panics_by_place_only`, its panics are logged by where they happened and never by their message.

use std::process::Command;

/// Set for the copy of this test that panics.
const PANICKING: &str = "NULLCODE_TEST_PANICKING";

#[test]
fn a_panic_is_logged_by_where_it_happened_never_by_its_message() {
    if std::env::var_os(PANICKING).is_some() {
        nullcode_protocol::log_panics_by_place_only("tester");
        let read = String::from("MARKER-7Q");
        panic!("could not handle {read}");
    }

    let output = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "a_panic_is_logged_by_where_it_happened_never_by_its_message", "--nocapture"])
        .env(PANICKING, "1")
        .output()
        .unwrap();

    let (stdout, stderr) = (String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
    assert!(!output.status.success(), "the copy did not panic:\n{stdout}");
    assert!(!stdout.contains("MARKER") && !stderr.contains("MARKER"), "the panic's message was logged:\n{stderr}");
    assert!(stderr.contains("tester: ") && stderr.contains(file!()), "the log does not say where:\n{stderr}");
}

#![cfg(windows)]

use lithium_protocol::program_in;

#[test]
fn a_program_is_found_with_or_without_its_extension() {
    let folder = std::env::temp_dir().join(format!("lithium-programs-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    for file in ["node.cmd", "notes.txt"] {
        std::fs::write(folder.join(file), "").unwrap();
    }
    let found = ["node", "node.CMD", "notes.txt"].map(|name| program_in(&folder, name).is_some());
    std::fs::remove_dir_all(&folder).unwrap();
    assert_eq!(found, [true, true, false]);
}

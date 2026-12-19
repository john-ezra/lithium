//! A relative `LITHIUM_OPENTUI_LIBRARY_DIR` is taken from the program's folder, which the loader finds with every link
//! in the program's path resolved.
//! Windows has no rpath and looks for a DLL beside the program first, so the library is copied there.

use std::path::Path;

fn main() {
    const FOLDER: &str = "LITHIUM_OPENTUI_LIBRARY_DIR";
    println!("cargo:rerun-if-env-changed={FOLDER}");
    let Ok(folder) = std::env::var(FOLDER) else {
        panic!("{FOLDER} is not set; the repository's .cargo/config.toml sets it, for a build run in the repository");
    };
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let library = Path::new(&folder).join("opentui.dll");
        println!("cargo:rerun-if-changed={}", library.display());
        let out = std::path::PathBuf::from(std::env::var("OUT_DIR").expect("Cargo sets OUT_DIR"));
        let beside = out.ancestors().nth(3).expect("OUT_DIR is in the profile's folder").join("opentui.dll");
        // A running interface holds its copy, which is left as it is when it is the same.
        if std::fs::read(&beside).ok() != Some(std::fs::read(&library).expect("OpenTUI's library is in the folder")) {
            std::fs::copy(&library, &beside).expect("OpenTUI's library is copied beside the program");
        }
        return;
    }
    let folder = if Path::new(&folder).is_relative() {
        let origin = match std::env::var("CARGO_CFG_TARGET_OS").as_deref() {
            Ok("macos") => "@loader_path",
            _ => "$ORIGIN",
        };
        format!("{origin}/{folder}")
    } else {
        folder
    };
    println!("cargo:rustc-link-arg=-Wl,-rpath,{folder}");
}

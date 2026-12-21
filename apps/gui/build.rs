//! The app finds OpenTUI's library, which its terminals' emulator is in, where the terminal interface finds it: in the
//! folder `LITHIUM_OPENTUI_LIBRARY_DIR` names, which the repository's `.cargo/config.toml` sets for a build in the
//! repository. A relative folder is taken from the program's own, which the loader finds with every link in the
//! program's path resolved.

use std::path::Path;

fn main() {
    const FOLDER: &str = "LITHIUM_OPENTUI_LIBRARY_DIR";
    println!("cargo:rerun-if-env-changed={FOLDER}");
    let Ok(folder) = std::env::var(FOLDER) else {
        panic!("{FOLDER} is not set; the repository's .cargo/config.toml sets it, for a build run in the repository");
    };
    let folder = match Path::new(&folder).is_relative() {
        true if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") => format!("@loader_path/{folder}"),
        true => format!("$ORIGIN/{folder}"),
        false => folder,
    };
    println!("cargo:rustc-link-arg=-Wl,-rpath,{folder}");
}

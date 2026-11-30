//! Has the interface find OpenTUI's shared library, as it starts, in the folder `LITHIUM_OPENTUI_LIBRARY_DIR`
//! names: an absolute folder as it is, and a relative one from the folder the program is in, which the loader takes
//! with every link in the program's path resolved.

use std::path::Path;

fn main() {
    const FOLDER: &str = "LITHIUM_OPENTUI_LIBRARY_DIR";
    println!("cargo:rerun-if-env-changed={FOLDER}");
    let Ok(folder) = std::env::var(FOLDER) else {
        panic!("{FOLDER} is not set; the repository's .cargo/config.toml sets it, for a build run in the repository");
    };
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

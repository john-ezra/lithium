//! The app finds OpenTUI's library, which its terminals' emulator is in, where the terminal interface finds it: in the
//! folder `LITHIUM_OPENTUI_LIBRARY_DIR` names, which the repository's `.cargo/config.toml` sets for a build in the
//! repository. A relative folder is taken from the program's own, which the loader finds with every link in the
//! program's path resolved.
//!
//! The app's icons are Lucide's, whose files the kit's assets crate carries and names the folder of to what depends on
//! it. That folder is passed on as `LITHIUM_LUCIDE_DIR`, for `src/parts/icons.rs` to take the files it names from.

use std::path::Path;

fn main() {
    const ICONS: &str = "DEP_GPUI_KIT_DEFAULT_ICONS_ICONS_DIR";
    println!("cargo:rerun-if-env-changed={ICONS}");
    let Ok(icons) = std::env::var(ICONS) else {
        panic!("{ICONS} is not set; gpui-kit-assets sets it for a crate that depends on it directly");
    };
    println!("cargo:rustc-env=LITHIUM_LUCIDE_DIR={icons}");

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

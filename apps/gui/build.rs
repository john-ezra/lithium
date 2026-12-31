//! The app finds OpenTUI's library, which its terminals' emulator is in, where the terminal interface finds it: in the
//! folder `LITHIUM_OPENTUI_LIBRARY_DIR` names, which the repository's `.cargo/config.toml` sets for a build in the
//! repository. A relative folder is taken from the program's own, which the loader finds with every link in the
//! program's path resolved.
//!
//! The app's icons are Lucide's, whose files the kit's assets crate carries and names the folder of to what depends on
//! it. That folder is passed on as `LITHIUM_LUCIDE_DIR`, for `src/parts/icons.rs` to take the files it names from.

use std::fmt::Write;
use std::path::{Path, PathBuf};

fn main() {
    fonts();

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

// Both apps take the same static faces from the manifest. Watching the parent also catches a private set
// being added to a checkout or removed from it between builds.
fn fonts() {
    println!("cargo:rerun-if-changed=fonts");
    println!("cargo:rerun-if-env-changed=LITHIUM_FONTS_DIR");
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("fonts");
    let private = std::env::var_os("LITHIUM_FONTS_DIR").map(PathBuf::from);
    let (family, folder) = match private {
        Some(path) => {
            assert!(path.is_absolute(), "LITHIUM_FONTS_DIR must be an absolute path");
            ("soehne", path)
        }
        None if root.join("soehne").is_dir() => ("soehne", root.join("soehne")),
        None => ("inter", root.join("inter")),
    };
    let manifest = std::fs::read_to_string(root.join(format!("{family}.txt"))).unwrap();
    let mut lines = manifest.lines();
    let name = lines.next().expect("The first line must name the font family");
    println!("cargo:rustc-env=LITHIUM_SANS_FAMILY={name}");
    let mut files = String::from("&[");
    for line in lines {
        let (_, file) = line.split_once(' ').expect("Expected a face and a filename");
        let path = folder.join(file);
        assert!(
            path.metadata().is_ok_and(|m| m.is_file() && m.len() > 0),
            "Missing or empty font {file}. Supply all files listed in fonts/{family}.txt."
        );
        println!("cargo:rerun-if-changed={}", path.display());
        writeln!(files, "include_bytes!({path:?}),").unwrap();
    }
    files.push(']');
    let out = std::env::var_os("OUT_DIR").unwrap();
    std::fs::write(Path::new(&out).join("fonts.rs"), files).unwrap();
}

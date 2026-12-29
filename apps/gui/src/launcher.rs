//! `lithium-gui launcher install` lists the app in the desktop's app launcher, with a desktop entry in the user's own
//! applications folder that starts this program as it was started, links kept, as `lithiumd service install` names the
//! daemon to the service. So an app started through the install script's link, or the folder mise keeps for its newest
//! version, is started through it by the launcher too. An upgrade keeps that path.
//! `launcher uninstall` takes the entry and icons away again, where it still starts this program.

use gpui::{App, WindowOptions};
use image::RgbaImage;
use lithium_client::local::{LauncherEntry, canonical, started_as};
use std::sync::Arc;

pub const HELP: &str = "\
Usage: lithium-gui launcher (install | uninstall)

install adds the app and its icon to your desktop's launcher, using the path you ran this program through.
uninstall removes the entry and icons if the entry still starts this copy of the app.";

/// Wayland identifies a window by the desktop entry. X11 also takes the icon itself, in RGBA order.
pub fn window(cx: &App) -> WindowOptions {
    WindowOptions {
        app_id: Some(LauncherEntry::APP_ID.to_owned()),
        icon: if cx.compositor_name() == "X11" { window_icon(cx) } else { None },
        ..Default::default()
    }
}

fn window_icon(cx: &App) -> Option<Arc<RgbaImage>> {
    let image = cx.svg_renderer().render_single_frame(LauncherEntry::ICON, 1.).ok()?;
    let size = image.size(0);
    let mut icon = RgbaImage::from_raw(size.width.0 as u32, size.height.0 as u32, image.as_bytes(0)?.to_vec())?;
    for pixel in icon.pixels_mut() {
        pixel.0.swap(0, 2);
    }
    Some(Arc::new(icon))
}

/// Writes the entry and says where.
pub fn install() -> Result<String, String> {
    let entry = entry()?;
    let program = started_as().map_err(|error| format!("cannot find this program: {error}"))?;
    entry.write(&program)?;
    let entry = entry.file().display();
    Ok(format!("Lithium is in your app launcher, which starts {}. Its entry: {entry}", program.display()))
}

/// Removes the entry only where it leads to this program, so that another copy's stays.
pub fn uninstall() -> Result<String, String> {
    let entry = entry()?;
    let Some(program) = entry.program() else {
        return Ok(format!(
            "Lithium has no entry of this app's in your app launcher. Looked for {}",
            entry.file().display()
        ));
    };
    let this =
        std::env::current_exe().and_then(canonical).map_err(|error| format!("cannot find this program: {error}"))?;
    if canonical(&program).ok() != Some(this) {
        let entry = entry.file().display();
        return Ok(format!("The entry {entry} starts {}, which is not this program, so it stays.", program.display()));
    }
    entry.remove().map_err(|error| format!("cannot remove {}: {error}", entry.file().display()))?;
    Ok(format!("Lithium is no longer in your app launcher. Removed {}", entry.file().display()))
}

fn entry() -> Result<LauncherEntry, String> {
    if cfg!(any(target_os = "macos", windows)) {
        return Err("only a Linux desktop lists the app by an entry".to_owned());
    }
    LauncherEntry::of_this_user().ok_or_else(|| "HOME is not set, so your applications folder is not known".to_owned())
}

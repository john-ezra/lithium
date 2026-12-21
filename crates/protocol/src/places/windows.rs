use std::ffi::{OsStr, OsString};
use std::fs::{DirBuilder, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};

/// The variable that names the user's home.
pub(crate) const HOME: &str = "USERPROFILE";

/// The user's profile folder, `None` where `USERPROFILE` is unset or empty.
pub fn home() -> Option<PathBuf> {
    std::env::var_os(HOME).filter(|home| !home.is_empty()).map(PathBuf::from)
}

/// Nothing here sets a file's access, so a home outside the user's profile, which would keep whatever its folder gives,
/// is refused.
pub(crate) fn private_home(lithium: PathBuf) -> io::Result<PathBuf> {
    let lower = |path: &Path| PathBuf::from(path.to_string_lossy().to_lowercase());
    let profile = home().map(std::path::absolute).transpose()?;
    if profile.is_some_and(|profile| lower(&lithium).starts_with(lower(&profile))) {
        return Ok(lithium);
    }
    Err(io::Error::new(
        io::ErrorKind::PermissionDenied,
        format!(
            "Lithium's home {} is outside {HOME}, where Windows would not keep it private: set LITHIUM_HOME to a folder \
             inside it",
            lithium.display()
        ),
    ))
}

/// A folder in the user's own profile is one only this user may enter already.
pub fn private_folder() -> DirBuilder {
    DirBuilder::new()
}

/// A file in the user's own profile is one only this user may read already.
pub fn private_file() -> OpenOptions {
    OpenOptions::new()
}

/// A folder in the user's own profile is private already.
pub fn make_private(_: &Path) -> io::Result<()> {
    Ok(())
}

/// The path with every link resolved. Windows resolves it to one that begins `\\?\`, which Git takes for no path, so
/// one on a drive is named as a drive's paths are written.
pub fn canonical(path: impl AsRef<Path>) -> io::Result<PathBuf> {
    let path = std::fs::canonicalize(path)?;
    if let Some(plain) = path.to_str().and_then(|path| path.strip_prefix(r"\\?\"))
        && plain.as_bytes().get(1) == Some(&b':')
    {
        return Ok(PathBuf::from(plain));
    }
    Ok(path)
}

/// Windows runs a program by its name with each extension in `PATHEXT`, as `claude.cmd`, or by a name that has one.
pub fn check_program(folder: &Path, name: &OsStr) -> io::Result<Option<PathBuf>> {
    let extensions = std::env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".to_owned());
    let extensions = extensions.split(';').filter(|extension| !extension.is_empty());
    let own = Path::new(name).extension();
    if own.is_some_and(|own| extensions.clone().any(|extension| own.eq_ignore_ascii_case(&extension[1..])))
        && folder.join(name).is_file()
    {
        return Ok(Some(folder.join(name)));
    }
    for extension in extensions {
        let mut file = name.to_owned();
        file.push(extension);
        let path = folder.join(file);
        if path.is_file() {
            return Ok(Some(path));
        }
    }
    std::fs::metadata(folder.join(name)).map(|_| None)
}

/// Windows starts a bare name only as an `.exe`, and npm installs `claude` and `codex` as `.cmd`, so the program is
/// found on `path`, else on this program's own `PATH`.
pub fn program_named(name: &str, path: Option<&OsStr>) -> PathBuf {
    let path = path.map(OsStr::to_owned).or_else(|| std::env::var_os("PATH"));
    let found = path.and_then(|path| std::env::split_paths(&path).find_map(|folder| super::program_in(&folder, name)));
    found.unwrap_or_else(|| name.into())
}

/// Windows has no such refusal, and lets only those allowed to make links.
pub fn unfollowed(options: &mut OpenOptions) -> &mut OpenOptions {
    options
}

/// Windows has no pipes at paths.
pub fn unwaited(options: &mut OpenOptions) -> &mut OpenOptions {
    options
}

/// A name in the bytes a program such as Git prints it in, which on Windows are UTF-8.
pub fn os_string(bytes: Vec<u8>) -> OsString {
    String::from_utf8_lossy(&bytes).into_owned().into()
}

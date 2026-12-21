//! The files and web addresses a reply names, found as T3 Code finds them: among the links its Markdown holds, and in
//! its code spans that read as a path. Each is found in the spans a reply's Markdown draws, through its inline hook, so
//! what is chosen is what shows; a file becomes a link the terminal itself can follow where it is on this machine, and
//! one a click follows wherever it is. A file's path is spelled whole there too, from the folder of the thread whose
//! reply it is, so that nothing after pairs a path with a folder, which could be another thread's.

use lithium_client::data::{ItemId, PullRequestAddress};
use opentui::style::Style;
use opentui::widget::InlineSpan;
use std::cell::RefCell;
use std::path::{Component, Path, PathBuf};
use std::rc::Weak;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    /// By its path spelled whole, as [`named`] spells it from the folder of the thread that names it. Only what reads
    /// a reply's own words, in here, holds one as the reply writes it.
    File { path: String, line: Option<u32> },
    /// A pull request's address, which shows in its own pane.
    PullRequest { url: String, at: PullRequestAddress },
    /// Any other `http` or `https` address, the only others opened.
    Web(String),
}

/// What a reply's hook reads: the thread's folder and whether it is on this machine, for the terminal's own links, and
/// the link chosen.
pub struct LinkContext {
    folder: String,
    here: bool,
    chosen: Option<LinkPlace>,
    counting: Option<Counting>,
    look: Style,
}

/// A link by where it shows: its reply, the inline source of the paragraph holding it, and its number there.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinkPlace {
    pub item: ItemId,
    source: String,
    nth: usize,
}

pub struct FoundLink {
    pub place: LinkPlace,
    /// In bytes into the reply's text, of the paragraph holding it.
    pub offset: usize,
    pub target: Target,
}

/// Each link is placed by the offset in the reply's text of the paragraph holding it, found from `from` on, as
/// paragraphs come in order.
struct Counting {
    item: ItemId,
    text: String,
    from: usize,
    found: Vec<FoundLink>,
}

impl LinkContext {
    pub fn new(folder: String, here: bool) -> Self {
        Self { folder, here, chosen: None, counting: None, look: Style::new() }
    }

    /// Whether the thread's files are on this machine, where its terminal and editor can reach them.
    pub fn here(&self) -> bool {
        self.here
    }

    pub fn choose(&mut self, chosen: Option<LinkPlace>, look: Style) {
        (self.chosen, self.look) = (chosen, look);
    }

    pub fn chosen(&self) -> Option<&LinkPlace> {
        self.chosen.as_ref()
    }

    /// For the reply's hook to run over the whole of `text`, which then gives back what it found.
    pub fn count(&mut self, item: ItemId, text: &str) {
        self.counting = Some(Counting { item, text: text.to_owned(), from: 0, found: Vec::new() });
    }

    pub fn counted(&mut self) -> Vec<FoundLink> {
        self.counting.take().map(|counting| counting.found).unwrap_or_default()
    }

    /// Only the paragraph's own source, as the hook gets it, picks it out to be drawn again.
    pub fn holds(place: &LinkPlace, source: &str) -> bool {
        place.source == source
    }
}

/// A reply's inline hook: each link found is a link the terminal can follow, or none where it could not, and the link
/// chosen is marked. Pieces of one link, such as a label partly bold, are one link.
pub fn linked(
    linking: &Weak<RefCell<LinkContext>>,
    item: ItemId,
    pieces: Vec<InlineSpan>,
    source: &str,
) -> Vec<InlineSpan> {
    let Some(linking) = linking.upgrade() else { return pieces };
    let Ok(mut linking) = linking.try_borrow_mut() else { return pieces };
    let linking = &mut *linking;
    let counting = linking.counting.as_mut().filter(|counting| counting.item == item);
    let offset = counting.map(|counting| {
        let at = counting.text.get(counting.from..).and_then(|rest| rest.find(source));
        counting.from = at.map_or(counting.from, |at| counting.from + at);
        counting.from
    });
    let mut links = 0;
    let mut before: Option<Target> = None;
    let mut linked = Vec::with_capacity(pieces.len());
    for mut piece in pieces {
        let target = of(&piece, &linking.folder);
        // OpenTUI writes a Markdown link's text and its address apart, a space between them that holds no link.
        if target.is_none() && piece.span.content.trim().is_empty() {
            linked.push(piece);
            continue;
        }
        if let Some(target) = &target {
            if before.as_ref() != Some(target) {
                links += 1;
                if let (Some(counting), Some(offset)) = (&mut linking.counting, offset) {
                    let place = LinkPlace { item, source: source.to_owned(), nth: links - 1 };
                    counting.found.push(FoundLink { place, offset, target: target.clone() });
                }
            }
            piece.span.link = match target {
                Target::Web(url) | Target::PullRequest { url, .. } => Some(url.clone().into()),
                Target::File { path, .. } => linking.here.then(|| file_url(path).into()),
            };
            piece.target = for_click(target);
            let place = LinkPlace { item, source: source.to_owned(), nth: links - 1 };
            if linking.chosen.as_ref() == Some(&place) {
                piece.span.style = piece.span.style.patch(linking.look);
            }
        }
        before = target;
        linked.push(piece);
    }
    linked
}

/// What the piece names, a file by its path spelled whole from `folder`.
fn of(piece: &InlineSpan, folder: &str) -> Option<Target> {
    let written = match &piece.span.link {
        Some(link) => destination(link),
        None if piece.code => code_path(piece.span.content.trim_matches('`')),
        None => None,
    };
    Some(match written? {
        Target::File { path, line } => Target::File { path: named(folder, &path), line },
        address => address,
    })
}

/// A Markdown link's destination, as T3 Code's `parseMarkdownFileLink` reads one, a file's path as written.
fn destination(link: &str) -> Option<Target> {
    let link = link.trim();
    if let Some(address) = address(link) {
        return Some(address);
    }
    let lower = link.to_ascii_lowercase();
    if lower.starts_with("file:") {
        return file_link(&link["file:".len()..]);
    }
    if link.is_empty() || link.starts_with('#') || link.starts_with("//") || other_scheme(link) {
        return None;
    }
    let (path, hash) = link.split_once('#').unwrap_or((link, ""));
    let path = path.split_once('?').map_or(path, |(path, _)| path);
    let authored = decoded(path);
    let (path, line) = position(&authored, &decoded(hash));
    (!elided(&path) && looks_like_file(&path, &authored)).then_some(Target::File { path, line })
}

/// What a file's span carries for a click to read, since the terminal's link cannot say it: that names no line, and a
/// thread on another machine has none. The line comes first, nought where none is named, as a path may hold anything.
fn for_click(target: &Target) -> Option<String> {
    match target {
        Target::File { path, line } => Some(format!("{}:{path}", line.unwrap_or(0))),
        Target::PullRequest { .. } | Target::Web(_) => None,
    }
}

/// The file a span carries [`for_click`].
pub fn from_click(span: &str) -> Option<Target> {
    let (line, path) = span.split_once(':')?;
    Some(Target::File { path: path.to_owned(), line: line.parse().ok().filter(|line| *line > 0) })
}

/// An `http` or `https` address, which a click reads from the link the terminal is given.
pub fn address(url: &str) -> Option<Target> {
    let lower = url.to_ascii_lowercase();
    if !(lower.starts_with("http://") || lower.starts_with("https://")) {
        return None;
    }
    Some(match PullRequestAddress::parse(url) {
        Some(at) => Target::PullRequest { url: url.to_owned(), at },
        None => Target::Web(url.to_owned()),
    })
}

/// The kinds of image the interface draws, by the end of a file's name.
const PICTURED: [&str; 6] = ["png", "jpg", "jpeg", "jfif", "webp", "gif"];

/// The file a Markdown image's address names, absolute or from the thread's folder, as T3 Code's
/// `classifyMarkdownImageSource` reads one. None for what is no file on the thread's machine, a web address above all;
/// for one under `~/` or with a scheme of its own, which T3 Code refuses; and for a file whose name is of no kind the
/// interface draws, which T3 Code shows as a link.
pub fn picture_path(address: &str) -> Option<String> {
    let address = address.trim_matches([' ', '\t', '\r', '\n']);
    if address.is_empty() || address.starts_with(['#', '?']) || address.starts_with("//") {
        return None;
    }
    let path = if address.get(.."file:".len()).is_some_and(|scheme| scheme.eq_ignore_ascii_case("file:")) {
        match file_link(&address["file:".len()..])? {
            Target::File { path, .. } => path,
            Target::PullRequest { .. } | Target::Web(_) => return None,
        }
    } else {
        let path = decoded(address.split(['?', '#']).next().unwrap_or_default());
        if !path.starts_with('/') && (path.starts_with("~/") || schemed(&path)) {
            return None;
        }
        path
    };
    let (_, kind) = path.rsplit('/').next()?.rsplit_once('.')?;
    PICTURED.contains(&kind.to_ascii_lowercase().as_str()).then_some(path)
}

/// Whether it opens with a scheme, as `https:` and `data:` do.
fn schemed(path: &str) -> bool {
    let Some((scheme, _)) = path.split_once(':') else { return false };
    let mut characters = scheme.chars();
    characters.next().is_some_and(|first| first.is_ascii_alphabetic())
        && characters.all(|character| character.is_ascii_alphanumeric() || "+.-".contains(character))
}

/// `file://localhost/path`, or with no host; one naming another host is that host's.
fn file_link(rest: &str) -> Option<Target> {
    let (rest, hash) = rest.split_once('#').unwrap_or((rest, ""));
    let path = match rest.strip_prefix("//") {
        Some(after) => {
            let at = after.find('/')?;
            let host = &after[..at];
            if !(host.is_empty() || host.eq_ignore_ascii_case("localhost")) {
                return None;
            }
            &after[at..]
        }
        None => rest,
    };
    let (path, line) = position(&decoded(path), &decoded(hash));
    (path.starts_with('/') && !elided(&path)).then_some(Target::File { path, line })
}

/// A scheme names no file here: `mailto:`, an editor's own, and the like. `name.rs:12` has none.
fn other_scheme(link: &str) -> bool {
    schemed(link) && link.split_once(':').is_some_and(|(_, rest)| rest.starts_with("//") || !position_only(rest))
}

/// A code span that reads as a path, as T3 Code's `inlineCodeFilePathCandidate` reads one, its path as written.
fn code_path(text: &str) -> Option<Target> {
    let text = text.trim();
    if text.is_empty() || text.contains(['`', '<', '>']) || (text.contains(char::is_whitespace) && !spaced(text)) {
        return None;
    }
    let (without, line, positioned) = code_position(text);
    if text[without.len()..].starts_with('#') && without.contains('#') {
        return None;
    }
    if (!positioned && !text.contains('/')) || elided(without) {
        return None;
    }
    let explicit = ["./", "../", "~/", "/"].iter().any(|prefix| text.starts_with(prefix));
    if !explicit {
        if without.ends_with('/') || hostname(without.split('/').next().unwrap_or(without), positioned) {
            return None;
        }
        let name = without.rsplit('/').next().unwrap_or(without);
        if version_suffix(name) {
            return None;
        }
        if !has_extension(name) {
            let unnamed = !EXTENSIONLESS.contains(&name);
            if (!positioned && unnamed) || (without.contains('/') && !any_extension(name) && unnamed) {
                return None;
            }
        }
    }
    // As a link's destination is judged, whose `#` anchor is apart from its path.
    let authored = if text[without.len()..].starts_with('#') { without } else { text };
    looks_like_file(without, authored).then(|| Target::File { path: without.to_owned(), line })
}

/// From `/` or `~/`, with spaces in its names, as macOS's `Application Support` has, as T3 Code's
/// `isSpacedAbsoluteFilePath` judges one: never a command run from a `bin` folder with its arguments, and from `/` only
/// under a user's home where only the file's own name has a space.
fn spaced(text: &str) -> bool {
    let Some((root, rest)) = ["~/", "/"].into_iter().find_map(|root| Some((root, text.strip_prefix(root)?))) else {
        return false;
    };
    let body = code_position(rest).0;
    let parts = body.strip_suffix('/').unwrap_or(body).split('/');
    let Some(space) = body.find(' ').filter(|_| parts.into_iter().all(spaced_name)) else { return false };
    let mut before = body[..space].split('/');
    before.next_back();
    if before.any(|folder| folder == "bin" || folder == "sbin") {
        return false;
    }
    let in_folder = body[space..].contains('/');
    if !in_folder && root == "/" && !(body.starts_with("Users/") || body.starts_with("home/")) {
        return false;
    }
    let name = body.rsplit('/').next().unwrap_or(body);
    body.ends_with('/') || has_extension(name) || EXTENSIONLESS.contains(&name)
}

/// Words a space or more apart, none after the first an option such as `-v`.
fn spaced_name(part: &str) -> bool {
    let allowed =
        |word: &str| word.chars().all(|character| character.is_alphanumeric() || "._$+@()[]-".contains(character));
    let option = |word: &str| word.starts_with('-') && word.trim_start_matches('-').starts_with(char::is_alphabetic);
    let mut words = part.split(' ').filter(|word| !word.is_empty());
    !part.starts_with(' ')
        && !part.ends_with(' ')
        && words.next().is_some_and(allowed)
        && words.all(|word| allowed(word) && !option(word))
}

/// The path and line of `:12`, `:12:3`, `:12-20`, `#L12`, `#L12C3`, or `#L12-L20` at its end.
fn code_position(text: &str) -> (&str, Option<u32>, bool) {
    if let Some((without, line)) = colon_position(text) {
        return (without, line, true);
    }
    if let Some(at) = text.rfind('#')
        && let Some(line) = hash_line(&text[at + 1..])
    {
        return (&text[..at], line, true);
    }
    (text, None, false)
}

fn position(path: &str, hash: &str) -> (String, Option<u32>) {
    match colon_position(path) {
        Some((without, line)) => (without.to_owned(), line),
        None => (path.to_owned(), hash_line(hash).flatten()),
    }
}

/// The path before `:12`, `:12:3`, or `:12-20`, and its line, if above nought.
fn colon_position(text: &str) -> Option<(&str, Option<u32>)> {
    let (rest, last) = text.rsplit_once(':')?;
    let digits = |part: &str| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit());
    let (without, line) = match last.split_once('-') {
        Some((line, end)) if digits(line) && digits(end) => (rest, line),
        Some(_) => return None,
        None if !digits(last) => return None,
        None => match rest.rsplit_once(':') {
            Some((before, line)) if digits(line) => (before, line),
            _ => (rest, last),
        },
    };
    Some((without, line.parse().ok().filter(|line| *line > 0)))
}

/// `L12`, `L12C3`, or `L12-L20`, in any case.
fn hash_line(hash: &str) -> Option<Option<u32>> {
    let rest = hash.strip_prefix(['L', 'l'])?;
    let end = rest.find(|character: char| !character.is_ascii_digit()).unwrap_or(rest.len());
    let tail = &rest[end..];
    let column = tail.strip_prefix(['C', 'c']).is_some_and(digits_only);
    let range = tail.strip_prefix('-').map(|end| end.strip_prefix(['L', 'l']).unwrap_or(end)).is_some_and(digits_only);
    (end > 0 && (tail.is_empty() || column || range)).then(|| rest[..end].parse().ok().filter(|line| *line > 0))
}

fn digits_only(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit())
}

fn position_only(text: &str) -> bool {
    match text.split_once([':', '-']) {
        Some((line, end)) => digits_only(line) && digits_only(end),
        None => digits_only(text),
    }
}

/// Agents shorten long paths with a `...` or `…` part, which names no file.
fn elided(path: &str) -> bool {
    path.split('/').any(|part| part == "…" || (part.len() >= 3 && part.bytes().all(|byte| byte == b'.')))
}

/// As T3 Code's `looksLikeFilePath`, where `authored` still has any position written after the path.
fn looks_like_file(path: &str, authored: &str) -> bool {
    if ["./", "../", "~/"].iter().any(|prefix| path.starts_with(prefix)) {
        return true;
    }
    if path.starts_with('/') {
        let name = path.rsplit('/').next().unwrap_or(path);
        return ROOTS.iter().any(|root| path.starts_with(root))
            || colon_position(authored).is_some()
            || EXTENSIONLESS.contains(&name)
            || has_extension(name.trim_end());
    }
    EXTENSIONLESS.contains(&path) || relative_path(authored) || relative_name(path)
}

/// Parts joined by `/`, each a name, the last of which may be empty or carry a position.
fn relative_path(authored: &str) -> bool {
    let path = colon_position(authored).map_or(authored, |(without, _)| without);
    let parts: Vec<&str> = path.split('/').collect();
    let (last, folders) = parts.split_last().expect("a split has a part");
    !folders.is_empty() && folders.iter().all(|part| name(part, true)) && (last.is_empty() || name(last, true))
}

/// A name with an extension, without `@`, since `me@example.com` is an address.
fn relative_name(path: &str) -> bool {
    !path.contains('/')
        && name(path, false)
        && path.rsplit_once('.').is_some_and(|(_, extension)| {
            !extension.is_empty()
                && extension.chars().all(|character| character.is_alphanumeric() || "_-".contains(character))
        })
}

/// Words of letters, digits, and `._$+()[]-`, `@` where allowed, with a space between two.
fn name(part: &str, at: bool) -> bool {
    let allowed =
        |character: char| character.is_alphanumeric() || "._$+()[]-".contains(character) || (at && character == '@');
    !part.is_empty() && part.split(' ').all(|word| !word.is_empty() && word.chars().all(allowed))
}

fn has_extension(name: &str) -> bool {
    name.rsplit_once('.').is_some_and(|(_, extension)| {
        !extension.is_empty()
            && extension.chars().all(|character| character.is_ascii_alphanumeric() || "_-".contains(character))
    })
}

fn any_extension(name: &str) -> bool {
    name.rsplit_once('.').is_some_and(|(_, extension)| !extension.is_empty() && !extension.contains('\\'))
}

/// `python3.11` and `v1.2.3` are versions, not file names.
fn version_suffix(name: &str) -> bool {
    let bytes = name.as_bytes();
    (0..bytes.len().saturating_sub(2)).any(|at| {
        bytes[at].is_ascii_digit()
            && bytes[at + 1] == b'.'
            && bytes[at + 2].is_ascii_digit()
            && !name[at + 3..].contains('.')
    })
}

/// As T3 Code's `looksLikeHostname`: `github.com/owner/repository` is an address, not a path.
fn hostname(part: &str, positioned: bool) -> bool {
    if part.starts_with('.') {
        return false;
    }
    let lowered = part.to_ascii_lowercase();
    if lowered == "localhost" || (part.contains('.') && part.split('.').all(digits_only)) {
        return true;
    }
    let Some((_, last)) = lowered.rsplit_once('.') else { return false };
    GENERIC_DOMAINS.contains(&last) || (!positioned && COUNTRY_DOMAINS.contains(&last))
}

/// Percent escapes read as UTF-8, or the text as written where they do not make it.
fn decoded(text: &str) -> String {
    if !text.contains('%') {
        return text.to_owned();
    }
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        let hex =
            bytes.get(at + 1..at + 3).and_then(|pair| u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok());
        match (bytes[at], hex) {
            (b'%', Some(byte)) => {
                out.push(byte);
                at += 3;
            }
            (byte, _) => {
                out.push(byte);
                at += 1;
            }
        }
    }
    String::from_utf8(out).unwrap_or_else(|_| text.to_owned())
}

/// A path [`named`], on this machine, as the terminal's own links name one.
fn file_url(path: &str) -> String {
    let absolute = local(path);
    let mut url = "file://".to_owned();
    for byte in absolute.to_string_lossy().bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'/' | b'-' | b'.' | b'_' | b'~' => url.push(byte as char),
            _ => url.push_str(&format!("%{byte:02X}")),
        }
    }
    url
}

/// The file at a path [`named`], on this machine, whose home folder `~/` is.
pub fn local(named: &str) -> PathBuf {
    let home = || lithium_client::local::home().unwrap_or_default();
    match named.strip_prefix("~/") {
        Some(rest) => home().join(rest),
        None if named == "~" => home(),
        None => PathBuf::from(named),
    }
}

/// How a path [`named`] reads beside its thread: from the thread's folder where it is inside it, and else whole.
pub fn within<'a>(folder: &str, named: &'a str) -> &'a str {
    let inside = named.strip_prefix(folder).and_then(|rest| rest.strip_prefix('/'));
    inside.filter(|_| !folder.is_empty()).unwrap_or(named)
}

/// One spelling for each file a thread names, whichever way the reply wrote it: absolute where it is from the thread's
/// folder, with `.` and `..` taken away, and as written under `~/`, which only the daemon's machine reads. So spelled
/// it names one file on the thread's machine, whichever thread there is asked for it.
pub fn named(folder: &str, path: &str) -> String {
    if path == "~" || path.starts_with("~/") {
        return path.to_owned();
    }
    let mut named = PathBuf::new();
    for component in Path::new(folder).join(path).components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                named.pop();
            }
            other => named.push(other),
        }
    }
    let named = named.to_string_lossy();
    // A thread on a Unix machine names its files with `/`, whichever system shows them.
    if folder.starts_with('/') { named.replace(std::path::MAIN_SEPARATOR, "/") } else { named.into_owned() }
}

const ROOTS: [&str; 24] = [
    "/Users/",
    "/home/",
    "/tmp/",
    "/var/",
    "/etc/",
    "/opt/",
    "/mnt/",
    "/Volumes/",
    "/private/",
    "/root/",
    "/usr/",
    "/bin/",
    "/sbin/",
    "/lib/",
    "/lib64/",
    "/srv/",
    "/dev/",
    "/proc/",
    "/sys/",
    "/run/",
    "/boot/",
    "/media/",
    "/workspace/",
    "/workspaces/",
];

const EXTENSIONLESS: [&str; 27] = [
    "Makefile",
    "makefile",
    "GNUmakefile",
    "Dockerfile",
    "Containerfile",
    "Justfile",
    "justfile",
    "Rakefile",
    "Gemfile",
    "Procfile",
    "Brewfile",
    "Caddyfile",
    "Vagrantfile",
    "Jenkinsfile",
    "Podfile",
    "Fastfile",
    "BUILD",
    "WORKSPACE",
    "LICENSE",
    "LICENCE",
    "COPYING",
    "NOTICE",
    "AUTHORS",
    "CONTRIBUTORS",
    "CHANGELOG",
    "README",
    "CODEOWNERS",
];

const GENERIC_DOMAINS: [&str; 24] = [
    "com", "net", "org", "io", "dev", "app", "ai", "co", "edu", "gov", "mil", "info", "biz", "xyz", "me", "tv", "gg",
    "chat", "cloud", "site", "online", "tech", "store", "link",
];

/// `cc` among them, though `allocator.cc:217` names a C++ file rather than a host and port.
const COUNTRY_DOMAINS: [&str; 32] = [
    "uk", "de", "fr", "nl", "se", "no", "fi", "dk", "pl", "ch", "at", "be", "es", "it", "pt", "eu", "us", "ca", "au",
    "nz", "jp", "kr", "cn", "br", "ru", "mx", "ie", "cz", "tr", "sg", "hk", "cc",
];

#[cfg(test)]
mod tests {
    use super::{Target, code_path, destination};

    /// T3 Code's own cases. A path missed is a link the user cannot follow, and a word taken for a path is one that
    /// leads nowhere, and neither says so.
    #[test]
    fn files_and_addresses_are_told_from_code_as_t3_code_tells_them() {
        let file = |path: &str, line: Option<u32>| Some(Target::File { path: path.to_owned(), line });
        let in_code = [
            ("allocator.cc:217", file("allocator.cc", Some(217))),
            ("src/http.ts:42-64", file("src/http.ts", Some(42))),
            ("src/main.ts#L10-L20", file("src/main.ts", Some(10))),
            ("docker/Dockerfile", file("docker/Dockerfile", None)),
            ("./patches/", file("./patches/", None)),
            ("docs/README:12", file("docs/README", Some(12))),
            ("src/資料.備份:12", file("src/資料.備份", Some(12))),
            ("/Users/me/Path Test/notes with spaces.md", file("/Users/me/Path Test/notes with spaces.md", None)),
            ("~/Library/Mobile Documents/notes.md", file("~/Library/Mobile Documents/notes.md", None)),
            ("blob.bin", None),
            ("src/a.ts#section", None),
            ("origin/main", None),
            ("z-ai/glm-5.3", None),
            ("src/main.ts/", None),
            ("/tmp/.../scratchpad/notes.md", None),
            ("I/W217:220", None),
            ("bin/run:12", None),
            ("cd /tmp && ls", None),
            ("/usr/bin/python3 -m venv .venv", None),
            ("~/bin/run tests.sh", None),
            ("/Users/me/tool  --fast notes.md", None),
            ("clips/<name>.mp4", None),
        ];
        let linked = [
            ("https://example.com/docs", Some(Target::Web("https://example.com/docs".to_owned()))),
            ("file://localhost/home/me/notes.md", file("/home/me/notes.md", None)),
            ("app/(marketing)/page.tsx:12", file("app/(marketing)/page.tsx", Some(12))),
            ("pages/posts/%5Bid%5D.tsx", file("pages/posts/[id].tsx", None)),
            ("Résumé%20final.pdf", file("Résumé final.pdf", None)),
            ("Dockerfile:8", file("Dockerfile", Some(8))),
            ("/repo/src/http.ts#L42-L64", file("/repo/src/http.ts", Some(42))),
            ("file:///Users/julius/project/file%2520name.md", file("/Users/julius/project/file%20name.md", None)),
            ("/chat/settings#L3", None),
            ("TODO:12", None),
            ("patches", None),
            ("me@example.com", None),
            ("$HOME", None),
            ("/tmp/claude-1000/%2E%2E%2E", None),
            ("//cdn.example.com/clip.mp4", None),
        ];
        let wrong: Vec<String> = (in_code.into_iter().map(|(text, named)| (text, code_path(text), named)))
            .chain(linked.into_iter().map(|(link, named)| (link, destination(link), named)))
            .filter(|(_, told, named)| told != named)
            .map(|(text, told, named)| format!("{text}: {told:?}, where T3 Code has {named:?}"))
            .collect();
        assert!(wrong.is_empty(), "{wrong:#?}");
    }
}

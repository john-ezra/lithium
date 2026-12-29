use super::cleanup::{Choices, Data, Library};
use super::menu::{Key, Menu};
use super::{Installed, Installer, Interface};
use crate::machines::UninstallLibrary;

pub(super) fn size(bytes: u64) -> String {
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut amount = bytes as f64;
    for unit in ["KB", "MB", "GB", "TB"] {
        amount /= 1024.0;
        if amount < 1024.0 || unit == "TB" {
            return format!("{amount:.1} {unit}");
        }
    }
    unreachable!()
}

fn count(n: usize, name: &str) -> String {
    format!("{n} {name}{}", if n == 1 { "" } else { "s" })
}

fn checked(selected: bool) -> &'static str {
    if selected { "[x]" } else { "[ ]" }
}

enum Answer {
    Next,
    Back,
    Cancel,
}

fn confirm(menu: &mut Menu, mut lines: Vec<String>, question: &str) -> Result<Answer, String> {
    let mut answer = String::new();
    let mut focus = 0;
    lines.push(String::new());
    loop {
        lines.push(format!("{question} [y/N] {answer}"));
        menu.draw(&lines, focus)?;
        lines.pop();
        match menu.key()? {
            Key::Up => focus = focus.saturating_sub(1),
            Key::Down => focus = (focus + 1).min(lines.len() - 1),
            Key::Letter(c) if answer.len() < 4 => answer.push(c),
            Key::Erase => {
                answer.pop();
            }
            Key::Enter if matches!(answer.as_str(), "y" | "yes") => return Ok(Answer::Next),
            Key::Enter | Key::Cancel => return Ok(Answer::Cancel),
            Key::Escape => return Ok(Answer::Back),
            _ => {}
        }
    }
}

pub(super) fn uninstall(
    installer: &Installer,
    listed: &Installed,
    leaves_group: bool,
    warnings: Vec<String>,
) -> Result<bool, String> {
    let mut lines =
        vec!["Uninstall Lithium".into(), String::new(), "The following will be removed".into(), String::new()];
    let stays = installer.stays();
    if stays.is_some() {
        // The app's programs stay with it, so what goes is what it set up.
        if listed.service.is_some() {
            lines.push("  Login service".into());
        }
        if !listed.links.is_empty() {
            lines.push("  The lithium command".into());
        }
    } else {
        lines.push(if listed.service.is_some() {
            "  Background server and login service".into()
        } else {
            "  Background server".into()
        });
        let packages = installer.components().ok().flatten();
        for interface in [Interface::Tui, Interface::Desktop] {
            let package = interface.package();
            if packages.as_ref().is_some_and(|set| set.version(package).is_some())
                || listed.links.iter().any(|link| link.ends_with(package))
                || (interface == Interface::Desktop && listed.entry.is_some())
            {
                lines.push(
                    match interface {
                        Interface::Tui => "  Terminal interface",
                        Interface::Desktop => "  Desktop app",
                    }
                    .into(),
                );
            }
        }
        lines.push("  All installed versions and launchers".into());
    }
    if leaves_group {
        lines.push("  This machine from its group".into());
    }
    if !warnings.is_empty() {
        lines.extend([String::new(), "Warning".into()]);
        lines.extend(warnings);
    }
    lines.extend(stays.into_iter().flat_map(|stays| [String::new(), stays]));
    lines.extend([String::new(), "Your local data will be preserved. You can review it next.".into()]);
    if leaves_group {
        lines.push("To rejoin the group after reinstalling, pair this machine again.".into());
    }
    Ok(matches!(confirm(&mut Menu::open()?, lines, "Uninstall Lithium?")?, Answer::Next))
}

pub(super) fn location(path: &std::path::Path) -> String {
    if let Some(home) = lithium_protocol::home().and_then(|home| home.canonicalize().ok())
        && let Ok(relative) = path.strip_prefix(home)
    {
        return format!("~/{}", relative.display());
    }
    path.display().to_string()
}

fn breakdown(data: &Data) -> Vec<String> {
    let mut lines = vec![format!("Local data in {}/", location(data.home.path())), String::new()];
    let row = |label: &str, bytes| format!("  {label:<35} {:>9}", size(bytes));
    if let Some(private) = &data.private {
        lines.push(row("Conversations and attachments", private.conversations));
        lines.push(row("Settings, pairings and other data", private.bytes() - private.conversations));
    }
    if let Some((file, log)) = &data.log {
        lines.push(row("Background server log", log.bytes()));
        lines.push(format!("    {}", location(file)));
    }
    let mut total = data.private_bytes();
    if let Some(library) = &data.library {
        total += library.bytes;
        lines.push(row("Agent configuration and skills", library.bytes));
    }
    for (kind, name) in [(false, "Scratch projects"), (true, "Git worktrees")] {
        let mut group = data.work.iter().filter(|work| work.worktree == kind).peekable();
        if group.peek().is_some() {
            let bytes = group.map(|work| work.bytes).sum::<u64>();
            total += bytes;
            lines.push(row(name, bytes));
        }
    }
    lines.extend([String::new(), row("Total", total)]);
    lines
}

enum Page {
    Data,
    Library,
    Work,
    Review,
}

pub(super) fn cleanup(data: &Data, purge: bool) -> Result<Option<Choices>, String> {
    let mut pages = vec![Page::Data];
    if data.library.is_some() {
        pages.push(Page::Library);
    }
    if !data.work.is_empty() {
        pages.push(Page::Work);
    }
    if data.needs_review() {
        pages.push(Page::Review);
    }
    let mut choices = Choices {
        library: if purge { Library::Keep } else { Library::Export },
        update_links: true,
        delete: vec![false; data.work.len()],
    };
    let mut menu = Menu::open()?;
    let mut page = 0;
    while let Some(screen) = pages.get(page) {
        let answer = match screen {
            Page::Data => {
                let mut lines = vec!["Lithium uninstalled successfully.".into(), String::new()];
                lines.extend(breakdown(data));
                lines.push(String::new());
                lines.push("Keep this data to reopen your threads after reinstalling.".into());
                if purge {
                    lines.push("Agent configuration, skills and work folders will stay in place.".into());
                }
                let question = if data.needs_review() {
                    lines.push("Review your files before anything is deleted.".into());
                    "Clean up local data?"
                } else {
                    lines.push("This cannot be undone. Project folders elsewhere will stay.".into());
                    "Permanently delete this data?"
                };
                confirm(&mut menu, lines, question)?
            }
            Page::Library => library_page(&mut menu, data.library.as_ref().unwrap(), &mut choices)?,
            Page::Work => work_page(&mut menu, data, &mut choices)?,
            Page::Review => {
                let question = if data.private.is_some()
                    || data.log.is_some()
                    || choices.library == Library::Delete
                    || choices.delete.contains(&true)
                {
                    "Permanently delete the selected data?"
                } else {
                    "Apply these changes?"
                };
                confirm(&mut menu, summary(data, &choices), question)?
            }
        };
        match answer {
            Answer::Next => page += 1,
            Answer::Back if page > 0 => page -= 1,
            _ => return Ok(None),
        }
    }
    Ok(Some(choices))
}

fn library_page(menu: &mut Menu, library: &UninstallLibrary, choices: &mut Choices) -> Result<Answer, String> {
    let folder = library.destination.file_name().unwrap().to_string_lossy();
    let options = [
        (Library::Export, format!("Export to ~/{folder}/")),
        (Library::Keep, "Keep in place".into()),
        (Library::Delete, "Delete permanently".into()),
    ];
    let mut focus = options.iter().position(|(choice, _)| *choice == choices.library).unwrap();
    loop {
        choices.library = options[focus].0;
        let mut lines = vec![
            "Agent configuration".into(),
            String::new(),
            "Your library contains".into(),
            String::new(),
            format!("  {}", count(library.skills, "skill")),
            format!("  {}", count(library.instructions, "global instruction file")),
            format!("  {}", count(library.documents, "supporting document")),
            String::new(),
            "What would you like to do with your library?".into(),
            String::new(),
        ];
        let start = lines.len();
        for (choice, text) in &options {
            let button = if *choice == choices.library { "●" } else { "○" };
            lines.push(format!("  {button} {text}"));
        }
        let links = !library.agents.is_empty() && choices.library == Library::Export;
        lines.push(String::new());
        if choices.library == Library::Export {
            lines.push(format!("Find {folder} in your home directory."));
            lines.push("The copy is checked before the originals are removed.".into());
        }
        if links {
            lines.push(format!("  {} Update links for {}", checked(choices.update_links), library.agents.join(", ")));
        }
        if breaks_links(library, choices) {
            lines.push(format!("Links used by {} will stop working.", library.agents.join(", ")));
        }
        let hint = if links {
            "↑↓ Choose   Space Toggle links   Enter Continue   Esc Back"
        } else {
            "↑↓ Choose   Enter Continue   Esc Back"
        };
        lines.extend([String::new(), hint.into()]);
        menu.draw(&lines, start + focus)?;
        match menu.key()? {
            Key::Up => focus = focus.saturating_sub(1),
            Key::Down => focus = (focus + 1).min(options.len() - 1),
            Key::Space if links => choices.update_links = !choices.update_links,
            Key::Enter => return Ok(Answer::Next),
            Key::Escape => return Ok(Answer::Back),
            Key::Cancel => return Ok(Answer::Cancel),
            _ => {}
        }
    }
}

fn breaks_links(library: &UninstallLibrary, choices: &Choices) -> bool {
    !library.agents.is_empty()
        && (choices.library == Library::Delete || (choices.library == Library::Export && !choices.update_links))
}

fn work_page(menu: &mut Menu, data: &Data, choices: &mut Choices) -> Result<Answer, String> {
    let mut focus = 0;
    loop {
        let mut lines = vec![
            "Scratch projects and Git worktrees".into(),
            String::new(),
            "Select folders to delete. Everything else stays in place.".into(),
            "Selected folders and any uncommitted work in them will be lost.".into(),
            String::new(),
        ];
        let start = lines.len();
        for (item, &delete) in data.work.iter().zip(&choices.delete) {
            let path = item.path.strip_prefix(data.home.path()).unwrap_or(&item.path);
            let mut line = format!("  {} {}    {}", checked(delete), path.display(), size(item.bytes));
            if let Some(n) = item.changes {
                line.push_str(&format!("    {}", count(n, "uncommitted file")));
            }
            if item.contains_repository() {
                line.push_str("    Includes local branches and Git history");
            }
            lines.push(line);
        }
        lines.extend([String::new(), "↑↓ Move   Space Toggle deletion   Enter Continue   Esc Back".into()]);
        menu.draw(&lines, start + focus)?;
        match menu.key()? {
            Key::Up => focus = focus.saturating_sub(1),
            Key::Down => focus = (focus + 1).min(data.work.len() - 1),
            Key::Space => choices.delete[focus] = !choices.delete[focus],
            Key::Enter => return Ok(Answer::Next),
            Key::Escape => return Ok(Answer::Back),
            Key::Cancel => return Ok(Answer::Cancel),
            _ => {}
        }
    }
}

fn summary(data: &Data, choices: &Choices) -> Vec<String> {
    let mut delete = Vec::new();
    let mut export = Vec::new();
    let mut keep = Vec::new();
    if data.private.is_some() {
        delete.push("Conversations and attachments".into());
        delete.push("Settings, schedules, pairings and other private data".into());
    }
    if let Some((file, _)) = &data.log {
        delete.push(file.display().to_string());
    }
    if let Some(library) = &data.library {
        let name = "Agent configuration and skills";
        match choices.library {
            Library::Keep => keep.push(name.into()),
            Library::Delete => delete.push(name.into()),
            Library::Export => {
                export.push(format!("{name} to {}/", location(&library.destination)));
                if choices.update_links && !library.agents.is_empty() {
                    export.push(format!("Update links for {}", library.agents.join(", ")));
                }
            }
        }
        if breaks_links(library, choices) {
            delete.push(format!("Links used by {} will stop working.", library.agents.join(", ")));
        }
    }
    for (work, &remove) in data.work.iter().zip(&choices.delete) {
        let path = location(&work.path);
        if remove && work.contains_repository() {
            delete.push(format!("{path} including its local branches and Git history"));
        } else if remove {
            delete.push(path);
        } else {
            keep.push(path);
        }
    }
    let mut lines = vec!["Review local data cleanup".into()];
    for (title, items) in [("Delete permanently", delete), ("Export", export), ("Keep", keep)] {
        if !items.is_empty() {
            lines.extend([String::new(), title.into()]);
            lines.extend(items.into_iter().map(|item| format!("  {item}")));
        }
    }
    lines.extend([
        String::new(),
        format!("Estimated space recovered    {}", size(data.bytes_removed(choices))),
        String::new(),
        "Deletion cannot be undone.    ↑↓ Scroll   Esc Back".into(),
    ]);
    lines
}

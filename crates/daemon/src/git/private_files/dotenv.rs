use super::{LIMIT, TOO_LARGE, validate};
use std::io;

const UNSUPPORTED: &str = "Use a UTF-8 environment file with one assignment per line and only one entry for this name.";

pub(super) fn destination(path: &str) -> bool {
    let file = path.rsplit('/').next().unwrap();
    matches!(file, ".env" | ".dev.vars") || file.strip_prefix(".env.").is_some_and(|suffix| !suffix.is_empty())
}

fn variable(name: &str) -> bool {
    name.starts_with(|c: char| c == '_' || c.is_ascii_alphabetic())
        && name.bytes().all(|byte| byte == b'_' || byte.is_ascii_alphanumeric())
}

pub(crate) fn validate_secret(path: &str, name: &str) -> Result<(), String> {
    validate(path)?;
    if !destination(path) {
        return Err("Choose .env, .env.local, another .env.* file or .dev.vars.".into());
    }
    if !variable(name) || name.len() > LIMIT {
        return Err(
            "Use letters, digits and underscores for the variable name, starting with a letter or underscore.".into()
        );
    }
    Ok(())
}

// Use a literal form shared by dotenv and the shell. Never turn the pasted text into substitutions or another line.
pub(super) fn quote(value: &str) -> Result<String, String> {
    if value.len() > LIMIT {
        return Err(TOO_LARGE.into());
    }
    if value.is_empty() || value.contains(char::is_control) {
        return Err("Enter one nonempty line for the value.".into());
    }
    if !value.contains('\'') && !value.ends_with('\\') {
        Ok(format!("'{value}'"))
    } else if !value.contains(['"', '\\', '$', '`']) {
        Ok(format!("\"{value}\""))
    } else {
        Err("The value cannot be quoted safely in this file.".into())
    }
}

fn invalid() -> io::Error {
    io::Error::other(UNSUPPORTED)
}

fn field(value: &str) -> io::Result<&str> {
    if let Some(quote @ ('\'' | '"' | '`')) = value.chars().next() {
        let mut chars = value[1..].char_indices();
        while let Some((index, c)) = chars.next() {
            if c == quote {
                let (value, rest) = value.split_at(index + 2);
                let rest = rest.trim_start_matches([' ', '\t']);
                if rest.is_empty() || rest.starts_with('#') {
                    return Ok(value);
                }
                return Err(invalid());
            }
            if c == '\\' {
                chars.next();
            }
        }
        return Err(invalid());
    }
    let text = value.split('#').next().unwrap().trim_end_matches([' ', '\t']);
    if text.contains(['\'', '"', '`', ';', '|']) || text.ends_with('\\') {
        return Err(invalid());
    }
    Ok(text)
}

fn assignment(bytes: &[u8], name: &str) -> io::Result<Option<std::ops::Range<usize>>> {
    let text = std::str::from_utf8(bytes).map_err(|_| invalid())?;
    let mut offset = 0;
    let mut found = None;
    for record in text.split_inclusive('\n') {
        let line = record.strip_suffix('\n').unwrap_or(record);
        let line = line.strip_suffix('\r').unwrap_or(line);
        if line.contains(['\r', '\0']) {
            return Err(invalid());
        }
        let assignment = line.trim_start_matches([' ', '\t']);
        if !assignment.is_empty() && !assignment.starts_with('#') {
            let assignment =
                assignment.strip_prefix("export").filter(|rest| rest.starts_with([' ', '\t'])).unwrap_or(assignment);
            let (key, right) = assignment.split_once('=').ok_or_else(invalid)?;
            let key = key.trim_matches([' ', '\t']);
            if !variable(key) {
                return Err(invalid());
            }
            // Validate every line, so a name inside an unsupported multiline value is never mistaken for a key.
            let value = right.trim_start_matches([' ', '\t']);
            let old = field(value)?;
            if key == name {
                if found.is_some()
                    || (!old.starts_with(['\'', '"', '`']) && old.contains([' ', '\t', '&', '<', '>', '(', ')']))
                {
                    return Err(invalid());
                }
                let at = offset + line.len() - if old.is_empty() { right.len() } else { value.len() };
                found = Some(at..at + old.len());
            }
        }
        offset += record.len();
    }
    Ok(found)
}

pub(crate) fn has_secret(bytes: &[u8], name: &str) -> Result<bool, String> {
    let Some(range) = assignment(bytes, name).map_err(|error| error.to_string())? else { return Ok(false) };
    let old = &bytes[range];
    Ok(!matches!(old, b"" | b"''" | b"\"\"" | b"``"))
}

pub(super) fn set(bytes: &[u8], name: &str, quoted: &str) -> io::Result<Vec<u8>> {
    let mut changed = std::str::from_utf8(bytes).map_err(|_| invalid())?.to_owned();
    if let Some(range) = assignment(bytes, name)? {
        changed.replace_range(range, quoted);
    } else {
        let text = &changed;
        let ending = if text.contains("\r\n") { "\r\n" } else { "\n" };
        if !text.is_empty() && !text.ends_with('\n') {
            changed.push_str(ending);
        }
        changed.push_str(name);
        changed.push('=');
        changed.push_str(quoted);
        changed.push_str(ending);
    }
    Ok(changed.into_bytes())
}

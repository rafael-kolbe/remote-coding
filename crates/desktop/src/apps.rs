//! The installed applications, from their `.desktop` entries, and finding
//! one by a name Claude would use ("Files", "terminal", "firefox").
//!
//! Entries are read on every lookup, not cached: an application installed
//! while the server runs must be found.

use std::{
    collections::HashSet,
    env,
    path::{Path, PathBuf},
};

use crate::{Error, Result};

/// An application that can be launched.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppEntry {
    /// The desktop entry id (`org.gnome.Nautilus`), what `gtk-launch` takes.
    pub id: String,
    /// The name shown in menus (`Files`).
    pub name: String,
    /// Other names it answers to: translated names, the generic name
    /// ("File Manager"), keywords.
    pub aliases: Vec<String>,
}

/// Where desktop entries live: `$XDG_DATA_HOME/applications` and each
/// `$XDG_DATA_DIRS/applications`, in precedence order (an entry in an
/// earlier directory hides one with the same id in a later one).
#[must_use]
pub fn system_dirs() -> Vec<PathBuf> {
    let home = env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/share")));
    let data_dirs = env::var("XDG_DATA_DIRS")
        .ok()
        .filter(|dirs| !dirs.is_empty())
        .unwrap_or_else(|| "/usr/local/share:/usr/share".to_owned());
    home.into_iter()
        .chain(
            data_dirs
                .split(':')
                .filter(|d| !d.is_empty())
                .map(PathBuf::from),
        )
        .map(|dir| dir.join("applications"))
        .collect()
}

/// Every visible application in `dirs` (see [`system_dirs`]), sorted by name.
/// Unreadable files and directories are skipped: one broken entry must not
/// hide the rest.
#[must_use]
pub fn load(dirs: &[PathBuf]) -> Vec<AppEntry> {
    let mut seen = HashSet::new();
    let mut apps = Vec::new();
    for dir in dirs {
        let mut files = Vec::new();
        collect_desktop_files(dir, &mut files);
        for file in files {
            let Some(id) = desktop_id(dir, &file) else {
                continue;
            };
            // The first directory that has the id wins, even if its entry is
            // hidden: that is how a user hides a system application.
            if !seen.insert(id.clone()) {
                continue;
            }
            if let Ok(text) = std::fs::read_to_string(&file)
                && let Some(entry) = parse_entry(id, &text)
            {
                apps.push(entry);
            }
        }
    }
    apps.sort_by_key(|app| app.name.to_lowercase());
    apps
}

/// The one application that `query` names.
///
/// Tried in order, case-insensitively: the exact id, the exact name or an
/// alias, then a part of the id, name or an alias. The first step with a
/// single match wins.
///
/// # Errors
///
/// [`Error::Invalid`] when nothing matches, or when several do (the message
/// lists them, so the caller can be more specific).
pub fn find<'a>(apps: &'a [AppEntry], query: &str) -> Result<&'a AppEntry> {
    let query = query.trim().to_lowercase();
    let query = query.strip_suffix(".desktop").unwrap_or(&query);
    if query.is_empty() {
        return Err(Error::invalid("give the name of an application"));
    }
    let exact_id: Vec<_> = apps
        .iter()
        .filter(|app| app.id.to_lowercase() == query)
        .collect();
    let exact_name: Vec<_> = apps
        .iter()
        .filter(|app| app.names().any(|name| name == query))
        .collect();
    let partial: Vec<_> = apps
        .iter()
        .filter(|app| {
            app.id.to_lowercase().contains(query) || app.names().any(|n| n.contains(query))
        })
        .collect();
    for candidates in [&exact_id, &exact_name, &partial] {
        match candidates.as_slice() {
            [] => {}
            [only] => return Ok(only),
            many => {
                let list: Vec<String> = many
                    .iter()
                    .take(15)
                    .map(|app| format!("{} ({})", app.name, app.id))
                    .collect();
                return Err(Error::invalid(format!(
                    "{query:?} matches {} applications; use one of these ids: {}",
                    many.len(),
                    list.join(", ")
                )));
            }
        }
    }
    Err(Error::invalid(format!(
        "no installed application matches {query:?}"
    )))
}

impl AppEntry {
    /// The name and aliases, lowercase.
    fn names(&self) -> impl Iterator<Item = String> + '_ {
        std::iter::once(&self.name)
            .chain(&self.aliases)
            .map(|name| name.to_lowercase())
    }
}

fn collect_desktop_files(dir: &Path, files: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_desktop_files(&path, files);
        } else if path.extension().is_some_and(|ext| ext == "desktop") {
            files.push(path);
        }
    }
}

/// The desktop entry id of `file` under `dir`: its relative path with `/`
/// turned into `-` and without `.desktop` (Desktop Entry spec, "Desktop File
/// ID").
fn desktop_id(dir: &Path, file: &Path) -> Option<String> {
    let relative = file.strip_prefix(dir).ok()?.with_extension("");
    let parts: Option<Vec<&str>> = relative.iter().map(|part| part.to_str()).collect();
    Some(parts?.join("-"))
}

/// The application described by the text of a `.desktop` file, or `None`
/// when it is not a visible application.
fn parse_entry(id: String, text: &str) -> Option<AppEntry> {
    let mut in_main_group = false;
    let mut name = None;
    let mut aliases = Vec::new();
    let mut is_application = false;
    for line in text.lines().map(str::trim) {
        if line.starts_with('[') {
            in_main_group = line == "[Desktop Entry]";
            continue;
        }
        if !in_main_group || line.starts_with('#') {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let (key, value) = (key.trim(), value.trim());
        let base_key = key.split('[').next().unwrap_or(key);
        match base_key {
            "Type" => is_application = value == "Application",
            "NoDisplay" | "Hidden" if value == "true" => return None,
            "Name" if key == "Name" => name = Some(value.to_owned()),
            "Name" | "GenericName" => aliases.push(value.to_owned()),
            "Keywords" => aliases.extend(
                value
                    .split(';')
                    .map(str::trim)
                    .filter(|k| !k.is_empty())
                    .map(str::to_owned),
            ),
            _ => {}
        }
    }
    let name = name?;
    if !is_application {
        return None;
    }
    aliases.sort();
    aliases.dedup();
    aliases.retain(|alias| *alias != name);
    Some(AppEntry { id, name, aliases })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(dir: &Path, relative: &str, text: &str) {
        let path = dir.join(relative);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn entry(name: &str, extra: &str) -> String {
        format!("[Desktop Entry]\nType=Application\nName={name}\nExec=x\n{extra}")
    }

    #[test]
    fn parses_names_aliases_and_skips_hidden_entries() {
        let app = parse_entry(
            "org.gnome.Nautilus".into(),
            &entry(
                "Files",
                "Name[pt_BR]=Arquivos\nGenericName=File Manager\nKeywords=folder;manager;\n\
                 [Desktop Action new]\nName=New Window\n",
            ),
        )
        .unwrap();
        assert_eq!(app.name, "Files");
        assert_eq!(
            app.aliases,
            ["Arquivos", "File Manager", "folder", "manager"]
        );
        assert!(parse_entry("a".into(), &entry("A", "NoDisplay=true")).is_none());
        assert!(parse_entry("a".into(), &entry("A", "Hidden=true")).is_none());
        assert!(parse_entry("a".into(), "[Desktop Entry]\nType=Link\nName=A\n").is_none());
        assert!(parse_entry("a".into(), "[Desktop Entry]\nType=Application\n").is_none());
    }

    #[test]
    fn loads_ids_from_paths_and_earlier_dirs_win() {
        let user = tempfile::tempdir().unwrap();
        let system = tempfile::tempdir().unwrap();
        write(system.path(), "firefox.desktop", &entry("Firefox", ""));
        write(system.path(), "kde/konsole.desktop", &entry("Konsole", ""));
        write(system.path(), "hidden-by-user.desktop", &entry("Old", ""));
        write(
            user.path(),
            "hidden-by-user.desktop",
            &entry("Old", "NoDisplay=true"),
        );
        write(system.path(), "notes.txt", "not an entry");
        let apps = load(&[
            user.path().into(),
            system.path().into(),
            "/nonexistent".into(),
        ]);
        let ids: Vec<&str> = apps.iter().map(|a| a.id.as_str()).collect();
        assert_eq!(ids, ["firefox", "kde-konsole"]);
    }

    fn catalog() -> Vec<AppEntry> {
        let app = |id: &str, name: &str, aliases: &[&str]| AppEntry {
            id: id.into(),
            name: name.into(),
            aliases: aliases.iter().map(|a| (*a).into()).collect(),
        };
        vec![
            app("firefox", "Firefox", &["Web Browser"]),
            app("firefox_firefox", "Firefox (snap)", &[]),
            app("org.gnome.Nautilus", "Files", &["Arquivos", "File Manager"]),
            app("org.gnome.Terminal", "Terminal", &["shell"]),
            app("org.gnome.TextEditor", "Text Editor", &[]),
            app("org.gnome.Settings", "Settings", &[]),
        ]
    }

    #[test]
    fn finds_by_id_then_name_then_part() {
        let apps = catalog();
        assert_eq!(find(&apps, "firefox").unwrap().id, "firefox");
        assert_eq!(
            find(&apps, "org.gnome.Nautilus.desktop").unwrap().id,
            "org.gnome.Nautilus"
        );
        assert_eq!(find(&apps, "arquivos").unwrap().id, "org.gnome.Nautilus");
        assert_eq!(find(&apps, "TERMINAL").unwrap().id, "org.gnome.Terminal");
        assert_eq!(find(&apps, "browser").unwrap().id, "firefox");
    }

    #[test]
    fn ambiguous_and_unknown_queries_explain_themselves() {
        let apps = catalog();
        let Err(Error::Invalid(message)) = find(&apps, "org.gnome") else {
            panic!("expected an ambiguity error");
        };
        assert!(message.contains("org.gnome.Settings"), "{message}");
        let Err(Error::Invalid(message)) = find(&apps, "photoshop") else {
            panic!("expected a not-found error");
        };
        assert!(message.contains("no installed application"), "{message}");
        assert!(find(&apps, "  ").is_err());
    }
}

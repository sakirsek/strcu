//! The apps the desktop has, from their `.desktop` files. Listing and starting them is not written for Linux yet.

use std::path::{Path, PathBuf};
use std::{env, fs};

use anyhow::Result;

use crate::i18n::Msg;
use crate::sys::apps::App;

pub fn list() -> Result<Vec<App>> {
    super::not_yet()
}

pub fn start(_app: &App) -> Result<()> {
    super::not_yet()
}

pub fn open_url(_url: &str) -> Result<()> {
    super::not_yet()
}

pub fn open(_path: &str) -> Result<()> {
    super::not_yet()
}

pub fn check_open(_path: &str) -> std::result::Result<(), Msg> {
    Err(Msg::new("err.not_on_linux"))
}

/// The folders apps are described in, the user's own first.
fn folders() -> Vec<PathBuf> {
    let var = |name: &str| env::var(name).ok().filter(|v| !v.is_empty());
    let own = var("XDG_DATA_HOME").map(PathBuf::from).or_else(|| var("HOME").map(|h| Path::new(&h).join(".local/share")));
    let all = var("XDG_DATA_DIRS").unwrap_or_else(|| "/usr/local/share:/usr/share".into());
    own.into_iter().chain(all.split(':').map(PathBuf::from)).map(|d| d.join("applications")).collect()
}

/// The languages to look for a name in: "tr_TR.UTF-8" is "tr_TR", then "tr".
fn languages(locale: &str) -> Vec<String> {
    let whole = locale.split(['.', '@']).next().unwrap_or_default();
    let short = whole.split('_').next().unwrap_or_default();
    let mut all: Vec<String> = [whole, short].iter().filter(|l| !l.is_empty()).map(|l| l.to_string()).collect();
    all.dedup();
    all
}

/// A key of the `[Desktop Entry]` part of a file, in the first of the languages it is there in.
fn entry(file: &str, key: &str, languages: &[String]) -> Option<String> {
    let part = file.lines().skip_while(|l| l.trim() != "[Desktop Entry]").skip(1).take_while(|l| !l.starts_with('['));
    let pairs: Vec<_> = part.filter_map(|l| l.split_once('=')).map(|(k, v)| (k.trim(), v.trim())).collect();
    let get = |k: &str| pairs.iter().find(|(name, _)| *name == k).map(|(_, v)| v.to_string());
    languages.iter().find_map(|l| get(&format!("{key}[{l}]"))).or_else(|| get(key)).filter(|v| !v.is_empty())
}

/// The name the user knows an app by, from the name its windows go by.
pub(super) fn name_of(app_id: &str) -> Option<String> {
    // It becomes a file name
    if app_id.is_empty() || app_id.contains(['/', '\0']) {
        return None;
    }
    let locale = ["LC_ALL", "LC_MESSAGES", "LANG"].iter().find_map(|v| env::var(v).ok().filter(|v| !v.is_empty()));
    let languages = languages(&locale.unwrap_or_default());
    let folders = folders();
    let read = |p: PathBuf| fs::read_to_string(p).ok();
    let named = folders.iter().find_map(|d| read(d.join(format!("{app_id}.desktop"))));
    // Some windows go by another name than their file, which then says so
    let file = named.or_else(|| {
        let files = folders.iter().filter_map(|d| fs::read_dir(d).ok()).flatten().flatten().map(|e| e.path());
        files
            .filter(|p| p.extension().is_some_and(|x| x == "desktop"))
            .filter_map(read)
            .find(|f| entry(f, "StartupWMClass", &[]).is_some_and(|c| c.eq_ignore_ascii_case(app_id)))
    })?;
    entry(&file, "Name", &languages)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_in_the_users_language() {
        let file = "# a comment\n[Desktop Entry]\nType=Application\nName=Files\nName[tr]=Dosyalar\nName[pt_BR]=Arquivos\n\
                    Exec=files %U\n\n[Desktop Action new]\nName=New Window\nIcon=other\n";
        let name = |locale: &str| entry(file, "Name", &languages(locale)).unwrap();
        assert_eq!((name("tr_TR.UTF-8"), name("pt_BR.UTF-8")), ("Dosyalar".into(), "Arquivos".into()));
        assert_eq!((name("en_US.UTF-8"), name("C"), name("")), ("Files".into(), "Files".into(), "Files".into()));
        assert_eq!(entry(file, "Icon", &[]), None);
        assert_eq!(languages("tr_TR.UTF-8"), ["tr_TR", "tr"]);
    }

    #[test]
    fn a_window_name_is_no_path() {
        assert_eq!(name_of("../../etc/passwd"), None);
        assert_eq!(name_of(""), None);
    }
}

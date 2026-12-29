//! App icons: the desktop's own, out of its icon theme. Most are drawings (SVG), which are sent as they are: a phone
//! draws them sharper than a picture of them would be.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::{env, fs};

use anyhow::{Context, Result, ensure};

use super::apps::{self, Entry};
use crate::sys::window::WindowInfo;

/// No icon is this big.
const MAX: u64 = 2 << 20;

/// What `png` finds the icon of an app in the list by.
pub fn of_app(id: &str) -> String {
    id.to_string()
}

/// What `png` finds the icon of a window by.
pub fn of_window(w: &WindowInfo) -> String {
    w.class.clone()
}

/// The icon of an app, by its id or by the name its windows go by: a PNG or an SVG, whichever the theme has nearest to
/// `size`.
pub fn png(app: &str, size: u32) -> Result<Vec<u8>> {
    let file = apps::file_of(app);
    let icon = file.as_deref().and_then(|f| Entry::read(f).get("Icon")).unwrap_or(app);
    let path = if icon.starts_with('/') { PathBuf::from(icon) } else { find(icon, size).context("no icon")? };
    read(&path)
}

fn read(path: &Path) -> Result<Vec<u8>> {
    let kind = path.extension().and_then(|e| e.to_str()).unwrap_or_default().to_lowercase();
    ensure!(["png", "svg", "svgz"].contains(&kind.as_str()), "not a kind of picture the panel shows");
    let file = fs::File::open(path)?;
    let mut out = Vec::new();
    match kind.as_str() {
        "svgz" => flate2::read::GzDecoder::new(file).take(MAX).read_to_end(&mut out)?,
        _ => file.take(MAX).read_to_end(&mut out)?,
    };
    ensure!((out.len() as u64) < MAX, "too big for an icon");
    Ok(out)
}

/// A group of an `index.theme` or a KDE settings file.
fn group<'a>(file: &'a str, name: &str) -> impl Iterator<Item = (&'a str, &'a str)> {
    let head = format!("[{name}]");
    let lines = file.lines().skip_while(move |l| l.trim() != head).skip(1).take_while(|l| !l.starts_with('['));
    lines.filter_map(|l| l.split_once('=')).map(|(k, v)| (k.trim(), v.trim()))
}

fn value<'a>(file: &'a str, of: &str, key: &str) -> Option<&'a str> {
    group(file, of).find(|(k, _)| *k == key).map(|(_, v)| v).filter(|v| !v.is_empty())
}

/// The folders icon themes are in.
fn folders() -> Vec<PathBuf> {
    let home = env::var_os("HOME").map(|h| Path::new(&h).join(".icons"));
    home.into_iter().chain(apps::data_folders().into_iter().map(|d| d.join("icons"))).collect()
}

/// The icon theme in use; KDE's own where the settings name none.
fn theme() -> String {
    let own = env::var_os("XDG_CONFIG_HOME").map(PathBuf::from);
    let own = own.or_else(|| env::var_os("HOME").map(|h| Path::new(&h).join(".config")));
    let files = own.iter().flat_map(|d| [d.join("kdeglobals"), d.join("kdedefaults/kdeglobals")]);
    let set = files.chain([PathBuf::from("/etc/xdg/kdeglobals")]).filter_map(|p| fs::read_to_string(p).ok());
    set.filter_map(|f| value(&f, "Icons", "Theme").map(String::from)).next().unwrap_or_else(|| "breeze".into())
}

/// How far a folder of a theme is from the size asked for.
fn distance(index: &str, dir: &str, size: u32) -> u32 {
    let n = |key: &str| value(index, dir, key).and_then(|v| v.parse::<u32>().ok());
    let own = n("Size").unwrap_or(48);
    let (least, most) = match value(index, dir, "Type") {
        Some("Scalable") => (n("MinSize").unwrap_or(own), n("MaxSize").unwrap_or(own)),
        _ => (own, own),
    };
    if size < least { least - size } else { size.saturating_sub(most) }
}

/// The file of an icon: in the theme, in those it builds on, in the one every app puts its own in, or beside them all.
fn find(icon: &str, size: u32) -> Option<PathBuf> {
    if icon.contains(['/', '\0']) {
        return None;
    }
    let folders = folders();
    let (mut themes, mut at) = (vec![theme()], 0);
    while at < themes.len() {
        let (file, builds_on) = in_theme(&folders, &themes[at], icon, size);
        if file.is_some() {
            return file;
        }
        let new: Vec<_> = builds_on.into_iter().filter(|t| t != "hicolor" && !themes.contains(t)).collect();
        themes.extend(new);
        at += 1;
    }
    let (file, _) = in_theme(&folders, "hicolor", icon, size);
    file.or_else(|| apps::data_folders().iter().find_map(|d| in_folder(&d.join("pixmaps"), icon)))
}

/// The icon in one theme, in the size nearest to the one asked for, and the themes this one builds on.
fn in_theme(folders: &[PathBuf], theme: &str, icon: &str, size: u32) -> (Option<PathBuf>, Vec<String>) {
    let places: Vec<_> = folders.iter().map(|d| d.join(theme)).filter(|d| d.is_dir()).collect();
    let Some(index) = places.iter().find_map(|d| fs::read_to_string(d.join("index.theme")).ok()) else {
        return (None, Vec::new());
    };
    let list = |key: &str| {
        let all = value(&index, "Icon Theme", key).unwrap_or_default().split(',').map(|v| v.trim().to_string());
        all.filter(|v| !v.is_empty()).collect::<Vec<_>>()
    };
    let there = list("Directories").into_iter().filter_map(|dir| {
        let file = places.iter().find_map(|p| in_folder(&p.join(&dir), icon))?;
        Some((distance(&index, &dir, size), file))
    });
    (there.min_by_key(|(far, _)| *far).map(|(_, file)| file), list("Inherits"))
}

fn in_folder(dir: &Path, icon: &str) -> Option<PathBuf> {
    // Some name the file and not the icon
    let named = [".png", ".svg"].iter().any(|e| icon.ends_with(e)).then(|| dir.join(icon));
    named.into_iter().chain(["svg", "png", "svgz"].iter().map(|e| dir.join(format!("{icon}.{e}")))).find(|p| p.is_file())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_nearest_size_of_a_theme() {
        let index = "[Icon Theme]\nInherits=a,b\nDirectories=16/apps,48/apps,any/apps\n[16/apps]\nSize=16\nType=Fixed\n\
                     [48/apps]\nSize=48\nType=Threshold\n[any/apps]\nSize=64\nMinSize=32\nMaxSize=256\nType=Scalable\n";
        let far = |dir, size| distance(index, dir, size);
        assert_eq!((far("16/apps", 64), far("48/apps", 64), far("any/apps", 64)), (48, 16, 0));
        assert_eq!((far("any/apps", 16), far("16/apps", 16)), (16, 0));
        assert_eq!(value(index, "Icon Theme", "Inherits"), Some("a,b"));
        assert_eq!(value(index, "Icon Theme", "Size"), None);
    }

    #[test]
    fn an_icon_name_is_no_path() {
        assert_eq!(find("../../../etc/passwd", 64), None);
        assert!(png("strcu.no.such.app", 64).is_err());
    }

    #[test]
    fn the_apps_here_have_their_icons() {
        // On a desktop nearly every app has one; a build server may have neither apps nor themes
        let apps = apps::list().unwrap();
        let with = apps.iter().filter(|a| png(&of_app(&a.id), 64).is_ok()).count();
        println!("{with} of {} apps have an icon", apps.len());
        if folders().iter().any(|d| d.join("breeze/index.theme").is_file()) {
            assert!(with * 10 >= apps.len() * 8, "{with} of {}", apps.len());
        }
    }
}

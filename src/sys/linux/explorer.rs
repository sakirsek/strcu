//! What is selected in the file manager in front, KDE's Dolphin: read from what it says for screen readers (a11y.rs),
//! as it has no other way to ask.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use anyhow::Result;

use super::a11y::{Asked, Bus, Into, part_of, role, state};
use super::window;

/// The paths selected in the Dolphin window in front (its open tab); empty when the window in front is another
/// program's or nothing is selected. Items that are not files on this computer (the trash, a phone) are left out.
pub fn selected() -> Result<Vec<PathBuf>> {
    let front = window::foreground().map(|w| window::of(w.hwnd)).transpose()?;
    let Some(front) = front.filter(|w| w.app_id == "org.kde.dolphin") else { return Ok(Vec::new()) };
    static BUS: Mutex<Option<Bus>> = Mutex::new(None);
    let mut bus = BUS.lock().unwrap_or_else(|e| e.into_inner());
    if bus.as_ref().is_none_or(|b| b.is_over()) {
        *bus = Some(Bus::open()?);
    }
    let bus = bus.as_ref().expect("opened above");
    // Not into the lists: one is asked below for its items' states alone
    let Some(things) = bus.look(&Asked::window(&front, Into::ButLists))? else { return Ok(Vec::new()) };
    let mut picked = Vec::new();
    for list in things.iter().filter(|n| n.role == role::LIST && n.has(state::SHOWING)) {
        // Its side panels: the tree of folders in one is a list like the files, with the open folder selected
        if part_of(&things, list).role == role::PANEL {
            continue;
        }
        // Any other list has no folder
        let Some(folder) = folder_in(&bus.description(list)?) else { continue };
        let items = bus.items(list)?;
        let is = |state: u64| move |i: &&super::a11y::Item| i.state & state != 0;
        if !items.iter().any(|i| is(state::SELECTED)(&i)) {
            continue;
        }
        let here = match items.iter().any(|i| is(state::EXPANDED)(&i)) {
            false => bus.names(items.iter().filter(is(state::SELECTED))).into_iter().map(|n| folder.join(n)).collect(),
            true => {
                let lines = bus.names(&items).into_iter().zip(&items);
                let lines = lines.map(|(n, i)| (n, i.state & state::EXPANDED != 0, i.state & state::SELECTED != 0));
                in_open_folders(&folder, lines, |p| p.symlink_metadata().is_ok())
            }
        };
        // With two folders side by side both can have a selection; the one with the focus is meant
        let focused = list.has(state::FOCUSED) || items.iter().any(|i| is(state::FOCUSED)(&i));
        picked.push((!focused, here));
    }
    picked.sort_by_key(|(other, _)| *other);
    let files: Vec<PathBuf> = picked.into_iter().next().map(|(_, here)| here).unwrap_or_default();
    Ok(files.into_iter().filter(|p| p.symlink_metadata().is_ok()).collect())
}

/// The folder a file list says it shows: "in a grid layout in location file:///home/me", in the user's language, which
/// may go on after it.
fn folder_in(text: &str) -> Option<PathBuf> {
    let url = &text[text.find("file:///")? + "file://".len()..];
    // A name may have spaces in it, so the longest one that is there counts
    let ends = url.char_indices().filter(|(_, c)| c.is_whitespace()).map(|(i, _)| i).chain([url.len()]);
    let folders: Vec<PathBuf> = ends.map(|end| PathBuf::from(decoded(&url[..end]))).collect();
    folders.into_iter().rev().find(|p| p.is_dir())
}

/// A path out of a web address: "%25" is "%".
fn decoded(url: &str) -> String {
    let mut out = Vec::with_capacity(url.len());
    let mut rest = url.as_bytes();
    while let Some((&b, more)) = rest.split_first() {
        let hex = more.get(..2).and_then(|h| std::str::from_utf8(h).ok()).and_then(|h| u8::from_str_radix(h, 16).ok());
        rest = match (b, hex) {
            (b'%', Some(byte)) => {
                out.push(byte);
                &more[2..]
            }
            _ => {
                out.push(b);
                more
            }
        };
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// The selected ones of a list in which folders are opened in place, their files following them. Nothing tells which
/// folder a line belongs to, but a name is in a folder only once: `a` after `sub` and its own `a` is the outer one.
/// `lines` are name, opened, selected.
fn in_open_folders(folder: &Path, lines: impl Iterator<Item = (String, bool, bool)>, there: impl Fn(&Path) -> bool) -> Vec<PathBuf> {
    let mut open: Vec<(PathBuf, HashSet<String>)> = vec![(folder.to_path_buf(), HashSet::new())];
    let mut out = Vec::new();
    for (name, opened, selected) in lines {
        while open.len() > 1 && open.last().is_some_and(|(f, seen)| seen.contains(&name) || !there(&f.join(&name))) {
            open.pop();
        }
        let (f, seen) = open.last_mut().expect("the first one stays");
        let path = f.join(&name);
        seen.insert(name);
        if selected {
            out.push(path.clone());
        }
        if opened {
            open.push((path, HashSet::new()));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_folder_out_of_a_sentence() {
        let dir = std::env::temp_dir().join(format!("strcu-list-{}", std::process::id()));
        let odd = dir.join("Yeni klasör %20 #1");
        std::fs::create_dir_all(&odd).unwrap();
        let url = format!("file://{}/Yeni klasör %2520 %231", dir.display());
        let found = ["in a grid layout in location URL", "URL konumunda", "URL"].map(|t| folder_in(&t.replace("URL", &url)));
        let gone = folder_in(&format!("in location file://{}/gone", dir.display()));
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(found, [Some(odd.clone()), Some(odd.clone()), Some(odd)]);
        assert_eq!((gone, folder_in("in location trash:/"), folder_in("")), (None, None, None));
    }

    #[test]
    fn a_file_in_a_folder_opened_in_place() {
        let files = ["/d/sub", "/d/sub/a", "/d/sub/in", "/d/sub/in/a", "/d/sub/z", "/d/a", "/d/b"].map(PathBuf::from);
        let there = |p: &Path| files.iter().any(|f| f == p);
        let list = |picked: &[usize]| {
            let lines = [("sub", true), ("in", true), ("a", false), ("a", false), ("z", false), ("a", false), ("b", false)];
            let lines = lines.into_iter().enumerate().map(|(i, (n, open))| (n.to_string(), open, picked.contains(&i)));
            in_open_folders(Path::new("/d"), lines, there).iter().map(|p| p.display().to_string()).collect::<Vec<_>>()
        };
        assert_eq!(list(&[2, 3, 5]), ["/d/sub/in/a", "/d/sub/a", "/d/a"]);
        assert_eq!(list(&[0, 4, 6]), ["/d/sub", "/d/sub/z", "/d/b"]);
    }
}

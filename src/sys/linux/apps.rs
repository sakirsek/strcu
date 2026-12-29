//! The apps the desktop has, from their `.desktop` files: listing, naming and starting them.

use std::collections::HashSet;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;
use std::{env, fs, thread};

use anyhow::{Result, bail};

use super::eyes;
use crate::i18n::Msg;
use crate::sys::apps::App;

fn var(name: &str) -> Option<String> {
    env::var(name).ok().filter(|v| !v.is_empty())
}

/// The folders data that comes with programs is in, the user's own first.
pub(super) fn data_folders() -> Vec<PathBuf> {
    let own = var("XDG_DATA_HOME").map(PathBuf::from).or_else(|| var("HOME").map(|h| Path::new(&h).join(".local/share")));
    let all = var("XDG_DATA_DIRS").unwrap_or_else(|| "/usr/local/share:/usr/share".into());
    let mut out: Vec<PathBuf> = own.into_iter().chain(all.split(':').map(PathBuf::from)).collect();
    let mut seen = HashSet::new();
    out.retain(|d| d.is_absolute() && seen.insert(d.clone()));
    out
}

/// The languages to look for a name in: "tr_TR.UTF-8" is "tr_TR", then "tr".
fn languages(locale: &str) -> Vec<String> {
    let whole = locale.split(['.', '@']).next().unwrap_or_default();
    let short = whole.split('_').next().unwrap_or_default();
    let mut all: Vec<String> = [whole, short].iter().filter(|l| !l.is_empty()).map(|l| l.to_string()).collect();
    all.dedup();
    all
}

fn my_languages() -> Vec<String> {
    languages(&["LC_ALL", "LC_MESSAGES", "LANG"].iter().find_map(|v| var(v)).unwrap_or_default())
}

/// The `[Desktop Entry]` part of a file.
pub(super) struct Entry<'a>(Vec<(&'a str, &'a str)>);

impl<'a> Entry<'a> {
    pub fn read(file: &'a str) -> Entry<'a> {
        let part = file.lines().skip_while(|l| l.trim() != "[Desktop Entry]").skip(1).take_while(|l| !l.starts_with('['));
        Entry(part.filter_map(|l| l.split_once('=')).map(|(k, v)| (k.trim(), v.trim())).collect())
    }

    pub fn get(&self, key: &str) -> Option<&'a str> {
        self.0.iter().find(|(k, _)| *k == key).map(|(_, v)| *v).filter(|v| !v.is_empty())
    }

    /// The key in the first of the languages it is there in.
    fn in_one_of(&self, key: &str, languages: &[String]) -> Option<&'a str> {
        languages.iter().find_map(|l| self.get(&format!("{key}[{l}]"))).or_else(|| self.get(key))
    }

    fn says(&self, key: &str) -> bool {
        self.get(key) == Some("true")
    }

    /// Whether a list ("KDE;GNOME;") names one of these.
    fn names(&self, key: &str, these: &[&str]) -> Option<bool> {
        self.get(key).map(|v| v.split(';').any(|d| these.contains(&d)))
    }

    /// Whether it is in the start menu of this desktop.
    fn is_app(&self, desktop: &[&str]) -> bool {
        self.get("Type") == Some("Application")
            && !self.says("NoDisplay")
            && !self.says("Hidden")
            && self.names("OnlyShowIn", desktop) != Some(false)
            && self.names("NotShowIn", desktop) != Some(true)
            && self.get("TryExec").is_none_or(is_installed)
    }
}

/// Whether a program is there: a full path, or a name looked for where programs are.
fn is_installed(program: &str) -> bool {
    match program.starts_with('/') {
        true => Path::new(program).exists(),
        false => env::split_paths(&env::var_os("PATH").unwrap_or_default()).any(|d| d.join(program).is_file()),
    }
}

/// Every `.desktop` file with the id it goes by (its path below `applications`, with `-` for `/`). Of two with the
/// same id the first counts, which is how a user changes or hides an app that came with the system.
fn files() -> Vec<(String, PathBuf)> {
    fn walk(dir: &Path, before: &str, deep: u8, out: &mut Vec<(String, PathBuf)>) {
        for e in fs::read_dir(dir).into_iter().flatten().flatten() {
            let (name, path) = (e.file_name().to_string_lossy().into_owned(), e.path());
            if name.ends_with(".desktop") {
                out.push((format!("{before}{name}"), path));
            } else if deep > 0 && path.is_dir() {
                walk(&path, &format!("{before}{name}-"), deep - 1, out);
            }
        }
    }
    let mut out = Vec::new();
    for d in data_folders() {
        walk(&d.join("applications"), "", 3, &mut out);
    }
    let mut seen = HashSet::new();
    out.retain(|(id, _)| seen.insert(id.clone()));
    out
}

/// The apps the start menu shows, sorted by name.
pub fn list() -> Result<Vec<App>> {
    let (languages, desktop) = (my_languages(), var("XDG_CURRENT_DESKTOP").unwrap_or_else(|| "KDE".into()));
    let desktop: Vec<&str> = desktop.split(':').collect();
    let mut out: Vec<App> = files()
        .into_iter()
        .filter_map(|(id, path)| {
            let file = fs::read_to_string(path).ok()?;
            let e = Entry::read(&file);
            let name = e.in_one_of("Name", &languages).filter(|_| e.is_app(&desktop))?;
            Some(App { name: name.to_string(), id, store: false })
        })
        .collect();
    out.sort_by_key(|a| a.name.to_lowercase());
    Ok(out)
}

/// The file of the app whose windows go by this name.
pub(super) fn file_of(app_id: &str) -> Option<String> {
    if app_id.is_empty() {
        return None;
    }
    let files = files();
    let named = |id: &str| files.iter().find(|(i, _)| i.strip_suffix(".desktop") == Some(id) || i == id);
    if let Some((_, path)) = named(app_id).or_else(|| named(&app_id.to_lowercase())) {
        return fs::read_to_string(path).ok();
    }
    // Some windows go by another name than their file, which then says so
    files.iter().filter_map(|(_, p)| fs::read_to_string(p).ok()).find(|f| {
        let class = Entry::read(f).get("StartupWMClass");
        class.is_some_and(|c| c.eq_ignore_ascii_case(app_id))
    })
}

/// The name the user knows an app by, from the name its windows go by.
pub(super) fn name_of(app_id: &str) -> Option<String> {
    let file = file_of(app_id)?;
    Entry::read(&file).in_one_of("Name", &my_languages()).map(String::from)
}

/// A program of the desktop's. Where the service started us it is started by the user's own service manager instead:
/// what belongs to StrCu's service is closed when that stops.
fn desktop(program: &str) -> Command {
    if !eyes::is_guest() {
        return Command::new(program);
    }
    let mut cmd = Command::new("systemd-run");
    cmd.args(["--user", "--quiet", "--collect", "--wait", "--property=KillMode=process", "--", program]);
    cmd
}

/// Runs one of the desktop's own helpers, which hand the app over to the desktop and end: nothing of ours goes with
/// it, and it stays open when StrCu stops.
fn ask_desktop(cmd: &mut Command) -> Result<()> {
    let mut child = cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn()?;
    let (tx, rx) = mpsc::channel();
    // Waited for on a thread, so one that takes long does not hold the panel up
    thread::spawn(move || {
        let _ = tx.send(child.wait());
    });
    match rx.recv_timeout(Duration::from_secs(8)) {
        Ok(Ok(end)) if !end.success() => bail!("it ended with {end}"),
        Ok(Err(e)) => Err(e.into()),
        _ => Ok(()),
    }
}

/// Launches an app taken from `list`.
pub fn start(app: &App) -> Result<()> {
    let name = app.id.strip_suffix(".desktop").unwrap_or(&app.id);
    let started = match is_installed("kstart") {
        true => ask_desktop(desktop("kstart").args(["--application", name])),
        false => ask_desktop(desktop("gtk-launch").arg(&app.id)),
    };
    started.map_err(|e| e.context(Msg::new("err.launch_failed")))
}

/// Opens a web page in the default browser. Only fixed https addresses from StrCu itself come here.
pub fn open_url(url: &str) -> Result<()> {
    anyhow::ensure!(url.starts_with("https://"), "not a web address");
    ask_desktop(desktop("xdg-open").arg(url)).map_err(|e| e.context(Msg::new("err.launch_failed")))
}

/// Opens a file, a folder or a web page the way a double-click would (macros). Programs and scripts are refused, by
/// their name (`check_open`) and here by what is in them, so nothing runs that is not already an app.
pub fn open(path: &str) -> Result<()> {
    check_open(path)?;
    let p = path.trim();
    let failed = || Msg::new("err.open_failed").with("path", p);
    let mut what = PathBuf::from(p);
    if p.starts_with('/') {
        // Where a link leads counts, not what it is called
        what = fs::canonicalize(p).map_err(|_| failed())?;
        check_open(&what.to_string_lossy())?;
        let mut start = [0u8; 4];
        let read = what.is_file() && fs::File::open(&what).and_then(|mut f| f.read(&mut start)).is_ok();
        if read && (start.starts_with(b"#!") || start == *b"\x7fELF") {
            bail!(Msg::new("err.open_program").with("ext", what.file_name().unwrap_or_default().to_string_lossy().into_owned()));
        }
    }
    ask_desktop(desktop("xdg-open").arg(&what)).map_err(|e| e.context(failed()))
}

/// What a macro may open: a web page (http, https), or a file or folder by its full path that is not a
/// program, a script or an app's file.
pub fn check_open(path: &str) -> std::result::Result<(), Msg> {
    let p = path.trim();
    if p.len() > 1000 || p.contains(['\0', '\n']) {
        return Err(Msg::new("err.open_path"));
    }
    let lower = p.to_lowercase();
    if lower.starts_with("https://") || lower.starts_with("http://") {
        return Ok(());
    }
    if !p.starts_with('/') {
        return Err(Msg::new("err.open_path"));
    }
    let name = lower.trim_end_matches('/').rsplit('/').next().unwrap_or_default();
    match name.rsplit_once('.').map(|(_, e)| e) {
        Some(ext) if PROGRAMS.contains(&ext) => Err(Msg::new("err.open_program").with("ext", ext)),
        _ => Ok(()),
    }
}

/// Files that run, or install something, when they are opened.
const PROGRAMS: &[&str] = &[
    "desktop", "sh", "bash", "zsh", "fish", "csh", "ksh", "run", "bin", "appimage", "out", "py", "pyw", "pl", "rb", "lua",
    "js", "jar", "exe", "msi", "bat", "cmd", "com", "scr", "ps1", "vbs", "lnk", "url", "flatpak", "flatpakref", "flatpakrepo",
    "snap", "deb", "rpm", "zst", "service", "kwinscript", "plasmoid",
];

#[cfg(test)]
mod tests {
    use super::*;

    const FILE: &str = "# a comment\n[Desktop Entry]\nType=Application\nName=Files\nName[tr]=Dosyalar\nName[pt_BR]=Arquivos\n\
                        Exec=files %U\nOnlyShowIn=KDE;\n\n[Desktop Action new]\nName=New Window\nIcon=other\n";

    #[test]
    fn a_name_in_the_users_language() {
        let name = |locale: &str| Entry::read(FILE).in_one_of("Name", &languages(locale)).unwrap();
        assert_eq!((name("tr_TR.UTF-8"), name("pt_BR.UTF-8")), ("Dosyalar", "Arquivos"));
        assert_eq!((name("en_US.UTF-8"), name("C"), name("")), ("Files", "Files", "Files"));
        assert_eq!(Entry::read(FILE).get("Icon"), None);
        assert_eq!(languages("tr_TR.UTF-8"), ["tr_TR", "tr"]);
    }

    #[test]
    fn what_the_start_menu_shows() {
        let shown = |more: &str| Entry::read(&FILE.replace("Type=", &format!("{more}\nType="))).is_app(&["KDE"]);
        assert!(shown(""));
        assert!(!shown("NoDisplay=true") && !shown("Hidden=true") && !shown("NotShowIn=GNOME;KDE;"));
        assert!(!shown("TryExec=strcu-no-such-program") && shown("TryExec=sh"));
        assert!(!Entry::read(FILE).is_app(&["GNOME"]));
    }

    #[test]
    fn what_macros_may_open() {
        assert!(check_open("https://example.com/a?b=c").is_ok());
        assert!(check_open("/home/me/Belgeler/rapor.xlsx").is_ok());
        assert!(check_open("/home/me/Fotoğraflar/").is_ok());
        for program in ["/usr/share/applications/a.desktop", "/home/me/kur.SH", "/home/me/a.AppImage", "/x/y.py/"] {
            assert_eq!(check_open(program).unwrap_err().code, "err.open_program", "{program}");
        }
        for odd in ["notepad", "file:///home/me/a.txt", "../a.txt", "-h", "~/a.txt", "/a\n/b"] {
            assert_eq!(check_open(odd).unwrap_err().code, "err.open_path", "{odd}");
        }
    }

    #[test]
    fn a_script_by_another_name_is_not_opened() {
        let dir = env::temp_dir().join(format!("strcu-open-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("notes.txt"), "#!/bin/sh\n").unwrap();
        fs::write(dir.join("real.sh"), "").unwrap();
        std::os::unix::fs::symlink(dir.join("real.sh"), dir.join("link.txt")).unwrap();
        let code = |name: &str| open(&dir.join(name).to_string_lossy()).unwrap_err().downcast::<Msg>().unwrap().code;
        let codes = (code("notes.txt"), code("link.txt"), code("missing.txt"));
        fs::remove_dir_all(&dir).unwrap();
        assert_eq!(codes, ("err.open_program", "err.open_program", "err.open_failed"));
    }
}

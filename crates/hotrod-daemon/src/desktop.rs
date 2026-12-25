//! Installed apps, open windows, and which project the user is working in.
//!
//! Opening apps works on any desktop. Seeing and placing windows needs an adapter, and there is one for sway.

use std::collections::HashMap;
use std::fs;
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use hotrod_core::agent::project_root;
use hotrod_core::system::{Place, Window};
use serde_json::Value;

/// An app from a desktop entry.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct App {
    pub id: String,
    pub name: String,
    generic: String,
    exec: String,
    terminal: bool,
    categories: String,
    mime: String,
    shown: bool,
}

fn entry(id: &str, text: &str) -> Option<App> {
    let mut app = App { id: id.into(), shown: true, ..App::default() };
    let mut here = false;
    let mut kind = "";
    for line in text.lines().map(str::trim) {
        if line.starts_with('[') {
            here = line == "[Desktop Entry]";
            continue;
        }
        let Some((key, value)) = line.split_once('=').filter(|_| here) else { continue };
        let value = value.trim();
        match key.trim() {
            "Type" => kind = value,
            "Name" => app.name = value.into(),
            "GenericName" => app.generic = value.into(),
            "Exec" => app.exec = value.into(),
            "Terminal" => app.terminal = value == "true",
            "Categories" => app.categories = value.into(),
            "MimeType" => app.mime = value.into(),
            "NoDisplay" => app.shown &= value != "true",
            "Hidden" if value == "true" => return None,
            _ => {}
        }
    }
    (kind == "Application" && !app.exec.is_empty() && !app.name.is_empty()).then_some(app)
}

/// Every installed app. The user's own entries come before the system's.
pub fn apps(home: &Path) -> Vec<App> {
    let data = std::env::var("XDG_DATA_DIRS").unwrap_or_default();
    let user = std::env::var("USER").unwrap_or_default();
    let mut dirs = vec![home.join(".local/share"), home.join(".local/share/flatpak/exports/share"), home.join(".nix-profile/share"), home.join(".local/state/nix/profile/share")];
    dirs.extend(data.split(':').filter(|d| !d.is_empty()).map(PathBuf::from));
    dirs.extend([format!("/etc/profiles/per-user/{user}/share"), "/run/current-system/sw/share".into(), "/var/lib/flatpak/exports/share".into(), "/usr/local/share".into(), "/usr/share".into()].map(PathBuf::from));
    let mut out: Vec<App> = Vec::new();
    for dir in dirs {
        for e in fs::read_dir(dir.join("applications")).into_iter().flatten().flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            let Some(id) = name.strip_suffix(".desktop") else { continue };
            if !out.iter().any(|a| a.id == id)
                && let Some(app) = fs::read_to_string(e.path()).ok().and_then(|t| entry(id, &t))
            {
                out.push(app);
            }
        }
    }
    out
}

/// The app someone means by a name, a kind such as "browser", or an id. The error lists what is close.
pub fn find<'a>(apps: &'a [App], asked: &str, terminal: Option<&str>) -> Result<&'a App> {
    let wanted = asked.trim().trim_end_matches(".desktop").to_lowercase();
    let last = |id: &str| id.rsplit('.').next().unwrap_or(id).to_lowercase();
    let exact = |a: &&App| a.name.to_lowercase() == wanted || a.id.to_lowercase() == wanted || last(&a.id) == wanted;
    if let Some(a) = apps.iter().find(|a| exact(a) && a.shown).or_else(|| apps.iter().find(exact)) {
        return Ok(a);
    }
    let kind = match wanted.as_str() {
        "terminal" | "console" | "shell" => {
            if let Some(a) = terminal.and_then(|t| apps.iter().find(|a| last(&a.id) == t.to_lowercase())) {
                return Ok(a);
            }
            Some("TerminalEmulator")
        }
        "browser" | "web browser" => Some("WebBrowser"),
        "files" | "file manager" => Some("FileManager"),
        "editor" | "text editor" | "code editor" => Some("TextEditor"),
        _ => None,
    };
    if let Some(k) = kind
        // Variants such as "foot-server" have longer names than the app itself.
        && let Some(a) = apps.iter().filter(|a| a.shown && a.categories.split(';').any(|c| c == k) && !["server", "client"].iter().any(|v| a.id.to_lowercase().contains(v))).min_by_key(|a| last(&a.id).len())
    {
        return Ok(a);
    }
    let near: Vec<&App> = apps.iter().filter(|a| a.shown && wanted.len() > 2 && [&a.name, &a.id, &a.generic].iter().any(|t| t.to_lowercase().contains(&wanted))).collect();
    if let [one] = near[..] {
        return Ok(one);
    }
    let mut names: Vec<&str> = if near.is_empty() { apps.iter().filter(|a| a.shown).map(|a| a.name.as_str()).collect() } else { near.iter().map(|a| a.name.as_str()).collect() };
    names.sort_unstable();
    names.truncate(60);
    bail!("no app is called \"{asked}\". {}: {}", if near.is_empty() { "The installed apps are" } else { "Close ones are" }, names.join(", "))
}

/// Split an Exec line into words and fill in what to open.
fn command(exec: &str, open: Option<&Path>) -> Vec<String> {
    let (mut words, mut word, mut quoted, mut any) = (Vec::new(), String::new(), false, false);
    let mut chars = exec.chars();
    while let Some(c) = chars.next() {
        match c {
            '"' => (quoted, any) = (!quoted, true),
            '\\' if quoted => word.extend(chars.next()),
            ' ' | '\t' if !quoted => {
                if any || !word.is_empty() {
                    words.push(std::mem::take(&mut word));
                }
                any = false;
            }
            c => word.push(c),
        }
    }
    if any || !word.is_empty() {
        words.push(word);
    }
    words.into_iter().filter_map(|w| match w.as_str() {
        "%f" | "%F" | "%u" | "%U" => open.map(|p| p.display().to_string()),
        // The rest are icons and names, which no app needs.
        _ if w.len() == 2 && w.starts_with('%') && w != "%%" => None,
        _ => Some(w.replace("%%", "%")),
    }).collect()
}

impl App {
    /// Whether it can be given a folder, rather than only be started in one.
    fn takes_folders(&self) -> bool {
        self.mime.contains("inode/directory") || self.categories.split(';').any(|c| ["TextEditor", "IDE", "FileManager"].contains(&c))
    }

    fn is_terminal(&self) -> bool {
        self.categories.split(';').any(|c| c == "TerminalEmulator")
    }

    /// Whether this window looks like it belongs to the app.
    fn owns(&self, window: &str) -> bool {
        let w = window.to_lowercase();
        let program = command(&self.exec, None).first().and_then(|c| c.rsplit('/').next().map(str::to_lowercase)).unwrap_or_default();
        !w.is_empty() && (w == self.id.to_lowercase() || w == self.name.to_lowercase() || w == program || self.id.to_lowercase().ends_with(&format!(".{w}")))
    }
}

/// Start an app as a service of its own, so that it lives on when Hotrod stops. Returns the service's name.
pub async fn launch(app: &App, open: Option<&Path>, home: &Path) -> Result<String> {
    let folder = match open {
        Some(p) if p.is_dir() => p,
        Some(p) => p.parent().unwrap_or(home),
        None => home,
    };
    let given = open.filter(|p| !p.is_dir() || app.takes_folders());
    let mut words = command(&app.exec, given);
    // Whoever starts it, such as systemd or a terminal, may look for programs in fewer places than Hotrod does.
    let program = words.first().context("the app has no command")?;
    if !program.contains('/') {
        words[0] = crate::sandbox::program("", program).with_context(|| format!("{program} is not installed"))?.display().to_string();
    }
    if app.terminal {
        let terminal = std::env::var("TERMINAL").ok().filter(|t| !t.is_empty());
        let known = ["xdg-terminal-exec", "foot", "alacritty", "kitty", "ghostty", "wezterm", "konsole", "xterm"];
        let terminal = terminal.into_iter().chain(known.map(String::from)).find_map(|t| crate::sandbox::program("", &t).ok()).context("there is no terminal to run it in")?;
        let mut around = vec![terminal.display().to_string()];
        if !around[0].ends_with("xdg-terminal-exec") {
            around.push("-e".into());
        }
        words.splice(0..0, around);
    }
    let id: String = app.id.chars().filter(|c| c.is_ascii_alphanumeric()).take(40).collect();
    let unit = format!("app-hotrod-{id}-{}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?.as_millis());
    let mut c = tokio::process::Command::new("systemd-run");
    c.args(["--user", "--collect", "--quiet", "--slice=app.slice", &format!("--unit={unit}"), &format!("--description={}", app.name)]);
    c.arg(format!("--working-directory={}", folder.display()));
    // A service that started before the desktop lacks these, but then systemd usually has them.
    for name in ["WAYLAND_DISPLAY", "DISPLAY", "SWAYSOCK", "XDG_CURRENT_DESKTOP", "XDG_SESSION_TYPE", "XDG_DATA_DIRS", "XDG_CONFIG_DIRS", "TERMINAL", "EDITOR", "VISUAL", "BROWSER", "XCURSOR_THEME", "XCURSOR_SIZE", "QT_QPA_PLATFORMTHEME", "GTK_THEME"] {
        if let Ok(v) = std::env::var(name) {
            c.arg(format!("--setenv={name}={v}"));
        }
    }
    c.arg(format!("--setenv=PATH={}", crate::sandbox::search_path().to_string_lossy()));
    let out = c.arg("--").args(&words).env("PATH", crate::sandbox::search_path()).stdin(Stdio::null()).output().await.context("systemd-run is not installed")?;
    if !out.status.success() {
        bail!("{} could not be started: {}", app.name, String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(unit)
}

/// Sway, spoken to over its own socket.
pub struct Sway(PathBuf);

impl Sway {
    /// The running sway, if there is one.
    pub fn find() -> Option<Self> {
        let known = std::env::var_os("SWAYSOCK").map(PathBuf::from).filter(|p| UnixStream::connect(p).is_ok());
        known.or_else(|| {
            let dir = PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR")?);
            fs::read_dir(dir).ok()?.flatten().map(|e| e.path()).filter(|p| p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("sway-ipc."))).find(|p| UnixStream::connect(p).is_ok())
        }).map(Self)
    }

    fn ask(&self, kind: u32, text: &str) -> Result<Value> {
        let mut s = UnixStream::connect(&self.0).context("sway does not answer")?;
        s.set_read_timeout(Some(Duration::from_secs(5)))?;
        let mut message = b"i3-ipc".to_vec();
        message.extend((text.len() as u32).to_ne_bytes());
        message.extend(kind.to_ne_bytes());
        message.extend(text.as_bytes());
        s.write_all(&message)?;
        let mut head = [0u8; 14];
        s.read_exact(&mut head)?;
        let size = u32::from_ne_bytes([head[6], head[7], head[8], head[9]]) as usize;
        if &head[..6] != b"i3-ipc" || size > 64 * 1024 * 1024 {
            bail!("sway answered in an unknown form");
        }
        let mut body = vec![0; size];
        s.read_exact(&mut body)?;
        Ok(serde_json::from_slice(&body)?)
    }

    fn run(&self, command: &str) -> Result<()> {
        let answer = self.ask(0, command)?;
        if let Some(bad) = answer.as_array().into_iter().flatten().find(|r| r["success"] != true) {
            bail!("sway refused: {}", bad["error"].as_str().unwrap_or("no reason given"));
        }
        Ok(())
    }

    pub fn windows(&self) -> Result<Vec<Window>> {
        let mut out = Vec::new();
        collect(&self.ask(4, "")?, "", &mut out);
        Ok(out)
    }

    pub fn move_to(&self, window: i64, workspace: &str) -> Result<()> {
        self.run(&format!("[con_id={window}] move container to {}", target(workspace)?))
    }

    pub fn focus(&self, window: i64) -> Result<()> {
        self.run(&format!("[con_id={window}] focus"))
    }

    pub fn show(&self, workspace: &str) -> Result<()> {
        self.run(&target(workspace)?)
    }

    /// The lowest numbered workspace with nothing on it.
    pub fn free_workspace(&self) -> Result<String> {
        let used = self.windows()?;
        let taken = |n: &u32| used.iter().any(|w| w.workspace == n.to_string() || w.workspace.starts_with(&format!("{n}:")));
        Ok((1..=100).find(|n| !taken(n)).unwrap_or(1).to_string())
    }
}

/// A workspace as sway wants it named. Anything that could end the name and start another command is refused.
fn target(workspace: &str) -> Result<String> {
    let w = workspace.trim();
    if w.is_empty() || w.chars().count() > 40 || !w.chars().all(|c| c.is_alphanumeric() || " :._-".contains(c)) {
        bail!("\"{workspace}\" is not a workspace name");
    }
    if ["next", "prev", "current", "number", "back_and_forth", "next_on_output", "prev_on_output"].contains(&w.to_lowercase().as_str()) {
        bail!("give the workspace's own name or number");
    }
    Ok(if w.chars().all(|c| c.is_ascii_digit()) { format!("workspace number {w}") } else { format!("workspace \"{w}\"") })
}

fn collect(node: &Value, workspace: &str, out: &mut Vec<Window>) {
    let name = node["name"].as_str().unwrap_or_default();
    let workspace = match node["type"].as_str() {
        Some("workspace") if name == "__i3_scratch" => "scratchpad",
        Some("workspace") => name,
        _ => workspace,
    };
    if let (Some(pid), Some(id)) = (node["pid"].as_u64(), node["id"].as_i64()) {
        let app = node["app_id"].as_str().or(node["window_properties"]["class"].as_str()).unwrap_or_default();
        out.push(Window { id, app: app.into(), title: name.into(), workspace: workspace.into(), focused: node["focused"] == true, pid: pid as u32 });
    }
    for n in ["nodes", "floating_nodes"].iter().flat_map(|k| node[k].as_array().into_iter().flatten()) {
        collect(n, workspace, out);
    }
}

/// The project a window is about: where the newest program in it runs, such as a shell or an editor in a terminal.
pub fn project_of(pid: u32, home: &Path) -> Option<PathBuf> {
    let mut children: HashMap<u32, Vec<u32>> = HashMap::new();
    for e in fs::read_dir("/proc").ok()?.flatten() {
        if let Some(p) = e.file_name().to_str().and_then(|n| n.parse::<u32>().ok())
            && let Some(parent) = parent(p)
        {
            children.entry(parent).or_default().push(p);
        }
    }
    let (mut all, mut at) = (vec![pid], 0);
    while at < all.len() && all.len() < 500 {
        all.extend(children.get(&all[at]).into_iter().flatten());
        at += 1;
    }
    all.sort_unstable();
    all.iter().rev().find_map(|p| project_root(home, &fs::read_link(format!("/proc/{p}/cwd")).ok()?))
}

/// Whether a terminal window is there to type in, rather than to hold one program such as an editor.
fn runs_a_shell(pid: u32) -> bool {
    const SHELLS: &[&str] = &["sh", "bash", "zsh", "fish", "nu", "dash", "ksh", "elvish", "xonsh"];
    fs::read_dir("/proc").into_iter().flatten().flatten().filter_map(|e| e.file_name().to_str()?.parse::<u32>().ok())
        .any(|p| parent(p) == Some(pid) && fs::read_to_string(format!("/proc/{p}/comm")).is_ok_and(|c| SHELLS.contains(&c.trim())))
}

fn parent(pid: u32) -> Option<u32> {
    fs::read_to_string(format!("/proc/{pid}/stat")).ok()?.rsplit_once(')')?.1.split_whitespace().nth(1)?.parse().ok()
}

/// Open an app, and with sway put its window where it belongs. Says what happened.
pub async fn open(place: &Place, home: &Path) -> Result<String> {
    let all = apps(home);
    let app = find(&all, &place.app, std::env::var("TERMINAL").ok().as_deref())?;
    let sway = Sway::find();
    let before = sway.as_ref().map(Sway::windows).transpose()?.unwrap_or_default();
    // An editor or terminal that already shows this project is brought forward instead of opened twice.
    if let Some(s) = &sway
        && let Some(folder) = place.open.as_ref().filter(|p| p.is_dir())
        && let Some(w) = before.iter().find(|w| app.owns(&w.app) && !app.terminal && (!app.is_terminal() || runs_a_shell(w.pid)) && project_of(w.pid, home).as_ref() == Some(folder))
    {
        s.focus(w.id)?;
        return Ok(format!("{} already has that open, on workspace {}, so it was brought forward.", app.name, w.workspace));
    }
    let unit = launch(app, place.open.as_deref(), home).await?;
    let Some(sway) = sway else {
        tokio::time::sleep(Duration::from_secs(2)).await;
        return Ok(format!("{} was started. Windows cannot be seen or placed on this desktop.", app.name));
    };
    let start = Instant::now();
    let window = loop {
        tokio::time::sleep(Duration::from_millis(200)).await;
        let new: Vec<Window> = sway.windows()?.into_iter().filter(|w| !before.iter().any(|b| b.id == w.id)).collect();
        let ours = |w: &&Window| fs::read_to_string(format!("/proc/{}/cgroup", w.pid)).is_ok_and(|c| c.contains(&unit));
        // Browsers hand over to a copy of themselves that already runs, so the name has to do.
        if let Some(w) = new.iter().find(ours).or_else(|| new.iter().find(|w| app.owns(&w.app))) {
            break Some(w.clone());
        }
        if start.elapsed() > Duration::from_secs(20) {
            break None;
        }
    };
    let Some(w) = window else {
        return Ok(format!("{} was started, but no new window showed up in 20 seconds.", app.name));
    };
    if let Some(to) = &place.workspace
        && w.workspace != *to
    {
        sway.move_to(w.id, to)?;
        return Ok(format!("{} is open on workspace {to}.", app.name));
    }
    Ok(format!("{} is open on workspace {}.", app.name, w.workspace))
}

/// What to open for a project, going by what was used for it before and else by what is installed.
pub fn guess(project: &Path, used: &[String], home: &Path) -> Vec<Place> {
    let all = apps(home);
    let place = |a: &App| Place { app: a.name.clone(), open: Some(project.to_owned()), workspace: None };
    let mut out: Vec<Place> = Vec::new();
    let mut add = |a: &App| {
        if !out.iter().any(|p| p.app == a.name) {
            out.push(place(a));
        }
    };
    for a in used.iter().filter_map(|u| all.iter().find(|a| a.owns(u))) {
        add(a);
    }
    if used.is_empty() {
        let editor = ["VISUAL", "EDITOR"].iter().filter_map(|v| std::env::var(v).ok()).chain(["code", "codium", "zed", "dev.zed.Zed", "jetbrains-idea", "nvim", "helix", "emacs"].map(String::from))
            .find_map(|e| all.iter().find(|a| a.id.to_lowercase() == e.to_lowercase() || a.owns(e.rsplit('/').next().unwrap_or(&e))));
        editor.into_iter().for_each(&mut add);
        if let Ok(t) = find(&all, "terminal", std::env::var("TERMINAL").ok().as_deref()) {
            add(t);
        }
    }
    out.truncate(4);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_entries_and_their_commands() {
        let a = entry("org.x.Code", "[Desktop Entry]\nType=Application\nName=Code\nExec=\"/opt/my code/run\" --new %F --icon %i 100%%\nCategories=IDE;\n[Desktop Action w]\nName=Other\nExec=evil\n").unwrap();
        assert_eq!((a.name.as_str(), a.takes_folders()), ("Code", true));
        assert_eq!(command(&a.exec, Some(Path::new("/p q"))), ["/opt/my code/run", "--new", "/p q", "--icon", "100%"]);
        assert_eq!(command("foot", Some(Path::new("/p"))), ["foot"], "what an app does not ask for is not forced on it");
        assert!(entry("x", "[Desktop Entry]\nType=Link\nName=x\nExec=x").is_none());
        assert!(entry("x", "[Desktop Entry]\nType=Application\nName=x\nExec=x\nHidden=true").is_none());
    }

    #[test]
    fn finds_the_app_that_is_meant() {
        let app = |id: &str, name: &str, categories: &str| App { id: id.into(), name: name.into(), exec: id.into(), categories: categories.into(), shown: true, ..App::default() };
        let all = [app("foot-server", "Foot Server", "TerminalEmulator;"), app("foot", "Foot", "System;TerminalEmulator;"), app("kitty", "kitty", "TerminalEmulator;"), app("firefox", "Firefox", "WebBrowser;"), app("org.gnome.TextEditor", "Text Editor", "TextEditor;"), app("firefox-dev", "Firefox Dev", "WebBrowser;")];
        let id = |asked: &str| find(&all, asked, Some("kitty")).map(|a| a.id.clone()).map_err(|e| e.to_string());
        assert_eq!(id("terminal").unwrap(), "kitty");
        assert_eq!(find(&all, "terminal", None).unwrap().id, "foot");
        assert_eq!(id("FIREFOX").unwrap(), "firefox");
        assert_eq!(id("browser").unwrap(), "firefox");
        assert_eq!(id("texteditor").unwrap(), "org.gnome.TextEditor");
        assert!(id("fire").unwrap_err().contains("Close ones are: Firefox, Firefox Dev"));
        assert!(id("photoshop").unwrap_err().contains("The installed apps are"));
        assert!(all[4].owns("texteditor") && all[3].owns("firefox") && !all[3].owns("firefox-dev"));
    }

    /// Looks at the real apps, and opens nothing: `PROJECT=~/x cargo test -p hotrod-daemon --lib real_apps -- --ignored --nocapture`
    #[test]
    #[ignore = "depends on this computer"]
    fn real_apps() {
        let home = PathBuf::from(std::env::var("HOME").unwrap());
        let all = apps(&home);
        for kind in ["terminal", "browser", "files", "editor"] {
            println!("{kind}: {:?}", find(&all, kind, std::env::var("TERMINAL").ok().as_deref()).map(|a| (&a.id, command(&a.exec, Some(Path::new("/x"))))).map_err(|e| e.to_string()));
        }
        println!("guess: {:?}", guess(Path::new(&std::env::var("PROJECT").unwrap()), &[], &home));
    }

    #[test]
    fn workspace_names_cannot_carry_commands() {
        assert_eq!(target("3").unwrap(), "workspace number 3");
        assert_eq!(target("2: web").unwrap(), "workspace \"2: web\"");
        for bad in ["", "1; exec rm", "a\"b", "x, kill", "next", "a\nexit", "[x]"] {
            assert!(target(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn reads_the_window_tree() {
        let tree = serde_json::json!({ "type": "root", "nodes": [{ "type": "output", "name": "DP-1", "nodes": [
            { "type": "workspace", "name": "1", "nodes": [{ "type": "con", "nodes": [{ "type": "con", "id": 7, "pid": 10, "app_id": "foot", "name": "~", "focused": true }] }],
              "floating_nodes": [{ "type": "floating_con", "id": 8, "pid": 11, "app_id": null, "window_properties": { "class": "Steam" }, "name": "Steam" }] },
            { "type": "workspace", "name": "__i3_scratch", "nodes": [{ "type": "con", "id": 9, "pid": 12, "app_id": "mpv", "name": "x" }] },
        ] }] });
        let mut out = Vec::new();
        collect(&tree, "", &mut out);
        assert_eq!(out.iter().map(|w| (w.id, w.app.as_str(), w.workspace.as_str(), w.focused)).collect::<Vec<_>>(), [(7, "foot", "1", true), (8, "Steam", "1", false), (9, "mpv", "scratchpad", false)]);
    }
}

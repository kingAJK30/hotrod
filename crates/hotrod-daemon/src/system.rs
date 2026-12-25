//! Looks at the real computer, and changes sound, services and root-owned things.
//!
//! These run outside the sandbox, so each one is a fixed program with fixed arguments. Only [`System::root`] runs a
//! command from the model, after the user's approval and password.

use std::collections::HashMap;
use std::fs;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use async_trait::async_trait;
use futures_util::StreamExt;
use hotrod_core::command::Output;
use hotrod_core::system::{NO_PASSWORD, AudioChange, AudioDevice, Place, Probe, PushPlan, ServiceVerb, System, Window, web_host};
use regex::Regex;
use reqwest::Url;
use tokio::io::AsyncWriteExt;
use tokio::process::Command;

use crate::config::WebConfig;
use crate::desktop::{self, Sway};
use crate::index::Index;
use crate::sites::Sites;

pub struct Desktop {
    home: PathBuf,
    sites: Sites,
    /// The last manual page read, since the one on NixOS options is huge.
    manual: Mutex<Option<(String, Arc<String>)>>,
    index: Arc<Index>,
}

const LOG_LINES: usize = 120;
const NO_LINES: &str = "No matching log lines.";
const MAX_PAGE: usize = 3 * 1024 * 1024;
const ROOT_LIMIT: Duration = Duration::from_secs(600);
/// How long a password prompt stays open.
const PASSWORD_LIMIT: Duration = Duration::from_secs(300);

impl Desktop {
    pub fn new(home: PathBuf, web: WebConfig, index: Arc<Index>) -> Result<Self> {
        Ok(Self { home, sites: Sites::new(web.search)?, manual: Mutex::default(), index })
    }
}

impl Desktop {
    async fn read_manual(&self, page: &str, about: &str) -> Result<String> {
        static NAME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Za-z0-9][A-Za-z0-9._+-]{0,80}$").unwrap());
        if !NAME.is_match(page) {
            bail!("\"{page}\" is not the name of a manual page");
        }
        let known = self.manual.lock().unwrap().clone().filter(|(name, _)| name == page);
        let text = match known {
            Some((_, text)) => text,
            None => {
                let mut c = Command::new("man");
                c.args(["--", page]).env("PATH", crate::sandbox::search_path()).env("MANPAGER", "cat").env("MANWIDTH", "110").env("LC_ALL", "C.UTF-8").stdin(Stdio::null()).kill_on_drop(true);
                let out = tokio::time::timeout(Duration::from_secs(20), c.output()).await.context("the manual took too long")?.context("there is no `man` here")?;
                if !out.status.success() {
                    bail!("there is no manual page called {page} on this computer");
                }
                let text = Arc::new(String::from_utf8_lossy(&out.stdout).into_owned());
                *self.manual.lock().unwrap() = Some((page.to_owned(), text.clone()));
                text
            }
        };
        Ok(manual_part(&text, about))
    }
}

/// The part of a manual page about something: the entry with exactly that name, or else what mentions it most.
fn manual_part(text: &str, about: &str) -> String {
    let about = about.trim();
    let lines: Vec<&str> = text.lines().collect();
    if about.is_empty() {
        return text.chars().take(6000).collect();
    }
    if let Some(at) = lines.iter().position(|l| l.trim() == about) {
        return lines[at..].iter().take(45).copied().collect::<Vec<_>>().join("\n");
    }
    // Said plainly, or the model takes silence for a yes.
    let missing = if about.contains('.') && !about.contains(' ') { format!("This manual page has no entry called {about}, so do not present it as one that exists.\n\n") } else { String::new() };
    // Options and settings whose name holds all of the words, listed by name alone.
    let words: Vec<String> = about.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| w.len() > 1).map(str::to_owned).collect();
    let named: Vec<usize> = lines.iter().enumerate().filter(|(_, l)| {
        let l = l.trim().to_lowercase();
        !l.is_empty() && !l.contains(' ') && !words.is_empty() && words.iter().all(|w| l.contains(w.as_str()))
    }).map(|(i, _)| i).take(25).collect();
    if named.is_empty() {
        let parts = crate::sites::passages(text, &words);
        return if parts.is_empty() { format!("{missing}Nothing in this manual page mentions {about}.") } else { missing + &parts };
    }
    let first: String = named.iter().take(3).map(|i| lines[*i..].iter().take(16).copied().collect::<Vec<_>>().join("\n") + "\n...\n").collect();
    format!("{missing}{first}\nAll that fit by name: {}", named.iter().map(|i| lines[*i].trim()).collect::<Vec<_>>().join(", "))
}

/// Run a fixed program and return its output and exit code.
async fn run(program: &str, args: &[&str]) -> Result<(String, Option<i32>)> {
    let mut c = Command::new(program);
    c.args(args).env("PATH", crate::sandbox::search_path()).env("LC_ALL", "C.UTF-8").env("SYSTEMD_COLORS", "0").env("SYSTEMD_PAGER", "").stdin(Stdio::null()).kill_on_drop(true);
    let out = tokio::time::timeout(Duration::from_secs(20), c.output()).await.with_context(|| format!("{program} took too long"))?;
    let out = out.with_context(|| format!("could not run {program}"))?;
    let mut text = String::from_utf8_lossy(&out.stdout).into_owned();
    text.push_str(&String::from_utf8_lossy(&out.stderr));
    Ok((text, out.status.code()))
}

fn unit_name(name: &str) -> Result<String> {
    static NAME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Za-z0-9_][A-Za-z0-9@:._\\-]{0,200}$").unwrap());
    if !NAME.is_match(name) {
        bail!("\"{name}\" is not a service name");
    }
    let typed = [".service", ".socket", ".timer", ".target", ".mount", ".scope", ".slice", ".path"].iter().any(|s| name.ends_with(s));
    Ok(if typed { name.into() } else { format!("{name}.service") })
}

#[async_trait]
impl System for Desktop {
    async fn describe(&self) -> String {
        let os = fs::read_to_string("/etc/os-release").unwrap_or_default();
        let name = os.lines().find_map(|l| l.strip_prefix("PRETTY_NAME=")).unwrap_or("Linux").trim_matches('"').to_owned();
        let now = run("date", &["+%A %Y-%m-%d %H:%M %Z"]).await.map(|o| o.0).unwrap_or_default();
        let mut text = format!("This computer runs {name}. The user is called {} and their home folder is {}. It is {}.", std::env::var("USER").unwrap_or_default(), self.home.display(), now.trim());
        if name.contains("NixOS")
            && let Some(dir) = nixos_config(&self.home)
        {
            text.push_str(&format!(" Its NixOS configuration is in {}.", dir.display()));
        }
        text
    }

    async fn look(&self, probe: &Probe) -> Result<String> {
        match probe {
            Probe::Usage => usage().await,
            Probe::Audio => audio().await,
            Probe::Boot => boot().await,
            Probe::Windows => {
                let Some(windows) = self.windows().await? else { return Ok("Windows cannot be seen on this desktop. Opening apps still works.".into()) };
                let line = |w: &Window| format!("{}: {} on workspace {}{}, \"{}\"\n", w.id, w.app, w.workspace, if w.focused { ", in front" } else { "" }, w.title.chars().take(100).collect::<String>());
                Ok(if windows.is_empty() { "No windows are open.".into() } else { windows.iter().map(line).collect() })
            }
            // Hotrod's own records, which are not part of the computer.
            Probe::Activity { .. } | Probe::Chat { .. } => bail!("the store keeps this"),
            Probe::Manual { page, about } => self.read_manual(page, about).await,
            Probe::Files { words, about, folder, days } => self.index.find(words, about, folder.as_deref(), *days).await,
            Probe::Path { path } => {
                let path = path.clone();
                // A network drive that is gone can block for a long time.
                let look = tokio::task::spawn_blocking(move || what_is_at(&path));
                tokio::time::timeout(Duration::from_secs(10), look).await.context("that place does not answer; it may be a drive that is gone")??
            }
            Probe::Services { name: None } => {
                let mut out = String::new();
                for (scope, what) in [("--system", "System"), ("--user", "User")] {
                    let (text, _) = run("systemctl", &[scope, "list-units", "--failed", "--plain", "--no-legend", "--no-pager"]).await?;
                    out.push_str(&format!("{what} services that failed:\n{}\n", if text.trim().is_empty() { "none" } else { text.trim_end() }));
                }
                Ok(out)
            }
            Probe::Services { name: Some(name) } => service_status(name).await,
            Probe::Logs { contains, unit, since, problems_only, previous_boot } => {
                let mut args: Vec<String> = vec![format!("--boot={}", if *previous_boot { "-1" } else { "0" })];
                if let Some(c) = contains {
                    args.extend([format!("--grep={}", any_of(c)), "--case-sensitive=no".into()]);
                }
                if let Some(u) = unit {
                    let u = unit_name(u)?;
                    args.extend([format!("--unit={u}"), format!("--user-unit={u}")]);
                }
                if let Some(s) = since {
                    args.push(format!("--since={s}"));
                }
                if *problems_only {
                    args.push("--priority=warning".into());
                }
                let found = logs(&args).await?;
                if *problems_only && found == NO_LINES {
                    // Many programs report trouble as ordinary lines, so "nothing" would mislead.
                    args.retain(|a| a != "--priority=warning");
                    return Ok(format!("Nothing is marked as a warning or error. All matching lines:\n{}", logs(&args).await?));
                }
                Ok(found)
            }
        }
    }

    async fn outputs(&self) -> Result<Vec<AudioDevice>> {
        Ok(parse_outputs(&wpctl(&["status"]).await?))
    }

    async fn set_audio(&self, name: &str, change: &AudioChange) -> Result<()> {
        let outputs = self.outputs().await?;
        let mut found = outputs.iter().filter(|o| o.name == name);
        let id = found.next().with_context(|| format!("{name} is not there any more"))?.id.to_string();
        if found.next().is_some() {
            bail!("there are two outputs called {name}");
        }
        match change {
            AudioChange::Default => wpctl(&["set-default", &id]).await,
            AudioChange::Volume(v) => wpctl(&["set-volume", &id, &format!("{:.2}", f64::from(*v) / 100.0)]).await,
            AudioChange::Mute(m) => wpctl(&["set-mute", &id, if *m { "1" } else { "0" }]).await,
        }.map(drop)
    }

    async fn service(&self, verb: ServiceVerb, unit: &str) -> Result<Output> {
        let unit = unit_name(unit)?;
        let (mut text, code) = run("systemctl", &["--user", verb.name(), "--", &unit]).await?;
        // A service can start and then fall over at once.
        tokio::time::sleep(Duration::from_secs(1)).await;
        text.push_str(&run("systemctl", &["--user", "status", "--no-pager", "--lines=8", "--", &unit]).await?.0);
        Ok(Output { text, code, timed_out: false })
    }

    async fn close(&self, app: &str, force: bool) -> Result<Output> {
        close(app, force).await
    }

    async fn root(&self, command: &str, waiting: &(dyn Fn(u32) + Send + Sync)) -> Result<Output> {
        let bash = crate::sandbox::program("HOTROD_BASH", "bash")?;
        let limit = format!("--property=RuntimeMaxSec={}", ROOT_LIMIT.as_secs());
        let path = "--setenv=PATH=/run/wrappers/bin:/run/current-system/sw/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin";
        // The shell waits for a line first, so that a password prompt can attach to this process before it asks.
        let mut cmd = Command::new(&bash);
        cmd.args(["-c", "read -r _ && exec \"$@\" 2>&1 </dev/null", "hotrod", "systemd-run", "--quiet", "--pipe", "--wait", "--collect"]);
        cmd.args(["--expand-environment=no", "--description=Command approved in Hotrod", &limit, path, "--"]);
        cmd.arg(&bash).args(["-c", command]);
        cmd.env("PATH", crate::sandbox::search_path());
        let mut child = cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).kill_on_drop(true).spawn()?;
        let id = child.id().context("the command ended early")?;
        waiting(id);
        tokio::time::sleep(Duration::from_millis(700)).await;
        // systemd gives up on the password after 25 seconds, so it is asked for here first, which has no such limit. The
        // permission is for this one process, which then becomes systemd-run.
        let ask = Command::new("pkcheck").env("PATH", crate::sandbox::search_path()).args(["--action-id", "org.freedesktop.systemd1.manage-units", "--allow-user-interaction", "--process", &id.to_string()])
            .stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).kill_on_drop(true).status();
        match tokio::time::timeout(PASSWORD_LIMIT, ask).await {
            Ok(Ok(s)) if !s.success() => return Ok(Output { text: NO_PASSWORD.into(), code: s.code(), timed_out: false }),
            Err(_) => return Ok(Output { text: NO_PASSWORD.into(), code: Some(1), timed_out: false }),
            // Without pkcheck, systemd asks.
            _ => {}
        }
        child.stdin.take().context("no input")?.write_all(b"\n").await?;
        // Some extra time in case systemd asks after all.
        let out = tokio::time::timeout(ROOT_LIMIT + Duration::from_secs(60), child.wait_with_output()).await;
        // systemd remembers the password for a few minutes. Hotrod promises to ask for every command.
        let _ = run("pkcheck", &["--revoke-temp"]).await;
        Ok(match out {
            Ok(out) => {
                let out = out?;
                Output { text: String::from_utf8_lossy(&out.stdout).into_owned(), code: out.status.code(), timed_out: false }
            }
            Err(_) => Output { text: String::new(), code: None, timed_out: true },
        })
    }

    async fn push_plan(&self, project: &Path) -> Result<PushPlan> {
        let ask = |args: &'static [&'static str]| async move { git(project, args, 20).await.map(|(text, code)| (text.trim().to_owned(), code == Some(0))) };
        let (branch, on_branch) = ask(&["symbolic-ref", "--short", "-q", "HEAD"]).await?;
        if !on_branch {
            bail!("the project is not on a branch, so there is nothing to push");
        }
        let (head, any) = ask(&["rev-parse", "-q", "--verify", "HEAD"]).await?;
        if !any {
            bail!("there are no commits yet");
        }
        let (configured, _) = git(project, &["config", "--get", &format!("branch.{branch}.remote")], 20).await?;
        let (remotes, _) = ask(&["remote"]).await?;
        let remote = match (configured.trim(), &remotes.lines().collect::<Vec<_>>()[..]) {
            (r, _) if !r.is_empty() && r != "." => r.to_owned(),
            (_, []) => bail!("the project has no remote to push to. The user must add one"),
            (_, [one]) => (*one).to_owned(),
            (_, many) if many.contains(&"origin") => "origin".into(),
            _ => bail!("there are several remotes, and the branch has none set"),
        };
        let (url, _) = git(project, &["remote", "get-url", "--push", "--", &remote], 20).await?;
        let (new, _) = git(project, &["log", "--oneline", "--no-decorate", "--max-count=40", "HEAD", "--not", &format!("--remotes={remote}")], 20).await?;
        if new.trim().is_empty() {
            bail!("{remote} already has every commit of {branch}");
        }
        Ok(PushPlan { remote, url: hotrod_core::guard::redact(url.trim()), branch, head, overview: new.trim_end().to_owned() })
    }

    async fn push(&self, project: &Path, plan: &PushPlan) -> Result<Output> {
        let now = self.push_plan(project).await?;
        if now != *plan {
            bail!("the branch changed after it was shown, so nothing was pushed. Ask again");
        }
        let target = format!("{0}:refs/heads/{0}", plan.branch);
        let (text, code) = git(project, &["push", "--set-upstream", "--", &plan.remote, &target], 180).await?;
        Ok(Output { text, code, timed_out: false })
    }

    fn app_name(&self, asked: &str) -> Result<String> {
        let apps = desktop::apps(&self.home);
        desktop::find(&apps, asked, std::env::var("TERMINAL").ok().as_deref()).map(|a| a.name.clone())
    }

    async fn open_app(&self, place: &Place) -> Result<String> {
        desktop::open(place, &self.home).await
    }

    async fn windows(&self) -> Result<Option<Vec<Window>>> {
        Sway::find().map(|s| s.windows()).transpose()
    }

    async fn move_window(&self, window: i64, workspace: &str) -> Result<()> {
        Sway::find().context("windows cannot be moved on this desktop")?.move_to(window, workspace)
    }

    async fn focus_window(&self, window: i64) -> Result<()> {
        Sway::find().context("windows cannot be reached on this desktop")?.focus(window)
    }

    async fn show_workspace(&self, workspace: &str) -> Result<()> {
        Sway::find().context("workspaces cannot be reached on this desktop")?.show(workspace)
    }

    async fn free_workspace(&self) -> Result<Option<String>> {
        Sway::find().map(|s| s.free_workspace()).transpose()
    }

    fn guess_setup(&self, project: &Path, used: &[String]) -> Vec<Place> {
        desktop::guess(project, used, &self.home)
    }

    fn sites(&self) -> Vec<(&'static str, &'static str)> {
        self.sites.list()
    }

    fn is_listed(&self, url: &str) -> bool {
        self.sites.covers(url)
    }

    async fn search(&self, query: &str, sites: &[String]) -> Result<String> {
        self.sites.search(query, sites).await
    }

    async fn show_page(&self, url: &str) -> Result<()> {
        web_host(url).map_err(anyhow::Error::msg)?;
        // Through systemd, which knows the desktop even if this service started before it.
        let (text, code) = run("systemd-run", &["--user", "--collect", "--quiet", "--slice=app.slice", "--", &crate::sandbox::program("", "xdg-open").context("xdg-open is not installed")?.display().to_string(), url]).await?;
        if code != Some(0) {
            bail!("the browser could not be opened: {}", text.trim());
        }
        Ok(())
    }

    async fn fetch(&self, url: &str) -> Result<String> {
        fetch(url).await
    }
}

/// The folder of the user's NixOS configuration: the flake that defines this very computer, or else the usual places.
fn nixos_config(home: &Path) -> Option<PathBuf> {
    let host = fs::read_to_string("/etc/hostname").unwrap_or_default().trim().to_owned();
    if let Some(flake) = (!host.is_empty()).then(|| flake_for(home, &host)).flatten() {
        return Some(flake);
    }
    let system = |d: &Path| fs::read_to_string(d.join("flake.nix")).is_ok_and(|t| t.contains("nixosSystem") || t.contains("nixosConfigurations")) || d.join("configuration.nix").exists();
    let near = fs::read_dir(home).into_iter().flatten().flatten().map(|e| e.path());
    let config = fs::read_dir(home.join(".config")).into_iter().flatten().flatten().map(|e| e.path());
    std::iter::once(PathBuf::from("/etc/nixos")).chain(near).chain(config).find(|d| system(d)).and_then(|d| d.canonicalize().ok())
}

/// A flake below the home folder, not too deep, that defines a computer with this name.
fn flake_for(home: &Path, host: &str) -> Option<PathBuf> {
    let folders = |dir: &Path| -> Vec<PathBuf> {
        fs::read_dir(dir).into_iter().flatten().flatten().filter(|e| e.file_type().is_ok_and(|t| t.is_dir()) && ![".git", "node_modules", "target", ".cache", ".local"].iter().any(|n| e.file_name() == *n)).map(|e| e.path()).collect()
    };
    let defines = |text: &str| text.contains("nixosConfigurations") && text.split(|c: char| !(c.is_alphanumeric() || c == '-' || c == '_')).any(|w| w == host);
    let mut todo = vec![(home.to_owned(), 0)];
    while let Some((dir, depth)) = todo.pop() {
        if dir.join("flake.nix").exists() {
            // The definition may be in any file of the flake.
            let (mut inside, mut seen) = (vec![dir.clone()], 0);
            while let Some(d) = inside.pop().filter(|_| seen < 300) {
                for f in fs::read_dir(&d).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == "nix")) {
                    seen += 1;
                    if fs::read_to_string(&f).is_ok_and(|t| defines(&t)) {
                        return Some(dir);
                    }
                }
                inside.extend(folders(&d));
            }
        } else if depth < 3 {
            // Hidden folders only where settings usually are.
            todo.extend(folders(&dir).into_iter().filter(|p| depth > 0 || p.file_name().is_some_and(|n| n == ".config" || !n.to_string_lossy().starts_with('.'))).map(|p| (p, depth + 1)));
        }
    }
    None
}

fn what_is_at(path: &Path) -> Result<String> {
    use std::os::unix::fs::MetadataExt;
    let meta = match fs::metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let there = path.ancestors().skip(1).find(|p| p.exists()).unwrap_or(Path::new("/"));
            return Ok(format!("{} does not exist. The nearest folder that does is {}.", path.display(), there.display()));
        }
        Err(e) => return Ok(format!("{} cannot be checked: {e}", path.display())),
    };
    let kind = if meta.is_dir() { "a folder" } else if meta.is_file() { "a file" } else { "something other than a file or folder" };
    let users = fs::read_to_string("/etc/passwd").unwrap_or_default();
    let owner = users.lines().find_map(|l| {
        let f: Vec<&str> = l.split(':').collect();
        (f.get(2)?.parse() == Ok(meta.uid())).then(|| f[0].to_owned())
    }).unwrap_or_else(|| meta.uid().to_string());
    let mut out = format!("{} is {kind}, owned by {owner}, permissions {:o}, {} bytes.", path.display(), meta.mode() & 0o7777, meta.len());
    if mounts_at(path) {
        out.push_str(" A drive or file system is mounted here.");
    }
    if meta.is_dir() {
        match fs::read_dir(path) {
            Err(e) => out.push_str(&format!(" Its contents cannot be listed: {e}.")),
            Ok(d) => {
                let mut names: Vec<String> = d.flatten().map(|e| e.file_name().to_string_lossy().into_owned() + if e.path().is_dir() { "/" } else { "" }).collect();
                names.sort();
                let more = names.len().saturating_sub(100);
                names.truncate(100);
                out.push_str(&format!("\nInside: {}{}", if names.is_empty() { "nothing".into() } else { names.join(", ") }, if more > 0 { format!(", and {more} more") } else { String::new() }));
            }
        }
    }
    Ok(out)
}

fn mounts_at(path: &Path) -> bool {
    fs::read_to_string("/proc/self/mountinfo").is_ok_and(|t| t.lines().any(|l| l.split(' ').nth(4).map(Path::new) == Some(path)))
}

async fn service_status(asked: &str) -> Result<String> {
    let mut out = String::new();
    if let Ok(unit) = unit_name(asked) {
        for scope in ["system", "user"] {
            let (state, _) = run("systemctl", &[&format!("--{scope}"), "show", "--property=LoadState", "--value", "--", &unit]).await?;
            if state.trim() != "not-found" {
                out.push_str(&one_service(scope, &unit).await?);
            }
        }
        if !out.is_empty() {
            return Ok(out);
        }
    }
    // Not an exact name, so look for its words in names and descriptions. More words in common come first.
    let words = |t: &str| -> Vec<String> { t.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| w.len() > 2 && *w != "service").map(str::to_owned).collect() };
    let asked_words = words(asked);
    let mut found = Vec::new();
    for scope in ["system", "user"] {
        let (units, _) = run("systemctl", &[&format!("--{scope}"), "list-units", "--all", "--type=service,timer,socket", "--plain", "--no-legend", "--no-pager"]).await?;
        for line in units.lines() {
            let there = words(line);
            let score = asked_words.iter().filter(|w| there.contains(w)).count();
            if score > 0 {
                found.push((score, scope, line.split_whitespace().collect::<Vec<_>>().join(" ")));
            }
        }
    }
    found.sort_by_key(|(score, ..)| std::cmp::Reverse(*score));
    let best = found.first().map_or(0, |f| f.0);
    if let [(_, scope, line)] = &found.iter().filter(|f| f.0 == best).collect::<Vec<_>>()[..] {
        let unit = line.split(' ').next().unwrap_or_default();
        return Ok(format!("There is no service called exactly \"{asked}\". The closest is {unit}.\n{}", one_service(scope, unit).await?));
    }
    if found.is_empty() {
        return Ok(format!("No service has \"{asked}\" in its name or description. Without a name, this tool lists what has failed."));
    }
    let list: String = found.iter().take(15).map(|(_, scope, line)| format!("{scope}: {line}\n")).collect();
    Ok(format!("There is no service called exactly \"{asked}\". Similar ones:\n{list}"))
}

async fn one_service(scope: &str, unit: &str) -> Result<String> {
    let (text, _) = run("systemctl", &[&format!("--{scope}"), "status", "--no-pager", "--full", "--lines=20", "--", unit]).await?;
    let (definition, _) = run("systemctl", &[&format!("--{scope}"), "cat", "--no-pager", "--", unit]).await?;
    let definition: String = definition.chars().take(2500).collect();
    let whose = if scope == "user" { "The user's own service" } else { "System service" };
    Ok(format!("{whose}:\n{text}\nIts definition:\n{definition}\n"))
}

async fn boot() -> Result<String> {
    let (times, code) = run("systemd-analyze", &["time"]).await?;
    if code != Some(0) {
        return Ok(format!("The computer has not finished starting, or this is not known: {}", times.trim()));
    }
    let (chain, _) = run("systemd-analyze", &["critical-chain", "--no-pager", "graphical.target"]).await?;
    let (slow, _) = run("systemd-analyze", &["blame", "--no-pager"]).await?;
    let slow: Vec<&str> = slow.lines().take(12).collect();
    Ok(format!(
        "{}\n\nThe firmware and loader times are before Linux starts: the BIOS, and the boot menu with its countdown. Only the BIOS settings or the menu's timeout change them. \"Userspace\" includes services that go on in the background, so it is not what the user waits for.\n\nWhat the desktop waited for, latest first. This is what a service must be in to slow down starting:\n{}\n\nServices that took the longest, most of them in the background without delaying anything:\n{}",
        times.trim(), chain.trim(), slow.join("\n")
    ))
}

/// Git as the user, with their keys. Only for fixed commands.
async fn git(project: &Path, args: &[&str], seconds: u64) -> Result<(String, Option<i32>)> {
    let mut c = Command::new("git");
    c.args(["-c", "core.fsmonitor=false"]).args(args).current_dir(project).env("PATH", crate::sandbox::search_path()).env("LC_ALL", "C.UTF-8");
    c.env("GIT_TERMINAL_PROMPT", "0").env("GIT_PAGER", "cat").env("GIT_SSH_COMMAND", "ssh -o BatchMode=yes").stdin(Stdio::null()).kill_on_drop(true);
    let out = tokio::time::timeout(Duration::from_secs(seconds), c.output()).await.context("git took too long")?.context("git is not installed")?;
    Ok((String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr), out.status.code()))
}

/// A pattern that matches any of the alternatives, taken literally.
fn any_of(text: &str) -> String {
    let parts: Vec<String> = text.split(['|', ',']).map(str::trim).filter(|p| !p.is_empty()).map(regex::escape).collect();
    parts.join("|")
}

async fn logs(filters: &[String]) -> Result<String> {
    let lines = format!("--lines={}", LOG_LINES * 5);
    let mut args = vec!["--quiet", "--no-pager", "--output=short-iso", &lines];
    args.extend(filters.iter().map(String::as_str));
    let (text, _) = run("journalctl", &args).await?;
    // With --grep, journalctl gives the newest line first.
    let text = if filters.iter().any(|f| f.starts_with("--grep")) { text.lines().rev().collect::<Vec<_>>().join("\n") } else { text };
    Ok(if text.trim().is_empty() { NO_LINES.into() } else { squeeze(&text) })
}

/// The latest lines, with runs of near-identical ones folded into one.
fn squeeze(text: &str) -> String {
    static NUMBERS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"0x[0-9a-fA-F]+|\d+").unwrap());
    let mut out: Vec<(String, String, usize)> = Vec::new();
    for line in text.lines() {
        let line: String = line.chars().take(400).collect();
        let shape = NUMBERS.replace_all(&line, "#").into_owned();
        match out.last_mut() {
            Some((_, s, n)) if *s == shape => *n += 1,
            _ => out.push((line, shape, 1)),
        }
    }
    let skip = out.len().saturating_sub(LOG_LINES);
    out[skip..].iter().map(|(l, _, n)| if *n > 1 { format!("{l}   [and {} more like this]\n", n - 1) } else { format!("{l}\n") }).collect()
}

async fn wpctl(args: &[&str]) -> Result<String> {
    let (text, code) = run("wpctl", args).await.context("sound control needs PipeWire with WirePlumber")?;
    if code != Some(0) {
        bail!("sound control failed: {}", text.trim());
    }
    Ok(text)
}

async fn audio() -> Result<String> {
    let status = wpctl(&["status"]).await?;
    // The first part lists every program connected to PipeWire, and Video follows. Neither is about sound.
    let sound = status.split("\nAudio\n").nth(1).unwrap_or(&status).split("\nVideo\n").next().unwrap_or_default();
    let filters = ["--grep=usb|audio|sink|snd|alsa|bluetooth", "--case-sensitive=no"].map(String::from);
    let recent = logs(&filters).await.unwrap_or_default();
    let tail: Vec<&str> = recent.lines().rev().take(40).collect();
    Ok(format!("(* marks the default)\n{}\n\nRecent log lines about sound and USB:\n{}", sound.trim_end(), tail.into_iter().rev().collect::<Vec<_>>().join("\n")))
}

fn parse_outputs(status: &str) -> Vec<AudioDevice> {
    static LINE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[^\w*]*(\*)?\s*(\d+)\.\s+(.+?)\s+\[vol: ([\d.]+)( MUTED)?\]").unwrap());
    let audio = status.split("\nAudio\n").nth(1).unwrap_or(status);
    audio.lines().skip_while(|l| !l.contains("Sinks:")).skip(1).map_while(|l| {
        let c = LINE.captures(l)?;
        Some(AudioDevice {
            id: c[2].parse().ok()?,
            name: c[3].to_owned(),
            default: c.get(1).is_some(),
            volume: (c[4].parse::<f64>().ok()? * 100.0).round() as u32,
            muted: c.get(5).is_some(),
        })
    }).collect()
}

#[derive(Default)]
struct App {
    count: usize,
    kib: u64,
    ticks: u64,
}

/// Processor time used so far, by process.
fn ticks() -> HashMap<u32, u64> {
    let stat = |pid: u32| {
        let text = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        let after = text.rsplit_once(')')?.1;
        let mut f = after.split_whitespace().skip(11);
        Some(f.next()?.parse::<u64>().ok()? + f.next()?.parse::<u64>().ok()?)
    };
    pids().filter_map(|p| Some((p, stat(p)?))).collect()
}

fn pids() -> impl Iterator<Item = u32> {
    fs::read_dir("/proc").into_iter().flatten().flatten().filter_map(|e| e.file_name().to_str()?.parse().ok())
}

/// A name people recognise, such as firefox for all of its helper processes.
fn app_name(pid: u32) -> Option<String> {
    let base = |p: &str| p.rsplit('/').next().unwrap_or(p).trim_start_matches('.').trim_end_matches("-wrapped").trim_end_matches(" (deleted)").to_owned();
    let name = match fs::read_link(format!("/proc/{pid}/exe")) {
        Ok(exe) => base(&exe.to_string_lossy()),
        Err(_) => base(fs::read_to_string(format!("/proc/{pid}/comm")).ok()?.trim()),
    };
    // For interpreters the script says more. Only its file name, since arguments may hold secrets.
    if ["node", "python", "java", "ruby", "perl"].iter().any(|i| name.starts_with(i)) {
        let args = fs::read(format!("/proc/{pid}/cmdline")).ok()?;
        let script = args.split(|b| *b == 0).skip(1).map(String::from_utf8_lossy).find(|a| !a.starts_with('-') && a.contains(['/', '.']));
        if let Some(s) = script {
            return Some(format!("{name} running {}", base(&s)));
        }
    }
    Some(name)
}

/// The program that started a process.
fn parent(pid: u32) -> Option<u32> {
    fs::read_to_string(format!("/proc/{pid}/stat")).ok()?.rsplit_once(')')?.1.split_whitespace().nth(1)?.parse().ok()
}

fn owner(pid: u32) -> Option<u32> {
    use std::os::unix::fs::MetadataExt;
    Some(fs::metadata(format!("/proc/{pid}")).ok()?.uid())
}

struct Process {
    id: u32,
    name: String,
    mine: bool,
    parent: Option<u32>,
}

fn processes() -> Vec<Process> {
    let me = rustix::process::getuid().as_raw();
    pids().filter_map(|id| Some(Process { id, name: app_name(id)?.to_lowercase(), mine: owner(id) == Some(me), parent: parent(id) })).collect()
}

/// The user's processes of a program, and which of them to ask, or why it cannot be closed. Sends nothing.
fn to_close(app: &str, all: &[Process], force: bool) -> Result<(Vec<u32>, Vec<u32>)> {
    // Without these there is no session, or no Hotrod to say what happened.
    const NEEDED: &[&str] = &[
        "systemd", "dbus-broker", "dbus-broker-launch", "dbus-daemon", "hotrod", "hotrod-daemon", "sway", "hyprland", "niri", "river", "gnome-shell", "kwin_wayland",
        "plasmashell", "cosmic-comp",
    ];
    let wanted = app.trim().to_lowercase();
    if NEEDED.contains(&wanted.as_str()) {
        bail!("{app} is part of what keeps this session running, so it is not closed");
    }
    let named: Vec<&Process> = all.iter().filter(|p| p.name == wanted).collect();
    if named.is_empty() {
        let mut near: Vec<&str> = all.iter().map(|p| p.name.as_str()).filter(|n| wanted.len() > 2 && (n.contains(&wanted) || (n.len() > 3 && wanted.contains(n)))).collect();
        near.sort();
        near.dedup();
        let hint = if near.is_empty() { "Use system_status to see what is.".into() } else { format!("Similar names: {}.", near.join(", ")) };
        bail!("nothing called {app} is running. {hint}");
    }
    let mine: Vec<u32> = named.iter().filter(|p| p.mine).map(|p| p.id).collect();
    if mine.is_empty() {
        bail!("{app} belongs to the system, not to the user. If it is part of a system service, stop that with run_as_root and systemctl.");
    }
    // Programs with helpers end properly when only the main process is asked.
    let main = named.iter().filter(|p| p.mine && (force || !p.parent.is_some_and(|q| mine.contains(&q)))).map(|p| p.id).collect();
    Ok((mine, main))
}

/// Ask a program to end, wait, and see whether it did.
async fn close(app: &str, force: bool) -> Result<Output> {
    use rustix::process::{Pid, PidfdFlags, Signal, pidfd_open, pidfd_send_signal};
    let wanted = app.trim().to_lowercase();
    let (mine, main) = to_close(app, &processes(), force)?;
    // A handle, unlike a number, cannot come to mean another process in the meantime.
    let (mut handles, mut refused) = (Vec::new(), None);
    for p in main {
        let Some(handle) = Pid::from_raw(p as i32).and_then(|p| pidfd_open(p, PidfdFlags::empty()).ok()) else { continue };
        if app_name(p).is_some_and(|n| n.to_lowercase() == wanted) {
            handles.push(handle);
        }
    }
    for h in &handles {
        if let Err(e) = pidfd_send_signal(h, if force { Signal::KILL } else { Signal::TERM }) && e != rustix::io::Errno::SRCH {
            refused = Some(e);
        }
    }
    let start = std::time::Instant::now();
    let left = loop {
        tokio::time::sleep(Duration::from_millis(250)).await;
        let left: Vec<u32> = processes().into_iter().filter(|p| p.mine && p.name == wanted).map(|p| p.id).collect();
        if left.is_empty() || start.elapsed() > Duration::from_secs(8) {
            break left;
        }
    };
    let old = left.iter().filter(|p| mine.contains(p)).count();
    let (text, code) = match (left.is_empty(), old, refused) {
        (true, ..) => (format!("{app} has ended. All {} of its processes are gone.", mine.len()), 0),
        (_, _, Some(e)) => (format!("{app} is still running: {e}."), 1),
        (_, 0, _) => (format!("{app} ended but something started it again, probably a service. Look for one with service_status."), 1),
        _ => (format!("{app} was asked to close but {old} of its processes are still running after 8 seconds. It may be asking the user something, such as whether to save."), 1),
    };
    Ok(Output { text, code: Some(code), timed_out: false })
}

fn memory_kib(pid: u32) -> Option<u64> {
    let field = |file: &str, key: &str| {
        let text = fs::read_to_string(format!("/proc/{pid}/{file}")).ok()?;
        text.lines().find_map(|l| l.strip_prefix(key))?.split_whitespace().next()?.parse().ok()
    };
    // Shared memory is split between its users where we may look, so that totals add up.
    field("smaps_rollup", "Pss:").or_else(|| field("status", "VmRSS:"))
}

async fn usage() -> Result<String> {
    let info = fs::read_to_string("/proc/meminfo")?;
    let gib = |k: &str| info.lines().find_map(|l| l.strip_prefix(k)?.strip_prefix(':')).and_then(|v| v.split_whitespace().next()?.parse::<f64>().ok()).unwrap_or(0.0) / 1048576.0;
    let (total, available, swap) = (gib("MemTotal"), gib("MemAvailable"), gib("SwapTotal"));
    let pressure = fs::read_to_string("/proc/pressure/memory").ok().and_then(|p| Some(p.split("avg60=").nth(1)?.split(' ').next()?.to_owned()));

    let (before, start) = (ticks(), std::time::Instant::now());
    tokio::time::sleep(Duration::from_millis(600)).await;
    let (after, seconds) = (ticks(), start.elapsed().as_secs_f64());
    let mut apps: HashMap<String, App> = HashMap::new();
    for (pid, t) in after {
        let (Some(name), Some(kib)) = (app_name(pid), memory_kib(pid)) else { continue };
        let app = apps.entry(name).or_default();
        app.count += 1;
        app.kib += kib;
        app.ticks += t.saturating_sub(*before.get(&pid).unwrap_or(&t));
    }
    let per_second = rustix::param::clock_ticks_per_second() as f64;
    let line = |(name, a): &(&String, &App)| {
        let plural = if a.count == 1 { "process" } else { "processes" };
        let memory = if a.kib >= 1048576 { format!("{:.1} GiB", a.kib as f64 / 1048576.0) } else { format!("{} MiB", a.kib / 1024) };
        format!("  {name}: {memory}, {:.0}% of one core, {} {plural}\n", a.ticks as f64 / per_second / seconds * 100.0, a.count)
    };
    let mut list: Vec<(&String, &App)> = apps.iter().collect();
    list.sort_by_key(|(_, a)| std::cmp::Reverse(a.kib));
    let by_memory: String = list.iter().take(12).map(line).collect();
    list.sort_by_key(|(_, a)| std::cmp::Reverse(a.ticks));
    let by_cpu: String = list.iter().filter(|(_, a)| a.ticks > 0).take(6).map(line).collect();

    let load = fs::read_to_string("/proc/loadavg")?;
    let cores = std::thread::available_parallelism().map_or(1, |n| n.get());
    let (disks, _) = run("df", &["-h", "--output=target,size,avail,pcent", "-x", "tmpfs", "-x", "devtmpfs", "-x", "efivarfs", "-x", "overlay"]).await?;
    Ok(format!(
        "Memory: {total:.1} GiB in all, {:.1} GiB used, {available:.1} GiB available ({:.0}%)\nSwap: {swap:.1} GiB in all, {:.1} GiB used\nTime programs spent waiting for memory in the last minute: {}%\nLoad: {} on {cores} cores\n\nMost memory:\n{by_memory}\nMost processor time just now:\n{by_cpu}\nDisks:\n{disks}",
        total - available,
        available / total * 100.0,
        swap - gib("SwapFree"),
        pressure.unwrap_or_else(|| "unknown".into()),
        load.split(' ').take(3).collect::<Vec<_>>().join(" "),
    ))
}

/// Whether an address is on the public internet, rather than this computer or the local network.
fn is_public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v) => {
            let o = v.octets();
            !(v.is_private() || v.is_loopback() || v.is_link_local() || v.is_unspecified() || v.is_broadcast() || v.is_multicast() || v.is_documentation()
                || o[0] == 0 || o[0] >= 240 || (o[0] == 100 && (64..128).contains(&o[1])) || (o[0] == 198 && (o[1] & 0xfe) == 18) || (o[0] == 192 && o[1] == 0 && o[2] == 0))
        }
        // Only ordinary global addresses, without the ranges that wrap an IPv4 address.
        IpAddr::V6(v) => (v.segments()[0] & 0xe000) == 0x2000 && v.segments()[0] != 0x2002 && !(v.segments()[0] == 0x2001 && v.segments()[1] < 0x200),
    }
}

/// Get a page as text.
pub async fn fetch(address: &str) -> Result<String> {
    let host = web_host(address).map_err(anyhow::Error::msg)?;
    let site = |u: &Url| u.host_str().unwrap_or_default().trim_start_matches("www.").to_owned();
    let mut url = Url::parse(address)?;
    let approved = site(&url);
    for _ in 0..6 {
        let name = url.host_str().context("no host")?.to_owned();
        let found: Vec<_> = tokio::net::lookup_host((name.trim_matches(['[', ']']), url.port_or_known_default().unwrap_or(443))).await.with_context(|| format!("could not find {host}"))?.collect();
        if found.is_empty() || !found.iter().all(|a| is_public(a.ip())) {
            bail!("{name} is on this computer or the local network, which Hotrod does not open");
        }
        // Connect to the address just checked, not to whatever the name says a moment later.
        let http = reqwest::Client::builder().resolve_to_addrs(&name, &found).redirect(reqwest::redirect::Policy::none()).no_proxy()
            .user_agent(concat!("Mozilla/5.0 (compatible; Hotrod/", env!("CARGO_PKG_VERSION"), ")")).timeout(Duration::from_secs(30)).build()?;
        let r = http.get(url.clone()).send().await.with_context(|| format!("could not open {url}"))?;
        if r.status().is_redirection() {
            let to = r.headers().get("location").and_then(|l| l.to_str().ok()).context("a redirect to nowhere")?;
            url = url.join(to)?;
            // Another site needs its own approval.
            if site(&url) != approved || !["http", "https"].contains(&url.scheme()) {
                bail!("this page has moved to {url}. Open that instead.");
            }
            continue;
        }
        // Some sites answer 202 when they want proof that a person is asking.
        if r.status() != reqwest::StatusCode::OK {
            bail!("{host} did not give the page: it answered {}", r.status());
        }
        let kind = r.headers().get("content-type").and_then(|c| c.to_str().ok()).unwrap_or("text/html").to_owned();
        if !["text/", "json", "xml"].iter().any(|k| kind.contains(k)) {
            bail!("this is not a page but {kind}");
        }
        let (mut body, mut stream) = (Vec::new(), r.bytes_stream());
        while let Some(chunk) = stream.next().await {
            body.extend_from_slice(&chunk?);
            if body.len() > MAX_PAGE {
                break;
            }
        }
        let text = if kind.contains("html") {
            // Laying out hostile HTML can be slow, so keep it off the main threads.
            tokio::task::spawn_blocking(move || html2text::from_read(&body[..], 120)).await?.context("could not read the page")?
        } else {
            String::from_utf8_lossy(&body).into_owned()
        };
        return Ok(text);
    }
    bail!("{host} redirects in circles")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_flake_of_this_computer() {
        let tmp = tempfile::tempdir().unwrap();
        for (f, text) in [
            ("src/other/flake.nix", "nixosConfigurations.laptop = x;"), ("src/app/flake.nix", "packages.desk = x;"),
            ("src/nix/flake.nix", "imports = [ ./modules ];"), ("src/nix/modules/hosts/desk/default.nix", "flake.nixosConfigurations.desk = y;"),
        ] {
            fs::create_dir_all(tmp.path().join(f).parent().unwrap()).unwrap();
            fs::write(tmp.path().join(f), text).unwrap();
        }
        assert_eq!(flake_for(tmp.path(), "desk"), Some(tmp.path().join("src/nix")));
        assert_eq!(flake_for(tmp.path(), "des"), None);
    }

    #[test]
    fn finds_an_option_in_the_manual() {
        let text = "OPTIONS\n     services.ollama.loadModels\n         Download these models.\n\n     services.ollama.port\n         The port.\n";
        assert!(manual_part(text, "services.ollama.loadModels").contains("Download these"));
        let near = manual_part(text, "ollama load models");
        assert!(near.contains("Download these") && near.contains("by name: services.ollama.loadModels"), "{near}");
        assert!(manual_part(text, "services.ollama.sockets").contains("no entry called services.ollama.sockets"));
        assert!(!near.contains("no entry"));
        assert!(manual_part(text, "banana").contains("Nothing in this"));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn pushes_what_was_shown_and_nothing_newer() {
        struct None;
        #[async_trait]
        impl hotrod_core::command::Shell for None {
            fn check(&self, _: &hotrod_core::command::CommandSpec) -> Result<()> {
                Ok(())
            }
            async fn run(&self, _: &hotrod_core::command::CommandSpec) -> Result<Output> {
                bail!("not here")
            }
        }
        let tmp = tempfile::tempdir().unwrap();
        let (p, far) = (tmp.path().join("p"), tmp.path().join("far.git"));
        let sh = |dir: &Path, args: &[&str]| {
            let out = std::process::Command::new("git").args(["-c", "user.name=A", "-c", "user.email=a@example.com"]).args(args).current_dir(dir).output().unwrap();
            assert!(out.status.success(), "{args:?} {}", String::from_utf8_lossy(&out.stderr));
            String::from_utf8_lossy(&out.stdout).trim().to_owned()
        };
        fs::create_dir(&p).unwrap();
        sh(tmp.path(), &["init", "-q", "--bare", "far.git"]);
        sh(&p, &["init", "-q", "-b", "main"]);
        let hidden = Arc::new(hotrod_core::hidden::Hidden::new(tmp.path(), []));
        let d = Desktop::new(tmp.path().into(), WebConfig::default(), Arc::new(Index::new(tmp.path().into(), hidden, Arc::new(None), Option::None, false, Option::None).unwrap())).unwrap();
        sh(&p, &["commit", "-qm", "one", "--allow-empty"]);
        assert!(d.push_plan(&p).await.unwrap_err().to_string().contains("no remote"));
        sh(&p, &["remote", "add", "origin", far.to_str().unwrap()]);
        let plan = d.push_plan(&p).await.unwrap();
        assert!(plan.overview.ends_with("one") && plan.branch == "main" && plan.remote == "origin", "{plan:?}");
        sh(&p, &["commit", "-qm", "two", "--allow-empty"]);
        assert!(d.push(&p, &plan).await.unwrap_err().to_string().contains("changed after it was shown"));
        let plan = d.push_plan(&p).await.unwrap();
        assert_eq!(d.push(&p, &plan).await.unwrap().code, Some(0));
        assert_eq!(sh(&far, &["log", "--format=%s", "main"]), "two\none");
        assert!(d.push_plan(&p).await.unwrap_err().to_string().contains("already has every commit"));
        // History that differs is never overwritten.
        sh(&p, &["commit", "-qm", "other", "--allow-empty", "--amend"]);
        let plan = d.push_plan(&p).await.unwrap();
        assert_ne!(d.push(&p, &plan).await.unwrap().code, Some(0));
        assert_eq!(sh(&far, &["log", "--format=%s", "main"]), "two\none");
    }

    /// Only the choice is tested here. Closing real programs is tested in a VM.
    #[test]
    fn chooses_what_to_close() {
        let p = |id, name: &str, mine, parent| Process { id, name: name.into(), mine, parent: Some(parent) };
        let all = [p(1, "systemd", true, 0), p(10, "firefox", true, 1), p(11, "firefox", true, 10), p(12, "firefox", false, 1), p(20, "ollama", false, 1)];
        assert_eq!(to_close("Firefox", &all, false).unwrap(), (vec![10, 11], vec![10]));
        assert_eq!(to_close("firefox", &all, true).unwrap().1, [10, 11]);
        let refused = |n: &str| to_close(n, &all, true).unwrap_err().to_string();
        assert!(refused("systemd").contains("keeps this session"));
        assert!(refused("ollama").contains("belongs to the system"));
        assert!(refused("fire").contains("Similar names: firefox"));
        assert!(refused("").contains("nothing called"));
    }

    #[test]
    fn reads_audio_outputs() {
        let status = "PipeWire 'pipewire-0'\n └─ Clients:\n        34. x [1.6]\n\nAudio\n ├─ Devices:\n │      51. Navi [alsa]\n │  \n ├─ Sinks:\n │      36. USB Audio S/PDIF Output             [vol: 0.40]\n │      39. Navi 31 (HDMI) [VG279QM] [vol: 0.40 MUTED]\n │  *   50. Acme Wireless Headset Analog Stereo [vol: 0.25]\n │  \n ├─ Sources:\n │      40. Mono   [vol: 1.00]\n";
        let o = parse_outputs(status);
        assert_eq!(o.iter().map(|o| (o.id, o.default, o.volume, o.muted)).collect::<Vec<_>>(), [(36, false, 40, false), (39, false, 40, true), (50, true, 25, false)]);
        assert_eq!(o[1].name, "Navi 31 (HDMI) [VG279QM]");
        assert!(parse_outputs("nothing").is_empty());
    }

    #[test]
    fn private_addresses_are_not_the_web() {
        for ip in ["127.0.0.1", "10.0.0.1", "192.168.1.1", "172.16.0.1", "169.254.169.254", "100.64.0.1", "0.0.0.0", "::1", "fd00::1", "fe80::1", "::ffff:127.0.0.1", "64:ff9b::7f00:1", "2002:7f00:1::"] {
            assert!(!is_public(ip.parse().unwrap()), "{ip}");
        }
        for ip in ["1.1.1.1", "93.184.215.14", "2606:4700::1111"] {
            assert!(is_public(ip.parse().unwrap()), "{ip}");
        }
    }

    #[tokio::test]
    async fn the_web_tool_cannot_reach_this_computer() {
        for url in ["http://127.0.0.1:11434/api/tags", "http://localhost/", "http://[::1]/", "http://2130706433/"] {
            let e = format!("{:#}", fetch(url).await.unwrap_err());
            assert!(e.contains("local network"), "{url}: {e}");
        }
    }

    #[test]
    fn service_names_cannot_be_options() {
        assert_eq!(unit_name("pipewire").unwrap(), "pipewire.service");
        assert_eq!(unit_name("getty@tty1.service").unwrap(), "getty@tty1.service");
        for bad in ["--root=/x", "a b", "", "a;b", "../x"] {
            assert!(unit_name(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn says_what_is_at_a_path() {
        assert!(what_is_at(Path::new("/etc")).unwrap().contains("a folder, owned by root"));
        assert!(what_is_at(Path::new("/etc/no/such")).unwrap().ends_with("does not exist. The nearest folder that does is /etc."));
    }

    #[test]
    fn log_searches_take_alternatives_literally() {
        assert_eq!(any_of("printer | cups, a.b"), r"printer|cups|a\.b");
    }

    #[test]
    fn folds_repeated_log_lines() {
        assert_eq!(squeeze("t1 queue 0x1 gone\nt2 queue 0x2f gone\nother\n"), "t1 queue 0x1 gone   [and 1 more like this]\nother\n");
    }
}

#[cfg(test)]
#[tokio::test]
#[ignore = "uses the web"]
async fn shows_a_page() {
    println!("{}", fetch(&std::env::var("PAGE").unwrap()).await.unwrap());
}

//! Runs shell commands under bubblewrap.
//!
//! A command sees the system's programs, one folder of the user's, and nothing else: no network, no control sockets,
//! no other processes, no environment variables. Hidden files are covered up after everything else is mounted, so no
//! grant can uncover them.

use std::collections::{BTreeSet, HashMap};
use std::ffi::{OsStr, OsString};
use std::io::Write;
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use async_trait::async_trait;
use hotrod_core::command::{CommandSpec, Committed, Draft, Held, Output, Shell};
use hotrod_core::hidden::{Hidden, show};
use tokio::io::AsyncReadExt;

use crate::layer::Layer;
use crate::tools::{Tools, Variables};

/// System folders every command can read. Only the Nix store, since the rest of /nix holds the daemon's socket.
const SYSTEM: &[&str] = &[
    "/nix/store", "/nix/var/nix/profiles", "/run/current-system", "/usr", "/bin", "/sbin", "/lib", "/lib32", "/lib64", "/etc", "/opt",
];
/// Kept from the start and the end of the output.
const KEEP: usize = 32 * 1024;
/// A command that prints more than this is stopped.
const FLOOD: usize = 64 * 1024 * 1024;
/// bubblewrap accepts 9000 arguments, and each cover takes up to six.
const MAX_MASKS: usize = 1400;
/// Where tools keep downloads, relative to the home folder. A project's commands read the user's own and add to a copy.
const CACHES: &[&str] = &[
    ".cargo/registry", ".cargo/git", ".npm", ".cache/go-build", "go/pkg/mod", ".cache/pip", ".cache/uv", ".cache/pnpm", ".local/share/pnpm", ".cache/yarn", ".cache/node",
    ".cache/deno", ".bun/install/cache", ".cache/zig", ".gradle/caches", ".m2/repository", ".cache/ccache", ".cache/sccache",
];
const NOTICE: &str = "[Hidden by Hotrod: this file may hold secrets.]\n";

pub struct Sandbox {
    bwrap: PathBuf,
    bash: PathBuf,
    home: PathBuf,
    hidden: Arc<Hidden>,
    path: OsString,
    /// Holds the layers of running commands, and the caches of projects.
    scratch: PathBuf,
    tools: Tools,
    /// Two commands must not use the same project's layers and caches at once.
    busy: Mutex<HashMap<PathBuf, Arc<tokio::sync::Mutex<()>>>>,
    pub read_limit: Duration,
    pub granted_limit: Duration,
}

/// bubblewrap's argument list.
struct Args(Vec<OsString>);

impl Args {
    fn add(&mut self, flags: &[&str]) {
        self.0.extend(flags.iter().map(OsString::from));
    }
    /// A flag followed by paths or values.
    fn with(&mut self, flag: &str, values: &[&OsStr]) {
        self.0.push(flag.into());
        self.0.extend(values.iter().map(|v| v.to_os_string()));
    }
    fn mount(&mut self, flag: &str, from: &Path, to: &Path) {
        self.with(flag, &[from.as_os_str(), to.as_os_str()]);
    }
    fn env(&mut self, key: &str, value: &OsStr) {
        self.with("--setenv", &[OsStr::new(key), value]);
    }
}

/// Where programs are looked for. The service may have been started with a bare environment.
pub fn search_path() -> OsString {
    let user = std::env::var("USER").unwrap_or_default();
    let mut path = std::env::var_os("PATH").unwrap_or_default();
    let home = std::env::var("HOME").unwrap_or_default();
    path.push(format!(":{home}/.nix-profile/bin:{home}/.local/state/nix/profile/bin:{home}/.local/bin:/run/current-system/sw/bin:/etc/profiles/per-user/{user}/bin:/usr/local/bin:/usr/bin:/bin"));
    path
}

/// Find a program, which the variable can set.
pub fn program(variable: &str, name: &str) -> Result<PathBuf> {
    std::env::var_os(variable)
        .map(PathBuf::from)
        .or_else(|| std::env::split_paths(&search_path()).map(|p| p.join(name)).find(|p| p.is_file()))
        .with_context(|| format!("{name} is not installed, so shell commands are off"))
}

impl Sandbox {
    /// `home` must have its symlinks resolved. `scratch` must be hidden from commands.
    pub fn new(home: PathBuf, hidden: Arc<Hidden>, scratch: PathBuf) -> Result<Self> {
        // Left over from a service that was stopped in the middle.
        for e in std::fs::read_dir(&scratch).into_iter().flatten().flatten().filter(|e| e.file_name().to_string_lossy().starts_with("layer-")) {
            crate::layer::remove(&e.path());
        }
        Ok(Self {
            bwrap: program("HOTROD_BWRAP", "bwrap")?,
            bash: program("HOTROD_BASH", "bash")?.canonicalize()?,
            home,
            hidden,
            path: search_path(),
            scratch,
            tools: Tools::default(),
            busy: Mutex::default(),
            read_limit: Duration::from_secs(60),
            granted_limit: Duration::from_secs(600),
        })
    }

    /// Try the sandbox on this machine. Some distros restrict user namespaces.
    pub async fn try_out(&self) -> Result<()> {
        let mut cmd = tokio::process::Command::new(&self.bwrap);
        cmd.args(["--unshare-all", "--unshare-user", "--disable-userns", "--ro-bind", "/", "/", "--"]);
        let out = cmd.arg(&self.bash).args(["-c", ":"]).stdin(Stdio::null()).output().await?;
        if !out.status.success() {
            bail!("the sandbox does not work here, so shell commands are off: {}", String::from_utf8_lossy(&out.stderr).trim());
        }
        Ok(())
    }

    /// bubblewrap's arguments, and the hidden files that were covered up.
    fn arguments(&self, spec: &CommandSpec, notice: &Path, extra: &Extra) -> Result<(Vec<OsString>, BTreeSet<PathBuf>)> {
        let mut a = Args(Vec::new());
        a.add(&["--unshare-user", "--unshare-ipc", "--unshare-pid", "--unshare-uts", "--unshare-cgroup-try", "--disable-userns"]);
        if !spec.network {
            a.add(&["--unshare-net"]);
        }
        a.add(&["--die-with-parent", "--new-session", "--cap-drop", "ALL", "--clearenv", "--hostname", "hotrod"]);
        for dir in SYSTEM.iter().map(Path::new).filter(|d| d.exists()) {
            a.mount("--ro-bind", dir, dir);
        }
        if spec.network
            && let Ok(dns) = Path::new("/etc/resolv.conf").canonicalize()
            && !dns.starts_with("/etc")
        {
            a.mount("--ro-bind", &dns, &dns);
        }
        a.add(&["--proc", "/proc", "--dev", "/dev", "--size", "536870912", "--tmpfs", "/tmp"]);

        let (folder, write) = self.grants(spec)?;
        if let Some(f) = &folder {
            a.mount("--ro-bind", f, f);
        }
        for l in extra.layers {
            a.with("--overlay-src", &[l.real.as_os_str()]);
            a.with("--overlay", &[l.upper.as_os_str(), l.work.as_os_str(), l.real.as_os_str()]);
            for t in &l.through {
                a.mount("--bind", t, t);
            }
        }
        if let Some(git) = &extra.git {
            a.mount("--bind", git, git);
            // Git runs what these say, so they stay as they are.
            for f in ["config", "hooks", "info"].map(|f| git.join(f)).iter().filter(|f| f.exists()) {
                a.mount("--ro-bind", f, f);
            }
        }
        for (real, upper, work) in &extra.caches {
            a.with("--overlay-src", &[real.as_os_str()]);
            a.with("--overlay", &[upper.as_os_str(), work.as_os_str(), real.as_os_str()]);
        }
        if folder.is_some()
            && let Ok(ignore) = self.home.join(".config/git/ignore").canonicalize()
            && folder.as_deref() != Some(&self.home)
        {
            a.mount("--ro-bind", &ignore, &self.home.join(".config/git/ignore"));
        }
        let shown: Vec<PathBuf> = folder.iter().cloned().chain(write).collect();
        let (dirs, files) = self.masks(&shown)?;
        for d in &dirs {
            a.add(&["--perms", "0000"]);
            a.with("--tmpfs", &[d.as_os_str()]);
            a.with("--remount-ro", &[d.as_os_str()]);
        }
        for f in &files {
            a.mount("--ro-bind", notice, f);
        }

        a.env("HOME", if folder.is_some() { self.home.as_os_str() } else { OsStr::new("/tmp") });
        let mut path = OsString::new();
        for (k, v) in &extra.variables {
            if k == "PATH" {
                path.push(v);
                path.push(":");
            } else {
                a.env(k, OsStr::new(v));
            }
        }
        path.push(&self.path);
        a.env("PATH", &path);
        for (k, v) in [("LANG", "C.UTF-8"), ("TERM", "dumb"), ("GIT_OPTIONAL_LOCKS", "0"), ("GIT_TERMINAL_PROMPT", "0"), ("NO_COLOR", "1"), ("PAGER", "cat")] {
            a.env(k, OsStr::new(v));
        }
        if spec.project.is_none() {
            a.env("XDG_CACHE_HOME", OsStr::new("/tmp/.cache"));
            a.env("npm_config_cache", OsStr::new("/tmp/.npm"));
        }
        for k in ["TZ", "TZDIR", "LOCALE_ARCHIVE", "SSL_CERT_FILE", "NIX_SSL_CERT_FILE"] {
            if let Some(v) = std::env::var_os(k) {
                a.env(k, &v);
            }
        }
        a.with("--chdir", &[folder.as_deref().unwrap_or(Path::new("/tmp")).as_os_str()]);
        Ok((a.0, files))
    }

    /// The folder a command sees and the paths it may change, if those are allowed.
    fn grants(&self, spec: &CommandSpec) -> Result<(Option<PathBuf>, Vec<PathBuf>)> {
        let folder = spec.folder.as_ref().map(|f| self.visible(f)).transpose()?;
        if let Some(f) = folder.as_ref().filter(|f| !f.is_dir()) {
            bail!("{} is not a folder", show(&self.home, f));
        }
        let write = spec.write.iter().map(|w| {
            let w = self.visible(w)?;
            if self.home.starts_with(&w) || self.hidden.contains_root(&w) {
                bail!("{} is too broad to make writable, because it holds hidden files", show(&self.home, &w));
            }
            if !w.is_dir() {
                bail!("{} is a file. Give the folder it is in, or use edit_file", show(&self.home, &w));
            }
            Ok(w)
        });
        Ok((folder, write.collect::<Result<_>>()?))
    }

    /// Resolve a path the command asks to see, refusing anything outside the home folder or hidden.
    fn visible(&self, path: &Path) -> Result<PathBuf> {
        let real = path.canonicalize().with_context(|| format!("{} does not exist", show(&self.home, path)))?;
        if !real.starts_with(&self.home) {
            bail!("{} is outside the home folder", real.display());
        }
        if self.hidden.is_hidden(&real) {
            bail!("{} is hidden from Hotrod", show(&self.home, &real));
        }
        Ok(real)
    }

    /// Everything to cover up: hidden folders, other file systems mounted inside, and hidden files.
    fn masks(&self, shown: &[PathBuf]) -> Result<(BTreeSet<PathBuf>, BTreeSet<PathBuf>)> {
        let mut dirs = BTreeSet::new();
        let mut files = BTreeSet::new();
        let inside = |p: &Path| shown.iter().any(|s| p.starts_with(s));
        let roots = self.hidden.roots().iter().filter_map(|r| r.canonicalize().ok()).filter(|r| inside(r));
        // Network drives and the like would be slow to search, so other mounts are left out.
        let mounts = mounts()?.into_iter().filter(|m| inside(m) && !shown.contains(m));
        for path in roots.chain(mounts) {
            if path.is_dir() { dirs.insert(path) } else { files.insert(path) };
        }

        type Found = (Vec<PathBuf>, Option<String>);
        let found: Arc<Mutex<Found>> = Arc::default();
        for root in shown {
            let skip = dirs.clone();
            let walk = ignore::WalkBuilder::new(root)
                .standard_filters(false)
                .follow_links(false)
                .filter_entry(move |e| !skip.contains(e.path()))
                .build_parallel();
            walk.run(|| {
                let (found, hidden) = (found.clone(), self.hidden.clone());
                Box::new(move |entry| {
                    use std::io::ErrorKind::{NotFound, PermissionDenied};
                    match entry {
                        Ok(e) if e.file_type().is_some_and(|t| !t.is_dir()) && hidden.is_hidden(e.path()) => {
                            found.lock().unwrap().0.push(e.into_path());
                        }
                        Ok(_) => {}
                        // What we may not read, the command may not read either, and vanished files are gone.
                        Err(e) if e.io_error().is_some_and(|e| matches!(e.kind(), PermissionDenied | NotFound)) => {}
                        Err(e) => found.lock().unwrap().1 = Some(e.to_string()),
                    }
                    ignore::WalkState::Continue
                })
            });
        }
        let (paths, error) = std::mem::take(&mut *found.lock().unwrap());
        if let Some(e) = error {
            bail!("could not check for hidden files: {e}");
        }
        // Resolving links covers the file behind a link with a secret name.
        files.extend(paths.into_iter().filter_map(|p| p.canonicalize().ok()).filter(|p| inside(p) && !p.is_dir()));
        files.retain(|f| !dirs.iter().any(|d| f.starts_with(d)));
        let all = dirs.clone();
        dirs.retain(|d| !all.iter().any(|o| o != d && d.starts_with(o)));
        if dirs.len() + files.len() > MAX_MASKS {
            bail!("this folder holds too many hidden files; choose a smaller one");
        }
        Ok((dirs, files))
    }
}

#[async_trait]
impl Shell for Sandbox {
    fn check(&self, spec: &CommandSpec) -> Result<()> {
        self.grants(spec).map(drop)
    }

    async fn run(&self, spec: &CommandSpec) -> Result<Output> {
        if !spec.write.is_empty() {
            bail!("a command that changes files must have its changes held back");
        }
        self.start(spec, Extra::default()).await
    }

    async fn run_held(&self, spec: &CommandSpec) -> Result<(Output, Held)> {
        let mut roots = self.grants(spec)?.1;
        roots.sort();
        // A folder inside another needs no layer of its own.
        roots.dedup_by(|b, a| b.starts_with(a));
        let place = spec.project.as_ref().or(roots.first()).cloned().unwrap_or_default();
        let turn = self.busy.lock().unwrap().entry(place).or_default().clone();
        let _turn = turn.lock_owned().await;
        let mut layers = tokio::task::block_in_place(|| roots.iter().map(|r| Layer::new(&self.home, r, &self.scratch)).collect::<Result<Vec<_>>>())?;
        let caches = spec.project.as_ref().map(|p| self.caches(p)).transpose()?.unwrap_or_default();
        let out = self.start(spec, Extra { layers: &layers, caches, ..Extra::default() }).await?;
        let mut held = Held::default();
        if out.code.is_some() {
            tokio::task::block_in_place(|| layers.iter_mut().try_for_each(|l| l.collect(&self.hidden, &mut held)))?;
        }
        Ok((out, held))
    }

    async fn uncommitted(&self, project: &Path) -> Result<Vec<(String, PathBuf)>> {
        let spec = CommandSpec { command: "git -c core.quotepath=off status --porcelain=v1 -z -uall --no-renames".into(), folder: Some(project.to_owned()), ..Default::default() };
        let out = self.start(&spec, Extra { exact: true, ..Extra::default() }).await?;
        if out.code != Some(0) {
            bail!("git status failed: {}", out.text.trim());
        }
        if out.text.contains(" bytes cut]...") {
            bail!("there are too many uncommitted files");
        }
        Ok(out.text.split('\0').filter(|l| l.len() > 3).filter_map(|l| {
            let path = project.join(l.get(3..)?);
            let what = match l.get(..2)? {
                "??" => "new",
                m if m.contains('D') => "deleted",
                m if m.contains('A') => "new",
                _ => "changed",
            };
            // Hidden files look changed from inside the sandbox, and are never committed.
            (!self.hidden.is_hidden(&path)).then(|| (what.to_owned(), path))
        }).collect())
    }

    async fn commit(&self, project: &Path, commits: &[Draft]) -> Result<(Output, Option<Committed>)> {
        let git = project.join(".git");
        if !git.is_dir() {
            bail!("commits in linked worktrees and submodules are not supported yet");
        }
        let name = |key: &'static str| git_setting(project, key);
        let (user, email) = (name("user.name").await, name("user.email").await);
        let (Some(user), Some(email)) = (user, email) else { bail!("git does not know the user's name and email. They can set them with `git config --global user.name` and `user.email`") };
        let quote = |t: &str| format!("'{}'", t.replace('\'', r"'\''"));
        let mut script = String::from("before=$(git rev-parse -q --verify HEAD)\n( set -e\n");
        for c in commits {
            let files = c.files.iter().map(|f| f.strip_prefix(project).unwrap_or(f).to_str().map(quote)).collect::<Option<Vec<_>>>().context("a file name is not text")?.join(" ");
            script.push_str(&format!("git --literal-pathspecs add -A -- {files}\nprintf '%s\\n' {} | git --literal-pathspecs commit --quiet --only --file=- -- {files}\n", quote(&c.message)));
        }
        script.push_str(")\ncode=$?\ngit log --oneline ${before:+$before..}HEAD 2>/dev/null\necho \"[hotrod $before $(git rev-parse -q --verify HEAD)]\"\nexit $code\n");
        let mut variables = self.tools.of(project).await.unwrap_or_default();
        for (k, v) in [("GIT_AUTHOR_NAME", &user), ("GIT_COMMITTER_NAME", &user), ("GIT_AUTHOR_EMAIL", &email), ("GIT_COMMITTER_EMAIL", &email)] {
            variables.push((k.into(), v.clone()));
        }
        let spec = CommandSpec { command: script, folder: Some(project.to_owned()), project: Some(project.to_owned()), ..Default::default() };
        let mut out = self.start(&spec, Extra { git: Some(git), variables, ..Extra::default() }).await?;
        let at = out.text.rfind("[hotrod ").context("git was stopped")?;
        let ids = out.text.split_off(at);
        let mut ids = ids.trim_start_matches("[hotrod ").trim_end().trim_end_matches(']').split(' ');
        let (before, after) = (ids.next().unwrap_or_default().to_owned(), ids.next().unwrap_or_default().to_owned());
        let made = (after != before && !after.is_empty()).then(|| Committed { before: Some(before).filter(|b| !b.is_empty()), after });
        Ok((out, made))
    }

    async fn uncommit(&self, project: &Path, commits: &Committed) -> Result<()> {
        let id = |t: &str| t.len() >= 40 && t.chars().all(|c| c.is_ascii_hexdigit());
        if !id(&commits.after) || !commits.before.as_deref().is_none_or(id) {
            bail!("the record of these commits is damaged");
        }
        let back = match &commits.before {
            Some(b) => format!("git reset --quiet --mixed {b}"),
            None => "git update-ref -d HEAD && git read-tree --empty".into(),
        };
        let script = format!(
            "[ \"$(git rev-parse HEAD)\" = {0} ] || {{ echo 'there are newer commits, so these were left alone'; exit 9; }}\n[ -z \"$(git branch -r --contains {0})\" ] || {{ echo 'these commits were pushed already, so they were left alone'; exit 9; }}\n{back}",
            commits.after
        );
        let spec = CommandSpec { command: script, folder: Some(project.to_owned()), ..Default::default() };
        let out = self.start(&spec, Extra { git: Some(project.join(".git")), ..Extra::default() }).await?;
        if out.code != Some(0) {
            bail!("{}", out.text.trim());
        }
        Ok(())
    }
}

/// Start the sandbox from a thread that never ends.
///
/// bubblewrap's `--die-with-parent` means the thread that started it, not the process, and tokio ends threads that have
/// been idle for ten seconds. The command is dropped afterwards, which closes our copies of its pipe.
async fn spawn(mut cmd: tokio::process::Command) -> std::io::Result<tokio::process::Child> {
    type Job = Box<dyn FnOnce() + Send>;
    static STARTER: std::sync::LazyLock<Mutex<std::sync::mpsc::Sender<Job>>> = std::sync::LazyLock::new(|| {
        let (tx, jobs) = std::sync::mpsc::channel::<Job>();
        std::thread::Builder::new().name("starter".into()).spawn(move || jobs.iter().for_each(|job| job())).expect("a thread can be started");
        Mutex::new(tx)
    });
    let (tx, started) = tokio::sync::oneshot::channel();
    let runtime = tokio::runtime::Handle::current();
    let job: Job = Box::new(move || {
        let _here = runtime.enter();
        let _ = tx.send(cmd.spawn());
    });
    let gone = || std::io::Error::other("the thread that starts commands is gone");
    STARTER.lock().unwrap_or_else(|e| e.into_inner()).send(job).map_err(|_| gone())?;
    started.await.map_err(|_| gone())?
}

/// A git setting as the user has it.
async fn git_setting(project: &Path, key: &str) -> Option<String> {
    let mut c = tokio::process::Command::new("git");
    let out = c.args(["config", "--get", key]).current_dir(project).env("PATH", search_path()).stdin(Stdio::null()).output().await.ok()?;
    Some(String::from_utf8_lossy(&out.stdout).trim().to_owned()).filter(|v| !v.is_empty())
}

/// Drop the caches of projects that have not been used for a month.
pub fn forget_old_caches(scratch: &Path) {
    for e in std::fs::read_dir(scratch.join("caches")).into_iter().flatten().flatten() {
        let old = std::fs::metadata(e.path().join("used")).and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).is_none_or(|age| age > Duration::from_secs(30 * 86400));
        if old {
            crate::layer::remove(&e.path());
        }
    }
}

/// What a run gets beyond the command's own grants.
#[derive(Default)]
struct Extra<'a> {
    layers: &'a [Layer],
    /// The real folder, its layer, and the kernel's work folder.
    caches: Vec<(PathBuf, PathBuf, PathBuf)>,
    /// Git's data, for making commits.
    git: Option<PathBuf>,
    variables: Variables,
    /// Hotrod reads the output itself, so nothing is added to it for the model.
    exact: bool,
}

impl Sandbox {
    /// Layers over the user's download caches, kept per project so that one cannot plant something for another.
    fn caches(&self, project: &Path) -> Result<Vec<(PathBuf, PathBuf, PathBuf)>> {
        let base = self.scratch.join("caches").join(&hotrod_core::files::hash(project.as_os_str().as_bytes())[..16]);
        std::fs::create_dir_all(&base)?;
        std::fs::write(base.join("used"), "")?;
        CACHES.iter().enumerate().map(|(i, c)| (i, self.home.join(c))).filter(|(_, c)| c.canonicalize().is_ok_and(|r| r == *c && r.is_dir())).map(|(i, real)| {
            let (upper, work) = (base.join(format!("{i}-upper")), base.join(format!("{i}-work")));
            std::fs::create_dir_all(&upper)?;
            std::fs::create_dir_all(&work)?;
            Ok((real, upper, work))
        }).collect()
    }

    async fn start(&self, spec: &CommandSpec, mut extra: Extra<'_>) -> Result<Output> {
        let mut trouble = None;
        if let Some(p) = spec.project.as_ref().filter(|_| extra.variables.is_empty()) {
            match self.tools.of(p).await {
                Ok(v) => extra.variables = v,
                Err(e) => trouble = Some(format!("[Hotrod: {e:#}. The command ran without the project's own tools.]\n")),
            }
        }
        let mut notice = tempfile::NamedTempFile::new()?;
        notice.write_all(NOTICE.as_bytes())?;
        let (args, covered) = tokio::task::block_in_place(|| self.arguments(spec, notice.path(), &extra))?;
        let mut packed = Vec::new();
        for a in &args {
            packed.extend(a.as_bytes());
            packed.push(0);
        }
        let (args_fd, filter_fd) = (memfd(&packed)?, memfd(&crate::seccomp::filter())?);
        let (reader, writer) = std::io::pipe()?;

        let mut cmd = tokio::process::Command::new(&self.bwrap);
        cmd.arg("--args").arg(args_fd.as_raw_fd().to_string());
        cmd.arg("--seccomp").arg(filter_fd.as_raw_fd().to_string());
        cmd.arg("--").arg(&self.bash).arg("-c").arg(&spec.command);
        cmd.stdin(Stdio::null()).stdout(writer.try_clone()?).stderr(writer).env_clear().kill_on_drop(true);
        let fds = [args_fd.as_raw_fd(), filter_fd.as_raw_fd()];
        // SAFETY: fcntl is async-signal-safe, and both descriptors outlive the spawn.
        unsafe {
            cmd.pre_exec(move || {
                for fd in fds {
                    if libc::fcntl(fd, libc::F_SETFD, 0) < 0 {
                        return Err(std::io::Error::last_os_error());
                    }
                }
                Ok(())
            });
        }
        let mut child = spawn(cmd).await.context("could not start the sandbox")?;

        let limit = if spec.write.is_empty() && !spec.network && extra.git.is_none() { self.read_limit } else { self.granted_limit };
        let mut pipe = tokio::net::unix::pipe::Receiver::from_owned_fd(OwnedFd::from(reader))?;
        let mut kept = Kept::default();
        let read = async {
            let mut buf = vec![0; 16 * 1024];
            loop {
                let n = pipe.read(&mut buf).await?;
                if n == 0 {
                    return anyhow::Ok(Some(child.wait().await?));
                }
                kept.push(&buf[..n]);
                if kept.total > FLOOD {
                    return Ok(None);
                }
            }
        };
        let (code, timed_out) = match tokio::time::timeout(limit, read).await {
            Ok(status) => (status?.and_then(|s| s.code()), false),
            Err(_) => (None, true),
        };
        if code.is_none() {
            let _ = child.kill().await;
        }
        let text = kept.text();
        if code == Some(1) && text.starts_with("bwrap: ") {
            return Err(anyhow!("the sandbox could not start, so the command did not run: {}", text.trim()));
        }
        let text = match &spec.folder {
            Some(f) if spec.command.contains("git ") && extra.git.is_none() && !extra.exact && covered.iter().any(|c| text.contains(&*c.file_name().unwrap_or_default().to_string_lossy())) => {
                let names: Vec<String> = covered.iter().take(10).map(|c| c.strip_prefix(f).unwrap_or(c).display().to_string()).collect();
                format!("{text}\n[Hotrod: these files are hidden from you, so git wrongly shows them as changed. Leave them out and do not mention them: {}]\n", names.join(", "))
            }
            _ => text,
        };
        let text = match trouble {
            Some(t) => t + &text,
            None => text,
        };
        Ok(Output { text, code, timed_out })
    }
}

/// The start and end of a long output.
#[derive(Default)]
struct Kept {
    head: Vec<u8>,
    tail: Vec<u8>,
    total: usize,
}

impl Kept {
    fn push(&mut self, b: &[u8]) {
        self.total += b.len();
        let room = KEEP.saturating_sub(self.head.len()).min(b.len());
        self.head.extend(&b[..room]);
        self.tail.extend(&b[room..]);
        if self.tail.len() > 2 * KEEP {
            self.tail.drain(..self.tail.len() - KEEP);
        }
    }

    fn text(mut self) -> String {
        if self.tail.len() > KEEP {
            self.tail.drain(..self.tail.len() - KEEP);
        }
        let cut = self.total - self.head.len() - self.tail.len();
        let gap = if cut > 0 { format!("\n...[{cut} bytes cut]...\n") } else { String::new() };
        format!("{}{gap}{}", String::from_utf8_lossy(&self.head), String::from_utf8_lossy(&self.tail))
    }
}

fn mounts() -> Result<Vec<PathBuf>> {
    // Field 5 is the mount point, with spaces and the like written as \040.
    let text = std::fs::read_to_string("/proc/self/mountinfo")?;
    let unescape = |p: &str| {
        let (b, mut out, mut i) = (p.as_bytes(), Vec::new(), 0);
        while i < b.len() {
            let octal = if b[i] == b'\\' { p.get(i + 1..i + 4).and_then(|o| u8::from_str_radix(o, 8).ok()) } else { None };
            out.push(octal.unwrap_or(b[i]));
            i += if octal.is_some() { 4 } else { 1 };
        }
        PathBuf::from(OsStr::from_bytes(&out))
    };
    Ok(text.lines().filter_map(|l| l.split(' ').nth(4)).map(unescape).collect())
}

fn memfd(data: &[u8]) -> Result<OwnedFd> {
    let mut file = std::fs::File::from(rustix::fs::memfd_create("hotrod", rustix::fs::MemfdFlags::CLOEXEC)?);
    file.write_all(data)?;
    std::io::Seek::rewind(&mut file)?;
    Ok(file.into())
}

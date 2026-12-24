//! Runs shell commands under bubblewrap.
//!
//! A command sees the system's programs, one folder of the user's, and nothing else: no network, no control sockets,
//! no other processes, no environment variables. Hidden files are covered up after everything else is mounted, so no
//! grant can uncover them.

use std::collections::BTreeSet;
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
use hotrod_core::command::{CommandSpec, Output, Shell};
use hotrod_core::hidden::{Hidden, show};
use tokio::io::AsyncReadExt;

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
const NOTICE: &str = "[Hidden by Hotrod: this file may hold secrets.]\n";

pub struct Sandbox {
    bwrap: PathBuf,
    bash: PathBuf,
    home: PathBuf,
    hidden: Arc<Hidden>,
    path: OsString,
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
    path.push(format!(":/run/current-system/sw/bin:/etc/profiles/per-user/{user}/bin:/usr/local/bin:/usr/bin:/bin"));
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
    /// `home` must have its symlinks resolved.
    pub fn new(home: PathBuf, hidden: Arc<Hidden>) -> Result<Self> {
        Ok(Self {
            bwrap: program("HOTROD_BWRAP", "bwrap")?,
            bash: program("HOTROD_BASH", "bash")?.canonicalize()?,
            home,
            hidden,
            path: search_path(),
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

    fn arguments(&self, spec: &CommandSpec, notice: &Path) -> Result<Vec<OsString>> {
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
        for w in &write {
            a.mount("--bind", w, w);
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
        a.env("PATH", &self.path);
        for (k, v) in [("LANG", "C.UTF-8"), ("TERM", "dumb"), ("GIT_OPTIONAL_LOCKS", "0"), ("GIT_TERMINAL_PROMPT", "0"), ("NO_COLOR", "1"), ("PAGER", "cat"), ("XDG_CACHE_HOME", "/tmp/.cache"), ("npm_config_cache", "/tmp/.npm")] {
            a.env(k, OsStr::new(v));
        }
        for k in ["TZ", "TZDIR", "LOCALE_ARCHIVE", "SSL_CERT_FILE", "NIX_SSL_CERT_FILE"] {
            if let Some(v) = std::env::var_os(k) {
                a.env(k, &v);
            }
        }
        a.with("--chdir", &[folder.as_deref().unwrap_or(Path::new("/tmp")).as_os_str()]);
        Ok(a.0)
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
        let mut notice = tempfile::NamedTempFile::new()?;
        notice.write_all(NOTICE.as_bytes())?;
        let args = tokio::task::block_in_place(|| self.arguments(spec, notice.path()))?;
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
        let mut child = cmd.spawn().context("could not start the sandbox")?;
        drop(cmd); // closes our copies of the pipe

        let limit = if spec.write.is_empty() && !spec.network { self.read_limit } else { self.granted_limit };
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

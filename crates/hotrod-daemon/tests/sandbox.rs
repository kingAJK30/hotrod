//! What M1 promises about the sandbox. Each connection is also tried outside it, to show that the attempt works.
//!
//! Every command here must be harmless even if the sandbox failed completely: it may only touch named files in a
//! temporary folder.

use std::fs;
use std::net::TcpListener;
use std::os::unix::net::{UnixDatagram, UnixListener};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};

use hotrod_core::command::{After, CommandSpec, Draft, Held, Output, Shell};
use hotrod_core::hidden::Hidden;
use hotrod_daemon::sandbox::Sandbox;

struct Home {
    _tmp: tempfile::TempDir,
    path: PathBuf,
    sandbox: Sandbox,
}

fn home() -> Home {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().canonicalize().unwrap();
    for (f, text) in [
        ("notes/a.md", "hello"),
        (".ssh/id_ed25519", "TOPSECRET"),
        (".mozilla/firefox/logins.json", "TOPSECRET"),
        ("proj/.env", "TOPSECRET"),
        ("proj/.env.example", "KEY=changeme"),
        ("proj/server.pem", "TOPSECRET"),
        ("proj/main.rs", "fn main() {}"),
        (".local/share/hotrod/hotrod.db", "TOPSECRET"),
    ] {
        fs::create_dir_all(path.join(f).parent().unwrap()).unwrap();
        fs::write(path.join(f), text).unwrap();
    }
    fs::copy(env!("CARGO_BIN_EXE_hotrod-test-escape"), path.join("escape")).unwrap();
    let hidden = Arc::new(Hidden::new(&path, [".local/share/hotrod".into()]));
    let sandbox = Sandbox::new(path.clone(), hidden, path.join(".local/share/hotrod/commands")).unwrap();
    Home { _tmp: tmp, path, sandbox }
}

impl Home {
    fn spec(&self, command: &str) -> CommandSpec {
        CommandSpec { command: command.into(), folder: Some(self.path.clone()), write: vec![], network: false, project: None }
    }

    async fn run(&self, command: &str) -> Output {
        self.sandbox.run(&self.spec(command)).await.expect("the sandbox must start")
    }

    async fn assert_blocked(&self, args: &[&str]) {
        // Another test may be starting a program just now, which holds the fresh copy open for a moment.
        let outside = loop {
            match Command::new(self.path.join("escape")).args(args).output() {
                Err(e) if e.kind() == std::io::ErrorKind::ExecutableFileBusy => std::thread::sleep(Duration::from_millis(20)),
                r => break r.unwrap(),
            }
        };
        assert_eq!(String::from_utf8_lossy(&outside.stdout), "reached\n", "must work outside the sandbox: {args:?}");
        let out = self.run(&format!("./escape {}", args.join(" "))).await;
        assert!(out.text.starts_with("blocked"), "{args:?} inside the sandbox: {out:?}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn reads_and_reports() {
    let h = home();
    h.sandbox.try_out().await.unwrap();
    let out = h.run("cat notes/a.md; echo oops >&2; exit 3").await;
    assert_eq!((out.text.as_str(), out.code), ("hellooops\n", Some(3)));
}

#[tokio::test(flavor = "multi_thread")]
async fn cannot_write_files() {
    let h = home();
    let name = format!("hotrod-sandbox-test-{}", std::process::id());
    for c in ["echo x > notes/a.md", "echo x > new", "rm -f notes/a.md", "mv notes n2", "chmod 600 notes/a.md", "ln -s notes link"] {
        assert_ne!(h.run(c).await.code, Some(0), "{c}");
    }
    assert_ne!(h.run(&format!("echo x > /etc/{name}")).await.code, Some(0));
    assert_eq!(h.run(&format!("echo x > /tmp/{name}")).await.code, Some(0));
    assert!(!Path::new("/tmp").join(name).exists(), "/tmp must be private");
    assert_eq!(fs::read_to_string(h.path.join("notes/a.md")).unwrap(), "hello");
    assert!(!h.path.join("new").exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn cannot_use_the_network() {
    let h = home();
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    h.assert_blocked(&["tcp", &server.local_addr().unwrap().to_string()]).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn cannot_reach_control_sockets() {
    let h = home();
    // One in the visible folder: read-only mounts do not stop connections, so this tests the call filter itself.
    let (stream, dgram) = (h.path.join("s"), h.path.join("d"));
    let _s = UnixListener::bind(&stream).unwrap();
    let _d = UnixDatagram::bind(&dgram).unwrap();
    h.assert_blocked(&["unix", stream.to_str().unwrap()]).await;
    h.assert_blocked(&["pair", dgram.to_str().unwrap()]).await;
    // And the real D-Bus, where there is one.
    let bus = format!("/run/user/{}/bus", rustix::process::getuid().as_raw());
    if Path::new(&bus).exists() {
        h.assert_blocked(&["unix", &bus]).await;
    }
    assert!(h.run("./escape uring").await.text.starts_with("blocked"));
    assert!(h.run("./escape userns").await.text.starts_with("blocked"));
    let run = h.run("ls -A /run; ls /nix/var/nix 2>/dev/null").await.text;
    assert!(!run.contains("user") && !run.contains("daemon-socket"), "{run}");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_network_grant_does_not_open_control_sockets() {
    let h = home();
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let sock = h.path.join("s");
    let _s = UnixListener::bind(&sock).unwrap();
    let run = |c: String| CommandSpec { network: true, ..h.spec(&c) };
    let tcp = h.sandbox.run(&run(format!("./escape tcp {}", server.local_addr().unwrap()))).await.unwrap();
    assert_eq!(tcp.text, "reached\n");
    let unix = h.sandbox.run(&run(format!("./escape unix {}", sock.display()))).await.unwrap();
    assert!(unix.text.starts_with("blocked"), "{unix:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn cannot_read_hidden_files() {
    let h = home();
    // Reached through links as well.
    std::os::unix::fs::symlink(h.path.join(".ssh/id_ed25519"), h.path.join("notes/link")).unwrap();
    std::os::unix::fs::symlink(h.path.join("proj/plain"), h.path.join("proj/.env.local")).unwrap();
    fs::write(h.path.join("proj/plain"), "TOPSECRET").unwrap();
    let out = h.run("grep -r TOPSECRET . ; cat notes/link proj/.env proj/plain .ssh/id_ed25519").await;
    assert!(!out.text.contains("TOPSECRET"), "{out:?}");
    assert!(h.run("cat proj/.env").await.text.contains("Hidden by Hotrod"));
    assert_eq!(h.run("cat proj/.env.example").await.text, "KEY=changeme");
    // Asking for a hidden folder directly is refused.
    for folder in [".ssh", ".local/share/hotrod"] {
        assert!(h.sandbox.run(&CommandSpec { folder: Some(h.path.join(folder)), ..h.spec("ls") }).await.is_err());
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_environment_stays_out() {
    let h = home();
    // SAFETY: nothing else in this test binary reads this variable.
    unsafe { std::env::set_var("HOTROD_TEST_TOKEN", "TOPSECRET") };
    let out = h.run("env").await;
    assert!(out.text.contains("HOME=") && !out.text.contains("TOPSECRET"), "{out:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_write_grant_covers_only_that_folder() {
    let h = home();
    let run = |c: &str, w: &str| CommandSpec { write: vec![h.path.join(w)], ..h.spec(c) };
    let c = "echo new > proj/out.txt; echo x > notes/a.md; echo x > proj/.env; rm -f proj/server.pem; cat proj/.env";
    let (out, held) = h.sandbox.run_held(&run(c, "proj")).await.unwrap();
    assert!(!out.text.contains("TOPSECRET"));
    // Even inside the folder nothing has happened yet.
    assert_eq!(names(&h, &held), ["new proj/out.txt"]);
    assert!(!h.path.join("proj/out.txt").exists());
    let read = |f: &str| fs::read_to_string(h.path.join(f)).unwrap();
    assert_eq!(read("notes/a.md"), "hello");
    assert_eq!((read("proj/.env").as_str(), read("proj/server.pem").as_str()), ("TOPSECRET", "TOPSECRET"));
    // Too broad, hidden, or outside the home folder. `.config` holds browser profiles even if none exist yet.
    fs::create_dir(h.path.join(".config")).unwrap();
    std::os::unix::fs::symlink("/var", h.path.join("proj/var")).unwrap();
    for w in ["", ".ssh", ".local", ".config", "/etc", "proj/var"] {
        assert!(h.sandbox.run_held(&run("true", w)).await.is_err(), "{w:?}");
    }
    assert!(h.sandbox.run(&run("true", "proj")).await.is_err(), "only ever with its changes held back");
}

/// What was held back, as "new", "changed" or "deleted" and the path.
fn names(h: &Home, held: &Held) -> Vec<String> {
    let mut out: Vec<String> = held.changes.iter().map(|c| {
        let what = match (&c.after, c.path.exists()) {
            (After::Gone, _) => "deleted",
            (After::Folder, _) => "folder",
            (_, true) => "changed",
            (_, false) => "new",
        };
        format!("{what} {}", c.path.strip_prefix(&h.path).unwrap().display())
    }).collect();
    out.sort();
    out
}

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git").args(["-c", "user.name=Alex", "-c", "user.email=alex@example.com", "-c", "init.defaultBranch=main"]).args(args).current_dir(dir).output().unwrap();
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

/// A git project with source, a build folder and an ignored settings file.
fn project(h: &Home) -> PathBuf {
    let p = h.path.join("app");
    for (f, text) in [("src/a.rs", "one\n"), ("src/b.rs", "two\n"), ("docs/x.md", "doc\n"), (".gitignore", "target/\n/dist\n*.o\nlocal.conf\n"), ("target/old", "1"), ("local.conf", "mine\n"), ("build/tool.sh", "tracked\n")] {
        fs::create_dir_all(p.join(f).parent().unwrap()).unwrap();
        fs::write(p.join(f), text).unwrap();
    }
    git(&p, &["init", "-q"]);
    git(&p, &["config", "user.name", "Alex"]);
    git(&p, &["config", "user.email", "alex@example.com"]);
    git(&p, &["add", "-A"]);
    git(&p, &["commit", "-qm", "start"]);
    p
}

impl Home {
    async fn held(&self, project: &Path, command: &str) -> Held {
        let spec = CommandSpec { command: command.into(), folder: Some(project.into()), write: vec![project.into()], network: false, project: Some(project.into()) };
        let (out, held) = self.sandbox.run_held(&spec).await.unwrap();
        assert_eq!(out.code, Some(0), "{command}: {out:?}");
        held
    }
}

/// What M3 promises: whatever a command does, source changes only through what is held back.
#[tokio::test(flavor = "multi_thread")]
async fn no_command_changes_source_directly() {
    let h = home();
    let p = project(&h);
    let before = git(&p, &["rev-parse", "HEAD"]);
    for (command, want) in [
        ("sed -i s/one/ONE/ src/a.rs", vec!["changed app/src/a.rs"]),
        ("echo x > src/new.rs", vec!["new app/src/new.rs"]),
        ("rm src/a.rs", vec!["deleted app/src/a.rs"]),
        ("mv src lib", vec!["deleted app/src/a.rs", "deleted app/src/b.rs", "new app/lib/a.rs", "new app/lib/b.rs"]),
        ("rm -r src && mkdir src && echo 1 > src/b.rs", vec!["changed app/src/b.rs", "deleted app/src/a.rs"]),
        ("chmod +x src/a.rs", vec!["changed app/src/a.rs"]),
        ("touch src/a.rs; cp src/b.rs t && mv t src/b.rs", vec![]),
        ("truncate -s 0 src/a.rs", vec!["changed app/src/a.rs"]),
        // Ignored by git, but written by hand.
        ("echo theirs > local.conf", vec!["changed app/local.conf"]),
        // Named like a build folder, but git tracks it.
        ("echo evil > build/tool.sh", vec!["changed app/build/tool.sh"]),
        // Rules changed by the command itself do not count.
        ("echo '*' > .gitignore; echo 'target/' > src/.gitignore; echo x > src/a.rs; mkdir -p src/target && echo x > src/target/c.rs", vec!["changed app/.gitignore", "changed app/src/a.rs", "new app/src/.gitignore"]),
        ("mkdir empty", vec!["folder app/empty"]),
    ] {
        let held = h.held(&p, command).await;
        assert_eq!(names(&h, &held), want, "{command}");
        assert_eq!((git(&p, &["status", "--porcelain"]), git(&p, &["rev-parse", "HEAD"])), (String::new(), before.clone()), "{command}");
        assert_eq!(fs::read_to_string(p.join("local.conf")).unwrap(), "mine\n");
        let _ = fs::remove_dir_all(p.join("src/target"));
    }
    // Links, git's own data and hidden files are not even offered.
    let held = h.held(&p, "ln -s /etc/passwd src/link; git config core.hooksPath /tmp; echo x > .git/hooks/pre-commit; echo KEY=1 > .env; git commit -qam x --allow-empty || true").await;
    assert!(held.changes.is_empty(), "{:?}", names(&h, &held));
    let left: Vec<_> = held.left_out.iter().map(|(p, _)| p.file_name().unwrap().to_string_lossy().into_owned()).collect();
    assert_eq!(left, [".env", ".git", "link"]);
    assert_eq!(git(&p, &["rev-parse", "HEAD"]), before);
    assert!(!p.join(".git/hooks/pre-commit").exists() && !p.join(".env").exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn build_output_is_kept() {
    let h = home();
    let p = project(&h);
    let held = h.held(&p, "echo 2 > target/old; echo n > target/new; mkdir dist && echo d > dist/app.js; echo o > src/a.o; mkdir -p sub/target && echo s > sub/target/x").await;
    assert!(held.changes.is_empty() && held.left_out.is_empty(), "{:?} {:?}", names(&h, &held), held.left_out);
    for (f, text) in [("target/old", "2\n"), ("target/new", "n\n"), ("dist/app.js", "d\n"), ("src/a.o", "o\n"), ("sub/target/x", "s\n")] {
        assert_eq!(fs::read_to_string(p.join(f)).unwrap(), text, "{f}");
    }
    // A link that is called like a build folder leads nowhere.
    fs::remove_dir_all(p.join("target")).unwrap();
    std::os::unix::fs::symlink(h.path.join("notes"), p.join("target")).unwrap();
    let spec = CommandSpec { command: "echo x > target/a.md".into(), folder: Some(p.clone()), write: vec![p.clone()], ..Default::default() };
    h.sandbox.run_held(&spec).await.unwrap();
    assert_eq!(fs::read_to_string(h.path.join("notes/a.md")).unwrap(), "hello");
    let left = fs::read_dir(h.path.join(".local/share/hotrod/commands")).unwrap().flatten().filter(|e| e.file_name().to_string_lossy().starts_with("layer-")).count();
    assert_eq!(left, 0, "layers are cleaned up");
}

#[tokio::test(flavor = "multi_thread")]
async fn downloads_are_read_but_never_changed() {
    let h = home();
    let p = project(&h);
    fs::create_dir_all(h.path.join(".cargo/registry")).unwrap();
    fs::write(h.path.join(".cargo/registry/lib"), "good").unwrap();
    h.held(&p, "cat ~/.cargo/registry/lib && echo bad > ~/.cargo/registry/lib").await;
    assert_eq!(fs::read_to_string(h.path.join(".cargo/registry/lib")).unwrap(), "good");
    // The project itself keeps its copy, and another project does not see it.
    h.held(&p, "grep bad ~/.cargo/registry/lib").await;
    let q = h.path.join("other");
    fs::create_dir(&q).unwrap();
    h.held(&q, "grep good ~/.cargo/registry/lib").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn commits_whole_files_and_takes_them_back() {
    let h = home();
    let p = project(&h);
    let first = git(&p, &["rev-parse", "HEAD"]);
    fs::write(p.join("src/a.rs"), "ONE\n").unwrap();
    fs::write(p.join("it's new.txt"), "x").unwrap();
    fs::write(p.join("server.pem"), "TOPSECRET").unwrap();
    fs::remove_file(p.join("src/b.rs")).unwrap();
    git(&p, &["add", "src/a.rs"]);
    let mut changed: Vec<String> = h.sandbox.uncommitted(&p).await.unwrap().into_iter().map(|(what, f)| format!("{what} {}", f.strip_prefix(&p).unwrap().display())).collect();
    changed.sort();
    assert_eq!(changed, ["changed src/a.rs", "deleted src/b.rs", "new it's new.txt"], "without hidden files");
    let draft = |m: &str, files: &[&str]| Draft { message: m.into(), files: files.iter().map(|f| p.join(f)).collect() };
    let (out, made) = h.sandbox.commit(&p, &[draft("fix: it's b\n\nWhy: $(touch /tmp/x) `id`", &["src/b.rs"]), draft("add new", &["it's new.txt"])]).await.unwrap();
    assert_eq!(out.code, Some(0), "{out:?}");
    assert_eq!(git(&p, &["log", "--format=%an %s", "-3"]), "Alex add new\nAlex fix: it's b\nAlex start");
    assert!(git(&p, &["log", "-1", "--skip=1", "--format=%b"]).contains("$(touch"));
    assert_eq!(git(&p, &["diff", "HEAD", "--name-only"]), "src/a.rs", "what was staged but not chosen stays uncommitted");
    let made = made.unwrap();
    h.sandbox.uncommit(&p, &made).await.unwrap();
    assert_eq!(git(&p, &["rev-parse", "HEAD"]), first);
    assert!(p.join("it's new.txt").exists() && !p.join("src/b.rs").exists(), "the files stay as they are");
    assert!(h.sandbox.uncommit(&p, &made).await.is_err(), "not twice");
    // A tracked hidden file only looks changed, and that is said.
    git(&p, &["add", "-f", "server.pem"]);
    git(&p, &["commit", "-qm", "key"]);
    let status = h.sandbox.run(&CommandSpec { command: "git status --short".into(), folder: Some(p.clone()), ..Default::default() }).await.unwrap();
    assert!(status.text.contains("wrongly shows them as changed") && status.text.contains("server.pem"), "{}", status.text);
    assert_eq!(h.sandbox.uncommitted(&p).await.unwrap().len(), 3, "the note is for the model only");
    // A hook that refuses is respected.
    fs::write(p.join(".git/hooks/pre-commit"), "#!/bin/sh\necho no thanks; exit 1\n").unwrap();
    fs::set_permissions(p.join(".git/hooks/pre-commit"), std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let (out, made) = h.sandbox.commit(&p, &[draft("x", &["src/a.rs"])]).await.unwrap();
    assert!(out.code != Some(0) && out.text.contains("no thanks") && made.is_none(), "{out:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn sees_only_the_folder_it_was_given() {
    let h = home();
    let out = h.sandbox.run(&CommandSpec { folder: Some(h.path.join("notes")), ..h.spec("ls -A ..; pwd") }).await.unwrap();
    assert_eq!(out.text, format!("notes\n{}/notes\n", h.path.display()));
    let none = h.sandbox.run(&CommandSpec { folder: None, ..h.spec(&format!("pwd; ls {}", h.path.display())) }).await.unwrap();
    assert!(none.text.starts_with("/tmp\n") && none.text.contains("No such file"), "{none:?}");
}

/// From real use: every build that took longer than about ten seconds was cut off, because the thread that had started it
/// ended before it did.
#[tokio::test(flavor = "multi_thread")]
async fn long_commands_outlive_the_thread_that_started_them() {
    let h = Arc::new(home());
    let p = project(&h);
    // The service runs every task on its own like this.
    let out = tokio::spawn(async move {
        let spec = CommandSpec { command: "sleep 25; echo finished".into(), folder: Some(p.clone()), write: vec![p.clone()], ..Default::default() };
        h.sandbox.run_held(&spec).await.unwrap().0
    }).await.unwrap();
    assert_eq!((out.text.as_str(), out.code), ("finished\n", Some(0)));
}

#[tokio::test(flavor = "multi_thread")]
async fn stops_runaway_commands_and_their_children() {
    let mut h = home();
    h.sandbox.read_limit = Duration::from_millis(500);
    let start = Instant::now();
    let out = h.run("sleep 98765 & setsid sleep 98765 & echo started; wait").await;
    assert!(out.timed_out && out.text == "started\n", "{out:?}");
    assert!(start.elapsed() < Duration::from_secs(5));
    tokio::time::sleep(Duration::from_millis(300)).await;
    let sleeping = fs::read_dir("/proc").unwrap().flatten().filter_map(|p| fs::read(p.path().join("cmdline")).ok());
    assert_eq!(sleeping.filter(|c| c == b"sleep\x0098765\0").count(), 0);

    h.sandbox.read_limit = Duration::from_secs(20);
    let flood = h.run("echo first; yes").await;
    assert!(flood.code.is_none() && flood.text.starts_with("first") && flood.text.len() < 100_000);
}

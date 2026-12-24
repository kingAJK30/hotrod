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

use hotrod_core::command::{CommandSpec, Output, Shell};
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
    let sandbox = Sandbox::new(path.clone(), hidden).unwrap();
    Home { _tmp: tmp, path, sandbox }
}

impl Home {
    fn spec(&self, command: &str) -> CommandSpec {
        CommandSpec { command: command.into(), folder: Some(self.path.clone()), write: vec![], network: false }
    }

    async fn run(&self, command: &str) -> Output {
        self.sandbox.run(&self.spec(command)).await.expect("the sandbox must start")
    }

    async fn assert_blocked(&self, args: &[&str]) {
        let outside = Command::new(self.path.join("escape")).args(args).output().unwrap();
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
    let out = h.sandbox.run(&run(c, "proj")).await.unwrap();
    assert!(!out.text.contains("TOPSECRET"));
    let read = |f: &str| fs::read_to_string(h.path.join(f)).unwrap();
    assert_eq!((read("proj/out.txt").as_str(), read("notes/a.md").as_str()), ("new\n", "hello"));
    assert_eq!((read("proj/.env").as_str(), read("proj/server.pem").as_str()), ("TOPSECRET", "TOPSECRET"));
    // Too broad, hidden, or outside the home folder. `.config` holds browser profiles even if none exist yet.
    fs::create_dir(h.path.join(".config")).unwrap();
    std::os::unix::fs::symlink("/var", h.path.join("proj/var")).unwrap();
    for w in ["", ".ssh", ".local", ".config", "/etc", "proj/var"] {
        assert!(h.sandbox.run(&run("true", w)).await.is_err(), "{w:?}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn sees_only_the_folder_it_was_given() {
    let h = home();
    let out = h.sandbox.run(&CommandSpec { folder: Some(h.path.join("notes")), ..h.spec("ls -A ..; pwd") }).await.unwrap();
    assert_eq!(out.text, format!("notes\n{}/notes\n", h.path.display()));
    let none = h.sandbox.run(&CommandSpec { folder: None, ..h.spec(&format!("pwd; ls {}", h.path.display())) }).await.unwrap();
    assert!(none.text.starts_with("/tmp\n") && none.text.contains("No such file"), "{none:?}");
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

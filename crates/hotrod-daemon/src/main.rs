use std::fs;
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use async_trait::async_trait;
use hotrod_core::agent::{Agent, Limits};
use hotrod_core::api::socket_path;
use hotrod_core::command::{CommandSpec, Output, Shell};
use hotrod_core::files::Files;
use hotrod_core::hidden::Hidden;
use hotrod_core::store::Store;
use hotrod_daemon::api::{Service, router};
use hotrod_daemon::index::Index;
use hotrod_daemon::meaning::Meaning;
use hotrod_daemon::model::{Embedder, Server};
use hotrod_daemon::sandbox::Sandbox;
use hotrod_daemon::settings::SettingsFile;
use hotrod_daemon::system::Desktop;
use tokio::net::{UnixListener, UnixStream};
use tokio::signal::unix::{SignalKind, signal};
use tokio::sync::Semaphore;

/// Stands in when there is no working sandbox. Commands never run without one.
struct NoShell(String);

#[async_trait]
impl Shell for NoShell {
    fn check(&self, _: &CommandSpec) -> Result<()> {
        bail!("{}", self.0)
    }
    async fn run(&self, _: &CommandSpec) -> Result<Output> {
        bail!("{}", self.0)
    }
}

fn folder(variable: &str, home: &Path, default: &str) -> PathBuf {
    std::env::var_os(variable).map(PathBuf::from).filter(|p| p.is_absolute()).unwrap_or_else(|| home.join(default)).join("hotrod")
}

fn private_dir(path: &Path) -> Result<()> {
    fs::DirBuilder::new().recursive(true).mode(0o700).create(path)?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).with_context(|| format!("cannot protect {}", path.display()))
}

#[tokio::main]
async fn main() -> Result<()> {
    match std::env::args().nth(1).as_deref() {
        None => {}
        Some("--version" | "-V") => {
            println!("hotrod-daemon {}", env!("CARGO_PKG_VERSION"));
            return Ok(());
        }
        Some(_) => {
            println!("The Hotrod service. It takes no options; settings are in ~/.config/hotrod/config.toml. Talk to it with `hotrod`.");
            return Ok(());
        }
    }
    if rustix::process::geteuid().is_root() {
        bail!("Hotrod must not run as root");
    }
    // Known now, since an update may replace it while it runs.
    let program = std::env::current_exe()?;
    let home = PathBuf::from(std::env::var_os("HOME").context("HOME is not set")?).canonicalize()?;
    let (config_dir, data) = (folder("XDG_CONFIG_HOME", &home, ".config"), folder("XDG_DATA_HOME", &home, ".local/share"));
    let settings = SettingsFile::new(home.clone(), config_dir.join("config.toml"), "/etc/hotrod/config.toml".into());
    let config = settings.load()?;
    private_dir(&data)?;
    let hidden = Arc::new(Hidden::new(&home, [data.clone(), config_dir].into_iter().chain(config.hidden.clone())));

    let sandbox = async {
        let s = Sandbox::new(home.clone(), hidden.clone(), data.join("commands"))?;
        s.try_out().await?;
        anyhow::Ok(s)
    };
    let (shell, sandbox_problem): (Arc<dyn Shell>, _) = match sandbox.await {
        Ok(s) => (Arc::new(s), None),
        Err(e) => {
            eprintln!("warning: {e:#}");
            (Arc::new(NoShell(format!("{e:#}"))), Some(format!("{e:#}")))
        }
    };

    let store = Arc::new(Store::open(&data.join("hotrod.db"))?);
    let server = Arc::new(Server::new(config.model.clone())?);
    if !server.is_local() {
        eprintln!("warning: the model at {} is not on this computer, so task text and file contents are sent there", config.model.url);
    }
    // Unless the user says so, documents are only sent to a model on this computer.
    let meaning: Option<Arc<dyn Meaning>> = match config.files.meaning.as_deref().map(str::trim) {
        Some("") => None,
        None if !server.is_local() => None,
        name => Some(Arc::new(Embedder { server: server.clone(), model: name.unwrap_or("nomic-embed-text").to_owned() })),
    };
    let index = Arc::new(Index::new(home.clone(), hidden.clone(), shell.clone(), Some(&data.join("index.db")), config.files.contents, meaning.clone())?);
    let recorder_home = home.clone();
    let mut service = Service::new(
        Agent {
            model: server.clone(),
            shell,
            system: Arc::new(Desktop::new(home.clone(), config.web, index.clone())?),
            files: Files::new(home, hidden, data.join("backups")),
            store,
            limits: Limits { context_tokens: config.model.context, think: config.model.thinking, ..Limits::default() },
            turn: Arc::new(Semaphore::new(1)),
            sessions: Default::default(),
            reading: Default::default(),
        },
        Some(server),
        config.model.name,
        sandbox_problem,
        meaning,
    );
    service.settings = Some(settings);
    let service = Arc::new(service);

    let (cleaner, scratch) = (service.clone(), data.join("commands"));
    tokio::spawn(async move {
        loop {
            hotrod_daemon::sandbox::forget_old_caches(&scratch);
            match cleaner.agent.store.forget_old() {
                Ok(ids) => cleaner.agent.files.forget(&ids),
                Err(e) => eprintln!("warning: could not clear old output: {e:#}"),
            }
            tokio::time::sleep(Duration::from_secs(6 * 3600)).await;
        }
    });

    let turn = service.agent.turn.clone();
    tokio::spawn(async move {
        let mut complained = false;
        loop {
            if let Err(e) = index.update(true).await {
                eprintln!("warning: could not index files: {e:#}");
            }
            // Only while no task needs the model and the computer has little else to do.
            let cores = std::thread::available_parallelism().map_or(1, |n| n.get()) as f32;
            let load = || fs::read_to_string("/proc/loadavg").ok().and_then(|l| l.split(' ').next()?.parse::<f32>().ok()).unwrap_or(0.0);
            if let Err(e) = index.understand(|| turn.available_permits() > 0 && load() < cores * 0.6).await
                && !std::mem::replace(&mut complained, true)
            {
                eprintln!("warning: searching files by meaning is off: {e:#}");
            }
            tokio::time::sleep(Duration::from_secs(600)).await;
        }
    });

    // Every so often, note which app and project are in front. Never titles or contents.
    let (recorder, home) = (service.clone(), recorder_home);
    tokio::spawn(async move {
        const EVERY: u64 = 20;
        loop {
            tokio::time::sleep(Duration::from_secs(EVERY)).await;
            let store = &recorder.agent.store;
            if !store.records_activity().unwrap_or(false) {
                continue;
            }
            let Ok(Some(windows)) = recorder.agent.system.windows().await else { continue };
            if let Some(w) = windows.iter().find(|w| w.focused && !w.app.is_empty()) {
                let project = hotrod_daemon::desktop::project_of(w.pid, &home);
                let _ = store.add_activity(&w.app, project.as_deref(), EVERY as i64);
            }
        }
    });

    let socket = socket_path()?;
    private_dir(socket.parent().context("the socket path has no folder")?)?;
    if UnixStream::connect(&socket).await.is_ok() {
        bail!("Hotrod is already running");
    }
    let _ = fs::remove_file(&socket);
    let listener = UnixListener::bind(&socket).with_context(|| format!("cannot listen on {}", socket.display()))?;
    fs::set_permissions(&socket, fs::Permissions::from_mode(0o600))?;
    eprintln!("Hotrod is listening on {}", socket.display());

    let (mut term, mut int) = (signal(SignalKind::terminate())?, signal(SignalKind::interrupt())?);
    let mut again = false;
    tokio::select! {
        r = axum::serve(listener, router(service.clone())) => r?,
        _ = term.recv() => {}
        _ = int.recv() => {}
        _ = service.restart.notified() => again = true,
    }
    service.cancel_all();
    tokio::time::sleep(Duration::from_millis(200)).await;
    let _ = fs::remove_file(&socket);
    if again {
        // In the same process, so that it works with and without systemd.
        return Err(std::process::Command::new(program).exec()).context("cannot start again");
    }
    Ok(())
}

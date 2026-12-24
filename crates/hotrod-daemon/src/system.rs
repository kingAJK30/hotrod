//! Looks at the real computer, and changes sound, services and root-owned things.
//!
//! These run outside the sandbox, so each one is a fixed program with fixed arguments. Only [`System::root`] runs a
//! command from the model, after the user's approval and password.

use std::collections::HashMap;
use std::fs;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::LazyLock;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use async_trait::async_trait;
use futures_util::StreamExt;
use hotrod_core::command::Output;
use hotrod_core::system::{AudioChange, AudioDevice, Probe, ServiceVerb, System, web_host};
use regex::Regex;
use reqwest::Url;
use tokio::io::AsyncWriteExt;
use tokio::process::Command;

pub struct Desktop {
    home: PathBuf,
    search: String,
}

const LOG_LINES: usize = 120;
const MAX_PAGE: usize = 3 * 1024 * 1024;
const ROOT_LIMIT: Duration = Duration::from_secs(600);

impl Desktop {
    /// `search` is an address with `{query}` in it.
    pub fn new(home: PathBuf, search: String) -> Result<Self> {
        if !search.contains("{query}") {
            bail!("the search address must contain {{query}}");
        }
        Ok(Self { home, search })
    }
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
        let mut text = format!("This computer runs {name}. The user's home folder is {}. It is {}.", self.home.display(), now.trim());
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
                    args.extend([format!("--grep={}", regex::escape(c)), "--case-sensitive=no".into()]);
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
                logs(&args).await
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
        waiting(child.id().context("the command ended early")?);
        tokio::time::sleep(Duration::from_millis(700)).await;
        child.stdin.take().context("no input")?.write_all(b"\n").await?;
        // Some extra time for typing the password.
        let out = tokio::time::timeout(ROOT_LIMIT + Duration::from_secs(120), child.wait_with_output()).await;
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

    fn search_url(&self, query: &str) -> Result<String> {
        let query: String = query.trim().bytes().map(|b| match b {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'_' | b'.' => (b as char).to_string(),
            b' ' => "+".into(),
            b => format!("%{b:02X}"),
        }).collect();
        if query.is_empty() {
            bail!("the search is empty");
        }
        Ok(self.search.replace("{query}", &query))
    }

    async fn fetch(&self, url: &str) -> Result<String> {
        fetch(url).await
    }
}

/// The folder of the user's NixOS configuration, if it is easy to find.
fn nixos_config(home: &Path) -> Option<PathBuf> {
    let system = |d: &Path| fs::read_to_string(d.join("flake.nix")).is_ok_and(|t| t.contains("nixosSystem") || t.contains("nixosConfigurations")) || d.join("configuration.nix").exists();
    let near = fs::read_dir(home).into_iter().flatten().flatten().map(|e| e.path());
    let config = fs::read_dir(home.join(".config")).into_iter().flatten().flatten().map(|e| e.path());
    std::iter::once(PathBuf::from("/etc/nixos")).chain(near).chain(config).find(|d| system(d)).and_then(|d| d.canonicalize().ok())
}

async fn service_status(name: &str) -> Result<String> {
    let unit = unit_name(name)?;
    let mut out = String::new();
    for (scope, what) in [("--system", "System service"), ("--user", "User service")] {
        let (state, _) = run("systemctl", &[scope, "show", "--property=LoadState", "--value", "--", &unit]).await?;
        if state.trim() != "not-found" {
            out.push_str(&format!("{what}:\n{}\n", run("systemctl", &[scope, "status", "--no-pager", "--full", "--lines=20", "--", &unit]).await?.0));
        }
    }
    if out.is_empty() {
        let stem = unit.split(['.', '@']).next().unwrap_or(&unit).to_owned();
        out = format!("There is no service called {unit}.");
        for scope in ["--system", "--user"] {
            let (near, _) = run("systemctl", &[scope, "list-units", "--all", "--plain", "--no-legend", "--no-pager", &format!("*{stem}*")]).await?;
            if !near.trim().is_empty() {
                out.push_str(&format!("\nSimilar ({}):\n{near}", &scope[2..]));
            }
        }
    }
    Ok(out)
}

async fn logs(filters: &[String]) -> Result<String> {
    let lines = format!("--lines={}", LOG_LINES * 5);
    let mut args = vec!["--quiet", "--no-pager", "--output=short-iso", &lines];
    args.extend(filters.iter().map(String::as_str));
    let (text, _) = run("journalctl", &args).await?;
    Ok(if text.trim().is_empty() { "No matching log lines.".into() } else { squeeze(&text) })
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
        format!("  {name}: {:.1} GiB, {:.0}% of one core, {} {plural}\n", a.kib as f64 / 1048576.0, a.ticks as f64 / per_second / seconds * 100.0, a.count)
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

async fn fetch(address: &str) -> Result<String> {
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
        if !r.status().is_success() {
            bail!("{host} answered {}", r.status());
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
        return Ok(direct_links(&text));
    }
    bail!("{host} redirects in circles")
}

/// Search pages send links through themselves. Show where they lead instead.
fn direct_links(text: &str) -> String {
    static WRAPPED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?:https?:)?//duckduckgo\.com/l/\?uddg=([^&\s]+)\S*").unwrap());
    WRAPPED.replace_all(text, |c: &regex::Captures| {
        let (b, mut out, mut i) = (c[1].as_bytes(), Vec::new(), 0);
        while i < b.len() {
            let hex = if b[i] == b'%' { c[1].get(i + 1..i + 3).and_then(|h| u8::from_str_radix(h, 16).ok()) } else { None };
            out.push(hex.unwrap_or(b[i]));
            i += if hex.is_some() { 3 } else { 1 };
        }
        String::from_utf8_lossy(&out).into_owned()
    }).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_audio_outputs() {
        let status = "PipeWire 'pipewire-0'\n └─ Clients:\n        34. x [1.6]\n\nAudio\n ├─ Devices:\n │      51. Navi [alsa]\n │  \n ├─ Sinks:\n │      36. USB Audio S/PDIF Output             [vol: 0.40]\n │      39. Navi 31 (HDMI) [VG279QM] [vol: 0.40 MUTED]\n │  *   50. HyperX Cloud Flight Wireless Analog Stereo [vol: 0.25]\n │  \n ├─ Sources:\n │      40. Mono   [vol: 1.00]\n";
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
    fn folds_repeated_log_lines_and_unwraps_links() {
        assert_eq!(squeeze("t1 queue 0x1 gone\nt2 queue 0x2f gone\nother\n"), "t1 queue 0x1 gone   [and 1 more like this]\nother\n");
        assert_eq!(direct_links("[1]: //duckduckgo.com/l/?uddg=https%3A%2F%2Fnixos.org%2Fa&rut=1"), "[1]: https://nixos.org/a");
    }
}

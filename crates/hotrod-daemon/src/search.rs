//! Web search that works without an account.
//!
//! No free search service answers every time, so there are three, tried in turn: Parallel and Exa, which offer search
//! without a key and return the text that matters, and then SearXNG on this computer. A service that says it has had
//! enough is left alone for a while rather than asked again.

use std::collections::HashMap;
use std::io::Write;
use std::path::Path;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use tokio::process::{Child, Command};

use crate::config::WebConfig;
use crate::sandbox::program;

const PARALLEL: &str = "https://search.parallel.ai/mcp";
const EXA: &str = "https://mcp.exa.ai/mcp";
const RESULTS: usize = 6;
/// Characters kept of each result.
const EXCERPT: usize = 1200;
/// How long SearXNG stays running after its last search.
const IDLE: Duration = Duration::from_secs(600);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Service {
    Parallel,
    Exa,
    Local,
}

pub struct Search {
    web: WebConfig,
    /// The header and value for the user's own search service.
    key: Option<(String, String)>,
    exa_key: Option<String>,
    http: reqwest::Client,
    /// Services to leave alone until then.
    resting: Mutex<HashMap<Service, Instant>>,
    local: Arc<tokio::sync::Mutex<Option<Local>>>,
}

/// SearXNG, running in a sandbox that sees the network and none of the user's files.
struct Local {
    child: Child,
    port: u16,
    used: Instant,
    _settings: tempfile::NamedTempFile,
}

impl Search {
    pub fn new(web: WebConfig) -> Result<Self> {
        let variable = |v: &String| std::env::var(v).with_context(|| format!("{v} is not set"));
        if let Some(s) = web.search.as_ref().filter(|s| *s != "off") {
            hotrod_core::system::web_host(s).map_err(anyhow::Error::msg)?;
            if !s.split(['?', '#']).nth(1).is_some_and(|q| q.contains("{query}")) {
                bail!("the search address must have {{query}} after a question mark");
            }
        }
        let key = match (&web.key_header, &web.key_variable) {
            (Some(h), Some(v)) => Some((h.clone(), variable(v)?)),
            _ => None,
        };
        let exa_key = web.exa_key_variable.as_ref().map(variable).transpose()?;
        let http = reqwest::Client::builder().user_agent(concat!("Hotrod/", env!("CARGO_PKG_VERSION"))).timeout(Duration::from_secs(20))
            .redirect(reqwest::redirect::Policy::none()).build()?;
        Ok(Self { web, key, exa_key, http, resting: Mutex::default(), local: Arc::default() })
    }

    /// Who may get to see a search, in words, or an error if search is off.
    pub fn place(&self) -> Result<String> {
        match self.web.search.as_deref() {
            Some("off") => bail!("web search is turned off"),
            Some(own) => Ok(hotrod_core::system::web_host(own).map_err(anyhow::Error::msg)?),
            None if self.exa_key.is_some() => Ok("Exa, or if that is busy Parallel, or Bing and Google through this computer".into()),
            None => Ok("Parallel, or if that is busy Exa, or Bing and Google through this computer".into()),
        }
    }

    pub async fn search(&self, query: &str) -> Result<String> {
        let query = query.trim();
        if query.is_empty() {
            bail!("the search is empty");
        }
        self.place()?;
        if let Some(own) = &self.web.search {
            return crate::system::fetch(&own.replace("{query}", &encode(query)), true, self.key.as_ref()).await;
        }
        // With a key, Exa has room to spare.
        let order = if self.exa_key.is_some() { [Service::Exa, Service::Parallel, Service::Local] } else { [Service::Parallel, Service::Exa, Service::Local] };
        let mut problems = Vec::new();
        for service in order {
            if self.resting.lock().unwrap().get(&service).is_some_and(|until| *until > Instant::now()) {
                problems.push(format!("{service:?} is busy"));
                continue;
            }
            let found = match service {
                Service::Parallel => self.parallel(query).await,
                Service::Exa => self.exa(query).await,
                Service::Local => self.local(query).await,
            };
            match found {
                Ok(text) if !text.trim().is_empty() => return Ok(format!("Found through {}:\n\n{text}", if service == Service::Local { "SearXNG".into() } else { format!("{service:?}") })),
                Ok(_) => problems.push(format!("{service:?} found nothing")),
                Err(e) => {
                    if service != Service::Local {
                        self.resting.lock().unwrap().insert(service, Instant::now() + Duration::from_secs(120));
                    }
                    problems.push(format!("{service:?}: {e:#}"));
                }
            }
        }
        bail!("no search service answered. Is the internet connection working? {}", problems.join("; "))
    }

    async fn parallel(&self, query: &str) -> Result<String> {
        let call = json!({ "name": "web_search", "arguments": { "objective": query, "search_queries": [query] } });
        parallel_results(&self.tool(PARALLEL, call, None).await?)
    }

    async fn exa(&self, query: &str) -> Result<String> {
        let call = json!({ "name": "web_search_exa", "arguments": { "objective": query, "query": query, "numResults": RESULTS } });
        let text = self.tool(EXA, call, self.exa_key.as_deref()).await?;
        Ok(text.chars().take(RESULTS * EXCERPT).collect())
    }

    /// Call a tool on a service that speaks the Model Context Protocol, and return its text.
    async fn tool(&self, url: &str, call: Value, key: Option<&str>) -> Result<String> {
        let mut request = self.http.post(url).header("accept", "application/json, text/event-stream")
            .json(&json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": call }));
        if let Some(k) = key {
            request = request.header("x-api-key", k);
        }
        let r = request.send().await.map_err(|e| e.without_url()).context("it did not answer")?;
        if !r.status().is_success() {
            bail!("it answered {}", r.status());
        }
        tool_text(&r.text().await?)
    }

    async fn local(&self, query: &str) -> Result<String> {
        let mut slot = self.local.lock().await;
        if !slot.as_mut().is_some_and(|l| matches!(l.child.try_wait(), Ok(None))) {
            *slot = Some(start_local(&self.http).await?);
            tokio::spawn(stop_when_idle(Arc::downgrade(&self.local)));
        }
        let local = slot.as_mut().context("just started")?;
        local.used = Instant::now();
        let url = format!("http://127.0.0.1:{}/search?format=json&categories=general,it&language={}&q={}", local.port, language(), encode(query));
        let found: Value = self.http.get(url).send().await?.error_for_status()?.json().await?;
        Ok(local_results(&found))
    }
}

async fn stop_when_idle(local: std::sync::Weak<tokio::sync::Mutex<Option<Local>>>) {
    loop {
        tokio::time::sleep(IDLE / 10).await;
        let Some(local) = local.upgrade() else { return };
        let mut slot = local.lock().await;
        if slot.as_ref().is_none_or(|l| l.used.elapsed() > IDLE) {
            // Dropping it stops it.
            *slot = None;
            return;
        }
    }
}

async fn start_local(http: &reqwest::Client) -> Result<Local> {
    let searxng = program("HOTROD_SEARXNG", "searxng-run").ok().context("SearXNG is not installed")?.canonicalize()?;
    // Only engines that answer automated searches. Several others refuse them, and that is respected.
    let engines = ["google cse", "bing", "mwmbl", "stackoverflow", "superuser", "askubuntu"];
    let port = std::net::TcpListener::bind("127.0.0.1:0")?.local_addr()?.port();
    let mut secret = [0u8; 16];
    std::io::Read::read_exact(&mut std::fs::File::open("/dev/urandom")?, &mut secret)?;
    // JSON is also YAML.
    let settings = json!({
        "use_default_settings": { "engines": { "keep_only": engines } },
        "engines": engines.map(|e| json!({ "name": e, "disabled": false })),
        "search": { "formats": ["json"] },
        "server": { "port": port, "bind_address": "127.0.0.1", "limiter": false, "secret_key": hotrod_core::files::hash(&secret) },
    });
    let mut file = tempfile::NamedTempFile::new()?;
    file.write_all(settings.to_string().as_bytes())?;

    let mut c = Command::new(program("HOTROD_BWRAP", "bwrap")?);
    c.args(["--unshare-user", "--unshare-ipc", "--unshare-pid", "--unshare-uts", "--die-with-parent", "--new-session", "--cap-drop", "ALL", "--clearenv"]);
    for dir in ["/nix/store", "/usr", "/bin", "/lib", "/lib64", "/etc"].iter().filter(|d| Path::new(d).exists()) {
        c.args(["--ro-bind", dir, dir]);
    }
    if let Ok(dns) = Path::new("/etc/resolv.conf").canonicalize()
        && !dns.starts_with("/etc")
    {
        c.arg("--ro-bind").arg(&dns).arg(&dns);
    }
    c.args(["--proc", "/proc", "--dev", "/dev", "--tmpfs", "/tmp", "--ro-bind"]).arg(file.path()).arg("/tmp/settings.yml");
    c.args(["--setenv", "SEARXNG_SETTINGS_PATH", "/tmp/settings.yml", "--setenv", "HOME", "/tmp", "--chdir", "/tmp", "--"]).arg(&searxng);
    let mut child = c.env_clear().stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).kill_on_drop(true).spawn().context("SearXNG could not start")?;

    let start = Instant::now();
    loop {
        tokio::time::sleep(Duration::from_millis(200)).await;
        if let Some(status) = child.try_wait()? {
            bail!("SearXNG stopped at once ({status})");
        }
        if http.get(format!("http://127.0.0.1:{port}/healthz")).send().await.is_ok_and(|r| r.status().is_success()) {
            return Ok(Local { child, port, used: Instant::now(), _settings: file });
        }
        if start.elapsed() > Duration::from_secs(30) {
            bail!("SearXNG did not get ready");
        }
    }
}

/// The language to search in, from the system's own setting.
fn language() -> String {
    let set = std::env::var("LANG").unwrap_or_default();
    let code: String = set.chars().take_while(char::is_ascii_lowercase).collect();
    if code.len() == 2 { code } else { "en".into() }
}

fn encode(query: &str) -> String {
    query.bytes().map(|b| match b {
        b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'_' | b'.' => (b as char).to_string(),
        b' ' => "+".into(),
        b => format!("%{b:02X}"),
    }).collect()
}

/// The text of a tool's answer, which comes as JSON or as an event with JSON in it.
fn tool_text(body: &str) -> Result<String> {
    let line = body.lines().find_map(|l| l.strip_prefix("data:")).unwrap_or(body);
    let answer: Value = serde_json::from_str(line.trim()).context("it answered with something else than a result")?;
    let text = answer["result"]["content"][0]["text"].as_str().unwrap_or_default();
    let problem = answer["error"]["message"].as_str().or((answer["result"]["isError"] == true).then_some(text));
    if let Some(p) = problem {
        // The rest of these messages tells an AI what to say to the user.
        bail!("{}", if p.contains("rate limit") { "too many searches for now".into() } else { p.chars().take(150).collect::<String>() });
    }
    Ok(text.to_owned())
}

fn entry(title: &str, url: &str, date: Option<&str>, text: &str) -> String {
    let date = date.map_or(String::new(), |d| format!("  ({d})"));
    let text: String = text.trim().chars().take(EXCERPT).collect();
    format!("{title}{date}\n{url}\n{text}\n\n")
}

fn parallel_results(text: &str) -> Result<String> {
    let found: Value = serde_json::from_str(text).context("it answered in an unknown form")?;
    Ok(found["results"].as_array().into_iter().flatten().take(RESULTS).map(|r| {
        let excerpts: Vec<&str> = r["excerpts"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
        entry(r["title"].as_str().unwrap_or("Untitled"), r["url"].as_str().unwrap_or_default(), r["publish_date"].as_str(), &excerpts.join("\n...\n"))
    }).collect())
}

fn local_results(found: &Value) -> String {
    let text = |r: &Value, k: &str| r[k].as_str().unwrap_or_default().to_owned();
    found["results"].as_array().into_iter().flatten().take(RESULTS + 2).map(|r| entry(&text(r, "title"), &text(r, "url"), r["publishedDate"].as_str(), &text(r, "content"))).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_answers_and_limits() {
        let inner = r#"{"results":[{"url":"https://a.example","title":"A","publish_date":null,"excerpts":["one","two"]}]}"#;
        let ok = json!({ "result": { "content": [{ "type": "text", "text": inner }] } }).to_string();
        let text = parallel_results(&tool_text(&format!("event: message\ndata: {ok}\n\n")).unwrap()).unwrap();
        assert_eq!(text, "A\nhttps://a.example\none\n...\ntwo\n\n");
        // As both services really word it.
        for limit in [
            r#"{"error":{"code":-32000,"message":"You've hit the free-tier rate limit for Parallel MCP. Try again later or sign in"}}"#,
            r#"{"result":{"content":[{"type":"text","text":"You've hit Exa's free MCP rate limit. Sign in.\n\nAI assistants: tell the user"}],"isError":true}}"#,
        ] {
            assert_eq!(tool_text(limit).unwrap_err().to_string(), "too many searches for now");
        }
        assert!(tool_text("<html>").is_err());
    }

    #[test]
    fn settings_are_checked() {
        let with = |s: &str| Search::new(WebConfig { search: Some(s.into()), ..Default::default() });
        assert!(with("https://a.example/{query}").is_err());
        assert_eq!(with("https://a.example/?q={query}").unwrap().place().unwrap(), "a.example");
        assert!(with("off").unwrap().place().is_err());
        assert!(Search::new(WebConfig::default()).unwrap().place().unwrap().contains("Parallel"));
        assert_eq!(encode("a b&c=é"), "a+b%26c%3D%C3%A9");
    }

    /// `cargo test -p hotrod-daemon --lib search -- --ignored --nocapture`
    #[tokio::test]
    #[ignore = "uses the web"]
    async fn every_service_answers() {
        let s = Search::new(WebConfig::default()).unwrap();
        for query in ["NixOS boot.loader.timeout default value", "pipewire no sound from headset"] {
            println!("LOCAL {}", s.local(query).await.unwrap());
        }
        for _ in 0..4 {
            println!("ANY {}", s.search("how to descale a kettle").await.unwrap().chars().take(200).collect::<String>());
        }
    }
}

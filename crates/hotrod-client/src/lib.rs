//! What every client of the Hotrod service needs: the connection, and reading what it sends.

pub mod diff;

use anyhow::{Context, Result, bail};
use futures_util::{Stream, StreamExt};
use hotrod_core::api::{Problem, socket_path};
use hotrod_core::task::Event;
pub use reqwest::Method;
use serde::Serialize;
use serde::de::DeserializeOwned;

#[derive(Clone)]
pub struct Client {
    http: reqwest::Client,
}

impl Client {
    pub fn new() -> Result<Self> {
        Ok(Self { http: reqwest::Client::builder().unix_socket(socket_path()?).build()? })
    }

    pub async fn send(&self, method: Method, path: &str, body: Option<&impl Serialize>) -> Result<reqwest::Response> {
        let mut r = self.http.request(method, format!("http://hotrod/v1/{path}"));
        if let Some(b) = body {
            r = r.json(b);
        }
        let r = r.send().await.context("Hotrod is not running. Start it with `systemctl --user start hotrod`, or run `hotrod-daemon`. If it keeps stopping, `journalctl --user -u hotrod` says why")?;
        if r.status().is_success() {
            return Ok(r);
        }
        let status = r.status();
        let text = r.text().await.unwrap_or_default();
        bail!("{}", serde_json::from_str::<Problem>(&text).map_or(format!("{status} {text}"), |p| p.error))
    }

    pub async fn get<T: DeserializeOwned>(&self, path: &str) -> Result<T> {
        Ok(self.send(Method::GET, path, None::<&()>).await?.json().await?)
    }

    /// Send something whose answer does not matter.
    pub async fn tell(&self, method: Method, path: &str, body: Option<&impl Serialize>) -> Result<()> {
        self.send(method, path, body).await.map(drop)
    }

    /// Everything that happens in a task, from its beginning to its end.
    pub async fn events(&self, task: i64) -> Result<impl Stream<Item = Result<Event>> + Send + Unpin + use<>> {
        let bytes = self.send(Method::GET, &format!("tasks/{task}/events"), None::<&()>).await?.bytes_stream();
        Ok(Box::pin(futures_util::stream::try_unfold((bytes, Vec::<u8>::new(), false), |(mut bytes, mut buffer, ended)| async move {
            if ended {
                return Ok(None);
            }
            loop {
                while let Some(end) = buffer.iter().position(|b| *b == b'\n') {
                    let line: Vec<u8> = buffer.drain(..=end).collect();
                    let line = String::from_utf8_lossy(&line);
                    let Some(data) = line.trim().strip_prefix("data:") else { continue };
                    let event: Event = serde_json::from_str(data.trim())?;
                    let ended = matches!(event, Event::Finished { .. });
                    return Ok(Some((event, (bytes, buffer, ended))));
                }
                buffer.extend_from_slice(&bytes.next().await.context("Hotrod stopped in the middle of the task")??);
            }
        })))
    }
}

/// Make a value safe to put into an address.
pub fn encoded(text: &str) -> String {
    text.bytes().map(|b| if b.is_ascii_alphanumeric() { char::from(b).to_string() } else { format!("%{b:02X}") }).collect()
}

/// How long ago something was.
pub fn when(created: i64) -> String {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64);
    let some = |n: i64, what: &str| format!("{n} {what}{} ago", if n == 1 { "" } else { "s" });
    match (now - created).max(0) / 60 {
        0 => "just now".into(),
        m @ 1..60 => some(m, "minute"),
        m @ 60..1440 => some(m / 60, "hour"),
        m => some(m / 1440, "day"),
    }
}

/// How a reply was read, for the user.
pub fn understood(verdict: &str) -> Option<&'static str> {
    Some(match verdict {
        "once" => "yes, this once",
        "task" => "yes, for this subject",
        "always" => "yes, always",
        "no" => "no",
        "revise" => "do it differently",
        _ => return None,
    })
}

/// Shorten a command inside a summary, keeping what follows it, such as what it may change.
pub fn short(summary: &str) -> String {
    const MOST: usize = 70;
    let flat = summary.split_whitespace().collect::<Vec<_>>().join(" ");
    let (Some(start), Some(end)) = (flat.find('`'), flat.rfind('`')) else { return flat };
    if start == end || flat[start + 1..end].chars().count() <= MOST {
        return flat;
    }
    let command: String = flat[start + 1..end].chars().take(MOST - 3).collect();
    format!("{}`{}...{}", &flat[..start], command.trim_end(), &flat[end..])
}

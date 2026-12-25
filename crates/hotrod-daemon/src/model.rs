//! Talks to a model server: Ollama's own API, or any OpenAI-style one.

use std::time::Duration;

use anyhow::{Context, Result, bail};
use async_trait::async_trait;
use futures_util::StreamExt;
use hotrod_core::model::{Message, Model, Reply, Request, Role, Sink, ToolCall};
use serde_json::{Value, json};

use crate::config::{ApiKind, ModelConfig};
use crate::meaning::Meaning;

pub struct Server {
    http: reqwest::Client,
    config: ModelConfig,
    key: Option<String>,
}

impl Server {
    pub fn new(config: ModelConfig) -> Result<Self> {
        let key = config.key_variable.as_ref().map(|v| std::env::var(v).with_context(|| format!("{v} is not set"))).transpose()?;
        // The first reply can take a while when the model has to be loaded.
        let http = reqwest::Client::builder().no_proxy().connect_timeout(Duration::from_secs(5)).read_timeout(Duration::from_secs(180)).build()?;
        Ok(Self { http, config, key })
    }

    pub fn is_local(&self) -> bool {
        reqwest::Url::parse(&self.config.url).ok().and_then(|u| u.host_str().map(|h| ["127.0.0.1", "localhost", "[::1]"].contains(&h))).unwrap_or(false)
    }

    fn url(&self, path: &str) -> String {
        format!("{}{path}", self.config.url.trim_end_matches('/'))
    }

    async fn send(&self, request: reqwest::RequestBuilder) -> Result<reqwest::Response> {
        let request = match &self.key {
            Some(k) => request.bearer_auth(k),
            None => request,
        };
        let r = request.send().await.with_context(|| format!("cannot reach the model server at {}", self.config.url))?;
        if !r.status().is_success() {
            let status = r.status();
            bail!("the model server answered {status}: {}", r.text().await.unwrap_or_default().chars().take(300).collect::<String>());
        }
        Ok(r)
    }

    /// The names of the models the server has.
    pub async fn models(&self) -> Result<Vec<String>> {
        let (path, list, key) = match self.config.api {
            ApiKind::Ollama => ("/api/tags", "models", "name"),
            ApiKind::OpenAi => ("/v1/models", "data", "id"),
        };
        let models: Value = self.send(self.http.get(self.url(path)).timeout(Duration::from_secs(5))).await?.json().await?;
        Ok(models[list].as_array().into_iter().flatten().filter_map(|m| m[key].as_str()).map(str::to_owned).collect())
    }

    /// Whether the server is up and has the model.
    pub async fn check(&self) -> Result<()> {
        if !self.models().await?.contains(&self.config.name) {
            bail!("the model server does not have {}", self.config.name);
        }
        Ok(())
    }

    fn body(&self, r: &Request) -> Value {
        let ollama = self.config.api == ApiKind::Ollama;
        let messages: Vec<Value> = r.messages.iter().map(|m| message(m, ollama)).collect();
        let tools: Vec<Value> = r.tools.iter().map(|t| json!({ "type": "function", "function": t })).collect();
        let mut body = json!({ "model": self.config.name, "messages": messages, "stream": true });
        if !tools.is_empty() {
            body["tools"] = tools.into();
        }
        if ollama {
            body["think"] = r.think.into();
            body["keep_alive"] = self.config.keep_loaded.clone().into();
            body["options"] = json!({ "num_ctx": self.config.context, "num_predict": r.max_tokens, "temperature": r.temperature });
            if let Some(s) = &r.schema {
                body["format"] = s.clone();
            }
        } else {
            body["max_tokens"] = r.max_tokens.into();
            body["temperature"] = r.temperature.into();
            body["reasoning_effort"] = if r.think { "medium" } else { "none" }.into();
            if let Some(s) = &r.schema {
                body["response_format"] = json!({ "type": "json_schema", "json_schema": { "name": "reply", "strict": true, "schema": s } });
            }
        }
        body
    }
}

fn message(m: &Message, ollama: bool) -> Value {
    let mut out = json!({ "role": m.role, "content": m.content });
    if !m.calls.is_empty() {
        out["tool_calls"] = m.calls.iter().map(|c| {
            let arguments = if ollama { c.arguments.clone() } else { c.arguments.to_string().into() };
            json!({ "id": c.id, "type": "function", "function": { "name": c.name, "arguments": arguments } })
        }).collect();
    }
    if ollama && !m.thinking.is_empty() {
        out["thinking"] = m.thinking.clone().into();
    }
    if let (Role::Tool, Some((id, name))) = (m.role, &m.answers) {
        out["tool_call_id"] = id.clone().into();
        if ollama {
            out["tool_name"] = name.clone().into();
        }
    }
    out
}

/// Collects a streamed reply.
#[derive(Default)]
struct Collector {
    reply: Reply,
    /// OpenAI-style arguments arrive in pieces.
    parts: Vec<(String, String, String)>,
    done: bool,
}

impl Collector {
    fn line(&mut self, line: &str, ollama: bool, on_text: &mut Sink<'_>) -> Result<()> {
        let line = if ollama { line.trim() } else { line.trim().strip_prefix("data:").unwrap_or_default().trim() };
        if line.is_empty() {
            return Ok(());
        }
        if line == "[DONE]" {
            self.done = true;
            return Ok(());
        }
        let v: Value = serde_json::from_str(line).context("the model server sent something unexpected")?;
        if let Some(e) = v.get("error") {
            bail!("the model server reported: {}", e["message"].as_str().or(e.as_str()).unwrap_or("an error"));
        }
        let m = if ollama { &v["message"] } else { &v["choices"][0]["delta"] };
        if let Some(t) = m["content"].as_str().filter(|t| !t.is_empty()) {
            self.reply.content.push_str(t);
            on_text(t);
        }
        for k in ["thinking", "reasoning", "reasoning_content"] {
            self.reply.thinking.push_str(m[k].as_str().unwrap_or_default());
        }
        for c in m["tool_calls"].as_array().into_iter().flatten() {
            let f = &c["function"];
            if ollama {
                let id = c["id"].as_str().map_or_else(|| format!("call_{}", self.reply.calls.len()), str::to_owned);
                self.reply.calls.push(ToolCall { id, name: f["name"].as_str().unwrap_or_default().into(), arguments: f["arguments"].clone() });
            } else {
                let i = c["index"].as_u64().unwrap_or(0) as usize;
                if i > 64 {
                    bail!("the model server sent too many tool calls");
                }
                self.parts.resize_with(self.parts.len().max(i + 1), Default::default);
                let part = &mut self.parts[i];
                for (to, from) in [(&mut part.0, &c["id"]), (&mut part.1, &f["name"]), (&mut part.2, &f["arguments"])] {
                    to.push_str(from.as_str().unwrap_or_default());
                }
            }
        }
        self.done |= v["done"] == true;
        Ok(())
    }

    fn finish(mut self) -> Result<Reply> {
        if !self.done {
            bail!("the model server stopped in the middle of a reply");
        }
        for (id, name, arguments) in self.parts {
            // Broken arguments come back to the model as a missing parameter.
            self.reply.calls.push(ToolCall { id, name, arguments: serde_json::from_str(&arguments).unwrap_or(Value::Null) });
        }
        Ok(self.reply)
    }
}

/// The small model for comparing texts, on the same server.
pub struct Embedder {
    pub server: std::sync::Arc<Server>,
    pub model: String,
}

#[async_trait]
impl Meaning for Embedder {
    fn name(&self) -> &str {
        &self.model
    }

    async fn numbers(&self, texts: &[String], question: bool) -> Result<Vec<Vec<f32>>> {
        // This model was trained with these words in front. Others would only be confused by them.
        let start = match (self.model.starts_with("nomic"), question) {
            (true, true) => "search_query: ",
            (true, false) => "search_document: ",
            _ => "",
        };
        let input: Vec<String> = texts.iter().map(|t| format!("{start}{t}")).collect();
        let s = &self.server;
        let ollama = s.config.api == ApiKind::Ollama;
        let mut body = json!({ "model": self.model, "input": input });
        if ollama {
            body["keep_alive"] = "2m".into();
        }
        let url = s.url(if ollama { "/api/embed" } else { "/v1/embeddings" });
        let answer: Value = s.send(s.http.post(url).json(&body)).await?.json().await?;
        let read = |v: &Value| v.as_array().into_iter().flatten().filter_map(Value::as_f64).map(|n| n as f32).collect::<Vec<f32>>();
        let out: Vec<Vec<f32>> = if ollama {
            answer["embeddings"].as_array().into_iter().flatten().map(read).collect()
        } else {
            answer["data"].as_array().into_iter().flatten().map(|d| read(&d["embedding"])).collect()
        };
        if out.len() != texts.len() || out.iter().any(Vec::is_empty) {
            bail!("the model server gave no usable answer for {}", self.model);
        }
        Ok(out)
    }
}

#[async_trait]
impl Model for Server {
    async fn chat(&self, request: &Request, on_text: &mut Sink<'_>) -> Result<Reply> {
        let ollama = self.config.api == ApiKind::Ollama;
        let url = self.url(if ollama { "/api/chat" } else { "/v1/chat/completions" });
        let mut stream = self.send(self.http.post(url).json(&self.body(request))).await?.bytes_stream();
        let (mut buffer, mut collected) = (Vec::new(), Collector::default());
        while let Some(chunk) = stream.next().await {
            buffer.extend_from_slice(&chunk.context("lost the model server")?);
            while let Some(end) = buffer.iter().position(|b| *b == b'\n') {
                let line: Vec<u8> = buffer.drain(..=end).collect();
                collected.line(&String::from_utf8_lossy(&line), ollama, on_text)?;
            }
        }
        collected.line(&String::from_utf8_lossy(&buffer), ollama, on_text)?;
        collected.finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn joins_tool_calls_that_arrive_in_pieces() {
        let mut c = Collector::default();
        for l in [
            r#"data: {"choices":[{"delta":{"content":"Let me look."}}]}"#,
            r#"data: {"choices":[{"delta":{"tool_calls":[{"index":0,"id":"a","function":{"name":"shell","arguments":"{\"comm"}}]}}]}"#,
            r#"data: {"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"and\":\"ls\"}"}}]}}]}"#,
            "data: [DONE]",
        ] {
            c.line(l, false, &mut |_| {}).unwrap();
        }
        let r = c.finish().unwrap();
        assert_eq!((r.content.as_str(), r.calls[0].name.as_str(), &r.calls[0].arguments), ("Let me look.", "shell", &json!({ "command": "ls" })));
        assert!(Collector::default().finish().is_err(), "a cut-off reply is an error");
    }
}

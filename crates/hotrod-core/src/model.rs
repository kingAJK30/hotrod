//! What Hotrod needs from a language model.

use anyhow::Result;
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    System,
    User,
    Assistant,
    Tool,
}

#[derive(Debug, Clone)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    pub arguments: Value,
}

#[derive(Debug, Clone)]
pub struct Message {
    pub role: Role,
    pub content: String,
    pub thinking: String,
    pub calls: Vec<ToolCall>,
    /// For tool results: which call this answers.
    pub answers: Option<(String, String)>,
}

impl Message {
    pub fn new(role: Role, content: impl Into<String>) -> Self {
        Self { role, content: content.into(), thinking: String::new(), calls: Vec::new(), answers: None }
    }
}

#[derive(Debug, Clone, Default)]
pub struct Request {
    pub messages: Vec<Message>,
    /// Tools as `{name, description, parameters}`.
    pub tools: Vec<Value>,
    pub think: bool,
    /// A JSON schema the reply must follow.
    pub schema: Option<Value>,
    pub max_tokens: u32,
    pub temperature: f32,
}

#[derive(Debug, Clone, Default)]
pub struct Reply {
    pub content: String,
    pub thinking: String,
    pub calls: Vec<ToolCall>,
}

/// Where visible text goes as it arrives.
pub type Sink<'a> = dyn for<'t> FnMut(&'t str) + Send + 'a;

#[async_trait]
pub trait Model: Send + Sync {
    /// Ask the model, passing on the visible text as it arrives.
    async fn chat(&self, request: &Request, on_text: &mut Sink<'_>) -> Result<Reply>;
}

/// Removes thinking that a model leaks into its visible text, while it streams.
#[derive(Default)]
pub struct Cleaner {
    held: String,
    open: bool,
}

const MARKERS: &[(&str, &str)] = &[("<think>", "</think>"), ("<|channel>", "<channel|>"), ("thought\n", "<channel|>")];

impl Cleaner {
    /// Returns the part of the text so far that is safe to show.
    pub fn push(&mut self, text: &str) -> String {
        if self.open {
            return text.replace("<channel|>", "");
        }
        self.held.push_str(text);
        let start = self.held.trim_start();
        for (from, to) in MARKERS {
            if start.starts_with(from) {
                let Some(end) = start.find(to) else { return String::new() };
                self.held = start[end + to.len()..].to_owned();
                return self.push(""); // another marker may follow
            }
            if from.starts_with(start) {
                return String::new();
            }
        }
        self.open = true;
        std::mem::take(&mut self.held).trim_start().to_owned()
    }

    /// Whatever was held back in case it was a marker, but was not.
    pub fn finish(&mut self) -> String {
        let held = std::mem::take(&mut self.held);
        if held.trim_start().starts_with('<') { String::new() } else { held }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clean(text: &str) -> String {
        let mut c = Cleaner::default();
        let mut out: String = text.chars().map(|ch| c.push(&ch.to_string())).collect();
        out.push_str(&c.finish());
        let mut whole = Cleaner::default();
        assert_eq!(whole.push(text) + &whole.finish(), out, "pieces and whole must agree");
        out
    }

    #[test]
    fn removes_leaked_thinking() {
        assert_eq!(clean("thought\n<channel|>I've found it."), "I've found it.");
        assert_eq!(clean("<|channel>thought\nhmm<channel|>Done"), "Done");
        assert_eq!(clean("<think>\n</think>\n\nHello"), "Hello");
        assert_eq!(clean("thoughtful answer"), "thoughtful answer");
        assert_eq!(clean("thought"), "thought");
        assert_eq!(clean("Use <b> tags"), "Use <b> tags");
    }
}

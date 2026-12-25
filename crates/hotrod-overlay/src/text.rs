//! Turns the Markdown of an answer into pieces that can be shown.

use hotrod_core::guard::printable;
use pulldown_cmark::{CodeBlockKind, Event, Options, Parser, Tag, TagEnd};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Block {
    /// Pango markup.
    Text(String),
    Code { text: String, diff: bool },
    /// Rows of cells, as markup. The first is the head.
    Table(Vec<Vec<String>>),
}

pub fn escaped(text: &str) -> String {
    text.chars().fold(String::with_capacity(text.len()), |mut out, c| {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
        out
    })
}

/// Only addresses of web pages become links. An answer must not be able to open files or programs.
fn is_web(url: &str) -> bool {
    url.starts_with("https://") || url.starts_with("http://")
}

pub fn blocks(markdown: &str) -> Vec<Block> {
    let markdown = printable(markdown);
    let (mut out, mut text) = (Vec::new(), String::new());
    let mut lists: Vec<Option<u64>> = Vec::new();
    let mut code: Option<(String, bool)> = None;
    let mut table: Option<Vec<Vec<String>>> = None;
    let mut links = Vec::new();

    fn gap(text: &mut String, lines: usize) {
        if !text.is_empty() {
            let have = text.len() - text.trim_end_matches('\n').len();
            text.extend(std::iter::repeat_n('\n', lines.saturating_sub(have)));
        }
    }
    fn flush(text: &mut String, out: &mut Vec<Block>) {
        let t = std::mem::take(text);
        if !t.trim().is_empty() {
            out.push(Block::Text(t.trim_end().to_owned()));
        }
    }
    let put = |s: &str, code: &mut Option<(String, bool)>, table: &mut Option<Vec<Vec<String>>>, text: &mut String| match (code, table.as_mut().and_then(|t| t.last_mut()?.last_mut())) {
        (Some((c, _)), _) => c.push_str(s),
        (_, Some(cell)) => cell.push_str(s),
        _ => text.push_str(s),
    };

    for event in Parser::new_ext(&markdown, Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH) {
        let mark = |s: &str, table: &mut Option<Vec<Vec<String>>>, text: &mut String| put(s, &mut None, table, text);
        match event {
            Event::Start(Tag::Paragraph) => gap(&mut text, if lists.is_empty() { 2 } else { 1 }),
            Event::Start(Tag::Heading { .. }) => {
                gap(&mut text, 2);
                text.push_str("<b>");
            }
            Event::End(TagEnd::Heading(_)) => text.push_str("</b>\n"),
            Event::Start(Tag::List(first)) => {
                gap(&mut text, if lists.is_empty() { 2 } else { 1 });
                lists.push(first);
            }
            Event::End(TagEnd::List(_)) => {
                lists.pop();
            }
            Event::Start(Tag::Item) => {
                gap(&mut text, 1);
                text.push_str(&"    ".repeat(lists.len().saturating_sub(1)));
                match lists.last_mut() {
                    Some(Some(n)) => {
                        text.push_str(&format!("{n}. "));
                        *n += 1;
                    }
                    _ => text.push_str("• "),
                }
            }
            Event::Start(Tag::Strong) => mark("<b>", &mut table, &mut text),
            Event::End(TagEnd::Strong) => mark("</b>", &mut table, &mut text),
            Event::Start(Tag::Emphasis) => mark("<i>", &mut table, &mut text),
            Event::End(TagEnd::Emphasis) => mark("</i>", &mut table, &mut text),
            Event::Start(Tag::Strikethrough) => mark("<s>", &mut table, &mut text),
            Event::End(TagEnd::Strikethrough) => mark("</s>", &mut table, &mut text),
            Event::Start(Tag::Link { dest_url, .. }) => {
                links.push(is_web(&dest_url));
                if is_web(&dest_url) {
                    mark(&format!("<a href=\"{}\">", escaped(&dest_url)), &mut table, &mut text);
                }
            }
            Event::End(TagEnd::Link) => {
                if links.pop() == Some(true) {
                    mark("</a>", &mut table, &mut text);
                }
            }
            Event::Start(Tag::CodeBlock(kind)) => {
                flush(&mut text, &mut out);
                code = Some((String::new(), matches!(kind, CodeBlockKind::Fenced(l) if &*l == "diff")));
            }
            Event::End(TagEnd::CodeBlock) => {
                if let Some((text, diff)) = code.take() {
                    out.push(Block::Code { text: text.trim_end_matches('\n').to_owned(), diff });
                }
            }
            Event::Start(Tag::Table(_)) => {
                flush(&mut text, &mut out);
                table = Some(Vec::new());
            }
            Event::End(TagEnd::Table) => out.extend(table.take().map(Block::Table)),
            Event::Start(Tag::TableHead | Tag::TableRow) => table.iter_mut().for_each(|t| t.push(Vec::new())),
            Event::Start(Tag::TableCell) => {
                if let Some(row) = table.as_mut().and_then(|t| t.last_mut()) {
                    row.push(String::new());
                }
            }
            Event::Text(t) if code.is_some() => put(&t, &mut code, &mut table, &mut text),
            Event::Text(t) | Event::Html(t) | Event::InlineHtml(t) => put(&escaped(&t), &mut code, &mut table, &mut text),
            Event::Code(t) => put(&format!("<tt>{}</tt>", escaped(&t)), &mut code, &mut table, &mut text),
            Event::SoftBreak | Event::HardBreak => put("\n", &mut code, &mut table, &mut text),
            Event::Rule => gap(&mut text, 2),
            _ => {}
        }
    }
    flush(&mut text, &mut out);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn makes_markup() {
        let b = blocks("# Head\nIt *is* **<big>** & `a<b`.\n\n- one\n- two\n  1. x\n\n```diff\n-a\n+b\n```\nend");
        assert_eq!(b, [
            Block::Text("<b>Head</b>\n\nIt <i>is</i> <b>&lt;big&gt;</b> &amp; <tt>a&lt;b</tt>.\n\n• one\n• two\n    1. x".into()),
            Block::Code { text: "-a\n+b".into(), diff: true },
            Block::Text("end".into()),
        ]);
        assert_eq!(blocks("| a | b |\n|---|---|\n| **1** | 2 |"), [Block::Table(vec![vec!["a".into(), "b".into()], vec!["<b>1</b>".into(), "2".into()]])]);
    }

    #[test]
    fn only_web_pages_are_links() {
        assert_eq!(blocks("[a](https://x.org/?a=1&b=\"2)"), [Block::Text("<a href=\"https://x.org/?a=1&amp;b=&quot;2\">a</a>".into())]);
        for bad in ["[a](file:///etc/passwd)", "[a](javascript:x)", "[a](steam://run/1)"] {
            assert_eq!(blocks(bad), [Block::Text("a".into())], "{bad}");
        }
        assert_eq!(blocks("a\u{202e}b"), [Block::Text("a&lt;U+202E&gt;b".into())]);
    }

    /// Answers are drawn while they are still being written.
    #[test]
    fn every_beginning_of_an_answer_is_valid_markup() {
        let text = "## T\n1. **b *i* `c`** [l](https://x.org) ~~s~~\n\n| a |\n|---|\n| **x** |\n\n> q <i>\n\n```rs\nfn\n```";
        for end in (0..text.len()).filter(|i| text.is_char_boundary(*i)) {
            for b in blocks(&text[..end]) {
                let all = match b {
                    Block::Text(t) => vec![t],
                    Block::Table(rows) => rows.concat(),
                    Block::Code { .. } => vec![],
                };
                for t in all {
                    assert!(gtk::pango::parse_markup(&t.replace("<a href=\"https://x.org\">", "<u>").replace("</a>", "</u>"), '\0').is_ok(), "{t}");
                }
            }
        }
    }
}

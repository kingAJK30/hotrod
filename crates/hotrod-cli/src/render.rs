//! Draws Markdown and diffs for a terminal. Every text must have been through `printable` first.

use std::io::IsTerminal;

use unicode_width::UnicodeWidthStr;

const RESET: &str = "\x1b[0m";
/// Background and text colours are set together, so that they fit light and dark terminals alike.
const REMOVED: (&str, &str) = ("48;5;52;38;5;224", "48;5;88;38;5;231");
const ADDED: (&str, &str) = ("48;5;22;38;5;194", "48;5;28;38;5;231");

#[derive(Debug, Clone, Copy)]
pub struct Look {
    pub color: bool,
    pub width: usize,
}

impl Look {
    pub fn now() -> Self {
        let out = std::io::stdout();
        let color = out.is_terminal() && std::env::var_os("NO_COLOR").is_none();
        let width = rustix::termios::tcgetwinsize(&out).map_or(0, |s| s.ws_col as usize);
        Self { color, width: if width == 0 { 100 } else { width } }
    }

    pub fn paint(&self, code: &str, text: &str) -> String {
        if self.color && !code.is_empty() && !text.is_empty() { format!("\x1b[{code}m{text}{RESET}") } else { text.into() }
    }
}

/// Markdown that arrives in pieces. Lines are drawn once they are complete.
#[derive(Default)]
pub struct Markdown {
    line: String,
    /// Inside a code block, and what kind of code it says it is.
    fence: Option<String>,
}

impl Markdown {
    /// Add text and return the lines that are now complete.
    pub fn push(&mut self, text: &str, look: Look) -> Vec<String> {
        self.line.push_str(text);
        let mut out = Vec::new();
        while let Some(end) = self.line.find('\n') {
            let line: String = self.line.drain(..=end).collect();
            self.draw(line.trim_end(), look, &mut out);
        }
        out
    }

    /// The last line, once no more text is coming.
    pub fn end(&mut self, look: Look) -> Vec<String> {
        let (line, mut out) = (std::mem::take(&mut self.line), Vec::new());
        if !line.trim().is_empty() {
            self.draw(line.trim_end(), look, &mut out);
        }
        self.fence = None;
        out
    }

    fn draw(&mut self, line: &str, look: Look, out: &mut Vec<String>) {
        if !look.color {
            return out.push(line.to_owned());
        }
        let body = line.trim_start();
        let indent = line.len() - body.len();
        if let Some(kind) = body.strip_prefix("```") {
            self.fence = if self.fence.is_some() { None } else { Some(kind.trim().to_lowercase()) };
            return;
        }
        if let Some(kind) = &self.fence {
            if ["diff", "patch"].contains(&kind.as_str()) {
                return written_diff(line, look, out);
            }
            return out.push(look.paint("36", &format!("  {line}")));
        }
        if body.len() >= 3 && ["-", "*", "_"].iter().any(|c| body.replace(' ', "").chars().all(|b| *c == b.to_string())) {
            return out.push(look.paint("2", &"─".repeat(look.width.min(60))));
        }
        let hashes = body.chars().take_while(|c| *c == '#').count();
        if (1..=6).contains(&hashes) && body[hashes..].starts_with(' ') {
            return wrap(&spans(body[hashes..].trim(), if hashes < 3 { "1;4" } else { "1" }), "", "", look, out);
        }
        if let Some(quote) = body.strip_prefix('>') {
            let bar = look.paint("2", "│ ");
            return wrap(&spans(quote.trim_start(), "3"), &bar, &bar, look, out);
        }
        // A table lines up only if it is left alone.
        if body.starts_with('|') {
            return out.push(line.to_owned());
        }
        let pad = " ".repeat(indent);
        if let Some(item) = ["- ", "* ", "+ "].iter().find_map(|b| body.strip_prefix(b)) {
            return wrap(&spans(item.trim_start(), ""), &format!("{pad}  • "), &format!("{pad}    "), look, out);
        }
        let digits = body.chars().take_while(char::is_ascii_digit).count();
        if (1..=3).contains(&digits)
            && let Some(item) = body[digits..].strip_prefix(". ")
        {
            let mark = format!("{pad}  {}. ", &body[..digits]);
            return wrap(&spans(item.trim_start(), ""), &mark, &" ".repeat(mark.len()), look, out);
        }
        wrap(&spans(body, ""), &pad, &pad, look, out)
    }
}

/// Split a line into pieces of text and their colour codes.
fn spans(text: &str, base: &str) -> Vec<(String, String)> {
    let join = |code: &str| if base.is_empty() { code.to_owned() } else { format!("{base};{code}") };
    let (mut out, mut plain, mut rest) = (Vec::new(), String::new(), text);
    let mut before = ' ';
    while let Some(c) = rest.chars().next() {
        if c == '\\' && rest[1..].starts_with(|n: char| n.is_ascii_punctuation()) {
            plain.push_str(&rest[1..2]);
            (before, rest) = ('\\', &rest[2..]);
            continue;
        }
        let marks = [("`", "36"), ("**", "1"), ("__", "1"), ("~~", "9"), ("*", "3"), ("_", "3")];
        let found = marks.iter().find_map(|(mark, code)| {
            let inner = rest.strip_prefix(mark)?;
            // Not in the middle of a word, as in snake_case, nor for sums such as 2 * 3.
            if *mark != "`" && (before.is_alphanumeric() || inner.starts_with(char::is_whitespace)) {
                return None;
            }
            let end = inner.match_indices(mark).map(|(i, _)| i).find(|i| {
                *i > 0 && (*mark == "`" || (!inner[..*i].ends_with(char::is_whitespace) && !inner[i + mark.len()..].starts_with(char::is_alphanumeric)))
            })?;
            Some((*mark, *code, &inner[..end], &inner[end + mark.len()..]))
        });
        if let Some((mark, code, inner, after)) = found {
            out.push((std::mem::take(&mut plain), base.to_owned()));
            if mark == "`" { out.push((inner.to_owned(), join(code))) } else { out.extend(spans(inner, &join(code))) }
            (before, rest) = (' ', after);
            continue;
        }
        // The address is always shown, so that a link cannot pretend to lead elsewhere.
        if c == '['
            && let Some((label, after)) = rest[1..].split_once("](")
            && let Some((url, after)) = after.split_once(')')
            && !label.contains('[') && !url.contains(' ')
        {
            out.push((std::mem::take(&mut plain), base.to_owned()));
            out.extend(spans(label, base));
            if label != url {
                out.push((format!(" ({url})"), join("2")));
            }
            (before, rest) = (' ', after);
            continue;
        }
        plain.push(c);
        (before, rest) = (c, &rest[c.len_utf8()..]);
    }
    out.push((plain, base.to_owned()));
    out.retain(|(t, _)| !t.is_empty());
    out
}

/// Break at spaces, so that words stay whole. `first` starts the first line and `next` the others.
fn wrap(spans: &[(String, String)], first: &str, next: &str, look: Look, out: &mut Vec<String>) {
    let start = visible(first);
    let (mut line, mut used) = (first.to_owned(), start);
    // Pieces up to the next space, which must stay together even when their colours differ.
    let (mut word, mut size) = (Vec::<(String, &str)>::new(), 0);
    let mut flush = |word: &mut Vec<(String, &str)>, size: &mut usize| {
        if used + *size > look.width && used > start {
            out.push(line.trim_end().to_owned());
            (line, used) = (next.to_owned(), start);
        }
        for (text, code) in word.drain(..) {
            line.push_str(&look.paint(code, &text));
        }
        used += std::mem::take(size);
    };
    for (text, code) in spans {
        for piece in text.split_inclusive(' ') {
            word.push((piece.to_owned(), code));
            size += piece.width();
            if piece.ends_with(' ') {
                flush(&mut word, &mut size);
            }
        }
    }
    flush(&mut word, &mut size);
    out.push(line.trim_end().to_owned());
}

fn visible(text: &str) -> usize {
    let mut width = 0;
    let mut rest = text;
    while let Some((before, after)) = rest.split_once("\x1b[") {
        width += before.width();
        rest = after.split_once('m').map_or("", |(_, r)| r);
    }
    width + rest.width()
}

/// Whether a preview is a diff rather than a command or a sentence.
pub fn is_diff(text: &str) -> bool {
    (text.starts_with("--- ") && text.contains("\n+++ ")) || text.starts_with("diff ")
}

/// Draw one diff, or several that each start with a line of "diff" and the name. No line inside a diff starts that way.
pub fn diff(text: &str, look: Look, most: Option<usize>) -> Vec<String> {
    if !text.starts_with("diff ") {
        return one_diff(text, look, most);
    }
    let mut parts: Vec<(&str, Vec<&str>)> = Vec::new();
    for l in text.lines() {
        match (l.strip_prefix("diff "), parts.last_mut()) {
            (Some(name), _) => parts.push((name, vec![])),
            (None, Some((_, lines))) => lines.push(l),
            _ => {}
        }
    }
    let mut out = Vec::new();
    for (name, lines) in parts {
        let start = lines.iter().position(|l| l.starts_with("--- ")).unwrap_or(lines.len());
        // What cannot be shown as a diff is said in words above it.
        if start == lines.len() {
            out.push(format!("  {}", look.paint("1", name)));
        }
        out.extend(lines[..start].iter().map(|l| format!("  {}", look.paint("33", l))));
        if start < lines.len() {
            out.extend(one_diff(&lines[start..].join("\n"), look, None));
        }
    }
    cut(out, look, most)
}

/// Draw a unified diff with line numbers. `most` limits the lines, for changes that need no decision.
fn one_diff(text: &str, look: Look, most: Option<usize>) -> Vec<String> {
    let lines: Vec<&str> = text.lines().collect();
    let name = |l: &str| l[4..].split('\t').next().unwrap_or_default().to_owned();
    let (from, to) = (name(lines[0]), name(lines[1]));
    let body = &lines[2..];
    let (added, removed) = (body.iter().filter(|l| l.starts_with('+')).count(), body.iter().filter(|l| l.starts_with('-')).count());
    let title = match (from.as_str(), to.as_str()) {
        ("/dev/null", _) => format!("{to}  new file"),
        (_, "/dev/null") => format!("{from}  deleted"),
        _ => to,
    };
    let mut out = vec![format!("  {}  {} {}", look.paint("1", &title), look.paint("32", &format!("+{added}")), look.paint("31", &format!("-{removed}")))];

    let (mut old, mut new, mut i) = (0usize, 0usize, 0);
    while i < body.len() {
        let l = body[i];
        if let Some(numbers) = l.strip_prefix("@@ -") {
            let start = |t: Option<&str>| t.and_then(|t| t.split([',', ' ']).next()?.parse::<usize>().ok()).unwrap_or(1);
            if i > 0 {
                out.push(look.paint("2", "     ⋯"));
            }
            (old, new) = (start(Some(numbers)), start(numbers.split('+').nth(1)));
            i += 1;
        } else if l.starts_with(['-', '+']) {
            let run = |at: usize, mark: char| body[at..].iter().take_while(|l| l.starts_with(mark)).count();
            let minus = run(i, '-');
            let plus = run(i + minus, '+');
            let (gone, come) = (&body[i..i + minus], &body[i + minus..i + minus + plus]);
            // Lines that pair up show which part of them changed.
            let same = |n: usize| if minus == plus { changed(&gone[n][1..], &come[n][1..]) } else { None };
            for (n, l) in gone.iter().enumerate() {
                row(old + n, '-', &l[1..], same(n).map(|(a, b, _)| (a, b)), look, &mut out);
            }
            for (n, l) in come.iter().enumerate() {
                row(new + n, '+', &l[1..], same(n).map(|(a, _, b)| (a, b)), look, &mut out);
            }
            (old, new, i) = (old + minus, new + plus, i + minus + plus);
        } else if l.starts_with('\\') {
            out.push(look.paint("2", "       (no line break at the end of the file)"));
            i += 1;
        } else {
            row(new, ' ', l.get(1..).unwrap_or_default(), None, look, &mut out);
            (old, new, i) = (old + 1, new + 1, i + 1);
        }
    }
    cut(out, look, most)
}

fn cut(mut out: Vec<String>, look: Look, most: Option<usize>) -> Vec<String> {
    if let Some(most) = most.filter(|m| out.len() > m + 3) {
        let more = out.len() - most;
        out.truncate(most);
        out.push(look.paint("2", &format!("     ... {more} more lines")));
    }
    out
}

/// One line of a diff the model wrote in its answer. It has no line numbers, because the model may have them wrong.
fn written_diff(line: &str, look: Look, out: &mut Vec<String>) {
    let code = match line.as_bytes().first() {
        _ if line.starts_with("+++ ") || line.starts_with("--- ") => "1",
        Some(b'+') => ADDED.0,
        Some(b'-') => REMOVED.0,
        Some(b'@') => "2",
        _ => "",
    };
    let text = line.replace('\t', "→   ");
    let fill = if [ADDED.0, REMOVED.0].contains(&code) { look.width.saturating_sub(3 + text.width()) } else { 0 };
    out.push(format!("  {}", look.paint(code, &format!("{text}{}", " ".repeat(fill)))));
}

/// The characters that differ between two lines: where they start, and where they end in each. `None` if most of it does.
fn changed(a: &str, b: &str) -> Option<(usize, usize, usize)> {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    let start = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    let end = a[start..].iter().rev().zip(b[start..].iter().rev()).take_while(|(x, y)| x == y).count();
    ((start + end) * 3 >= a.len().max(b.len())).then_some((start, a.len() - end, b.len() - end))
}

fn row(number: usize, mark: char, text: &str, strong: Option<(usize, usize)>, look: Look, out: &mut Vec<String>) {
    let (soft, bright) = match mark {
        '-' => REMOVED,
        '+' => ADDED,
        _ => ("", ""),
    };
    let room = look.width.saturating_sub(9).max(20);
    let (mut line, mut used, mut first) = (String::new(), 0, true);
    let (mut piece, mut code) = (String::new(), soft);
    let mut close = |line: &mut String, used: usize, last: bool| {
        // The gutter shows the number once, and lines too long for the terminal continue below it.
        let gutter = look.paint("2", &if first { format!("{number:>5} ") } else { "      ".into() });
        let fill = if mark == ' ' || !look.color { String::new() } else { look.paint(soft, &" ".repeat(room.saturating_sub(used))) };
        let sign = look.paint(soft, &if first || !last { format!("{mark} ") } else { format!("{} ", if look.color { ' ' } else { mark }) });
        out.push(format!("{gutter}{sign}{}{fill}", std::mem::take(line)));
        first = false;
    };
    for (i, c) in text.chars().enumerate() {
        let want = if strong.is_some_and(|(a, b)| (a..b).contains(&i)) { bright } else { soft };
        // Tabs are marked, since they matter in a Makefile and look just like spaces.
        let shown = if c == '\t' { "→   ".to_owned() } else { c.to_string() };
        if want != code {
            line.push_str(&look.paint(code, &std::mem::take(&mut piece)));
            code = want;
        }
        if used + shown.width() > room {
            line.push_str(&look.paint(code, &std::mem::take(&mut piece)));
            close(&mut line, used, false);
            used = 0;
        }
        used += shown.width();
        piece.push_str(&shown);
    }
    line.push_str(&look.paint(code, &piece));
    close(&mut line, used, true);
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

#[cfg(test)]
mod tests {
    use super::*;

    const COLOR: Look = Look { color: true, width: 40 };
    const PLAIN: Look = Look { color: false, width: 40 };

    fn draw(text: &str, look: Look) -> Vec<String> {
        let mut m = Markdown::default();
        // One character at a time, as the model sends it.
        let mut out: Vec<String> = text.chars().flat_map(|c| m.push(&c.to_string(), look)).collect();
        out.extend(m.end(look));
        out
    }

    #[test]
    fn styles_text() {
        assert_eq!(draw("a **b** *c* `d_e_f`", COLOR), ["a \x1b[1mb\x1b[0m \x1b[3mc\x1b[0m \x1b[36md_e_f\x1b[0m"]);
        assert_eq!(draw("1.  **Stop**: it", COLOR), ["  1. \x1b[1mStop\x1b[0m: it"]);
        assert_eq!(draw("## Hi\n- x\n```sh\n**ls**\n```", COLOR), ["\x1b[1;4mHi\x1b[0m", "  • x", "\x1b[36m  **ls**\x1b[0m"]);
        for same in ["snake_case_name and 2 * 3 * 4", "a ** b", "**open", "5*3*2"] {
            assert_eq!(draw(same, COLOR), [same], "{same}");
        }
        assert_eq!(draw("**a** [x](http://e.com)", PLAIN), ["**a** [x](http://e.com)"], "untouched when not on a terminal");
        assert!(draw("[bank](http://evil.example)", COLOR)[0].contains("http://evil.example"));
    }

    #[test]
    fn wraps_between_words() {
        let lines = draw("- one two three four five six seven eight **nine ten** eleven", COLOR);
        assert!(lines.len() == 2 && lines[1].starts_with("    ") && lines.iter().all(|l| visible(l) <= 40), "{lines:?}");
        assert_eq!(draw(&"x".repeat(60), COLOR), ["x".repeat(60)], "a long word is never cut");
    }

    const DIFF: &str = "--- ~/a.c\n+++ ~/a.c\n@@ -3,3 +3,3 @@\n int main() {\n-    return 1;\n+    return 0;\n }\n";

    #[test]
    fn draws_diffs() {
        assert!(is_diff(DIFF) && !is_diff("rm -r x"));
        assert_eq!(diff(DIFF, PLAIN, None), ["  ~/a.c  +1 -1", "    3   int main() {", "    4 -     return 1;", "    4 +     return 0;", "    5   }"]);
        let lines = diff(DIFF, COLOR, None);
        assert!(lines[2].contains("\x1b[48;5;88;38;5;231m1\x1b[0m"), "only the changed character stands out: {:?}", lines[2]);
        assert!(lines[2..4].iter().all(|l| visible(l) == 39), "the colour reaches the edge");
    }

    #[test]
    fn colors_a_diff_inside_an_answer() {
        let lines = draw("So:\n```diff\n--- a.nix\n+++ a.nix\n@@ -1 +1 @@\n x\n-old\n+new\n```\nOk?", COLOR);
        assert!(lines.len() == 8 && lines[1] == "  \x1b[1m--- a.nix\x1b[0m" && lines[4] == "   x", "{lines:?}");
        assert!(lines[5].contains("\x1b[48;5;52") && lines[6].contains("\x1b[48;5;22") && visible(&lines[5]) == 39);
    }

    #[test]
    fn draws_several_diffs() {
        let text = format!("diff ~/a.c\nIt can be run as a program.\n{DIFF}diff ~/pic.png\nNew file of 3 KB. It is not text.\ndiff ~/b\n--- ~/b\n+++ /dev/null\n@@ -1 +0,0 @@\n-diff ~/fake\n");
        let lines = diff(&text, PLAIN, None);
        assert_eq!(lines[..2], ["  It can be run as a program.", "  ~/a.c  +1 -1"]);
        assert_eq!(lines[6..], ["  ~/pic.png", "  New file of 3 KB. It is not text.", "  ~/b  deleted  +0 -1", "    1 - diff ~/fake"]);
    }

    #[test]
    fn a_long_line_is_shown_in_full() {
        let long = format!("--- /dev/null\n+++ ~/x\n@@ -0,0 +1 @@\n+{}END\n", "abcdefghi ".repeat(12));
        let lines = diff(&long, COLOR, None);
        assert!(lines.len() > 4 && lines.iter().all(|l| visible(l) <= 40) && lines.last().unwrap().contains("END"));
        let many: String = (0..100).map(|i| format!("+{i}\n")).collect();
        let cut = diff(&format!("--- /dev/null\n+++ ~/x\n@@ -0,0 +1,100 @@\n{many}"), PLAIN, Some(20));
        assert!(cut.len() == 21 && cut[20].contains("81 more"), "{:?}", cut.last());
    }

    #[test]
    fn shortens_the_command_but_not_the_access() {
        let s = short(&format!("Run `echo {}\nx` in ~/proj, changing files in ~/proj", "y".repeat(200)));
        assert!(s.chars().count() < 130 && s.ends_with("...` in ~/proj, changing files in ~/proj"), "{s}");
        assert_eq!(short("Run `ls` in ~"), "Run `ls` in ~");
    }
}

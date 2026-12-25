//! Takes a diff apart, so that every client can draw it its own way.

/// One line of a drawn diff.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Row {
    File { title: String, added: usize, removed: usize },
    /// The name of a file whose change can only be said in words.
    Name(String),
    Note(String),
    /// Unchanged lines were left out here.
    Gap,
    NoLineBreak,
    /// `mark` is '-', '+' or ' '. `strong` is the part that differs, in characters.
    Line { number: usize, mark: char, text: String, strong: Option<(usize, usize)> },
}

/// Whether a preview is a diff rather than a command or a sentence.
pub fn is_diff(text: &str) -> bool {
    (text.starts_with("--- ") && text.contains("\n+++ ")) || text.starts_with("diff ")
}

/// Read one diff, or several that each start with a line of "diff" and the name. No line inside a diff starts that way.
pub fn rows(text: &str) -> Vec<Row> {
    if !text.starts_with("diff ") {
        return one(&text.lines().collect::<Vec<_>>());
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
            out.push(Row::Name(name.into()));
        }
        out.extend(lines[..start].iter().map(|l| Row::Note((*l).into())));
        if start < lines.len() {
            out.extend(one(&lines[start..]));
        }
    }
    out
}

fn one(lines: &[&str]) -> Vec<Row> {
    let name = |l: &str| l.get(4..).unwrap_or_default().split('\t').next().unwrap_or_default().to_owned();
    let [from, to, body @ ..] = lines else { return lines.iter().map(|l| Row::Note((*l).into())).collect() };
    let (from, to) = (name(from), name(to));
    let count = |mark: char| body.iter().filter(|l| l.starts_with(mark)).count();
    let title = match (from.as_str(), to.as_str()) {
        ("/dev/null", _) => format!("{to}  new file"),
        (_, "/dev/null") => format!("{from}  deleted"),
        _ => to,
    };
    let mut out = vec![Row::File { title, added: count('+'), removed: count('-') }];
    let line = |number, mark, l: &str, strong| Row::Line { number, mark, text: l.get(1..).unwrap_or_default().into(), strong };

    let (mut old, mut new, mut i) = (0usize, 0usize, 0);
    while i < body.len() {
        let l = body[i];
        if let Some(numbers) = l.strip_prefix("@@ -") {
            let start = |t: Option<&str>| t.and_then(|t| t.split([',', ' ']).next()?.parse::<usize>().ok()).unwrap_or(1);
            if i > 0 {
                out.push(Row::Gap);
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
            out.extend(gone.iter().enumerate().map(|(n, l)| line(old + n, '-', l, same(n).map(|(a, b, _)| (a, b)))));
            out.extend(come.iter().enumerate().map(|(n, l)| line(new + n, '+', l, same(n).map(|(a, _, b)| (a, b)))));
            (old, new, i) = (old + minus, new + plus, i + minus + plus);
        } else if l.starts_with('\\') {
            out.push(Row::NoLineBreak);
            i += 1;
        } else {
            out.push(line(new, ' ', l, None));
            (old, new, i) = (old + 1, new + 1, i + 1);
        }
    }
    out
}

/// The characters that differ between two lines: where they start, and where they end in each. `None` if most of it does.
fn changed(a: &str, b: &str) -> Option<(usize, usize, usize)> {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    let start = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    let end = a[start..].iter().rev().zip(b[start..].iter().rev()).take_while(|(x, y)| x == y).count();
    ((start + end) * 3 >= a.len().max(b.len())).then_some((start, a.len() - end, b.len() - end))
}

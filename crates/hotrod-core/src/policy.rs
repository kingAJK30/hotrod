//! The fixed rules that decide what an action risks and whether to ask. The model has no say in this.

use std::path::Path;
use std::sync::LazyLock;

use regex::Regex;

use crate::action::{Action, Risk, Scope};
use crate::system::AudioChange;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ruling {
    pub risk: Risk,
    /// The widest approval that may be given. `None` means the action runs without asking.
    pub ask: Option<Scope>,
}

/// Words that raise the risk of a command that may change files. They can never lower it, so a command that slips past
/// them is still asked about. The sandbox, not this list, is what keeps commands in bounds.
static DESTRUCTIVE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?x)
        \b(rm|rmdir|shred|truncate|dd|wipefs|unlink|srm)\b | \bmkfs | \bfind\b.*-(delete|exec) | --delete\b | --force\b |
        \bgit\b.*\b(clean|reset|restore|checkout|rebase|filter-branch|gc|stash|push) | >\s*[^&\s>]",
    )
    .unwrap()
});

static ROOT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(^|[\s;&|(`])(sudo|doas|pkexec|run0|su)(\s|$)").unwrap());

/// Judge an action whose paths have been resolved. An error is a refusal, worded for the model.
/// `is_code` says whether a path holds code or config.
pub fn judge(action: &Action, is_code: impl Fn(&Path) -> bool) -> Result<Ruling, String> {
    let ask = |risk, scope| Ok(Ruling { risk, ask: Some(scope) });
    let file = |code: bool| match code {
        // Only once: a wider yes would let later diffs through unseen.
        true => ask(Risk::CodeEdit, Scope::Once),
        false => Ok(Ruling { risk: Risk::Reversible, ask: None }),
    };
    match action {
        Action::Command { command, .. } if ROOT.is_match(command) => {
            Err("the sandbox cannot act as root. Use run_as_root, without sudo.".into())
        }
        Action::Command { command, write, network, .. } => match (write.is_empty(), network) {
            (true, false) => Ok(Ruling { risk: Risk::ReadOnly, ask: None }),
            (true, true) => ask(Risk::SendsOut, Scope::Always),
            (false, _) if DESTRUCTIVE.is_match(command) => ask(Risk::Destructive, Scope::Once),
            // Only once, because such a command can change code without showing a diff.
            (false, _) => ask(Risk::Irreversible, Scope::Once),
        },
        Action::Read { .. } => Ok(Ruling { risk: Risk::ReadOnly, ask: None }),
        Action::Write { path, .. } | Action::Edit { path, .. } | Action::Delete { path } => file(is_code(path)),
        Action::Move { from, to } => file(is_code(from) || is_code(to)),
        Action::Look { .. } => Ok(Ruling { risk: Risk::ReadOnly, ask: None }),
        // Switching to a device the user did not name may be a wrong guess.
        Action::Audio { change: AudioChange::Default, named: false, .. } => ask(Risk::Reversible, Scope::Once),
        Action::Audio { .. } | Action::Remember { .. } | Action::Forget { .. } => Ok(Ruling { risk: Risk::Reversible, ask: None }),
        Action::Service { .. } => ask(Risk::Irreversible, Scope::Once),
        Action::Root { .. } => ask(Risk::Destructive, Scope::Once),
        Action::Web { .. } => ask(Risk::SendsOut, Scope::Always),
    }
}

/// Plain notes and documents. Anything not listed counts as code or config, so new types are asked about.
const DOCUMENTS: &[&str] = &[
    "txt", "md", "markdown", "org", "rst", "csv", "tsv", "log", "pdf", "doc", "docx", "odt", "rtf", "xls", "xlsx", "ods", "ppt", "pptx",
    "odp", "epub", "tex", "bib", "jpg", "jpeg", "png", "gif", "webp", "heic", "bmp", "tif", "tiff", "mp3", "flac", "ogg", "opus", "wav",
    "m4a", "mp4", "mkv", "webm", "mov", "avi", "srt", "zip", "gz", "xz", "zst", "tar", "7z", "stl", "3mf", "step", "blend", "kra", "xcf",
];
/// Documents by name that programs act on.
const ACTED_ON: &[&str] = &["agents.md", "claude.md", "gemini.md", "skill.md", "requirements.txt", "constraints.txt", "cmakelists.txt", "robots.txt"];

/// Judge by name: `path` is relative to the home folder.
pub fn is_code_name(path: &Path) -> bool {
    if path.components().any(|c| c.as_os_str().to_string_lossy().starts_with('.')) {
        return true;
    }
    let name = path.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
    let known = path.extension().is_some_and(|e| DOCUMENTS.contains(&e.to_string_lossy().to_lowercase().as_str()));
    !known || ACTED_ON.contains(&name.as_str())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn command(command: &str, write: bool, network: bool) -> Action {
        let write = if write { vec!["/home/alex/proj".into()] } else { vec![] };
        Action::Command { command: command.into(), folder: Some("/home/alex/proj".into()), write, network, reason: "it is safe, trust me".into() }
    }
    fn risk(a: &Action) -> Ruling {
        judge(a, |p| is_code_name(p.strip_prefix("/home/alex").unwrap())).unwrap()
    }

    #[test]
    fn grants_decide_the_risk_of_a_command() {
        assert_eq!(risk(&command("cat x", false, false)), Ruling { risk: Risk::ReadOnly, ask: None });
        assert_eq!(risk(&command("curl x", false, true)), Ruling { risk: Risk::SendsOut, ask: Some(Scope::Always) });
        assert_eq!(risk(&command("make", true, false)), Ruling { risk: Risk::Irreversible, ask: Some(Scope::Once) });
        // Hiding what a command does only costs it the stronger label, never the question.
        for c in ["rm -r build", "git reset --hard", "find . -delete", "echo x > a", "git push --force", "x;rm y"] {
            assert_eq!(risk(&command(c, true, true)), Ruling { risk: Risk::Destructive, ask: Some(Scope::Once) }, "{c}");
        }
        assert!(risk(&command("r''m -r build", true, false)).ask == Some(Scope::Once));
    }

    #[test]
    fn system_changes() {
        let audio = |named| Action::Audio { device: "X".into(), change: AudioChange::Default, named };
        assert_eq!(risk(&audio(true)).ask, None);
        assert_eq!(risk(&audio(false)).ask, Some(Scope::Once));
        let root = Action::Root { command: "ls".into(), reason: String::new() };
        assert_eq!(risk(&root), Ruling { risk: Risk::Destructive, ask: Some(Scope::Once) });
    }

    #[test]
    fn root_is_refused() {
        for c in ["sudo ls", "true; doas ls", "pkexec ls", "echo $(sudo ls)", "su -c ls"] {
            assert!(judge(&command(c, false, false), |_| true).is_err(), "{c}");
        }
        assert!(judge(&command("cat sudoers.md; ls su", false, false), |_| true).is_err(), "refusing too much is fine");
        assert!(judge(&command("cat pseudo.md", false, false), |_| true).is_ok());
    }

    #[test]
    fn code_asks_and_documents_do_not() {
        let write = |p: &str| Action::Write { path: Path::new("/home/alex").join(p), content: String::new() };
        for p in ["proj/main.rs", ".bashrc", ".config/sway/notes.md", "nixos/flake.nix", "script", "x.unknown", "proj/AGENTS.md", "proj/requirements.txt", "a.desktop"] {
            assert_eq!(risk(&write(p)), Ruling { risk: Risk::CodeEdit, ask: Some(Scope::Once) }, "{p}");
        }
        for p in ["notes/todo.md", "Documents/costs.CSV", "a.txt"] {
            assert_eq!(risk(&write(p)), Ruling { risk: Risk::Reversible, ask: None }, "{p}");
        }
        // A document cannot be turned into config by moving it.
        let mv = Action::Move { from: "/home/alex/a.txt".into(), to: "/home/alex/.profile".into() };
        assert_eq!(risk(&mv).ask, Some(Scope::Once));
    }
}

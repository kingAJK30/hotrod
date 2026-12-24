//! Which files Hotrod may never see: keys, password stores, browser profiles and the like.

use std::path::{Component, Path, PathBuf};

/// Folders and files hidden by default, relative to the home folder.
const ROOTS: &[&str] = &[
    // Keys and credentials
    ".ssh", ".gnupg", ".pki", ".password-store", ".local/share/keyrings", ".local/share/kwalletd",
    ".aws", ".azure", ".config/gcloud", ".kube", ".docker", ".config/gh", ".config/glab-cli", ".config/rclone",
    ".config/sops", ".config/age", ".netrc", ".npmrc", ".pypirc", ".git-credentials", ".config/git/credentials",
    ".cargo/credentials", ".cargo/credentials.toml", ".claude.json", ".claude/.credentials.json",
    ".local/share/opencode/auth.json", ".config/Bitwarden", ".config/1Password", ".config/KeePass", ".config/keepassxc",
    // Browsers and mail
    ".mozilla", ".config/mozilla", ".cache/mozilla", ".librewolf", ".config/librewolf", ".cache/librewolf",
    ".config/chromium", ".cache/chromium", ".config/google-chrome", ".cache/google-chrome", ".config/BraveSoftware",
    ".cache/BraveSoftware", ".config/vivaldi", ".config/microsoft-edge", ".config/zen", ".zen", ".thunderbird",
    ".var/app", ".config/Signal", ".config/discord", ".config/Slack", ".config/Element",
    // Histories, which often hold pasted passwords
    ".bash_history", ".zsh_history", ".histfile", ".local/share/fish/fish_history", ".local/state/bash/history",
    ".python_history", ".node_repl_history", ".psql_history", ".cache/cliphist", ".local/share/cliphist",
];

/// The rules for one home folder. All checks expect absolute paths with symlinks already resolved.
#[derive(Debug, Clone)]
pub struct Hidden {
    roots: Vec<PathBuf>,
}

impl Hidden {
    /// `extra` holds more paths to hide, such as Hotrod's own data. Relative ones are taken from the home folder.
    pub fn new(home: &Path, extra: impl IntoIterator<Item = PathBuf>) -> Self {
        let mut roots = Vec::new();
        for path in ROOTS.iter().map(PathBuf::from).chain(extra) {
            let path = home.join(path);
            // A dotfile manager may have made this a symlink, so hide where it leads as well.
            if let Ok(real) = path.canonicalize()
                && real != path
            {
                roots.push(real);
            }
            roots.push(path);
        }
        roots.sort();
        roots.dedup();
        Self { roots }
    }

    pub fn roots(&self) -> &[PathBuf] {
        &self.roots
    }

    pub fn is_hidden(&self, path: &Path) -> bool {
        self.under_root(path) || path.file_name().is_some_and(|n| secret_name(&n.to_string_lossy()))
    }

    pub fn under_root(&self, path: &Path) -> bool {
        self.roots.iter().any(|r| path.starts_with(r))
    }

    /// Whether anything hidden lies inside `path`, existing or not.
    pub fn contains_root(&self, path: &Path) -> bool {
        self.roots.iter().any(|r| r.starts_with(path))
    }
}

/// File names that hold secrets wherever they are.
pub fn secret_name(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    if n == ".env" || n == ".envrc" || n.starts_with(".env.") {
        return !["example", "sample", "template", "dist"].iter().any(|s| n.ends_with(&format!(".{s}")));
    }
    if n.ends_with(".pub") {
        return false;
    }
    const ENDS: &[&str] = &[".pem", ".key", ".p12", ".pfx", ".kdbx", ".kdb", ".jks", ".keystore", ".ovpn", ".age", ".gpg", ".asc"];
    const STARTS: &[&str] = &["id_rsa", "id_ed25519", "id_ecdsa", "id_dsa"];
    const NAMES: &[&str] = &[
        "credentials", "credentials.json", "secrets.json", "secrets.yaml", "secrets.yml", "secrets.toml",
        ".netrc", ".npmrc", ".pypirc", ".htpasswd",
    ];
    ENDS.iter().any(|s| n.ends_with(s)) || STARTS.iter().any(|s| n.starts_with(s)) || NAMES.contains(&n.as_str())
}

/// Resolve `~`, `.` and `..` without touching the disk.
pub fn absolute(home: &Path, path: &str) -> PathBuf {
    let path = path.trim();
    let joined = match path.strip_prefix('~') {
        Some(rest) if rest.is_empty() || rest.starts_with('/') => home.join(rest.trim_start_matches('/')),
        _ => home.join(path),
    };
    let mut out = PathBuf::new();
    for part in joined.components() {
        match part {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            other => out.push(other),
        }
    }
    out
}

/// Resolve symlinks in the part of the path that exists.
pub fn real(path: &Path) -> PathBuf {
    let mut tail = Vec::new();
    let mut at = path;
    loop {
        if let Ok(p) = at.canonicalize() {
            return tail.iter().rev().fold(p, |p, name| p.join(name));
        }
        match (at.parent(), at.file_name()) {
            (Some(parent), Some(name)) => {
                tail.push(name.to_owned());
                at = parent;
            }
            _ => return path.to_owned(),
        }
    }
}

/// How a path is shown to people and the model.
pub fn show(home: &Path, path: &Path) -> String {
    match path.strip_prefix(home) {
        Ok(p) if p.as_os_str().is_empty() => "~".into(),
        Ok(p) => format!("~/{}", p.display()),
        Err(_) => path.display().to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secret_names() {
        for n in [".env", ".env.local", ".ENV.production", "server.pem", "id_rsa", "id_ed25519_work", "passwords.kdbx", "credentials"] {
            assert!(secret_name(n), "{n}");
        }
        for n in [".env.example", "id_rsa.pub", "environment.md", "keyboard.txt", "monkey", "key.rs"] {
            assert!(!secret_name(n), "{n}");
        }
    }

    #[test]
    fn paths_cannot_climb_out_unnoticed() {
        let home = Path::new("/home/alex");
        assert_eq!(absolute(home, "~/a/../../bob/x"), Path::new("/home/bob/x"));
        assert_eq!(absolute(home, "notes/./a.md"), Path::new("/home/alex/notes/a.md"));
        assert_eq!(absolute(home, "~"), home);
        assert_eq!(absolute(home, "/etc/passwd"), Path::new("/etc/passwd"));
    }

    #[test]
    fn hides_the_target_of_a_linked_folder() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().canonicalize().unwrap();
        std::fs::create_dir_all(home.join("dotfiles/ssh")).unwrap();
        std::os::unix::fs::symlink(home.join("dotfiles/ssh"), home.join(".ssh")).unwrap();
        let h = Hidden::new(&home, []);
        assert!(h.is_hidden(&home.join("dotfiles/ssh/config")));
        assert!(h.is_hidden(&home.join(".ssh/config")));
        assert!(!h.is_hidden(&home.join("dotfiles/vimrc")));
        assert!(h.contains_root(&home.join(".config")));
    }
}

//! Secret check (`cargo xtask secrets`, part of `ci`): no API key or token may be committed, and
//! no key/credential file may be tracked. Leaked keys get found and abused within hours of a push
//! to a public repository, so this runs before every commit, not just before a release. Std only:
//! tracked files come from `git ls-files`.

use std::path::Path;
use std::process::Command;

/// A key prefix and the minimum number of key characters (`A-Z a-z 0-9 _ -`) that must follow it.
const KEY_PREFIXES: &[(&str, usize)] = &[
    ("sk-ant-", 20),     // Anthropic
    ("sk-proj-", 20),    // OpenAI project keys
    ("sk-", 40),         // OpenAI / others (long run only, so prose like "desk-top" never matches)
    ("AKIA", 16),        // AWS access key id
    ("ghp_", 36),        // GitHub personal token
    ("gho_", 36),        // GitHub OAuth token
    ("github_pat_", 40), // GitHub fine-grained token
    ("glpat-", 20),      // GitLab token
    ("xoxb-", 10),       // Slack bot token
    ("xoxp-", 10),       // Slack user token
    ("AIza", 35),        // Google API key
    ("hf_", 30),         // Hugging Face token
];
/// Tracked file names that hold credentials or private keys (lower-case; exact names, or suffixes
/// for the entries that start with a dot).
const SECRET_FILES: &[&str] = &[".env", ".pem", ".key", ".p12", ".pfx", ".keystore", ".jks", "id_rsa", "id_ed25519", ".netrc", "credentials.json"];

fn key_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'-'
}

/// Byte offsets of key-shaped tokens in `text` with the prefix that matched.
pub fn find_keys(text: &str) -> Vec<(usize, &'static str)> {
    let bytes = text.as_bytes();
    let mut out: Vec<(usize, &'static str)> = Vec::new();
    for &(prefix, min) in KEY_PREFIXES {
        let mut from = 0;
        while let Some(i) = text.get(from..).and_then(|t| t.find(prefix)).map(|i| i + from) {
            from = i + prefix.len();
            // a key starts a token: not glued to a word before it
            if i > 0 && bytes.get(i - 1).copied().is_some_and(key_char) {
                continue;
            }
            let run = bytes.get(from..).unwrap_or(&[]).iter().take_while(|b| key_char(**b)).count();
            if run >= min && !out.iter().any(|(j, _)| *j == i) {
                out.push((i, prefix));
            }
        }
    }
    out
}

fn secret_file(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path).to_ascii_lowercase();
    // `.env.example` style templates are fine; real env files and key stores are not
    SECRET_FILES.iter().any(|s| name == *s || name == s.trim_start_matches('.') || (s.starts_with('.') && name.ends_with(s)))
}

pub fn run(root: &Path) -> Result<(), String> {
    let out = Command::new("git").arg("-C").arg(root).args(["ls-files", "-z"]).output().map_err(|e| format!("git ls-files: {e}"))?;
    if !out.status.success() {
        return Err("git ls-files failed".into());
    }
    let mut problems = Vec::new();
    let mut scanned = 0usize;
    for path in String::from_utf8_lossy(&out.stdout).split('\0').filter(|p| !p.is_empty()) {
        if secret_file(path) {
            problems.push(format!("{path}: credential file is tracked (remove it and rotate what it held)"));
            continue;
        }
        // this file names the prefixes it looks for
        if path == "xtask/src/secrets.rs" {
            continue;
        }
        let Ok(bytes) = std::fs::read(root.join(path)) else { continue };
        if bytes.len() > 4 << 20 || bytes.contains(&0) {
            continue; // binary or huge: media and fixtures, not config
        }
        scanned += 1;
        let text = String::from_utf8_lossy(&bytes);
        for (at, prefix) in find_keys(&text) {
            let line = text.get(..at).map_or(0, |t| t.matches('\n').count()) + 1;
            problems.push(format!("{path}:{line}: looks like a `{prefix}` secret (remove it, rotate the key)"));
        }
    }
    if problems.is_empty() {
        eprintln!("secrets: {scanned} tracked text files, no keys or credential files");
        Ok(())
    } else {
        for p in &problems {
            eprintln!("  {p}");
        }
        Err(format!("{} possible secret(s) in tracked files", problems.len()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_keys_and_ignores_prose() {
        // fake keys built at run time: the shape only, never a real value
        let fake_aws = format!("AKIA{}", "Q".repeat(16));
        let fake_gh = format!("token = \"ghp_{}\"", "a1".repeat(18));
        assert_eq!(find_keys(&fake_aws).len(), 1);
        assert_eq!(find_keys(&fake_gh).len(), 1);
        assert_eq!(find_keys(&format!("sk-ant-{}", "x".repeat(30)))[0].1, "sk-ant-");
        for fine in ["a desk-top app", "risk-free", "ask-me", "AKIA short", "the task-list", "mask-shape-and-feather"] {
            assert!(find_keys(fine).is_empty(), "{fine}");
        }
    }

    #[test]
    fn credential_files() {
        for bad in [".env", "apps/web/.env", "certs/server.pem", "id_rsa", "x/credentials.json", "release.keystore", "signing.key"] {
            assert!(secret_file(bad), "{bad}");
        }
        for ok in [".env.example", "docs/environment.md", "src/env.rs", "assets/key.png"] {
            assert!(!secret_file(ok), "{ok}");
        }
    }
}

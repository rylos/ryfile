//! What ~/.ssh/config says about a host: its real name, user, port and keys, so an SFTP
//! connection to "docker" or "home.example.net" logs in the way `ssh` does.

use std::path::PathBuf;

#[derive(Debug, Default, PartialEq)]
pub struct HostCfg {
    pub hostname: Option<String>,
    pub user: Option<String>,
    pub port: Option<u16>,
    pub identity_files: Vec<PathBuf>,
}

/// `ssh`'s patterns: `*` and `?`, several separated by spaces, `!` negates.
fn matches(patterns: &str, host: &str) -> bool {
    let mut any = false;
    for p in patterns.split_whitespace() {
        let (neg, p) = match p.strip_prefix('!') {
            Some(r) => (true, r),
            None => (false, p),
        };
        if glob(&p.to_lowercase(), &host.to_lowercase()) {
            if neg {
                return false;
            }
            any = true;
        }
    }
    any
}

fn glob(p: &str, s: &str) -> bool {
    let (p, s): (Vec<char>, Vec<char>) = (p.chars().collect(), s.chars().collect());
    let (mut pi, mut si, mut star, mut mark) = (0, 0, None, 0);
    while si < s.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == s[si]) {
            pi += 1;
            si += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = Some(pi);
            pi += 1;
            mark = si;
        } else if let Some(st) = star {
            pi = st + 1;
            mark += 1;
            si = mark;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

fn expand(v: &str, host: &str, user: &str) -> PathBuf {
    let home = crate::fsx::home();
    let v = v.replace("%d", &home.to_string_lossy()).replace("%h", host).replace("%r", user).replace("%%", "%");
    crate::fsx::expand_tilde(&v)
}

/// The settings for `host` in `text` (first value wins, as in ssh; keys add up).
pub fn parse(text: &str, host: &str) -> HostCfg {
    let mut cfg = HostCfg::default();
    let mut active = true;
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (key, value) = match line.split_once(|c: char| c.is_whitespace() || c == '=') {
            Some((k, v)) => (k.to_lowercase(), v.trim().trim_start_matches('=').trim().trim_matches('"').to_string()),
            None => continue,
        };
        match key.as_str() {
            "host" => active = matches(&value, host),
            // Match blocks are not understood: their settings are left out
            "match" => active = value.trim().eq_ignore_ascii_case("all"),
            _ if !active => {}
            "hostname" if cfg.hostname.is_none() => cfg.hostname = Some(value.replace("%h", host)),
            "user" if cfg.user.is_none() => cfg.user = Some(value),
            "port" if cfg.port.is_none() => cfg.port = value.parse().ok(),
            "identityfile" => {
                let p = expand(&value, host, cfg.user.as_deref().unwrap_or(""));
                if !cfg.identity_files.contains(&p) {
                    cfg.identity_files.push(p);
                }
            }
            _ => {}
        }
    }
    cfg
}

/// The settings of ~/.ssh/config for `host`.
pub fn for_host(host: &str) -> HostCfg {
    let text = std::fs::read_to_string(crate::fsx::home().join(".ssh/config")).unwrap_or_default();
    parse(&text, host)
}

/// The keys to try: those the config names, then ssh's default ones.
pub fn key_files(cfg: &HostCfg) -> Vec<PathBuf> {
    let mut v = cfg.identity_files.clone();
    let ssh = crate::fsx::home().join(".ssh");
    for n in ["id_ed25519", "id_ecdsa", "id_rsa"] {
        let p = ssh.join(n);
        if !v.contains(&p) {
            v.push(p);
        }
    }
    v.retain(|p| p.is_file());
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_host_blocks() {
        let text = "Host nas home.example.net\n  User marco\n  Port 2222\n  IdentityFile ~/.ssh/id_rsa\nHost erp\n HostName 192.168.0.200\n User administrator\nHost *\n  IdentityFile ~/.ssh/id_dropbear\n  User nobody\n";
        let c = parse(text, "home.example.net");
        assert_eq!(c.user.as_deref(), Some("marco"));
        assert_eq!(c.port, Some(2222));
        assert_eq!(c.identity_files.len(), 2);
        let c = parse(text, "erp");
        assert_eq!((c.hostname.as_deref(), c.user.as_deref()), (Some("192.168.0.200"), Some("administrator")));
        let c = parse(text, "other");
        assert_eq!((c.user.as_deref(), c.port), (Some("nobody"), None));
        assert!(matches("srv0? !srv09", "srv03") && !matches("srv0? !srv09", "srv09"));
    }
}

//! Catalog validation. Remote catalogs are executable configuration, so reject
//! shell metacharacters, path escapes, and oversized input.

use super::spec::{CatalogFile, CliSpec, IdSource, SessionKind};

pub(crate) const MAX_CATALOG_BYTES: usize = 512 * 1024;
const MAX_CLIS: usize = 200;
const MAX_ARGS: usize = 32;

pub fn validate_catalog(file: &CatalogFile, remote: bool) -> Result<(), String> {
    if file.version == 0 {
        return Err("catalog version must be > 0".into());
    }
    if file.clis.len() > MAX_CLIS {
        return Err(format!("catalog has too many entries: {}", file.clis.len()));
    }
    if let Some(min) = &file.min_app_version {
        if semver::Version::parse(min).is_err() {
            return Err(format!("invalid minAppVersion: {min}"));
        }
    }

    let mut seen = std::collections::HashSet::new();
    for spec in &file.clis {
        validate_spec(spec, remote)?;
        if !seen.insert(spec.id.clone()) {
            return Err(format!("duplicate cli id: {}", spec.id));
        }
    }
    Ok(())
}

pub fn validate_spec(spec: &CliSpec, remote: bool) -> Result<(), String> {
    if !is_safe_id(&spec.id) {
        return Err(format!("invalid cli id: {}", spec.id));
    }
    if spec.label.trim().is_empty() {
        return Err(format!("cli {} has empty label", spec.id));
    }

    let commands = spec.bin.commands();
    if commands.is_empty() {
        return Err(format!("cli {} has no bin candidates", spec.id));
    }
    for command in &commands {
        if !is_safe_command(command) {
            return Err(format!("cli {} has unsafe command: {command}", spec.id));
        }
    }
    if spec.bin.args.len() > MAX_ARGS || spec.trust_args.len() > MAX_ARGS {
        return Err(format!("cli {} has too many args", spec.id));
    }
    for arg in spec
        .bin
        .args
        .iter()
        .chain(spec.trust_args.iter())
        .chain(spec.resume.continue_args.iter())
        .chain(spec.resume.id_args.iter())
    {
        if !is_safe_arg(arg) {
            return Err(format!("cli {} has unsafe arg: {arg}", spec.id));
        }
    }
    if !spec.resume.id_args.is_empty() && !spec.resume.id_args.iter().any(|a| a.contains("{id}")) {
        return Err(format!(
            "cli {} idArgs must contain {{id}}: {:?}",
            spec.id, spec.resume.id_args
        ));
    }

    if let Some(sessions) = &spec.sessions {
        if !is_safe_root(&sessions.root, remote) {
            return Err(format!(
                "cli {} has unsafe sessions.root: {}",
                spec.id, sessions.root
            ));
        }
        if sessions.kind == SessionKind::Jsonl && matches!(sessions.id, IdSource::None) {
            return Err(format!("cli {} jsonl sessions need an id source", spec.id));
        }
    }
    Ok(())
}

pub fn is_safe_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.')
}

/// Simple executable token: no whitespace, quotes, or shell metacharacters.
pub fn is_safe_command(command: &str) -> bool {
    !command.is_empty()
        && command.len() <= 256
        && !command.chars().any(|c| {
            c.is_whitespace()
                || matches!(
                    c,
                    ';' | '|' | '&' | '$' | '`' | '>' | '<' | '"' | '\'' | '(' | ')' | '{' | '}'
                        | '*' | '?' | '!' | '%' | '^' | '\n' | '\r'
                )
        })
}

pub fn is_safe_arg(arg: &str) -> bool {
    arg.len() <= 4096
        && !arg.chars().any(|c| {
            matches!(
                c,
                ';' | '|' | '&' | '$' | '`' | '>' | '<' | '%' | '^' | '!' | '\n' | '\r' | '\0'
            )
        })
}

fn is_safe_root(root: &str, remote: bool) -> bool {
    if root.is_empty() || root.len() > 1024 {
        return false;
    }
    if root.contains("..") {
        return false;
    }
    if !root.contains("{home}")
        && !root.contains("{cwd}")
        && !root.contains("{cwdHash}")
        && !root.contains("{cwdSlug}")
        && !root.contains("{project}")
    {
        return false;
    }
    if remote && !root.trim_start().starts_with("{home}") {
        // Remote catalogs may only read under the user's home.
        return false;
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::spec::{BinSpec, ResumeSpec};

    fn spec(id: &str, command: &str) -> CliSpec {
        CliSpec {
            id: id.into(),
            label: id.into(),
            native: None,
            bin: BinSpec {
                command: Some(command.into()),
                candidates: Vec::new(),
                args: Vec::new(),
            },
            trust_args: Vec::new(),
            resume: ResumeSpec::default(),
            sessions: None,
            artifacts: Default::default(),
            capabilities: Default::default(),
            disabled: false,
            protected: false,
            always_show: false,
            custom: false,
        }
    }

    #[test]
    fn rejects_shell_metacharacters() {
        let mut s = spec("x", "claude; rm -rf /");
        assert!(validate_spec(&s, true).is_err());
        s.bin.command = Some("claude".into());
        s.resume.id_args = vec!["--resume".into(), "$(id)".into()];
        assert!(validate_spec(&s, true).is_err());
    }

    #[test]
    fn rejects_remote_absolute_session_root() {
        let mut s = spec("x", "x");
        s.sessions = Some(crate::catalog::spec::SessionsSpec {
            kind: SessionKind::Jsonl,
            root: "/etc".into(),
            id: IdSource::FilenameStem,
            time: Default::default(),
            text_path: None,
            file_ext: None,
        });
        assert!(validate_spec(&s, true).is_err());
    }

    #[test]
    fn accepts_simple_spec() {
        let s = spec("qwen", "qwen");
        assert!(validate_spec(&s, true).is_ok());
    }
}

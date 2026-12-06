//! PATH resolve and spawn target selection (port of spawn-helpers.js).

use std::process::Command;

use crate::cli_detect::ToolInfo;

/// Win32 `CREATE_NO_WINDOW` — hide console flashes for GUI-spawned `where` / `cmd`.
/// Matches Electron `windowsHide: true`. Do not apply on macOS/Unix.
#[cfg(windows)]
pub(crate) const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[derive(Debug, Clone)]
pub struct SpawnTarget {
    pub file: String,
    pub args: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShellKind {
    Auto,
    Cmd,
    Powershell,
    Zsh,
    Bash,
    Sh,
}

impl ShellKind {
    pub fn parse(value: &str) -> Self {
        match value.trim().to_ascii_lowercase().as_str() {
            "cmd" | "cmd.exe" => Self::Cmd,
            "powershell" | "pwsh" => Self::Powershell,
            "zsh" => Self::Zsh,
            "bash" => Self::Bash,
            "sh" => Self::Sh,
            _ => Self::Auto,
        }
    }
}

/// Windows `where` output → preferred `.cmd` / `.exe` / `.bat`. Unused on
/// Unix builds, where `pick_unix_executable` handles the `which` output;
/// `cfg_attr` (not `cfg`) keeps it compiled and unit-tested on both platforms.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn pick_win_executable(lines: &[String]) -> Option<String> {
    let list: Vec<String> = lines
        .iter()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    list.iter()
        .find(|p| {
            let lower = p.to_ascii_lowercase();
            lower.ends_with(".cmd") || lower.ends_with(".exe") || lower.ends_with(".bat")
        })
        .cloned()
        .or_else(|| list.first().cloned())
}

#[cfg_attr(windows, allow(dead_code))]
pub fn pick_unix_executable(lines: &[String]) -> Option<String> {
    lines
        .iter()
        .map(|s| s.trim().to_string())
        .find(|s| !s.is_empty())
}

pub fn resolve_command(name: &str) -> Option<String> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // GUI subsystem + console `where.exe` without this flag → black console flash.
        let output = Command::new("where")
            .arg(name)
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .ok()?;
        if !output.status.success() {
            return None;
        }
        let text = String::from_utf8_lossy(&output.stdout);
        let lines: Vec<String> = text.lines().map(|s| s.to_string()).collect();
        return pick_win_executable(&lines);
    }
    #[cfg(not(windows))]
    {
        let output = Command::new("which").arg(name).output().ok()?;
        if !output.status.success() {
            return None;
        }
        let text = String::from_utf8_lossy(&output.stdout);
        let lines: Vec<String> = text.lines().map(|s| s.to_string()).collect();
        pick_unix_executable(&lines)
    }
}

/// Build file + args for portable-pty CommandBuilder.
pub fn spawn_target(tool_path: &str, tool_command: &str, extra_args: &[String]) -> SpawnTarget {
    let extra: Vec<String> = extra_args
        .iter()
        .cloned()
        .filter(|s| !s.is_empty())
        .collect();
    #[cfg(windows)]
    {
        let lower = tool_path.to_ascii_lowercase();
        if !(lower.ends_with(".exe") || lower.ends_with(".cmd") || lower.ends_with(".bat")) {
            let comspec = std::env::var("COMSPEC").unwrap_or_else(|_| "cmd.exe".into());
            let mut parts = vec![tool_command.to_string()];
            parts.extend(extra);
            let cmdline = parts.join(" ");
            return SpawnTarget {
                file: comspec,
                args: vec!["/d".into(), "/s".into(), "/c".into(), cmdline],
            };
        }
        return SpawnTarget {
            file: tool_path.to_string(),
            args: extra,
        };
    }
    #[cfg(not(windows))]
    {
        let _ = tool_command;
        SpawnTarget {
            file: tool_path.to_string(),
            args: extra,
        }
    }
}

/// Build the launch target. Terminal keeps the direct shell path; AI CLIs go
/// through the shell in command mode (no echo).
pub fn build_tool_target(tool: &ToolInfo, shell: ShellKind, extra_args: &[String]) -> SpawnTarget {
    if tool.id == "terminal" {
        return spawn_target(&tool.path, &tool.command, &[]);
    }

    let mut args = tool.launch.args.clone();
    args.extend(extra_args.iter().cloned().filter(|s| !s.is_empty()));

    // Shell-first: hand the configured command name to the terminal. Do NOT use
    // the resolved `where`/`which` path here — the shell must resolve aliases,
    // functions, shims and PATH exactly like the user would type it.
    build_hidden_shell(&tool.launch.command, &args, shell)
}

/// Run the command through the shell's command mode (`-c` / `/c`). Unlike typing
/// it into an interactive prompt, this does not echo the command line at all.
fn build_hidden_shell(command: &str, args: &[String], shell: ShellKind) -> SpawnTarget {
    #[cfg(windows)]
    {
        build_windows_hidden_shell(command, args, shell)
    }
    #[cfg(not(windows))]
    {
        build_unix_hidden_shell(command, args, shell)
    }
}

#[cfg(windows)]
fn build_windows_hidden_shell(
    command: &str,
    args: &[String],
    shell: ShellKind,
) -> SpawnTarget {
    // A custom tool command may be an absolute path containing spaces
    // (`C:\Program Files\Acme\agent.exe`). Unquoted, `cmd /c` splits it into
    // two tokens and spawn fails; a bare alias (`cursor-agent`) must stay
    // unquoted so the shell can expand it.
    let quoted = quote_command_if_path(command, QuoteFlavor::WindowsCmd);
    let mut tokens = vec![quoted];
    match shell {
        ShellKind::Powershell => {
            // `-Command` takes a script, so the exe path follows PowerShell
            // quoting rules rather than cmd's double-quote behaviour.
            tokens[0] = quote_command_if_path(command, QuoteFlavor::Powershell);
            tokens.extend(args.iter().map(|arg| quote_powershell(arg)));
            SpawnTarget {
                file: "powershell.exe".into(),
                args: vec!["-NoLogo".into(), "-Command".into(), tokens.join(" ")],
            }
        }
        _ => {
            // cmd has no backslash-escaped quotes; keep args raw like the legacy
            // direct path. Session ids / flags never contain spaces.
            tokens.extend(args.iter().cloned());
            let comspec = std::env::var("COMSPEC").unwrap_or_else(|_| "cmd.exe".into());
            SpawnTarget {
                file: comspec,
                args: vec!["/d".into(), "/s".into(), "/c".into(), tokens.join(" ")],
            }
        }
    }
}

#[cfg(not(windows))]
fn build_unix_hidden_shell(command: &str, args: &[String], shell: ShellKind) -> SpawnTarget {
    // Leave plain words unquoted so shell aliases / functions / commands like
    // `go run ./cmd/agent` expand exactly as typed. Only path-like commands
    // that contain whitespace are quoted — otherwise
    // `/Applications/My App/bin/agent` would be split by the shell.
    let mut line = quote_command_if_path(command, QuoteFlavor::Posix);
    for arg in args {
        line.push(' ');
        line.push_str(&quote_posix(arg));
    }
    let file = resolve_unix_shell(shell);
    let flag = if file.ends_with("/sh") { "-ic" } else { "-ilc" };
    SpawnTarget {
        file,
        args: vec![flag.into(), line],
    }
}

#[cfg(not(windows))]
fn resolve_unix_shell(shell: ShellKind) -> String {
    let candidate = match shell {
        ShellKind::Zsh => "/bin/zsh",
        ShellKind::Bash => "/bin/bash",
        ShellKind::Sh => "/bin/sh",
        _ => {
            let env_shell = std::env::var("SHELL").unwrap_or_default();
            if !env_shell.trim().is_empty() {
                return env_shell;
            }
            if std::path::Path::new("/bin/zsh").is_file() {
                "/bin/zsh"
            } else {
                "/bin/bash"
            }
        }
    };
    if std::path::Path::new(candidate).is_file() {
        candidate.to_string()
    } else {
        "/bin/sh".into()
    }
}

/// POSIX single-quote: `'` → `'\''`.
#[cfg_attr(windows, allow(dead_code))]
pub fn quote_posix(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

/// How a command word gets quoted for a given shell.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(test), allow(dead_code))]
pub enum QuoteFlavor {
    /// `$SHELL -ilc` / `sh -ic` — single quotes, `'` → `'\''`.
    Posix,
    /// `cmd.exe /d /s /c` — balanced double quotes; `cmd` cannot escape a
    /// quote inside the command line, so embedded `"` is left as-is.
    WindowsCmd,
    /// `powershell -Command` — single quotes, `'` → `''`.
    Powershell,
}

/// Quote a command word only when it is path-like and contains whitespace.
///
/// Custom tools may be configured as a bare alias (`cursor-agent`, which the
/// shell must expand itself) or as an absolute path with spaces
/// (`/Applications/My App/bin/agent`, `C:\Program Files\Acme\agent.exe`).
/// Quoting every command would break aliases; quoting none breaks spaced paths.
/// The path test keeps the existing alias behaviour intact on both platforms.
pub fn quote_command_if_path(command: &str, flavor: QuoteFlavor) -> String {
    if !command.contains(char::is_whitespace) {
        return command.to_string();
    }
    if !looks_like_path(command) {
        // e.g. `go run ./cmd/agent` — a command *line*, not a single word.
        return command.to_string();
    }
    match flavor {
        QuoteFlavor::Posix => quote_posix(command),
        QuoteFlavor::Powershell => quote_powershell(command),
        QuoteFlavor::WindowsCmd => format!("\"{command}\""),
    }
}

/// A command that denotes a filesystem path rather than a shell word.
///
/// Covers POSIX absolute (`/…`), home-relative (`~/…`), and explicitly relative
/// (`./…`, `../…`) forms, plus Windows drive (`C:\…`, `C:/…`) and UNC
/// (`\\server\share`) paths. These are the forms a user pastes from Finder or
/// Explorer, and the only ones where quoting cannot change shell semantics.
fn looks_like_path(command: &str) -> bool {
    let c = command;
    if c.starts_with('/') || c.starts_with("~/") {
        return true;
    }
    if c.starts_with("./") || c.starts_with("../") {
        return true;
    }
    if c.starts_with("\\\\") {
        return true; // UNC \\server\share\...
    }
    // Windows drive path: `X:\...` or `X:/...`
    let bytes = c.as_bytes();
    bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'\\' || bytes[2] == b'/')
}

/// PowerShell single-quoted string: `'` → `''`.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn quote_powershell(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn win_prefers_cmd() {
        let lines = vec![r"C:\npm\claude".into(), r"C:\npm\claude.cmd".into()];
        assert_eq!(
            pick_win_executable(&lines).as_deref(),
            Some(r"C:\npm\claude.cmd")
        );
    }

    #[test]
    fn unix_first_line() {
        let lines = vec!["/opt/homebrew/bin/claude".into()];
        assert_eq!(
            pick_unix_executable(&lines).as_deref(),
            Some("/opt/homebrew/bin/claude")
        );
    }

    #[test]
    fn posix_quote_escapes_single_quotes() {
        assert_eq!(quote_posix("a'b"), "'a'\\''b'");
        assert_eq!(quote_posix("plain"), "'plain'");
    }

    #[test]
    fn powershell_quote_escapes_single_quotes() {
        assert_eq!(quote_powershell("a'b"), "'a''b'");
    }

    #[cfg(not(windows))]
    #[test]
    fn unix_shell_sends_command_without_echo() {
        let target = build_unix_hidden_shell(
            "claude",
            &["--continue".to_string()],
            ShellKind::Zsh,
        );
        assert!(target.file.ends_with("zsh") || target.file.ends_with("sh"));
        assert!(matches!(target.args[0].as_str(), "-ilc" | "-ic"));
        let line = &target.args[1];
        assert!(line.starts_with("claude "));
        assert!(line.contains("--continue"));
        assert!(!line.contains("exec"));
        assert!(!line.contains("/opt/homebrew/bin/claude"));
    }

    #[cfg(windows)]
    #[test]
    fn shell_mode_sends_command_not_resolved_path() {
        let tool = crate::cli_detect::ToolInfo {
            id: "opencode".into(),
            label: "OpenCode".into(),
            command: "opencode".into(),
            path: r"C:\Users\demo\AppData\Roaming\npm\opencode.cmd".into(),
            launch: crate::cli_detect::LaunchInfo {
                command: "opencode".into(),
                args: Vec::new(),
            },
            capabilities: Default::default(),
            custom: false,
        };
        let target = build_tool_target(&tool, ShellKind::Cmd, &[]);
        assert!(target.args[3].starts_with("opencode"));
        assert!(!target.args[3].contains("opencode.cmd"));
    }

    #[cfg(not(windows))]
    #[test]
    fn shell_mode_sends_command_not_resolved_path() {
        let tool = crate::cli_detect::ToolInfo {
            id: "opencode".into(),
            label: "OpenCode".into(),
            command: "opencode".into(),
            path: "/opt/homebrew/bin/opencode".into(),
            launch: crate::cli_detect::LaunchInfo {
                command: "opencode".into(),
                args: Vec::new(),
            },
            capabilities: Default::default(),
            custom: false,
        };
        let target = build_tool_target(&tool, ShellKind::Zsh, &[]);
        assert!(!target.args[1].contains("/opt/homebrew/bin/opencode"));
        assert!(target.args[1].starts_with("opencode"));
    }

    #[cfg(windows)]
    #[test]
    fn resolve_where_self_with_no_window_flag() {
        // Smoke: CREATE_NO_WINDOW must not break PATH resolve (where.exe → itself).
        let path = resolve_command("where").expect("where.exe should resolve on Windows");
        let lower = path.to_ascii_lowercase();
        assert!(
            lower.ends_with("where.exe") || lower.ends_with("\\where"),
            "unexpected where path: {path}"
        );
    }

    // ---- custom tool command quoting (Win + macOS) ----

    #[test]
    fn bare_alias_stays_unquoted() {
        // Aliases and shell functions must be expanded by the shell itself.
        for flavor in [
            QuoteFlavor::Posix,
            QuoteFlavor::WindowsCmd,
            QuoteFlavor::Powershell,
        ] {
            assert_eq!(
                quote_command_if_path("cursor-agent", flavor),
                "cursor-agent"
            );
            assert_eq!(quote_command_if_path("claude", flavor), "claude");
        }
    }

    #[test]
    fn command_line_without_path_stays_unquoted() {
        // `go run ./cmd/agent` is a whole command line, not one path word;
        // quoting it would try to execute a literal file with that name.
        for flavor in [QuoteFlavor::Posix, QuoteFlavor::WindowsCmd] {
            assert_eq!(
                quote_command_if_path("go run ./cmd/agent", flavor),
                "go run ./cmd/agent"
            );
        }
    }

    #[test]
    fn spaced_absolute_path_is_quoted_on_both_platforms() {
        let mac = "/Applications/My App/agent";
        assert_eq!(
            quote_command_if_path(mac, QuoteFlavor::Posix),
            "'/Applications/My App/agent'"
        );
        let win = r"C:\Program Files\Acme\agent.exe";
        assert_eq!(
            quote_command_if_path(win, QuoteFlavor::WindowsCmd),
            r#""C:\Program Files\Acme\agent.exe""#
        );
        assert_eq!(
            quote_command_if_path(win, QuoteFlavor::Powershell),
            r"'C:\Program Files\Acme\agent.exe'"
        );
    }

    #[test]
    fn spaced_path_forms_are_recognised() {
        for cmd in [
            "/Users/me/My Tools/agent",
            "~/My Tools/agent",
            "./My Tools/agent",
            "../My Tools/agent",
            r"C:\Program Files\Acme\agent.exe",
            "C:/Program Files/Acme/agent.exe",
            r"\\server\My Share\agent.exe",
        ] {
            assert!(
                quote_command_if_path(cmd, QuoteFlavor::Posix).starts_with(['\'', '"']),
                "expected quoting for {cmd}"
            );
        }
    }

    #[test]
    fn path_without_spaces_is_left_alone() {
        for cmd in [
            "/opt/homebrew/bin/agent",
            "/Applications/Agent.app/Contents/MacOS/agent",
            r"C:\tools\agent.exe",
            "./agent",
        ] {
            assert_eq!(quote_command_if_path(cmd, QuoteFlavor::Posix), cmd);
            assert_eq!(quote_command_if_path(cmd, QuoteFlavor::WindowsCmd), cmd);
        }
    }

    #[test]
    fn posix_quoting_survives_single_quote_in_path() {
        // `Shell's Tools` must not terminate the single-quoted string.
        let cmd = "/Users/me/Shell's Tools/agent";
        let quoted = quote_command_if_path(cmd, QuoteFlavor::Posix);
        assert_eq!(quoted, r"'/Users/me/Shell'\''s Tools/agent'");
    }

    #[cfg(not(windows))]
    #[test]
    fn unix_shell_quotes_spaced_command() {
        let target = build_unix_hidden_shell(
            "/Applications/My App/agent",
            &["--continue".to_string()],
            ShellKind::Zsh,
        );
        assert_eq!(target.args[0], "-ilc");
        assert_eq!(target.args[1], "'/Applications/My App/agent' '--continue'");
    }

    #[cfg(not(windows))]
    #[test]
    fn unix_shell_keeps_alias_unquoted() {
        let target = build_unix_hidden_shell("cursor-agent", &[], ShellKind::Zsh);
        assert_eq!(target.args[1], "cursor-agent");
    }

    #[cfg(windows)]
    #[test]
    fn windows_cmd_quotes_spaced_command() {
        let target = build_windows_hidden_shell(
            r"C:\Program Files\Acme\agent.exe",
            &["--continue".to_string()],
            ShellKind::Cmd,
        );
        assert_eq!(target.args[0], "/d");
        assert_eq!(target.args[3], r#""C:\Program Files\Acme\agent.exe" --continue"#);
    }

    #[cfg(windows)]
    #[test]
    fn windows_cmd_keeps_alias_unquoted() {
        let target = build_windows_hidden_shell("cursor-agent", &[], ShellKind::Cmd);
        assert_eq!(target.args[3], "cursor-agent");
    }
}

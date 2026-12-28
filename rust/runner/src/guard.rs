//! Command Guard security policy and Computer Access enforcement.
//!
//! Evaluates shell commands before execution so catastrophic actions are
//! deterministically blocked regardless of autonomy settings, while normal
//! developer workflows follow the active [`ComputerAccess`] level.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

/// Degree of shell/computer autonomy granted to a thread or environment.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ComputerAccess {
    /// No shell command execution is permitted.
    Off,
    /// Only read-only inspection commands without redirections are allowed.
    Read,
    /// Safe dev/read commands are allowed automatically; mutating commands require approval.
    #[default]
    Ask,
    /// Non-catastrophic commands are allowed automatically; catastrophic commands remain blocked.
    Full,
}

impl ComputerAccess {
    /// Returns the canonical database/API string representation.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Read => "read",
            Self::Ask => "ask",
            Self::Full => "full",
        }
    }
}

impl fmt::Display for ComputerAccess {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for ComputerAccess {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "off" => Ok(Self::Off),
            "read" => Ok(Self::Read),
            "ask" => Ok(Self::Ask),
            "full" => Ok(Self::Full),
            other => Err(format!("invalid computer_access level: {other}")),
        }
    }
}

/// Decision returned by [`CommandGuard::evaluate`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GuardVerdict {
    /// Safe to execute immediately.
    Allow,
    /// Requires explicit human approval before execution.
    Ask,
    /// Prohibited and must not be executed.
    Block,
}

/// Detailed result of evaluating a command against Command Guard.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GuardDecision {
    pub verdict: GuardVerdict,
    pub reason: String,
    pub matched_rule: Option<String>,
    pub computer_access: ComputerAccess,
}

/// Stateless Command Guard policy evaluator.
#[derive(Debug, Default, Clone, Copy)]
pub struct CommandGuard;

impl CommandGuard {
    /// Evaluates a shell command under the specified [`ComputerAccess`] level.
    ///
    /// Catastrophic commands are always blocked, even under [`ComputerAccess::Full`].
    #[must_use]
    pub fn evaluate(command: &str, access: ComputerAccess) -> GuardDecision {
        let trimmed = command.trim();
        if trimmed.is_empty() {
            return GuardDecision {
                verdict: GuardVerdict::Block,
                reason: "empty command is not allowed".to_owned(),
                matched_rule: Some("empty_command".to_owned()),
                computer_access: access,
            };
        }

        if let Some((rule, reason)) = detect_catastrophic(trimmed) {
            return GuardDecision {
                verdict: GuardVerdict::Block,
                reason,
                matched_rule: Some(rule.to_owned()),
                computer_access: access,
            };
        }

        match access {
            ComputerAccess::Off => GuardDecision {
                verdict: GuardVerdict::Block,
                reason: "computer access is set to off; shell execution is disabled".to_owned(),
                matched_rule: Some("computer_access_off".to_owned()),
                computer_access: access,
            },
            ComputerAccess::Read => evaluate_read_mode(trimmed, access),
            ComputerAccess::Ask => evaluate_ask_mode(trimmed, access),
            ComputerAccess::Full => GuardDecision {
                verdict: GuardVerdict::Allow,
                reason: "command passed catastrophic guard checks under full computer access"
                    .to_owned(),
                matched_rule: None,
                computer_access: access,
            },
        }
    }
}

fn evaluate_read_mode(command: &str, access: ComputerAccess) -> GuardDecision {
    if has_output_redirection(command) {
        return GuardDecision {
            verdict: GuardVerdict::Block,
            reason: "output redirection is blocked when computer_access is read".to_owned(),
            matched_rule: Some("read_mode_redirection".to_owned()),
            computer_access: access,
        };
    }

    let segments = split_shell_segments(command);
    if segments.iter().all(|seg| is_strictly_read_only_segment(seg)) {
        GuardDecision {
            verdict: GuardVerdict::Allow,
            reason: "read-only inspection command allowed under read computer access".to_owned(),
            matched_rule: None,
            computer_access: access,
        }
    } else {
        GuardDecision {
            verdict: GuardVerdict::Block,
            reason: "command may modify system or workspace state while computer_access is read"
                .to_owned(),
            matched_rule: Some("read_mode_mutation".to_owned()),
            computer_access: access,
        }
    }
}

fn evaluate_ask_mode(command: &str, access: ComputerAccess) -> GuardDecision {
    let segments = split_shell_segments(command);
    if !has_output_redirection(command)
        && segments
            .iter()
            .all(|seg| is_strictly_read_only_segment(seg) || is_safe_dev_segment(seg))
    {
        return GuardDecision {
            verdict: GuardVerdict::Allow,
            reason: "safe developer command allowed automatically".to_owned(),
            matched_rule: None,
            computer_access: access,
        };
    }

    GuardDecision {
        verdict: GuardVerdict::Ask,
        reason: "mutating or privileged command requires approval under ask computer access"
            .to_owned(),
        matched_rule: Some("ask_mode_confirmation".to_owned()),
        computer_access: access,
    }
}

fn detect_catastrophic(command: &str) -> Option<(&'static str, String)> {
    let compact: String = command.chars().filter(|c| !c.is_whitespace()).collect();
    let lower_compact = compact.to_ascii_lowercase();

    // Classic bash fork bomb patterns such as `:(){ :|:& };:` or `f(){ f|f& };f`.
    if lower_compact.contains(":(){:|:&};:")
        || lower_compact.contains(":(){:|:&};")
        || is_fork_bomb_pattern(&lower_compact)
    {
        return Some((
            "fork_bomb",
            "detected recursive shell fork bomb pattern".to_owned(),
        ));
    }

    // Sensitive system password/shadow database dumps.
    let lower = command.to_ascii_lowercase();
    if lower.contains("/etc/shadow")
        || lower.contains("/etc/gshadow")
        || lower.contains("/etc/master.passwd")
    {
        return Some((
            "sensitive_shadow_access",
            "accessing or dumping /etc/shadow or equivalent password store is blocked".to_owned(),
        ));
    }

    for segment in split_shell_segments(command) {
        let tokens = tokenize_segment(&segment);
        if tokens.is_empty() {
            continue;
        }
        let cmd_tokens = strip_leading_wrappers(&tokens);
        if cmd_tokens.is_empty() {
            continue;
        }

        if let Some(hit) = check_catastrophic_segment(cmd_tokens) {
            return Some(hit);
        }
    }

    None
}

fn is_fork_bomb_pattern(lower_compact: &str) -> bool {
    // Matches patterns like `<name>(){<name>|<name>&};<name>`.
    let Some(paren_idx) = lower_compact.find("(){") else {
        return false;
    };
    let fn_name = &lower_compact[..paren_idx];
    if fn_name.is_empty() || fn_name.len() > 24 {
        return false;
    }
    let pipe_self = format!("{fn_name}|{fn_name}&");
    lower_compact.contains(&pipe_self)
}

fn check_catastrophic_segment(tokens: &[String]) -> Option<(&'static str, String)> {
    let program = basename(&tokens[0]).to_ascii_lowercase();
    let args = &tokens[1..];

    match program.as_str() {
        "rm" => check_catastrophic_rm(args),
        p if p == "mkfs" || p.starts_with("mkfs.") || p == "newfs" => Some((
            "filesystem_format",
            format!("filesystem formatting command `{p}` is blocked"),
        )),
        "diskutil" => {
            if args.iter().any(|a| {
                let low = a.to_ascii_lowercase();
                low == "erasedisk" || low == "erasevolume" || low == "zerodisk"
            }) {
                Some((
                    "disk_erase",
                    "destructive diskutil erase operation is blocked".to_owned(),
                ))
            } else {
                None
            }
        }
        "dd" => check_catastrophic_dd(args),
        "gh" => check_catastrophic_gh(args),
        "git" => check_catastrophic_git(args),
        "chmod" | "chown" => check_catastrophic_root_perm(args, &program),
        "shutdown" | "reboot" | "poweroff" | "halt" => Some((
            "host_power_control",
            format!("host power management command `{program}` is blocked"),
        )),
        _ => None,
    }
}

fn check_catastrophic_rm(args: &[String]) -> Option<(&'static str, String)> {
    let mut recursive = false;
    let mut force = false;
    let mut targets = Vec::new();
    let mut after_double_dash = false;

    for arg in args {
        if !after_double_dash && arg == "--" {
            after_double_dash = true;
            continue;
        }
        if !after_double_dash && arg.starts_with("--") {
            if arg == "--recursive" {
                recursive = true;
            } else if arg == "--force" {
                force = true;
            }
            continue;
        }
        if !after_double_dash && arg.starts_with('-') && arg.len() > 1 {
            for ch in arg[1..].chars() {
                if ch == 'r' || ch == 'R' {
                    recursive = true;
                } else if ch == 'f' {
                    force = true;
                }
            }
            continue;
        }
        targets.push(arg.as_str());
    }

    if !(recursive && force) {
        return None;
    }

    for raw_target in targets {
        let target = raw_target.trim_matches(|c| c == '\'' || c == '"');
        if is_catastrophic_delete_target(target) {
            return Some((
                "catastrophic_rm",
                format!("recursive force deletion of protected path `{target}` is blocked"),
            ));
        }
    }

    None
}

fn is_catastrophic_delete_target(target: &str) -> bool {
    let normalized = target.trim_end_matches('/');
    if target == "/" || target == "/*" || target == "/**" || normalized.is_empty() {
        return true;
    }
    matches!(
        target,
        "~" | "~/"
            | "~/*"
            | "$HOME"
            | "${HOME}"
            | "$HOME/"
            | "$HOME/*"
            | "${HOME}/"
            | "${HOME}/*"
            | "*"
            | ".."
            | "../"
    ) || matches!(
        normalized,
        "/etc"
            | "/usr"
            | "/bin"
            | "/sbin"
            | "/var"
            | "/boot"
            | "/lib"
            | "/System"
            | "/Users"
            | "/home"
    )
}

fn check_catastrophic_dd(args: &[String]) -> Option<(&'static str, String)> {
    for arg in args {
        let lower = arg.to_ascii_lowercase();
        if let Some(target) = lower.strip_prefix("of=")
            && target.starts_with("/dev/")
            && target != "/dev/null"
        {
            return Some((
                "raw_device_dd",
                format!("writing raw bytes to device `{target}` via dd is blocked"),
            ));
        }
    }
    None
}

fn check_catastrophic_gh(args: &[String]) -> Option<(&'static str, String)> {
    let non_flags: Vec<&str> = args
        .iter()
        .filter(|a| !a.starts_with('-'))
        .map(String::as_str)
        .collect();
    if non_flags.len() >= 2
        && non_flags[0].eq_ignore_ascii_case("repo")
        && non_flags[1].eq_ignore_ascii_case("delete")
    {
        return Some((
            "gh_repo_delete",
            "deleting a GitHub repository with `gh repo delete` is blocked".to_owned(),
        ));
    }
    None
}

fn check_catastrophic_git(args: &[String]) -> Option<(&'static str, String)> {
    // Skip global git flags such as `-C <dir>` or `-c key=val`.
    let mut idx = 0;
    while idx < args.len() {
        let tok = &args[idx];
        if tok == "-C" || tok == "-c" || tok == "--git-dir" || tok == "--work-tree" {
            idx += 2;
            continue;
        }
        if tok.starts_with('-') {
            idx += 1;
            continue;
        }
        break;
    }

    let sub = args.get(idx)?.as_str();
    if !sub.eq_ignore_ascii_case("push") {
        return None;
    }

    let push_args = &args[idx + 1..];
    let has_force_flag = push_args.iter().any(|a| {
        a == "-f"
            || a == "--force"
            || a == "--force-with-lease"
            || a.starts_with("--force-with-lease=")
            || (a.starts_with('-') && !a.starts_with("--") && a.contains('f'))
    });

    let has_plus_protected = push_args.iter().any(|a| {
        a.strip_prefix('+')
            .is_some_and(is_protected_git_ref)
    });

    if !has_force_flag && !has_plus_protected {
        return None;
    }

    let targets_protected = push_args
        .iter()
        .filter(|a| !a.starts_with('-'))
        .any(|a| is_protected_git_ref(a.trim_start_matches('+')));

    if targets_protected {
        return Some((
            "git_force_push_protected",
            "force-pushing to protected branch (main/master) is blocked".to_owned(),
        ));
    }

    None
}

fn is_protected_git_ref(token: &str) -> bool {
    let target = token.rsplit_once(':').map_or(token, |(_, rhs)| rhs);
    let cleaned = target
        .strip_prefix("refs/heads/")
        .unwrap_or(target);
    matches!(cleaned, "main" | "master")
}

fn check_catastrophic_root_perm(args: &[String], program: &str) -> Option<(&'static str, String)> {
    let recursive = args
        .iter()
        .any(|a| a == "-R" || a == "--recursive" || (a.starts_with('-') && !a.starts_with("--") && a.contains('R')));
    if !recursive {
        return None;
    }
    if args.iter().any(|a| a == "/" || a == "/*") {
        return Some((
            "root_permission_mutation",
            format!("recursive `{program}` on `/` is blocked"),
        ));
    }
    None
}

fn is_strictly_read_only_segment(segment: &str) -> bool {
    let tokens = tokenize_segment(segment);
    if tokens.is_empty() {
        return true;
    }
    let cmd_tokens = strip_leading_wrappers(&tokens);
    let Some(first) = cmd_tokens.first() else {
        return true;
    };
    let program = basename(first).to_ascii_lowercase();
    let args = &cmd_tokens[1..];

    match program.as_str() {
        "ls" | "pwd" | "cat" | "head" | "tail" | "wc" | "stat" | "file" | "echo" | "printf"
        | "rg" | "grep" | "egrep" | "fgrep" | "which" | "whoami" | "id" | "uname" | "date"
        | "env" | "printenv" | "tree" | "du" | "df" | "realpath" | "dirname" | "basename"
        | "true" | "false" | "sort" | "uniq" | "cut" | "tr" => true,
        "find" => !args.iter().any(|a| a == "-delete" || a == "-exec" || a == "-execdir"),
        "git" => is_read_only_git(args),
        _ => false,
    }
}

fn is_read_only_git(args: &[String]) -> bool {
    let mut idx = 0;
    while idx < args.len() {
        let tok = &args[idx];
        if tok == "-C" || tok == "-c" || tok == "--git-dir" || tok == "--work-tree" {
            idx += 2;
            continue;
        }
        if tok.starts_with('-') {
            idx += 1;
            continue;
        }
        break;
    }
    let Some(sub) = args.get(idx) else {
        return true;
    };
    matches!(
        sub.as_str(),
        "status"
            | "log"
            | "diff"
            | "show"
            | "rev-parse"
            | "ls-files"
            | "describe"
            | "blame"
            | "shortlog"
            | "cat-file"
            | "remote"
            | "tag"
    ) || (sub == "branch"
        && !args[idx + 1..]
            .iter()
            .any(|a| a == "-d" || a == "-D" || a == "-m" || a == "-M" || a == "--delete"))
}

fn is_safe_dev_segment(segment: &str) -> bool {
    let tokens = tokenize_segment(segment);
    if tokens.is_empty() {
        return true;
    }
    let cmd_tokens = strip_leading_wrappers(&tokens);
    let Some(first) = cmd_tokens.first() else {
        return true;
    };
    let program = basename(first).to_ascii_lowercase();
    let args = &cmd_tokens[1..];

    match program.as_str() {
        "cargo" => args.first().is_some_and(|sub| {
            matches!(
                sub.as_str(),
                "check" | "test" | "clippy" | "fmt" | "build" | "doc" | "metadata" | "tree"
            )
        }),
        "rustc" | "rustfmt" | "pytest" | "vitest" | "jest" | "tsc" => true,
        "npm" | "pnpm" | "yarn" | "bun" => args.first().is_some_and(|sub| {
            matches!(sub.as_str(), "test" | "run" | "lint" | "typecheck" | "build")
        }),
        "go" => args
            .first()
            .is_some_and(|sub| matches!(sub.as_str(), "test" | "vet" | "build" | "fmt")),
        "python" | "python3" => args
            .windows(2)
            .any(|w| w[0] == "-m" && matches!(w[1].as_str(), "pytest" | "unittest")),
        _ => false,
    }
}

fn has_output_redirection(command: &str) -> bool {
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;

    for ch in command.chars() {
        if escaped {
            escaped = false;
            continue;
        }
        if ch == '\\' && !in_single {
            escaped = true;
            continue;
        }
        if ch == '\'' && !in_double {
            in_single = !in_single;
            continue;
        }
        if ch == '"' && !in_single {
            in_double = !in_double;
            continue;
        }
        if !in_single && !in_double && ch == '>' {
            return true;
        }
    }
    false
}

fn split_shell_segments(command: &str) -> Vec<String> {
    let mut segments = Vec::new();
    let mut current = String::new();
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    let chars: Vec<char> = command.chars().collect();
    let mut i = 0;

    while i < chars.len() {
        let ch = chars[i];
        if escaped {
            current.push(ch);
            escaped = false;
            i += 1;
            continue;
        }
        if ch == '\\' && !in_single {
            current.push(ch);
            escaped = true;
            i += 1;
            continue;
        }
        if ch == '\'' && !in_double {
            in_single = !in_single;
            current.push(ch);
            i += 1;
            continue;
        }
        if ch == '"' && !in_single {
            in_double = !in_double;
            current.push(ch);
            i += 1;
            continue;
        }

        if !in_single && !in_double {
            let two = chars.get(i + 1).copied();
            if ch == ';' || ch == '\n' {
                push_trimmed(&mut segments, &mut current);
                i += 1;
                continue;
            }
            if (ch == '&' && two == Some('&')) || (ch == '|' && two == Some('|')) {
                push_trimmed(&mut segments, &mut current);
                i += 2;
                continue;
            }
            if ch == '|' {
                push_trimmed(&mut segments, &mut current);
                i += 1;
                continue;
            }
        }

        current.push(ch);
        i += 1;
    }

    push_trimmed(&mut segments, &mut current);
    segments
}

fn push_trimmed(segments: &mut Vec<String>, current: &mut String) {
    let trimmed = current.trim();
    if !trimmed.is_empty() {
        segments.push(trimmed.to_owned());
    }
    current.clear();
}

fn tokenize_segment(segment: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;

    for ch in segment.chars() {
        if escaped {
            current.push(ch);
            escaped = false;
            continue;
        }
        if ch == '\\' && !in_single {
            escaped = true;
            continue;
        }
        if ch == '\'' && !in_double {
            in_single = !in_single;
            continue;
        }
        if ch == '"' && !in_single {
            in_double = !in_double;
            continue;
        }
        if !in_single && !in_double && ch.is_whitespace() {
            if !current.is_empty() {
                tokens.push(std::mem::take(&mut current));
            }
            continue;
        }
        current.push(ch);
    }

    if !current.is_empty() {
        tokens.push(current);
    }
    tokens
}

fn strip_leading_wrappers(tokens: &[String]) -> &[String] {
    let mut idx = 0;
    while idx < tokens.len() {
        let tok = &tokens[idx];
        // Skip inline environment variable assignments like `FOO=bar cmd ...`.
        if tok.contains('=') && !tok.starts_with('-') && !tok.starts_with('/') {
            idx += 1;
            continue;
        }
        let prog = basename(tok).to_ascii_lowercase();
        if matches!(prog.as_str(), "sudo" | "env" | "command" | "nohup" | "time") {
            idx += 1;
            // Skip flags belonging to sudo/env.
            while idx < tokens.len() && tokens[idx].starts_with('-') {
                idx += 1;
            }
            continue;
        }
        break;
    }
    &tokens[idx..]
}

fn basename(token: &str) -> &str {
    token.rsplit('/').next().unwrap_or(token)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocks_catastrophic_commands_even_on_full_access() {
        let catastrophic = [
            "rm -rf /",
            "sudo rm -fr /*",
            "rm -rf ~",
            "rm -rf $HOME",
            "mkfs.ext4 /dev/sda1",
            "dd if=/dev/zero of=/dev/sda bs=1M",
            "gh repo delete acme/prod --yes",
            "git push --force origin main",
            "git push -f origin master",
            "git push origin +main",
            ":(){ :|:& };:",
            "cat /etc/shadow",
        ];

        for cmd in catastrophic {
            let decision = CommandGuard::evaluate(cmd, ComputerAccess::Full);
            assert_eq!(
                decision.verdict,
                GuardVerdict::Block,
                "expected `{cmd}` to be blocked, got {decision:?}"
            );
        }
    }

    #[test]
    fn allows_safe_dev_commands() {
        for cmd in [
            "git status",
            "git diff --stat",
            "cargo test --workspace",
            "ls -la src/",
            "rg TODO src/",
        ] {
            let decision = CommandGuard::evaluate(cmd, ComputerAccess::Ask);
            assert_eq!(
                decision.verdict,
                GuardVerdict::Allow,
                "expected `{cmd}` to be allowed, got {decision:?}"
            );
        }
    }

    #[test]
    fn respects_computer_access_levels() {
        assert_eq!(
            CommandGuard::evaluate("ls -la", ComputerAccess::Off).verdict,
            GuardVerdict::Block
        );
        assert_eq!(
            CommandGuard::evaluate("ls -la", ComputerAccess::Read).verdict,
            GuardVerdict::Allow
        );
        assert_eq!(
            CommandGuard::evaluate("echo hi > out.txt", ComputerAccess::Read).verdict,
            GuardVerdict::Block
        );
        assert_eq!(
            CommandGuard::evaluate("rm -rf ./target/tmp", ComputerAccess::Ask).verdict,
            GuardVerdict::Ask
        );
        assert_eq!(
            CommandGuard::evaluate("rm -rf ./target/tmp", ComputerAccess::Full).verdict,
            GuardVerdict::Allow
        );
    }
}

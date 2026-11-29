//! Agent safety filter (port of `security.ts`).
//!
//! Redaction, dangerous-command screening and the permission decision table are
//! kept byte-for-byte compatible with the TypeScript implementation so the Rust
//! sidecar and the TS core agree on every verdict.

use once_cell::sync::Lazy;
use regex::Regex;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Risk {
    Read,
    Write,
    Exec,
    Network,
    Destructive,
}

impl Risk {
    pub fn name(self) -> &'static str {
        match self {
            Risk::Read => "read",
            Risk::Write => "write",
            Risk::Exec => "exec",
            Risk::Network => "network",
            Risk::Destructive => "destructive",
        }
    }

    pub fn parse(value: &str) -> Risk {
        match value {
            "write" => Risk::Write,
            "exec" => Risk::Exec,
            "network" => Risk::Network,
            "destructive" => Risk::Destructive,
            _ => Risk::Read,
        }
    }
}

pub fn risk_name(risk: Risk) -> &'static str {
    risk.name()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    Allow,
    Ask,
    Deny,
}

impl Decision {
    pub fn name(self) -> &'static str {
        match self {
            Decision::Allow => "allow",
            Decision::Ask => "ask",
            Decision::Deny => "deny",
        }
    }
}

/// (pattern, replacement) pairs applied in order, mirroring `SECRET_PATTERNS`.
static SECRET_PATTERNS: Lazy<Vec<(Regex, &'static str)>> = Lazy::new(|| {
    vec![
        (
            Regex::new(r"sk-[A-Za-z0-9._~+/-]{10,}={0,2}").unwrap(),
            "***redacted***",
        ),
        (
            Regex::new(r"(?i)(Bearer\s+)[A-Za-z0-9._~+/-]{10,}={0,2}").unwrap(),
            "$1***redacted***",
        ),
        (
            Regex::new(r#"(?i)(api[_-]?key["'\s:=]+)[A-Za-z0-9._~+/-]{8,}={0,2}"#)
                .unwrap(),
            "$1***redacted***",
        ),
        (
            Regex::new(r#"(?i)(x-api-key["'\s:=]+)[A-Za-z0-9._~+/-]{8,}={0,2}"#)
                .unwrap(),
            "$1***redacted***",
        ),
    ]
});

pub fn redact_secrets(value: &str) -> String {
    let mut out = value.to_string();
    for (pattern, replacement) in SECRET_PATTERNS.iter() {
        out = pattern.replace_all(&out, *replacement).into_owned();
    }
    out
}

/// (pattern, reason) pairs mirroring `DANGEROUS_COMMANDS`.
static DANGEROUS_COMMANDS: Lazy<Vec<(Regex, &'static str)>> = Lazy::new(|| {
    vec![
        (
            Regex::new(r"\brm\s+(-[a-zA-Z]*\s+)*-[a-zA-Z]*[rf][a-zA-Z]*\s+(/|~|\$HOME)(\s|$)")
                .unwrap(),
            "recursive delete of a root or home directory",
        ),
        (
            Regex::new(r"\brm\s+-rf\s+(\*|\.\s*$)").unwrap(),
            "recursive delete of the current directory",
        ),
        (
            Regex::new(r"\bmkfs(\.\w+)?\b").unwrap(),
            "filesystem format",
        ),
        (
            Regex::new(r"\bdd\b[^\n]*\bof=/dev/").unwrap(),
            "raw device write",
        ),
        (
            Regex::new(r">\s*/dev/(sd|nvme|disk)").unwrap(),
            "raw device write",
        ),
        (
            Regex::new(r":\(\)\s*\{\s*:\|:&\s*\}\s*;").unwrap(),
            "fork bomb",
        ),
        (
            Regex::new(r"\bchmod\s+-R\s+777\s+/(\s|$)").unwrap(),
            "permission change on root",
        ),
        (
            Regex::new(r"\b(shutdown|reboot|halt|poweroff)\b").unwrap(),
            "host power operation",
        ),
        (
            Regex::new(r"\bgit\s+push\b[^\n]*(--force|-f)\b").unwrap(),
            "force push",
        ),
        (
            Regex::new(r"\bgit\s+reset\s+--hard\b").unwrap(),
            "hard reset (discards local changes)",
        ),
        (
            Regex::new(r"\bgit\s+clean\s+-[a-zA-Z]*f").unwrap(),
            "removes untracked files",
        ),
        (
            Regex::new(r"\b(curl|wget)\b[^\n]*\|\s*(sudo\s+)?(ba)?sh\b").unwrap(),
            "piping remote content into a shell",
        ),
        (
            Regex::new(r"\bsudo\b").unwrap(),
            "privilege escalation",
        ),
        (
            Regex::new(r"\bnpm\s+publish\b|\byarn\s+publish\b|\bpnpm\s+publish\b")
                .unwrap(),
            "package publish",
        ),
        (
            Regex::new(r"\bhistory\s+-c\b").unwrap(),
            "destroys shell history",
        ),
    ]
});

pub fn dangerous_command(command: &str) -> (bool, String) {
    for (pattern, reason) in DANGEROUS_COMMANDS.iter() {
        if pattern.is_match(command) {
            return (true, (*reason).to_string());
        }
    }
    (false, String::new())
}

#[derive(Debug, Clone)]
pub struct PermissionVerdict {
    pub decision: Decision,
    pub reason: String,
}

/// Port of `decidePermission`.
pub fn decide_permission(
    permission_mode: &str,
    risk: Risk,
    outside_workspace: bool,
    command: &str,
) -> PermissionVerdict {
    if permission_mode == "unrestricted" {
        return PermissionVerdict {
            decision: Decision::Allow,
            reason: "unrestricted: full access".to_string(),
        };
    }
    let label = permission_mode;
    if risk == Risk::Destructive {
        if permission_mode == "terminal-approval" || permission_mode == "elevated" {
            return PermissionVerdict {
                decision: Decision::Ask,
                reason: format!("{label}: destructive operation requires confirmation"),
            };
        }
        return PermissionVerdict {
            decision: Decision::Deny,
            reason: format!("{label}: destructive operations are not permitted"),
        };
    }
    if outside_workspace {
        if permission_mode == "elevated" || permission_mode == "terminal-approval" {
            return PermissionVerdict {
                decision: Decision::Ask,
                reason: format!("{label}: target is outside the workspace"),
            };
        }
        return PermissionVerdict {
            decision: Decision::Deny,
            reason: format!("{label}: target is outside the workspace"),
        };
    }
    if !command.is_empty() {
        let (dangerous, reason) = dangerous_command(command);
        if dangerous {
            if permission_mode == "read-only" || permission_mode == "workspace-write" {
                return PermissionVerdict {
                    decision: Decision::Deny,
                    reason: format!("{label}: blocked command ({reason})"),
                };
            }
            return PermissionVerdict {
                decision: Decision::Ask,
                reason: format!("{label}: dangerous command ({reason})"),
            };
        }
    }
    match risk {
        Risk::Read => PermissionVerdict {
            decision: Decision::Allow,
            reason: format!("{label}: read access"),
        },
        Risk::Write => {
            if permission_mode == "read-only" {
                PermissionVerdict {
                    decision: Decision::Deny,
                    reason: format!("{label}: write access denied"),
                }
            } else {
                PermissionVerdict {
                    decision: Decision::Allow,
                    reason: format!("{label}: workspace write"),
                }
            }
        }
        Risk::Exec | Risk::Network => PermissionVerdict {
            decision: Decision::Ask,
            reason: format!("{label}: execution requires approval"),
        },
        Risk::Destructive => PermissionVerdict {
            decision: Decision::Deny,
            reason: format!("{label}: unknown risk"),
        },
    }
}
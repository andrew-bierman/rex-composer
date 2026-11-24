//! What the composer knows about the pane it writes to.
//!
//! Input is the reply of the terminal block method `process` and `modes`
//! (Rex docs, "Terminal block methods"; shapes confirmed against Rex
//! 0.1.0-preview.22, see docs/DESIGN.md). Everything here is pure so it can be
//! unit tested against JSON fixtures.

use serde::Deserialize;

#[derive(Debug, Clone, Default, Deserialize)]
pub struct Proc {
    pub name: Option<String>,
    pub argv0: Option<String>,
    /// Set by Rex for interpreters (`node /path/to/cli.js` gives the script).
    pub script: Option<String>,
    pub cwd: Option<String>,
}

/// Reply of the `process` terminal block method.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct ProcessReply {
    pub child: Option<Proc>,
    pub foreground: Option<Proc>,
    pub home: Option<String>,
}

/// Reply of the `modes` terminal block method. Observed shape (Rex
/// 0.1.0-preview.22): `{"screen":"primary","modes":[{"name":"bracketed_paste",
/// "number":2004,"set":true}, ...]}`. Anything missing reads as "off", which
/// errs toward asking for confirmation.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(from = "ModesReply")]
pub struct Modes {
    pub bracketed_paste: bool,
}

#[derive(Deserialize)]
struct ModesReply {
    #[serde(default)]
    modes: Vec<ModeEntry>,
}

#[derive(Deserialize)]
struct ModeEntry {
    name: String,
    #[serde(default)]
    set: bool,
}

impl From<ModesReply> for Modes {
    fn from(r: ModesReply) -> Self {
        Modes { bracketed_paste: r.modes.iter().any(|m| m.name == "bracketed_paste" && m.set) }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Kind {
    Shell,
    /// A coding agent, with the matched name (claude, codex, ...).
    Agent(String),
    Other,
    /// `process` failed or returned nothing usable.
    Unknown,
}

#[derive(Debug, Clone)]
pub struct TargetInfo {
    pub kind: Kind,
    /// Foreground process name for display.
    pub name: String,
    pub cwd: Option<String>,
    pub home: Option<String>,
}

impl TargetInfo {
    pub fn unknown() -> Self {
        Self { kind: Kind::Unknown, name: "?".into(), cwd: None, home: None }
    }

    /// cwd with the home directory shortened to `~`.
    pub fn display_cwd(&self) -> String {
        let Some(cwd) = &self.cwd else { return "?".into() };
        match &self.home {
            Some(h) if cwd == h => "~".into(),
            Some(h) if cwd.starts_with(&format!("{h}/")) => format!("~{}", &cwd[h.len()..]),
            _ => cwd.clone(),
        }
    }
}

const SHELLS: &[&str] = &["bash", "zsh", "fish", "sh", "dash", "ksh", "nu", "xonsh", "elvish"];
/// Matched against path-ish tokens of name, argv0 and script.
pub const DEFAULT_AGENTS: &[&str] = &["claude", "codex", "gemini", "opencode"];

fn tokens(s: &str) -> impl Iterator<Item = String> + '_ {
    s.split(|c: char| !c.is_ascii_alphanumeric()).filter(|t| !t.is_empty()).map(str::to_lowercase)
}

fn match_agent(p: &Proc, agents: &[String]) -> Option<String> {
    for field in [&p.name, &p.argv0, &p.script].into_iter().flatten() {
        for t in tokens(field) {
            if let Some(a) = agents.iter().find(|a| **a == t) {
                return Some(a.clone());
            }
        }
    }
    None
}

/// Classify the target. A foreground that is a shell without a script is a
/// shell prompt; an agent match wins over everything else because agents are
/// often `node` or `bun` running a script.
pub fn classify(reply: &ProcessReply, agents: &[String]) -> TargetInfo {
    let fg = reply.foreground.as_ref().or(reply.child.as_ref());
    let Some(fg) = fg else { return TargetInfo::unknown() };
    let name = fg.name.clone().unwrap_or_else(|| "?".into());
    let kind = if let Some(a) = match_agent(fg, agents) {
        Kind::Agent(a)
    } else if SHELLS.contains(&name.as_str()) && fg.script.is_none() {
        Kind::Shell
    } else {
        Kind::Other
    };
    let cwd = fg.cwd.clone().or_else(|| reply.child.as_ref().and_then(|c| c.cwd.clone()));
    TargetInfo { kind, name, cwd, home: reply.home.clone() }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn agents() -> Vec<String> {
        DEFAULT_AGENTS.iter().map(|s| s.to_string()).collect()
    }
    fn parse(s: &str) -> ProcessReply {
        serde_json::from_str(s).unwrap()
    }

    #[test]
    fn bash_prompt_is_shell() {
        let r = parse(include_str!("../tests/fixtures/process_bash.json"));
        let t = classify(&r, &agents());
        assert_eq!(t.kind, Kind::Shell);
        assert_eq!(t.display_cwd(), "~/Code/demo");
    }

    #[test]
    fn sleep_is_other() {
        let r = parse(include_str!("../tests/fixtures/process_sleep.json"));
        assert_eq!(classify(&r, &agents()).kind, Kind::Other);
    }

    #[test]
    fn node_script_claude_is_agent() {
        let r = parse(include_str!("../tests/fixtures/process_claude_node.json"));
        assert_eq!(classify(&r, &agents()).kind, Kind::Agent("claude".into()));
    }

    #[test]
    fn bash_running_script_is_not_a_prompt() {
        let r = parse(r#"{"foreground":{"name":"bash","script":"/x/deploy.sh","cwd":"/x"}}"#);
        assert_eq!(classify(&r, &agents()).kind, Kind::Other);
    }

    #[test]
    fn modes_reads_bracketed_paste_from_the_modes_list() {
        let on: Modes = serde_json::from_str(include_str!("../tests/fixtures/modes_bracketed_on.json")).unwrap();
        assert!(on.bracketed_paste);
        let off: Modes = serde_json::from_str(include_str!("../tests/fixtures/modes_bracketed_off.json")).unwrap();
        assert!(!off.bracketed_paste);
        let none: Modes = serde_json::from_str("{}").unwrap();
        assert!(!none.bracketed_paste, "unknown means off, so the sender asks first");
    }

    #[test]
    fn empty_reply_is_unknown() {
        assert_eq!(classify(&parse("{}"), &agents()).kind, Kind::Unknown);
    }

    #[test]
    fn falls_back_to_child_cwd() {
        let r = parse(r#"{"child":{"name":"bash","cwd":"/a"},"foreground":{"name":"bash"}}"#);
        assert_eq!(classify(&r, &agents()).cwd.as_deref(), Some("/a"));
    }
}

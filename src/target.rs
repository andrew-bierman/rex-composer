//! What the composer knows about the pane it writes to.
//!
//! Input is the reply of the terminal block method `process` and `modes`
//! (Rex docs, "Terminal block methods"; shapes confirmed against Rex
//! 0.1.0-preview.22, see docs/DESIGN.md). Everything here is pure so it can be
//! unit tested against JSON fixtures.

use serde::Deserialize;

#[derive(Debug, Clone, Default, Deserialize)]
pub struct Proc {
    /// Only compared, never read as a number, so any JSON type is accepted.
    pub pid: Option<serde_json::Value>,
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
    /// The foreground shell is not the pane's own shell but one that shell
    /// started. With bracketed paste off that is usually a script waiting on
    /// `read`, not a prompt. OBSERVED on Rex 1.0.1 (API 31), Linux: `process`
    /// gives no `script` for `sh deploy.sh`, `bash -c ...` or a `#!/bin/sh`
    /// file, so the foreground looks exactly like a prompt's.
    pub subshell: bool,
}

impl TargetInfo {
    pub fn unknown() -> Self {
        Self { kind: Kind::Unknown, name: "?".into(), cwd: None, home: None, subshell: false }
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
/// Matched exactly against the executable's file stem (see `match_agent`).
pub const DEFAULT_AGENTS: &[&str] = &["claude", "codex", "gemini", "opencode"];

const JS_RUNTIMES: &[&str] = &["node", "bun", "deno"];

fn basename(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// File name without its last extension, lowercased: `/x/Claude.exe` -> `claude`.
fn stem(path: &str) -> String {
    let base = basename(path).to_lowercase();
    match base.rsplit_once('.') {
        Some((s, _)) if !s.is_empty() => s.to_string(),
        _ => base,
    }
}

fn is_shell(p: &Proc) -> bool {
    p.name.as_deref().is_some_and(|name| SHELLS.contains(&stem(name.trim_start_matches('-')).as_str()))
}

/// An installed npm package directory for the agent, such as
/// `.../node_modules/@anthropic-ai/claude-code/cli.js` or `.../gemini-cli/...`.
fn in_agent_package(script: &str, agent: &str) -> bool {
    let parts: Vec<&str> = script.split('/').collect();
    let Some(i) = parts.iter().rposition(|p| *p == "node_modules") else { return false };
    // Directories between `node_modules` and the file. None when the path ends
    // at `node_modules` itself: the range would run backwards.
    let dirs = parts.get(i + 1..parts.len() - 1).unwrap_or_default();
    dirs.iter().any(|dir| {
        let d = dir.to_lowercase();
        d == agent || d == format!("{agent}-code") || d == format!("{agent}-cli")
    })
}

/// Exact matching only: a lookalike such as `claude-deploy.sh`,
/// `gemini_test.py` or `~/opencode-notes/x.js` must not count as an agent,
/// because an agent match relaxes confirmation for multi-line sends.
fn match_agent(p: &Proc, agents: &[String]) -> Option<String> {
    let by_exe = [&p.name, &p.argv0].into_iter().flatten().map(|f| stem(f));
    for t in by_exe {
        if let Some(a) = agents.iter().find(|a| **a == t) {
            return Some(a.clone());
        }
    }
    // Agents shipped as JS run as `node <script>`; only trust the script when
    // the interpreter is a JS runtime.
    let interp = p.name.as_deref().map(stem).or_else(|| p.argv0.as_deref().map(stem))?;
    if !JS_RUNTIMES.contains(&interp.as_str()) {
        return None;
    }
    let script = p.script.as_deref()?;
    let s = stem(script);
    agents.iter().find(|a| **a == s || in_agent_package(script, a)).cloned()
}

/// True when the foreground (or child) process is a rex-composer itself, so a
/// composer never types into another composer's editor.
pub fn is_composer(reply: &ProcessReply) -> bool {
    // The same names the Lua plugin refuses. Linux cuts process names to 15
    // bytes, hence "rex-composer-pi".
    const NAMES: [&str; 3] = ["rex-composer", "rex-composer-pixel", "rex-composer-pi"];
    [reply.foreground.as_ref(), reply.child.as_ref()].into_iter().flatten().any(|p| {
        [&p.name, &p.argv0].into_iter().flatten().any(|f| NAMES.contains(&stem(f.trim_start_matches('-')).as_str()))
    })
}

/// Classify the target. A shell running a script is never a prompt and never
/// an agent; otherwise an exact agent match wins, then a bare shell is a
/// prompt.
pub fn classify(reply: &ProcessReply, agents: &[String]) -> TargetInfo {
    let fg = reply.foreground.as_ref().or(reply.child.as_ref());
    let Some(fg) = fg else { return TargetInfo::unknown() };
    let name = fg.name.clone().unwrap_or_else(|| "?".into());
    let shell = is_shell(fg);
    // Under macOS `login` the pane's child is not a shell, so its login shell
    // does not count as started by another one.
    let subshell = shell
        && reply.child.as_ref().is_some_and(|c| is_shell(c) && c.pid.is_some() && fg.pid.is_some() && c.pid != fg.pid);
    let kind = if shell {
        if fg.script.is_none() { Kind::Shell } else { Kind::Other }
    } else if let Some(a) = match_agent(fg, agents) {
        Kind::Agent(a)
    } else {
        Kind::Other
    };
    let cwd = fg.cwd.clone().or_else(|| reply.child.as_ref().and_then(|c| c.cwd.clone()));
    TargetInfo { kind, name, cwd, home: reply.home.clone(), subshell }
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

    fn agent_kind(json: &str) -> Kind {
        classify(&parse(json), &agents()).kind
    }

    #[test]
    fn native_agent_binary_is_agent() {
        assert_eq!(agent_kind(r#"{"foreground":{"name":"claude","argv0":"claude"}}"#), Kind::Agent("claude".into()));
        assert_eq!(
            agent_kind(r#"{"foreground":{"name":"x","argv0":"/opt/bin/Codex.exe"}}"#),
            Kind::Agent("codex".into())
        );
    }

    #[test]
    fn lookalike_names_are_not_agents() {
        for j in [
            r#"{"foreground":{"name":"bash","script":"/x/claude-deploy.sh"}}"#,
            r#"{"foreground":{"name":"bash","script":"/x/claude.sh"}}"#,
            r#"{"foreground":{"name":"python3","script":"/x/gemini_test.py"}}"#,
            r#"{"foreground":{"name":"python3","script":"/x/gemini.py"}}"#,
            r#"{"foreground":{"name":"node","script":"/home/u/opencode-notes/x.js"}}"#,
            r#"{"foreground":{"name":"node","script":"/home/u/claudette.js"}}"#,
            r#"{"foreground":{"name":"claude-helper","argv0":"claude-helper"}}"#,
            r#"{"foreground":{"name":"vim","argv0":"vim","script":"/home/u/claude/notes.md"}}"#,
        ] {
            assert_eq!(agent_kind(j), Kind::Other, "{j}");
        }
    }

    #[test]
    fn shell_running_agent_named_script_stays_other() {
        assert_eq!(agent_kind(r#"{"foreground":{"name":"bash","argv0":"claude","script":"/x/claude"}}"#), Kind::Other);
    }

    #[test]
    fn node_runs_agent_by_script_stem_or_package_dir() {
        assert_eq!(
            agent_kind(r#"{"foreground":{"name":"node","script":"/usr/lib/node_modules/gemini-cli/bin/run.js"}}"#),
            Kind::Agent("gemini".into())
        );
        assert_eq!(
            agent_kind(r#"{"foreground":{"name":"bun","script":"/x/claude.js"}}"#),
            Kind::Agent("claude".into())
        );
    }

    #[test]
    fn a_script_path_that_ends_at_node_modules_is_not_an_agent() {
        // Used to panic: the package-directory range ran backwards.
        for script in ["node_modules", "/srv/app/node_modules", "/srv/node_modules/", "/"] {
            let j = format!(r#"{{"foreground":{{"name":"node","script":"{script}"}}}}"#);
            assert_eq!(agent_kind(&j), Kind::Other, "{script}");
        }
        assert_eq!(
            agent_kind(r#"{"foreground":{"name":"node","script":"/srv/node_modules/claude/cli.js"}}"#),
            Kind::Agent("claude".into())
        );
    }

    #[test]
    fn a_shell_started_by_the_panes_shell_is_marked() {
        // Shapes as Rex 1.0.1 (API 31) returned them on Linux, trimmed.
        let prompt = r#"{"child":{"pid":7,"name":"bash","argv0":"/usr/bin/bash"},"foreground":{"pid":7,"name":"bash","argv0":"/usr/bin/bash"}}"#;
        let sh_script = r#"{"child":{"pid":7,"name":"bash","argv0":"/usr/bin/bash"},"foreground":{"pid":9,"name":"bash","invoked_path":"/usr/bin/sh","argv0":"sh"},"ancestors":[{"pid":7,"name":"bash"}]}"#;
        let shebang = r#"{"child":{"pid":7,"name":"bash"},"foreground":{"pid":9,"name":"bash","path":"/usr/bin/bash","argv0":"/bin/sh"}}"#;
        let under_login = r#"{"child":{"pid":7,"name":"login"},"foreground":{"pid":9,"name":"zsh","argv0":"-zsh"}}"#;
        let no_pids = r#"{"child":{"name":"bash"},"foreground":{"name":"bash"}}"#;
        let sleep = r#"{"child":{"pid":7,"name":"bash"},"foreground":{"pid":9,"name":"sleep"}}"#;
        for (json, subshell) in [
            (prompt, false),
            (sh_script, true),
            (shebang, true),
            (under_login, false),
            (no_pids, false),
            (sleep, false),
        ] {
            let t = classify(&parse(json), &agents());
            assert_eq!(t.subshell, subshell, "{json}");
            assert_eq!(t.kind == Kind::Shell, json != sleep, "{json}");
        }
        assert!(!classify(&parse(r#"{"foreground":{"pid":"9","name":"bash"}}"#), &agents()).subshell);
    }

    #[test]
    fn detects_a_composer_target() {
        assert!(is_composer(&parse(
            r#"{"foreground":{"name":"rex-composer","argv0":"/home/u/.local/bin/rex-composer"}}"#
        )));
        assert!(is_composer(&parse(r#"{"foreground":{"name":"?","argv0":"rex-composer"}}"#)));
        // The PixelGUI host, also as Linux cuts its name to 15 bytes.
        assert!(is_composer(&parse(r#"{"foreground":{"name":"?","argv0":"/x/rex-composer-pixel"}}"#)));
        assert!(is_composer(&parse(r#"{"foreground":{"name":"rex-composer-pi"}}"#)));
        assert!(!is_composer(&parse(r#"{"foreground":{"name":"rex-composer-helper"}}"#)));
        assert!(!is_composer(&parse(r#"{"foreground":{"name":"bash","argv0":"-bash"}}"#)));
        assert!(!is_composer(&parse(r#"{"foreground":{"name":"vim","script":"/x/rex-composer.md"}}"#)));
        assert!(!is_composer(&parse("{}")));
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

    #[test]
    fn login_shell_name_with_leading_dash_or_path_is_still_shell() {
        for name in ["-zsh", "-bash", "/bin/zsh", "fish"] {
            let r = parse(&format!(r#"{{"foreground":{{"name":"{name}"}}}}"#));
            assert_eq!(classify(&r, &agents()).kind, Kind::Shell, "for {name}");
        }
        let script = parse(r#"{"foreground":{"name":"-zsh","script":"/tmp/foo.sh"}}"#);
        assert_eq!(classify(&script, &agents()).kind, Kind::Other);
    }
}

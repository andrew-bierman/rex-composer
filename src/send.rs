//! Deciding whether a send needs confirmation, and performing it.
//!
//! Observations behind this (docs/DESIGN.md, "Spike findings"; seen on Rex
//! 0.1.0-preview.22, NOT in the Rex docs): `rex send` does not bracket text, so a
//! raw newline is Enter; a `paste` event lets the server choose bracketed or raw
//! encoding. When the target has bracketed paste off, newlines become Enter and
//! each line would run on its own. The non-bracketed path was never verified
//! end to end.

use crate::rex::Rex;
use crate::target::{Kind, Modes, TargetInfo};
use clap::ValueEnum;
use std::{thread, time::Duration};

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum ConfirmMode {
    /// Confirm any send to a target that is not a shell or known agent (or
    /// whose process could not be read), and multi-line sends when the target
    /// has bracketed paste off.
    Auto,
    Always,
    Never,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    pub text: String,
    pub enter: bool,
    /// Why the user must confirm, if they must.
    pub confirm: Option<String>,
}

/// Normalize line endings and drop trailing blank space. None when empty.
pub fn normalize(text: &str) -> Option<String> {
    let t = text.replace("\r\n", "\n").replace('\r', "\n");
    let t = t.trim_end().to_string();
    (!t.trim().is_empty()).then_some(t)
}

pub fn plan(text: &str, target: &TargetInfo, modes: &Modes, mode: ConfirmMode, enter: bool) -> Option<Plan> {
    let text = normalize(text)?;
    let multiline = text.contains('\n');
    let unsure_target = || match &target.kind {
        Kind::Shell | Kind::Agent(_) => None,
        Kind::Other => Some(format!("`{}` is not a shell or a known agent", target.name)),
        Kind::Unknown => Some("could not tell what is running in the target".to_string()),
    };
    let confirm = match mode {
        ConfirmMode::Never => None,
        ConfirmMode::Always => Some("confirm each send (--confirm always)".to_string()),
        // Even one line is risky for an unrecognised target: it may be vim,
        // a password prompt or a REPL, and Enter is pressed for the user.
        ConfirmMode::Auto if !multiline => unsure_target(),
        ConfirmMode::Auto if !modes.bracketed_paste => {
            Some("target has bracketed paste off: every newline will run as Enter".to_string())
        }
        ConfirmMode::Auto => unsure_target(),
    };
    Some(Plan { text, enter, confirm })
}

/// Which half of a send failed. After `Enter`, the text is already in the
/// target, so a retry must press Enter only and never paste again.
#[derive(Debug)]
pub enum SendError {
    Paste(anyhow::Error),
    Enter(anyhow::Error),
}

pub fn execute(rex: &dyn Rex, plan: &Plan, enter_delay: Duration) -> Result<(), SendError> {
    rex.paste(&plan.text).map_err(SendError::Paste)?;
    if plan.enter {
        // Give TUIs that fold pastes (such as agent prompts) a moment to settle.
        thread::sleep(enter_delay);
        rex.press_enter().map_err(SendError::Enter)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(kind: Kind) -> TargetInfo {
        TargetInfo { kind, name: "proc".into(), cwd: None, home: None }
    }
    fn modes(bp: bool) -> Modes {
        Modes { bracketed_paste: bp }
    }

    #[test]
    fn normalize_trims_and_rejects_empty() {
        assert_eq!(normalize("a\r\nb\n\n  "), Some("a\nb".into()));
        assert_eq!(normalize(" \n "), None);
    }

    #[test]
    fn single_line_to_shell_or_agent_is_silent_in_auto() {
        for k in [Kind::Shell, Kind::Agent("claude".into())] {
            assert!(plan("ls", &t(k), &modes(false), ConfirmMode::Auto, true).unwrap().confirm.is_none());
        }
    }

    #[test]
    fn single_line_to_other_or_unknown_confirms_in_auto() {
        for k in [Kind::Other, Kind::Unknown] {
            assert!(plan("ls", &t(k), &modes(true), ConfirmMode::Auto, true).unwrap().confirm.is_some());
        }
    }

    #[test]
    fn multiline_to_shell_with_bracketed_paste_is_silent() {
        assert!(plan("a\nb", &t(Kind::Shell), &modes(true), ConfirmMode::Auto, true).unwrap().confirm.is_none());
    }

    #[test]
    fn multiline_to_agent_is_silent_only_with_bracketed_paste() {
        let agent = t(Kind::Agent("claude".into()));
        assert!(plan("a\nb", &agent, &modes(true), ConfirmMode::Auto, true).unwrap().confirm.is_none());
        assert!(plan("a\nb", &agent, &modes(false), ConfirmMode::Auto, true).unwrap().confirm.is_some());
    }

    #[test]
    fn multiline_to_other_or_unknown_confirms() {
        assert!(plan("a\nb", &t(Kind::Other), &modes(true), ConfirmMode::Auto, true).unwrap().confirm.is_some());
        assert!(plan("a\nb", &t(Kind::Unknown), &modes(true), ConfirmMode::Auto, true).unwrap().confirm.is_some());
    }

    #[test]
    fn confirm_modes_override() {
        assert!(plan("a", &t(Kind::Shell), &modes(true), ConfirmMode::Always, true).unwrap().confirm.is_some());
        assert!(plan("a\nb", &t(Kind::Other), &modes(false), ConfirmMode::Never, true).unwrap().confirm.is_none());
    }
}

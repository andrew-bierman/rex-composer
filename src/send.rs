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
use std::borrow::Cow;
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
    /// Control characters removed from the text (see `sanitize`).
    pub stripped: usize,
}

/// Remove ESC and every other C0 control character except `\n` and `\t`, plus
/// DEL and C1 controls. An embedded `ESC[201~` would otherwise end the target's
/// bracketed paste early and let the rest arrive as typed input. Expects
/// line endings already normalized. Returns the clean text and the count removed.
pub fn sanitize(text: &str) -> (String, usize) {
    let is_kept = |c: char| c == '\n' || c == '\t' || !c.is_control();
    if text.chars().all(is_kept) {
        return (text.to_owned(), 0);
    }
    let mut removed = 0;
    let mut clean = String::with_capacity(text.len());
    for c in text.chars() {
        if is_kept(c) {
            clean.push(c);
        } else {
            removed += 1;
        }
    }
    (clean, removed)
}

/// Normalize line endings and drop trailing blank space. None when empty.
pub fn normalize(text: &str) -> Option<String> {
    let t: Cow<'_, str> = if !text.contains('\r') {
        Cow::Borrowed(text)
    } else {
        let mut out = String::with_capacity(text.len());
        let mut chars = text.chars().peekable();
        while let Some(c) = chars.next() {
            if c == '\r' {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                out.push('\n');
            } else {
                out.push(c);
            }
        }
        Cow::Owned(out)
    };
    let kept = t.trim_end();
    if kept.is_empty() {
        return None;
    }
    // `dir\ ` ends in an escaped space; without the space, the backslash would
    // escape the Enter instead.
    let escapes = kept.len() - kept.trim_end_matches('\\').len();
    if escapes % 2 == 1 && t[kept.len()..].starts_with(' ') {
        let mut out = String::with_capacity(kept.len() + 1);
        out.push_str(kept);
        out.push(' ');
        Some(out)
    } else {
        Some(kept.to_owned())
    }
}

/// Whether a confirmation given for `asked` still covers the target. The
/// question may have been open for a while: a password meant for `sudo` must
/// not reach the shell that replaced it.
pub fn same_target(asked: &TargetInfo, now: &TargetInfo) -> bool {
    asked.kind == now.kind && asked.name == now.name
}

pub fn plan(text: &str, target: &TargetInfo, modes: &Modes, mode: ConfirmMode, enter: bool) -> Option<Plan> {
    let (text, stripped) = sanitize(&normalize(text)?);
    // Stripping can leave nothing, or leave a stray "[201~" that is now inert text.
    let text = normalize(&text)?;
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
        ConfirmMode::Auto if !modes.bracketed_paste && !multiline && text.contains('\t') => {
            Some("target has bracketed paste off: a tab may trigger completion".to_string())
        }
        // A shell started by the pane's shell, with bracketed paste off, is most
        // often a script on `read` ("Really delete? "): Enter would answer it.
        ConfirmMode::Auto if !multiline && target.subshell && !modes.bracketed_paste => {
            Some("a script may be waiting for input here, not a prompt (bracketed paste is off)".to_string())
        }
        ConfirmMode::Auto if !multiline => unsure_target(),
        ConfirmMode::Auto if !modes.bracketed_paste => {
            Some("target has bracketed paste off: every newline will run as Enter".to_string())
        }
        ConfirmMode::Auto => unsure_target(),
    };
    // Removed controls mean the draft was not what the user typed: make them look.
    let confirm = match (confirm, stripped, mode) {
        (c, 0, _) | (c, _, ConfirmMode::Never) => c,
        (Some(c), n, _) => Some(format!("{c}; also {n} control character(s) will be removed")),
        (None, n, _) => Some(format!("{n} control character(s) (such as ESC) will be removed from the text")),
    };
    Some(Plan { text, enter, confirm, stripped })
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
        TargetInfo { kind, name: "proc".into(), cwd: None, home: None, subshell: false }
    }
    fn modes(bp: bool) -> Modes {
        Modes { bracketed_paste: bp }
    }

    #[test]
    fn normalize_keeps_an_escaped_trailing_space() {
        assert_eq!(normalize("ls dir\\ "), Some("ls dir\\ ".into()));
        assert_eq!(normalize("ls dir\\  \n"), Some("ls dir\\ ".into()));
        assert_eq!(normalize("ls dir\\\\ "), Some("ls dir\\\\".into()));
        assert_eq!(normalize("ls dir\\\n"), Some("ls dir\\".into()));
    }

    #[test]
    fn a_tab_is_only_safe_inside_a_bracketed_paste() {
        let ask = |bp| plan("echo on\tly", &t(Kind::Shell), &modes(bp), ConfirmMode::Auto, true).unwrap().confirm;
        assert!(ask(false).unwrap().contains("tab"));
        assert_eq!(ask(true), None);
    }

    #[test]
    fn normalize_trims_and_rejects_empty() {
        assert_eq!(normalize("a\r\nb\n\n  "), Some("a\nb".into()));
        assert_eq!(normalize(" \n "), None);
    }

    #[test]
    fn sanitize_strips_escape_and_controls_keeps_newline_tab() {
        let (clean, n) = sanitize("a\x1b[201~\nrm -rf\tx\x03\x7f");
        assert!(!clean.contains('\x1b'));
        assert_eq!(clean, "a[201~\nrm -rf\tx");
        assert_eq!(n, 3);
    }

    #[test]
    fn plan_strips_paste_end_marker_and_forces_confirm_in_auto() {
        let p = plan("ls\x1b[201~\nrm -rf x", &t(Kind::Shell), &modes(true), ConfirmMode::Auto, true).unwrap();
        assert!(!p.text.contains('\x1b'));
        assert_eq!(p.stripped, 1);
        assert!(p.confirm.is_some());
        let clean = plan("ls", &t(Kind::Shell), &modes(true), ConfirmMode::Auto, true).unwrap();
        assert_eq!(clean.stripped, 0);
        assert!(clean.confirm.is_none());
    }

    #[test]
    fn single_line_to_shell_or_agent_is_silent_in_auto() {
        for k in [Kind::Shell, Kind::Agent("claude".into())] {
            assert!(plan("ls", &t(k), &modes(false), ConfirmMode::Auto, true).unwrap().confirm.is_none());
        }
    }

    #[test]
    fn single_line_to_a_shell_that_may_be_a_script_confirms_in_auto() {
        let script = TargetInfo { subshell: true, ..t(Kind::Shell) };
        let ask = |bp, mode| plan("y", &script, &modes(bp), mode, true).unwrap().confirm;
        assert!(ask(false, ConfirmMode::Auto).unwrap().contains("script"));
        // A nested interactive shell turns bracketed paste on at its prompt.
        assert_eq!(ask(true, ConfirmMode::Auto), None);
        assert_eq!(ask(false, ConfirmMode::Never), None);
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

    #[test]
    fn normalize_handles_mixed_crlf_cr_lf_in_one_pass() {
        assert_eq!(normalize("a\r\nb\rc\r\r\nd\r\n  "), Some("a\nb\nc\n\nd".into()));
        assert_eq!(normalize("echo ok\n  "), Some("echo ok".into()));
        assert_eq!(normalize("\r\r\n\t "), None);
        assert_eq!(normalize("ls dir\\ \r\n"), Some("ls dir\\ ".into()));
    }
}

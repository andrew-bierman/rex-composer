//! `--stdin`: one send without an editor, for scripts and agents. It follows the
//! editor's rules, but nobody is there to answer a question, so a send the
//! editor would ask about is refused.

use crate::history;
use crate::rex::Rex;
use crate::send::{self, ConfirmMode, SendError};
use crate::target;
use std::io::Read;
use std::path::PathBuf;
use std::time::Duration;

/// Far above any prompt. Stops an endless producer from filling memory.
const MAX_INPUT: u64 = 8 * 1024 * 1024;

pub struct Config {
    pub confirm: ConfirmMode,
    pub enter: bool,
    pub enter_delay: Duration,
    pub agents: Vec<String>,
    pub own_history: PathBuf,
    pub record_history: bool,
}

#[derive(Debug)]
pub enum Failure {
    /// Nothing reached the target.
    NotSent(String),
    /// The editor would have asked first. Nothing reached the target.
    NeedsConfirm(String),
    /// The text is in the target: sending it again would paste it twice.
    EnterFailed(String),
}

impl Failure {
    /// Documented in docs/CONFIG.md. 2 is left out: clap uses it for bad usage.
    pub fn exit_code(&self) -> i32 {
        match self {
            Failure::NotSent(_) => 1,
            Failure::NeedsConfirm(_) => 3,
            Failure::EnterFailed(_) => 4,
        }
    }

    pub fn message(&self) -> &str {
        match self {
            Failure::NotSent(m) | Failure::NeedsConfirm(m) | Failure::EnterFailed(m) => m,
        }
    }
}

fn read_text(input: impl Read) -> Result<String, String> {
    let mut bytes = Vec::new();
    input.take(MAX_INPUT + 1).read_to_end(&mut bytes).map_err(|e| format!("could not read stdin: {e}"))?;
    if bytes.len() as u64 > MAX_INPUT {
        return Err(format!("stdin holds more than {} MiB", MAX_INPUT / 1024 / 1024));
    }
    String::from_utf8(bytes).map_err(|_| "stdin is not UTF-8 text".to_string())
}

/// Send all of `input` once. `has_composer` says whether a composer is open in the target.
pub fn run(input: impl Read, cfg: &Config, rex: &dyn Rex, has_composer: impl Fn() -> bool) -> Result<(), Failure> {
    // Read to the end before looking at the target: the producer may be slow, and
    // the target's state has to be fresh when it decides whether to send.
    let text = read_text(input).map_err(Failure::NotSent)?;
    if send::normalize(&text).is_none() {
        return Err(Failure::NotSent("nothing to send: stdin is empty".into()));
    }
    let unreachable = |e: anyhow::Error| Failure::NotSent(format!("target unreachable, nothing sent: {e:#}"));
    let reply = rex.process().map_err(unreachable)?;
    if target::is_composer(&reply) || has_composer() {
        return Err(Failure::NotSent("the target is another rex-composer".into()));
    }
    let modes = rex.modes().map_err(unreachable)?;
    let info = target::classify(&reply, &cfg.agents);
    let Some(plan) = send::plan(&text, &info, &modes, cfg.confirm, cfg.enter) else {
        return Err(Failure::NotSent("nothing to send: stdin holds only control characters".into()));
    };
    if let Some(reason) = &plan.confirm {
        return Err(Failure::NeedsConfirm(format!(
            "nothing sent, this needs a confirmation: {reason}. --confirm never sends anyway"
        )));
    }
    let sent = send::execute(rex, &plan, cfg.enter_delay);
    if let Err(SendError::Paste(e)) = sent {
        return Err(Failure::NotSent(format!("send failed: {e:#}")));
    }
    // The paste landed, so it is recorded even when Enter failed, as in the editor.
    if history::should_record(&plan.text, &info.kind, modes.bracketed_paste, cfg.record_history)
        && let Err(e) = history::append_own(&cfg.own_history, &plan.text, info.cwd.as_deref())
    {
        eprintln!("rex-composer: sent, but history was not saved: {e}");
    }
    match sent {
        Err(SendError::Enter(e)) => Err(Failure::EnterFailed(format!(
            "the text was pasted, but pressing Enter failed: {e:#}. Do not send it again"
        ))),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn input_is_whole_utf8_text_within_the_limit() {
        assert_eq!(read_text("h\u{e9}\n".as_bytes()), Ok("h\u{e9}\n".into()));
        assert!(read_text(&b"\xff\xfe"[..]).unwrap_err().contains("UTF-8"));
        assert_eq!(read_text(std::io::repeat(b'x').take(MAX_INPUT)).unwrap().len() as u64, MAX_INPUT);
        assert!(read_text(std::io::repeat(b'x')).unwrap_err().contains("8 MiB"), "an endless producer is cut off");
    }
}

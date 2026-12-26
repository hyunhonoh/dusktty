//! Mouse reports nobody reads. A program that dies behind another one (an ssh inside
//! an ssh, a container's shell) leaves the mouse on, and the pty can't tell: the
//! outer ssh is still in front. The screen can: a shell shows a report it was sent
//! as text (`35;40;35M`), which a program that takes the mouse never does.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

/// How long a report's text may take to come back.
const ECHO_WITHIN: Duration = Duration::from_secs(3);
/// After ssh said it ended, how long the one report sent is waited on before the
/// program is taken to be alive (tmux, where the ssh ran in one of its panes).
const PROBE: Duration = Duration::from_secs(1);
/// Reports remembered, and characters of output kept to look for them in.
const REPORTS: usize = 64;
const TAIL: usize = 512;

#[derive(Default)]
enum Suspicion {
    #[default]
    None,
    /// ssh said its connection ended: the next motion is sent alone.
    Ended,
    /// It was sent then; other motions wait for what comes of it.
    Probing(Instant),
}

#[derive(Default)]
enum Escape {
    #[default]
    None,
    Start,
    Csi,
    /// OSC, DCS and the like, up to BEL or ST.
    Text,
}

/// The shell typed reports out: turn the mouse off, and take back this many
/// characters it put on the command line.
#[derive(Debug, PartialEq)]
pub struct Echoed {
    pub erase: usize,
}

#[derive(Default)]
pub struct MouseEcho {
    sent: VecDeque<(String, Instant)>,
    /// The latest output as it reads: no escape sequences, backspaces applied.
    tail: String,
    escape: Escape,
    suspicion: Suspicion,
}

impl MouseEcho {
    /// Whether a motion report may be sent now.
    pub fn motion_allowed(&mut self, now: Instant) -> bool {
        match self.suspicion {
            Suspicion::Probing(since) if now.duration_since(since) < PROBE => false,
            Suspicion::Probing(_) => {
                self.suspicion = Suspicion::None;
                true
            }
            _ => true,
        }
    }

    /// A mouse report goes to the program. Only the SGR form is text a shell shows.
    pub fn sent(&mut self, report: &[u8], now: Instant) {
        let Some(text) = report.strip_prefix(b"\x1b[<").and_then(|r| std::str::from_utf8(r).ok()) else { return };
        if matches!(self.suspicion, Suspicion::Ended) {
            self.suspicion = Suspicion::Probing(now);
            self.sent.clear();
        }
        if self.sent.len() == REPORTS {
            self.sent.pop_front();
        }
        self.sent.push_back((text.to_string(), now));
    }

    /// Output arrived while the mouse is on.
    pub fn output(&mut self, bytes: &[u8], now: Instant) -> Option<Echoed> {
        for &b in bytes {
            self.byte(b);
        }
        while self.sent.front().is_some_and(|(_, at)| now.duration_since(*at) > ECHO_WITHIN) {
            self.sent.pop_front();
        }
        if !self.sent.iter().any(|(text, _)| self.tail.contains(text.as_str())) {
            return None;
        }
        // Erase only what is known to be there: the one report, last on the line.
        let erase = match (&self.suspicion, self.sent.len()) {
            (Suspicion::Probing(_), 1) if self.tail.ends_with(self.sent[0].0.as_str()) => self.sent[0].0.len(),
            _ => 0,
        };
        *self = MouseEcho::default();
        Some(Echoed { erase })
    }

    /// The mouse is off: nothing to watch.
    pub fn reset(&mut self) {
        if !self.sent.is_empty() || !self.tail.is_empty() || !matches!(self.suspicion, Suspicion::None) {
            *self = MouseEcho::default();
        }
    }

    fn byte(&mut self, b: u8) {
        match (&self.escape, b) {
            (_, 0x1b) => self.escape = Escape::Start,
            (Escape::Start, b'[') => self.escape = Escape::Csi,
            (Escape::Start, b']' | b'P' | b'_' | b'^' | b'X') => self.escape = Escape::Text,
            // `ESC ( B` and the like: the last byte ends it.
            (Escape::Start, 0x20..=0x2f) => {}
            (Escape::Start, _) => self.escape = Escape::None,
            (Escape::Csi, 0x40..=0x7e) => self.escape = Escape::None,
            (Escape::Csi, _) => {}
            (Escape::Text, 0x07) => self.escape = Escape::None,
            (Escape::Text, _) => {}
            (Escape::None, 0x08) => {
                self.tail.pop();
            }
            (Escape::None, b'\n') => {
                if ssh_ended(&self.tail) {
                    self.suspicion = Suspicion::Ended;
                }
                self.tail.clear();
            }
            (Escape::None, 0x20..=0x7e) => {
                if self.tail.len() >= TAIL {
                    self.tail.drain(..TAIL / 2);
                }
                self.tail.push(b as char);
            }
            (Escape::None, _) => {}
        }
    }
}

/// What OpenSSH says last, possibly after what the program left on the line.
fn ssh_ended(line: &str) -> bool {
    let closed = line.strip_suffix(" closed.").and_then(|l| l.rsplit_once("onnection to "));
    closed.is_some_and(|(_, host)| !host.is_empty() && !host.contains(' ')) || line.contains("client_loop: send disconnect: ")
}

#[cfg(test)]
mod tests {
    use super::*;

    const REPORT: &[u8] = b"\x1b[<35;40;35M";

    #[test]
    fn a_shell_typing_reports_out_is_noticed() {
        let now = Instant::now();
        let mut echo = MouseEcho::default();
        echo.sent(REPORT, now);
        echo.sent(b"\x1b[<35;42;35M", now);
        // As zsh answers, in two reads.
        assert_eq!(echo.output(b"\x073\x0835;4", now), None);
        assert_eq!(echo.output(b"0;35M", now), Some(Echoed { erase: 0 }));
        // As a shell coloring what is typed does.
        echo.sent(REPORT, now);
        assert_eq!(echo.output(b"\x1b[4m3\x1b[24m\x08\x1b[4m3\x1b[4m5\x1b[24m;40;35M", now), Some(Echoed { erase: 0 }));
    }

    #[test]
    fn a_program_that_takes_the_mouse_is_left_alone() {
        let now = Instant::now();
        let mut echo = MouseEcho::default();
        echo.sent(REPORT, now);
        assert_eq!(echo.output(b"\x1b[35;40H\x1b[35;40;35mhover\x1b[0m\x1b]0;35;40;35M\x07", now), None);
        // Text that was never sent, or long ago.
        assert_eq!(echo.output(b"35;41;35M", now), None);
        assert_eq!(echo.output(b" 35;40;35M", now + ECHO_WITHIN * 2), None);
    }

    #[test]
    fn after_ssh_ends_one_report_is_tried_and_taken_back() {
        let now = Instant::now();
        for said in ["/quitRead from remote host h: Connection reset by peer\r\nConnection to h closed.\r\n", "client_loop: send disconnect: Broken pipe\r\n"] {
            let mut echo = MouseEcho::default();
            echo.sent(b"\x1b[<35;1;1M", now);
            assert_eq!(echo.output(said.as_bytes(), now), None);
            assert_eq!(echo.output(b"~ ssh ", now), None);
            assert!(echo.motion_allowed(now));
            echo.sent(REPORT, now);
            assert!(!echo.motion_allowed(now));
            assert_eq!(echo.output(b"\x073\x0835;40;35M", now), Some(Echoed { erase: 9 }));
        }
        // No answer: tmux is alive, and gets the mouse again.
        let mut echo = MouseEcho::default();
        echo.output(b"Connection to h closed.\r\n", now);
        echo.sent(REPORT, now);
        assert!(!echo.motion_allowed(now));
        assert!(echo.motion_allowed(now + PROBE));
        assert!(!ssh_ended("the connection to the server was closed."));
    }
}

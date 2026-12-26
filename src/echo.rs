//! Mouse reports nobody reads. A program that dies behind another one (an ssh inside
//! an ssh, a container's shell) leaves the mouse on, and the pty can't tell: the
//! outer ssh is still in front. The screen can: a shell shows a report it was sent
//! as text (`35;40;35M`), which a program that takes the mouse never does. It is
//! taken for an echo only when it came after the report was sent and sits just left
//! of the cursor, where a shell's echo ends: a program drawing those characters
//! somewhere on its screen (a diff of this file, say) doesn't count.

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
    /// ssh said its connection ended: the next motion (no button held) is sent alone.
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

struct Sent {
    text: String,
    at: Instant,
    /// How much of `tail` was there already: only what comes after counts.
    mark: usize,
}

#[derive(Default)]
pub struct MouseEcho {
    sent: VecDeque<Sent>,
    /// The latest output as it reads: no escape sequences, backspaces applied.
    tail: String,
    escape: Escape,
    suspicion: Suspicion,
}

impl MouseEcho {
    /// Whether a report may be sent now. `motion` is a move with no button held;
    /// anything else (a press, a drag, the wheel) ends the check and goes through.
    pub fn allowed(&mut self, motion: bool, now: Instant) -> bool {
        match self.suspicion {
            Suspicion::Probing(since) if motion && now.duration_since(since) < PROBE => false,
            Suspicion::Probing(_) => {
                self.suspicion = Suspicion::None;
                true
            }
            Suspicion::Ended if !motion => {
                self.suspicion = Suspicion::None;
                true
            }
            _ => true,
        }
    }

    /// A mouse report goes to the program. Only the SGR form is text a shell shows.
    pub fn sent(&mut self, report: &[u8], motion: bool, now: Instant) {
        let Some(text) = report.strip_prefix(b"\x1b[<").and_then(|r| std::str::from_utf8(r).ok()) else { return };
        if motion && matches!(self.suspicion, Suspicion::Ended) {
            self.suspicion = Suspicion::Probing(now);
            self.sent.clear();
        }
        if self.sent.len() == REPORTS {
            self.sent.pop_front();
        }
        self.sent.push_back(Sent { text: text.to_string(), at: now, mark: self.tail.len() });
    }

    /// Output arrived while the mouse is on. `before_cursor(n)` gives up to `n`
    /// characters of the screen just left of the cursor, on its row.
    pub fn output(&mut self, bytes: &[u8], now: Instant, before_cursor: impl Fn(usize) -> String) -> Option<Echoed> {
        for &b in bytes {
            self.byte(b);
        }
        while self.sent.front().is_some_and(|s| now.duration_since(s.at) > ECHO_WITHIN) {
            self.sent.pop_front();
        }
        // In the middle of a sequence: turning modes off now would cut into it.
        if !matches!(self.escape, Escape::None) {
            return None;
        }
        let tail = &self.tail;
        let seen = |s: &Sent| tail.get(s.mark.min(tail.len())..).is_some_and(|after| after.contains(s.text.as_str()));
        if !self.sent.iter().any(seen) {
            return None;
        }
        // Where a shell's echo ends: at the cursor, not inside a longer number. A
        // shell without line editing shows the whole report (`^[[<35;40;35M`).
        let shown = before_cursor(TAIL);
        let at_cursor = |text: &str| {
            shown.strip_suffix(text).is_some_and(|before| !before.ends_with(|c: char| c.is_ascii_digit()))
        };
        let echoed = self.sent.iter().filter(|s| seen(s)).find(|s| at_cursor(&s.text))?;
        // Erase only what is known to be there: the one report sent to check.
        let erase = match (&self.suspicion, self.sent.len()) {
            (Suspicion::Probing(_), 1) if shown.ends_with(&format!("^[[<{}", echoed.text)) => echoed.text.len() + 3,
            (Suspicion::Probing(_), 1) => echoed.text.len(),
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
                let len = self.tail.len();
                self.sent.iter_mut().for_each(|s| s.mark = s.mark.min(len));
            }
            (Escape::None, b'\n') => {
                if ssh_ended(&self.tail) {
                    self.suspicion = Suspicion::Ended;
                }
                self.tail.clear();
                self.sent.iter_mut().for_each(|s| s.mark = 0);
            }
            (Escape::None, 0x20..=0x7e) => {
                if self.tail.len() >= TAIL {
                    self.tail.drain(..TAIL / 2);
                    self.sent.iter_mut().for_each(|s| s.mark = s.mark.saturating_sub(TAIL / 2));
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

    /// The screen left of the cursor.
    fn screen(text: &'static str) -> impl Fn(usize) -> String {
        move |_| text.to_string()
    }

    #[test]
    fn a_shell_typing_reports_out_is_noticed() {
        let now = Instant::now();
        let mut echo = MouseEcho::default();
        echo.sent(REPORT, true, now);
        echo.sent(b"\x1b[<35;42;35M", true, now);
        // As zsh answers, in two reads.
        assert_eq!(echo.output(b"\x073\x0835;4", now, screen("% 35;4")), None);
        assert_eq!(echo.output(b"0;35M", now, screen("% 35;40;35M")), Some(Echoed { erase: 0 }));
        // As a shell coloring what is typed does.
        echo.sent(REPORT, true, now);
        let colored = b"\x1b[4m3\x1b[24m\x08\x1b[4m3\x1b[4m5\x1b[24m;40;35M";
        assert_eq!(echo.output(colored, now, screen("% 35;40;35M")), Some(Echoed { erase: 0 }));
    }

    #[test]
    fn a_program_that_takes_the_mouse_is_left_alone() {
        let now = Instant::now();
        let mut echo = MouseEcho::default();
        echo.sent(REPORT, true, now);
        assert_eq!(echo.output(b"\x1b[35;40H\x1b[35;40;35mhover\x1b[0m\x1b]0;35;40;35M\x07", now, screen("hover")), None);
        // Text that was never sent, or long ago.
        assert_eq!(echo.output(b"35;41;35M", now, screen("35;41;35M")), None);
        assert_eq!(echo.output(b" 35;40;35M", now + ECHO_WITHIN * 2, screen(" 35;40;35M")), None);

        // On the screen before the report went: a diff of this file, say.
        let mut echo = MouseEcho::default();
        echo.output(b"\x1b[3;1H+ const REPORT = \"35;40;35M\";", now, screen(""));
        echo.sent(REPORT, true, now);
        // (Even with the cursor left just after it.)
        assert_eq!(echo.output(b"\x1b[1;70H12:35\x1b[3;29H", now, screen("+ const REPORT = \"35;40;35M")), None);
        // Drawn after it, but not where the cursor is.
        assert_eq!(echo.output(b"\x1b[5;1H35;40;35M\x1b[20;3H", now, screen("> ")), None);
        // The end of a longer number.
        let mut echo = MouseEcho::default();
        echo.sent(b"\x1b[<0;1;1M", false, now);
        assert_eq!(echo.output(b"20;1;1M", now, screen("20;1;1M")), None);
        // A read that ends inside a sequence waits for the rest.
        let mut echo = MouseEcho::default();
        echo.sent(REPORT, true, now);
        assert_eq!(echo.output(b"35;40;35M\x1b[3", now, screen("35;40;35M")), None);
        assert_eq!(echo.output(b"8;5;1m", now, screen("35;40;35M")), Some(Echoed { erase: 0 }));
    }

    #[test]
    fn after_ssh_ends_one_report_is_tried_and_taken_back() {
        let now = Instant::now();
        for said in ["/quitRead from remote host h: Connection reset by peer\r\nConnection to h closed.\r\n", "client_loop: send disconnect: Broken pipe\r\n"] {
            let mut echo = MouseEcho::default();
            echo.sent(b"\x1b[<35;1;1M", true, now);
            assert_eq!(echo.output(said.as_bytes(), now, screen("")), None);
            assert_eq!(echo.output(b"~ ssh ", now, screen("~ ssh ")), None);
            assert!(echo.allowed(true, now));
            echo.sent(REPORT, true, now);
            assert!(!echo.allowed(true, now));
            assert_eq!(echo.output(b"\x073\x0835;40;35M", now, screen("~ ssh 35;40;35M")), Some(Echoed { erase: 9 }));
        }
        // A shell without line editing shows the escape too, and takes it as typed.
        let mut echo = MouseEcho::default();
        echo.output(b"Connection to h closed.\r\n$ ", now, screen("$ "));
        echo.sent(REPORT, true, now);
        assert_eq!(echo.output(b"^[[<35;40;35M", now, screen("$ ^[[<35;40;35M")), Some(Echoed { erase: 12 }));

        // No answer: tmux is alive, and gets the mouse again.
        let mut echo = MouseEcho::default();
        echo.output(b"Connection to h closed.\r\n", now, screen(""));
        echo.sent(REPORT, true, now);
        assert!(!echo.allowed(true, now));
        assert!(echo.allowed(true, now + PROBE));
        assert!(!ssh_ended("the connection to the server was closed."));

        // A press or a drag is never held back, and ends the check.
        let mut echo = MouseEcho::default();
        echo.output(b"Connection to h closed.\r\n", now, screen(""));
        assert!(echo.allowed(false, now));
        echo.sent(b"\x1b[<0;40;35M", false, now);
        assert!(echo.allowed(true, now));
        let mut echo = MouseEcho::default();
        echo.output(b"Connection to h closed.\r\n", now, screen(""));
        echo.sent(REPORT, true, now);
        assert!(echo.allowed(false, now));
        assert!(echo.allowed(true, now));
    }
}

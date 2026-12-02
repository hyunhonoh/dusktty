//! What a pane and the shell behind it say to each other, wherever the shell runs.

use tokio::sync::{mpsc, oneshot};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Size {
    pub cols: u16,
    pub rows: u16,
    pub width_px: u32,
    pub height_px: u32,
}

pub enum Cmd {
    Input(Vec<u8>),
    Resize(Size),
}

pub enum Event {
    Output(Vec<u8>),
    /// A message from dusktty itself, shown dimmed in the terminal.
    Notice(String),
    /// Ask the user for a line of input (SSH login). `None` means they cancelled.
    Prompt { text: String, echo: bool, reply: oneshot::Sender<Option<String>> },
    /// The shell is gone and the pane stays to show why.
    Closed(String),
    /// The connection to the remote shell went away, or never came up; Enter in the
    /// pane connects again.
    Disconnected(String),
    /// The shell ended on its own (`exit`, Ctrl+D); the pane closes with it.
    Exited,
    /// The program the shell was running has ended and the shell is back in front. A
    /// program that died (a dropped ssh) never turned off what it turned on.
    ProgramEnded,
    /// The shell runs in Windows' pseudo console (ConPTY), which reads only plain
    /// keys and can't say which program is in front.
    #[cfg_attr(not(windows), allow(dead_code))]
    Conpty,
}

/// Events waiting between a shell and its pane. When it is full the shell's reader
/// waits, the shell then blocks on its terminal, and a flood of output can't pile up.
pub const QUEUE: usize = 64;

/// The pane's ends and the shell's ends of the two channels between them.
pub struct Channels {
    pub events: mpsc::Receiver<Event>,
    pub cmds: mpsc::UnboundedSender<Cmd>,
    pub shell_events: mpsc::Sender<Event>,
    pub shell_cmds: mpsc::UnboundedReceiver<Cmd>,
}

pub fn channels() -> Channels {
    let (shell_events, events) = mpsc::channel(QUEUE);
    let (cmds, shell_cmds) = mpsc::unbounded_channel();
    Channels { events, cmds, shell_events, shell_cmds }
}

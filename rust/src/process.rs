//! Run a helper program without blocking cancellation or filling its pipes.

use std::io::{BufRead, BufReader, Read, Write};
use std::ops::ControlFlow;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use tokio_util::sync::CancellationToken;

use crate::domain::{AppError, ErrorCode};
use crate::runtime::stop_tree;

/// One line written by the program.
pub enum Line {
    Out(String),
    Err(String),
}

/// How a run ended without the program finishing by itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stopped {
    NotStarted,
    TimedOut,
    Cancelled,
    /// The caller had seen enough.
    ByCaller,
}

impl Stopped {
    pub fn into_app(self, timeout_message: &str) -> AppError {
        match self {
            Self::Cancelled => AppError::cancelled(),
            Self::TimedOut => AppError::new(ErrorCode::Network, timeout_message),
            Self::NotStarted | Self::ByCaller => AppError::new(ErrorCode::Engine,
                "A component of the application could not start. Restore the complete package."),
        }
    }
}

const MAX_OUTPUT_BYTES: u64 = 128 * 1024 * 1024;

fn forward(stream: impl Read + Send + 'static, sender: mpsc::Sender<Line>, wrap: fn(String) -> Line) {
    thread::spawn(move || {
        let mut reader = BufReader::new(stream.take(MAX_OUTPUT_BYTES));
        let mut line = Vec::new();
        while reader.read_until(b'\n', &mut line).is_ok_and(|size| size > 0) {
            let text = String::from_utf8_lossy(&line).trim_end().to_owned();
            line.clear();
            if sender.send(wrap(text)).is_err() {
                break;
            }
        }
    });
}

/// Run to the end and report each line. Returns whether the program succeeded.
///
/// # Errors
/// Reports why the program had to be stopped.
pub fn run(
    mut command: Command, input: &str, limit: Option<Duration>, cancel: &CancellationToken,
    mut each: impl FnMut(Line) -> ControlFlow<()>,
) -> Result<bool, Stopped> {
    if cancel.is_cancelled() {
        return Err(Stopped::Cancelled);
    }
    command.stdin(if input.is_empty() { Stdio::null() } else { Stdio::piped() })
        .stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = command.spawn().map_err(|_| Stopped::NotStarted)?;
    let (sender, lines) = mpsc::channel();
    if let Some(stream) = child.stdout.take() {
        forward(stream, sender.clone(), Line::Out);
    }
    if let Some(stream) = child.stderr.take() {
        forward(stream, sender, Line::Err);
    }
    if let Some(mut stdin) = child.stdin.take() {
        let input = input.to_owned();
        thread::spawn(move || stdin.write_all(input.as_bytes()));
    }
    let deadline = limit.map(|limit| Instant::now() + limit);
    let stopped = loop {
        if cancel.is_cancelled() {
            break Stopped::Cancelled;
        }
        if deadline.is_some_and(|deadline| Instant::now() >= deadline) {
            break Stopped::TimedOut;
        }
        match lines.recv_timeout(Duration::from_millis(100)) {
            Ok(line) => {
                if each(line).is_break() {
                    break Stopped::ByCaller;
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            // Both pipes closed: the program has finished or is about to.
            Err(mpsc::RecvTimeoutError::Disconnected) => match child.try_wait() {
                Ok(Some(status)) => return Ok(status.success()),
                Ok(None) => thread::sleep(Duration::from_millis(5)),
                Err(_) => return Ok(false),
            },
        }
    };
    stop_tree(&mut child);
    Err(stopped)
}

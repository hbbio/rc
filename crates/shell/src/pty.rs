//! A Unix child with its own controlling terminal. Only bytes cross the
//! terminal boundary. Prompt recognition belongs to the persistent shell.
use std::ffi::{OsStr, OsString};
use std::io::{self, Read, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use nix::fcntl::{FcntlArg, OFlag, fcntl};
use nix::sys::signal::{Signal, killpg};
use nix::unistd::Pid;
use portable_pty::{Child, CommandBuilder, MasterPty, PtySize, native_pty_system};

const IO_TICK: Duration = Duration::from_millis(5);
const INPUT_LIMIT: usize = 64 * 1024;

#[derive(Debug, Eq, PartialEq)]
pub enum PtyEvent {
    Output(Vec<u8>),
    Exited(i32),
    Error(String),
}

pub struct PtyProcess {
    master: Option<Box<dyn MasterPty + Send>>,
    child: Box<dyn Child + Send + Sync>,
    input: mpsc::SyncSender<Vec<u8>>,
    events: mpsc::Receiver<PtyEvent>,
    stopped: Arc<AtomicBool>,
    reader: Option<JoinHandle<()>>,
    writer: Option<JoinHandle<()>>,
    exit_observed: Option<(i32, Instant)>,
    exited: bool,
}

impl PtyProcess {
    /// Launch an executable directly. Arguments are never parsed as shell text.
    pub fn spawn(
        program: &OsStr,
        args: &[OsString],
        cwd: &Path,
        rows: u16,
        columns: u16,
    ) -> io::Result<Self> {
        // portable-pty otherwise silently substitutes the home directory.
        if !cwd.is_dir() {
            return Err(io::Error::new(
                io::ErrorKind::NotADirectory,
                "invalid terminal directory",
            ));
        }
        let cwd = std::path::absolute(cwd)?;
        // portable-pty searches PATH even for names like "bin/tool".
        // Only bare program names should use PATH on Unix.
        let mut command = if program.as_encoded_bytes().contains(&b'/') {
            CommandBuilder::new(cwd.join(program))
        } else {
            CommandBuilder::new(program)
        };
        command.args(args);
        command.cwd(&cwd);
        command.env("TERM", "xterm-256color");
        command.env("PWD", &cwd);
        command.env_remove("LINES");
        command.env_remove("COLUMNS");
        Self::spawn_command(command, rows, columns)
    }

    pub(crate) fn spawn_command(
        command: CommandBuilder,
        rows: u16,
        columns: u16,
    ) -> io::Result<Self> {
        let pair = native_pty_system()
            .openpty(size(rows, columns))
            .map_err(pty_error)?;
        let fd = pair
            .master
            .as_raw_fd()
            .ok_or_else(|| io::Error::other("PTY does not expose a Unix descriptor"))?;
        let flags = OFlag::from_bits_truncate(fcntl(fd, FcntlArg::F_GETFL)?);
        fcntl(fd, FcntlArg::F_SETFL(flags | OFlag::O_NONBLOCK))?;
        let reader = pair.master.try_clone_reader().map_err(pty_error)?;
        let writer = pair.master.take_writer().map_err(pty_error)?;
        let child = pair.slave.spawn_command(command).map_err(pty_error)?;
        drop(pair.slave);
        let stopped = Arc::new(AtomicBool::new(false));
        let (events_tx, events) = mpsc::sync_channel(128);
        let (input, input_rx) = mpsc::sync_channel(32);
        let reader_stop = Arc::clone(&stopped);
        let reader_events = events_tx.clone();
        let reader = thread::spawn(move || read_output(reader, reader_events, reader_stop));
        let writer_stop = Arc::clone(&stopped);
        let writer = thread::spawn(move || write_input(writer, input_rx, events_tx, writer_stop));
        Ok(Self {
            master: Some(pair.master),
            child,
            input,
            events,
            stopped,
            reader: Some(reader),
            writer: Some(writer),
            exit_observed: None,
            exited: false,
        })
    }

    pub(crate) fn running(&self) -> bool {
        !self.exited && self.exit_observed.is_none()
    }

    pub(crate) fn owns_terminal(&self) -> bool {
        self.master.as_ref().is_some_and(|pty| {
            pty.process_group_leader().map(|pid| pid as u32) == self.child.process_id()
        })
    }

    pub fn process_id(&self) -> Option<u32> {
        self.child.process_id()
    }

    pub fn poll(&mut self) -> Vec<PtyEvent> {
        // Keep a continuously writing child from monopolizing the UI loop.
        const MAX_EVENTS: usize = 32;
        // Sample EOF before draining, so a final write racing this poll
        // always gets another opportunity to be delivered before Exited.
        let eof = self.reader.as_ref().is_none_or(JoinHandle::is_finished);
        let mut events: Vec<_> = self.events.try_iter().take(MAX_EVENTS).collect();
        if !self.exited && self.exit_observed.is_none() {
            match self.child.try_wait() {
                Ok(Some(status)) => {
                    self.exit_observed = Some((status.exit_code() as i32, Instant::now()));
                }
                Err(error) => events.push(PtyEvent::Error(error.to_string())),
                Ok(None) => {}
            }
        }
        if !self.exited
            && let Some((status, observed)) = self.exit_observed
            && ((events.len() < MAX_EVENTS && eof)
                || observed.elapsed() >= Duration::from_millis(100))
        {
            self.exited = true;
            events.push(PtyEvent::Exited(status));
        }
        events
    }

    pub fn resize(&self, rows: u16, columns: u16) -> io::Result<()> {
        self.master
            .as_ref()
            .ok_or_else(|| io::Error::new(io::ErrorKind::BrokenPipe, "terminal has closed"))?
            .resize(size(rows, columns))
            .map_err(pty_error)
    }

    pub fn write(&self, bytes: &[u8]) -> io::Result<()> {
        if self.exited || self.exit_observed.is_some() {
            return Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "terminal has exited",
            ));
        }
        if bytes.len() > INPUT_LIMIT {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "terminal input exceeds 64 KiB",
            ));
        }
        if bytes.is_empty() {
            return Ok(());
        }
        self.input
            .try_send(bytes.to_vec())
            .map_err(|error| match error {
                mpsc::TrySendError::Full(_) => {
                    io::Error::new(io::ErrorKind::WouldBlock, "terminal input queue is full")
                }
                mpsc::TrySendError::Disconnected(_) => {
                    io::Error::new(io::ErrorKind::BrokenPipe, "terminal input closed")
                }
            })?;
        Ok(())
    }

    pub fn shutdown(&mut self) {
        if self.stopped.swap(true, Ordering::Relaxed) {
            return;
        }
        let foreground = self
            .master
            .as_ref()
            .and_then(|pty| pty.process_group_leader());
        let leader = self
            .child
            .process_id()
            .and_then(|pid| i32::try_from(pid).ok());
        let mut reaped =
            self.exit_observed.is_some() || matches!(self.child.try_wait(), Ok(Some(_)));
        let was_running = !reaped;
        if !reaped {
            for group in [foreground, leader].into_iter().flatten() {
                if group > 1 {
                    let _ = killpg(Pid::from_raw(group), Signal::SIGHUP);
                }
            }
        }
        let deadline = Instant::now() + Duration::from_millis(100);
        while !reaped && Instant::now() < deadline {
            if matches!(self.child.try_wait(), Ok(Some(_))) {
                reaped = true;
                break;
            }
            thread::sleep(IO_TICK);
        }
        for group in [foreground, leader].into_iter().flatten() {
            if was_running && group > 1 && (!reaped || Some(group) != leader) {
                let _ = killpg(Pid::from_raw(group), Signal::SIGKILL);
            }
        }
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
        if let Some(writer) = self.writer.take() {
            let _ = writer.join();
        }
        // Close every master descriptor before reaping. On macOS a terminating
        // child can remain inside terminal teardown while the master is open.
        self.master.take();
        if !reaped {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
        self.exited = true;
    }
}

impl Drop for PtyProcess {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn size(rows: u16, columns: u16) -> PtySize {
    PtySize {
        rows: rows.max(1),
        cols: columns.max(1),
        pixel_width: 0,
        pixel_height: 0,
    }
}

fn pty_error(error: impl std::fmt::Display) -> io::Error {
    io::Error::other(error.to_string())
}

fn send_event(tx: &mpsc::SyncSender<PtyEvent>, mut event: PtyEvent, stopped: &AtomicBool) -> bool {
    while !stopped.load(Ordering::Relaxed) {
        match tx.try_send(event) {
            Ok(()) => return true,
            Err(mpsc::TrySendError::Disconnected(_)) => return false,
            Err(mpsc::TrySendError::Full(returned)) => {
                event = returned;
                thread::sleep(IO_TICK);
            }
        }
    }
    false
}

fn read_output(
    mut reader: Box<dyn Read + Send>,
    events: mpsc::SyncSender<PtyEvent>,
    stopped: Arc<AtomicBool>,
) {
    let mut buffer = [0; 8192];
    while !stopped.load(Ordering::Relaxed) {
        match reader.read(&mut buffer) {
            Ok(0) => break,
            Ok(length) => {
                if !send_event(
                    &events,
                    PtyEvent::Output(buffer[..length].to_vec()),
                    &stopped,
                ) {
                    return;
                }
            }
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => thread::sleep(IO_TICK),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => {
                send_event(&events, PtyEvent::Error(error.to_string()), &stopped);
                break;
            }
        }
    }
}

fn write_input(
    mut writer: Box<dyn Write + Send>,
    input: mpsc::Receiver<Vec<u8>>,
    events: mpsc::SyncSender<PtyEvent>,
    stopped: Arc<AtomicBool>,
) {
    while !stopped.load(Ordering::Relaxed) {
        let bytes = match input.recv_timeout(IO_TICK) {
            Ok(bytes) => bytes,
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        };
        let mut offset = 0;
        while offset < bytes.len() && !stopped.load(Ordering::Relaxed) {
            match writer.write(&bytes[offset..]) {
                Ok(0) => {
                    send_event(
                        &events,
                        PtyEvent::Error("PTY input closed".into()),
                        &stopped,
                    );
                    return;
                }
                Ok(length) => offset += length,
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => thread::sleep(IO_TICK),
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(error) => {
                    send_event(&events, PtyEvent::Error(error.to_string()), &stopped);
                    return;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::ffi::OsStrExt;

    #[test]
    fn program_receives_terminal_native_arguments_input_and_resize_before_exit() {
        let files = tempfile::tempdir().unwrap();
        std::fs::write(files.path().join("marker"), b"").unwrap();
        let arg = OsStr::from_bytes(b"raw $HOME ' \xff");
        let mut child = PtyProcess::spawn(
            OsStr::new("/bin/sh"),
            &[
                "-c".into(),
                r#"test -t 0 && test -t 1 && test -f marker || exit 2
printf 'ready\n'
read -r value
stty size
printf '%s:%s' "$value" "$1"
exit 7"#
                    .into(),
                "sh".into(),
                arg.into(),
            ],
            files.path(),
            5,
            10,
        )
        .unwrap();
        let mut output = Vec::new();
        let mut sent = false;
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            for event in child.poll() {
                match event {
                    PtyEvent::Output(bytes) => output.extend(bytes),
                    PtyEvent::Error(error) => panic!("{error}"),
                    PtyEvent::Exited(status) => {
                        assert_eq!(status, 7);
                        assert!(output.windows(5).any(|w| w == b"13 27"));
                        assert!(output.ends_with(b"hello:raw $HOME ' \xff"));
                        assert!(child.poll().is_empty());
                        assert_eq!(
                            child.write(b"x").unwrap_err().kind(),
                            io::ErrorKind::BrokenPipe
                        );
                        return;
                    }
                }
            }
            if !sent && output.starts_with(b"ready") {
                child.resize(13, 27).unwrap();
                child.write(b"hello\r").unwrap();
                sent = true;
            }
            assert!(Instant::now() < deadline, "terminal timeout: {output:?}");
            thread::sleep(IO_TICK);
        }
    }

    #[test]
    fn invalid_directory_does_not_fall_back_to_home() {
        let files = tempfile::tempdir().unwrap();
        assert!(
            PtyProcess::spawn(
                OsStr::new("/bin/sh"),
                &[],
                &files.path().join("missing"),
                1,
                1
            )
            .is_err()
        );
    }
}

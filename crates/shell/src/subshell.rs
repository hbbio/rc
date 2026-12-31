//! Persistent interactive Unix shell transport and its private prompt protocol.
//!
//! Supports Bash, Zsh, Fish, and sh/dash with the standard command template.
//! Unsupported shells/templates return `ErrorKind::Unsupported`, allowing a
//! caller to retain its existing foreground execution path.
use std::collections::BTreeMap;
use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use nix::fcntl::OFlag;
use nix::sys::stat::Mode;
use nix::unistd::mkfifo;

use crate::pty::{PtyEvent, PtyProcess};
use crate::{ResolvedShell, ShellDialect};

mod integration;

const INPUT_LIMIT: usize = 64 * 1024;
const PROTOCOL_LIMIT: usize = 16 * 1024;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ShellPrompt {
    pub command_id: u64,
    pub directory: PathBuf,
    pub exit_status: i32,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SubshellEvent {
    Output(Vec<u8>),
    /// The private command input has been consumed. Frontends may stop hiding
    /// its terminal echo before rendering the user's command output.
    CommandStarted(u64),
    Prompt(ShellPrompt),
    Exited(i32),
    Error(String),
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum TransportEvent {
    Event(SubshellEvent),
    Started(u64),
    Prepared(ShellPrompt),
    Redraw(ShellPrompt),
}

impl From<SubshellEvent> for TransportEvent {
    fn from(event: SubshellEvent) -> Self {
        Self::Event(event)
    }
}

#[derive(Clone, Copy, Debug)]
pub struct SubshellOptions {
    pub rows: u16,
    pub columns: u16,
    pub read_startup_files: bool,
}

impl Default for SubshellOptions {
    fn default() -> Self {
        Self {
            rows: 24,
            columns: 80,
            read_startup_files: true,
        }
    }
}

pub struct PersistentShell {
    process: PtyProcess,
    decoder: PromptDecoder,
    files: tempfile::TempDir,
    control: File,
    command_files: BTreeMap<u64, tempfile::NamedTempFile>,
    next_command_id: u64,
    awaiting_command: Option<u64>,
    started_command: Option<u64>,
    pending_gate: Option<u64>,
    cancel_requested: bool,
    interrupt_sent: bool,
    prepared_prompt: Option<ShellPrompt>,
    dialect: ShellDialect,
    prompt: Option<ShellPrompt>,
    at_prompt: bool,
    incomplete_input: bool,
}

impl PersistentShell {
    pub fn spawn(
        shell: &ResolvedShell,
        directory: &Path,
        options: SubshellOptions,
    ) -> io::Result<Self> {
        let files = tempfile::Builder::new().prefix("rc-shell-").tempdir()?;
        let control_path = files.path().join("control");
        mkfifo(&control_path, Mode::S_IRUSR | Mode::S_IWUSR)?;
        let control = OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(OFlag::O_NONBLOCK.bits())
            .open(&control_path)?;
        let mut random = [0_u8; 16];
        getrandom::fill(&mut random).map_err(|error| io::Error::other(error.to_string()))?;
        let nonce = random
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>();
        let command = integration::command(
            shell,
            directory,
            files.path(),
            &nonce,
            options.read_startup_files,
        )?;
        let process = PtyProcess::spawn_command(command, options.rows, options.columns)?;
        Ok(Self {
            process,
            decoder: PromptDecoder::new(&nonce),
            files,
            control,
            command_files: BTreeMap::new(),
            next_command_id: 1,
            awaiting_command: None,
            started_command: None,
            pending_gate: None,
            cancel_requested: false,
            interrupt_sent: false,
            prepared_prompt: None,
            dialect: shell.dialect,
            prompt: None,
            at_prompt: false,
            incomplete_input: false,
        })
    }

    pub fn at_prompt(&self) -> bool {
        self.at_prompt
            && !self.incomplete_input
            && self.process.running()
            && self.process.owns_terminal()
    }

    pub fn last_prompt(&self) -> Option<&ShellPrompt> {
        self.prompt.as_ref()
    }

    pub fn process_id(&self) -> Option<u32> {
        self.process.process_id()
    }

    pub fn poll(&mut self) -> Vec<SubshellEvent> {
        let mut events = Vec::new();
        let mut decoded = Vec::new();
        for event in self.process.poll() {
            match event {
                PtyEvent::Output(bytes) => decoded.extend(self.decoder.feed(&bytes)),
                PtyEvent::Exited(status) => {
                    if !self.decoder.pending.is_empty() {
                        decoded.push(
                            SubshellEvent::Output(std::mem::take(&mut self.decoder.pending)).into(),
                        );
                    }
                    decoded.push(SubshellEvent::Exited(status).into());
                }
                PtyEvent::Error(error) => decoded.push(SubshellEvent::Error(error).into()),
            }
        }
        for event in decoded {
            let mut event = match event {
                TransportEvent::Event(event) => event,
                TransportEvent::Started(id) => {
                    self.prepared_prompt = None;
                    if self.awaiting_command == Some(id) && self.started_command != Some(id) {
                        self.pending_gate = Some(id);
                        events.push(SubshellEvent::CommandStarted(id));
                    }
                    continue;
                }
                TransportEvent::Prepared(prompt) => {
                    self.prepared_prompt = Some(prompt);
                    continue;
                }
                TransportEvent::Redraw(prompt)
                    if self
                        .prepared_prompt
                        .as_ref()
                        .is_some_and(|prepared| prepared.command_id == prompt.command_id) =>
                {
                    SubshellEvent::Prompt(
                        self.prepared_prompt
                            .take()
                            .expect("matching prepared prompt"),
                    )
                }
                TransportEvent::Redraw(prompt) if self.cancel_requested && self.interrupt_sent => {
                    SubshellEvent::Prompt(prompt)
                }
                TransportEvent::Redraw(_) => continue,
            };
            if let SubshellEvent::Prompt(prompt) = &mut event {
                if self
                    .awaiting_command
                    .is_some_and(|id| id != prompt.command_id)
                {
                    continue;
                }
                if self.cancel_requested {
                    prompt.exit_status = 130;
                }
                self.cancel_requested = false;
                self.interrupt_sent = false;
                self.awaiting_command = None;
                self.pending_gate = None;
                self.prompt = Some(prompt.clone());
                self.at_prompt = true;
                // A canceled line may still be queued behind a prompt redraw.
                // Only retire files once their ID (or a later one) executed.
                self.command_files.retain(|id, _| *id > prompt.command_id);
            }
            events.push(event);
        }
        if let Some(id) = self.pending_gate {
            let decision = if self.cancel_requested {
                "cancel"
            } else {
                "go"
            };
            // A single short record is atomic on the nonblocking FIFO. Retry
            // a full pipe on a later poll without blocking terminal input.
            match self
                .control
                .write_all(format!("{id} {decision}\n").as_bytes())
            {
                Ok(()) => {
                    self.started_command = Some(id);
                    self.pending_gate = None;
                }
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
                Err(error) => {
                    self.pending_gate = None;
                    events.push(SubshellEvent::Error(error.to_string()));
                }
            }
        }
        events
    }

    pub fn resize(&self, rows: u16, columns: u16) -> io::Result<()> {
        self.process.resize(rows, columns)
    }

    /// Send terminal input. Conservatively block injection after partial input:
    /// a running program may leave typeahead for the shell's line editor.
    pub fn write(&mut self, bytes: &[u8]) -> io::Result<()> {
        // Cancel queued commands through their private launch gate. A terminal
        // interrupt before the line editor finishes can lose the protocol ID.
        if bytes == [3]
            && self.awaiting_command.is_some()
            && self.started_command != self.awaiting_command
        {
            self.cancel_requested = true;
            self.incomplete_input = false;
            self.at_prompt = false;
            return Ok(());
        }
        if bytes == [3]
            && self.dialect == ShellDialect::Fish
            && self.at_prompt
            && self.process.owns_terminal()
        {
            // Sending VINTR would let the terminal flush the following escape
            // sequence. The binding itself implements explicit cancellation.
            self.write_response(b"\x1b[24;8~")?;
        } else {
            self.write_response(bytes)?;
        }
        if !bytes.is_empty() {
            self.at_prompt = false;
            for byte in bytes {
                self.incomplete_input = !matches!(byte, b'\r' | b'\n' | 3 | 4);
            }
            if bytes == [3] {
                self.cancel_requested = true;
                self.interrupt_sent = true;
            }
        }
        Ok(())
    }

    /// Send terminal query replies without treating them as an edited command.
    pub fn write_response(&self, bytes: &[u8]) -> io::Result<()> {
        self.process.write(bytes)
    }

    pub fn interrupt(&mut self) -> io::Result<()> {
        self.write(&[3])
    }

    /// Source a private script in the existing shell so variables, functions and
    /// directory changes persist. The script remains alive until a prompt arrives.
    pub fn run_command(&mut self, command: &str) -> io::Result<()> {
        if !self.at_prompt() {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "shell is busy or has unfinished input",
            ));
        }
        if command.len() > INPUT_LIMIT || command.contains('\0') {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "shell command exceeds 64 KiB or contains NUL",
            ));
        }
        if self.command_files.len() >= 128 {
            return Err(io::Error::other(
                "too many unacknowledged shell commands; restart the shell",
            ));
        }
        let id = self.next_command_id;
        self.next_command_id = id
            .checked_add(1)
            .ok_or_else(|| io::Error::other("shell command IDs exhausted"))?;
        let script = integration::command_script(command, self.dialect);
        let mut file = tempfile::Builder::new()
            .prefix("command-")
            .tempfile_in(self.files.path())?;
        file.write_all(&script)?;
        file.flush()?;
        // Assign the protocol ID outside the sourced file: Fish parses the
        // entire file first, so a syntax error would otherwise skip its prelude.
        // Only an ASCII basename traverses the terminal input parser. The
        // private directory may itself contain control or non-UTF-8 bytes.
        let line = integration::command_line(
            id,
            file.path().file_name().expect("temporary filename"),
            self.dialect,
        );
        self.write(&line)?;
        self.awaiting_command = Some(id);
        self.started_command = None;
        self.cancel_requested = false;
        self.interrupt_sent = false;
        self.command_files.insert(id, file);
        Ok(())
    }

    pub fn synchronize_directory(&mut self, directory: &Path) -> io::Result<bool> {
        if self
            .prompt
            .as_ref()
            .is_some_and(|prompt| prompt.directory == directory)
        {
            return Ok(false);
        }
        if !directory.is_absolute() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "shell directory must be absolute",
            ));
        }
        // A native argument reference is expanded by command_script without
        // interpreting the directory as shell syntax.
        self.run_command(&format!(
            "cd -- {}",
            crate::quote_native_argument(directory.as_os_str(), self.dialect)
        ))?;
        Ok(true)
    }

    pub fn shutdown(&mut self) {
        self.process.shutdown();
    }
}

struct PromptDecoder {
    prefix: Vec<u8>,
    pending: Vec<u8>,
}

impl PromptDecoder {
    fn new(nonce: &str) -> Self {
        Self {
            prefix: format!("\x1b]777;rc;{nonce};").into_bytes(),
            pending: Vec::new(),
        }
    }

    fn feed(&mut self, bytes: &[u8]) -> Vec<TransportEvent> {
        let mut events = Vec::new();
        let mut output = Vec::new();
        for byte in bytes {
            if self.pending.is_empty() && *byte != self.prefix[0] {
                output.push(*byte);
                continue;
            }
            self.pending.push(*byte);
            if self.pending.len() <= self.prefix.len() {
                if !self.prefix.starts_with(&self.pending) {
                    let restart = self.pending.last() == self.prefix.first();
                    let length = self.pending.len() - usize::from(restart);
                    output.extend(self.pending.drain(..length));
                }
            } else if *byte == 7 {
                if let Some(prompt) = self.parse_prompt() {
                    if !output.is_empty() {
                        events.push(SubshellEvent::Output(std::mem::take(&mut output)).into());
                    }
                    events.push(prompt);
                } else {
                    output.extend_from_slice(&self.pending);
                }
                self.pending.clear();
            } else if self.pending.len() >= PROTOCOL_LIMIT {
                output.append(&mut self.pending);
            }
        }
        if !output.is_empty() {
            events.push(SubshellEvent::Output(output).into());
        }
        events
    }

    fn parse_prompt(&self) -> Option<TransportEvent> {
        let payload = &self.pending[self.prefix.len()..self.pending.len() - 1];
        if let Some(id) = payload.strip_prefix(b"s") {
            return Some(TransportEvent::Started(
                std::str::from_utf8(id).ok()?.parse().ok()?,
            ));
        }
        let mut fields = payload.splitn(3, |byte| *byte == b';');
        let id = std::str::from_utf8(fields.next()?).ok()?;
        let redraw = id.starts_with('r');
        let prepared = id.starts_with('p');
        let command_id = if redraw || prepared { &id[1..] } else { id }
            .parse()
            .ok()?;
        let mut exit_status: i32 = std::str::from_utf8(fields.next()?).ok()?.parse().ok()?;
        // Korn shell reports a terminating signal as 256 + signal, while
        // other supported shells use 128 + signal.
        if (256..=383).contains(&exit_status) {
            exit_status -= 128;
        }
        if !(0..=255).contains(&exit_status) {
            return None;
        }
        let hex = std::str::from_utf8(fields.next()?).ok()?;
        let path =
            crate::native_arguments::decode_native_variable(&format!("RC_NATIVE_HEX_{hex}"))?;
        let directory = PathBuf::from(path);
        if !directory.is_absolute() {
            return None;
        }
        let prompt = ShellPrompt {
            command_id,
            directory,
            exit_status,
        };
        Some(if redraw {
            TransportEvent::Redraw(prompt)
        } else if prepared {
            TransportEvent::Prepared(prompt)
        } else {
            SubshellEvent::Prompt(prompt).into()
        })
    }
}

#[cfg(test)]
mod tests;

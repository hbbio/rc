//! Unix terminal sessions keep draining output and answering queries while
//! hidden. Their IDs, placement and keyboard focus belong to the file manager.
use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};

use anyhow::Result;
use crossterm::event::{Event, KeyEventKind, MouseEventKind};
use ratatui::Frame;
use ratatui::layout::{Position, Rect};
use rc_core::keymap::{KeyChord, KeyCode, KeyCommand, KeyContext, Keymap};
use rc_core::{
    AppState, ExternalEditRequest, Route, TerminalId, TerminalLaunch, TerminalRequest,
    sanitize_display_field,
};
use rc_shell::pty::{PtyEvent, PtyProcess};

use crate::terminal::{TerminalView, dimensions};
use crate::{InputCompatibility, map_key_event_to_chord};

#[derive(Default)]
pub(super) struct TerminalPanes {
    sessions: HashMap<TerminalId, TerminalSession>,
}

struct TerminalSession {
    process: PtyProcess,
    view: TerminalView,
    completion: Completion,
    pending_input: Vec<u8>,
}

// Keep only the data needed on exit. In particular, program arguments do
// not need to stay in memory throughout a long-lived session.
enum Completion {
    Refresh(PathBuf),
    Edit(ExternalEditRequest),
}

impl Completion {
    fn cwd(&self) -> &Path {
        match self {
            Self::Refresh(cwd) => cwd,
            Self::Edit(request) => &request.cwd,
        }
    }
}

impl TerminalPanes {
    pub fn update(&mut self, state: &mut AppState, viewport: Rect) {
        match state.take_terminal_request() {
            Some(TerminalRequest::Open { panel, launch }) => {
                let body = rc_ui::terminal_body(viewport, state, panel);
                match TerminalSession::spawn(state, launch, body) {
                    Ok((session, title)) => {
                        if let Some(id) = state.terminal_started(panel, &title) {
                            self.sessions.insert(id, session);
                        }
                    }
                    Err(error) => state.set_status(format!(
                        "Cannot open terminal: {}",
                        sanitize_display_field(&error.to_string())
                    )),
                }
            }
            Some(TerminalRequest::Close(id)) => {
                if let Some(mut session) = self.sessions.remove(&id) {
                    session.finish(state, id, Ok(None));
                }
            }
            None => {}
        }

        let visible = state
            .visible_terminal()
            .map(|(panel, id)| (id, rc_ui::terminal_body(viewport, state, panel)));
        self.sessions.retain(|&id, session| {
            let body = visible
                .filter(|&(current, _)| current == id)
                .map(|(_, area)| area);
            match session.tick(body) {
                Ok(None) => true,
                result => {
                    session.finish(state, id, result);
                    false
                }
            }
        });
    }

    pub fn render(&self, frame: &mut Frame, state: &AppState) {
        rc_ui::render_with_terminals(frame, state, |frame, id, area, focused| {
            if let Some(session) = self.sessions.get(&id) {
                session.view.render(frame, area, focused);
            }
        });
    }

    /// Return events that still belong to the file manager. Modals always win.
    pub fn input(
        &mut self,
        event: Event,
        state: &mut AppState,
        keymap: &Keymap,
        viewport: Rect,
    ) -> Option<Event> {
        if !matches!(state.top_route(), Route::FileManager) {
            return Some(event);
        }
        let Some((panel, id)) = state.visible_terminal() else {
            return Some(event);
        };
        let body = rc_ui::terminal_body(viewport, state, panel);
        match &event {
            Event::Mouse(mouse) => {
                if !body.contains(Position::new(mouse.column, mouse.row)) {
                    if matches!(mouse.kind, MouseEventKind::Down(_)) {
                        state.focus_listing();
                    }
                    return Some(event);
                }
                if matches!(mouse.kind, MouseEventKind::Down(_)) {
                    state.focus_terminal();
                }
            }
            _ if state.focused_terminal() != Some(id) => return Some(event),
            Event::Key(key) if key.kind != KeyEventKind::Release => {
                let compatibility = InputCompatibility {
                    macos_option_symbols: state.settings().configuration.macos_option_symbols,
                };
                if map_key_event_to_chord(*key, compatibility)
                    .is_some_and(|chord| returns_to_files(state, keymap, chord))
                {
                    state.focus_listing();
                    return None;
                }
            }
            _ => {}
        }
        if let Some(session) = self.sessions.get_mut(&id)
            && let Err(error) = session.input(event, body)
        {
            state.set_status(sanitize_display_field(&error.to_string()));
        }
        None
    }
}

fn returns_to_files(state: &AppState, keymap: &Keymap, chord: KeyChord) -> bool {
    let bound = |key| {
        state.resolve_key_command(keymap, KeyContext::Terminal, key)
            == Some(&KeyCommand::PanelOther)
    };
    if bound(chord) {
        return true;
    }
    // Unix Crossterm reports Ctrl-\ through Ctrl-_ as Ctrl-4 through Ctrl-7.
    // Keep the symbolic bindings usable on terminals with either encoding.
    if chord.modifiers.ctrl
        && let KeyCode::Char(digit @ '4'..='7') = chord.code
    {
        return bound(KeyChord {
            code: KeyCode::Char(char::from(b'\\' + (digit as u8 - b'4'))),
            ..chord
        });
    }
    false
}

impl TerminalSession {
    fn spawn(state: &AppState, launch: TerminalLaunch, body: Rect) -> Result<(Self, String)> {
        let (rows, cols) = dimensions(body);
        let (program, args, completion, title) = match launch {
            TerminalLaunch::Shell { cwd } => {
                let shell = rc_shell::resolve_shell(&state.settings().shell, &cwd)?.shell;
                // A shell attached to a TTY is interactive. Unlike Ctrl+O this
                // session has no private prompt protocol and never receives cd.
                (
                    shell.program.into_os_string(),
                    Vec::new(),
                    Completion::Refresh(cwd),
                    format!("Terminal · {}", shell.identity),
                )
            }
            TerminalLaunch::Program {
                executable,
                args,
                cwd,
            } => {
                let name = Path::new(&executable)
                    .file_name()
                    .unwrap_or(&executable)
                    .to_string_lossy();
                let title = format!("Program · {name}");
                (executable, args, Completion::Refresh(cwd), title)
            }
            TerminalLaunch::Editor(request) => {
                let command = crate::resolve_external_editor_process_command(&request)?;
                let filename = request
                    .path
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy();
                let title = format!("Editor · {filename}");
                (
                    command.program.into(),
                    command.args,
                    Completion::Edit(request),
                    title,
                )
            }
        };
        let process = PtyProcess::spawn(&program, &args, completion.cwd(), rows, cols)?;
        Ok((
            Self {
                process,
                view: TerminalView::new(rows, cols),
                completion,
                pending_input: Vec::new(),
            },
            title,
        ))
    }

    fn input(&mut self, event: Event, body: Rect) -> io::Result<()> {
        if let Some(bytes) = self.view.input(event, body)? {
            self.view.live();
            self.send(&bytes)?;
        }
        Ok(())
    }

    fn send(&mut self, bytes: &[u8]) -> io::Result<()> {
        if self.pending_input.is_empty() {
            match self.process.write(bytes) {
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
                result => return result,
            }
        }
        if self.pending_input.len() + bytes.len() > 64 * 1024 {
            return Err(io::Error::other("Terminal input queue is full"));
        }
        self.pending_input.extend_from_slice(bytes);
        Ok(())
    }

    fn tick(&mut self, body: Option<Rect>) -> io::Result<Option<i32>> {
        if let Some(body) = body.filter(|rect| !rect.is_empty()) {
            let (rows, cols) = dimensions(body);
            let (old_rows, old_cols) = self.view.screen().size();
            if (rows, cols) != (old_rows.get(), old_cols.get()) {
                self.process.resize(rows, cols)?;
                self.view.resize(rows, cols);
            }
        }
        if !self.pending_input.is_empty() {
            match self.process.write(&self.pending_input) {
                Ok(()) => self.pending_input.clear(),
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
                Err(e) => return Err(e),
            }
        }
        for event in self.process.poll() {
            match event {
                PtyEvent::Output(bytes) => {
                    let replies = self.view.process(&bytes);
                    if !replies.is_empty() {
                        // The program may already have exited while its final
                        // output is draining. Let the exit event determine status.
                        if let Err(error) = self.send(&replies)
                            && error.kind() != io::ErrorKind::BrokenPipe
                        {
                            return Err(error);
                        }
                    }
                }
                PtyEvent::Error(error) => return Err(io::Error::other(error)),
                PtyEvent::Exited(code) => return Ok(Some(code)),
            }
        }
        Ok(None)
    }

    fn finish(&mut self, state: &mut AppState, id: TerminalId, status: io::Result<Option<i32>>) {
        self.process.shutdown();
        state.terminal_exited(id);
        if let Completion::Edit(request) = &self.completion {
            crate::finish_editor(state, request, matches!(status, Ok(Some(0))));
        }
        state.refresh_panels_in_directory(self.completion.cwd());
        state.set_status(match status {
            Ok(Some(code)) => format!("Terminal exited ({code})"),
            Err(error) => format!(
                "Terminal closed: {}",
                sanitize_display_field(&error.to_string())
            ),
            Ok(None) => "Terminal closed".into(),
        });
    }
}

#[cfg(test)]
mod tests;

//! Panel placement and keyboard focus. The application owns the actual PTYs.
use std::ffi::OsString;

use crate::*;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct TerminalId(u64);

#[derive(Debug)]
pub enum TerminalLaunch {
    Shell {
        cwd: PathBuf,
    },
    Editor(ExternalEditRequest),
    Program {
        executable: OsString,
        args: Vec<OsString>,
        cwd: PathBuf,
    },
}

#[derive(Debug)]
pub enum TerminalRequest {
    Open {
        panel: ActivePanel,
        launch: TerminalLaunch,
    },
    Close(TerminalId),
}

#[derive(Debug)]
struct AttachedTerminal {
    id: TerminalId,
    title: String,
}

#[derive(Debug, Default)]
pub(crate) struct TerminalPanes {
    // Replacing a view hides its terminal. Only a process exit frees the slot.
    slots: [Option<AttachedTerminal>; 2],
    next_id: u64,
    focus: Option<TerminalId>,
    pending: Option<TerminalRequest>,
}

impl TerminalPanes {
    pub(crate) fn swap(&mut self) {
        self.slots.swap(0, 1);
    }
}

impl AppState {
    pub fn terminal_id(&self, panel: ActivePanel) -> Option<TerminalId> {
        self.terminals.slots[panel.index()].as_ref().map(|t| t.id)
    }

    pub fn terminal_title(&self, panel: ActivePanel) -> Option<&str> {
        self.terminals.slots[panel.index()]
            .as_ref()
            .map(|t| t.title.as_str())
    }

    pub fn has_terminals(&self) -> bool {
        self.terminals.slots.iter().any(Option::is_some)
    }

    pub fn visible_terminal(&self) -> Option<(ActivePanel, TerminalId)> {
        [ActivePanel::Left, ActivePanel::Right]
            .into_iter()
            .find_map(|panel| match self.panel_view_mode(panel) {
                PanelViewMode::Terminal(id) => Some((panel, id)),
                _ => None,
            })
    }

    pub fn focused_terminal(&self) -> Option<TerminalId> {
        self.terminals.focus.filter(|&id| {
            matches!(self.top_route(), Route::FileManager)
                && self.panel_views.contains(&PanelViewMode::Terminal(id))
        })
    }

    pub fn focus_terminal(&mut self) {
        if let Some((_, id)) = self.visible_terminal() {
            self.clear_xmap();
            self.terminals.focus = Some(id);
        }
    }

    pub fn focus_listing(&mut self) {
        self.terminals.focus = None;
    }

    pub(crate) fn open_terminal(&mut self, panel: ActivePanel) {
        if let Some(id) = self.terminal_id(panel) {
            self.show_terminal(panel, id);
        } else if !cfg!(unix) {
            self.set_status("Terminal panes require Unix");
        } else if self.panels[panel.index()].is_virtual() {
            self.set_status("Open a terminal in a local directory");
        } else {
            let cwd = self.panels[panel.index()].local_directory().to_owned();
            self.launch_in_pane(panel, TerminalLaunch::Shell { cwd });
        }
    }

    pub(crate) fn open_run_in_pane(&mut self) {
        let panel = self.active_panel.other();
        if self.terminal_slot_available(panel) {
            let cwd = self.active_panel().local_directory().to_owned();
            self.set_status(format!(
                "Run from {}",
                sanitize_display_field(&cwd.to_string_lossy())
            ));
            self.run_in_pane_dialog(panel, cwd, String::new());
        }
    }

    fn run_in_pane_dialog(&mut self, panel: ActivePanel, cwd: PathBuf, value: String) {
        self.push_dialog(
            DialogState::input(
                format!("Run in {} pane", panel.label()),
                "Program and arguments (quote paths with spaces)",
                value,
            ),
            PendingDialogAction::RunInPane { panel, cwd },
        );
    }

    pub fn paste_run_in_pane(&mut self, text: &str) {
        let Some(Route::Dialog(dialog)) = self.routes.last_mut() else {
            return;
        };
        if !matches!(dialog.action(), Some(PendingDialogAction::RunInPane { .. })) {
            return;
        }
        if let DialogKind::Input(input) = &mut dialog.state.kind {
            match sanitize_paste(text) {
                Ok(value)
                    if input.value.len().saturating_add(value.len())
                        <= COMMAND_BUFFER_LIMIT_BYTES =>
                {
                    input.value.push_str(&value)
                }
                Ok(_) => self.set_status("Command exceeds 64 KiB"),
                Err(message) => self.set_status(message),
            }
        }
    }

    pub(crate) fn run_in_pane(&mut self, panel: ActivePanel, cwd: PathBuf, command: String) {
        if !self.terminal_slot_available(panel) {
            return;
        }
        // Split once into native arguments without evaluating shell syntax.
        let Some(words) = shlex::split(&command) else {
            self.run_in_pane_dialog(panel, cwd, command);
            self.set_status("Check quotes and escapes in the program arguments");
            return;
        };
        let mut args = words.into_iter().map(OsString::from);
        let Some(executable) = args.next().filter(|word| !word.is_empty()) else {
            self.set_status("No program specified");
            return;
        };
        self.launch_in_pane(
            panel,
            TerminalLaunch::Program {
                executable,
                args: args.collect(),
                cwd,
            },
        );
    }

    pub(crate) fn terminal_slot_available(&mut self, panel: ActivePanel) -> bool {
        if !cfg!(unix) {
            self.set_status("Terminal panes require Unix");
            return false;
        }
        if let Some(title) = self.terminal_title(panel) {
            self.set_status(format!(
                "{} pane already has {title}. Resume it or choose Close terminal first",
                panel.label()
            ));
            return false;
        }
        true
    }

    pub(crate) fn launch_in_pane(&mut self, panel: ActivePanel, launch: TerminalLaunch) {
        self.terminals.pending = Some(TerminalRequest::Open { panel, launch });
    }

    pub fn take_terminal_request(&mut self) -> Option<TerminalRequest> {
        self.terminals.pending.take()
    }

    /// Commit a new placement only after the process has started successfully.
    pub fn terminal_started(&mut self, panel: ActivePanel, title: &str) -> Option<TerminalId> {
        if self.terminal_id(panel).is_some() {
            return None;
        }
        self.terminals.next_id += 1;
        let id = TerminalId(self.terminals.next_id);
        self.terminals.slots[panel.index()] = Some(AttachedTerminal {
            id,
            title: sanitize_display_field(title),
        });
        self.show_terminal(panel, id);
        Some(id)
    }

    pub(crate) fn show_terminal(&mut self, panel: ActivePanel, id: TerminalId) {
        if self.terminal_id(panel) != Some(id) {
            return;
        }
        // Keep one listing for file commands and the independent Ctrl+O shell.
        let listing = panel.other();
        self.deactivate_quick_view(listing);
        self.deactivate_quick_view(panel);
        self.panel_views[listing.index()] = PanelViewMode::Listing;
        self.panel_views[panel.index()] = PanelViewMode::Terminal(id);
        self.active_panel = listing;
        self.focus_terminal();
        self.set_status(format!("{} panel: terminal", panel.label()));
    }

    pub(crate) fn confirm_close_terminal(&mut self, panel: ActivePanel) {
        let Some(id) = self.terminal_id(panel) else {
            self.set_status(format!("No terminal in the {} panel", panel.label()));
            return;
        };
        self.push_dialog(
            DialogState::confirm(
                "Close terminal",
                format!(
                    "Stop the {} terminal and its running program?",
                    panel.label()
                ),
            ),
            PendingDialogAction::CloseTerminal(id),
        );
    }

    pub(crate) fn close_terminal(&mut self, id: TerminalId) {
        if self.terminals.slots.iter().flatten().any(|t| t.id == id) {
            self.terminals.pending = Some(TerminalRequest::Close(id));
        }
    }

    pub fn terminal_exited(&mut self, id: TerminalId) {
        for panel in [ActivePanel::Left, ActivePanel::Right] {
            if self.terminal_id(panel) == Some(id) {
                self.terminals.slots[panel.index()] = None;
                if self.panel_view_mode(panel) == PanelViewMode::Terminal(id) {
                    self.panel_views[panel.index()] = PanelViewMode::Listing;
                }
            }
        }
        if self.terminals.focus == Some(id) {
            self.focus_listing();
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use ActivePanel::{Left, Right};

    #[test]
    fn focus_is_independent_of_listing_and_hidden_sessions_follow_swaps() {
        let files = tempfile::tempdir().unwrap();
        let mut app = AppState::new(files.path().to_owned()).unwrap();
        app.panels[Right.index()].cwd = files.path().join("other");
        let list = app.panels[Right.index()].cwd.clone();
        app.apply(AppCommand::OpenOtherTerminal).unwrap();
        assert!(
            matches!(app.take_terminal_request(), Some(TerminalRequest::Open {
            panel: Right, launch: TerminalLaunch::Shell {cwd}
        }) if cwd == list)
        );
        assert_eq!(app.panel_view_mode(Right), PanelViewMode::Listing);
        let id = app.terminal_started(Right, "sh").unwrap();
        assert_eq!(app.key_context(), KeyContext::Terminal);
        assert_eq!(app.active_panel, Left);
        app.apply(AppCommand::SwitchPanel).unwrap();
        assert_eq!(app.key_context(), KeyContext::FileManager);
        app.apply(AppCommand::SwitchPanel).unwrap();
        assert_eq!(app.focused_terminal(), Some(id));
        app.focus_listing();
        app.apply(AppCommand::SetOtherPanelView(PanelViewMode::Info))
            .unwrap();
        assert_eq!(app.visible_terminal(), None);
        app.apply(AppCommand::SwapPanels).unwrap();
        assert_eq!(app.terminal_id(Left), Some(id));
        app.apply(AppCommand::OpenOtherTerminal).unwrap();
        assert!(app.take_terminal_request().is_none());
        assert_eq!(app.visible_terminal(), Some((Left, id)));
        assert_eq!(app.active_panel, Right);
        app.focus_listing();
        let other = app.terminal_started(Right, "other").unwrap();
        assert_eq!(app.panel_view_mode(Left), PanelViewMode::Listing);
        app.terminal_exited(id);
        assert_eq!(app.focused_terminal(), Some(other));
        assert_eq!(app.panels[Left.index()].cwd, list);
        app.terminal_exited(other);
        assert!(!app.has_terminals());
        assert_eq!(app.key_context(), KeyContext::FileManager);
        assert_eq!(app.panel_view_mode(Right), PanelViewMode::Listing);
    }

    #[test]
    fn closing_and_quitting_confirm_even_when_hidden_and_ignore_stale_ids() {
        let files = tempfile::tempdir().unwrap();
        let mut app = AppState::new(files.path().to_owned()).unwrap();
        let id = app.terminal_started(Right, "sh").unwrap();
        app.set_panel_view_mode(Right, PanelViewMode::Listing);
        app.settings_mut().confirmation.confirm_quit = false;
        assert_eq!(app.apply(AppCommand::Quit).unwrap(), ApplyResult::Continue);
        assert!(matches!(app.top_route(), Route::Dialog(_)));
        app.apply(AppCommand::DialogCancel).unwrap();
        let close = AppCommand::Panel(Right, PanelCommand::CloseTerminal);
        app.apply(close).unwrap();
        app.apply(AppCommand::DialogCancel).unwrap();
        assert_eq!(app.terminal_id(Right), Some(id));
        assert!(app.take_terminal_request().is_none());
        app.apply(close).unwrap();
        app.terminal_exited(id);
        let replacement = app.terminal_started(Right, "new").unwrap();
        assert_eq!(app.focused_terminal(), None);
        app.apply(AppCommand::DialogAccept).unwrap();
        assert!(app.take_terminal_request().is_none());
        app.apply(close).unwrap();
        app.apply(AppCommand::DialogAccept).unwrap();
        assert!(
            matches!(app.take_terminal_request(),Some(TerminalRequest::Close(closed)) if closed == replacement)
        );
    }

    #[test]
    fn terminal_escape_remapping_returns_the_original_key_to_the_program() {
        let mut map = Keymap::bundled_mc_default().unwrap();
        let ctrl = |ch| KeyChord {
            code: KeyCode::Char(ch),
            modifiers: KeyModifiers {
                ctrl: true,
                ..Default::default()
            },
        };
        let context = KeyContext::Terminal;
        assert_eq!(
            map.resolve(context, ctrl(']')),
            Some(&keymap::KeyCommand::PanelOther)
        );
        map.merge_from(&Keymap::parse("[terminal]\nPanelOther = ctrl-g").unwrap());
        assert!(map.resolve(context, ctrl(']')).is_none());
        assert_eq!(
            map.resolve(context, ctrl('g')),
            Some(&keymap::KeyCommand::PanelOther)
        );
        assert!(map.resolve(context, KeyChord::new(KeyCode::Tab)).is_none());
    }
}

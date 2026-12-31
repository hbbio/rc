use super::*;
use crossterm::event::{KeyCode as Key, KeyEvent, KeyModifiers, MouseButton, MouseEvent};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use rc_core::{ActivePanel, AppCommand, PanelCommand, PanelViewMode};
use rc_shell::{ShellDialect, ShellHistoryMode, ShellSettings};
use std::time::{Duration, Instant};

const VIEWPORT: Rect = Rect::new(0, 0, 100, 28);

fn setup() -> (tempfile::TempDir, AppState, Keymap, TerminalPanes) {
    let dir = tempfile::tempdir().unwrap();
    let mut state = AppState::new(dir.path().canonicalize().unwrap()).unwrap();
    state.settings_mut().shell =
        ShellSettings::custom("/bin/sh", ShellDialect::Posix, None, ShellHistoryMode::Off).unwrap();
    let map = Keymap::bundled_mc_default().unwrap();
    state.set_keybinding_hints_from_keymap(&map);
    (dir, state, map, TerminalPanes::default())
}

fn pump(
    panes: &mut TerminalPanes,
    state: &mut AppState,
    viewport: Rect,
    ready: impl Fn(&TerminalPanes) -> bool,
) {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        panes.update(state, viewport);
        if ready(panes) {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "terminal timeout: {} {:?}",
            state.status_line,
            panes
                .sessions
                .values()
                .map(|t| t.view.screen().contents())
                .collect::<Vec<_>>()
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn key(code: Key, modifiers: KeyModifiers) -> Event {
    Event::Key(KeyEvent::new(code, modifiers))
}

#[test]
fn shell_keeps_its_directory_and_drains_output_while_hidden() {
    let (dir, mut state, keymap, mut panes) = setup();
    let nested = state.active_panel().cwd.join("nested");
    std::fs::create_dir(&nested).unwrap();
    state.panels[1].cwd = nested.clone();
    state.apply(AppCommand::OpenOtherTerminal).unwrap();
    panes.update(&mut state, VIEWPORT);
    let id = state.focused_terminal().unwrap();
    let pid = panes.sessions[&id].process.process_id();
    let send = |panes: &mut TerminalPanes, state: &mut AppState, event| {
        assert!(panes.input(event, state, &keymap, VIEWPORT).is_none());
    };
    send(
        &mut panes,
        &mut state,
        Event::Paste("printf '%s%s' PANE READY; pwd > cwd".into()),
    );
    send(&mut panes, &mut state, key(Key::Enter, KeyModifiers::NONE));
    send(
        &mut panes,
        &mut state,
        key(Key::Char('5'), KeyModifiers::CONTROL),
    );
    assert_eq!(state.focused_terminal(), None);
    let tab = key(Key::Tab, KeyModifiers::NONE);
    assert_eq!(
        panes.input(tab.clone(), &mut state, &keymap, VIEWPORT),
        Some(tab.clone())
    );
    state
        .apply(AppCommand::Panel(
            ActivePanel::Right,
            PanelCommand::SetView(PanelViewMode::Listing),
        ))
        .unwrap();
    assert_eq!(state.visible_terminal(), None);
    pump(&mut panes, &mut state, VIEWPORT, |panes| {
        panes.sessions[&id]
            .view
            .screen()
            .contents()
            .contains("PANEREADY")
            && std::fs::read_to_string(nested.join("cwd")).is_ok_and(|s| !s.is_empty())
    });
    assert_eq!(
        std::fs::read_to_string(nested.join("cwd")).unwrap().trim(),
        nested.to_str().unwrap()
    );
    assert_eq!(state.active_panel().cwd, dir.path().canonicalize().unwrap());
    state.apply(AppCommand::OpenOtherTerminal).unwrap();
    assert_eq!(state.focused_terminal(), Some(id));
    let resized = Rect::new(0, 0, 81, 21);
    panes.update(&mut state, resized);
    let body = rc_ui::terminal_body(resized, &state, ActivePanel::Right);
    let screen = panes.sessions[&id].view.screen();
    assert_eq!(screen.size().0.get(), body.height);
    assert_eq!(screen.size().1.get(), body.width);
    assert_eq!(panes.sessions[&id].process.process_id(), pid);
    let mut terminal = Terminal::new(TestBackend::new(81, 21)).unwrap();
    terminal.draw(|frame| panes.render(frame, &state)).unwrap();
    let cursor = terminal.get_cursor_position().unwrap();
    assert!(body.contains(cursor));
    let click = |column, row| {
        Event::Mouse(MouseEvent {
            column,
            row,
            kind: MouseEventKind::Down(MouseButton::Left),
            modifiers: KeyModifiers::NONE,
        })
    };
    assert!(
        panes
            .input(click(2, 3), &mut state, &keymap, resized)
            .is_some()
    );
    assert_eq!(state.focused_terminal(), None);
    assert!(
        panes
            .input(click(body.x, body.y), &mut state, &keymap, resized)
            .is_none()
    );
    assert_eq!(state.focused_terminal(), Some(id));
    state.apply(AppCommand::OpenMenuBar).unwrap();
    assert_eq!(
        panes.input(tab.clone(), &mut state, &keymap, resized),
        Some(tab)
    );
    state.apply(AppCommand::CloseMenu).unwrap();
    send(&mut panes, &mut state, Event::Paste("exit 7".into()));
    send(&mut panes, &mut state, key(Key::Enter, KeyModifiers::NONE));
    pump(&mut panes, &mut state, resized, |p| p.sessions.is_empty());
    assert_eq!(
        state.panel_view_mode(ActivePanel::Right),
        PanelViewMode::Listing
    );
    assert_eq!(state.panels[1].cwd, nested);
    assert!(state.status_line.contains("(7)"));
}

#[test]
fn missing_shell_does_not_replace_the_view_or_capture_input() {
    let (_dir, mut state, _, mut panes) = setup();
    state.settings_mut().shell = ShellSettings::custom(
        "/nonexistent/rc-test-no-shell",
        ShellDialect::Posix,
        None,
        ShellHistoryMode::Off,
    )
    .unwrap();
    state
        .apply(AppCommand::SetOtherPanelView(PanelViewMode::Info))
        .unwrap();
    state.apply(AppCommand::OpenOtherTerminal).unwrap();
    panes.update(&mut state, VIEWPORT);
    assert!(panes.sessions.is_empty());
    assert_eq!(
        state.panel_view_mode(ActivePanel::Right),
        PanelViewMode::Info
    );
    assert_eq!(state.key_context(), KeyContext::FileManager);
    assert!(state.status_line.contains("Cannot open terminal"));
}

#[test]
fn pane_editor_receives_literal_path_and_owns_special_keys_until_successful_exit() {
    let (_dir, mut state, map, mut panes) = setup();
    let path = state.active_panel().cwd.join("a '$HOME; notes.txt");
    std::fs::write(&path, "before").unwrap();
    let panel = state.active_panel_mut();
    panel.refresh().unwrap();
    panel.cursor = panel.entries.iter().position(|e| e.path == path).unwrap();
    state.settings_mut().configuration.editor_command = Some(
        r#"/bin/sh -c 'test -t 0 && stty raw -echo && printf "\033[?1049hEDITOR" && dd bs=1 count=7 of="$1" 2>/dev/null' editor {path}"#.into(),
    );
    state.apply(AppCommand::EditInOtherPane).unwrap();
    assert!(state.take_pending_external_edit_requests().is_empty());
    pump(&mut panes, &mut state, VIEWPORT, |p| {
        p.sessions.values().any(|s| {
            s.view.screen().alternate_screen() && s.view.screen().contents().contains("EDITOR")
        })
    });
    let id = state.focused_terminal().unwrap();
    assert_eq!(state.active_panel, ActivePanel::Left);
    assert_eq!(state.visible_terminal(), Some((ActivePanel::Right, id)));
    let mut send = |event| assert!(panes.input(event, &mut state, &map, VIEWPORT).is_none());
    send(key(Key::Tab, KeyModifiers::NONE));
    send(key(Key::Esc, KeyModifiers::NONE));
    send(key(Key::F(4), KeyModifiers::NONE));
    send(key(Key::Char('o'), KeyModifiers::CONTROL));
    send(key(Key::Char('c'), KeyModifiers::CONTROL));
    pump(&mut panes, &mut state, VIEWPORT, |p| p.sessions.is_empty());
    assert_eq!(std::fs::read(&path).unwrap(), b"\t\x1b\x1bOS\x0f\x03");
    assert!(!state.take_panel_toggle_request());
    assert_eq!(
        state.panel_view_mode(ActivePanel::Right),
        PanelViewMode::Listing
    );
    state.apply(AppCommand::OpenFileHistory).unwrap();
    assert_eq!(state.key_context(), KeyContext::Listbox);
    state.apply(AppCommand::DialogAccept).unwrap();
    let requests = state.take_pending_external_edit_requests();
    assert_eq!(requests[0].path, path);
}

#[test]
fn failed_or_blocked_pane_edits_never_replace_sessions_or_enter_history() {
    let (_dir, mut state, _, mut panes) = setup();
    let path = state.active_panel().cwd.join("test.txt");
    std::fs::write(&path, "original").unwrap();
    let panel = state.active_panel_mut();
    panel.refresh().unwrap();
    panel.cursor = panel.entries.iter().position(|e| e.path == path).unwrap();
    state.settings_mut().configuration.editor_command = Some("/bin/sh -c 'exit 1'".into());
    state.apply(AppCommand::EditInOtherPane).unwrap();
    pump(&mut panes, &mut state, VIEWPORT, |p| p.sessions.is_empty());
    assert!(state.status_line.contains("(1)"), "{}", state.status_line);
    state.apply(AppCommand::OpenFileHistory).unwrap();
    assert_eq!(state.key_context(), KeyContext::FileManager);
    state.apply(AppCommand::OpenOtherTerminal).unwrap();
    panes.update(&mut state, VIEWPORT);
    let id = state.focused_terminal().unwrap();
    state.focus_listing();
    state
        .apply(AppCommand::SetOtherPanelView(PanelViewMode::Listing))
        .unwrap();
    state.apply(AppCommand::EditInOtherPane).unwrap();
    assert!(state.status_line.contains("already has"));
    assert!(state.take_terminal_request().is_none());
    assert_eq!(state.terminal_id(ActivePanel::Right), Some(id));
    assert!(state.take_pending_external_edit_requests().is_empty());
    state
        .apply(AppCommand::Panel(
            ActivePanel::Right,
            PanelCommand::CloseTerminal,
        ))
        .unwrap();
    state.apply(AppCommand::DialogAccept).unwrap();
    panes.update(&mut state, VIEWPORT);
    assert!(panes.sessions.is_empty());
    assert!(!state.has_terminals());
}

#[test]
fn run_in_pane_keeps_arguments_literal_and_uses_the_listing_directory() {
    let (root, mut state, map, mut panes) = setup();
    let tools = root.path().join("tools");
    std::fs::create_dir(&tools).unwrap();
    std::os::unix::fs::symlink("/bin/sh", tools.join("rc-test-shell")).unwrap();
    let elsewhere = root.path().join("elsewhere");
    std::fs::create_dir(&elsewhere).unwrap();
    state.panels[1].cwd = elsewhere.clone();
    state.apply(AppCommand::RunInPane).unwrap();
    assert_eq!(state.key_context(), KeyContext::Input);
    state.paste_run_in_pane(r#"tools/rc-test-shell -c 'test -t 0 && printf ready && read -r answer && printf "%s" "$1:$answer" > result' tool "a $HOME; b""#);
    assert!(state.take_terminal_request().is_none());
    state.apply(AppCommand::DialogAccept).unwrap();
    pump(&mut panes, &mut state, VIEWPORT, |p| {
        p.sessions
            .values()
            .any(|s| s.view.screen().contents().contains("ready"))
    });
    let id = state.focused_terminal().unwrap();
    assert_eq!(state.visible_terminal(), Some((ActivePanel::Right, id)));
    for event in [
        Event::Paste("accepted".into()),
        key(Key::Enter, KeyModifiers::NONE),
    ] {
        assert!(panes.input(event, &mut state, &map, VIEWPORT).is_none());
    }
    pump(&mut panes, &mut state, VIEWPORT, |p| p.sessions.is_empty());
    assert_eq!(
        std::fs::read_to_string(root.path().join("result")).unwrap(),
        "a $HOME; b:accepted"
    );
    assert_eq!(state.panels[1].cwd, elsewhere);
    assert_eq!(
        state.panel_view_mode(ActivePanel::Right),
        PanelViewMode::Listing
    );
    assert!(!state.has_terminals());
}

#[test]
fn program_dialog_requires_explicit_submit_and_preserves_unmatched_quotes() {
    let (_root, mut state, _map, mut panes) = setup();
    state.apply(AppCommand::RunInPane).unwrap();
    state.paste_run_in_pane("bad\0program");
    assert!(state.status_line.contains("NUL"));
    state.paste_run_in_pane("printf\n'unfinished");
    assert_eq!(state.key_context(), KeyContext::Input);
    assert!(state.take_terminal_request().is_none());
    state.apply(AppCommand::DialogAccept).unwrap();
    assert!(state.status_line.contains("quotes"));
    assert!(state.take_terminal_request().is_none());
    state.apply(AppCommand::DialogInputChar('\'')).unwrap();
    state.apply(AppCommand::DialogAccept).unwrap();
    let Some(TerminalRequest::Open {
        launch: TerminalLaunch::Program {
            executable, args, ..
        },
        ..
    }) = state.take_terminal_request()
    else {
        panic!("corrected command should be queued");
    };
    assert_eq!(executable, "printf");
    assert_eq!(args, ["unfinished"]);
    state.apply(AppCommand::RunInPane).unwrap();
    state.paste_run_in_pane("/bin/sh");
    state.apply(AppCommand::DialogCancel).unwrap();
    panes.update(&mut state, VIEWPORT);
    assert!(panes.sessions.is_empty());
    assert_eq!(state.key_context(), KeyContext::FileManager);
}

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

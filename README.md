# rust commander (`rc`)

*rust commander* is a Rust terminal file manager inspired by GNU Midnight Commander. 

![Rust Commander dual-pane terminal interface](https://raw.githubusercontent.com/hbbio/rc/main/assets/rc.png)

See the [wiki](https://github.com/hbbio/rc/wiki) for usage, configuration, architecture, and development checks. Release details live in the [changelog](CHANGELOG.md).

Note: This project has been built for about a year using AI assistance but under human guidance. It is used daily.

## Why try rc?

`rc` is a modern reimplementation of mc in Rust, and its codebase is built on an entirely new architecture.

- **Keep your place while files change.** Native filesystem notifications refresh local panels and the directory tree as builds and other tools change your workspace, preserving your selection and tags.
- **Browse compressed TARs without a full decompressed copy.** Preview files or copy selected members. Gzip and bzip2 TARs use indexed reads after a cancelable scan, without writing a complete decompressed TAR.
- **Jump to a directory by name.** Press `/` and type a directory name for ranked, case-insensitive matches, or enter an exact path.

Existing MC skins, menus, extension rules, and extfs helpers provide a starting point for customization; see the [wiki](https://github.com/hbbio/rc/wiki#configuration-and-mc-customization) for supported behavior.

## Install

Requires Rust 1.100 or newer and an ANSI-compatible terminal.

```sh
cargo install rust-commander --version 0.4.1 --locked
rc
```

The Cargo package is `rust-commander`; the executable is `rc`.

## Terminal panes on Unix (unreleased)

To try terminal panes, [run rc from a checkout](#contribute).

Choose **Left → Terminal** or **Right → Terminal** to start a shell in that panel’s local directory. **Ctrl+X b** opens the opposite panel’s terminal. Each side can keep a session running. One terminal is visible at a time alongside a file listing.

- **Ctrl+]** returns to files. **Tab** from the listing or a click in the terminal restores keyboard focus. While focused, the program receives Tab, Esc, Ctrl+O and function keys. Use Shift+PgUp/PgDn for shell scrollback.
- **File listing** hides a session. **Terminal** resumes it. Exit the program to restore the listing or choose **Close terminal** to stop it after confirmation.
- **Ctrl+O** from the file manager still opens the separate persistent shell. Browsing files never changes a pane shell’s working directory.

Choose **File → Edit in other pane** to open the selected local file in your configured terminal editor, such as Vim, Helix, or Neovim. **F4** keeps its usual behavior, including file associations and graphical editors. Exit the editor to restore the listing. An existing session must be closed before starting a new program on that side.

**Command → Run in pane** (**Ctrl+X w**) launches a program such as `python3 -q` in the active listing’s directory and displays it opposite. Quote arguments with spaces. The program receives its arguments directly. For shell expansion or pipelines, explicitly use `sh -c '...'`.

To give Ctrl+] to your program, set a different return key in your keymap override.

```ini
[terminal]
PanelOther = ctrl-g
```

## Current scope

The persistent shell, remote connections, and extfs integration are Unix-only. Further Windows support is deferred in the [roadmap](ROADMAP.md).

## Contribute

Five Rust crates separate application wiring, core workflows, platform integration, shell transport, and rendering. Shared filesystem interfaces let backends reuse navigation, viewing, and copy workflows.

From a checkout:

```sh
cargo run -p rust-commander --locked
```

## License

[GPL-3.0-or-later](LICENSE), as this project is inspired by [GNU Midnight Commander](https://github.com/MidnightCommander/mc) and directly reuses its themes files and configuration files.

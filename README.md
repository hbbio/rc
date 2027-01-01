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

## Change directory on exit

Use '-P FILE' ('--printwd FILE') to make 'rc' write the active panel's directory to 'FILE' when it exits. Add this function to '~/.bashrc' or '~/.zshrc' so your shell follows it:

```bash
rc() {
    local file dir ret=0
    file="$(mktemp)" || return
    command rc --printwd "$file" "$@" || ret=$?
    LC_ALL=C IFS= read -r -d '' dir < "$file" || true
    rm -f -- "$file"
    if [ -n "$dir" ]; then
        cd -- "$dir"
    fi
    return "$ret"
}
```

The behavior can be turned off in Options > Configuration > "Change directory on exit". Without the shell function, this option does not change your shell's directory. 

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

# rttx

A tiling terminal whose panes keep running on their hosts.

Every pane runs on a small server, `rttx-server`, on the host it belongs to:
this computer, or one reached with `ssh`. The server owns the pane's program,
emulates its terminal and keeps its screen and scrollback. The window, `rttx`,
shows what the servers send and decides how panes are arranged. Close the
window, lose the connection, update the server or crash either part: the
programs keep running and the panes are back as they were.

This is version 2, written anew on [libcosmic] and [alacritty_terminal]. It
shares no code, files or protocol with rttx 1.x and reads none of its
settings.

## What it does

- **Tabs that mix hosts.** A tab is a tree of splits, and every pane in it
  can be on a different host. Hosts are added by their `ssh` destination.
- **Nothing to set up on a host.** The first connection copies the server
  there (`~/.local/share/rttx/server/`), a later one replaces an older
  server without ending its panes. Hosts need Linux on x86_64 and a POSIX
  shell.
- **Sessions that survive.** A pane ends when its program does or when you
  close it, and for no other reason. After a reboot of a host its panes come
  back with their scrollback, in their directories, and commands start again
  where a rule of yours says so (`rerun_rules` in `settings.toml`).
- **One client per pane.** Several computers can use the same host. Each
  sees all of its panes; taking one over takes it from the other client,
  which is told so. Layouts are not shared.
- **Small screens.** When the panes of a tab would get smaller than a
  minimum, the tab shows one of them at a time, with keys and buttons to
  step through. Tabs are in the header bar; the library, the hosts and the
  preferences are in a drawer.
- **A library.** Places to go to, and commands to run or insert, with
  `{{placeholders}}`, tags that tie them to hosts, and a leader key
  (`Ctrl+;`) followed by a shortcut of your choice.
- **The usual.** Search in the scrollback, selection by character, word and
  line, copy on select, a guard against pasting what a shell would run at
  once, links opened with Ctrl and a click, typing into all panes of a tab,
  zoom, colour schemes for light and dark, and shortcuts you can rebind.

## Building

The toolchain is pinned in `rust-toolchain.toml`; [just] runs everything.

```sh
just tools     # once: the tools the recipes use
just ci        # format, lint, spelling, licences, tests, documentation
just dist      # the application and the server, as packaged
just deb       # dist/rttx_*.deb
just rpm       # dist/x86_64/rttx-*.rpm
```

To try it without installing, with its files in a directory of its own:

```sh
just dist
RTTX_HOME=/tmp/rttx-try RTTX_SERVER=target/x86_64-unknown-linux-musl/server/rttx-server \
    target/release/rttx
```

The RPM is built from `packaging/rttx.spec`, which COPR can build from this
repository (`.copr/Makefile`) once internet access during builds is enabled
for the project: the server is linked against musl, for which Fedora ships
no Rust target, so the build fetches the pinned toolchain.

## Files

| What | Where |
| --- | --- |
| Preferences, shortcuts, rules | `~/.config/rttx/settings.toml` |
| Hosts | `~/.config/rttx/hosts.toml` |
| Places and commands | `~/.config/rttx/library.toml` |
| Tabs and layouts | `~/.local/state/rttx/session.json` |
| A server's panes | `~/.local/state/rttx/panes/` on its host |
| Installed servers | `~/.local/share/rttx/server/` on remote hosts |

`rttx-server list` shows the panes of the server on a host and
`rttx-server stop` stops it; with `--close-panes` it ends the panes too.
Set `RTTX_LOG=debug` for more on standard error.

## Limits

- Remote hosts are reached with the system's `ssh` in batch mode: keys or an
  agent, no password prompts.
- Text only: no images in panes.
- One window.
- The shell integration that reports directories and running commands is
  written for bash, zsh and fish; only the one for bash is tested.
- A restored pane has its screen, scrollback, title and modes, but not
  custom tab stops, the title stack or a search in progress.
- A new format of the saved screens starts panes with an empty scrollback
  once after the update that brings it.
- Commands saved to "run in a new pane" are not run yet.

## Layout of the code

| Crate | What it is |
| --- | --- |
| `rttx-proto` | The messages between client and server, and the screen as it is sent |
| `rttx-term` | The terminal: emulation, frames, selection, search, checkpoints |
| `rttx-server` | The server: keeper and worker processes, panes, persistence |
| `rttx-client` | A client's connection to one host: install, update, reconnect |
| `rttx-model` | What a client knows apart from any toolkit: layouts, hosts, library, settings |
| `rttx` | The application |

How the parts work together is described in
[docs/architecture.md](docs/architecture.md).

## Licence

GPL-3.0-or-later.

[libcosmic]: https://github.com/pop-os/libcosmic
[alacritty_terminal]: https://crates.io/crates/alacritty_terminal
[just]: https://just.systems

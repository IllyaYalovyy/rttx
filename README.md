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

## Requirements

To run: Linux on x86_64 with Wayland or X11, graphics drivers for Vulkan or
OpenGL (Mesa has both), `libxkbcommon` and a monospace font. Any current
desktop has all of that. Remote hosts are reached with the system's `ssh`.

To build: a C compiler, `git`, `pkg-config`, the headers of `libxkbcommon`,
[just] and [rustup]. The first build needs the network.

Fedora:

```sh
sudo dnf install gcc git just pkgconf-pkg-config libxkbcommon-devel
```

Debian, Ubuntu, Pop!_OS:

```sh
sudo apt install build-essential git just pkg-config libxkbcommon-dev
```

Where there is no `just` package, `cargo install --locked just` builds it
once Rust is there.

Rust, for your user, if `rustup` is not installed yet:

```sh
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
. "$HOME/.cargo/env"
```

## Build and run

```sh
git clone --branch iced https://github.com/IllyaYalovyy/rttx.git
cd rttx
rustup toolchain install    # the version, components and musl target pinned in rust-toolchain.toml
just run                    # builds the application and the server, then starts it
```

The first build compiles the toolkit and takes a while; later ones are
quick. `just dist` only builds:

| What | Where |
| --- | --- |
| The application | `target/release/rttx` |
| The server, one static executable | `target/x86_64-unknown-linux-musl/server/rttx-server` |

The application looks for the server in the file named by `RTTX_SERVER`,
then next to itself, then on the `PATH`; `just run` names the one it built.

To keep every file of a trial in one directory, set `RTTX_HOME`:

```sh
RTTX_HOME=~/rttx-try just run
```

## Install

For your user, without root; `~/.local/bin` has to be on the `PATH`:

```sh
just dist
just prefix="$HOME/.local" install
rttx
```

This puts `rttx` and `rttx-server` in `~/.local/bin` and adds rttx to the
applications of the desktop. Remove it with:

```sh
rm ~/.local/bin/rttx ~/.local/bin/rttx-server \
    ~/.local/share/applications/io.github.IllyaYalovyy.rttx.desktop \
    ~/.local/share/metainfo/io.github.IllyaYalovyy.rttx.metainfo.xml \
    ~/.local/share/icons/hicolor/scalable/apps/io.github.IllyaYalovyy.rttx.svg
```

Or build a package and install that:

```sh
just tools     # once: cargo-deb, and the tools of the checks
just deb       # dist/rttx_*.deb
just rpm       # dist/x86_64/rttx-*.rpm; needs `sudo dnf builddep packaging/rttx.spec`
```

The RPM is built from `packaging/rttx.spec`, which COPR can build from this
repository (`.copr/Makefile`) once internet access during builds is enabled
for the project: the server is linked against musl, for which Fedora ships
no Rust target, so the build fetches the pinned toolchain.

## First steps

- The `+` in the header bar opens a tab; the button next to it opens the
  drawer with the library, the hosts, the preferences and the shortcuts.
- A host is added in the drawer under Hosts by its `ssh` destination,
  `user@host` or a name from `~/.ssh/config`. It has to accept a key or an
  agent: `ssh -o BatchMode=yes user@host true` must work in a terminal.
  The first connection installs the server there.
- "New tab", "Split right" and "Split down" under a host open a pane on it,
  so one tab can mix hosts.
- Closing the window leaves the panes running; starting rttx again shows
  them as they were.

## Developing

```sh
just tools     # once: the tools the recipes use
just ci        # format, lint, spelling, licences, unused dependencies, tests, documentation
just build     # a debug build, after the quick checks
```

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
[rustup]: https://rustup.rs

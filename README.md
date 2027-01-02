# rttx

A tiling terminal whose panes keep running on their hosts.

Every pane runs on a small server, `rttx-server`, on the host it belongs to:
this computer, or one reached with `ssh`. The server owns the pane's program,
emulates its terminal and keeps its screen and scrollback. The window, `rttx`,
shows what the servers send and decides how panes are arranged. Close the
window, lose the connection, update the server or crash either part: the
programs keep running and the panes are back as they were.

Version 2 is the active Iced/libcosmic development line. GTK4 version 1 is on hold and preserved in the [gtk4 branch](https://github.com/IllyaYalovyy/rttx/tree/gtk4). Version 2 is an alpha release and is distributed as `rttx-iced`. It is written anew on [libcosmic] and [alacritty_terminal]. It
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
- **A history for each pane.** What you ran in a pane is what the Up key
  and the search of its shell bring back there, in bash, zsh and fish,
  also after the shell, the server or the host was restarted. A pane split
  off another starts with that one's history; a pane by itself starts
  with the history your shell has outside rttx, which rttx never writes.
- **Tabs at the left.** Every tab shows its number, whether it is on this
  computer or another and how that host's link stands, its name, and where
  its focused pane is: the host and the directory. A mark at its edge
  tells what goes on in it: a program is writing, something was written
  that you have not seen, or a pane rang its bell.
- **Small screens.** When the panes of a tab would get smaller than a
  minimum, the tab shows one of them at a time, with keys and buttons to
  step through. In a narrow window the list of tabs keeps numbers, icons
  and marks and drops the names; it can be hidden altogether. The library,
  the hosts and the preferences lie over the panes while they are open, so
  that opening them resizes nothing.
- **Sizes that stay.** A pane keeps its size while no window shows it, and
  a window that starts again opens as large as it was: programs are not
  resized, and their output not rewrapped, for a disconnection or a
  restart.
- **A library.** Places to go to, and commands to run or insert, with
  `{{placeholders}}`, tags that tie them to hosts, and a leader key
  (`Ctrl+;`) followed by a shortcut of your choice.
- **Copy and paste as you are used to.** `Ctrl+Shift+C` and
  `Ctrl+Shift+V` always work. With the smart clipboard on (Preferences,
  Clipboard), `Ctrl+C` copies while text is selected and interrupts the
  program otherwise, and `Ctrl+V` pastes. In a program that uses the mouse,
  hold `Shift` while dragging to select. A paste that a shell would run
  line by line is asked about first, and can go in as one line.
- **A menu on the right button.** For a pane: copy, paste, the link under
  the pointer, find, split, zoom, rename, type into all panes, detach,
  close. For a tab: rename, move, detach, close. `Shift` and the right
  button go to the program instead. The header of a pane has buttons to
  split right, split down and zoom, and one for the same menu.
- **Terminal colours.** New profiles default to **Follow COSMIC DE**. The
  background, text, cursor and ANSI colours follow desktop theme changes.
  In **Preferences → Appearance**, choose a scheme separately for dark and
  light modes. Saved choices stay in effect after an upgrade.
  - Dark schemes include Rttx Nightfall, Retro Green, Amber Glass, Abyss,
    Orchid, Ember and Graphite.
  - Light schemes include Rttx Daybreak, Parchment, Glacier, Matcha and
    Rosewater.
- **The usual.** Search in the scrollback, selection by character, word and
  line, copy on select, links opened with Ctrl and a click, typing into
  all panes of a tab, zoom and shortcuts you can rebind.

## Requirements

To run: Linux on x86_64 with Wayland or X11, graphics drivers for Vulkan or
OpenGL (Mesa has both), `libxkbcommon` and a monospace font. Any current
desktop has all of that. Remote hosts are reached with the system's `ssh`.
The toolkit draws a few icons of its own widgets from the COSMIC icon
theme; where that is not installed, Adwaita, Breeze, Yaru or Papirus serve.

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
git clone https://github.com/IllyaYalovyy/rttx.git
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
applications of the desktop, with its icon. Run from the build tree with
`just run`, rttx is no application the desktop knows: its window shows the
icon only on desktops that take a window's icon from the window itself. Remove it with:

```sh
rm ~/.local/bin/rttx ~/.local/bin/rttx-server \
    ~/.local/share/applications/io.github.IllyaYalovyy.rttx.desktop \
    ~/.local/share/metainfo/io.github.IllyaYalovyy.rttx.metainfo.xml \
    ~/.local/share/icons/hicolor/scalable/apps/io.github.IllyaYalovyy.rttx.svg
```

Download the `rttx-iced` x86-64 DEB or the matching Fedora 44/45 RPM from [GitHub Releases](https://github.com/IllyaYalovyy/rttx/releases). Install with `sudo apt install ./rttx-iced_*.deb` or `sudo dnf install ./rttx-iced-*.fc44.x86_64.rpm` (use `fc45` on Fedora 45). Remove the installed GTK4 `rttx` package first because the applications share executable and desktop entry paths.

On Fedora 44 or 45 (x86-64), the existing [RTTX COPR project](https://copr.fedorainfracloud.org/coprs/etf2026/rttx/) also distributes the Iced package. After removing the old GTK4 package, enable the repository and install:

```sh
sudo dnf copr enable etf2026/rttx
sudo dnf install rttx-iced
```

Or build a package and install that:

```sh
just tools     # once: cargo-deb, and the tools of the checks
just deb       # dist/rttx-iced_*.deb
just rpm       # dist/x86_64/rttx-iced-*.rpm; needs `sudo dnf builddep packaging/rttx.spec`
```

The RPM is built from `packaging/rttx.spec`, which COPR can build from this
repository (`.copr/Makefile`) once internet access during builds is enabled
for the project: the server is linked against musl, for which Fedora ships
no Rust target, so the build fetches the pinned toolchain.

## First steps

- In the header bar, the first button shows or hides the list of tabs,
  `+` opens a tab and the third button connects to another computer; the
  button at the other end opens the tools: the library, the hosts, the
  preferences and the shortcuts.
- **To work on another computer**, press that third button (or
  `Ctrl+Shift+H`), type its `ssh` destination, `user@host` or a name from
  `~/.ssh/config`, and press Enter. rttx connects, copies its server
  there the first time, and opens a tab on it. The host stays in the
  list. It has to accept a key or an agent, because rttx never asks for
  a password: `ssh -o BatchMode=yes user@host true` must work in a
  terminal. If it does not, the list of hosts says what `ssh` said.
- "New tab", "Split right" and "Split down" under a host open a pane on it,
  so one tab can mix hosts. `+`, the split buttons in a pane's header and
  the shortcuts open the new pane on the host of the focused one.
- The right mouse button opens a menu for the pane or the tab under the
  pointer; the `⋮` button in a pane's header and in a tab's row opens
  the same menu.
- **Tabs:** to rename one, double-click it, press `Shift+F2`, or choose
  "Rename the tab…" in its menu. To move one, drag its row, or press
  `Ctrl+Shift+PageUp` / `Ctrl+Shift+PageDown`. Its menu also detaches it
  (the panes keep running) and closes it or all the others.
- Closing the window leaves the panes running; starting rttx again shows
  them as they were.

## Developing

```sh
just tools     # once: the tools the recipes use
just ci        # format, lint, spelling, licences, unused dependencies, tests, documentation
just build     # a debug build, after the quick checks
just screens   # draw the pictures of the window anew, after a change that is meant to be seen
```

The window is tested by drawing it: `crates/rttx/src/screens.rs` builds
windows with made-up hosts behind them and compares what they show, pixel
by pixel, with the pictures in `crates/rttx/tests/screens`. Nothing of the
computer the tests run on gets into a picture: the renderer needs no
graphics card, the fonts are those in `crates/rttx/tests/fonts`, and the
icons are the application's own. A picture that differs is left in
`target/screens` to look at.

## Files

| What | Where |
| --- | --- |
| Preferences, shortcuts, rules | `~/.config/rttx/settings.toml` |
| Hosts | `~/.config/rttx/hosts.toml` |
| Places and commands | `~/.config/rttx/library.toml` |
| Tabs and layouts | `~/.local/state/rttx/session.json` |
| A server's panes | `~/.local/state/rttx/panes/` on its host |
| Installed servers | `~/.local/share/rttx/server/` on remote hosts |

Every file is read by older and newer versions of rttx than the one that
wrote it, and what a version does not know in a file it leaves in place. A
file that cannot be read is never written over: one you edit stays as it
is until it is mended (rttx says what is wrong and saves no changes to it
meanwhile), the others are moved aside with `unreadable` in their name.
How that is done is in [docs/architecture.md](docs/architecture.md).

`rttx-server list` shows the panes of the server on a host and
`rttx-server stop` stops it; with `--close-panes` it ends the panes too.
Set `RTTX_LOG=debug` for more on standard error, and
`RTTX_LOG=rttx=trace` for a line on everything the window is told: each
press of a button, with the pane or the tab it is about.

## Limits

- Remote hosts are reached with the system's `ssh` in batch mode: keys or an
  agent, no password prompts.
- Text only: no images in panes.
- One window.
- The shell integration that reports directories and running commands is
  written for bash, zsh and fish; only the one for bash is tested.
- A restored pane has its screen, scrollback, title and modes, but not
  custom tab stops, the title stack or a search in progress.
- Servers of the first test builds (before the protocol and the files
  were made to grow by addition) are replaced on connecting like any older
  server, but their panes start again as after a reboot, without
  scrollback. From this version on an update keeps them.
- Not everything rttx 1 did is there yet: `docs/v1-features.md` has the
  whole list, with what is missing in the order it will be done.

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

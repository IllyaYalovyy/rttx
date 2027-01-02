# Changelog

## 2.0.0-alpha.3 (2027-01-02)

- **Follow COSMIC DE** is the default for new installations. Open panes
  follow changes to desktop colours and light or dark mode. Saved choices
  stay in effect. To switch, open Preferences → Appearance and select
  Follow COSMIC DE for both dark and light colours.
- Ten new terminal schemes include Retro Green, Amber Glass, Abyss, Orchid,
  Ember, Graphite, Parchment, Glacier, Matcha and Rosewater.

Install `rttx-iced` from [Fedora COPR](https://copr.fedorainfracloud.org/coprs/etf2026/rttx/)
on Fedora 44 or 45, or download the matching RPM or DEB below. Remove the
old GTK4 `rttx` package first.

## 2.0.0-alpha.2 (2026-12-31)

First Iced/libcosmic release, packaged as `rttx-iced`. Updated zbus dependencies to address D-Bus availability vulnerabilities.

rttx was written anew. Nothing of the 1.x series is read or migrated:
settings, sessions and servers start fresh.

### What is different

- **The server draws the panes.** Terminal emulation moved from the window
  into the server (`alacritty_terminal`). The window shows what the server
  sends and passes input on, so a pane looks the same after a reconnect, a
  server update or a restart of the window, and one emulator is tested
  without a display.
- **The window talks to every host by itself.** A tab can hold panes of
  several hosts. Each host has its own connection, over `ssh` for remote
  ones, and losing one leaves the others alone.
- **The server installs itself.** Connecting to a host that has no server,
  or an older one, copies the client's server there and switches to it
  without ending the panes.
- **Panes outlive everything but their host.** The process that owns the
  terminals does nothing else; the part that does the work can crash or be
  replaced under it. Screens and scrollback are written to disk, and after
  a reboot of the host, panes come back with their scrollback and their
  commands start again by rules you set.
- **One client per pane.** Every client of a host sees all of its panes and
  can take any of them over; the layout belongs to the client alone.
- **libcosmic instead of GTK.** On small windows a tab shows one pane at a
  time instead of squeezing all of them, the list of tabs at the left
  shrinks to numbers and icons, and the library, hosts and preferences lie
  over the panes only while they are open.
- **Tabs say what goes on in them.** Next to its name a tab shows its
  host, its directory, how the host's link stands, and whether a program
  in it is writing, has written something unread, or rang.
- **Sizes that stay.** A pane keeps its size while no client shows it, and
  the window opens as large as it was.
- **Made to grow.** The protocol and every file are read by older and
  newer versions than the one that wrote them, so a client and a server
  need not be updated together, an update keeps the panes with their
  scrollback, and nothing is converted on the way. What a version does not
  know in a message it passes over, and in a file it leaves in place; a
  file it cannot read at all is set aside, never written over.

- **A menu on the right button**, for a pane (copy, paste, the link
  under the pointer, find, split, zoom, rename, type into all panes, save
  the directory, detach, close) and for a tab (rename, move, detach,
  close, close the others). `Shift` and the right button go to the
  program in the pane. A pane's header has buttons to split right, split
  down and zoom, and one for the same menu; so has every tab in the list.
- **A new pane goes next to the pane it was asked for**, also where its
  host answers after the keyboard has moved on. A menu opened from a
  header or from a tab's row opens towards the side that has room and
  does not come to lie on its own button.
- **Tabs are dragged to where they belong**, or moved with
  `Ctrl+Shift+PageUp` and `Ctrl+Shift+PageDown`.
- **Connecting to another computer is one field.** A button in the header
  opens it: `user@host`, Enter, and a tab opens there as soon as the host
  is connected. A tab asked for on a host that is not connected opens
  when it is.

### Kept from 1.x

`docs/v1-features.md` lists everything 1.x did and where this version
stands on each. Among what is there again:

- The smart clipboard, off unless asked for: `Ctrl+C` copies while text
  is selected and interrupts otherwise, `Ctrl+V` pastes.
- Copying lets go of the selection. Copying nothing while a program has
  the mouse says, once for a pane, to hold `Shift` while dragging.
- A paste of several lines can go in as one line.
- Commands saved to run in a pane of their own open one next to the
  focused pane.
- A pane whose directory is gone starts at home, not where the server
  was started.
- Lines that a program erases and writes again, as for progress, no
  longer flicker: a frame waits until the program has written nothing
  for a moment.
- The header of the pane that has the keyboard is tinted with the accent
  colour. This computer is called "local".
- A new tab's pane has the size of its place at once, not 80 by 24 until
  the tab was shown again.
- Every pane has the command history of its shell to itself (bash, zsh,
  fish). It stays with the pane through a restart of the shell, the
  server and the host; a pane made from another starts with a copy of
  that one's.

### Not there yet

See "Limits" in the README, and `docs/v1-features.md` for what 1.x had
and this version has not.

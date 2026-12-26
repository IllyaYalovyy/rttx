# Changelog

## 2.0.0-alpha.1 (unreleased)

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
  time instead of squeezing all of them, tabs sit in the header bar, and
  the library, hosts and preferences are in a drawer that covers the panes
  only while it is open.

### Not there yet

See "Limits" in the README.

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

### Not there yet

See "Limits" in the README.

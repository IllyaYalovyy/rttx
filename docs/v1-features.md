# What rttx 1 does, and where rttx 2 stands

An inventory of everything a user of rttx 1.1.6 (branch `mainline`) can
see or do, taken from its code, its changelog and its design documents,
with the state of each thing in rttx 2. It is the list to work from until
nothing that matters is missing.

**yes**: there, and tested. **partly**: there in some form; what is
missing is said. **no**: missing. **other**: done another way on
purpose, or left out on purpose; the reason is said.

## Remote hosts and connections

| rttx 1 | rttx 2 | |
|---|---|---|
| Header buttons "New" and "Connect", each with a menu of hosts and "Add Host…" | yes | A button in the header, "Connect to another computer", opens the hosts with the field for a new one in front; so does `Ctrl+Shift+H`, and a button where no tab is open. Each host there has "New tab", "Split right" and "Split down". |
| Add a host by its SSH target, one field | yes | `user@host` or a name from `~/.ssh/config`; Enter connects and opens a tab once connected. Name, port, key file and jump host are further fields, shown on request. A host asked for twice is listed once. |
| `ssh` in batch mode: keys or an agent, never a password prompt | yes | Same. One `ssh` connection is shared (ControlMaster). |
| The server has to be installed on the host by hand | other | rttx 2 copies its server to the host on the first connection, and replaces an older one without ending its panes. |
| Delete a host, choosing what happens to its places and commands | partly | "Remove" under the host. Places and commands tagged with it stay. |
| Edit Connection… for a workspace | no | A host cannot be edited in the window; `hosts.toml` can. |
| Connect to Existing: a list of the sessions on a host, with search | partly | Under each host, the panes that run there and are in no tab, with "Tab" and "Split". No search. |
| Take Over Workspace… when another client has it | yes | Per pane: "Take over" in the pane, the other client is told. |
| Reconnect, Reconnect All from Host, Restart Daemon | partly | Reconnecting is automatic with growing pauses; "Connect now" in a waiting pane and "Connect" under the host try at once. The server is started when it is not running. No "restart" entry. |
| Panes dim while disconnected, with a countdown | partly | A waiting pane says what its host's link is doing; the screen it last had is kept. No countdown. |
| Sidebar icon tells local from remote and shows the state of the link by colour | yes | |
| Several clients: one writes, others watch | other | One client per pane, by decision; another client sees the pane listed and can take it over. |
| Ephemeral workspaces; direct terminals without the server | other | Left out: every pane lives on a server, which is what makes it survive. |

## Clipboard

| rttx 1 | rttx 2 | |
|---|---|---|
| Smart clipboard, off by default: `Ctrl+C` copies while text is selected and interrupts otherwise, `Ctrl+V` pastes | yes | Preferences, Clipboard, "Ctrl+C copies what is selected, Ctrl+V pastes". Off by default as in rttx 1. Works on layouts without Latin letters. |
| `Ctrl+Shift+C` / `Ctrl+Shift+V` always | yes | Also `Shift+Insert` for the primary selection. |
| Copying lets go of the selection | yes | |
| Copy and Paste in the menu of the right button | yes | |
| Trim trailing whitespace on copy | yes | On by default here. |
| Hint, once per pane, when nothing is selected because the program has the mouse: hold Shift while dragging | yes | |
| Shift+drag selects in programs that use the mouse | yes | |
| A selection is not disturbed by output | partly | The selection is the server's and moves with the text as it scrolls. Output is not held back while dragging. Not tested against a program that redraws its screen. |
| Paste guard with line and byte counts, a preview, and "Paste as Single Line" | yes | Asks for several lines (unless the program takes pastes as pastes), for control characters and for long text. |
| Programs set the clipboard (OSC 52), a preference; never read it | yes | |
| Copy on select | yes | New in rttx 2, off by default. |

## Panes

| rttx 1 | rttx 2 | |
|---|---|---|
| Header: title, state, split horizontally, split vertically, zoom/restore, close | yes | Host, title, split right, split down, zoom/restore, a menu button, close. In a narrow pane the header keeps the menu and close. |
| `n/total` in the header while zoomed | yes | With buttons to step through, also where a tab shows one pane for lack of room. |
| Menu of the right button: Copy, Paste, Open Link, Copy Link, Search, splits, Rotate Layout, Rename Pane, Toggle Input Sync, Add to Places, Close Pane | yes | Also Select all, zoom and Detach. `Shift` and the right button go to the program. |
| … Repair Terminal (`Ctrl+Shift+X`) | no | |
| … Confidential Mode (stop saving a pane's scrollback) | no | |
| … Places submenu, Add Host, New Session, Preferences | no | Places are in the library; hosts and preferences in the tools. |
| Splits, at most five deep; a new pane starts in the directory of the one it was split from | yes | No limit to the depth; panes too small to show are shown one at a time instead. |
| Drag the divider | yes | Also `Alt+Shift+Arrows`. Sizes are kept. |
| Drag a header onto another pane to swap them | no | |
| Zoom, rotate, `Alt+Arrows`, `Alt+]` / `Alt+[` | yes | |
| Input sync: typing goes to every pane | yes | A mark in every header of the tab shows it and turns it off. |
| Rename a pane, reset the name | yes | `F2`; an empty name resets. |
| A pane whose program ended stays, with its exit status, and can be started again | yes | "Run again" and "Close". |
| The bell flashes the header | partly | The tab is marked; with the preference on, the window asks for attention as well. No flash; no sound. |
| Focus is shown | yes | The host's name in the header is in the accent colour and the cursor is filled. No border. |
| Hide the pane headers (preference) | no | |

## Tabs (workspaces in rttx 1)

| rttx 1 | rttx 2 | |
|---|---|---|
| List at the left: number, icon, name, host and directory, close | yes | A narrow window keeps numbers, icons and marks. |
| Activity bar: writing, unread | yes | And a third state: a pane rang or asked for attention. |
| Row menu: Rename, Close, Close Others | yes | On the right button and on a button in every row. Also Move up, Move down and Detach. |
| … Close All | no | |
| Double click or `F2` renames | yes | Double click and `Shift+F2`; `F2` renames the pane. |
| Drag a row to reorder | yes | Also Move up and Move down in the menu, and `Ctrl+Shift+PageUp` / `Ctrl+Shift+PageDown`. |
| A workspace is named after its directory until renamed | partly | A tab is "Tab N" until renamed; its second line shows the host and the directory. |
| New Workspace dialog: pick a place to start in | no | A new tab starts where the focused pane is, or in the default directory. |
| `Ctrl+Tab`, `Alt+1`…`9` | yes | |
| Closing asks, with counts | partly | Asks when commands are still running in what would be closed. |
| Detach: leave the list, keep running | yes | For a tab and for a pane. |
| A colour per workspace (stored, never shown) | other | Left out. |

## Links and search

| rttx 1 | rttx 2 | |
|---|---|---|
| `Ctrl+click` opens web, mail and OSC 8 links | yes | |
| File paths are links: opened locally, copied on remote hosts | no | Only what starts with a scheme is a link. |
| The pointer changes over a link while `Ctrl` is held | no | |
| Open Link, Copy Link in the menu | yes | |
| Search bar, literal, wraps | yes | Also regular expressions, case, previous and next. |
| Search field over places and commands | partly | Over commands. |

## Places and commands

| rttx 1 | rttx 2 | |
|---|---|---|
| Places per host and global; click to `cd` | yes | Tied to hosts by tags. |
| Add to Places from a pane | yes | In the menu and in the library. No duplicates. |
| Edit a place; Home and Root built in | no | Remove and add again, or edit `library.toml`. |
| Commands: run, insert, run in a new pane | yes | |
| Parameters asked for when run, with choices and a preview | partly | `{{placeholders}}` are asked for in a dialog. No choices, no preview. |
| Leader key `Ctrl+;` and a shortcut per command | partly | Works; the shortcut is set in `library.toml`, not in the window. |
| Command editor: description, labels, hosts, default action, shortcut | no | The window adds a title and a body; the rest is in `library.toml`. |
| Duplicate, copy body, drag to reorder, label chips | no | |
| A command run in a pane is run again when the pane is restored | other | Commands start again after a reboot by the user's rules (`rerun_rules`), whatever started them. |

## Preferences

| rttx 1 | rttx 2 | |
|---|---|---|
| Font, theme mode, light and dark palette | yes | |
| Theme button in the header | no | |
| Tilix colour schemes from a folder | no | Schemes are read from text, but no folder of the user's is looked into yet. |
| Scrollback lines | yes | |
| Smart clipboard, paste guard, trim on copy, programs set the clipboard | yes | |
| Audible bell, visual bell | partly | One switch: the bell asks for attention. |
| Scroll on keystroke, scroll on output | no | The preferences exist in the file and do nothing yet. |
| Default folder for new workspaces | partly | `default_directory` in `settings.toml`; no field in the window. |
| Shortcuts: click a row and press the keys | partly | The window lists them; they are changed in `settings.toml`. |
| Export, Import, Reset | other | The configuration is three text files in one folder, made to be copied and edited. |
| Applied when the window closes | other | Applied at once. |

## Notifications

| rttx 1 | rttx 2 | |
|---|---|---|
| A process ended in a workspace out of sight: toast, or desktop notification when the window is not focused | no | The preferences `notify_on_command_finish` and `notify_min_seconds` exist in the file and do nothing yet. |
| Programs' own notifications (OSC 9, OSC 777) | yes | New in rttx 2. |
| Toasts for what went wrong | yes | A line under the panes. |

## Recovery

| rttx 1 | rttx 2 | |
|---|---|---|
| Closing the window leaves everything running | yes | |
| After a restart of the server: directories, scrollback, screen | yes | Also the size, so that nothing is rewrapped, and commands by rule. |
| A command history for each pane, which survives the shell; a split starts with the history of the pane it was split from | yes | bash, zsh and fish. A pane by itself starts with a copy of the user's own history, which is never written. |
| The application's icon in the launcher and for the window | yes | With the desktop entry, once installed. Run from the build tree, the window carries its icon for desktops that take it from there. |
| The server answers a program's queries with no client attached | yes | |
| A shell that cannot start says why and can be retried | yes | |
| A saved directory that is gone: start at home and say so | partly | Starts at home. Not said. |
| Client files: damaged ones kept aside, newer ones never overwritten | yes | And files grow by addition: no versions, no conversions. |
| Window size, sidebars | yes | |

## Server, packaging, the rest

| rttx 1 | rttx 2 | |
|---|---|---|
| `rttx-server status`, with a table of workspaces and details of one | partly | `rttx-server list`. |
| `stop` | yes | `stop`, and `stop --close-panes`. |
| `clean`, `kill`, `logs`, `config`, `diagnostics`, `profile` | no | |
| Shell integration for the directory | yes | And for the running command (bash, zsh, fish). |
| RPM (COPR), DEB | yes | `just rpm`, `just deb`. |
| Flatpak | other | Left out by decision. |
| Input methods, compose, dead keys | yes | |
| Fullscreen | yes | |
| About, Support, Keyboard Shortcuts in the main menu | partly | Shortcuts are a page of the tools. No About. |
| One window | yes | The same. |
| Development mode with its own profile | yes | `RTTX_HOME` puts everything of a run into one folder. |

## What rttx 1 planned and never had

Edit Host and Test Connection (RFC-028), places that open in a split
(RFC-027), several windows (RFC-029), one-off commands in an overlay
(RFC-030), a command palette, pinned and recent items, a colour picker for
workspaces. None of these is in rttx 2 either.

## In order of what to do next

1. Notify when a command ends in a pane out of sight.
2. File paths as links, and the pointer over a link.
3. Editors in the window for commands, places, hosts and shortcuts.
4. Repair Terminal; Confidential Mode. Both need a word from the server.
5. Drag a pane's header to move it.
6. Colour schemes from the user's folder, Tilix files among them; the
   theme button.
7. The preferences that do nothing yet: scroll on keystroke and on
   output, the visual bell.
8. `rttx-server status` in the detail rttx 1 had.

# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/).

## [Unreleased]

### Added
- A pane whose shell cannot be started after a daemon restart now says so, with
  the cause, above its saved scrollback. **Retry Shell** (click it, or press
  Enter in the pane) tries again without disturbing other panes. Needs both
  rttx and rttx-server to be updated.

### Fixed
- A daemon restart no longer leaves a pane without a shell when its saved
  directory is missing, is no longer a directory, or cannot be entered. The
  shell starts in your home directory, and the pane keeps its scrollback and
  says which directory was unavailable and why.
- A pane that was printing output while a client attached, or while the daemon
  saved its state, can no longer come back with a blank screen and lose its
  scrollback.
- Restore the visibility and width of both sidebars after restarting rttx, and
  keep their header buttons in sync with keyboard shortcuts.

## [1.1.6] - 2026-11-22

### Fixed
- "Copy Link" on a file path copies the path exactly as it appears in the
  terminal. It no longer picks up the shell prompt's trailing `$`, `#` or `%`,
  and no longer rewrites the path by expanding `~` or prepending the working
  directory.
- In a workspace on a remote host, file paths can be copied but are no longer
  offered for opening: "Open Link" and Ctrl+click used to open whatever file
  had the same path on the local machine. Web links still open as before.

## [1.1.5] - 2026-11-22

### Fixed
- The window no longer freezes while rttx saves its state on a slow or busy
  disk. Saving now happens in the background, and state that has not changed
  is no longer rewritten every 30 seconds.

## [1.1.4] - 2026-11-21

### Fixed
- Restore Flatpak builds by letting Flatpak Builder set the VTE library directory.
- Fix release test failures when terminal output arrives before command replies.

## [1.1.3] - 2026-11-20

### Fixed
- Pasting in a newly created local workspace keeps the intended terminal as
  its target.
- A workspace no longer stays disconnected after rttx recovers from a lost
  daemon connection. If rttx reconnected while the daemon was still cleaning
  up the old connection, that workspace was refused as "owned by another
  client" and never retried; the daemon now hands it back straight away.
- New local workspaces no longer print a false connection-lost warning while
  connecting. Real disconnects still show their warning and retry status.
- "Add to Places" in a pane's context menu saves that pane's directory,
  even when another pane has focus or the new pane has received its daemon ID.
  New managed panes also retain their configured starting directory while
  waiting for live directory updates.
- Direct terminals retain startup commands until their shell is ready, so
  saved recovery commands and retries are not lost during launch.
- Opening terminal search reliably focuses its entry after it is mapped.
- Closing a window stops its background timers and releases pane maps
  immediately, even if GTK callbacks still hold references to the window.
- Programs that probe the terminal's colours at startup — `gh auth login`,
  and other tools built on the same prompt libraries — no longer fail with
  "unexpected escape sequence from terminal" or show stray characters in a
  managed pane. The colour answer now reaches the program before the cursor
  position answer that follows it, in the order the program asked.

### Changed
- A copy shortcut that comes up empty while the program in the pane is using
  the mouse — Claude Code, Codex, htop, vim with `mouse=a` — now says why.
  Those programs take plain drags for themselves, so nothing gets selected and
  Ctrl+Shift+C silently copied nothing; rttx now shows a toast naming the
  Shift+drag override, once per pane rather than on every keypress. Copying
  with nothing selected in an ordinary pane stays silent, and Shift+drag
  selection is unchanged. The override is now documented in the README
  shortcut table and next to Copy in Preferences → Keyboard Shortcuts.

### Added
- Copying inside a program that manages its own clipboard — Claude Code,
  Codex, vim with `set clipboard=unnamed`, tmux — now puts the text on the
  system clipboard. Those programs copy by writing OSC 52, which VTE ignores,
  so until now the copy did nothing at all. rttx handles the sequence in the
  daemon that owns the terminal, so it also works when the workspace runs on
  a remote host over SSH: the text lands on the clipboard of the machine
  you are sitting at. Only the window that currently drives the workspace
  writes the clipboard; a read-only window left behind by a take-over does
  not. Clipboard text no longer appears in the pane's saved scrollback on
  disk, where it had been stored in plaintext. Turn it off with "Let
  applications set the clipboard" in Preferences → Terminal. Reading the
  clipboard from a program is deliberately not supported, so nothing printed
  to a pane can exfiltrate what you have copied.

## [1.1.2] - 2026-09-13

### Changed
- "Support rttx" is now the first item in the main menu, in its own section
  above About rttx, and opens the GitHub Sponsors page (through the portal
  under Flatpak). The link in the About window stays.

### Fixed
- Text can be selected with the mouse in a workspace pane while the program
  in it keeps drawing. Codex and Claude Code redraw a near-invisible
  animation even when they look idle, and every frame cleared a selection the
  moment the drag started, so nothing could be selected. The pane now holds
  the program's output while you drag and shows it, in order, as soon as you
  release. Programs that use the mouse themselves (vim with `mouse=a`, htop,
  mc) still receive drags as before, and Shift+drag still selects in them.

## [1.1.1] - 2026-09-07

### Fixed
- Reconnecting or restarting no longer leaves a pane broken. Panes came back
  with lines overwritten from the middle, the cursor in the wrong place,
  stale mouse tracking spraying escape codes on click, and frames of a
  full-screen app that had long since exited — and needed `reset` to be
  usable. The cause was replaying a suffix of the raw PTY byte stream into
  the client: a suffix starts at an arbitrary point, and every carriage
  return, cursor move and erase in it was computed for the width the output
  was produced at. The daemon now keeps a real cell grid per pane and hands
  an attaching client a rendering of the pane's *state*: history and screen
  as intact lines with their formatting, the cursor where the shell left it,
  a running full-screen app restored on the alternate screen, and only the
  input modes that are actually armed. Resizing a pane re-lays its screen
  instead of truncating it, and a daemon restart rebuilds panes from the same
  clean rendering.
- A pane whose full-screen app died without cleaning up is healed at attach:
  when the shell itself is back in the foreground, leftover mouse tracking,
  alternate screen, focus reporting and hidden cursor are cleared, so the
  prompt is usable without `reset`.
- A dead full-screen app's cursor position and scroll region no longer
  survive a restart. The persisted rendering leaves the cursor after the
  last line of content, every restart path moves it onto a fresh line below
  the content, and the cleanup sequences reset the scroll region and origin
  mode, so the respawned shell's prompt lands below the old frame instead of
  over it. Stray alternate-screen exits, as the 1.1.0 daemon wrote into
  every log and snapshot, are dropped on the way in. Verified against a copy
  of a real 18-workspace, 40-pane state directory written by 1.1.0.
- Leaving the alternate screen is no longer sent unconditionally. On VTE that
  sequence restores a stale saved cursor — the top-left corner — when no
  alternate screen was active, which is why the next prompt after a process
  exit or a restart could land over the top of the screen.
- Reconnecting one workspace no longer kills every other workspace on the same
  host. All workspaces on a host share one daemon connection, and "Reconnect"
  tore it down and re-opened only the one workspace, so every sibling went
  silently dead — its panes still said "Connected" but nothing typed went
  anywhere. A workspace-scoped problem (taken over, owned elsewhere, runtime
  gone) is now retried on the live connection; only a host-scoped problem
  (daemon unreachable, dead, wrong version) rebuilds the connection, and then
  every workspace on that host is reconnected with it. "Reconnect All from
  Host" likewise reconnects all of them, not just the ones that looked broken.
- The client that lost a workspace to a take-over can take it back: the
  workspace row's context menu offers "Take Over Workspace…" with the same
  confirmation as the connect dialog.
- The connect-existing dialog groups available workspaces before busy ones
  instead of printing an "Available" header over whatever the daemon listed
  first, spells out what "In use by another client" and "Open in this window"
  mean, and names a workspace it attaches after the daemon's name.
- Reconnecting no longer types escape-sequence garbage into the shell. VTE
  parses replayed scrollback asynchronously and answers any query it finds in
  it (DECRQSS, XTGETTCAP, colour queries); those answers were forwarded to the
  daemon as input. Replay is now gated until VTE has parsed it.
- Output that arrives in the same instant as a snapshot is no longer lost.
- A large replay can no longer be mistaken for a dead connection: heartbeat
  ticks pause while the UI has paused reading for backpressure.

### Changed
- The daemon owns workspace names, fully. It derives the automatic name from
  the naming pane's working directory itself — on every directory change, at
  attach, and when it loads a workspace file — records user renames, and
  pushes every change to every attached client, so a workspace reads the same
  in every window, after every reconnect, and in `rttx-server status`. Clients
  never rename a managed workspace on their own. A name the user chose on the
  client before the daemon tracked user renames is sent to the daemon as a
  rename on the next attach rather than discarded. Remote workspaces are named
  after their directory like local ones; the host name is only the fallback.

## [1.1.0] - 2026-09-06

### Added
- Next pane / previous pane shortcuts (Alt+] and Alt+[, both remappable in
  Preferences). They cycle through every pane of the workspace in layout order
  and wrap around, so a keypress always lands on another pane. This matters most
  on a small screen: with a pane maximized (Ctrl+Shift+Z) the layout is hidden,
  and cycling moves the zoom from pane to pane — the `n/total` counter in the
  pane header follows along. Alt+Arrow navigation is unchanged and still
  spatial, but it no longer leaves the focus behind on the pane you zoomed away
  from, so repeated presses keep moving.
- A header-bar quick toggle for the terminal theme. One button cycles the
  terminal palette between following the system, always light, and always dark,
  and repaints every open pane immediately — switching no longer means opening
  Preferences. It writes the same preference the Preferences combo writes, so
  the two always agree, and the button reflects the persisted mode after a
  restart.
- Taking over a workspace that is already connected elsewhere. A persistent
  workspace whose write lease is held by another client used to appear as
  "Connected elsewhere" in the connect-existing dialog with no way in; it now
  offers a confirmed "Take over" action. The previous writer is demoted to a
  read-only view, has its input blocked, and is told that another client took
  the workspace. Ephemeral workspaces are never offered for take-over — they
  live only as long as their clients stay attached.

### Fixed
- rttx no longer crashes intermittently right after launch. The crash was a
  use-after-free inside GTK's Wayland input-method backend
  (`GtkIMContextWayland`): the per-display input-method global records an
  unowned pointer to the focused pane the moment it is focused, but before the
  compositor's text-input protocol has finished binding. If that pane was then
  unrealized inside the same event-loop turn — which is exactly what the first
  session rebuild at startup does — the pointer was left dangling, and the next
  text-input event dereferenced freed memory. It surfaced most often after a
  reboot or a fresh deploy, when the compositor is busy and replies late. rttx
  now completes the input-method handshake once with a throwaway context during
  application startup, before any window can take focus, so the dangling-pointer
  window never opens. The underlying GTK bug is unfixed upstream; this is a
  client-side workaround.
- The light and dark terminal palettes are now distinct. Both Preferences rows
  defaulted to scheme names that matched no builtin scheme, so each row fell
  back to the first entry in the list and closing the window persisted that one
  scheme for both modes — light and dark rendered identically. Existing
  preferences are migrated: the legacy names are canonicalized and a collapsed
  pair is split back into the light and dark defaults, including when the
  document has to be recovered from its `.bak` backup. A stored scheme name
  that no longer exists now resolves to the builtin default for its mode
  instead of whatever happens to be first in the list.
- Renaming a workspace now survives a full client and daemon restart. Two
  separate gaps could each revert the name to its default. The client applied a
  rename to its in-memory state only, so the new name reached
  `workspaces.json` just via the 30-second auto-save timer or a clean window
  close — a crash, a logout, or a session-manager kill in between lost it;
  renames are now persisted immediately. Separately, when the client rebuilt a
  workspace from the daemon's inventory it always treated the name as
  auto-generated, so the first working-directory change auto-renamed the
  workspace back to that directory's basename. The daemon now records whether a
  name came from an explicit rename, persists that marker in
  `runtimes/<id>/workspace.json`, and reports it in inventory, so a deliberately
  named workspace is left alone. Workspace files written before this change load
  unchanged and are treated as auto-named.

## [1.0.1] - 2026-09-03

### Added
- A "Support rttx" link in the About window and a `donation` URL in the
  AppStream metainfo (rendered as a Donate button in GNOME Software and KDE
  Discover), both pointing at the project's GitHub Sponsors page.

### Changed
- Fedora packaging is now a proper source package: `packaging/rttx/rttx.spec`
  uses Fedora's `cargo-rpm-macros` with a vendored-crates tarball (offline
  build), ships `rttx-server` and its man page alongside the client, and
  validates the desktop/AppStream files in `%check`. New
  `packaging/rttx/rpm/build-srpm.sh` builds the SRPM (and optionally rebuilds
  it in `mock` for several Fedora releases); the release pipeline builds the
  SRPM in a Fedora container and submits *that* to COPR, which rebuilds it per
  enabled chroot. The previous `cargo-generate-rpm` binary RPM (built on
  Ubuntu) is gone. `build.rs` honours `RTTX_GIT_HASH` so tarball builds still
  report their commit. Guide: `packaging/rttx/rpm/README.md`.

### Fixed
- Restarting the daemon no longer leaves panes that were running a full-screen
  TUI (e.g. Claude, Codex, vim, htop) in a broken, garbage-spewing state. A
  daemon restart kills the app that owned the terminal, so reconstruction now
  resets the pane to a clean interactive baseline instead of restoring the dead
  app's interaction modes. Previously the persisted mouse-tracking / alt-screen
  modes were re-applied onto the freshly respawned shell, so every mouse
  movement injected `\x1b[<btn;col;rowM` reports onto the prompt and the
  replayed alt-screen frame scattered text across the buffer. The transient TUI
  frame is now dropped (detected via alternate-screen or mouse-tracking state)
  and only genuine shell scrollback is replayed.

### Removed
- The `rttx-server salvage-history` subcommand and its one-time orphaned-history
  recovery scan — the last code that engaged with the previous iteration's
  on-disk data. The daemon now carries no handling for the previous iteration's
  storage format/location or wire protocol; only the current
  server-authoritative workspace format and the v3 protocol are supported, and
  any other on-disk state or handshake is simply ignored/rejected.

## [1.0.0] - 2026-06-29

First stable release. Completes the RFC-031 migration to server-authoritative
workspaces (durable pane identity and crash-safe history) and removes all
pre-release migration and compatibility code for a clean 1.0 baseline.

### Added

- Server-authoritative pane tree: the daemon now owns an immutable `PaneId` and
  a `WorkspaceTree` (leaves + splits with logical ratios + default-active pane)
  as the single source of truth for workspace structure (RFC-031 Step 1).
- Durable workspace persistence (`WorkspaceFileV2`): the daemon now persists the
  authoritative pane tree — structure, logical split ratios, and default-active
  pane — so layout survives daemon restarts (RFC-031 Step 2).
- Server-authoritative tree protocol (RFC-031 Step 3): the attach snapshot now
  carries the full workspace tree and default-active pane; new tree mutations
  `SplitPane` (server-minted, immutable pane id), `ResizeSplit`, and viewport
  messages `SetFocus`/`ReportClientSize` drive a multi-client PTY min-size
  policy so no client sees truncated output.
- Shell-correct durable history (RFC-031 Step 5): per-pane history is now
  initialized per shell, keyed on the durable `PaneId`, and robust against the
  user's rc files. bash spawns with a generated `--rcfile` that sources
  `~/.bashrc` then *appends* `history -a` to `PROMPT_COMMAND` (so a user's own
  `PROMPT_COMMAND` can no longer disable capture); zsh uses a generated
  `ZDOTDIR` with `INC_APPEND_HISTORY`; fish selects a per-pane history session;
  other shells set `HISTFILE` best-effort.
- One-time orphaned-histfile salvage utility (RFC-031 Step 7): the new
  `rttx-server salvage-history` subcommand performs a read-only scan of the
  daemon state directory for per-pane history files left unreferenced by the
  pre-RFC-031 layout and copies them into a recovery directory (`--dry-run` to
  preview, `--dest` to choose the target). It is strictly opt-in and never
  touches live runtime state, so it adds no compatibility code to normal daemon
  operation.
- `rttx-server status <runtime-id>`: the daemon status command now takes an
  optional workspace id and prints a per-pane detail view — pane id, size,
  title, cwd, and exit/no-persist/reconstructed flags. Without an id it prints
  the unchanged fleet overview.

### Changed

- Daemon state schema bumped to version 2. This is a clean break: old-schema
  (v1) runtime state is detected, ignored, and removed on first load with no
  migration path. The obsolete `command_history` field is gone.
- Replaced the bash-only `PROMPT_COMMAND=history -a` environment hack with
  shell-aware history initialization (see Added, RFC-031 Step 5).
- Removed the startup orphan-sweep that masked the history-loss bug by
  relocating unreferenced runtime directories into `runtimes/.orphans/`.
  Cleanup is now explicit and close-driven, keyed on pane-tree membership: when
  a pane is closed it leaves the tree and its durable artifacts (screen
  snapshot, scrollback log, history file, shell-init dir) are removed
  (RFC-031 Step 6).
- Renamed the daemon's `Runtime` type and concept to `Workspace` (RFC-031
  Step 6 terminology unification): the server domain type, its module, the v3
  protocol messages/enums (`CreateWorkspace`, `AttachWorkspace`,
  `WorkspaceSnapshot`, `WorkspaceInfo`, `WorkspacePolicy`, …), and the proto
  helper API now use `Workspace`. This is a mechanical rename with no behavior
  change; the durable `runtime_id` key, on-disk `runtimes/` layout, and async
  (tokio) runtime names are unchanged.

### Removed

- All pre-release migration and backward-compatibility code, for a clean 1.0
  baseline: the old-schema storage reset path (a non-current `schema_version`
  is now simply skipped), client config migrations (`commands::migrate_legacy`,
  the legacy single `color_scheme` preference, and the `pane_navigation_keys`
  shortcut bridge), and the obsolete `V2`/`RUNTIME` naming on the
  workspace-inventory capability (wire value unchanged).

## [0.9.0] - 2026-05-26

## [0.6.5] - 2026-05-26

### Added

- Disconnect visualization for persistent panes — frozen indicator when daemon dies
- Remote daemon lifecycle management — start, stop, and monitor remote daemons
- Force retry for stuck "Connecting…" state with handshake timeout

### Fixed

- Chunk VTE feed_output to reduce crash risk on large snapshots
- Atomic screen snapshot writes to prevent corruption on hard kills

## [0.6.1] - 2026-05-22

### Added

- F2 keyboard shortcut for workspace rename
- Reconnecting workspace tab visually distinct from connecting state
- Block input during snapshot feed to prevent CPR garbage on restore

### Fixed

- Keep window open with fresh workspace on Close All
- Set VTE size before feeding snapshot on restore
- Feed cleanup bytes after snapshot when terminal_modes is None
- Reduce label filter chip size for better visual density

## [0.5.1] - 2026-05-18

### Added

- Daemon profiling infrastructure: ring buffer flight recorder, metrics, crash reports
- `rttx-server profile` CLI command for live performance diagnostics
- Watchdog task for daemon hang detection
- Instrumentation for PTY read, VTE parse, serialization, mutex, and channel operations
- Enhanced panic hook with crash report generation
- Optional description field for command parameters

### Fixed

- Reset VTE before sending recovery input on pane restore
- Log peer PID on Shutdown and strip CPR responses from output
- Parameter persistence with recursive ListBox search
- Handle SIGHUP and log signal number on daemon shutdown
- Expand tilde and resolve relative CWD paths before is_dir check

## [0.4.0] - 2026-04-20

### Added

- Protocol v3 with version negotiation, capabilities, and structured envelopes
- ClientEnvelope/ServerEnvelope correlation for request tracking
- TerminalModeState and TerminalModeChanged for terminal mode synchronization
- PasteInput and FocusInput as structured input types
- ProtocolError with typed ErrorKind for actionable error reporting
- RuntimeSnapshot with scrollback_tail and pane_output_seq
- OPT_CHUNKED_SCROLLBACK for incremental scrollback delivery
- OPT_RESYNC (StreamOverflow/ResyncRuntime) for overflow recovery
- OPT_RUNTIME_INVENTORY_V2 for enhanced runtime discovery
- OPT_RUNTIME_TAKEOVER for session ownership transfer
- OPT_DIAGNOSTICS for runtime health inspection
- Preserve VTE scroll position across split, rebuild, and reparent

### Changed

- Renamed Session types to Runtime/Workspace across codebase for terminology alignment
- Complete v3 protocol integration in both client and daemon

### Fixed

- Prevent Blocked status override during transient reconnect
- Panes show bottom of scrollback instead of top after reconnect

## [0.3.0] - 2026-04-17

### Added

- Customizable keyboard shortcuts via Preferences (RFC-024)
- Client logging migrated from `log` to `tracing` with structured output
- Trim trailing whitespace on copy option
- Configurable pane navigation with Alt+Arrow
- Zoom pane toggle (Ctrl+Shift+Z)
- Zoom button in pane title bar
- Smart workspace auto-naming from CWD and hostname
- Layout rotation to toggle split orientations (Ctrl+Shift+R)
- Workspace context menu on sidebar 3-dot button
- Open Link and Copy Link in right-click context menu
- Connection status icon in workspace sidebar row
- Active pane command/path shown in sidebar subtitle
- Pane count in workspace row subtitle
- Propagate light/dark mode to daemon panes via COLORFGBG
- Forward mouse events to daemon for persistent panes
- `rttx-server clean` command to remove unused daemon sessions
- Daemon heartbeat for connection health monitoring
- Memory diagnostics command and periodic metrics logging
- File logging with daily rotation for GUI and daemon
- Per-pane shell history via HISTFILE
- New Remote Workspace UI action
- Edit Connection dialog in sidebar context menu
- Attach to Remote Runtime action
- Indicate remote vs local in bookmark sidebar
- Adwaita modernization: notifications and color coding (RFC-002)

### Fixed

- Darken Daybreak bright ANSI colors for WCAG AA contrast
- Apply paned ratios on realize to prevent split jump
- Strip bell characters from snapshot scrollback
- Handle VTE spawn_async failures with error display
- Set COLORTERM=truecolor in daemon-spawned PTYs
- Forward F-keys and modifier+navigation key combos to PTY in managed panes
- Pass source pane CWD to daemon when splitting managed panes
- Treat ERR_PANE_NOT_FOUND as successful close
- Retry connection falls back to new runtime on stale id
- Propagate workspace rename from client to daemon
- Apply bell preferences to daemon-managed panes
- Broadcast CwdChanged and TitleChanged from daemon on OSC events
- Add SSH timeout and BatchMode to prevent reconnect hang
- Always schedule reconnect regardless of error type
- Bypass stuck EndpointActor on explicit retry
- Close window when closing the last workspace
- Break reconnect reattach loop on first transient failure
- Prevent heartbeat timeouts from write-blocking-read deadlock
- Prevent workspace layout growth on repeated reconnect cycles
- Break GObject reference cycles between Window and pane widgets
- Guard signal handler and timer stacking on reconnect
- Remove stale HashMap entries after workspace reconciliation
- Replace unbounded channels with bounded channels for backpressure
- Release scrollback buffer when pane process exits
- Strip DSR/DA query sequences from client-bound output
- Filter VTE CPR responses from client-to-daemon input path
- Strip DSR queries from scrollback before writing to disk
- Limit event poller batch size to prevent UI hang during output bursts
- Pass VTE terminal size in CreatePane instead of zeros
- Resolve PTY CWD to home directory when unspecified
- Fall back to layout node CWD when splitting panes
- Swap right-click and Shift+right-click to match GNOME conventions
- Prevent unbounded daemon process spawning on reconnect
- Cap on-disk scrollback log at 10 MB per pane
- Replace PID-based single-instance check with flock
- Silently drop Input and Resize for missing panes
- Cap snapshot bytes and scroll to bottom on reconnect
- Handle DSR escape sequences in daemon-backed panes
- Improve light palette contrast for CLI apps

### Performance

- Use Bytes for Delta, Input, and Snapshot data fields
- Coalesce PTY reads into batched Delta messages
- Prioritize control messages over data in client_writer
- Release mutex before broadcasting in PTY read loop
- Handle Ping without acquiring the server mutex

### Removed

- Tmux-related data model and UI paths
- Template-related UI and data paths

## [0.2.0] - 2026-04-06

### Added

- Daemon-backed persistent sessions via `rttx-server` (RFC-013)
- PTY I/O loop with Delta streaming, Input/Resize routing
- Scrollback persistence to disk per pane
- Session reconstruction on daemon restart
- DaemonConnection for client-daemon communication
- PersistentPaneView widget for daemon-backed panes
- Daemon lifecycle with daemonize and PID file
- Persistent session creation with daemon auto-start
- `attach-stdio` command for SSH remote sessions
- SSH transport for remote daemon connections
- VTE version feature flags for 0.76 and 0.78 support
- Debug logging in dev mode
- Dev mode for side-by-side development and production instances
- Managed workspace runtime flows with connection controls
- Endpoint event reducer for runtime state management
- Runtime inventory metadata exposure
- Runtime revision acknowledgements
- Runtime retention and ownership semantics
- Git commit hash in version strings
- `rttx-server status` command

### Fixed

- Duplicate restore entries and clipboard for persistent panes
- Smart clipboard shared state and duplicate session restore
- Daemon auto-start with stale socket, session restore dedup
- Deduplicate persistent sessions by name across restarts
- Daemon bridge lifecycle and widget replacement visibility
- Rebind daemon-backed panes to runtime UUIDs
- Keep managed pane size aligned with viewport
- Preserve managed clipboard shortcuts
- Preserve pane CWD across daemon restart
- Compact managed recovery status
- Normalize smart clipboard shortcut modifiers
- Recover daemon inventory into managed workspaces
- Keep selected session visible during recovery

## [0.1.0] - 2026-03-19

Initial release — a tiling terminal emulator for GNOME built with Rust, GTK4, and Libadwaita.

### Added

- Named workspaces in a left sidebar for separate work contexts
- Split panes horizontally or vertically, up to 5 levels deep
- Drag pane headers to rearrange workspace layout
- Broadcast keystrokes to all panes in a workspace (input sync)
- Folder and SSH bookmarks for quick access
- Saved and searchable commands in the right sidebar
- Pane recovery recipes that reconstruct what the user was doing
- Ctrl+click to open URLs, OSC 8 hyperlinks, and detected file paths
- Right-click context menu; Shift+right-click passes mouse events to terminal apps
- Smart clipboard: plain Ctrl+C copies selected text, Ctrl+V pastes
- Built-in Nightfall (dark) and Daybreak (light) themes
- Tilix color scheme compatibility
- Background process notifications via toast or desktop notification
- Configurable default folder for new sessions
- New split panes inherit current working directory
- Confirm before closing sessions with multiple terminals
- Session row activity indicator
- Session number display for Alt+Number access
- Ctrl+Tab session switching
- Drag-and-drop reordering of bookmarks, commands, and session tabs
- Visual bell with option to mute audible bell
- Internal padding for terminal breathing room
- Framed terminal panes with scrollbar and focus state
- Resizable session and tools sidebars via GtkPaned
- Isolated development mode with separate config paths
- AT-SPI2 behavioral UI test suite
- Flatpak packaging with host shell access support
- RPM packaging for Fedora COPR
- CI quality gate and release pipeline

### Known Limitations

- No daemon support in this release (added in 0.2.0)
- Workspace state persists locally only — no remote sync
- Single window only — multi-window support planned for a future release

[Unreleased]: https://github.com/IllyaYalovyy/rttx/compare/v1.1.6...HEAD
[1.1.6]: https://github.com/IllyaYalovyy/rttx/compare/v1.1.5...v1.1.6
[1.1.5]: https://github.com/IllyaYalovyy/rttx/compare/v1.1.4...v1.1.5
[1.1.4]: https://github.com/IllyaYalovyy/rttx/compare/v1.1.3...v1.1.4
[1.1.3]: https://github.com/IllyaYalovyy/rttx/compare/v1.1.2...v1.1.3
[1.1.2]: https://github.com/IllyaYalovyy/rttx/compare/v1.1.1...v1.1.2
[1.1.1]: https://github.com/IllyaYalovyy/rttx/compare/v1.1.0...v1.1.1
[1.1.0]: https://github.com/IllyaYalovyy/rttx/compare/v1.0.1...v1.1.0
[1.0.1]: https://github.com/IllyaYalovyy/rttx/compare/v1.0.0...v1.0.1
[1.0.0]: https://github.com/IllyaYalovyy/rttx/compare/v0.9.0...v1.0.0
[0.9.0]: https://github.com/IllyaYalovyy/rttx/compare/v0.6.5...v0.9.0
[0.6.5]: https://github.com/IllyaYalovyy/rttx/compare/v0.6.1...v0.6.5
[0.6.1]: https://github.com/IllyaYalovyy/rttx/compare/v0.5.1...v0.6.1
[0.5.1]: https://github.com/IllyaYalovyy/rttx/compare/v0.4.0...v0.5.1
[0.4.0]: https://github.com/IllyaYalovyy/rttx/compare/v0.3.0...v0.4.0
[0.3.0]: https://github.com/IllyaYalovyy/rttx/compare/v0.2.0...v0.3.0
[0.2.0]: https://github.com/IllyaYalovyy/rttx/compare/v0.1.0...v0.2.0
[0.1.0]: https://github.com/IllyaYalovyy/rttx/releases/tag/v0.1.0

# How rttx works

## The parts

```
 rttx (window)                              a host
 ┌────────────────────────┐                ┌──────────────────────────────┐
 │ Workspace              │   ssh, or a    │ rttx-server attach           │
 │  tabs, layouts, hosts, │   child here   │   relays stdio to the socket │
 │  library, settings     │◄──────────────►│              │               │
 │ Link per host          │   messages     │ worker: panes, emulation,    │
 │ Terminal widgets       │                │   frames, saving             │
 └────────────────────────┘                │ keeper: the terminals' file  │
                                           │   descriptors and the socket │
                                           └──────────────────────────────┘
```

The client starts one child process per host and speaks the protocol on its
standard input and output. For this computer the child is
`rttx-server attach`; for a remote host it is the system's `ssh` running the
same command there. Nothing else is needed on a host: no open port, no
service, no configuration.

## The server draws

The server runs the terminal emulator (`alacritty_terminal`, wrapped by
`rttx-term`). What a client gets is a **frame**: the visible rows as runs of
styled text, the cursor, the modes, the selection and search matches, and
the colours the program changed. After the first frame the server sends the
difference to the frame the client confirmed, and it sends the next one
only after the last was confirmed, so a slow client sees fewer frames and
never a stale queue of them.

Input goes the other way as what the user did, not as bytes: a key with its
modifiers, a mouse button at a cell, a paste, a scroll. The server turns
that into the bytes the program expects in the pane's current modes. The
client never needs to know those modes to be right.

A client therefore holds no terminal state that could go wrong. Attaching
to a pane, from the same client or another one, starts with the full frame.

A pane has the size its client shows it at, and keeps it while no client
shows it: detaching resizes nothing. A client that attaches before its
window has given the pane a place sends no size, and the pane stays as it
is until the client knows better. Resizing rewraps text and makes programs
redraw, so it happens only when what the user sees changes.

Frames go only to the client that holds a pane, and a client lets the
server wait with further frames for panes of tabs that are not in front.
What every client is told about every pane is small: its title, directory
and running command, and whether its program wrote to the terminal a
moment ago. From that and from the frames it holds back, a client marks
the tabs in which something goes on.

## Keeper and worker

The server is two processes from one executable.

The **keeper** opens the terminals, holds their file descriptors and the
listening socket, and starts the worker. It does nothing else, so there is
little in it that can fail. The **worker** does everything else: it runs
the emulators, talks to clients and saves state.

If the worker dies, the keeper starts another and hands it the same
descriptors; programs in the panes do not notice. A newer server replaces a
running one the same way: the keeper executes the new binary in place,
keeping the descriptors, and the new worker restores the panes from what
the old one saved.

## What is saved

For every pane the worker keeps, under the state directory:

- `meta.json`: what runs there, in which directory, its name and size;
- `checkpoint.bin`: the emulator's state, screen and scrollback;
- `output.<n>.log`: what the program wrote since the checkpoint.

A restored pane is the checkpoint with the log replayed into it. After a
reboot the programs are gone, so each pane gets a new shell in its
directory; where one of the user's rules matches the command that was
running, that command is started again. The worker accepts clients only
once restored panes have their programs, so a client never sees a pane
half way.

A checkpoint that cannot be read, because it is damaged or from another
version of the format, is dropped together with its log, and the pane
starts with an empty scrollback.

## Installing and updating

A connection begins with `Hello` in both directions, which carries the
protocol version and the build. The messages for this first exchange never
change their encoding.

- No server on the host: the client copies its own server executable
  there, into a directory named after the executable's hash, and connects
  again.
- An older server: the client sends `Replace`, the one request every
  version understands. The server executes the newer binary, which the
  client has just installed and is talking through, and the client connects
  again.
- A newer server than the client: the client says so and leaves it alone.

The server executable is linked statically against musl, so the one a
package ships runs on any x86_64 Linux host.

## One client per pane

Every client connected to a host is told about all of its panes. Showing a
pane means attaching to it, and a pane is attached to one client at a time.
Attaching to a pane another client holds fails unless the user asks to take
it over; the other client is then told who took it and shows that in place
of the pane. A client that disconnects frees its panes.

Tabs, splits and their sizes exist only in the client
(`~/.local/state/rttx/session.json`). Two clients of the same host can
arrange the same panes differently, or show different ones.

## The client

`rttx-model` holds what a client knows that no toolkit is needed for:
layouts as trees of splits, the session's tabs, the host list, the library,
preferences, colour schemes and the keymap. `rttx-client` is a connection to
one host that installs, updates and reconnects by itself and reports its
state.

In the application, `Workspace` combines the two. It is told what happens
(a key, a host's event, an answer to a request) and answers with *effects*
for the application to carry out: send this request, write that file, put
this text on the clipboard. It never draws or waits, so its behaviour is
tested by calling it.

Around it, the libcosmic application carries out effects and shows the
state. The terminal widget draws a frame: backgrounds, then the text of
each row shaped once and kept until the row changes, then the cursor. Text
is shaped a row at a time so that ligatures and combining marks work, and
checked against the cell grid: where a glyph does not sit on its cell, the
row is cut there so that one odd glyph cannot shift the rest.

When a tab's panes would be smaller than the minimum set in the
preferences, the tab shows one pane at a time. Resizing a split stops
before it would cause that.

## Checks

`just ci` runs formatting, Clippy with warnings as errors (the lint set is
in the workspace's `Cargo.toml`), spelling, unused dependencies, licences
and advisories, the tests and the documentation build.

The tests run the real parts against each other wherever that is possible:

- the emulator against recorded and generated input, with checkpoints
  compared to the emulator they were taken from, for random input too;
- the server as a process: clients speak the protocol to it through
  `rttx-server attach` while workers are killed, servers replaced and
  reboots simulated;
- the client's link against that server, including installation through a
  stand-in for `ssh`;
- the workspace by itself;
- the widgets without a window: events in, messages out;
- the whole window as pictures: scenes with made-up hosts are drawn by a
  renderer that needs no screen, with fonts and icons that come with the
  repository, and compared pixel by pixel with pictures kept next to the
  tests, at several window sizes and screen densities.

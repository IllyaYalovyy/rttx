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
the old one saved. The new keeper takes each terminal on its own: one it
can make nothing of costs that pane its program, which starts again as
after a reboot, and costs the others nothing.

## What is saved

For every pane the worker keeps, under the state directory:

- `meta.json`: what runs there, in which directory, its name and size;
- `checkpoint.bin`: the emulator's state, screen and scrollback;
- `output.<n>.log`: what the program wrote since the checkpoint;
- `commands.jsonl`: the commands the shell reported, one to a line;
- `history`: the command history of the pane's shell, for bash and zsh.
  fish keeps a history for each name in its own directory; a pane's is
  `rttx_<pane>_history` there, deleted with the pane.

A shell's history is its pane's own. The start-up code rttx adds to the
shell points it at the pane's file after the user's files had their say,
and has each command written as it is run. The file starts as a copy: of
the history of the pane a new pane was made from, or else of the history
the shell would have had. The user's own history file is read for that
and never written.

Next to the panes, `config.json` holds the server's settings.

A restored pane is the checkpoint with the log replayed into it. After a
reboot the programs are gone, so each pane gets a new shell in its
directory; where one of the user's rules matches the command that was
running, that command is started again. The worker accepts clients only
once restored panes have their programs, so a client never sees a pane
half way.

A checkpoint that cannot be read is moved to `unreadable` in the pane's
directory together with its log, and the pane starts with an empty
scrollback. It is not deleted: see "Growing without breaking".

## Installing and updating

A connection begins with `Hello` in both directions, which carries the
generation of the protocol and the build. The bytes of this first exchange
never change.

- No server on the host: the client copies its own server executable
  there, into a directory named after the executable's hash, and connects
  again.
- An older server: the client sends `Replace`, the one request every
  version understands. The server executes the newer binary, which the
  client has just installed and is talking through, and the client connects
  again. The panes go on: the new server reads what the old one saved and
  is handed its terminals.
- A newer server of the same generation: the client uses it as it is. Two
  computers with different versions of rttx share a host without sending
  its server back and forth.
- A server of a later generation: the client says so and leaves it alone.

The server executable is linked statically against musl, so the one a
package ships runs on any x86_64 Linux host.

## Growing without breaking

A server runs for months on a host nobody updates on purpose, a client is
updated on one computer and not on another, and what is on disk was
written by whatever ran last. So every format here is read by builds
older and newer than the one that wrote it. None carries a version to
compare, and none is ever converted from one shape to another. rttx 1.x
went the other way three times: an exact version match that refused
servers one release apart, formats that changed in place, and chains of
conversions that were in the end deleted together with the data they could
not convert. The rules below are what was learnt from that.

**Messages and binary files** (the protocol, `checkpoint.bin`, the resize
records of the log, what a keeper hands to the one that replaces it) are
CBOR, written by the rules in `rttx_proto::cbor`:

- A field and a kind of message are known by a number, which is never
  given to anything else, also not after its owner is gone.
- A structure is a map from numbers to values. A reader passes over the
  numbers it does not know, so adding a field breaks no reader.
- Every field added later has a value that stands for "not said", so a
  reader gets by without it.
- A field never changes its meaning, its type or its range. What would
  change gets a new number next to the old one.
- A choice among kinds may get more kinds. Where one stands, a reader that
  does not know it sees "something I do not know" and either takes the
  default (a colour, the shape of a cursor) or leaves the whole message
  out (a key, a request).

From these follows how the two sides treat what they do not know. A
request of a kind the server does not know is answered with `Unsupported`,
so the client is not left waiting and can do without. An event or an input
of an unknown kind is passed over. A client changes the server's settings
by naming the ones it sets; those it does not know of stay as they are.

**The first exchange** is the one thing outside these rules, because it is
what decides whether the rules apply. `Hello` and `Replace` have a fixed
layout of bytes that every build ever released reads, and what follows the
known part of a `Hello` is ignored. A client can therefore always learn
what it has reached, and always replace it. `Hello` carries a *generation*
of the protocol: it changes only if these rules themselves are given up,
and a client and a server of different generations do nothing with each
other but that replacement. Everything else is an addition.

**Files a person may edit** (`settings.toml`, `hosts.toml`,
`library.toml`) and the JSON files (`session.json`, `meta.json`,
`config.json`) follow the same idea in their own notation, set out in
`rttx_model::store`:

- What is missing is filled in with its default.
- What is there and not known is kept, and written back where it was when
  the file is saved. That holds for each table and each entry of a list: a
  host, a command, a tab.
- A named choice that is not known (a theme, a way to run a command, a
  way to reach a host) is kept as it is written. The program acts as if
  the default had been chosen, and a host it cannot reach is listed and
  says why.
- A tab arranged in a way an older client does not know is not shown there,
  and is written back with the others.
- A field added after the first release is left out of the file while it
  has its default. What a newer program writes for values an older one
  knew is then the very text the older one wrote, and the tests that keep
  such a text stay as they are when a field is added.

**Nothing that cannot be read is written over or deleted.** A preferences,
hosts or library file with a mistake in it stays where it is; the program
runs with defaults, says what is wrong and saves no changes to that part
until the file is mended. What only the program writes and has to go on
writing (the session, a checkpoint with its log, the server's settings,
the directory of a pane whose program still runs) is moved aside with
`unreadable` in its name, and a new one is started.

**Kept samples** hold all of this in place. For every kind of message, for
a checkpoint, for a hand-over between keepers, for a log and for each
file, the tests contain what a released build wrote, byte for byte, and
that must be read for ever: a change that breaks reading it fails the
build, and the sample is never edited to make it pass. Each sample is also
read as a later build might write it, with a field nobody knows yet added
to every structure and a kind nobody knows yet in place of every choice,
and for files it is checked that nothing of that is lost in saving.

To add something: give it the next free number or a new name, make it
optional, and add a sample.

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
  reboots simulated, and while they say things a later version might say;
- every format against samples kept from the build that introduced it
  (see "Growing without breaking");
- the client's link against that server, including installation through a
  stand-in for `ssh`;
- the workspace by itself;
- the widgets without a window: events in, messages out;
- the whole window as pictures: scenes with made-up hosts are drawn by a
  renderer that needs no screen, with fonts and icons that come with the
  repository, and compared pixel by pixel with pictures kept next to the
  tests, at several window sizes and screen densities.

# Design

hopen (herdr-open) opens file paths and URLs that coding agents print in herdr panes. A click
opens the file with the system's default app. A pane on a remote machine works the same way: the
file is opened on the machine the person is sitting at. This page records how it works and why,
including facts measured against herdr and the agent CLIs, so changes can be checked against
them.

## Why

Agents report their work as paths: screenshots, generated images, reports, logs. herdr colors
those paths but does not open them, so each one has to be copied into another terminal. When the
pane runs on another machine, even that does not work: the file is not on the computer in front
of the person.

## Goals

- Ctrl+click on a file link opens it. This is the main path and needs no extra keys.
- A hotkey shows every path and URL on screen with a hint. A plain click or the hint letter opens
  one. This is the fallback for text that is not a link (Codex output, plain prose, logs).
- In a pane on a remote machine, both paths open the file on the machine where the person
  clicked. The file is copied there first.
- Nothing keeps running in the background on any machine. hopen runs only when a click or hotkey
  starts it.

Not goals:

- `localhost` URLs printed on a remote machine. They open on the local machine and reach the
  wrong server. Port forwarding is [herdr-portfwd](https://github.com/miko-misa/herdr-portfwd)'s
  job.
- Changing what agents print. Asking agents to write paths as links costs tokens and attention
  on every turn.
- A remote machine that cannot connect back to the local machine (a laptop that only reaches
  out to a cloud server). See "Later" below.
- Windows.
- Linux as the machine the person sits at. Linux works as a remote machine (finding paths,
  sending copies). Opening on a Linux desktop uses `xdg-open` and is best effort: a herdr server
  started without the desktop session's `DISPLAY`/`WAYLAND_DISPLAY`/`DBUS_SESSION_BUS_ADDRESS`
  may fail to open, and hopen then shows a notification.

Must never happen:

- A click runs a program. Executables, scripts, app bundles and files whose default app runs
  code (see "Opening on this machine") are shown in the file manager, never opened.
- A path from the screen reaches a shell command line. Paths travel as arguments or inside a
  data stream, never as shell text.

## What herdr and the agents do

Measured on herdr 0.9.5, Claude Code 2.1.337 and Codex 0.173 (macOS).

### Links

- herdr captures the mouse (`ui.mouse_capture = true`, the default). Ctrl+click is the link
  modifier on every platform, macOS included, because captured mouse reports do not carry
  Command.
- Only OSC 8 hyperlinks and `http(s)` URLs are link targets. A plain path in the text is not.
- A plugin's `[[link_handlers]]` entry catches clicked URLs that match its `pattern` (a Rust
  regex) and runs one of its actions. The action receives the URL in `HERDR_PLUGIN_CLICKED_URL`.
  Handlers run only while mouse capture is on.
- Without a matching handler, herdr opens `http(s)` URLs and ignores everything else, including
  `file://`.
- `herdr pane read --format ansi` does not include OSC 8 sequences, so a plugin cannot read link
  targets back from a pane.

### Agents

- Claude Code emits OSC 8 links when `FORCE_HYPERLINK=1` is set. A Markdown link to a file, such as
  `[/abs/a.jpg](/abs/a.jpg)` or `[label](file:///abs/a.jpg)`, becomes
  `file:///abs/a.jpg` with an empty host. `https` URLs become links. Paths in prose or in
  backticks do not.
- Codex links only `https` URLs. A Markdown file link shows its label with no link, whatever
  `file_opener` is set to.

So Ctrl+click covers Claude Code's file links. Everything else needs the hotkey.

### Remote machines

herdr's saved machines let one client show panes from several servers over SSH.

- A Ctrl+click in a remote pane goes to that pane's server. The server runs its own plugins'
  link handlers. When no handler matches and the URL is `http(s)`, the client opens it locally.
  This is why remote `https` links already open on the local machine.
- Keybindings for plugin actions and custom commands also run on the server that owns the
  focused pane (`src/client/shell/actions.rs`). The command must exist on that server.
- Plugin invocations carry no information about which client clicked
  (`PluginInvocationContext`).
- Each client attached from another machine shows up on the server as a
  `herdr remote-client-bridge` process started by `sshd`. Its environment holds
  `SSH_CONNECTION`, whose first field is the client's address. A client started on the server
  machine itself is an ordinary `herdr` process with a terminal.
- `herdr --machine <label> plugin action invoke <action> --plugin <id>` runs an action on a saved
  machine's server. It works in both directions when both machines save each other.
  `plugin action invoke` from the CLI cannot pass arguments to the action.
- herdr's own SSH connections use `ControlMaster=auto` with `ControlPersist=600`, so repeated
  `--machine` calls are fast.

## How it works

Every trigger ends in one function, `open_target(target, request)`. `target` is a local path or
an `http(s)` URL. `request` carries the line the path named, the placement the picker chose and
the pane the click came from. A text file clicked in a pane opens in an editor beside that pane
(see "Editing text files"). For anything else, `open_target` decides where to open (see "Where to
open"). If that is the machine hopen runs on, it opens the target there. Otherwise it relays the
target to the other machine.

### Ctrl+click (main path)

```toml
[[link_handlers]]
id = "file"
title = "Open file"
pattern = "^file://"
action = "open-link"
```

`open-link` reads `HERDR_PLUGIN_CLICKED_URL`, percent-decodes the path, and drops a host part
equal to `localhost` or empty. A `file://` URL with another host is refused, since hopen cannot
tell which machine it names. When the path with a trailing `:line` or `:line:col` does not
exist, it splits that suffix off and keeps the line for an editor. `http(s)` links are left to
herdr.

### Hotkey (fallback)

The action `pick` runs on the focused pane's server:

1. It reads the focused tab's layout with `pane layout --pane <focused>`: the tab's area and each
   visible pane's rect (only the focused pane when the tab is zoomed). For each pane it reads the
   visible text with `pane read --source visible`, keeping the rect's height, and its cwd with
   `pane get`. Capture happens here, before the picker opens. Capturing from inside the picker
   deadlocks.
2. In each pane it finds candidates: absolute paths, `~/` paths, `./` and `../` paths, and bare relative
   paths with a `/` that exist relative to the pane's cwd, plus `http(s)` URLs. It strips
   surrounding quotes, brackets, backticks and trailing punctuation. It splits off `:line:col`
   and keeps the line.
   When a word as it stands names nothing that exists, it is also read without `**` around it, a
   Korean label before it (`경로:/a.png`) or Korean text after it (`/a.png를`). An ASCII label
   stays: `server:/a.png` is a file on another machine.
   Candidates that do not exist are kept and marked, so the person sees why nothing opens.
   A path a long line wraps is matched across the wrap when the joined text exists.
   Each candidate is moved to its pane's place in the tab and remembers that pane, so the
   chosen one opens beside the pane it was seen in, in that pane's cwd.
3. It draws every pane's rows at its rect into one screen of the tab's size, each cut at its
   rect's right edge, and opens the plugin pane `picker` with `--placement zoomed --target-pane
   <focused>`, so it covers the whole tab. herdr 0.9.5 opens an overlay or popup only over the
   active pane and refuses a target pane for them; a zoomed plugin pane takes one and lands in its
   tab, and the tab un-zooms when it closes. The picker redraws the captured tab and puts a short
   hint (`a`, `s`, `d`, … then two letters) before each candidate.
4. The person presses a hint, or clicks a candidate. The picker enables SGR mouse reporting
   (`\e[?1000;1006h`), so a plain click works. Esc or `q` closes it. Hints match regardless of
   case. A hint whose last key is uppercase asks for a tab, a lowercase one for a split, and a
   click leaves the choice to the config.
5. The chosen candidate goes to `open_target`, and the picker closes.

The candidate list (each with its pane's id) and the captured tab go to the picker in a file under the plugin's state
directory, keyed by a random id passed in the pane's environment.

### Editing text files

A target is a text file when it is a regular file, its first 8 KiB have no NUL and read as UTF-8,
and its extension is not `html`, `htm`, `svg` or `pdf`. Three bytes past the window are read
too, so a character the window cuts is checked whole; a Latin-1 byte at the window's edge is not
mistaken for one. The check uses the real path after resolving symlinks.

When the request names a pane, a text file never takes the route below. hopen runs on the pane's
server, so the editor opens the original there, wherever the person sits.

- `herdr pane get <pane>` gives the pane's workspace and cwd.
- `herdr plugin pane open --entrypoint editor --cwd <pane cwd> --focus --env HOPEN_FILE=<path>
  [--env HOPEN_LINE=<n>]` opens the editor. A split adds `--placement split --target-pane <pane>
  --direction right`; a tab adds `--placement tab --workspace <workspace>`.
- Measured on herdr 0.9.5: a split lands in the target pane's tab; a tab placement refuses a
  target pane or direction; a plugin pane or tab closes when its process exits; the pane's cwd
  defaults to the plugin directory unless `--cwd` is given.
- The pane comes from the action context's `focused_pane_id` for a Ctrl+click, from
  `HERDR_PANE_ID` for `hopen open`, and from the captured pane for the picker.
- The placement comes from the picker's hint case. Otherwise it comes from `config.json` in
  the plugin's config directory: `{"open_in": "split" | "tab"}`. herdr names that directory in
  `HERDR_PLUGIN_CONFIG_DIR` to plugin actions only, so `hopen open` in a shell asks
  `herdr plugin config-dir agent.hopen`. A missing file means split. A bad
  value shows a notification and means split.
- If `pane get` fails, the target takes the route below. If the editor pane cannot open, a
  notification says so; the default app is not tried instead.

`_editor` runs in the plugin pane:

1. It asks `$SHELL -lic` (a login shell, as a terminal pane starts, since PATH often comes from
   `~/.zprofile`) for `$VISUAL`, `$EDITOR` and `$PATH`, written to a private file, since the
   herdr server may not have read `~/.zshrc`. The shell runs in a session of its own, so it
   cannot take the pane's terminal. It has 10 seconds; then its whole process group is killed
   and the server's own `$VISUAL`/`$EDITOR` are used.
2. It runs `sh -c 'exec $HOPEN_EDITOR "$@"' sh [+N] <path>` with the first non-empty editor
   (`vim` if none) and the shell's `PATH`. Only the person's own editor string is shell text, and
   it is split on spaces without quote handling; the path and line are arguments.
3. `+N` goes only to `vi`, `vim`, `nvim`, `nano`, `emacs`, `micro` and `kak`.
4. If the editor cannot be run (exit 126 or 127), the pane shows why and waits for Enter.

### Opening on this machine

- A file opens with `open` on macOS or `xdg-open` on Linux.
- A directory opens in the file manager.
- An executable file, a script (`#!` first line) or an `.app` bundle is revealed instead
  (`open -R` on macOS; the parent directory on Linux).
- So is a file or bundle whose default app runs code or changes the system without an exec bit
  or `#!`, chosen by extension, case ignored: `terminal`, `command`, `tool`, `jar`, `fileloc`,
  `inetloc`, `workflow`, `pkg`, `mpkg`, `prefPane`, `saver`, `mobileconfig` (macOS) and `desktop`,
  `AppImage` (Linux). One list applies on both platforms.
- Every check uses the real path after resolving symlinks, so a link to such a file is revealed
  too.
- A missing path shows a herdr notification and opens nothing.
- An `http(s)` URL opens in the default browser.

The program and the path go to `std::process::Command` as separate arguments.

### Where to open

hopen runs on the server that owns the pane. It decides which machine the click came from:

1. List the clients attached to this server: each `herdr remote-client-bridge` process owned by
   the user (read `SSH_CONNECTION` from its environment: `ps -E` on macOS,
   `/proc/<pid>/environ` on Linux), and each local `herdr` client process with a terminal.
2. If there is no remote client, open here.
3. If there are only remote clients, the click came from one of them.
4. If there are both, check this machine's input idle time (macOS: `HIDIdleTime` from
   `ioreg -c IOHIDSystem`). Under 2 seconds means the click was made here, so open here.
   Otherwise it came from a remote client. On Linux, where idle time is not read, a local client
   wins.
5. With one remote client, its address names the machine. Match it against this server's saved
   machines (`herdr machine list --json`): resolve each enabled profile's SSH target with
   `ssh -G <target>` and compare `hostname` (and its DNS addresses) with the address. The
   matching profile is where the file goes.
6. With several remote clients, use the most recently started bridge process.
7. If no saved machine matches, show a notification that says which address clicked and that
   it needs to be saved as a machine here. Open nothing.

### Relaying to another machine

From the source machine (`S`, where the pane runs) to the target machine (`T`, matched above):

1. **Size check.** A file over 200 MB, or a directory over 50 MB or 1,000 files, is not copied.
   A notification shows the path, its size and, for a directory, its file count.
2. **Copy.** `tar -C / -cf - -- <path relative to />` on `S`, piped into
   `ssh <T's target> <fixed command>` that extracts with `tar -xmf` into
   `${XDG_CACHE_HOME:-~/.cache}/hopen/files/<S's short hostname>/` on `T`. `-m` gives the copy
   its arrival time, so cleanup does not remove a fresh copy of a file last changed over 7 days
   ago. `ssh` runs with `-o BatchMode=yes -o ConnectTimeout=10 -o ServerAliveInterval=5
   -o ServerAliveCountMax=3`, so a peer that drops off mid-copy ends the session in about 15
   seconds. The remote command is a fixed string; the path is only inside the tar stream.
   Directories are made `0700`. A copy that already exists is replaced, so a second click gets
   the current file.
3. **Request.** In the same `ssh` session, a request file goes to
   `${XDG_CACHE_HOME:-~/.cache}/hopen/inbox/<epoch seconds>-<pid>.json`:
   `{"path": "files/<S's short hostname>/<path>"}` (relative to the cache) for a file, or
   `{"url": "<url>"}` for a URL. It is written to a temporary name and renamed, so a reader
   never sees half a file.
4. **Open.** `herdr --machine <T's label> plugin action invoke open-inbox --plugin
   agent.hopen`. On `T`, `open-inbox` takes every request in the inbox, oldest first,
   deletes each one, and opens it with the rules in "Opening on this machine". A request whose
   path is outside the cache directory is refused. A request written more than 120 seconds ago,
   or whose name has no readable time, is deleted without opening: opening it long after the
   click would surprise the person.
5. **Cleanup.** `open-inbox` removes cached copies older than 7 days, and claimed (`*.taking`)
   or half-written (`.*.tmp`) inbox files left for more than 120 seconds.

If `T` does not have hopen installed, `invoke` fails, and `S` shows a notification saying so.

## Manifest

```toml
id = "agent.hopen"
name = "hopen"
version = "1.2.0"
min_herdr_version = "0.9.5"
description = "Open file paths and URLs from agent output, also from remote machines"
platforms = ["macos", "linux"]

[[build]]
command = ["sh", "scripts/install.sh"]

[[actions]]
id = "open-link"
title = "hopen: open clicked link"
contexts = ["pane"]
command = ["bin/hopen", "_link"]

[[actions]]
id = "pick"
title = "hopen: pick a path or URL on screen"
contexts = ["pane"]
command = ["bin/hopen", "_pick"]

[[actions]]
id = "open-inbox"
title = "hopen: open files sent from another machine"
contexts = ["global"]
command = ["bin/hopen", "_inbox"]

[[link_handlers]]
id = "file"
title = "Open file"
pattern = "^file://"
action = "open-link"

[[panes]]
id = "picker"
title = "hopen"
placement = "overlay"
command = ["bin/hopen", "_picker"]

[[panes]]
id = "editor"
title = "edit"
placement = "split"
command = ["bin/hopen", "_editor"]
```

The hotkey is the user's choice, bound in herdr's `config.toml` to the `pick` action. The README
shows an example binding and how to set `FORCE_HYPERLINK=1` for Claude Code.

`hopen open <path|url>` is also a plain command, for scripts and for testing the relay by hand.

## Code layout

The repository is `seanparkcodes/herdr-open`, MIT licensed.

Rust, single binary, the same shape as the other herdr plugins (herdr-accounts,
herdr-worktree): `Cargo.toml`, `herdr-plugin.toml`, `scripts/install.sh` building or downloading
`bin/hopen`, unit tests beside the code, behaviour checks in `test/guards.sh`, a release
workflow that builds macOS and Linux on version tags. The version lives in `Cargo.toml`, `Cargo.lock` and `herdr-plugin.toml`.

Modules:

- `detect`: candidate finding in captured text. Pure, table-tested.
- `link`: `file://` URL parsing. Pure.
- `route`: the "Where to open" decision, with the process list, idle time and machine list
  passed in. Pure, table-tested.
- `relay`: copy, request and invoke.
- `open`: opening on this machine.
- `edit`: text detection, the editor pane and its config.
- `picker`: the picker, which covers the tab.
- `herdr`: calls to the herdr CLI through `HERDR_BIN_PATH`.

## Testing

- Unit tests for `detect`, `link` and `route`, including the measured cases above: Claude's
  `file:///` links, wrapped paths, paths in backticks and brackets, `:line:col`.
- An integration test for `relay` that replaces `ssh` and `herdr` with scripts on `PATH`, and
  checks the tar stream, the request file and the refusal of paths outside the cache.
- By hand on two machines that save each other: Ctrl+click and the hotkey on a local pane, on a
  remote pane viewed from the other machine, and on a remote pane with a client open on both.

## Later

- A listener mode for a remote machine that cannot connect back. The local machine would keep
  one SSH connection per saved machine and pull requests, the way
  [herdr-link-opener](https://github.com/bhoov/herdr-link-opener) relays URLs. It needs a resident
  process, so it stays out until someone needs it.
- Previews in the picker (image thumbnails, file size).

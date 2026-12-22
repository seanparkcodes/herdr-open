# herdr-open

hopen is a [herdr](https://herdr.dev) plugin that opens the file paths and URLs coding agents print. Ctrl+click a file link, or press a hotkey and pick any path or URL on screen. The file opens with the system's default app.

It also works when the agent runs on another machine. If you sit at `laptop` and the pane runs on `server`, hopen copies the file to `laptop` and opens it there.

How it works and why: [docs/design.md](docs/design.md).

## Install

```sh
herdr plugin install seanparkcodes/herdr-open
```

herdr runs `scripts/install.sh`, which downloads the release build for your platform or builds with `cargo`. It also links `hopen` into `~/.local/bin` when that name is free.

Requires herdr 0.9.5 or later, on macOS or Linux.

## Use

### Ctrl+click a file link

herdr hands every clicked `file://` link to hopen. Mouse capture must be on (`ui.mouse_capture`, the default). `http(s)` links stay with herdr.

Claude Code prints file links only when `FORCE_HYPERLINK=1` is set. Set it in the shell profile that herdr panes use, for example `~/.zshrc`:

```sh
export FORCE_HYPERLINK=1
```

A trailing `:line` or `:line:col` is dropped when the path with it does not exist. A text file then opens at that line.

### Pick from the screen

For text that is not a link (Codex output, logs, plain prose), bind a key to the `pick` action in herdr's `config.toml`:

```toml
[[keys.command]]
key = "prefix+f"
type = "plugin_action"
command = "agent.hopen.pick"
description = "hopen: pick a path or URL"
```

The key shows every path and URL in the current tab with a short hint, from every pane you can see, not only the focused one. So with hopen's editor open beside an agent, the agent's paths can still be picked. A zoomed pane shows only itself. Type the hint or click the target. Esc or `q` cancels. Targets that do not exist are marked.

For a text file, a lowercase hint (`a`) opens the editor in a split pane and an uppercase hint (`Shift+A`) opens it in a new tab. A click uses the default from the config file (see "Text files").

### From a shell

```sh
hopen open /home/u/report.pdf
hopen open https://example.com
```

`hopen open` takes the same route as a click. Inside a herdr pane, it opens a text file in an editor beside that pane. It also relays other files when you watch the pane from another machine.

## What opens

- A text file opens in an editor inside herdr (see "Text files").
- Any other file opens in its default app, a directory in the file manager, a URL in the browser.
- Outside the editor rule (a binary file, or `hopen open` outside herdr), an executable, a script (`#!` first line) or an `.app` bundle is shown in the file manager, never run.
- So is a file whose default app would run code: `.command`, `.terminal`, `.tool`, `.jar`, `.fileloc`, `.inetloc`, `.workflow`, `.pkg`, `.mpkg`, `.prefPane`, `.saver`, `.mobileconfig`, `.desktop` and `.AppImage`, also through a symlink.
- A missing path, or any other problem, shows a herdr notification.

## Text files

A file opens in an editor when its first 8 KB hold UTF-8 text. `.html`, `.htm`, `.svg` and `.pdf` files open in their default app instead.

- The editor opens to the right of the pane you clicked in, or in a new tab, and gets the focus. It closes when you quit the editor.
- The editor is `$VISUAL`, then `$EDITOR`, then `vim`, as your login shell sets them. hopen asks the shell, so values set in `~/.zshrc` count. The value is split on spaces, so an editor path with a space in it does not work.
- `vi`, `vim`, `nvim`, `nano`, `emacs`, `micro` and `kak` start at the clicked line.
- The file opens on the machine that runs the pane, so you edit the original even when you watch the pane from another machine.
- Scripts open in the editor too. The editor does not run them.

To open in a new tab by default, put this in `config.json` in hopen's config directory (`herdr plugin config-dir agent.hopen`):

```json
{"open_in": "tab"}
```

The value is `"split"` (the default) or `"tab"`. It applies to Ctrl+click, a click in the picker and `hopen open`.

## Remote machines

When the pane runs on `server` and you watch it from `laptop`, hopen on `server` finds which machine clicked and sends the file there. Text files are the exception: they open in an editor on `server` (see "Text files"). This needs:

- hopen installed on both machines.
- Both machines saved in each other's herdr (`herdr machine add`), so `server` can reach `laptop` over SSH and `laptop` can reach `server`.

The copy lands in `~/.cache/hopen/files/<server's hostname>/` on `laptop` (under `$XDG_CACHE_HOME` when set) and opens from there. A second click replaces it. Copies older than 7 days are removed.

If the click comes from an address that `server` has not saved, hopen shows a notification with that address and opens nothing.

## Limits

- A file over 200 MB, or a directory over 50 MB or 1,000 files, is not copied.
- A file whose default app would run code (see "What opens") is only shown in the file manager. Open it yourself if you trust it.
- A relayed request that waits more than 2 minutes before it is opened is dropped.
- The remote machine must be able to connect back to yours over SSH.
- `localhost` URLs printed on a remote machine open on your machine, which is the wrong server. Use port forwarding for those.
- When a client is attached on `server` itself and another client watches from `laptop`, macOS tells them apart by recent keyboard and mouse input on `server`. Linux cannot, so the client on `server` wins.
- On a Linux desktop, opening goes through `xdg-open` and needs the desktop session's environment in the herdr server.
- Windows is not supported.

## Later

- A mode for a remote machine that cannot connect back, which pulls requests over one kept SSH connection.
- Previews in the picker (image thumbnails, file size).

## License

MIT

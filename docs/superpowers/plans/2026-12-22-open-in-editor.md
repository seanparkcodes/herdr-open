# Open text files in an editor inside herdr: implementation plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** A clicked or picked text file opens in `$VISUAL`/`$EDITOR`/`vim` in a herdr split pane or tab, on the machine that runs the pane, at the clicked line.

**Architecture:** A new `edit` module decides "is this a text file to edit" and opens the plugin pane `editor` (`bin/hopen _editor`) next to the pane the click came from. `dispatch::open_target` asks it first; everything else keeps today's route (here or relay). The picker returns the placement chosen by the hint's case.

**Tech Stack:** Rust 2024, serde_json, libc; herdr 0.9.5 plugin CLI.

**Spec:** `docs/superpowers/specs/2026-12-19-open-in-editor-design.md`

## Global Constraints

- herdr 0.9.5. Facts measured on it (2026-12-22):
  - `herdr plugin pane open --plugin agent.hopen --entrypoint editor --placement split --target-pane <pane> --direction right --cwd <dir> --focus --env K=V` opens in the target's tab.
  - `--placement tab` refuses `--target-pane`/`--direction`; it takes `--workspace <id>`.
  - A plugin pane or tab closes when its process exits.
  - The pane's cwd defaults to the plugin directory, so always pass `--cwd`.
  - Action context (`HERDR_PLUGIN_CONTEXT_JSON`) has `focused_pane_id`, `focused_tab_id`, `focused_workspace_id`, `clicked_url`.
  - The config dir comes in `HERDR_PLUGIN_CONFIG_DIR`.
- A path never goes into shell text. The editor command string is the user's own; the path and line reach it as arguments.
- Config: `$HERDR_PLUGIN_CONFIG_DIR/config.json`, `{"open_in": "split" | "tab"}`. Missing → split. Bad value → notification, then split.
- View extensions that stay with the default app: `html`, `htm`, `svg`, `pdf` (case ignored).
- Version 1.1.0 in `Cargo.toml`, `Cargo.lock`, `herdr-plugin.toml`, `docs/design.md`.

## Review Focus

1. A Latin-1 or UTF-16 file: it is not UTF-8, so it goes to the default app, never to vim as mojibake. Test in Task 1.
2. A UTF-8 file whose first 8 KiB end mid-character is still text. Test in Task 1.
3. A remote viewer clicks a text file: it opens in an editor on the pane's machine with no `ssh`, and an image still relays. Guard in Task 3.
4. `EDITOR="code -w"` or an editor with no `+N` support: the editor gets no `+N`, and its arguments still split. Test in Task 2.
5. `hopen open` outside herdr (no pane id): today's behaviour, never an editor attempt. Guard in Task 3.

---

### Task 1: `edit` module: text detection, placement, config

**Files:** Create `src/edit.rs`; modify `src/main.rs` (add `mod edit;`).

**Interfaces (produces):**
- `pub enum Placement { Split, Tab }`
- `pub fn is_text(path: &Path) -> bool`: regular file, extension not in VIEW, first 8192 bytes have no NUL and are UTF-8; an incomplete last character is allowed (`Utf8Error::error_len() == None`). Empty file → true.
- `pub fn parse_config(text: &str) -> Result<Placement, String>`: reads `open_in`.
- `pub fn configured() -> Placement`: reads the file; a missing file → Split; Err → notify, Split.

- [ ] Write the tests: `utf8_text_is_text`, `empty_is_text`, `nul_is_not_text`, `latin1_is_not_text` (bytes `b"caf\xe9"`), `cut_utf8_at_8k_is_text` (8191 ASCII bytes + `"한"`), `view_extensions_are_not_text` (`a.HTML`, `b.svg`, `c.pdf` with text content), `directory_is_not_text`, `config_values` (`split`, `tab`, bad value → Err, missing key → Split).
- [ ] Run `cargo test edit`: they fail to compile.
- [ ] Implement.
- [ ] Run `cargo test`: all pass.
- [ ] Commit.

### Task 2: open and run the editor pane

**Files:** modify `src/edit.rs`, `src/main.rs` (`_editor`), `herdr-plugin.toml` (`[[panes]] id = "editor"`, `placement = "split"`, `command = ["bin/hopen", "_editor"]`).

**Interfaces:**
- `pub struct Origin { pub pane: String, pub workspace: String, pub cwd: PathBuf }`
- `pub fn origin(pane: &str) -> Option<Origin>`: from `herdr pane get <pane>` (`result.pane.workspace_id`, `cwd`).
- `pub fn open(path: &Path, line: Option<u32>, how: Placement, at: &Origin) -> Result<(), String>`: runs `plugin pane open` (args above) with `--env HOPEN_FILE=<path>` and, when there is a line, `--env HOPEN_LINE=<n>`.
- `pub fn editor_main()` (`_editor`) asks the user's login shell for the editor:
  - Run `$SHELL -ic` with a fixed script that writes `$VISUAL`, `$EDITOR` and `$PATH` on three lines to the file named by `$HOPEN_OUT`.
  - Pick the first non-empty value of VISUAL, then EDITOR, then `vim`.
  - Exec `sh -c 'exec $HOPEN_EDITOR "$@"' sh [+N] <path>` with that PATH. Word splitting of the editor string is intended.
  - Any failure: show a notification, wait for Enter, exit.
- `fn editor_args(editor: &str, line: Option<u32>, path: &Path) -> Vec<OsString>`: `+N` only when the editor's first word's basename is `vi`, `vim`, `nvim`, `nano`, `emacs`, `micro` or `kak`.

- [ ] Write the tests:
  - `editor_args_line_for_vim`: `"nvim"`, `Some(12)` → `["+12", path]`.
  - `editor_args_no_line_for_code`: `"code -w"`, `Some(12)` → `[path]`.
  - `editor_args_path_with_dir_prefix`: `"/opt/homebrew/bin/vim"` → line kept.
- [ ] Run: they fail.
- [ ] Implement.
- [ ] Run: they pass.
- [ ] Commit.

### Task 3: route text to the editor; line numbers; picker case

**Files:** modify `src/link.rs`, `src/detect.rs`, `src/dispatch.rs`, `src/main.rs`, `src/picker/mod.rs`, `src/picker/view.rs`, `test/guards.sh`.

**Interfaces:**
- `link::split_location(path, exists) -> (PathBuf, Option<u32>)`: same rule as `strip_location`, which becomes a thin wrapper or is removed.
- `Candidate.line: Option<u32>`, carried in the pick file as `"line"`.
- `pub struct Request { pub line: Option<u32>, pub how: Option<Placement>, pub origin: Option<String> }`, where `origin` is the pane id.
- `dispatch::open_target(target: Target, req: Request) -> bool`:
  - A `Target::Path` with an origin and `edit::is_text(canonical)` goes to `edit::open` with `how` or `configured()`.
  - Anything else, or an origin whose `pane get` fails, takes today's path.
- Origins:
  - `_link`: context `focused_pane_id`.
  - `hopen open`: `HERDR_PANE_ID`.
  - Picker: the pane `_pick` captured, stored in the pick file as `"pane"`.
- `picker::choose` returns `Option<(usize, Option<Placement>)>`:
  - A hint typed in lowercase → `Some(Split)`.
  - The same hint whose last key is uppercase → `Some(Tab)`. Hints match case-insensitively.
  - A click → `None`.
- Status line: ` hopen  N targets · key or click · Shift+key: new tab · q cancels `.

- [ ] Write the unit tests:
  - `split_location_returns_line`: `/tmp/a.rs:12:3` → (`/tmp/a.rs`, `Some(12)`).
  - `detect` `line_col_dropped` also asserts `line == Some(12)`.
  - Picker `state_round_trips` with a line and a pane.
  - View: `upper_hint_is_tab`.
- [ ] Write the guards:
  - (fake `herdr pane get` returns `{"result":{"pane":{"workspace_id":"w1","cwd":"<dir>"}}}`) A text click with no remote logs `plugin pane open ... --entrypoint editor --placement split --target-pane p1` and `HOPEN_LINE=12`.
  - With `config.json` set to tab, it logs `--placement tab --workspace w1`.
  - A remote bridge plus a text file: no `ssh`.
  - A remote bridge plus a png: relays.
  - `hopen open` of a text file without `HERDR_PANE_ID` runs the opener.
  - `_editor` with a stub `SHELL` and `EDITOR="<stub> --wait"` gets `--wait +12 <path>`.
- [ ] Run: they fail.
- [ ] Implement.
- [ ] Run `cargo test` and `test/guards.sh`: they pass.
- [ ] Commit.

### Task 4: docs, version, release, install

- [ ] Docs: README "What opens" and a config section. `docs/design.md`: the editor rules, the herdr facts above, the manifest, 1.1.0.
- [ ] Run fmt, clippy `--all-targets`, tests and guards.
- [ ] Real herdr check: link the build (`HOPEN_BUILD_FROM_SOURCE`) on vega.
  1. `hopen open <file>:3` in a pane: split with nvim at line 3, closed on `:q`.
  2. `config.json` set to tab: a new tab.
  3. A png still opens in Preview.
- [ ] Run deslop, open the PR, wait for CI, merge, tag `v1.1.0`, wait for the release.
- [ ] Install on vega and orion: `herdr plugin install seanparkcodes/herdr-open --ref v1.1.0 -y`.

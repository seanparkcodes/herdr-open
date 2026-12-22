#!/bin/sh
# Behaviour checks against a throwaway HOME with stand-in herdr, ssh, ps, ioreg, open and xdg-open.
# The stand-ins append their argv to $T/calls.log; nothing touches the network or the real herdr.
set -u
cd "$(dirname "$0")/.."
BIN=$PWD/target/release/hopen
[ -x "$BIN" ] || { echo "build first: cargo build --release" >&2; exit 1; }

T=$(cd "$(mktemp -d)" && pwd -P)
trap 'rm -rf "$T"' EXIT
export HOME=$T/home
unset HERDR_ACTIVE_PANE_ID HERDR_PANE_ID HERDR_PLUGIN_CONTEXT_JSON HERDR_PLUGIN_CONFIG_DIR XDG_DATA_HOME XDG_CACHE_HOME VISUAL
mkdir -p "$HOME" "$T/fake" "$T/peer"
: > "$T/calls.log"
for name in open xdg-open; do
  printf '#!/bin/sh\necho "%s $*" >> "%s/calls.log"\n' "$name" "$T" > "$T/fake/$name"
done
# ssh: `-G` prints the saved machine's address; otherwise drop the options and the target, then
# run the remote command here as the peer machine.
cat > "$T/fake/ssh" <<STUB
#!/bin/sh
if [ "\$1" = -G ]; then echo "ssh-config \$*" >> "$T/calls.log"; echo "hostname 100.64.0.2"; exit 0; fi
echo "ssh \$*" >> "$T/calls.log"
while [ \$# -gt 0 ]; do case \$1 in -o) shift 2 ;; -*) shift ;; *) break ;; esac; done
shift
HOME="$T/peer" exec sh -c "\$*"
STUB
# herdr: open-inbox on machine "peer" or "laptop" runs the peer's hopen; on "nohopen" it fails;
# `machine list` names one saved machine, "laptop"; the rest is logged.
cat > "$T/fake/herdr" <<STUB
#!/bin/sh
echo "herdr \$*" >> "$T/calls.log"
if [ "\$1" = --machine ] && [ "\$3 \$4 \$5 \$6" = "plugin action invoke open-inbox" ]; then
  case "\$2" in peer | laptop) ;; *) echo "plugin not found" >&2; exit 1 ;; esac
  HOME="$T/peer" exec "$BIN" _inbox
fi
if [ "\$*" = "machine list --json" ]; then
  echo '[{"label":"laptop","target":"laptop","enabled":true}]'
fi
if [ "\$*" = "plugin config-dir agent.hopen" ]; then
  echo "$T/cfg"
fi
if [ "\$*" = "pane get p1" ]; then
  echo '{"result":{"pane":{"pane_id":"p1","workspace_id":"w1","cwd":"$T/src"}}}'
fi
# Two panes side by side in one tab; p2 is hopen's editor, beside the agent in p1.
if [ "\$*" = "pane get p2" ]; then
  echo '{"result":{"pane":{"pane_id":"p2","workspace_id":"w1","cwd":"$T"}}}'
fi
if [ "\$*" = "pane layout --pane p2" ]; then
  echo '{"result":{"layout":{"area":{"x":0,"y":0,"width":80,"height":4},"focused_pane_id":"p2","zoomed":false,"panes":[{"pane_id":"p1","rect":{"x":0,"y":0,"width":40,"height":4}},{"pane_id":"p2","rect":{"x":41,"y":0,"width":39,"height":4}}]}}}'
fi
case "\$*" in
  "pane read p1 "*) printf 'wrote ./note.md\n' ;;
  "pane read p2 "*) printf '  1 see https://example.com/doc\n' ;;
esac
STUB
# ps: no herdr clients, unless $T/bridge holds an address: then one remote-client bridge whose
# SSH_CONNECTION (read with `ps -E`) starts with that address. $T/local adds a local client.
cat > "$T/fake/ps" <<STUB
#!/bin/sh
case " \$* " in
  *" -E "*) echo "herdr remote-client-bridge HOME=/h SSH_CONNECTION=\$(cat "$T/bridge") 50000 100.64.0.1 22 TERM=x"; exit 0 ;;
esac
[ -f "$T/bridge" ] && echo " 4242 05:02 ?? /usr/local/bin/herdr remote-client-bridge --idle-timeout-v1"
[ -f "$T/local" ] && echo " 4343 09:00 ttys001 /usr/local/bin/herdr"
exit 0
STUB
# shell: the login shell hopen asks for VISUAL, EDITOR and PATH; it answers from $T/editor.
cat > "$T/fake/shell" <<STUB
#!/bin/sh
printf '\\n%s\\n%s\\n' "\$(cat "$T/editor")" "$T/fake:/usr/bin:/bin" > "\$HOPEN_OUT"
STUB
# vim: an editor that logs its arguments.
printf '#!/bin/sh\necho "vim $*" >> "%s/calls.log"\n' "$T" > "$T/fake/vim"
# ioreg: input idle time in nanoseconds from $T/idle.
cat > "$T/fake/ioreg" <<STUB
#!/bin/sh
echo "ioreg \$*" >> "$T/calls.log"
echo "  |   \"HIDIdleTime\" = \$(cat "$T/idle")"
STUB
chmod +x "$T/fake/"*
export PATH=$T/fake:$PATH HERDR_BIN_PATH=$T/fake/herdr

pass=0 fail=0
ok() { pass=$((pass + 1)); echo "PASS $1"; }
no() { fail=$((fail + 1)); echo "FAIL $1"; }
check() { if eval "$2"; then ok "$1"; else no "$1"; fi; }
run() { "$BIN" "$@" 2>&1; }

check "help prints hopen" 'run help | grep -q hopen'
check "unknown command fails" '! run bogus >/dev/null'

if [ "$(uname)" = Darwin ]; then OPENER=open; else OPENER=xdg-open; fi
printf 'hello' > "$T/a.txt"
printf '#!/bin/sh\necho EXECUTED >> "%s/calls.log"\n' "$T" > "$T/run.sh"
: > "$T/calls.log"
check "open file runs the opener" 'run open "$T/a.txt" >/dev/null && grep -qx "$OPENER $T/a.txt" "$T/calls.log"'
: > "$T/calls.log"
check "open url runs the opener" 'run open https://example.com/x >/dev/null && grep -qx "$OPENER https://example.com/x" "$T/calls.log"'
: > "$T/calls.log"
if [ "$OPENER" = open ]; then WANT="open -R $T/run.sh"; else WANT="xdg-open $T"; fi
check "open script reveals, never runs" 'run open "$T/run.sh" >/dev/null && grep -qx "$WANT" "$T/calls.log" && ! grep -q EXECUTED "$T/calls.log"'
: > "$T/calls.log"
check "open file:// url opens the path" 'run open "file://$T/a.txt:3" >/dev/null && grep -qx "$OPENER $T/a.txt" "$T/calls.log"'
printf 'echo hi\n' > "$T/x.command"
: > "$T/calls.log"
if [ "$OPENER" = open ]; then WANT="open -R $T/x.command"; else WANT="xdg-open $T"; fi
check "open .command file reveals" 'run open "$T/x.command" >/dev/null && grep -qx "$WANT" "$T/calls.log"'
: > "$T/calls.log"
check "open missing fails" '! run open "$T/nope" >/dev/null && ! grep -q "^$OPENER " "$T/calls.log"'

# relay: the stand-in ssh and herdr make $T/peer the other machine.
CACHE=$T/peer/.cache/hopen
SRC="$T/src/스크린샷 1.png"
mkdir -p "$T/src"
printf 'first' > "$SRC"
touch -t 202001010000 "$SRC" # older than the prune age: the copy must survive its own arrival
: > "$T/calls.log"
# Find the copy and the opened path by listing, not by name: macOS tar extracts names decomposed (NFD).
opened() { sed -n "s|^$OPENER \\($CACHE/files/.*\\)|\\1|p" "$T/calls.log"; }
run _send peer peer-host "$SRC" >/dev/null
COPY=$(find "$CACHE/files" -type f)
check "relay copies the file under files/<host>" 'case "$COPY" in "$CACHE"/files/*/src/*) cmp -s "$COPY" "$SRC" ;; *) false ;; esac'
check "relay opens the copy on the peer" '[ -n "$(opened)" ] && cmp -s "$(opened)" "$SRC"'
printf 'second' > "$SRC"
: > "$T/calls.log"
run _send peer peer-host "$SRC" >/dev/null
check "second relay replaces copy" '[ "$(find "$CACHE/files" -type f)" = "$COPY" ] && cmp -s "$COPY" "$SRC" && cmp -s "$(opened)" "$SRC"'
before=$(find "$CACHE/files" -type f | wc -l)
: > "$T/calls.log"
run _send peer peer-host https://example.com/x >/dev/null
check "relay of a url opens it and copies nothing" 'grep -qxF "$OPENER https://example.com/x" "$T/calls.log" && [ "$(find "$CACHE/files" -type f | wc -l)" -eq "$before" ]'
check "inbox is empty afterwards" '[ -z "$(ls -A "$CACHE/inbox")" ]'
printf '{"path":"../../etc/passwd"}\n' > "$CACHE/inbox/$(date +%s)-1.json"
: > "$T/calls.log"
HOME=$T/peer "$BIN" _inbox >/dev/null 2>&1
check "planted escaping request is refused" '! grep -q "^$OPENER " "$T/calls.log" && [ -z "$(ls -A "$CACHE/inbox")" ]'
check "relay without hopen there fails and says so" '! run _send nohopen peer-host "$SRC" >"$T/out" && grep -q "may not be installed on nohopen" "$T/out"'

# Ctrl+click: `_link` opens where the click came from and always exits 0 inside herdr.
printf 'png' > "$T/src/a.png"
link() { HERDR_PLUGIN_CLICKED_URL=$1 "$BIN" _link >/dev/null 2>&1; }
rm -f "$T/bridge"
: > "$T/calls.log"
check "click with no remote client opens here, without reading machines" 'link "file://$T/src/a.png" && grep -qx "$OPENER $T/src/a.png" "$T/calls.log" && ! grep -q "machine list\|^ssh" "$T/calls.log"'
: > "$T/calls.log"
check "click drops a :line:col suffix" 'link "file://$T/src/a.png:12:3" && grep -qx "$OPENER $T/src/a.png" "$T/calls.log"'
: > "$T/calls.log"
check "click on a missing file notifies and exits 0" 'link "file://$T/src/nope.png" && grep -q "^herdr notification show hopen --body not found: $T/src/nope.png" "$T/calls.log" && ! grep -q "^$OPENER " "$T/calls.log"'
: > "$T/calls.log"
check "click on another host notifies and exits 0" 'link "file://server/x" && grep -q "^herdr notification show hopen --body .*server" "$T/calls.log"'
if [ "$(uname)" = Darwin ]; then
  echo 100.64.0.2 > "$T/bridge"
  : > "$T/calls.log"
  check "click from a saved machine relays there" 'link "file://$T/src/a.png" && C=$(find "$CACHE/files" -name a.png -type f) && [ -n "$C" ] && grep -qxF "open $C" "$T/calls.log" && ! grep -qxF "open $T/src/a.png" "$T/calls.log"'
  rm -rf "$CACHE/files"
  : > "$T/calls.log"
  check "open from the CLI relays the same way" 'run open "$T/src/a.png" >/dev/null && C=$(find "$CACHE/files" -name a.png -type f) && [ -n "$C" ] && grep -qxF "open $C" "$T/calls.log"'
  echo 100.64.0.2 > "$T/bridge"
  touch "$T/local"
  echo 500000000 > "$T/idle"
  : > "$T/calls.log"
  check "click with recent input here opens here, without reading machines" 'link "file://$T/src/a.png" && grep -q "^ioreg " "$T/calls.log" && grep -qxF "open $T/src/a.png" "$T/calls.log" && ! grep -q "machine list\|^ssh" "$T/calls.log"'
  echo 10000000000 > "$T/idle"
  rm -rf "$CACHE/files"
  : > "$T/calls.log"
  check "click with idle input here relays to the saved machine" 'link "file://$T/src/a.png" && grep -q "machine list" "$T/calls.log" && C=$(find "$CACHE/files" -name a.png -type f) && [ -n "$C" ] && grep -qxF "open $C" "$T/calls.log"'
  rm -f "$T/local"
  echo 100.64.0.9 > "$T/bridge"
  : > "$T/calls.log"
  check "click from an unsaved address names it and copies nothing" 'link "file://$T/src/a.png" && grep -q "^herdr notification show hopen --body .*100.64.0.9" "$T/calls.log" && ! grep -q "^ssh " "$T/calls.log" && ! grep -q "^open " "$T/calls.log"'
  rm -f "$T/bridge"
else
  echo "skipped on Linux: route checks with a remote client (ps -E stand-in is macOS only)"
fi

# Text files: an editor pane beside the pane the click came from, on this machine.
printf '# 노트\n' > "$T/src/note.md"
printf '\211PNG\r\n\032\n\000\000' > "$T/src/img.png" # a real image header: binary, so not for the editor
EDITOR_OPEN="herdr plugin pane open --plugin agent.hopen --entrypoint editor"
ctx='{"focused_pane_id":"p1"}'
rm -f "$T/bridge" "$T/local"
: > "$T/calls.log"
check "text click opens an editor split at the line" 'HERDR_PLUGIN_CONTEXT_JSON=$ctx link "file://$T/src/note.md:12" && grep -qF "$EDITOR_OPEN --placement split --target-pane p1 --direction right --cwd $T/src --focus --env HOPEN_FILE=$T/src/note.md --env HOPEN_LINE=12" "$T/calls.log" && ! grep -q "^$OPENER " "$T/calls.log"'
mkdir -p "$T/cfg"; echo '{"open_in":"tab"}' > "$T/cfg/config.json"
: > "$T/calls.log"
check "config tab opens a new tab in the workspace" 'HERDR_PLUGIN_CONFIG_DIR=$T/cfg HERDR_PLUGIN_CONTEXT_JSON=$ctx link "file://$T/src/note.md" && grep -qF "$EDITOR_OPEN --placement tab --workspace w1 --cwd $T/src --focus --env HOPEN_FILE=$T/src/note.md" "$T/calls.log"'
: > "$T/calls.log"
check "image click still opens in its app" 'HERDR_PLUGIN_CONTEXT_JSON=$ctx link "file://$T/src/img.png" && grep -qx "$OPENER $T/src/img.png" "$T/calls.log" && ! grep -q "entrypoint editor" "$T/calls.log"'
: > "$T/calls.log"
check "open of a text file outside herdr uses the opener" 'run open "$T/src/note.md" >/dev/null && grep -qx "$OPENER $T/src/note.md" "$T/calls.log" && ! grep -q "entrypoint editor" "$T/calls.log"'
: > "$T/calls.log"
rm -f "$T/cfg/config.json"
check "open of a text file inside herdr opens an editor" 'HERDR_PANE_ID=p1 run open "$T/src/note.md:3" >/dev/null && grep -qF "$EDITOR_OPEN --placement split --target-pane p1" "$T/calls.log" && grep -qF "HOPEN_LINE=3" "$T/calls.log"'
echo '{"open_in":"tab"}' > "$T/cfg/config.json"
: > "$T/calls.log"
check "open from a shell reads the config through herdr" 'HERDR_PANE_ID=p1 run open "$T/src/note.md" >/dev/null && grep -qF "$EDITOR_OPEN --placement tab --workspace w1" "$T/calls.log"'
rm -f "$T/cfg/config.json"
echo "vim --wait" > "$T/editor"
: > "$T/calls.log"
check "editor pane runs the shell's editor at the line" 'HOPEN_FILE=$T/src/note.md HOPEN_LINE=12 SHELL=$T/fake/shell "$BIN" _editor </dev/null && grep -qx "vim --wait +12 $T/src/note.md" "$T/calls.log"'
# A shell that sets PATH only as a login shell, as ~/.zprofile does: the editor must still be found.
cat > "$T/fake/loginshell" <<STUB
#!/bin/sh
case "\$1" in -l*) p="$T/fake:/usr/bin:/bin" ;; *) p=/usr/bin:/bin ;; esac
printf '\\n%s\\n%s\\n' vim "\$p" > "\$HOPEN_OUT"
STUB
chmod +x "$T/fake/loginshell"
: > "$T/calls.log"
check "the editor is found on the login shell's PATH" 'HOPEN_FILE=$T/src/note.md PATH=/usr/bin:/bin SHELL=$T/fake/loginshell HERDR_BIN_PATH=$T/fake/herdr "$BIN" _editor </dev/null >/dev/null 2>&1; grep -qx "vim $T/src/note.md" "$T/calls.log"'
# A login shell that hangs: its whole process group must go at the time limit, and the editor still runs.
printf '#!/bin/sh\nsleep 3141 &\nwait\n' > "$T/fake/slowshell"; chmod +x "$T/fake/slowshell"
: > "$T/calls.log"
check "a hanging login shell is killed with its children, then the editor runs" 'HOPEN_FILE=$T/src/note.md EDITOR=vim SHELL=$T/fake/slowshell "$BIN" _editor </dev/null >/dev/null 2>&1; sleep 1; ! pgrep -f "sleep 3141" >/dev/null && grep -qx "vim $T/src/note.md" "$T/calls.log"'
pkill -f "sleep 3141" 2>/dev/null
echo "no-such-editor-hopen" > "$T/editor"
: > "$T/calls.log"
check "a missing editor is reported, not silent" 'HOPEN_FILE=$T/src/note.md SHELL=$T/fake/shell "$BIN" _editor </dev/null >/dev/null 2>&1; grep -q "^herdr notification show hopen --body could not run the editor" "$T/calls.log"'
# The picker reads every pane of the tab, not only the focused one, and covers the tab.
: > "$T/calls.log"
mkdir -p "$T/state"
HERDR_PLUGIN_STATE_DIR=$T/state HERDR_PLUGIN_CONTEXT_JSON='{"focused_pane_id":"p2"}' "$BIN" _pick >/dev/null 2>&1
PICK=$(ls "$T/state"/pick-*.json 2>/dev/null | head -1)
check "pick finds paths in every pane of the tab" '[ -n "$PICK" ] && grep -qF "\"path\":\"$T/src/note.md\"" "$PICK" && grep -qF "\"pane\":\"p1\"" "$PICK" && grep -qF "https://example.com/doc" "$PICK" && grep -qF "\"pane\":\"p2\"" "$PICK"'
check "pick covers the tab, opened on the focused pane" 'grep -qF "herdr plugin pane open --plugin agent.hopen --entrypoint picker --placement zoomed --target-pane p2 --focus --env HOPEN_PICK=" "$T/calls.log"'
if [ "$(uname)" = Darwin ]; then
  echo 100.64.0.2 > "$T/bridge"
  rm -rf "$CACHE/files"
  : > "$T/calls.log"
  check "text click from a remote viewer edits here, copies nothing" 'HERDR_PLUGIN_CONTEXT_JSON=$ctx link "file://$T/src/note.md" && grep -qF "$EDITOR_OPEN --placement split" "$T/calls.log" && ! grep -q "^ssh \|machine list" "$T/calls.log"'
  : > "$T/calls.log"
  check "image click from a remote viewer still relays" 'HERDR_PLUGIN_CONTEXT_JSON=$ctx link "file://$T/src/img.png" && C=$(find "$CACHE/files" -name img.png -type f) && [ -n "$C" ] && grep -qxF "open $C" "$T/calls.log"'
  rm -f "$T/bridge"
fi

echo "$pass passed, $fail failed"
[ "$fail" -eq 0 ] && echo PASS || { echo FAIL; exit 1; }

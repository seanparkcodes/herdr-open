#!/bin/sh
# Puts the hopen binary at bin/hopen. herdr runs this after `herdr plugin install` ([[build]] in herdr-plugin.toml).
# Downloads the release build for this platform and checks its sha256; builds with cargo when no release fits.
set -eu
cd "$(dirname "$0")/.."
version=$(sed -n 's/^version = "\(.*\)"$/\1/p' herdr-plugin.toml | head -n 1)
case "$(uname -s)-$(uname -m)" in
  Darwin-arm64) target=aarch64-apple-darwin ;;
  Darwin-x86_64) target=x86_64-apple-darwin ;;
  Linux-x86_64) target=x86_64-unknown-linux-musl ;;
  Linux-aarch64 | Linux-arm64) target=aarch64-unknown-linux-musl ;;
  *) target= ;;
esac
url=${HOPEN_RELEASE_URL:-https://github.com/seanparkcodes/herdr-open/releases/download/v$version}
sha256() { if command -v sha256sum >/dev/null; then sha256sum "$1"; else shasum -a 256 "$1"; fi | cut -d' ' -f1; }

mkdir -p bin
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
got=
if [ -z "${HOPEN_BUILD_FROM_SOURCE:-}" ] && [ -n "$target" ] &&
   curl -fsSL "$url/hopen-$target.tar.gz" -o "$tmp/h.tgz" 2>/dev/null &&
   curl -fsSL "$url/hopen-$target.tar.gz.sha256" -o "$tmp/h.sha" 2>/dev/null; then
  if [ "$(cut -d' ' -f1 "$tmp/h.sha")" != "$(sha256 "$tmp/h.tgz")" ]; then
    echo "hopen: checksum mismatch for hopen-$target.tar.gz from $url" >&2
    exit 1
  fi
  tar -xzf "$tmp/h.tgz" -C "$tmp"
  got="release v$version ($target)"
elif command -v cargo >/dev/null; then
  cargo build --release --locked --quiet
  cp target/release/hopen "$tmp/hopen"
  got="cargo build"
else
  if [ -n "${HOPEN_BUILD_FROM_SOURCE:-}" ]; then
    echo "hopen: HOPEN_BUILD_FROM_SOURCE is set but cargo is not installed" >&2
  else
    echo "hopen: no release build for $(uname -s) $(uname -m) at $url, and cargo is not installed" >&2
  fi
  exit 1
fi
mv -f "$tmp/hopen" bin/hopen
chmod +x bin/hopen
bin/hopen help >/dev/null

# Shells and agents call `hopen`. Link it into ~/.local/bin unless something else already owns that name.
link="$HOME/.local/bin/hopen"
if [ ! -e "$link" ] || { [ -L "$link" ] && case "$(readlink "$link")" in */bin/hopen) true ;; *) false ;; esac; }; then
  mkdir -p "$HOME/.local/bin"
  ln -sf "$PWD/bin/hopen" "$link"
  echo "hopen: installed from $got, linked $link"
else
  echo "hopen: installed from $got at $PWD/bin/hopen ($link exists and was left alone)"
fi

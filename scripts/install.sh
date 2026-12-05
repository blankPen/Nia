#!/bin/sh
# Nia (native) headless installer.
#
#   curl -fsSL https://raw.githubusercontent.com/blankPen/Nia/main/scripts/install.sh | sh
#
# Installs the native binary (requires the system ALSA runtime) to
# ~/.nia/app, puts `nia` on PATH, adds a launcher entry and icon under
# $XDG_DATA_HOME (default ~/.local/share), and runs it as a local-only
# systemd user service that survives reboots. Pairing this device (nia
# login) is optional and enables sync after a restart. Re-running
# upgrades in place; ~/.nia state is preserved.
#
# The binary ships with the project's relay baked in: no NIA_RELAY_URL
# configuration needed. Overrides (if any) go in ~/.nia/env.
set -eu

# Where the release artifacts live: the latest release's asset downloads.
# Overridable with NIA_BASE_URL, for a mirror or a self-hosted release feed.
# ZERON_BASE_URL is the upstream's name for the same thing, still honoured.
BASE="${NIA_BASE_URL:-${ZERON_BASE_URL:-https://github.com/blankPen/Nia/releases/latest/download}}"

# --- platform ---------------------------------------------------------------
os="$(uname -s)"
arch="$(uname -m)"
case "$os" in
  Linux) plat=linux ;;
  Darwin)
    echo "nia install: on macOS, download the desktop app instead:" >&2
    echo "  $BASE/latest.txt → $BASE/nia-<version>-macos-arm64.dmg" >&2
    exit 1
    ;;
  *)
    echo "nia install: unsupported OS '$os' — only Linux for now." >&2
    exit 1
    ;;
esac
case "$arch" in
  x86_64 | amd64) arch=x86_64 ;;
  aarch64 | arm64) arch=aarch64 ;;
  *)
    echo "nia install: unsupported architecture '$arch'." >&2
    exit 1
    ;;
esac

# --- download ----------------------------------------------------------------
ver="$(curl -fsSL "$BASE/latest.txt" | tr -d '[:space:]')"
[ -n "$ver" ] || { echo "nia install: could not resolve latest version" >&2; exit 1; }
file="nia-$ver-$plat-$arch.tar.gz"
data_root="$HOME/.nia"
app_root="$data_root/app"
dest="$app_root/$ver"

if [ -x "$dest/nia" ]; then
  echo "nia $ver already downloaded — relinking."
else
  tmp="$(mktemp -d)"
  trap 'rm -rf "$tmp"' EXIT
  echo "downloading nia $ver ($plat-$arch)…"
  curl -fSL --progress-bar "$BASE/$file" -o "$tmp/$file"
  mkdir -p "$dest"
  tar -xzf "$tmp/$file" -C "$dest" --strip-components=1
fi

# Probe before changing a working installation or starting its service. The
# desktop and headless modes share one binary, including CPAL's ALSA linkage.
if ! "$dest/nia" --version >/dev/null; then
  echo "nia install: the downloaded executable could not start; see the loader error above." >&2
  echo "Install the missing runtime libraries (including ALSA, libasound.so.2), then rerun this installer." >&2
  exit 1
fi

ln -sfn "$dest" "$app_root/current"
mkdir -p "$HOME/.local/bin"
ln -sf "$app_root/current/nia" "$HOME/.local/bin/nia"

# --- desktop entry -------------------------------------------------------------
# Launchers list Nia through a per-user .desktop entry. The one in the tarball
# says `Exec=nia` and `TryExec=nia`, which only resolve when ~/.local/bin is
# on the PATH of the desktop session (often not, e.g. a bare Wayland + fuzzel
# setup) and TryExec then hides the entry outright. So write it with absolute
# paths through the `current` symlink, which keeps working across updates. The
# icon is referenced by path too: the only artwork is 1024x1024, a size the
# hicolor theme doesn't index, so a name lookup alone can come up empty.
# (Duplicated in scripts/package-linux.sh's install.sh; keep the two in sync.)
install_desktop_entry() {
  src="$1"
  app="$2"
  [ -f "$src/nia.desktop" ] && [ -f "$src/nia.png" ] || return 1
  case "${XDG_DATA_HOME:-}" in
    /*) data_home="$XDG_DATA_HOME" ;;
    *) data_home="$HOME/.local/share" ;;
  esac
  apps_dir="$data_home/applications"
  icon_dir="$data_home/icons/hicolor/1024x1024/apps"
  bin="$app/current/nia"
  icon="$app/current/nia.png"
  # Desktop Entry `Exec` quoting: double-quote an argument with reserved
  # characters, backslash-escape ", `, $ and \ inside, then double every
  # backslash again for the file's own string escaping. `%` must be `%%`.
  case "$bin" in
    *[!A-Za-z0-9_./-]*)
      exec_bin="\"$(printf '%s' "$bin" | sed -e 's/\\/\\\\\\\\/g' -e 's/["`$]/\\\\&/g' -e 's/%/%%/g')\""
      ;;
    *) exec_bin="$bin" ;;
  esac
  try_bin="$(printf '%s' "$bin" | sed 's/\\/\\\\/g')"
  icon_val="$(printf '%s' "$icon" | sed 's/\\/\\\\/g')"

  mkdir -p "$apps_dir" "$icon_dir" || return 1
  # Write beside the final name, then rename, so a launcher watching the
  # directory never reads a half-written entry (a leading dot is ignored).
  # Not `tmp`: sh has no `local`, and the curl installer's EXIT trap removes
  # its download dir through `$tmp`.
  entry_tmp="$apps_dir/.nia.desktop.$$"
  while IFS= read -r line || [ -n "$line" ]; do
    case "$line" in
      Exec=*) printf 'Exec=%s %%u\n' "$exec_bin" ;;
      TryExec=*) printf 'TryExec=%s\n' "$try_bin" ;;
      Icon=*) printf 'Icon=%s\n' "$icon_val" ;;
      *) printf '%s\n' "$line" ;;
    esac
  done <"$src/nia.desktop" >"$entry_tmp" || { rm -f "$entry_tmp"; return 1; }
  mv -f "$entry_tmp" "$apps_dir/nia.desktop" || { rm -f "$entry_tmp"; return 1; }
  cp "$src/nia.png" "$icon_dir/.nia.png.$$" \
    && mv -f "$icon_dir/.nia.png.$$" "$icon_dir/nia.png" || return 1

  # Best-effort cache refresh; both tools are optional. The icon cache is only
  # refreshed, never created: a user-level hicolor cache nobody else maintains
  # would hide icons other apps later install there, and the entry above
  # references the icon by path anyway.
  command -v update-desktop-database >/dev/null 2>&1 \
    && update-desktop-database "$apps_dir" >/dev/null 2>&1 || true
  [ -f "$data_home/icons/hicolor/icon-theme.cache" ] \
    && command -v gtk-update-icon-cache >/dev/null 2>&1 \
    && gtk-update-icon-cache -q -t -f "$data_home/icons/hicolor" >/dev/null 2>&1 || true
  return 0
}
# A missing desktop entry must never fail an otherwise good install.
install_desktop_entry "$dest" "$app_root" \
  || echo "warn: could not install the desktop entry — Nia won't appear in application launchers"

# --- service -----------------------------------------------------------------
# The daemon is useful before pairing: an unpaired device serves the local
# profile. Pairing only changes which profile the next daemon start selects.

service=manual
if command -v systemctl >/dev/null 2>&1 && [ -n "${XDG_RUNTIME_DIR:-}" ]; then
  mkdir -p "$HOME/.config/systemd/user"
  cat >"$HOME/.config/systemd/user/nia.service" <<'UNIT'
[Unit]
Description=Nia native headless engine
After=network-online.target
StartLimitIntervalSec=60
StartLimitBurst=5

[Service]
ExecStart=%h/.nia/app/current/nia headless
Restart=on-failure
RestartSec=5
EnvironmentFile=-%h/.nia/env

[Install]
WantedBy=default.target
UNIT
  systemctl --user daemon-reload
  systemctl --user enable nia
  systemctl --user restart nia
  service=running
  # Keep the user manager (and the engine) running without an active login.
  loginctl enable-linger "$USER" 2>/dev/null \
    || sudo -n loginctl enable-linger "$USER" 2>/dev/null \
    || echo "warn: could not enable linger — the engine stops when you log out (run: sudo loginctl enable-linger $USER)"
else
  echo "warn: systemd user session not available — run the engine manually with: nia headless"
fi

# --- agent CLIs ---------------------------------------------------------------
command -v claude >/dev/null 2>&1 || \
  echo "note: Claude Code CLI not found — install it with: curl -fsSL https://claude.ai/install.sh | bash"

case ":$PATH:" in
  *":$HOME/.local/bin:"*) path_hint="" ;;
  *) path_hint=' (add ~/.local/bin to your PATH)' ;;
esac

echo ""
echo "✓ nia $ver installed$path_hint"
echo ""
case "$service" in
  running)
    echo "the engine is running with the new version (local-only unless sync is enabled)."
    echo "  systemctl --user status nia    check the service"
    echo ""
    echo "optional sync with another device (local sessions stay local):"
    echo "  systemctl --user stop nia"
    echo "  nia login    # type the six-digit code the other device shows"
    echo "  systemctl --user restart nia"
    ;;
  manual)
    echo "next: run the local-only engine with \`nia headless\`."
    echo "optional sync: run \`nia login\` before starting the engine (the other device shows a six-digit code)."
    ;;
esac

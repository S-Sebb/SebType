#!/usr/bin/env bash
# SebType Linux setup: standalone SebType input method daemon (/usr/bin/sebtype-im, English, Chinese, and
# Japanese, #190, #789) in every app on a KDE Plasma Wayland session, XWayland apps included.
# Fedora-family systems (dnf/rpm). Per-user config only; sudo is used only to install the sebtype RPM from a
# checkout (or restore Fedora's librime on --undo-librime), after asking.
#
# Safe to rerun.
#   --dry-run            Print what would change without changing anything.
#   --undo-all           Undo SebType's account changes before `dnf remove sebtype`.
#   --undo-configurator  Remove SebType Configurator, sync/update timers, and desktop entry.
#   --undo-librime       Put Fedora's librime back where SebType 0.2.0 or older replaced it.
#
# Account config patching, backup/restore, migration, and undo live in sebtype-configurator (--setup-linux).
# This thin wrapper handles only checkout builds, rpm/dnf package operations, and interactive confirmation.
# Why each step exists, and the app checklist: pc/linux/README.md.
set -euo pipefail

dry=0 undo_all=0 undo_librime=0 undo_configurator=0
case ${1-} in
  --dry-run) dry=1 ;;
  --undo-all) undo_all=1 ;;
  --undo-librime) undo_librime=1 ;;
  --undo-configurator) undo_configurator=1 ;;
  '') ;;
  *) echo "usage: $0 [--dry-run | --undo-all | --undo-configurator | --undo-librime]" >&2; exit 2 ;;
esac

self=$(readlink -f "$0") here=$(dirname "$self")
checkout=0; [[ -f $here/../../linux/build.sh ]] && checkout=1

data=${XDG_DATA_HOME:-$HOME/.local/share}
app_bin=$data/sebtype/configurator/sebtype-configurator
src_app=$here/../configurator
built=$here/../../target/release/sebtype-configurator
icon=$here/../../android/app/src/main/res/mipmap-xxxhdpi/ic_launcher_round.png
((checkout)) || built=$here/sebtype-configurator icon=$here/sebtype-configurator.png

find_configurator() {
  local c
  for c in "$built" /usr/libexec/sebtype/sebtype-configurator "$app_bin"; do
    [[ -x $c ]] || continue
    # Never execute a pre-Phase-2 binary that lacks --setup-linux (it would run startup migrations and open the GUI).
    grep -Fqa -- '--setup-linux' "$c" 2>/dev/null || continue
    "$c" --setup-linux probe >/dev/null 2>&1 || continue
    echo "$c"
    return 0
  done
  return 1
}

if ((undo_configurator)); then
  cfg=$(find_configurator) || {
    echo "error: compatible sebtype-configurator (--setup-linux) not found; cannot undo configurator cleanly" >&2
    exit 1
  }
  exec "$cfg" --setup-linux undo-configurator
fi

if ((undo_all)); then
  librime_args=()
  "$self" --undo-librime || librime_args=(--librime-failed)
  cfg=$(find_configurator) || {
    echo "error: compatible sebtype-configurator (--setup-linux) not found; cannot undo cleanly" >&2
    exit 1
  }
  exec "$cfg" --setup-linux undo-all --self "$0" "${librime_args[@]}"
fi

command -v rpm >/dev/null || { echo "This setup supports Fedora-family systems (rpm/dnf) only." >&2; exit 1; }

versions=$here/../../linux/versions.sh; ((checkout)) || versions=$here/versions.sh
# shellcheck source-path=SCRIPTDIR source=../../linux/versions.sh
source "$versions"
installed() { if rpm -q --quiet "$1" 2>/dev/null; then rpm -q --qf '%{VERSION}-%{RELEASE}\n' "$1" | head -1; fi; }

# Releases up to 0.2.0-2 replaced Fedora's librime with SebType's *.sebtype* build; distro-sync puts Fedora's back.
LIBRIME_PACKAGES=(librime librime-lua librime-octagram librime-predict librime-tools librime-devel)
old_librime() { local p; for p in "${LIBRIME_PACKAGES[@]}"; do [[ $(installed "$p") != *.sebtype* ]] || echo "$p"; done; }
if ((undo_librime)); then
  mapfile -t librime_pkgs < <(old_librime)
  if ((${#librime_pkgs[@]})); then
    echo "change: replace SebType's old ${librime_pkgs[*]} with Fedora's"
    sudo dnf distro-sync -y "${librime_pkgs[@]}"
  fi
  exit 0
fi

changes=0 todo=0 need_restart=0
change() {
  changes=$((changes + 1))
  if ((dry)); then echo "would: $1"; return 1; fi
  echo "change: $1"
}
warn() { echo "warning: $1"; todo=$((todo + 1)); }

# 1. SebType's standalone input method RPM (checkout mode only; release installers install it as root first).
sebtype_now=$(installed sebtype) sebtype_want=$SEBTYPE_VERSION-$SEBTYPE_RPM_RELEASE
if ((checkout)) && [[ $sebtype_now != "$sebtype_want" ]] &&
  change "install SebType's input method $sebtype_want (asks before using sudo)"; then
  read -rp "Build SebType's input method if needed and install it with 'sudo dnf install'? [y/N] " answer || answer=
  if [[ $answer == [yY]* ]]; then
    key=$(sebtype_key); rpm=$(sebtype_rpm "$key")
    [[ -f $rpm ]] || SEBTYPE_SOURCES_KEY=$key "$here/../../linux/build.sh" >/dev/null
    sudo dnf install -y "$rpm"
    need_restart=1
  else
    warn "SebType's input method isn't installed, so typing stays as it was"
  fi
fi

mapfile -t librime_pkgs < <(old_librime)
if ((${#librime_pkgs[@]})); then
  if ((!checkout)); then
    warn "${librime_pkgs[*]} are SebType's old build, which SebType no longer uses: $0 --undo-librime puts Fedora's back"
  elif change "replace SebType's old ${librime_pkgs[*]} with Fedora's (asks before using sudo)"; then
    read -rp "Replace them with 'sudo dnf distro-sync'? [y/N] " answer || answer=
    if [[ $answer == [yY]* ]]; then sudo dnf distro-sync -y "${librime_pkgs[@]}"
    else warn "${librime_pkgs[*]} stay SebType's old build"; fi
  fi
fi

# Leftover fcitx5-autostart RPM check (interactive sudo dnf remove in checkout mode, warning in release mode).
if rpm -q --quiet fcitx5-autostart 2>/dev/null; then
  if ((!checkout)); then
    warn "fcitx5-autostart is still installed and can launch Fcitx5 alongside SebType at login (and set XMODIFIERS=@im=fcitx): remove it with 'sudo dnf remove fcitx5-autostart'"
  elif change "remove fcitx5-autostart so Fcitx5 doesn't compete with SebType at login (asks before using sudo)"; then
    read -rp "Remove fcitx5-autostart with 'sudo dnf remove fcitx5-autostart'? [y/N] " answer || answer=
    if [[ $answer == [yY]* ]]; then sudo dnf remove -y fcitx5-autostart
    else warn "fcitx5-autostart stays installed: remove it with 'sudo dnf remove fcitx5-autostart'"; fi
  fi
fi

# Checkout mode: build sebtype-configurator if missing or stale before running account setup.
stale=0
if ((checkout)); then
  if [[ ! -x $built ]] || [[ -n $(find "$src_app" "$here/../../crates/sebtype-client" "$here/../../crates/sebtype-ui" "$here/../../Cargo.toml" "$here/../../Cargo.lock" \
    -path "$src_app/target" -prune -o -type f -newer "$built" -print -quit) ]]; then
    stale=1
  fi
  if ((stale && !dry)); then
    if command -v cargo >/dev/null; then
      cargo build --release --quiet --manifest-path "$src_app/Cargo.toml"
      stale=0
    else
      warn "SebType Configurator needs Rust to build: install it from https://rustup.rs, then run this again"
    fi
  fi
fi

cfg=$(find_configurator) || {
  echo "error: compatible sebtype-configurator (--setup-linux) not found (build it with 'cargo build --release -p sebtype-configurator')" >&2
  exit 1
}

args=(--setup-linux apply --self "$0" --source-bin "$built" --source-icon "$icon"
  --prior-changes "$changes" --prior-warnings "$todo")
((dry)) && args+=(--dry-run)
((need_restart)) && args+=(--need-restart)
((stale)) && args+=(--configurator-stale)
exec "$cfg" "${args[@]}"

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
# Why each step exists, and the app checklist: pc/linux/README.md.
# Run from a checkout, it builds SebType's package and Configurator from it. Run as sebtype-setup,
# from the sebtype RPM (#421), it is the user part of a release's install or update.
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

config=${XDG_CONFIG_HOME:-$HOME/.config}
data=${XDG_DATA_HOME:-$HOME/.local/share}
backup=$data/sebtype/backup/$(date +%Y%m%d-%H%M%S)
kwin_im_backup=$data/sebtype/backup/kwin-im.txt
changes=0
todo=0

# change "what": counts one change and prints it; returns true when it should be applied.
change() {
  changes=$((changes + 1))
  if ((dry)); then echo "would: $1"; return 1; fi
  echo "change: $1"
}
warn() { echo "warning: $1"; todo=$((todo + 1)); }
save() { mkdir -p "$backup"; cp -p "$1" "$backup/"; }

# KWin / sebtype-im live-session helpers. KWin starts sebtype-im as the Wayland input method (step 2).
sebtype_desktop=/usr/share/applications/dev.sebb.SebType.desktop
kwin_reconfigure() {
  local qdbus
  qdbus=$(command -v qdbus6 || command -v qdbus-qt6 || true)
  if [[ -n $qdbus ]]; then "$qdbus" org.kde.KWin /KWin reconfigure >/dev/null 2>&1 || true
  else busctl --user call org.kde.KWin /KWin org.kde.KWin reconfigure >/dev/null 2>&1 || true; fi
}
sebtype_on_dbus() { busctl --user status dev.sebb.SebType >/dev/null 2>&1; }
sebtype_pid() { busctl --user status dev.sebb.SebType 2>/dev/null | sed -n 's/^PID=//p' || true; }
# A sebtype-im of this account that KWin started; another account's isn't this session's.
sebtype_under_kwin() {
  local uid ppid
  while read -r uid ppid; do
    [[ $uid == "$EUID" && -n $ppid && $(ps -o comm= -p "$ppid" 2>/dev/null || true) == kwin_wayland ]] && return 0
  done < <(ps -o euid=,ppid= -C sebtype-im 2>/dev/null || true)
  return 1
}
wait_sebtype_up() {
  local i
  for ((i = 0; i < 25; i++)); do sebtype_on_dbus && return 0; sleep 0.2; done
  sebtype_on_dbus
}
wait_sebtype_down() {
  local i
  for ((i = 0; i < 25; i++)); do ! sebtype_on_dbus && ! sebtype_under_kwin && return 0; sleep 0.2; done
  return 1
}
# True if the running sebtype-im's binary was replaced on disk (upgrade).
sebtype_has_deleted_exe() {
  local pid exe
  pid=$(sebtype_pid)
  [[ -n $pid ]] || return 1
  exe=$(readlink "/proc/$pid/exe" 2>/dev/null || true)
  [[ $exe == *" (deleted)" ]]
}
# KWin reads its input method when told kwinrc changed (--notify; Plasma 6.8 no longer at reconfigure).
kwin_set_im() { kwriteconfig6 --notify --file kwinrc --group Wayland --key InputMethod "$1" && kwin_reconfigure; }
kwin_runs_sebtype() {
  command -v kreadconfig6 >/dev/null 2>&1 && command -v kwriteconfig6 >/dev/null 2>&1 &&
    busctl --user status org.kde.KWin >/dev/null 2>&1 &&
    [[ $(kreadconfig6 --file kwinrc --group Wayland --key InputMethod) == "$sebtype_desktop" ]]
}
# Stops sebtype-im under KWin and starts it again cleanly so upgraded binaries take effect without re-login.
kwin_restart_sebtype() {
  local s=0
  (
    restored=0
    _restore_kwin_im() {
      ((restored)) && return 0
      restored=1
      kwin_set_im "$sebtype_desktop" ||
        echo "warning: couldn't set KWin's virtual keyboard back to SebType: pick it in System Settings → Keyboard → Virtual Keyboard" >&2
    }
    trap '_restore_kwin_im || true' EXIT
    trap 'exit 129' HUP
    trap 'exit 130' INT
    trap 'exit 143' TERM
    kwin_set_im "" || true
    wait_sebtype_down || true
    _restore_kwin_im
  ) || s=$?
  wait_sebtype_up || true
  return "$s"
}

# Remove any stale `Name=sebtype` entry from legacy ~/.config/fcitx5/profile (0.4.x upgrade or --undo-all)
# so if a user ever re-enables Fcitx5 manually, its profile contains no missing add-on reference.
clean_legacy_fcitx5_profile() {
  local profile=$config/fcitx5/profile
  [[ -f $profile ]] && grep -qx 'Name=sebtype' "$profile" 2>/dev/null || return 0
  if change "remove legacy sebtype entry from $profile (backup in $backup)"; then
    save "$profile"
    python3 - "$profile" <<'PY'
import os, re, sys, tempfile

path = os.path.realpath(sys.argv[1])
text = open(path, encoding="utf-8").read()
secs, cur = [], None
for raw in text.splitlines():
    s = raw.strip()
    if s.startswith("[") and s.endswith("]"):
        cur = [s[1:-1], []]
        secs.append(cur)
    elif cur is not None and s:
        cur[1].append(raw)

def kv(lines):
    return dict(l.split("=", 1) for l in lines if "=" in l)

groups = {}
for name, lines in secs:
    if m := re.fullmatch(r"Groups/(\d+)", name):
        groups.setdefault(int(m[1]), [[], {}])[0] = lines
    elif m := re.fullmatch(r"Groups/(\d+)/Items/(\d+)", name):
        groups.setdefault(int(m[1]), [[], {}])[1][int(m[2])] = lines

out = []
for g_idx, (_, (lines, items_map)) in enumerate(sorted(groups.items())):
    items = [items_map[i] for i in sorted(items_map) if kv(items_map[i]).get("Name") != "sebtype"]
    if not items:
        layout = kv(lines).get("Default Layout") or "us"
        items = [[f"Name=keyboard-{layout}", "Layout="]]
    names = [kv(i).get("Name", "") for i in items]
    if kv(lines).get("DefaultIM") == "sebtype" or kv(lines).get("DefaultIM") not in names:
        lines = [f"DefaultIM={names[0]}" if l.startswith("DefaultIM=") else l for l in lines]
    out += [f"[Groups/{g_idx}]", *lines, ""]
    for i_idx, item in enumerate(items):
        out += [f"[Groups/{g_idx}/Items/{i_idx}]", *item, ""]

for name, lines in secs:
    if re.fullmatch(r"Groups/\d+(/Items/\d+)?", name):
        continue
    out += [f"[{name}]", *lines, ""]

fd, tmp = tempfile.mkstemp(dir=os.path.dirname(path), prefix=".profile.")
try:
    os.chmod(fd, os.stat(path).st_mode & 0o7777)
    with os.fdopen(fd, "w", encoding="utf-8") as f:
        f.write("\n".join(out).rstrip("\n") + "\n")
    os.replace(tmp, path)
except BaseException:
    os.unlink(tmp)
    raise
PY
  fi
}

# SebType Configurator paths (step 9).
app_dir=$data/sebtype/configurator app_bin=$data/sebtype/configurator/sebtype-configurator
app_desktop=$data/applications/sebtype-configurator.desktop
app_icon=$data/icons/hicolor/192x192/apps/sebtype-configurator.png
imfile=$config/environment.d/90-sebtype-im.conf
wechat_desktop=$data/applications/wechat.desktop

# --undo-configurator: removes the app, launcher, icon, sync & update timers, and legacy Picnic theme dir.
if ((undo_configurator)); then
  for f in "$app_desktop" "$app_icon"; do [[ -f $f ]] && { echo "change: remove $f"; rm "$f"; }; done
  sync_units=$config/systemd/user
  if [[ -f $data/sebtype/schedule.lock ]]; then
    exec {schedule_lock}>"$data/sebtype/schedule.lock"
    flock -w 30 "$schedule_lock" || {
      warn "a SebType Configurator or sync has held sync's schedule lock for 30 s: removing sync without it; close it, or it may plan a sync again"
      exec {schedule_lock}>&-; unset schedule_lock
    }
  fi
  if [[ -f $sync_units/sebtype-sync.timer ]]; then
    echo "change: stop and remove SebType's sync timer and network trigger"
    systemctl --user disable --now sebtype-sync.timer sebtype-sync.path 2>/dev/null || true
    systemctl --user stop sebtype-sync-soon.timer sebtype-sync-network.service 2>/dev/null || true
    rm -f "$sync_units"/sebtype-sync.{timer,path,service} "$sync_units"/sebtype-sync-network.service
    systemctl --user daemon-reload 2>/dev/null || true
  fi
  if [[ -f $data/sebtype/sync.json ]] && command -v secret-tool >/dev/null; then
    echo "change: remove SebType's sync login from the keyring"
    secret-tool clear service 'SebType sync' username login 2>/dev/null || true
  fi
  if [[ -f $sync_units/sebtype-update.timer ]]; then
    echo "change: stop and remove SebType's daily update check"
    systemctl --user disable --now sebtype-update.timer 2>/dev/null || true
    systemctl --user stop sebtype-update.service 2>/dev/null || true
    rm -f "$sync_units"/sebtype-update.{timer,service}
    systemctl --user daemon-reload 2>/dev/null || true
  fi
  for updates in "${XDG_RUNTIME_DIR:-/nonexistent}/sebtype-updates" "${XDG_CACHE_HOME:-$HOME/.cache}/sebtype-updates"; do
    [[ -d $updates ]] && { echo "change: remove $updates"; rm -r "$updates"; }
  done
  for f in "$data"/sebtype/{sync.json,sync.lock,sebtype_sync.py,network-state,schedule.lock,update.json}; do
    [[ $f == */schedule.lock && -n ${schedule_lock-} ]] && exec {schedule_lock}>&-
    [[ -f $f ]] && { echo "change: remove $f"; rm "$f"; }
  done
  [[ -d $app_dir ]] && { echo "change: remove $app_dir"; rm -r "$app_dir"; }
  [[ -d $data/fcitx5/themes/sebtype-picnic ]] && { echo "change: remove $data/fcitx5/themes/sebtype-picnic"; rm -r "$data/fcitx5/themes/sebtype-picnic"; }
  exit 0
fi

# --undo-all: before `dnf remove sebtype`, undoes SebType's user-account changes cleanly.
if ((undo_all)); then
  undos_failed=()
  SEBTYPE_UNDO_ALL=1 "$self" --undo-configurator || undos_failed+=(--undo-configurator)
  SEBTYPE_UNDO_ALL=1 "$self" --undo-librime || undos_failed+=(--undo-librime)

  # Restore KWin [Wayland] InputMethod from backup/kwin-im.txt (or clear it if set to SebType).
  if command -v kreadconfig6 >/dev/null 2>&1 && command -v kwriteconfig6 >/dev/null 2>&1; then
    cur_im=$(kreadconfig6 --file kwinrc --group Wayland --key InputMethod)
    if [[ $cur_im == "$sebtype_desktop" ]]; then
      prev_im=; [[ -f $kwin_im_backup ]] && prev_im=$(<"$kwin_im_backup")
      if [[ -n $prev_im ]]; then
        echo "change: restore KWin's virtual keyboard to $prev_im in $config/kwinrc"
      else
        echo "change: clear KWin's virtual keyboard in $config/kwinrc"
      fi
      kwin_set_im "$prev_im" || undos_failed+=(kwin-inputmethod)
    fi
  fi
  # Ask any remaining sebtype-im to quit cleanly.
  if sebtype_on_dbus; then
    echo "change: stop sebtype-im"
    busctl --user call dev.sebb.SebType /dev/sebb/SebType dev.sebb.SebType.Control1 Quit >/dev/null 2>&1 || true
    wait_sebtype_down || true
  fi

  # Remove XMODIFIERS environment.d file.
  if [[ -f $imfile ]]; then
    echo "change: remove $imfile"
    rm -f "$imfile"
    if [[ $(systemctl --user show-environment 2>/dev/null | sed -n 's/^XMODIFIERS=//p' || true) == @im=sebtype ]]; then
      systemctl --user unset-environment XMODIFIERS 2>/dev/null || true
    fi
  fi

  # Revert WeChat launcher if SebType created or modified it.
  backups=$data/sebtype/backup
  oldest() {
    local b LC_ALL=C
    for b in "$backups"/*/"$1"; do [[ -f $b ]] && { echo "$b"; return; }; done
  }
  if [[ -f $wechat_desktop ]]; then
    if grep -qx 'X-SebType-Managed=true' "$wechat_desktop" 2>/dev/null; then
      echo "change: remove SebType-managed $wechat_desktop"
      rm -f "$wechat_desktop"
    elif b=$(oldest wechat.desktop) && [[ -n $b ]]; then
      echo "change: put back $wechat_desktop from $b"
      cp -pT "$b" "$wechat_desktop"
    fi
  fi

  # Clean any legacy 0.4.x Fcitx5 shims left behind.
  f=$data/fcitx5/addon/notificationitem.conf
  if grep -qx 'Library=sebtype' "$f" 2>/dev/null; then
    echo "change: remove legacy SebType tray shim $f"
    rm -f "$f"
  fi
  clean_legacy_fcitx5_profile

  if ((${#undos_failed[@]})); then
    echo "error: ${undos_failed[*]} failed (above); the rest is undone. Run $0 --undo-all again before removing SebType" >&2
    exit 1
  fi
  if [[ -d $backups ]]; then
    to=$backups-until-${backup##*/}
    if [[ -e $to ]]; then
      i=2
      while [[ -e ${to}_$i ]]; do i=$((i + 1)); done
      to+=_$i
    fi
    echo "change: move $backups to $to"
    mv -T "$backups" "$to"
  fi
  echo "SebType's changes are undone: remove it with 'sudo dnf remove sebtype'"
  exit 0
fi

command -v rpm >/dev/null || { echo "This setup supports Fedora-family systems (rpm/dnf) only." >&2; exit 1; }

# SebType's input method (#190, #789): linux/, packaged by linux/build.sh.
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

# 1. SebType's standalone input method RPM (checkout mode only; release installers install it as root first).
sebtype_now=$(installed sebtype) sebtype_want=$SEBTYPE_VERSION-$SEBTYPE_RPM_RELEASE
need_restart=0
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

# 2. KWin starts /usr/bin/sebtype-im as the Wayland input method (System Settings → Keyboard → Virtual Keyboard).
# Native Wayland GTK, Qt and Electron apps get SebType through zwp_input_method_v1 with no environment variables.
if command -v kreadconfig6 >/dev/null 2>&1 && command -v kwriteconfig6 >/dev/null 2>&1; then
  cur_im=$(kreadconfig6 --file kwinrc --group Wayland --key InputMethod)
  if [[ $cur_im != "$sebtype_desktop" ]]; then
    if change "set KWin's virtual keyboard to SebType in $config/kwinrc"; then
      if [[ ! -f $kwin_im_backup ]]; then
        mkdir -p "${kwin_im_backup%/*}"
        printf '%s' "$cur_im" > "$kwin_im_backup"
      fi
      kwin_set_im "$sebtype_desktop"
      wait_sebtype_up || true
      need_restart=0
    fi
  elif ((!dry)) && kwin_runs_sebtype; then
    if ! sebtype_on_dbus || sebtype_has_deleted_exe || ! sebtype_under_kwin; then
      need_restart=1
    fi
    if ((need_restart)) && change "restart SebType under KWin"; then
      # Terminate any stray sebtype-im not owned by KWin before toggling KWin Virtual Keyboard.
      if ! sebtype_under_kwin && sebtype_on_dbus; then
        busctl --user call dev.sebb.SebType /dev/sebb/SebType dev.sebb.SebType.Control1 Quit >/dev/null 2>&1 || true
      fi
      kwin_restart_sebtype
      need_restart=0
    fi
  fi
fi

# 3. XWayland apps (Steam, WINE/Proton, Java, Xlib/SDL games) reach sebtype-im through XIM via XMODIFIERS.
cur_xmod=$(systemctl --user show-environment 2>/dev/null | sed -n 's/^XMODIFIERS=//p' || true)
if { [[ $cur_xmod != @im=sebtype ]] && ! grep -qx 'XMODIFIERS=@im=sebtype' "$imfile" 2>/dev/null; } ||
  { [[ -f $imfile ]] && ! grep -qx 'XMODIFIERS=@im=sebtype' "$imfile" 2>/dev/null; }; then
  if change "write XMODIFIERS=@im=sebtype to $imfile (applies at next login)"; then
    mkdir -p "${imfile%/*}"
    echo 'XMODIFIERS=@im=sebtype' > "$imfile"
    systemctl --user set-environment XMODIFIERS=@im=sebtype 2>/dev/null || true
  fi
fi

# 4. A global GTK_IM_MODULE/QT_IM_MODULE/... overrides Wayland text-input and breaks native Wayland typing.
# Report it with its location; don't edit files outside this account's SebType config.
while IFS= read -r hit; do
  warn "global IM module set, remove it unless an app needs it: $hit"
done < <(grep -HnsE '^[[:space:]]*(export[[:space:]]+)?[A-Z0-9]+_IM_MODULE=' \
  /etc/environment /etc/environment.d/*.conf /usr/lib/environment.d/*.conf "$config"/environment.d/*.conf \
  "$config"/plasma-workspace/env/*.sh /etc/profile /etc/profile.d/*.sh \
  ~/.profile ~/.bash_profile ~/.bashrc ~/.zshenv ~/.zprofile || true)
while IFS= read -r var; do
  warn "global IM module in the session environment: $var"
done < <(systemctl --user show-environment 2>/dev/null | grep -E '^[A-Z0-9]+_IM_MODULE=' || true)

# 5. Dead Flatpak overrides from older attempts to fix QQ/WeChat input: removed after backup if unused.
for id in com.qq.QQ com.tencent.WeChat; do
  f=$data/flatpak/overrides/$id
  [[ -f $f ]] || continue
  flatpak info "$id" >/dev/null 2>&1 && continue
  if change "remove unused Flatpak override $f (backup in $backup)"; then save "$f"; rm "$f"; fi
done

# 6. WeChat launcher: WeChat bundles its own Qt on X11 and talks to sebtype-im's IBus Portal bridge when
# QT_IM_MODULE=ibus and IBUS_USE_PORTAL=1 are set. Also upgrades 0.4.x QT_IM_MODULE=fcitx entries cleanly.
wechat_src=$wechat_desktop; [[ -f $wechat_src ]] || wechat_src=/usr/share/applications/wechat.desktop
if [[ -f $wechat_src ]] && grep '^Exec=' "$wechat_src" | grep -qvE 'QT_IM_MODULE=ibus.*IBUS_USE_PORTAL=1|IBUS_USE_PORTAL=1.*QT_IM_MODULE=ibus'; then
  if change "set QT_IM_MODULE=ibus IBUS_USE_PORTAL=1 for WeChat in $wechat_desktop"; then
    tmp=$(mktemp)
    if grep -q 'QT_IM_MODULE=fcitx' "$wechat_src"; then
      sed 's/QT_IM_MODULE=fcitx/QT_IM_MODULE=ibus IBUS_USE_PORTAL=1/g' "$wechat_src" > "$tmp"
    else
      sed '/QT_IM_MODULE=ibus/!s/^Exec=/Exec=env QT_IM_MODULE=ibus IBUS_USE_PORTAL=1 /' "$wechat_src" > "$tmp"
    fi
    if [[ $wechat_src == "$wechat_desktop" ]]; then
      save "$wechat_desktop"
    else
      sed -i '0,/^\[Desktop Entry\]/s//&\nX-SebType-Managed=true/' "$tmp"
    fi
    mkdir -p "${wechat_desktop%/*}"
    mv "$tmp" "$wechat_desktop"
    chmod 644 "$wechat_desktop"
  fi
fi

# 7. Plasma binds Alt+` (and Meta+`) to "Walk Through Windows of Current Application", so SebType would
# never see Alt+` (あ ⇄ ア). The action keeps Meta+`.
kga() { busctl --user call org.kde.kglobalaccel /kglobalaccel org.kde.KGlobalAccel "$@"; }
walk=(kwin "Walk Through Windows of Current Application" KWin "Walk Through Windows of Current Application")
alt_grave=$((0x08000000 | 0x60)) meta_grave=$((0x10000000 | 0x60))
if [[ " $(kga shortcutKeys as 4 "${walk[@]}" 2>/dev/null) " == *" $alt_grave "* ]] &&
  change "free Alt+\` from Plasma's \"${walk[1]}\" shortcut, which keeps Meta+\`"; then
  kga setForeignShortcutKeys 'asa(ai)' 4 "${walk[@]}" 1 4 "$meta_grave" 0 0 0
fi

# 8. Clean up legacy 0.4.x shims (idempotent): old SebType icon theme, SebType's old Fcitx5 tray shim,
# old Fcitx5 Picnic theme folder, and stale Name=sebtype entries in ~/.config/fcitx5/profile.
old_theme=$data/icons/SebType
if [[ -d $old_theme ]] && change "remove the old SebType icon theme $old_theme"; then
  if command -v kreadconfig6 >/dev/null 2>&1 && command -v kwriteconfig6 >/dev/null 2>&1 &&
    [[ $(kreadconfig6 --file kdeglobals --group Icons --key Theme) == SebType ]]; then
    inherited=$(sed -n 's/^Inherits=//p' "$old_theme/index.theme")
    if [[ -n $inherited ]]; then kwriteconfig6 --file kdeglobals --group Icons --key Theme "$inherited"
    else kwriteconfig6 --file kdeglobals --group Icons --key Theme --delete; fi
    busctl --user emit /KIconLoader org.kde.KIconLoader iconChanged i 0 2>/dev/null || true
    busctl --user emit /KGlobalSettings org.kde.KGlobalSettings notifyChange ii 4 0 2>/dev/null || true
  fi
  rm -r "$old_theme"
fi
old_tray_conf=$data/fcitx5/addon/notificationitem.conf
if grep -qx 'Library=sebtype' "$old_tray_conf" 2>/dev/null &&
  change "remove legacy SebType tray shim $old_tray_conf"; then
  rm -f "$old_tray_conf"
fi
old_picnic_theme=$data/fcitx5/themes/sebtype-picnic
if [[ -d $old_picnic_theme ]] &&
  change "remove legacy Picnic theme folder $old_picnic_theme"; then
  rm -rf "$old_picnic_theme"
fi
clean_legacy_fcitx5_profile

# 9. SebType Configurator (#72): settings app, one-time migration (--migrate), and daily update check (#422).
src_app=$here/../configurator built=$src_app/target/release/sebtype-configurator
icon=$here/../../android/app/src/main/res/mipmap-xxxhdpi/ic_launcher_round.png
((checkout)) || built=$here/sebtype-configurator icon=$here/sebtype-configurator.png
sys_app_bin=/usr/libexec/sebtype/sebtype-configurator
launch_bin=$app_bin
[[ -x $sys_app_bin ]] && launch_bin=$sys_app_bin
want_desktop="[Desktop Entry]
Type=Application
Name=SebType Configurator
Name[zh_CN]=SebType 设置
Comment=SebType's settings: languages, candidate window, privacy and backup
Comment[zh_CN]=SebType 输入法设置：语言、候选窗、隐私和备份
Exec=$launch_bin
Icon=sebtype-configurator
Categories=Settings;
Keywords=SebType;IME;input method;Pinyin;Wubi;Japanese;输入法;
StartupWMClass=sebtype-configurator"
stale=; ((checkout)) && [[ -x $built ]] && stale=$(find "$src_app" -path "$src_app/target" -prune -o -type f -newer "$built" -print -quit)
if [[ ! -x $built || -n $stale ]] || ! cmp -s "$built" "$app_bin" || [[ $(cat "$app_desktop" 2>/dev/null) != "$want_desktop" ]] ||
  ! cmp -s "$icon" "$app_icon"; then
  if change "install SebType Configurator in $app_dir with its app-menu entry (undo: $0 --undo-configurator)"; then
    if ((checkout)) && [[ ! -x $built || -n $stale ]]; then
      if command -v cargo >/dev/null; then
        cargo build --release --quiet --manifest-path "$src_app/Cargo.toml"
      else
        warn "SebType Configurator needs Rust to build: install it from https://rustup.rs, then run this again"
      fi
    fi
    if [[ -x $built ]]; then
      mkdir -p "$app_dir" "${app_desktop%/*}" "${app_icon%/*}"
      cp "$built" "$app_bin.new" && mv "$app_bin.new" "$app_bin"
      cp "$icon" "$app_icon"
      printf '%s\n' "$want_desktop" > "$app_desktop"
    fi
  fi
fi

# One-time migration on install/upgrade: migrates legacy 0.4.x classicui.conf -> sebtype.conf [Candidates],
# legacy Rime & Mozc learned words / My words / settings (#564, #565), and old learning-off flags (#374).
migrate_bin=$launch_bin
((checkout)) && [[ -x $app_bin ]] && migrate_bin=$app_bin
if ((!dry)) && [[ -x $migrate_bin ]]; then
  "$migrate_bin" --migrate || warn "SebType Configurator couldn't migrate settings; it tries again when it starts"
fi

# 9b. Daily update check (#422): systemd user timer calling --check-updates.
update_units=$config/systemd/user
want_update_service="[Unit]
Description=SebType's update check

[Service]
Type=oneshot
ExecStart=\"$launch_bin\" --check-updates
KillMode=process"
want_update_timer="[Unit]
Description=SebType's update check once a day

[Timer]
OnCalendar=daily
RandomizedDelaySec=1h
Persistent=true

[Install]
WantedBy=timers.target"
if [[ $(cat "$update_units/sebtype-update.service" 2>/dev/null) != "$want_update_service" ||
  $(cat "$update_units/sebtype-update.timer" 2>/dev/null) != "$want_update_timer" ]] &&
  change "schedule SebType's daily update check (undo: $0 --undo-configurator)"; then
  mkdir -p "$update_units"
  printf '%s\n' "$want_update_service" > "$update_units/sebtype-update.service"
  printf '%s\n' "$want_update_timer" > "$update_units/sebtype-update.timer"
  if ! { systemctl --user daemon-reload && systemctl --user enable --now sebtype-update.timer; }; then
    warn "the daily update check couldn't start: systemctl --user enable --now sebtype-update.timer"
  fi
fi

# Self-check of the live session.
sebtype_under_kwin ||
  warn "SebType (sebtype-im) isn't running under KWin yet; log out and in again"
[[ $(systemctl --user show-environment 2>/dev/null | sed -n 's/^XMODIFIERS=//p' || true) == @im=sebtype ]] ||
  warn "XMODIFIERS=@im=sebtype isn't in this session yet; log out and in again"

if ((dry)); then echo "dry run: $changes change(s) to make, $todo warning(s)"
else echo "done: $changes change(s), $todo warning(s)"; fi

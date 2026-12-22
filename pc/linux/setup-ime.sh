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
sys_root=${SEBTYPE_SYS_ROOT:-}; sys_root=${sys_root%/}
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
save() { mkdir -p "$backup"; cp -pT "$1" "$backup/${2:-${1##*/}}"; }
save_link() { mkdir -p "$backup"; cp -pPT "$1" "$backup/${2:-${1##*/}}"; }
restore_backup() {
  local src=$1 dst=$2 dir
  mkdir -p "${dst%/*}" || return 1
  dir=$(mktemp -d "${dst%/*}/.sebtype-restore.XXXXXX") || return 1
  if cp -pPT "$src" "$dir/item" && mv -fT "$dir/item" "$dst"; then
    rmdir "$dir" 2>/dev/null || rm -rf "$dir"
  else
    rm -rf "$dir"
    return 1
  fi
}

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
fcitx5_running() {
  local uid pid
  while read -r uid pid; do
    [[ $uid == "$EUID" && -n $pid ]] && return 0
  done < <(ps -o euid=,pid= -C fcitx5 2>/dev/null || true)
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
imfile=$config/environment.d/zz-sebtype-im.conf
legacy_imfile=$config/environment.d/90-sebtype-im.conf

# True when $1 is a regular file containing only SebType 0.5.x's generated XMODIFIERS=@im=sebtype line
# (ignoring blank lines and comments), so migrating/undoing it never restores SebType's own drop-in.
is_sebtype_legacy_imfile() {
  local f=$1 non_empty
  [[ ! -L $f && -f $f ]] || return 1
  non_empty=$(grep -vE '^[[:space:]]*(#|$)' "$f" 2>/dev/null || true)
  [[ $non_empty == 'XMODIFIERS=@im=sebtype' ]]
}

# True when $1 is a regular file managed/generated by SebType (either carries the marker or contains only
# SebType's two generated environment lines), so --undo-all never deletes an unmarked custom user file.
is_sebtype_imfile() {
  local f=$1 non_empty
  [[ ! -L $f && -f $f ]] || return 1
  grep -qx '# Managed by SebType' "$f" 2>/dev/null && return 0
  non_empty=$(grep -vE '^[[:space:]]*(#|$)' "$f" 2>/dev/null || true)
  [[ $non_empty == $'XMODIFIERS=@im=sebtype\nIBUS_USE_PORTAL=1' ||
     $non_empty == $'IBUS_USE_PORTAL=1\nXMODIFIERS=@im=sebtype' ]]
}
wechat_desktop=$data/applications/wechat.desktop
wechat_autostart=$config/autostart/wechat.desktop
sys_fcitx5_autostart=$sys_root/etc/xdg/autostart/org.fcitx.Fcitx5.desktop
fcitx5_autostart=$config/autostart/org.fcitx.Fcitx5.desktop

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

  # Restore KWin [Wayland] InputMethod from backup/kwin-im.txt only if that .desktop still exists on disk;
  # otherwise clear it so KWin is never left pointing at a missing file.
  if command -v kreadconfig6 >/dev/null 2>&1 && command -v kwriteconfig6 >/dev/null 2>&1; then
    cur_im=$(kreadconfig6 --file kwinrc --group Wayland --key InputMethod)
    if [[ $cur_im == "$sebtype_desktop" ]]; then
      prev_im=; [[ -f $kwin_im_backup ]] && prev_im=$(<"$kwin_im_backup")
      if [[ -n $prev_im && -f $prev_im ]]; then
        echo "change: restore KWin's virtual keyboard to $prev_im in $config/kwinrc"
      else
        if [[ -n $prev_im ]]; then
          echo "warning: saved KWin virtual keyboard $prev_im no longer exists; clearing $config/kwinrc"
        fi
        prev_im=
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

  backups=$data/sebtype/backup
  oldest() {
    local b LC_ALL=C
    for b in "$backups"/*/"$1"; do [[ -f $b || -L $b ]] && { echo "$b"; return 0; }; done
    return 0
  }

  # Remove or restore environment.d drop-ins (zz-sebtype-im.conf and any migrated 90-sebtype-im.conf)
  # and unset XMODIFIERS / IBUS_USE_PORTAL from systemd's user environment if SebType set them.
  had_sebtype_xmod=0
  had_sebtype_portal=0
  if [[ -f $imfile || -L $imfile ]]; then
    if [[ ! -L $imfile ]] && grep -qx '# Managed by SebType' "$imfile" 2>/dev/null; then
      had_sebtype_xmod=1
      had_sebtype_portal=1
      echo "change: remove $imfile"
      rm -f "$imfile"
    elif b=$(oldest zz-sebtype-im.conf) && [[ -n $b ]]; then
      grep -qx 'XMODIFIERS=@im=sebtype' "$imfile" 2>/dev/null && had_sebtype_xmod=1
      grep -qx 'IBUS_USE_PORTAL=1' "$imfile" 2>/dev/null && had_sebtype_portal=1
      echo "change: put back $imfile from $b"
      if restore_backup "$b" "$imfile"; then
        grep -qx 'XMODIFIERS=@im=sebtype' "$imfile" 2>/dev/null && had_sebtype_xmod=0
        grep -qx 'IBUS_USE_PORTAL=1' "$imfile" 2>/dev/null && had_sebtype_portal=0
      else
        undos_failed+=(zz-sebtype-im.conf)
      fi
    elif is_sebtype_imfile "$imfile"; then
      had_sebtype_xmod=1
      had_sebtype_portal=1
      echo "change: remove $imfile"
      rm -f "$imfile"
    fi
  fi
  if b=$(oldest 90-sebtype-im.conf) && [[ -n $b ]] && ! is_sebtype_legacy_imfile "$b"; then
    echo "change: put back $legacy_imfile from $b"
    restore_backup "$b" "$legacy_imfile" || undos_failed+=(90-sebtype-im.conf)
  elif is_sebtype_legacy_imfile "$legacy_imfile"; then
    had_sebtype_xmod=1
    echo "change: remove $legacy_imfile"
    rm -f "$legacy_imfile"
  fi
  undo_sys_env=$(systemctl --user show-environment 2>/dev/null || true)
  unset_vars=()
  if ((had_sebtype_xmod)) && [[ $(sed -n 's/^XMODIFIERS=//p' <<<"$undo_sys_env" | head -1) == @im=sebtype ]]; then
    unset_vars+=(XMODIFIERS)
  fi
  if ((had_sebtype_portal)) && [[ $(sed -n 's/^IBUS_USE_PORTAL=//p' <<<"$undo_sys_env" | head -1) == 1 ]]; then
    unset_vars+=(IBUS_USE_PORTAL)
  fi
  if ((${#unset_vars[@]})); then
    systemctl --user unset-environment "${unset_vars[@]}" 2>/dev/null || true
  fi

  # Revert WeChat launcher / autostart and Fcitx5 autostart mask if SebType created or modified them.
  if [[ -f $wechat_desktop || -L $wechat_desktop ]]; then
    if [[ ! -L $wechat_desktop ]] && grep -qx 'X-SebType-Managed=true' "$wechat_desktop" 2>/dev/null; then
      echo "change: remove SebType-managed $wechat_desktop"
      rm -f "$wechat_desktop"
    elif b=$(oldest wechat.desktop) && [[ -n $b ]]; then
      echo "change: put back $wechat_desktop from $b"
      restore_backup "$b" "$wechat_desktop" || undos_failed+=(wechat.desktop)
    fi
  fi
  if [[ -f $wechat_autostart || -L $wechat_autostart ]] && b=$(oldest autostart-wechat.desktop) && [[ -n $b ]]; then
    echo "change: put back $wechat_autostart from $b"
    restore_backup "$b" "$wechat_autostart" || undos_failed+=(autostart-wechat.desktop)
  fi
  if [[ -f $fcitx5_autostart || -L $fcitx5_autostart ]]; then
    if [[ ! -L $fcitx5_autostart ]] && grep -qx 'X-SebType-Managed=true' "$fcitx5_autostart" 2>/dev/null; then
      echo "change: remove SebType-managed $fcitx5_autostart"
      rm -f "$fcitx5_autostart"
    elif b=$(oldest autostart-fcitx5.desktop) && [[ -n $b ]]; then
      echo "change: put back $fcitx5_autostart from $b"
      restore_backup "$b" "$fcitx5_autostart" || undos_failed+=(autostart-fcitx5.desktop)
    fi
  fi

  # Restore legacy 0.4.x Fcitx5 groups & hotkey backups (groups.tsv, profile, config, conf/*.conf, mozc/config1.db)
  # before archiving $backups, so a 0.4.x upgrader who rolls back to Fcitx5 gets their setup back cleanly.
  groups_record=$backups/groups.tsv
  if [[ -f $config/fcitx5/profile ]] && { [[ -f $groups_record ]] || [[ -n $(oldest profile) ]]; }; then
    python3 - "$config/fcitx5/profile" "$backups" "$groups_record" <<'PY' || undos_failed+=(fcitx5-profile)
import os, re, sys, tempfile

def sections(text):
    out, cur = [], None
    for raw in text.splitlines():
        s = raw.strip()
        if s.startswith('[') and s.endswith(']'):
            cur = [s[1:-1], []]
            out.append(cur)
        elif cur is not None and s:
            cur[1].append(raw)
    return out

def kv(lines):
    return dict(l.split('=', 1) for l in lines if '=' in l)

def groups(secs):
    g = {}
    for name, lines in secs:
        if m := re.fullmatch(r'Groups/(\d+)', name):
            g.setdefault(int(m[1]), [[], {}])[0] = lines
        elif m := re.fullmatch(r'Groups/(\d+)/Items/(\d+)', name):
            g.setdefault(int(m[1]), [[], {}])[1][int(m[2])] = lines
    return [(lines, [items[i] for i in sorted(items)]) for _, (lines, items) in sorted(g.items())]

def ini(v):
    if v is not None and len(v) >= 2 and v[0] == v[-1] == '"':
        v = re.sub(r'\\([\\n"])', lambda m: '\n' if m[1] == 'n' else m[1], v[1:-1])
    return v

def gname(lines):
    return ini(kv(lines).get('Name'))

def unesc(v):
    return re.sub(r'\\(.)', lambda m: {'t': '\t', 'n': '\n'}.get(m[1], m[1]), v)

link, backups, record = sys.argv[1:4]
path = os.path.realpath(link)
text = open(path, encoding='utf-8').read()
secs = sections(text)
current = groups(secs)

taken, made, default_before, default_after = {}, set(), {}, {}
if os.path.isfile(record):
    for line in open(record, encoding='utf-8').read().splitlines():
        if not line.strip():
            continue
        group, created, before_im, after_im, ims = map(unesc, line.split('\t'))
        got = taken.setdefault(group, [])
        for tok in ims.split():
            im, layout = (tok.split(':', 1) + [''])[:2]
            if im and im not in [x for x, _ in got]:
                got.append((im, layout))
        if created == '1':
            made.add(group)
        if before_im and before_im != 'sebtype':
            default_before.setdefault(group, before_im)
        default_after.setdefault(group, {'sebtype'}).add(after_im)

before = {}
if os.path.isdir(backups):
    for folder in sorted(os.listdir(backups)):
        b = os.path.join(backups, folder, 'profile')
        if not os.path.isfile(b):
            continue
        for lines, items in groups(sections(open(b, encoding='utf-8').read())):
            if all(kv(i).get('Name') != 'sebtype' for i in items):
                before[gname(lines)] = (
                    kv(lines).get('DefaultIM'),
                    [(kv(i)['Name'], kv(i).get('Layout', '')) for i in items
                     if kv(i).get('Name') in ('keyboard-us', 'rime', 'mozc')],
                )

changed = False
kept, dropped = [], set()
for lines, items in current:
    group = gname(lines)
    names = [kv(i).get('Name') for i in items]
    has_sebtype = 'sebtype' in names
    old_default, old = before.get(group, (None, []))
    back = list(taken.get(group, []))
    back += [i for i in old if i[0] not in [im for im, _ in back]]
    if has_sebtype or back or group in made:
        default = default_before.get(group) or old_default
        if has_sebtype:
            at = names.index('sebtype')
            items = [i for i, im in zip(items, names) if im != 'sebtype']
            items = items[:at] + [[f'Name={im}', f'Layout={layout}'] for im, layout in back if im not in names] + items[at:]
            changed = True
        else:
            # 0.5 upgrade cleanup may have already replaced Name=sebtype with keyboard-<layout>;
            # restore any items taken out by 0.4.x that are still missing from this group.
            missing_items = [[f'Name={im}', f'Layout={layout}'] for im, layout in back if im not in names]
            if missing_items:
                items = items + missing_items
                changed = True
        if not items and group in made:
            dropped.add(group)
            changed = True
            continue
        if not items:
            items = [[f"Name=keyboard-{kv(lines).get('Default Layout') or 'us'}", 'Layout=']]
            changed = True
        names = [kv(i).get('Name') for i in items]
        now = kv(lines).get('DefaultIM')
        fallback_kbd = f"keyboard-{kv(lines).get('Default Layout') or 'us'}"
        if default and default in names and (now in default_after.get(group, {'sebtype'}) or now == fallback_kbd or now not in names):
            if now != default:
                lines = [f'DefaultIM={default}' if l.split('=', 1)[0] == 'DefaultIM' else l for l in lines]
                changed = True
    kept.append((lines, items))

if not changed:
    sys.exit(0)
if not kept:
    print(f"change: remove {link}, whose groups setup made for SebType's input method")
    os.remove(link)
    sys.exit(0)
out = []
for g, (lines, items) in enumerate(kept):
    out += [f'[Groups/{g}]', *lines, '']
    for i, item in enumerate(items):
        out += [f'[Groups/{g}/Items/{i}]', *item, '']
for sec, lines in secs:
    if sec == 'GroupOrder':
        order = [v for k, v in sorted(kv(lines).items(), key=lambda p: int(p[0])) if ini(v) not in dropped]
        lines = [f'{k}={v}' for k, v in enumerate(order)]
    elif re.fullmatch(r'Groups/\d+(/Items/\d+)?', sec):
        continue
    out += [f'[{sec}]', *lines, '']
print(f"change: restore legacy Fcitx5 groups in {path}")
fd, tmp = tempfile.mkstemp(dir=os.path.dirname(path), prefix='.profile.')
try:
    os.chmod(fd, os.stat(path).st_mode & 0o7777)
    with os.fdopen(fd, 'w', encoding='utf-8') as f:
        f.write('\n'.join(out).rstrip('\n') + '\n')
    os.replace(tmp, path)
except BaseException:
    os.unlink(tmp)
    raise
PY
  fi
  mozc_dir=$config/mozc; [[ -d $HOME/.mozc ]] && mozc_dir=$HOME/.mozc
  for f in "$config/fcitx5/config" "$config/fcitx5/conf/"{clipboard,unicode,quickphrase}.conf "$mozc_dir/config1.db"; do
    b=$(oldest "${f##*/}")
    [[ -n $b ]] || continue
    echo "change: put back $f from $b"
    restore_backup "$b" "$f" || undos_failed+=("${f##*/}")
  done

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

# 3. XWayland apps reach sebtype-im through XIM (XMODIFIERS=@im=sebtype: Steam, WINE/Proton, Java, Xlib/SDL
# games) and through org.freedesktop.portal.IBus (IBUS_USE_PORTAL=1: XWayland GTK3/Electron apps such as QQ
# when gtk3-immodule-xim is absent on Fedora/Nobara, #817). Using zz-sebtype-im.conf sorts after
# /usr/lib/environment.d/99-environment.conf (-> /etc/environment) per environment.d(5).
# Snapshot pre-upgrade XMODIFIERS and IBUS_USE_PORTAL before updating $imfile and systemd's user environment
# so the self-check can warn when migrating from @im=fcitx or from 0.5.1 (before IBUS_USE_PORTAL=1).
cur_sys_env=$(systemctl --user show-environment 2>/dev/null || true)
cur_xmod=$(sed -n 's/^XMODIFIERS=//p' <<<"$cur_sys_env" | head -1 || true)
cur_portal=$(sed -n 's/^IBUS_USE_PORTAL=//p' <<<"$cur_sys_env" | head -1 || true)
prev_imfile_xmod=
for f in "$imfile" "$legacy_imfile"; do
  if [[ -f $f ]]; then
    v=$(sed -n 's/^[[:space:]]*XMODIFIERS=//p' "$f" 2>/dev/null | head -1 | tr -d "\"'" | awk '{print $1}' || true)
    [[ -n $v ]] && { prev_imfile_xmod=$v; break; }
  fi
done
has_plasma=0
plasma_xmod=
plasma_portal=
while read -r uid pid; do
  if [[ $uid == "$EUID" && -n $pid && -r /proc/$pid/environ ]]; then
    has_plasma=1
    plasma_env=$(tr '\0' '\n' < "/proc/$pid/environ" 2>/dev/null || true)
    plasma_xmod=$(sed -n 's/^XMODIFIERS=//p' <<<"$plasma_env" | head -1 || true)
    plasma_portal=$(sed -n 's/^IBUS_USE_PORTAL=//p' <<<"$plasma_env" | head -1 || true)
    break
  fi
done < <(ps -o euid=,pid= -C plasmashell 2>/dev/null || true)
fcitx_xmod=
for v in "$cur_xmod" "$prev_imfile_xmod" "${XMODIFIERS-}" "$plasma_xmod"; do
  if [[ $v == @im=fcitx || $v == @im=fcitx5 ]]; then
    fcitx_xmod=$v
    break
  fi
done
imfile_ok=0
if [[ -f $imfile ]] && grep -qx 'XMODIFIERS=@im=sebtype' "$imfile" 2>/dev/null &&
  grep -qx 'IBUS_USE_PORTAL=1' "$imfile" 2>/dev/null; then
  imfile_ok=1
fi
if ((!imfile_ok)); then
  if change "write XMODIFIERS=@im=sebtype and IBUS_USE_PORTAL=1 to $imfile (applies at next login)"; then
    mkdir -p "${imfile%/*}"
    tmp=$(mktemp "${imfile%/*}/.zz-sebtype-im.conf.XXXXXX")
    if [[ -f $imfile || -L $imfile ]] &&
      ! { [[ ! -L $imfile ]] && grep -qx '# Managed by SebType' "$imfile" 2>/dev/null; }; then
      save_link "$imfile" zz-sebtype-im.conf
      printf 'XMODIFIERS=@im=sebtype\nIBUS_USE_PORTAL=1\n' > "$tmp"
    else
      printf '# Managed by SebType\nXMODIFIERS=@im=sebtype\nIBUS_USE_PORTAL=1\n' > "$tmp"
    fi
    chmod 644 "$tmp"
    mv -fT "$tmp" "$imfile"
    systemctl --user set-environment XMODIFIERS=@im=sebtype IBUS_USE_PORTAL=1 2>/dev/null || true
  fi
elif [[ -n $cur_sys_env && ( $cur_xmod != @im=sebtype || $cur_portal != 1 ) ]]; then
  if change "update systemd user environment with XMODIFIERS=@im=sebtype and IBUS_USE_PORTAL=1"; then
    systemctl --user set-environment XMODIFIERS=@im=sebtype IBUS_USE_PORTAL=1 2>/dev/null || true
  fi
fi
if [[ -f $legacy_imfile || -L $legacy_imfile ]]; then
  if is_sebtype_legacy_imfile "$legacy_imfile"; then
    if change "remove legacy $legacy_imfile (replaced by $imfile)"; then
      rm -f "$legacy_imfile"
    fi
  elif change "remove legacy $legacy_imfile (replaced by $imfile; backup in $backup)"; then
    save_link "$legacy_imfile" 90-sebtype-im.conf
    rm -f "$legacy_imfile"
  fi
fi

# 4. A global GTK_IM_MODULE/QT_IM_MODULE/... overrides Wayland text-input and breaks native Wayland typing,
# and a stale XMODIFIERS=@im=fcitx (e.g. in /etc/environment) keeps XWayland apps from reaching sebtype-im.
# Report them with their location; don't edit files outside this account's SebType config.
env_files=()
for f in "$sys_root"/etc/environment "$sys_root"/etc/environment.d/*.conf "$sys_root"/usr/lib/environment.d/*.conf \
  "$config"/environment.d/*.conf "$config"/plasma-workspace/env/*.sh \
  "$sys_root"/etc/profile "$sys_root"/etc/profile.d/*.sh \
  "$HOME"/.profile "$HOME"/.bash_profile "$HOME"/.bashrc "$HOME"/.zshenv "$HOME"/.zprofile; do
  [[ -f $f ]] && env_files+=("$f")
done
if ((${#env_files[@]})); then
  while IFS= read -r hit; do
    warn "global IM module set, remove it unless an app needs it: $hit"
  done < <(grep -HnsE '^[[:space:]]*(export[[:space:]]+)?[A-Z0-9]+_IM_MODULE=' "${env_files[@]}" || true)
fi
stale_xmod_files=()
for f in "${env_files[@]}"; do
  [[ $f != "$imfile" && $f != "$legacy_imfile" ]] && stale_xmod_files+=("$f")
done
stale_xmod_found=0
if ((${#stale_xmod_files[@]})); then
  while IFS= read -r hit; do
    warn "stale Fcitx XMODIFIERS set, remove or update it to @im=sebtype: $hit"
    stale_xmod_found=1
  done < <(grep -HnsE '^[[:space:]]*(export[[:space:]]+)?XMODIFIERS=(@im=fcitx5?|"@im=fcitx5?"|'\''@im=fcitx5?'\'')([[:space:]]*;([[:space:]]*export[[:space:]]+XMODIFIERS[[:space:]]*;?)?)?[[:space:]]*(#.*)?$' \
    "${stale_xmod_files[@]}" || true)
fi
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

# 6. WeChat launcher (and autostart entry, if present): WeChat bundles its own Qt on X11 and talks to
# sebtype-im's IBus Portal bridge when QT_IM_MODULE=ibus and IBUS_USE_PORTAL=1 are set. Upgrades 0.4.x
# QT_IM_MODULE=fcitx entries, replaces quoted or conflicting QT_IM_MODULE / IBUS_USE_PORTAL assignments,
# and preserves any extra environment variables (such as QT_ACCESSIBILITY=1) and file permissions.
rewrite_wechat_desktop() {
  python3 - "$1" "$2" <<'PY'
import os, re, sys

src, dst = sys.argv[1:3]
orig = open(src, encoding="utf-8").read()

ASSIGN_UNQUOTED = re.compile(r"^([A-Za-z_][A-Za-z0-9_]*)=(.*)$")
ASSIGN_DQUOTED = re.compile(r'^"([A-Za-z_][A-Za-z0-9_]*)=(?:[^"\\\s]|\\.)*"$')
ASSIGN_SQUOTED = re.compile(r"^'([A-Za-z_][A-Za-z0-9_]*)=[^'\s]*'$")
SHELL_QT_RE = re.compile(
    r"""(?P<pre>^|[ \t;&|('"])QT_IM_MODULE=(?:\\?"fcitx5?\\?"|'fcitx5?'|fcitx5?)(?=[ \t;&|)'"]|$)"""
)
SHELL_PORTAL_RE = re.compile(
    r"""(?P<pre>^|[ \t;&|('"])IBUS_USE_PORTAL=(?:\\?"0\\?"|'0'|0)(?=[ \t;&|)'"]|$)"""
)
ENV_ARG_SHORT = {"u", "C", "a"}
ENV_ARG_LONG = {"--unset", "--chdir", "--argv0"}
SHELL_NAMES = {"sh", "bash", "dash", "zsh", "ksh", "ash"}

def tokenize(s):
    tokens = []
    i, n = 0, len(s)
    while i < n:
        while i < n and s[i] in " \t":
            i += 1
        if i >= n:
            break
        start = i
        quote = None
        while i < n:
            c = s[i]
            if quote is None:
                if c in " \t":
                    break
                if c in ('"', "'"):
                    quote = c
                    i += 1
                elif c == "\\" and i + 1 < n:
                    i += 2
                else:
                    i += 1
            elif quote == '"':
                if c == "\\" and i + 1 < n:
                    i += 2
                elif c == '"':
                    quote = None
                    i += 1
                else:
                    i += 1
            else:
                if c == "'":
                    quote = None
                i += 1
        tokens.append((start, i, s[start:i]))
    return tokens

def unquote_simple(tok):
    if len(tok) >= 2 and tok[0] == tok[-1] and tok[0] in ('"', "'"):
        return tok[1:-1]
    return tok

def parse_assignment(tok):
    for pat in (ASSIGN_UNQUOTED, ASSIGN_DQUOTED, ASSIGN_SQUOTED):
        m = pat.match(tok)
        if m:
            return m.group(1)
    return None

def parse_env_prefix(tokens):
    if not tokens:
        return False, 0
    cmd = unquote_simple(tokens[0][2])
    if cmd not in ("env", "/usr/bin/env", "/bin/env"):
        return False, 0
    i = 1
    while i < len(tokens):
        t = tokens[i][2]
        if t == "--":
            i += 1
            break
        if t in ("-S", "--split-string") or t.startswith(("-S", "--split-string=")):
            return False, 0
        if not t.startswith("-"):
            break
        if t in ENV_ARG_LONG:
            i = min(i + 2, len(tokens))
        elif t.startswith("--") or t == "-":
            i += 1
        else:
            # Short option cluster (e.g. -u, -i, -iu, -uVAR, -CDIR).
            opts = t[1:]
            needs_arg = False
            for idx_c, ch in enumerate(opts):
                if ch == "S":
                    return False, 0
                if ch in ENV_ARG_SHORT:
                    needs_arg = idx_c == len(opts) - 1
                    break
            i = min(i + (2 if needs_arg else 1), len(tokens))
    return True, i

def rewrite_shell_cmd(cmd_str, cmd_tokens):
    if not cmd_tokens:
        return cmd_str
    base = cmd_tokens[0][0]
    prog = os.path.basename(unquote_simple(cmd_tokens[0][2]))
    if prog not in SHELL_NAMES:
        return cmd_str
    j = 1
    while j < len(cmd_tokens):
        t = cmd_tokens[j][2]
        if t == "--" or not t.startswith("-"):
            break
        if not t.startswith("--") and t.endswith("c") and j + 1 < len(cmd_tokens):
            s0, s1, raw = cmd_tokens[j + 1]
            updated = SHELL_QT_RE.sub(r"\g<pre>QT_IM_MODULE=ibus", raw)
            updated = SHELL_PORTAL_RE.sub(r"\g<pre>IBUS_USE_PORTAL=1", updated)
            if updated != raw:
                return cmd_str[: s0 - base] + updated + cmd_str[s1 - base :]
            break
        j += 1
    return cmd_str

def rewrite_exec(body):
    tokens = tokenize(body)
    if not tokens:
        return body
    has_env, flag_end = parse_env_prefix(tokens)
    i = flag_end
    orig_assigns = []
    while i < len(tokens):
        key = parse_assignment(tokens[i][2])
        if key is None:
            break
        orig_assigns.append((key, tokens[i][2]))
        i += 1
    cmd_tokens = tokens[i:]
    cmd_orig = body[cmd_tokens[0][0] :] if cmd_tokens else ""
    cmd_new = rewrite_shell_cmd(cmd_orig, cmd_tokens)

    new_assigns = []
    seen_qt = False
    seen_portal = False
    for key, raw in orig_assigns:
        if key == "QT_IM_MODULE":
            if not seen_qt:
                seen_qt = True
                new_assigns.append("QT_IM_MODULE=ibus")
        elif key == "IBUS_USE_PORTAL":
            if not seen_portal:
                seen_portal = True
                new_assigns.append("IBUS_USE_PORTAL=1")
        else:
            new_assigns.append(raw)

    if seen_qt and not seen_portal:
        new_assigns.insert(new_assigns.index("QT_IM_MODULE=ibus") + 1, "IBUS_USE_PORTAL=1")
    elif seen_portal and not seen_qt:
        new_assigns.insert(new_assigns.index("IBUS_USE_PORTAL=1"), "QT_IM_MODULE=ibus")
    elif not seen_qt and not seen_portal:
        new_assigns = ["QT_IM_MODULE=ibus", "IBUS_USE_PORTAL=1"] + new_assigns

    if has_env and new_assigns == [r for _, r in orig_assigns] and cmd_new == cmd_orig:
        return body

    prefix = body[: tokens[flag_end - 1][1]] if has_env else "env"
    parts = [prefix] + new_assigns
    if cmd_new:
        parts.append(cmd_new)
    return " ".join(parts)

out = []
for line in orig.splitlines(keepends=True):
    if line.startswith("Exec="):
        eol = "\n" if line.endswith("\n") else ""
        body = line[5:].rstrip("\r\n")
        if body.strip():
            body = rewrite_exec(body)
        out.append(f"Exec={body}{eol}")
    else:
        out.append(line)

new = "".join(out)
if dst == "--check":
    sys.exit(0 if new == orig else 10)
open(dst, "w", encoding="utf-8").write(new)
PY
}
fix_wechat_desktop() {
  local src=$1 dst=$2 backup_name=$3 tmp rc=0
  [[ -f $src ]] || return 0
  rewrite_wechat_desktop "$src" --check || rc=$?
  ((rc == 0)) && return 0
  ((rc == 10)) || return "$rc"
  if change "set QT_IM_MODULE=ibus IBUS_USE_PORTAL=1 for WeChat in $dst"; then
    mkdir -p "${dst%/*}"
    tmp=$(mktemp "${dst%/*}/.wechat.desktop.XXXXXX")
    if ! rewrite_wechat_desktop "$src" "$tmp"; then
      rm -f "$tmp"
      return 1
    fi
    if [[ $src == "$dst" ]]; then
      save_link "$dst" "$backup_name"
      chmod --reference="$dst" "$tmp"
    else
      sed -i '0,/^\[Desktop Entry\]/s//&\nX-SebType-Managed=true/' "$tmp"
      chmod 644 "$tmp"
    fi
    mv -fT "$tmp" "$dst"
  fi
}
wechat_src=$wechat_desktop; [[ -f $wechat_src ]] || wechat_src=/usr/share/applications/wechat.desktop
fix_wechat_desktop "$wechat_src" "$wechat_desktop" wechat.desktop
if [[ -f $wechat_autostart ]]; then
  fix_wechat_desktop "$wechat_autostart" "$wechat_autostart" autostart-wechat.desktop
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
# Mask system Fcitx5 autostart so it doesn't launch alongside sebtype-im and draw a duplicate tray icon (#813).
if [[ -f $sys_fcitx5_autostart ]] && ! grep -qx 'Hidden=true' "$fcitx5_autostart" 2>/dev/null; then
  if change "mask system Fcitx5 autostart in $fcitx5_autostart"; then
    mkdir -p "${fcitx5_autostart%/*}"
    tmp=$(mktemp "${fcitx5_autostart%/*}/.org.fcitx.Fcitx5.desktop.XXXXXX")
    if [[ -f $fcitx5_autostart || -L $fcitx5_autostart ]] &&
      ! { [[ ! -L $fcitx5_autostart ]] && grep -qx 'X-SebType-Managed=true' "$fcitx5_autostart" 2>/dev/null; }; then
      save_link "$fcitx5_autostart" autostart-fcitx5.desktop
      printf '[Desktop Entry]\nType=Application\nName=Fcitx 5\nHidden=true\n' > "$tmp"
    else
      printf '[Desktop Entry]\nType=Application\nName=Fcitx 5\nHidden=true\nX-SebType-Managed=true\n' > "$tmp"
    fi
    chmod 644 "$tmp"
    mv -fT "$tmp" "$fcitx5_autostart"
  fi
fi
# Stop any currently running Fcitx5 so the duplicate tray icon disappears immediately without relogin (#813).
if fcitx5_running || systemctl --user is-active --quiet app-org.fcitx.Fcitx5@autostart.service 2>/dev/null; then
  if change "stop running Fcitx5 so it doesn't compete with SebType"; then
    systemctl --user stop app-org.fcitx.Fcitx5@autostart.service 2>/dev/null || true
    if fcitx5_running; then
      fcitx5-remote -e 2>/dev/null || pkill -u "$EUID" -x fcitx5 2>/dev/null || true
    fi
  fi
fi
if rpm -q --quiet fcitx5-autostart 2>/dev/null; then
  if ((!checkout)); then
    warn "fcitx5-autostart is still installed and can launch Fcitx5 alongside SebType at login (and set XMODIFIERS=@im=fcitx): remove it with 'sudo dnf remove fcitx5-autostart'"
  elif change "remove fcitx5-autostart so Fcitx5 doesn't compete with SebType at login (asks before using sudo)"; then
    read -rp "Remove fcitx5-autostart with 'sudo dnf remove fcitx5-autostart'? [y/N] " answer || answer=
    if [[ $answer == [yY]* ]]; then sudo dnf remove -y fcitx5-autostart
    else warn "fcitx5-autostart stays installed: remove it with 'sudo dnf remove fcitx5-autostart'"; fi
  fi
fi

# 9. SebType Configurator (#72): settings app, one-time migration (--migrate), and daily update check (#422).
src_app=$here/../configurator built=$here/../../target/release/sebtype-configurator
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
stale=; ((checkout)) && [[ -x $built ]] && stale=$(find "$src_app" "$here/../../Cargo.toml" "$here/../../Cargo.lock" -path "$src_app/target" -prune -o -type f -newer "$built" -print -quit)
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
live_sys_env=$(systemctl --user show-environment 2>/dev/null || true)
live_xmod=$(sed -n 's/^XMODIFIERS=//p' <<<"$live_sys_env" | head -1 || true)
live_portal=$(sed -n 's/^IBUS_USE_PORTAL=//p' <<<"$live_sys_env" | head -1 || true)
missing_xmod=0
missing_portal=0
if [[ $live_xmod != @im=sebtype ]] || { ((has_plasma)) && [[ $plasma_xmod != @im=sebtype ]]; }; then
  missing_xmod=1
fi
if [[ $live_portal != 1 ]] || { ((has_plasma)) && [[ $plasma_portal != 1 ]]; } ||
  { [[ -n $cur_sys_env && $cur_portal != 1 ]]; } ||
  { [[ -n ${IBUS_USE_PORTAL+x} && ${IBUS_USE_PORTAL-} != 1 ]]; }; then
  missing_portal=1
fi
if [[ -n $fcitx_xmod ]]; then
  if ((stale_xmod_found)); then
    warn "this session had XMODIFIERS=$fcitx_xmod; remove the stale line(s) above, then log out and in again (or relaunch XWayland apps such as QQ and WeChat with the new environment) so they pick up XMODIFIERS=@im=sebtype and IBUS_USE_PORTAL=1"
  else
    warn "this session had XMODIFIERS=$fcitx_xmod; log out and in again (or relaunch XWayland apps such as QQ and WeChat with the new environment) so they pick up XMODIFIERS=@im=sebtype and IBUS_USE_PORTAL=1"
  fi
elif ((missing_xmod && missing_portal)); then
  if ((stale_xmod_found)); then
    warn "XMODIFIERS=@im=sebtype and IBUS_USE_PORTAL=1 aren't in this session yet; remove the stale line(s) above, then log out and in again (or relaunch XWayland apps such as QQ)"
  else
    warn "XMODIFIERS=@im=sebtype and IBUS_USE_PORTAL=1 aren't in this session yet; log out and in again (or relaunch XWayland apps such as QQ)"
  fi
elif ((missing_xmod)); then
  if ((stale_xmod_found)); then
    warn "XMODIFIERS=@im=sebtype isn't in this session yet; remove the stale line(s) above, then log out and in again"
  else
    warn "XMODIFIERS=@im=sebtype isn't in this session yet; log out and in again"
  fi
elif ((missing_portal)); then
  if ((stale_xmod_found)); then
    warn "IBUS_USE_PORTAL=1 isn't in this session yet; remove the stale line(s) above, then log out and in again (or relaunch XWayland apps such as QQ) so they pick up IBUS_USE_PORTAL=1 and XMODIFIERS=@im=sebtype"
  else
    warn "IBUS_USE_PORTAL=1 isn't in this session yet; log out and in again (or relaunch XWayland apps such as QQ) so they pick up IBUS_USE_PORTAL=1 and XMODIFIERS=@im=sebtype"
  fi
fi

if ((dry)); then echo "dry run: $changes change(s) to make, $todo warning(s)"
else echo "done: $changes change(s), $todo warning(s)"; fi

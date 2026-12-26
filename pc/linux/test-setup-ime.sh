#!/usr/bin/env bash
# shellcheck disable=SC2016  # stub bodies are single-quoted; they expand when the stub runs
# Checks pc/linux/setup-ime.sh: ShellCheck, icon naming, unpacked RPM contents, a read-only --dry-run,
# and a full run on fake fresh & 0.4.x-upgrade accounts (stubbed packages, systemd, D-Bus and KWin calls)
# covering fresh install, idempotency, 0.4.x upgrade cutover, deleted-exe restart, old icon theme removal,
# --undo-configurator, and --undo-all.
# Changes nothing in the real session. One line per check in ~/scratch/SebType/<issue>/test-setup-ime-results.txt.
# Check names as arguments run only those (fresh-apply, which later checks build on, always runs).
set -uo pipefail
script=$(readlink -f "$0")
cd "$(dirname "$script")" || exit 1
# shellcheck source=../../tools/lib.sh
source ../../tools/lib.sh
[[ -n ${HOLDING-} ]] || exec env HOLDING=1 devq -w 1800 -m 10 -n "sebtype test-setup-ime ($(git branch --show-current))" \
  /tmp/agent-locks/devices/nobara-pc.lock bash "$script" "$@"

out=$TASK_OUT; mkdir -p "$out"
selected=("$@")
results=$out/test-setup-ime-results.txt; : > "$results"
result() { echo "$1 $2${3:+: $3}" | tee -a "$results"; }
check() {
  local name=$1; shift
  if ((${#selected[@]})) && [[ $name != fresh-apply && " ${selected[*]} " != *" $name "* ]]; then
    result SKIP "$name" "not selected"; return; fi
  if "$@" > "$out/test-setup-ime-$name.log" 2>&1; then result PASS "$name"
  else result FAIL "$name" "see $out/test-setup-ime-$name.log"; fi
}
[[ -n ${DOC_PORTAL_CHECKED-} ]] || doc_portal document-portal-before before

# Preflight
command -v uvx >/dev/null || { echo "preflight: uvx missing (used to run ShellCheck)"; exit 1; }
app=../../target/release/sebtype-configurator
if [[ -x $app && -z $(find ../configurator ../../crates/sebtype-client ../../crates/sebtype-ui ../../Cargo.toml ../../Cargo.lock -path ../configurator/target -prune -o -type f -newer "$app" -print -quit) ]]; then :
elif ! ../../tools/build.sh 30 "configurator build for test-setup-ime" pc/configurator/build.sh > /dev/null 2> "$out/test-setup-ime-configurator-build.log"; then
  echo "preflight: the SebType Configurator does not build (see $out/test-setup-ime-configurator-build.log)"; exit 1
fi
# shellcheck source=../../linux/versions.sh
source ../../linux/versions.sh
own=$out/own-builds
sebtype_unpack "$own" || { echo "preflight: linux/build.sh failed"; exit 1; }
sebtype_rpm=$(sebtype_rpm "$(sebtype_key)")

check shellcheck uvx --from shellcheck-py shellcheck -x setup-ime.sh test-setup-ime.sh test-removal.sh test-upgrade.sh test-game-keys.sh perf.sh \
  ../../linux/build.sh ../../linux/build-installer.sh ../../linux/test-rpms.sh

icon_case() { ! git ls-files ../icons | tr '[:upper:]' '[:lower:]' | sort | uniq -d | grep .; }
check icon-names-differ-beyond-case icon_case

rpm_standalone() {
  [[ -x "$own/usr/bin/sebtype-im" ]] &&
    [[ -s "$own/usr/share/applications/dev.sebb.SebType.desktop" ]] &&
    cmp ../../windows/data/sebtype-logo.png "$own/usr/share/sebtype/picnic-pig.png" &&
    [[ $(head -c 4 "$own/usr/share/sebtype/zh.dict") == SBZH ]] &&
    [[ $(head -c 4 "$own/usr/share/sebtype/wb86.dict") == SBWB ]] &&
    [[ $(head -c 4 "$own/usr/share/sebtype/ja.dict") == SBJA ]] &&
    [[ $(head -c 4 "$own/usr/share/sebtype/chinese.sblm") == SBLM ]] &&
    [[ $(head -c 4 "$own/usr/share/sebtype/japanese.sblm") == SBLM ]] &&
    [[ ! -e "$own/usr/lib64/fcitx5" && ! -e "$own/usr/share/fcitx5" && ! -e "$own/usr/lib64/sebtype/libsebtype-mozc.so" ]]
}
check rpm-has-standalone-files rpm_standalone

rpm_icons() {
  local p n
  for p in ../icons/*/*.png; do
    cmp "$p" "$own/usr/share/sebtype/tray/${p#../icons/}" || return 1
  done
  for p in 16:16x16 22:22x22 24:24x24 32:32x32 48:48x48 64:64x64 32:16x16@2 44:22x22@2 48:24x24@2 64:32x32@2 \
    scalable:scalable; do
    for n in en zh zh-a zh-caps py wb wb-a wb-caps hira kata ja-a ja-caps zh-wait zh-off py-wait py-off wb-wait wb-off hira-wait hira-off; do
      [[ ${p%%:*} == scalable ]] && n=$n.svg || n=$n.png
      cmp "../icons/${p%%:*}/$n" "$own/usr/share/icons/hicolor/${p#*:}/status/sebtype-$n" || return 1
    done
  done
}
check rpm-has-tray-icons rpm_icons

live_dry() {
  local before after
  before=$(find ~/.config/kwinrc ~/.config/kdeglobals ~/.config/environment.d ~/.config/autostart ~/.local/share/applications ~/.local/share/flatpak/overrides \
    ~/.local/share/icons/SebType ~/.local/share/sebtype -type f -exec md5sum {} + 2>/dev/null | sort)
  timeout 60 ./setup-ime.sh --dry-run >/dev/null || return 1
  after=$(find ~/.config/kwinrc ~/.config/kdeglobals ~/.config/environment.d ~/.config/autostart ~/.local/share/applications ~/.local/share/flatpak/overrides \
    ~/.local/share/icons/SebType ~/.local/share/sebtype -type f -exec md5sum {} + 2>/dev/null | sort)
  [[ $before == "$after" ]]
}
if command -v rpm >/dev/null 2>&1; then
  check live-dry-run live_dry
else
  result SKIP live-dry-run "no rpm on host"
fi

# Fake fresh account with stubbed rpm, sudo, systemctl, flatpak, ps, kreadconfig6/kwriteconfig6, qdbus6, busctl.
fake=$(mktemp -d "$out/setup-ime-fake.XXXX")
trap '[[ -n ${deleted_proc-} ]] && kill "$deleted_proc" 2>/dev/null; [[ -n ${plasma_proc-} ]] && kill "$plasma_proc" 2>/dev/null; stop_sandbox "$fake" >&2; rm -rf "$fake"' EXIT
trap 'exit 143' TERM
mkdir -p "$fake"/{bin,home/.config,home/.local/share/applications,home/.local/share/flatpak/overrides,xdg,sysroot}
stub() { printf '#!/usr/bin/env bash\n%s\n' "$2" > "$fake/bin/$1"; chmod +x "$fake/bin/$1"; }

# Use real kreadconfig6/kwriteconfig6 when present, else lightweight Python INI equivalents so this test
# works cleanly on non-KDE Linux hosts as well as KDE Plasma 6.
if command -v kreadconfig6 >/dev/null 2>&1 && command -v kwriteconfig6 >/dev/null 2>&1; then
  stub kreadconfig6 'exec '"$(command -v kreadconfig6)"' "$@"'
  stub kwriteconfig6 '[[ -e $FAKE/kwrite-fails && ${*: -1} == /usr/share/applications/dev.sebb.SebType.desktop ]] && exit 1
exec '"$(command -v kwriteconfig6)"' "$@"'
else
  stub kreadconfig6 'python3 - "$@" <<'\''PY'\''
import os, sys
args = sys.argv[1:]
f = g = k = ""
i = 0
while i < len(args):
    if args[i] == "--file": f = args[i+1]; i += 2
    elif args[i] == "--group": g = args[i+1]; i += 2
    elif args[i] == "--key": k = args[i+1]; i += 2
    else: i += 1
path = f if os.path.isabs(f) else os.path.join(os.environ.get("XDG_CONFIG_HOME", os.path.expanduser("~/.config")), f)
if not os.path.isfile(path):
    sys.exit(0)
sec = ""
for raw in open(path, encoding="utf-8"):
    s = raw.strip()
    if s.startswith("[") and s.endswith("]"):
        sec = s[1:-1]
    elif sec == g and "=" in s:
        kk, vv = s.split("=", 1)
        if kk.strip() == k:
            print(vv.strip())
            sys.exit(0)
PY'
  stub kwriteconfig6 '[[ -e $FAKE/kwrite-fails && ${*: -1} == /usr/share/applications/dev.sebb.SebType.desktop ]] && exit 1
python3 - "$@" <<'\''PY'\''
import os, sys
args = sys.argv[1:]
f = g = k = ""
delete = False
val = None
i = 0
while i < len(args):
    if args[i] == "--notify": i += 1
    elif args[i] == "--delete": delete = True; i += 1
    elif args[i] == "--file": f = args[i+1]; i += 2
    elif args[i] == "--group": g = args[i+1]; i += 2
    elif args[i] == "--key": k = args[i+1]; i += 2
    else: val = args[i]; i += 1
path = f if os.path.isabs(f) else os.path.join(os.environ.get("XDG_CONFIG_HOME", os.path.expanduser("~/.config")), f)
os.makedirs(os.path.dirname(path), exist_ok=True)
lines = open(path, encoding="utf-8").read().splitlines() if os.path.isfile(path) else []
out, sec, done, in_g = [], "", False, False
for raw in lines:
    s = raw.strip()
    if s.startswith("[") and s.endswith("]"):
        if in_g and not done and not delete:
            out.append(f"{k}={val}")
            done = True
        sec = s[1:-1]
        in_g = (sec == g)
        out.append(raw)
    elif in_g and "=" in s and s.split("=", 1)[0].strip() == k:
        done = True
        if not delete:
            out.append(f"{k}={val}")
    else:
        out.append(raw)
if not done and not delete:
    if not in_g:
        if out and out[-1] != "": out.append("")
        out.append(f"[{g}]")
    out.append(f"{k}={val}")
open(path, "w", encoding="utf-8").write("\n".join(out) + ("\n" if out else ""))
PY'
fi

stub rpm 'p=${*: -1}; [[ $p == sebtype || $p == fcitx5-autostart || -f $FAKE/$p ]] || exit 0
[[ -s $FAKE/$p ]] || { [[ $* == *--quiet* ]] || echo "package $p is not installed"; exit 1; }; [[ $2 == --qf ]] && cat "$FAKE/$p"; true'
stub sudo "echo \"sudo \$*\" >> \"\$FAKE/sudo.log\"
case \"\$*\" in
  'dnf install -y '*/sebtype-$SEBTYPE_VERSION-*) echo -n '$SEBTYPE_VERSION-$SEBTYPE_RPM_RELEASE' > \"\$FAKE/sebtype\" ;;
  'dnf distro-sync -y librime'*) for p in \"\${@:4}\"; do echo -n '1.16.1-2.fc44' > \"\$FAKE/\$p\"; done ;;
  'dnf remove -y fcitx5-autostart') rm -f \"\$FAKE/fcitx5-autostart\" ;;
esac"
stub systemctl 'echo "systemctl $*" >> "$FAKE/systemctl.log"
case " $* " in
  *" unset-environment "*)
    python3 - "$FAKE/session-env" "$@" <<'\''PY'\''
import os, sys
path = sys.argv[1]
args = sys.argv[2:]
idx = args.index("unset-environment") + 1
drop = set(args[idx:])
if os.path.isfile(path):
    lines = [l for l in open(path, encoding="utf-8") if l.split("=", 1)[0].strip() not in drop]
    if lines:
        open(path, "w", encoding="utf-8").writelines(lines)
    else:
        os.remove(path)
PY
    ;;
  *" set-environment "*)
    python3 - "$FAKE/session-env" "$@" <<'\''PY'\''
import os, sys
path = sys.argv[1]
args = sys.argv[2:]
idx = args.index("set-environment") + 1
env = {}
if os.path.isfile(path):
    for l in open(path, encoding="utf-8"):
        l = l.rstrip("\n")
        if "=" in l:
            k, v = l.split("=", 1)
            env[k] = v
for kv in args[idx:]:
    if "=" in kv:
        k, v = kv.split("=", 1)
        env[k] = v
with open(path, "w", encoding="utf-8") as f:
    for k, v in env.items():
        f.write(f"{k}={v}\n")
PY
    ;;
  *" show-environment "*) cat "$FAKE/session-env" 2>/dev/null || true ;;
  *is-active*app-org.fcitx.Fcitx5@autostart.service*) [[ -e $FAKE/fcitx5-active ]]; exit $? ;;
  *stop*app-org.fcitx.Fcitx5@autostart.service*) rm -f "$FAKE/fcitx5-active" ;;
esac
true'
stub fcitx5-remote 'echo "fcitx5-remote $*" >> "$FAKE/fcitx5-stop.log"
[[ -e $FAKE/fcitx5-remote-fails ]] && exit 1
rm -f "$FAKE/fcitx5-running"'
stub pkill 'echo "pkill $*" >> "$FAKE/fcitx5-stop.log"
rm -f "$FAKE/fcitx5-running"'
stub flatpak 'exit 1'
stub ps 'uid=$(id -u)
case "$*" in
  *-C\ fcitx5*) [[ -e $FAKE/fcitx5-running ]] && echo "$uid 777"; exit 0 ;;
  *-C\ plasmashell*) [[ -s $FAKE/plasma-pid ]] && echo "$uid $(< "$FAKE/plasma-pid")"; exit 0 ;;
esac
[[ -e $FAKE/sebtype-down ]] && exit 0
if [[ -e $FAKE/stray-sebtype ]]; then
  case "$*" in *euid=*-C\ sebtype-im*) echo "$uid 999" ;; *"-p 999"*) echo bash ;; esac
elif [[ $(grep -s ^InputMethod= "$HOME/.config/kwinrc") == InputMethod=/usr/share/applications/dev.sebb.SebType.desktop ]]; then
  case "$*" in *euid=*-C\ sebtype-im*) echo "$uid 30" ;; *"-p 30"*) echo kwin_wayland ;; esac
fi'
stub qdbus6 'echo "qdbus $*" >> "$FAKE/qdbus.log"'
stub busctl 'case "$*" in
  *" emit "*) echo "$*" >> "$FAKE/emit.log" ;;
  *status\ org.kde.KWin*) [[ ! -e $FAKE/no-kwin ]] ;;
  *status\ dev.sebb.SebType*)
    [[ ! -e $FAKE/sebtype-down ]] &&
    [[ $(grep -s ^InputMethod= "$HOME/.config/kwinrc") == InputMethod=/usr/share/applications/dev.sebb.SebType.desktop || -e $FAKE/stray-sebtype ]] &&
    { [[ ! -e $FAKE/sebtype-pid ]] || echo "PID=$(< "$FAKE/sebtype-pid")"; } ;;
  *Quit*) echo "$*" >> "$FAKE/quit.log"; rm -f "$FAKE/stray-sebtype" ;;
  *setForeignShortcutKeys*) echo "$*" > "$FAKE/kga.log" ;;
  *shortcutKeys*) if [[ -e $FAKE/kga.log ]]; then echo "a(ai) 1 4 268435552 0 0 0"
    else echo "a(ai) 2 4 268435552 0 0 0 4 134217824 0 0 0"; fi ;;
esac'

h=$fake/home
printf '[Desktop Entry]\nName=wechat\nExec=/usr/bin/wechat %%U\n' > "$h/.local/share/applications/wechat.desktop"
printf '[Environment]\nGDK_BACKEND=x11\n' > "$h/.local/share/flatpak/overrides/com.qq.QQ"
echo 'export QT_IM_MODULE=fcitx' > "$h/.profile"
printf '[Icons]\nTheme=Fluent-dark\n' > "$h/.config/kdeglobals"

fake_run() {
  mkdir -p "$h/scratch/SebType/cache/sebtype"
  touch "$h/scratch/SebType/cache/sebtype/${sebtype_rpm##*/}"
  env -i PATH="$fake/bin:$PATH" HOME="$h" FAKE="$fake" XDG_CONFIG_HOME="$h/.config" XDG_CONFIG_DIRS="$fake/xdg" \
    XDG_DATA_HOME="$h/.local/share" SEBTYPE_SYS_ROOT="$fake/sysroot" timeout 60 ./setup-ime.sh "$@"
}

# If the Configurator binary was built inside Fedora 44 and cannot run directly on this Ubuntu host's glibc,
# let --migrate pass cleanly while still testing every shell step; on Fedora/Nobara, the real binary executes!
can_run_configurator=0
"$app" --sources >/dev/null 2>&1 && can_run_configurator=1

fresh_dry() {
  local o; o=$(fake_run --dry-run < /dev/null) || return 1; echo "$o"
  grep -q '^would: set KWin'\''s virtual keyboard to SebType' <<<"$o" &&
    grep -q '^would: write XMODIFIERS=@im=sebtype and IBUS_USE_PORTAL=1 to .*/zz-sebtype-im.conf' <<<"$o" &&
    grep -q '^would: set QT_IM_MODULE=ibus IBUS_USE_PORTAL=1 for WeChat' <<<"$o" &&
    grep -q 'QT_IM_MODULE=fcitx$' <<<"$(grep warning <<<"$o")" &&
    [[ ! -e $h/.config/kwinrc && ! -e $fake/kga.log && ! -e $h/.config/environment.d && -f $h/.local/share/flatpak/overrides/com.qq.QQ ]]
}
check fresh-dry-run-changes-nothing fresh_dry

configurator() {
  local d=$h/.local/share expect_bin=$h/.local/share/sebtype/configurator/sebtype-configurator
  [[ -x /usr/libexec/sebtype/sebtype-configurator ]] && expect_bin=/usr/libexec/sebtype/sebtype-configurator
  cmp "$app" "$d/sebtype/configurator/sebtype-configurator" &&
    grep -qx "Exec=$expect_bin" "$d/applications/sebtype-configurator.desktop" &&
    ! grep -qi 'fcitx' "$d/applications/sebtype-configurator.desktop" &&
    desktop-file-validate "$d/applications/sebtype-configurator.desktop" &&
    [[ -f $d/icons/hicolor/192x192/apps/sebtype-configurator.png ]] &&
    grep -qx "ExecStart=\"$expect_bin\" --check-updates" "$h/.config/systemd/user/sebtype-update.service" &&
    grep -qx 'OnCalendar=daily' "$h/.config/systemd/user/sebtype-update.timer"
}

fresh_apply() {
  local o; o=$(echo n | fake_run) || return 1; echo "$o"
  [[ $(PATH="$fake/bin:$PATH" XDG_CONFIG_HOME="$h/.config" kreadconfig6 --file kwinrc --group Wayland --key InputMethod) == \
    /usr/share/applications/dev.sebb.SebType.desktop ]] &&
    [[ -f $h/.local/share/sebtype/backup/kwin-im.txt ]] &&
    grep -qx 'XMODIFIERS=@im=sebtype' "$h/.config/environment.d/zz-sebtype-im.conf" &&
    grep -qx 'IBUS_USE_PORTAL=1' "$h/.config/environment.d/zz-sebtype-im.conf" &&
    [[ ! -e $h/.config/environment.d/90-sebtype-im.conf ]] &&
    grep -qx 'systemctl --user set-environment XMODIFIERS=@im=sebtype IBUS_USE_PORTAL=1' "$fake/systemctl.log" &&
    grep -q '^Exec=env QT_IM_MODULE=ibus IBUS_USE_PORTAL=1 /usr/bin/wechat' "$h/.local/share/applications/wechat.desktop" &&
    [[ ! -e $h/.local/share/flatpak/overrides/com.qq.QQ ]] &&
    ls "$h"/.local/share/sebtype/backup/*/com.qq.QQ "$h"/.local/share/sebtype/backup/*/wechat.desktop &&
    [[ ! -e $fake/sudo.log ]] &&
    grep -q 'setForeignShortcutKeys asa(ai) 4 kwin .* 1 4 268435552 0 0 0$' "$fake/kga.log" &&
    configurator
}
check fresh-apply fresh_apply

idempotent_rerun() {
  # Mark sebtype package as installed so checkout step doesn't prompt again.
  echo -n "$SEBTYPE_VERSION-$SEBTYPE_RPM_RELEASE" > "$fake/sebtype"
  local o; o=$(fake_run < /dev/null) || return 1; echo "$o"
  grep -q '^done: 0 change(s),' <<<"$o"
}
check idempotent-rerun idempotent_rerun

# Upgrade from 0.4.x: KWin had Fcitx5, 90-sebtype-im.conf had @im=fcitx, wechat launcher & autostart had
# QT_IM_MODULE=fcitx, notificationitem.conf & sebtype-picnic & profile Name=sebtype existed.
upgrade_04x() {
  local u=$fake/home-04x o
  mkdir -p "$u/.config/fcitx5/conf" "$u/.config/environment.d" "$u/.config/autostart" \
    "$u/.local/share/fcitx5/addon" "$u/.local/share/fcitx5/themes/sebtype-picnic" \
    "$u/.local/share/applications"
  printf '[Wayland]\nInputMethod=/usr/share/applications/org.fcitx.Fcitx5.desktop\n' > "$u/.config/kwinrc"
  printf 'XMODIFIERS=@im=fcitx\n' > "$u/.config/environment.d/90-sebtype-im.conf"
  printf '[Desktop Entry]\nName=WeChat\nExec=env QT_IM_MODULE=fcitx /usr/bin/wechat %%U\n' > "$u/.local/share/applications/wechat.desktop"
  printf '[Desktop Entry]\nName=WeChat\nExec=env QT_IM_MODULE=fcitx QT_ACCESSIBILITY=1 QT_LINUX_ACCESSIBILITY_ALWAYS_ON=1 /usr/bin/wechat %%U\n' > "$u/.config/autostart/wechat.desktop"
  printf 'Vertical Candidate List=True\nFont="Noto Sans 16"\nTheme=sebtype-picnic\n' > "$u/.config/fcitx5/conf/classicui.conf"
  printf '[Addon]\nName=SebType Tray\nLibrary=sebtype\n' > "$u/.local/share/fcitx5/addon/notificationitem.conf"
  printf '[Metadata]\nName=SebType Picnic\n' > "$u/.local/share/fcitx5/themes/sebtype-picnic/theme.conf"
  printf '[Groups/0]\nName=Default\nDefault Layout=us\nDefaultIM=sebtype\n\n[Groups/0/Items/0]\nName=sebtype\nLayout=\n\n[GroupOrder]\n0=Default\n' > "$u/.config/fcitx5/profile"
  echo 'XMODIFIERS=@im=fcitx' > "$fake/session-env"
  o=$(HOME="$u" XDG_CONFIG_HOME="$u/.config" XDG_DATA_HOME="$u/.local/share" \
    env -i PATH="$fake/bin:$PATH" HOME="$u" FAKE="$fake" XDG_CONFIG_HOME="$u/.config" XDG_CONFIG_DIRS="$fake/xdg" \
    XDG_DATA_HOME="$u/.local/share" SEBTYPE_SYS_ROOT="$fake/sysroot" timeout 60 ./setup-ime.sh < /dev/null) || return 1
  echo "$o"
  [[ $(PATH="$fake/bin:$PATH" XDG_CONFIG_HOME="$u/.config" kreadconfig6 --file kwinrc --group Wayland --key InputMethod) == \
    /usr/share/applications/dev.sebb.SebType.desktop ]] &&
    [[ $(cat "$u/.local/share/sebtype/backup/kwin-im.txt") == /usr/share/applications/org.fcitx.Fcitx5.desktop ]] &&
    grep -qx 'XMODIFIERS=@im=sebtype' "$u/.config/environment.d/zz-sebtype-im.conf" &&
    grep -qx 'IBUS_USE_PORTAL=1' "$u/.config/environment.d/zz-sebtype-im.conf" &&
    [[ ! -e $u/.config/environment.d/90-sebtype-im.conf ]] &&
    ls "$u"/.local/share/sebtype/backup/*/90-sebtype-im.conf &&
    grep -qx 'Exec=env QT_IM_MODULE=ibus IBUS_USE_PORTAL=1 /usr/bin/wechat %U' "$u/.local/share/applications/wechat.desktop" &&
    ! grep -q 'QT_IM_MODULE=fcitx' "$u/.local/share/applications/wechat.desktop" &&
    grep -qx 'Exec=env QT_IM_MODULE=ibus IBUS_USE_PORTAL=1 QT_ACCESSIBILITY=1 QT_LINUX_ACCESSIBILITY_ALWAYS_ON=1 /usr/bin/wechat %U' "$u/.config/autostart/wechat.desktop" &&
    ! grep -q 'QT_IM_MODULE=fcitx' "$u/.config/autostart/wechat.desktop" &&
    ls "$u"/.local/share/sebtype/backup/*/wechat.desktop "$u"/.local/share/sebtype/backup/*/autostart-wechat.desktop &&
    grep -q 'warning: this session had XMODIFIERS=@im=fcitx; log out and in again .*QQ and WeChat' <<<"$o" &&
    [[ ! -e $u/.local/share/fcitx5/addon/notificationitem.conf ]] &&
    [[ ! -e $u/.local/share/fcitx5/themes/sebtype-picnic ]] &&
    ! grep -qx 'Name=sebtype' "$u/.config/fcitx5/profile" &&
    grep -qx 'Name=keyboard-us' "$u/.config/fcitx5/profile" || return 1
  if ((can_run_configurator)); then
    grep -qx 'Picnic=1' "$u/.config/sebtype/sebtype.conf" &&
      grep -qx 'FontSize=16' "$u/.config/sebtype/sebtype.conf" &&
      grep -qx 'Vertical=1' "$u/.config/sebtype/sebtype.conf" || return 1
  fi
  # Re-running after migration (with @im=sebtype and IBUS_USE_PORTAL=1 in the session) is idempotent and emits no relogin warning.
  printf 'XMODIFIERS=@im=sebtype\nIBUS_USE_PORTAL=1\n' > "$fake/session-env"
  o=$(env -i PATH="$fake/bin:$PATH" HOME="$u" FAKE="$fake" XDG_CONFIG_HOME="$u/.config" XDG_CONFIG_DIRS="$fake/xdg" \
    XDG_DATA_HOME="$u/.local/share" SEBTYPE_SYS_ROOT="$fake/sysroot" timeout 60 ./setup-ime.sh < /dev/null) || return 1
  grep -q '^done: 0 change(s),' <<<"$o" && ! grep -q 'this session had XMODIFIERS=' <<<"$o" &&
    ! grep -q 'IBUS_USE_PORTAL=1' <<<"$o" || return 1
  # --undo-all reverts launcher, autostart, and migrated 90-sebtype-im.conf cleanly and removes zz-sebtype-im.conf.
  o=$(env -i PATH="$fake/bin:$PATH" HOME="$u" FAKE="$fake" XDG_CONFIG_HOME="$u/.config" XDG_CONFIG_DIRS="$fake/xdg" \
    XDG_DATA_HOME="$u/.local/share" SEBTYPE_SYS_ROOT="$fake/sysroot" timeout 60 ./setup-ime.sh --undo-all < /dev/null) || return 1
  grep -qx 'Exec=env QT_IM_MODULE=fcitx /usr/bin/wechat %U' "$u/.local/share/applications/wechat.desktop" &&
    grep -qx 'Exec=env QT_IM_MODULE=fcitx QT_ACCESSIBILITY=1 QT_LINUX_ACCESSIBILITY_ALWAYS_ON=1 /usr/bin/wechat %U' "$u/.config/autostart/wechat.desktop" &&
    [[ ! -e $u/.config/environment.d/zz-sebtype-im.conf ]] &&
    grep -qx 'XMODIFIERS=@im=fcitx' "$u/.config/environment.d/90-sebtype-im.conf" &&
    ! grep -q '^IBUS_USE_PORTAL=' "$fake/session-env" 2>/dev/null &&
    [[ ! -d $u/.local/share/sebtype/backup ]] || return 1
  printf 'XMODIFIERS=@im=sebtype\nIBUS_USE_PORTAL=1\n' > "$fake/session-env"
}
check upgrade-from-0.4.x upgrade_04x

# WeChat autostart: never created when absent, untouched on --undo-all if SebType did not modify it,
# preserves file permissions and symlinks cleanly across apply & --undo-all, and rewrites quoted/conflicting Exec=.
wechat_autostart_edge_cases() {
  local w=$fake/home-autostart target=$fake/external-wechat.desktop o
  mkdir -p "$w/.local/share/applications" "$w/.config/autostart"
  # 1. No autostart file -> setup-ime.sh must not create one.
  printf '[Desktop Entry]\nName=WeChat\nExec=/usr/bin/wechat %%U\n' > "$w/.local/share/applications/wechat.desktop"
  chmod 600 "$w/.local/share/applications/wechat.desktop"
  o=$(env -i PATH="$fake/bin:$PATH" HOME="$w" FAKE="$fake" XDG_CONFIG_HOME="$w/.config" XDG_CONFIG_DIRS="$fake/xdg" \
    XDG_DATA_HOME="$w/.local/share" SEBTYPE_SYS_ROOT="$fake/sysroot" timeout 60 ./setup-ime.sh < /dev/null) || return 1
  [[ ! -e $w/.config/autostart/wechat.desktop ]] || return 1
  # Existing file permissions (0600) must be preserved when modifying in place.
  [[ $(stat -c '%a' "$w/.local/share/applications/wechat.desktop") == 600 ]] || return 1
  # 2. Pre-existing autostart already configured for IBus portal -> not modified, and --undo-all leaves it intact.
  printf '[Desktop Entry]\nName=WeChat\nExec=env QT_IM_MODULE=ibus IBUS_USE_PORTAL=1 QT_ACCESSIBILITY=1 /usr/bin/wechat %%U\n' > "$w/.config/autostart/wechat.desktop"
  o=$(env -i PATH="$fake/bin:$PATH" HOME="$w" FAKE="$fake" XDG_CONFIG_HOME="$w/.config" XDG_CONFIG_DIRS="$fake/xdg" \
    XDG_DATA_HOME="$w/.local/share" SEBTYPE_SYS_ROOT="$fake/sysroot" timeout 60 ./setup-ime.sh < /dev/null) || return 1
  ! grep -q 'autostart/wechat.desktop' <<<"$o" || return 1
  o=$(env -i PATH="$fake/bin:$PATH" HOME="$w" FAKE="$fake" XDG_CONFIG_HOME="$w/.config" XDG_CONFIG_DIRS="$fake/xdg" \
    XDG_DATA_HOME="$w/.local/share" SEBTYPE_SYS_ROOT="$fake/sysroot" timeout 60 ./setup-ime.sh --undo-all < /dev/null) || return 1
  grep -qx 'Exec=env QT_IM_MODULE=ibus IBUS_USE_PORTAL=1 QT_ACCESSIBILITY=1 /usr/bin/wechat %U' "$w/.config/autostart/wechat.desktop" || return 1
  # 3. Symlinked autostart pointing to an external file -> target untouched, symlink restored on --undo-all!
  printf '[Desktop Entry]\nName=WeChat\nExec=env "QT_IM_MODULE=fcitx" IBUS_USE_PORTAL=0 QT_ACCESSIBILITY=1 /usr/bin/wechat %%U\n' > "$target"
  rm -f "$w/.config/autostart/wechat.desktop"
  ln -s "$target" "$w/.config/autostart/wechat.desktop"
  o=$(env -i PATH="$fake/bin:$PATH" HOME="$w" FAKE="$fake" XDG_CONFIG_HOME="$w/.config" XDG_CONFIG_DIRS="$fake/xdg" \
    XDG_DATA_HOME="$w/.local/share" SEBTYPE_SYS_ROOT="$fake/sysroot" timeout 60 ./setup-ime.sh < /dev/null) || return 1
  [[ ! -L $w/.config/autostart/wechat.desktop ]] &&
    grep -qx 'Exec=env QT_IM_MODULE=ibus IBUS_USE_PORTAL=1 QT_ACCESSIBILITY=1 /usr/bin/wechat %U' "$w/.config/autostart/wechat.desktop" &&
    grep -qx 'Exec=env "QT_IM_MODULE=fcitx" IBUS_USE_PORTAL=0 QT_ACCESSIBILITY=1 /usr/bin/wechat %U' "$target" || return 1
  o=$(env -i PATH="$fake/bin:$PATH" HOME="$w" FAKE="$fake" XDG_CONFIG_HOME="$w/.config" XDG_CONFIG_DIRS="$fake/xdg" \
    XDG_DATA_HOME="$w/.local/share" SEBTYPE_SYS_ROOT="$fake/sysroot" timeout 60 ./setup-ime.sh --undo-all < /dev/null) || return 1
  [[ -L $w/.config/autostart/wechat.desktop && $(readlink "$w/.config/autostart/wechat.desktop") == "$target" ]]
}
check wechat-autostart-edge-cases wechat_autostart_edge_cases

# Stale /etc/environment (and system env files) XMODIFIERS=@im=fcitx detection + live-env relogin warning (#810).
stale_env_and_fcitx_xmod_warnings() {
  local s=$fake/home-stale-env sr=$fake/sysroot-stale o
  mkdir -p "$s/.config/environment.d" "$s/.local/share" "$sr/etc/environment.d" "$sr/etc/profile.d"
  printf 'XMODIFIERS=@im=sebtype\nIBUS_USE_PORTAL=1\n' > "$s/.config/environment.d/zz-sebtype-im.conf"
  printf 'XMODIFIERS=@im=fcitx\n' > "$s/.config/environment.d/90-sebtype-im.conf"
  printf '# XMODIFIERS=@im=fcitx\nLANG=en_US.UTF-8\nXMODIFIERS=@im=fcitx\nXMODIFIERS="@im=fcitx'\''\nXMODIFIERS="@im=fcitx custom"\n' > "$sr/etc/environment"
  printf '# commented out\n# XMODIFIERS=@im=fcitx5\nXMODIFIERS=@im=sebtype\n' > "$sr/etc/environment.d/50-ok.conf"
  printf 'export XMODIFIERS="@im=fcitx5"\nXMODIFIERS=@im=fcitx some-app\nXMODIFIERS=@im=fcitx; some-app\nXMODIFIERS=@im=fcitx; export XMODIFIERS\n' > "$sr/etc/profile.d/old-ime.sh"
  printf 'XMODIFIERS=@im=sebtype\nIBUS_USE_PORTAL=1\n' > "$fake/session-env"
  # Even when zz-sebtype-im.conf and systemctl already have @im=sebtype, stale /etc/environment, /etc/profile.d,
  # and a live process XMODIFIERS=@im=fcitx must all be warned about; comments, mismatched quotes,
  # command-prefix lines (XMODIFIERS=@im=fcitx some-app), and legacy 90-sebtype-im.conf must NOT warn.
  o=$(env -i PATH="$fake/bin:$PATH" HOME="$s" FAKE="$fake" XDG_CONFIG_HOME="$s/.config" XDG_CONFIG_DIRS="$fake/xdg" \
    XDG_DATA_HOME="$s/.local/share" SEBTYPE_SYS_ROOT="$sr" XMODIFIERS='@im=fcitx' timeout 60 ./setup-ime.sh --dry-run < /dev/null) || return 1
  echo "$o"
  grep -q "warning: stale Fcitx XMODIFIERS set, remove or update it to @im=sebtype: $sr/etc/environment:3:XMODIFIERS=@im=fcitx" <<<"$o" &&
    grep -q "warning: stale Fcitx XMODIFIERS set, remove or update it to @im=sebtype: $sr/etc/profile.d/old-ime.sh:1:export XMODIFIERS=\"@im=fcitx5\"" <<<"$o" &&
    grep -q "warning: stale Fcitx XMODIFIERS set, remove or update it to @im=sebtype: $sr/etc/profile.d/old-ime.sh:4:XMODIFIERS=@im=fcitx; export XMODIFIERS" <<<"$o" &&
    ! grep -q '90-sebtype-im.conf.*stale Fcitx' <<<"$o" &&
    ! grep -q 'stale Fcitx.*90-sebtype-im.conf' <<<"$o" &&
    ! grep -q '50-ok.conf' <<<"$o" &&
    ! grep -q 'etc/environment:1:' <<<"$o" &&
    ! grep -q 'etc/environment:4:' <<<"$o" &&
    ! grep -q 'etc/environment:5:' <<<"$o" &&
    ! grep -q 'some-app' <<<"$o" &&
    grep -q 'warning: this session had XMODIFIERS=@im=fcitx; remove the stale line(s) above, then log out and in again .*QQ and WeChat' <<<"$o"
}
check stale-env-and-fcitx-xmod-warnings stale_env_and_fcitx_xmod_warnings

# Mask /etc/xdg/autostart/org.fcitx.Fcitx5.desktop and stop running Fcitx5 cleanly (#813).
fcitx5_autostart_mask_and_stop() {
  local f=$fake/home-fcitx-mask sr=$fake/sysroot-fcitx o prev_target=$fake/user-fcitx5.desktop
  mkdir -p "$f/.config/autostart" "$f/.local/share" "$sr/etc/xdg/autostart"
  printf '[Desktop Entry]\nType=Application\nName=Fcitx 5\nExec=/usr/bin/fcitx5\n' > "$sr/etc/xdg/autostart/org.fcitx.Fcitx5.desktop"
  touch "$fake/fcitx5-active" "$fake/fcitx5-running"
  : > "$fake/systemctl.log"
  : > "$fake/fcitx5-stop.log"
  # 1. Dry-run reports masking and stopping without modifying disk or stopping Fcitx5.
  o=$(env -i PATH="$fake/bin:$PATH" HOME="$f" FAKE="$fake" XDG_CONFIG_HOME="$f/.config" XDG_CONFIG_DIRS="$fake/xdg" \
    XDG_DATA_HOME="$f/.local/share" SEBTYPE_SYS_ROOT="$sr" timeout 60 ./setup-ime.sh --dry-run < /dev/null) || return 1
  echo "$o"
  grep -q "^would: mask system Fcitx5 autostart in $f/.config/autostart/org.fcitx.Fcitx5.desktop$" <<<"$o" &&
    grep -q "^would: stop running Fcitx5 so it doesn't compete with SebType$" <<<"$o" &&
    [[ ! -e $f/.config/autostart/org.fcitx.Fcitx5.desktop && -e $fake/fcitx5-active && -e $fake/fcitx5-running ]] || return 1
  # 2. Apply creates mask (valid desktop entry), stops systemd unit & fcitx5 process.
  o=$(env -i PATH="$fake/bin:$PATH" HOME="$f" FAKE="$fake" XDG_CONFIG_HOME="$f/.config" XDG_CONFIG_DIRS="$fake/xdg" \
    XDG_DATA_HOME="$f/.local/share" SEBTYPE_SYS_ROOT="$sr" timeout 60 ./setup-ime.sh < /dev/null) || return 1
  echo "$o"
  grep -qx 'Hidden=true' "$f/.config/autostart/org.fcitx.Fcitx5.desktop" &&
    grep -qx 'X-SebType-Managed=true' "$f/.config/autostart/org.fcitx.Fcitx5.desktop" &&
    desktop-file-validate "$f/.config/autostart/org.fcitx.Fcitx5.desktop" &&
    grep -qx 'systemctl --user stop app-org.fcitx.Fcitx5@autostart.service' "$fake/systemctl.log" &&
    grep -qx 'fcitx5-remote -e' "$fake/fcitx5-stop.log" &&
    [[ ! -e $fake/fcitx5-active && ! -e $fake/fcitx5-running ]] || return 1
  # 3. Re-run is idempotent (no mask or stop change).
  o=$(env -i PATH="$fake/bin:$PATH" HOME="$f" FAKE="$fake" XDG_CONFIG_HOME="$f/.config" XDG_CONFIG_DIRS="$fake/xdg" \
    XDG_DATA_HOME="$f/.local/share" SEBTYPE_SYS_ROOT="$sr" timeout 60 ./setup-ime.sh < /dev/null) || return 1
  grep -q '^done: 0 change(s),' <<<"$o" || return 1
  # 4. --undo-all removes SebType-created mask cleanly.
  o=$(env -i PATH="$fake/bin:$PATH" HOME="$f" FAKE="$fake" XDG_CONFIG_HOME="$f/.config" XDG_CONFIG_DIRS="$fake/xdg" \
    XDG_DATA_HOME="$f/.local/share" SEBTYPE_SYS_ROOT="$sr" timeout 60 ./setup-ime.sh --undo-all < /dev/null) || return 1
  [[ ! -e $f/.config/autostart/org.fcitx.Fcitx5.desktop && ! -L $f/.config/autostart/org.fcitx.Fcitx5.desktop ]] || return 1
  # 5. Pre-existing user symlink at autostart/org.fcitx.Fcitx5.desktop is backed up & restored (as symlink!) on --undo-all,
  #    and pkill fallback works when fcitx5-remote fails.
  printf '[Desktop Entry]\nType=Application\nName=Fcitx 5 Custom\nExec=/usr/bin/fcitx5 --verbose\n' > "$prev_target"
  ln -s "$prev_target" "$f/.config/autostart/org.fcitx.Fcitx5.desktop"
  touch "$fake/fcitx5-running" "$fake/fcitx5-remote-fails"
  : > "$fake/fcitx5-stop.log"
  o=$(env -i PATH="$fake/bin:$PATH" HOME="$f" FAKE="$fake" XDG_CONFIG_HOME="$f/.config" XDG_CONFIG_DIRS="$fake/xdg" \
    XDG_DATA_HOME="$f/.local/share" SEBTYPE_SYS_ROOT="$sr" timeout 60 ./setup-ime.sh < /dev/null) || return 1
  rm -f "$fake/fcitx5-remote-fails"
  [[ ! -L $f/.config/autostart/org.fcitx.Fcitx5.desktop ]] &&
    grep -qx 'Hidden=true' "$f/.config/autostart/org.fcitx.Fcitx5.desktop" &&
    ! grep -qx 'X-SebType-Managed=true' "$f/.config/autostart/org.fcitx.Fcitx5.desktop" &&
    grep -q 'pkill -u .* -x fcitx5' "$fake/fcitx5-stop.log" &&
    [[ ! -e $fake/fcitx5-running ]] || return 1
  o=$(env -i PATH="$fake/bin:$PATH" HOME="$f" FAKE="$fake" XDG_CONFIG_HOME="$f/.config" XDG_CONFIG_DIRS="$fake/xdg" \
    XDG_DATA_HOME="$f/.local/share" SEBTYPE_SYS_ROOT="$sr" timeout 60 ./setup-ime.sh --undo-all < /dev/null) || return 1
  [[ -L $f/.config/autostart/org.fcitx.Fcitx5.desktop && $(readlink "$f/.config/autostart/org.fcitx.Fcitx5.desktop") == "$prev_target" ]] || return 1
  # 6. Pre-existing user Hidden=true override is neither modified nor removed on --undo-all.
  rm -f "$f/.config/autostart/org.fcitx.Fcitx5.desktop"
  printf '[Desktop Entry]\nType=Application\nName=My Mask\nHidden=true\n' > "$f/.config/autostart/org.fcitx.Fcitx5.desktop"
  o=$(env -i PATH="$fake/bin:$PATH" HOME="$f" FAKE="$fake" XDG_CONFIG_HOME="$f/.config" XDG_CONFIG_DIRS="$fake/xdg" \
    XDG_DATA_HOME="$f/.local/share" SEBTYPE_SYS_ROOT="$sr" timeout 60 ./setup-ime.sh < /dev/null) || return 1
  ! grep -q 'mask system Fcitx5 autostart' <<<"$o" || return 1
  o=$(env -i PATH="$fake/bin:$PATH" HOME="$f" FAKE="$fake" XDG_CONFIG_HOME="$f/.config" XDG_CONFIG_DIRS="$fake/xdg" \
    XDG_DATA_HOME="$f/.local/share" SEBTYPE_SYS_ROOT="$sr" timeout 60 ./setup-ime.sh --undo-all < /dev/null) || return 1
  grep -qx 'Name=My Mask' "$f/.config/autostart/org.fcitx.Fcitx5.desktop" &&
    printf 'XMODIFIERS=@im=sebtype\nIBUS_USE_PORTAL=1\n' > "$fake/session-env"
}
check fcitx5-autostart-mask-and-stop fcitx5_autostart_mask_and_stop

# Issue #817: 0.5.1 upgrade (90-sebtype-im.conf -> zz-sebtype-im.conf + IBUS_USE_PORTAL=1),
# environment.d precedence over 99-environment.conf (/etc/environment), live Plasma session warning
# when IBUS_USE_PORTAL=1 is missing, and clean --undo-all for pre-existing custom zz-sebtype-im.conf.
ibus_portal_env_precedence_and_upgrade() {
  local p=$fake/home-portal o gen=/usr/lib/systemd/user-environment-generators/30-systemd-environment-d-generator
  mkdir -p "$p/.config/environment.d" "$p/.local/share"
  printf '[Wayland]\nInputMethod=/usr/share/applications/dev.sebb.SebType.desktop\n' > "$p/.config/kwinrc"
  printf 'XMODIFIERS=@im=sebtype\n' > "$p/.config/environment.d/90-sebtype-im.conf"
  printf 'XMODIFIERS=@im=sebtype\n' > "$fake/session-env"
  # Simulate a running Plasma session from 0.5.1 that has XMODIFIERS=@im=sebtype but lacks IBUS_USE_PORTAL=1.
  env -i XMODIFIERS=@im=sebtype python3 -c 'import time; time.sleep(600)' & plasma_proc=$!
  echo "$plasma_proc" > "$fake/plasma-pid"
  sleep 0.1

  # 1. Dry-run reports migrating to zz-sebtype-im.conf and removing 90-sebtype-im.conf without modifying files.
  o=$(env -i PATH="$fake/bin:$PATH" HOME="$p" FAKE="$fake" XDG_CONFIG_HOME="$p/.config" XDG_CONFIG_DIRS="$fake/xdg" \
    XDG_DATA_HOME="$p/.local/share" SEBTYPE_SYS_ROOT="$fake/sysroot" timeout 60 ./setup-ime.sh --dry-run < /dev/null) || return 1
  echo "$o"
  grep -q '^would: write XMODIFIERS=@im=sebtype and IBUS_USE_PORTAL=1 to .*/zz-sebtype-im.conf' <<<"$o" &&
    grep -q '^would: remove legacy .*/90-sebtype-im.conf' <<<"$o" &&
    [[ -f $p/.config/environment.d/90-sebtype-im.conf && ! -e $p/.config/environment.d/zz-sebtype-im.conf ]] || return 1

  # 2. Apply migrates 90-sebtype-im.conf -> zz-sebtype-im.conf (without backing up SebType's own 0.5.1
  #    XMODIFIERS=@im=sebtype drop-in), sets both env vars in systemctl, and warns because Plasma lacks IBUS_USE_PORTAL=1.
  o=$(env -i PATH="$fake/bin:$PATH" HOME="$p" FAKE="$fake" XDG_CONFIG_HOME="$p/.config" XDG_CONFIG_DIRS="$fake/xdg" \
    XDG_DATA_HOME="$p/.local/share" SEBTYPE_SYS_ROOT="$fake/sysroot" timeout 60 ./setup-ime.sh < /dev/null) || return 1
  echo "$o"
  grep -qx 'XMODIFIERS=@im=sebtype' "$p/.config/environment.d/zz-sebtype-im.conf" &&
    grep -qx 'IBUS_USE_PORTAL=1' "$p/.config/environment.d/zz-sebtype-im.conf" &&
    [[ ! -e $p/.config/environment.d/90-sebtype-im.conf ]] &&
    ! compgen -G "$p/.local/share/sebtype/backup/*/90-sebtype-im.conf" >/dev/null &&
    grep -qx 'XMODIFIERS=@im=sebtype' "$fake/session-env" &&
    grep -qx 'IBUS_USE_PORTAL=1' "$fake/session-env" &&
    grep -q 'warning: IBUS_USE_PORTAL=1 isn'\''t in this session yet; log out and in again .*QQ' <<<"$o" || return 1

  # 3. Verify environment.d(5) precedence: zz-sebtype-im.conf overrides 99-environment.conf (Fedora's symlink to /etc/environment).
  printf 'XMODIFIERS=@im=fcitx\n' > "$p/.config/environment.d/99-environment.conf"
  if [[ -x $gen ]]; then
    local gen_out
    gen_out=$(XDG_CONFIG_HOME="$p/.config" "$gen") || return 1
    grep -qx 'XMODIFIERS=@im=sebtype' <<<"$gen_out" &&
      grep -qx 'IBUS_USE_PORTAL=1' <<<"$gen_out" || return 1
  else
    [[ $(LC_ALL=C printf '%s\n' 99-environment.conf zz-sebtype-im.conf | sort | tail -n 1) == zz-sebtype-im.conf ]] || return 1
  fi
  rm -f "$p/.config/environment.d/99-environment.conf"

  # 4. Once Plasma has both XMODIFIERS=@im=sebtype and IBUS_USE_PORTAL=1, re-running is idempotent with no session warning.
  kill "$plasma_proc" 2>/dev/null || true; wait "$plasma_proc" 2>/dev/null || true; plasma_proc=
  env -i XMODIFIERS=@im=sebtype IBUS_USE_PORTAL=1 python3 -c 'import time; time.sleep(600)' & plasma_proc=$!
  echo "$plasma_proc" > "$fake/plasma-pid"
  sleep 0.1
  o=$(env -i PATH="$fake/bin:$PATH" HOME="$p" FAKE="$fake" XDG_CONFIG_HOME="$p/.config" XDG_CONFIG_DIRS="$fake/xdg" \
    XDG_DATA_HOME="$p/.local/share" SEBTYPE_SYS_ROOT="$fake/sysroot" timeout 60 ./setup-ime.sh < /dev/null) || return 1
  grep -q '^done: 0 change(s),' <<<"$o" && ! grep -q 'IBUS_USE_PORTAL=1' <<<"$o" || return 1
  kill "$plasma_proc" 2>/dev/null || true; wait "$plasma_proc" 2>/dev/null || true; plasma_proc=
  rm -f "$fake/plasma-pid"

  # 4b. --undo-all on a 0.5.1 upgrader removes zz-sebtype-im.conf without restoring SebType's own 0.5.1 90-sebtype-im.conf.
  env -i PATH="$fake/bin:$PATH" HOME="$p" FAKE="$fake" XDG_CONFIG_HOME="$p/.config" XDG_CONFIG_DIRS="$fake/xdg" \
    XDG_DATA_HOME="$p/.local/share" SEBTYPE_SYS_ROOT="$fake/sysroot" timeout 60 ./setup-ime.sh --undo-all < /dev/null >/dev/null || return 1
  [[ ! -e $p/.config/environment.d/zz-sebtype-im.conf && ! -e $p/.config/environment.d/90-sebtype-im.conf && ! -e $fake/session-env ]] || return 1

  # 5. Pre-existing custom zz-sebtype-im.conf modified by setup is backed up and restored on --undo-all, preserving user's IBUS_USE_PORTAL=1.
  local c=$fake/home-custom-zz
  mkdir -p "$c/.config/environment.d" "$c/.local/share"
  printf 'CUSTOM_VAR=1\nIBUS_USE_PORTAL=1\n' > "$c/.config/environment.d/zz-sebtype-im.conf"
  printf 'XMODIFIERS=@im=sebtype\nIBUS_USE_PORTAL=1\n' > "$fake/session-env"
  env -i PATH="$fake/bin:$PATH" HOME="$c" FAKE="$fake" XDG_CONFIG_HOME="$c/.config" XDG_CONFIG_DIRS="$fake/xdg" \
    XDG_DATA_HOME="$c/.local/share" SEBTYPE_SYS_ROOT="$fake/sysroot" timeout 60 ./setup-ime.sh < /dev/null >/dev/null || return 1
  grep -qx 'XMODIFIERS=@im=sebtype' "$c/.config/environment.d/zz-sebtype-im.conf" &&
    grep -qx 'IBUS_USE_PORTAL=1' "$c/.config/environment.d/zz-sebtype-im.conf" &&
    ! grep -qx '# Managed by SebType' "$c/.config/environment.d/zz-sebtype-im.conf" || return 1
  env -i PATH="$fake/bin:$PATH" HOME="$c" FAKE="$fake" XDG_CONFIG_HOME="$c/.config" XDG_CONFIG_DIRS="$fake/xdg" \
    XDG_DATA_HOME="$c/.local/share" SEBTYPE_SYS_ROOT="$fake/sysroot" timeout 60 ./setup-ime.sh --undo-all < /dev/null >/dev/null || return 1
  grep -qx 'CUSTOM_VAR=1' "$c/.config/environment.d/zz-sebtype-im.conf" &&
    grep -qx 'IBUS_USE_PORTAL=1' "$c/.config/environment.d/zz-sebtype-im.conf" &&
    ! grep -q '^XMODIFIERS=' "$fake/session-env" 2>/dev/null &&
    grep -qx 'IBUS_USE_PORTAL=1' "$fake/session-env" || return 1

  # 6. Pre-existing unmarked custom zz-sebtype-im.conf that already has both vars is left untouched by setup and --undo-all.
  local k=$fake/home-custom-zz-untouched
  mkdir -p "$k/.config/environment.d" "$k/.local/share"
  printf 'CUSTOM_VAR=1\nXMODIFIERS=@im=sebtype\nIBUS_USE_PORTAL=1\n' > "$k/.config/environment.d/zz-sebtype-im.conf"
  printf 'XMODIFIERS=@im=sebtype\nIBUS_USE_PORTAL=1\n' > "$fake/session-env"
  o=$(env -i PATH="$fake/bin:$PATH" HOME="$k" FAKE="$fake" XDG_CONFIG_HOME="$k/.config" XDG_CONFIG_DIRS="$fake/xdg" \
    XDG_DATA_HOME="$k/.local/share" SEBTYPE_SYS_ROOT="$fake/sysroot" timeout 60 ./setup-ime.sh < /dev/null) || return 1
  ! grep -q 'zz-sebtype-im.conf' <<<"$o" || return 1
  env -i PATH="$fake/bin:$PATH" HOME="$k" FAKE="$fake" XDG_CONFIG_HOME="$k/.config" XDG_CONFIG_DIRS="$fake/xdg" \
    XDG_DATA_HOME="$k/.local/share" SEBTYPE_SYS_ROOT="$fake/sysroot" timeout 60 ./setup-ime.sh --undo-all < /dev/null >/dev/null || return 1
  grep -qx 'CUSTOM_VAR=1' "$k/.config/environment.d/zz-sebtype-im.conf" &&
    grep -qx 'XMODIFIERS=@im=sebtype' "$k/.config/environment.d/zz-sebtype-im.conf" &&
    grep -qx 'IBUS_USE_PORTAL=1' "$k/.config/environment.d/zz-sebtype-im.conf" &&
    grep -qx 'XMODIFIERS=@im=sebtype' "$fake/session-env" &&
    grep -qx 'IBUS_USE_PORTAL=1' "$fake/session-env"
}
check ibus-portal-env-precedence-and-upgrade ibus_portal_env_precedence_and_upgrade

# WeChat launcher: missing IBUS_USE_PORTAL=1, missing QT_IM_MODULE=ibus, quoted or conflicting values (IBUS_USE_PORTAL=0) must all be fixed idempotently.
wechat_partial_env() {
  local w=$fake/home-wechat o
  mkdir -p "$w/.local/share/applications" "$w/.config"
  # Case 1: QT_IM_MODULE=ibus already present, IBUS_USE_PORTAL=1 missing
  printf '[Desktop Entry]\nName=WeChat\nExec=env QT_IM_MODULE=ibus /usr/bin/wechat %%U\n' > "$w/.local/share/applications/wechat.desktop"
  o=$(env -i PATH="$fake/bin:$PATH" HOME="$w" FAKE="$fake" XDG_CONFIG_HOME="$w/.config" XDG_CONFIG_DIRS="$fake/xdg" \
    XDG_DATA_HOME="$w/.local/share" SEBTYPE_SYS_ROOT="$fake/sysroot" timeout 60 ./setup-ime.sh < /dev/null) || return 1
  echo "$o"
  grep -q '^Exec=env QT_IM_MODULE=ibus IBUS_USE_PORTAL=1 /usr/bin/wechat %U$' "$w/.local/share/applications/wechat.desktop" || return 1
  # Second run must not report a WeChat change again.
  o=$(env -i PATH="$fake/bin:$PATH" HOME="$w" FAKE="$fake" XDG_CONFIG_HOME="$w/.config" XDG_CONFIG_DIRS="$fake/xdg" \
    XDG_DATA_HOME="$w/.local/share" SEBTYPE_SYS_ROOT="$fake/sysroot" timeout 60 ./setup-ime.sh < /dev/null) || return 1
  ! grep -q 'WeChat' <<<"$o" || return 1
  # Case 2: IBUS_USE_PORTAL=1 already present, QT_IM_MODULE=ibus missing
  printf '[Desktop Entry]\nName=WeChat\nExec=env IBUS_USE_PORTAL=1 /usr/bin/wechat %%U\n' > "$w/.local/share/applications/wechat.desktop"
  o=$(env -i PATH="$fake/bin:$PATH" HOME="$w" FAKE="$fake" XDG_CONFIG_HOME="$w/.config" XDG_CONFIG_DIRS="$fake/xdg" \
    XDG_DATA_HOME="$w/.local/share" SEBTYPE_SYS_ROOT="$fake/sysroot" timeout 60 ./setup-ime.sh < /dev/null) || return 1
  grep -q '^Exec=env QT_IM_MODULE=ibus IBUS_USE_PORTAL=1 /usr/bin/wechat %U$' "$w/.local/share/applications/wechat.desktop" || return 1
  # Case 3: Conflicting IBUS_USE_PORTAL=0 and quoted QT_IM_MODULE="wayland" replaced cleanly without duplicates
  printf '[Desktop Entry]\nName=WeChat\nExec=env QT_IM_MODULE="wayland" "IBUS_USE_PORTAL=0" QT_ACCESSIBILITY=1 /usr/bin/wechat %%U\n' > "$w/.local/share/applications/wechat.desktop"
  o=$(env -i PATH="$fake/bin:$PATH" HOME="$w" FAKE="$fake" XDG_CONFIG_HOME="$w/.config" XDG_CONFIG_DIRS="$fake/xdg" \
    XDG_DATA_HOME="$w/.local/share" SEBTYPE_SYS_ROOT="$fake/sysroot" timeout 60 ./setup-ime.sh < /dev/null) || return 1
  grep -qx 'Exec=env QT_IM_MODULE=ibus IBUS_USE_PORTAL=1 QT_ACCESSIBILITY=1 /usr/bin/wechat %U' "$w/.local/share/applications/wechat.desktop" || return 1
  o=$(env -i PATH="$fake/bin:$PATH" HOME="$w" FAKE="$fake" XDG_CONFIG_HOME="$w/.config" XDG_CONFIG_DIRS="$fake/xdg" \
    XDG_DATA_HOME="$w/.local/share" SEBTYPE_SYS_ROOT="$fake/sysroot" timeout 60 ./setup-ime.sh < /dev/null) || return 1
  ! grep -q 'WeChat' <<<"$o" || return 1
  # Case 4: env flags (-u GTK_IM_MODULE) stay BEFORE the inserted KEY=VAL assignments (GNU env syntax)
  printf '[Desktop Entry]\nName=WeChat\nExec=env -u GTK_IM_MODULE /usr/bin/wechat %%U\n' > "$w/.local/share/applications/wechat.desktop"
  o=$(env -i PATH="$fake/bin:$PATH" HOME="$w" FAKE="$fake" XDG_CONFIG_HOME="$w/.config" XDG_CONFIG_DIRS="$fake/xdg" \
    XDG_DATA_HOME="$w/.local/share" SEBTYPE_SYS_ROOT="$fake/sysroot" timeout 60 ./setup-ime.sh < /dev/null) || return 1
  grep -qx 'Exec=env -u GTK_IM_MODULE QT_IM_MODULE=ibus IBUS_USE_PORTAL=1 /usr/bin/wechat %U' "$w/.local/share/applications/wechat.desktop" || return 1
  o=$(env -i PATH="$fake/bin:$PATH" HOME="$w" FAKE="$fake" XDG_CONFIG_HOME="$w/.config" XDG_CONFIG_DIRS="$fake/xdg" \
    XDG_DATA_HOME="$w/.local/share" SEBTYPE_SYS_ROOT="$fake/sysroot" timeout 60 ./setup-ime.sh < /dev/null) || return 1
  ! grep -q 'WeChat' <<<"$o" || return 1
  # Case 5: sh -c "..." wrapper rewrites inline QT_IM_MODULE=fcitx without dropping /usr/bin/wechat
  printf '[Desktop Entry]\nName=WeChat\nExec=sh -c "QT_IM_MODULE=fcitx /usr/bin/wechat %%U"\n' > "$w/.local/share/applications/wechat.desktop"
  o=$(env -i PATH="$fake/bin:$PATH" HOME="$w" FAKE="$fake" XDG_CONFIG_HOME="$w/.config" XDG_CONFIG_DIRS="$fake/xdg" \
    XDG_DATA_HOME="$w/.local/share" SEBTYPE_SYS_ROOT="$fake/sysroot" timeout 60 ./setup-ime.sh < /dev/null) || return 1
  grep -qx 'Exec=env QT_IM_MODULE=ibus IBUS_USE_PORTAL=1 sh -c "QT_IM_MODULE=ibus /usr/bin/wechat %U"' "$w/.local/share/applications/wechat.desktop" || return 1
  o=$(env -i PATH="$fake/bin:$PATH" HOME="$w" FAKE="$fake" XDG_CONFIG_HOME="$w/.config" XDG_CONFIG_DIRS="$fake/xdg" \
    XDG_DATA_HOME="$w/.local/share" SEBTYPE_SYS_ROOT="$fake/sysroot" timeout 60 ./setup-ime.sh < /dev/null) || return 1
  ! grep -q 'WeChat' <<<"$o" || return 1
}
check wechat-partial-env wechat_partial_env

# Leftover fcitx5-autostart detection in checkout mode (prompt/remove) and release mode (clear warning).
fcitx5_autostart_check() {
  local o rel=$fake/release-dir
  echo -n '5.1.12-1.fc44' > "$fake/fcitx5-autostart"
  # Release mode: warn with exact sudo dnf remove fcitx5-autostart command.
  mkdir -p "$rel"
  cp ./setup-ime.sh "$rel/setup-ime.sh"
  cp "$own/usr/libexec/sebtype/versions.sh" "$rel/versions.sh"
  chmod +x "$rel/setup-ime.sh"
  o=$(env -i PATH="$fake/bin:$PATH" HOME="$h" FAKE="$fake" XDG_CONFIG_HOME="$h/.config" XDG_CONFIG_DIRS="$fake/xdg" \
    XDG_DATA_HOME="$h/.local/share" SEBTYPE_SYS_ROOT="$fake/sysroot" timeout 60 "$rel/setup-ime.sh" < /dev/null) || return 1
  echo "$o"
  grep -q 'warning: fcitx5-autostart is still installed .*sudo dnf remove fcitx5-autostart' <<<"$o" || { rm -f "$fake/fcitx5-autostart"; return 1; }
  # Checkout mode: declining warns, accepting invokes sudo dnf remove -y fcitx5-autostart.
  o=$(echo n | fake_run) || { rm -f "$fake/fcitx5-autostart"; return 1; }
  grep -q 'warning: fcitx5-autostart stays installed: remove it with' <<<"$o" || { rm -f "$fake/fcitx5-autostart"; return 1; }
  : > "$fake/sudo.log"
  o=$(echo y | fake_run) || { rm -f "$fake/fcitx5-autostart"; return 1; }
  grep -qx 'sudo dnf remove -y fcitx5-autostart' "$fake/sudo.log" && [[ ! -e $fake/fcitx5-autostart ]]
}
check fcitx5-autostart-warning fcitx5_autostart_check

# Running sebtype-im whose /proc/$pid/exe is marked (deleted) triggers a clean restart under KWin.
deleted_exe_restart() {
  local o s=0
  mkdir -p "$fake/deleted-bin"
  cp "$(readlink -f "$(command -v python3)")" "$fake/deleted-bin/sebtype-im"
  "$fake/deleted-bin/sebtype-im" -c 'import time; time.sleep(1800)' & deleted_proc=$!
  sleep 0.1
  rm "$fake/deleted-bin/sebtype-im"
  echo "$deleted_proc" > "$fake/sebtype-pid"
  o=$(fake_run < /dev/null) || s=$?
  rm -f "$fake/sebtype-pid"
  kill "$deleted_proc" 2>/dev/null || true; wait "$deleted_proc" 2>/dev/null || true; deleted_proc=
  echo "$o"
  ((s == 0)) && [[ $(grep -c '^change: restart SebType under KWin$' <<<"$o") == 1 ]] || return 1
  o=$(fake_run < /dev/null) || return 1; ! grep -q '^change: restart SebType' <<<"$o"
}
check deleted-exe-restarts-under-kwin deleted_exe_restart

# Legacy ~/.local/share/icons/SebType icon theme cleanup (#278).
old_icon_theme() {
  local t=$h/.local/share/icons/SebType g=$h/.config/kdeglobals o inherits want
  for inherits in Fluent-dark '' picked; do
    rm -f "$fake/emit.log"; mkdir -p "$t/16/status"; : > "$t/16/status/sebtype-en.svg"
    { printf '[Icon Theme]\nName=SebType\n'; [[ -n $inherits ]] && printf 'Inherits=%s\n' "$inherits"; } > "$t/index.theme"
    printf '[General]\nColorScheme=BreezeDark\n\n[Icons]\nTheme=SebType\n' > "$g"
    want=$inherits
    if [[ $inherits == picked ]]; then sed -i 's/^Theme=SebType/Theme=Papirus/' "$g"; want=Papirus; fi
    o=$(fake_run < /dev/null) || return 1; echo "$o"
    grep -q '^change: remove the old SebType icon theme' <<<"$o" && [[ ! -e $t ]] &&
      [[ $(PATH="$fake/bin:$PATH" XDG_CONFIG_HOME="$h/.config" kreadconfig6 --file kdeglobals --group Icons --key Theme) == "$want" ]] &&
      grep -qx 'ColorScheme=BreezeDark' "$g" &&
      if [[ $inherits == picked ]]; then [[ ! -e $fake/emit.log ]]; else grep -q iconChanged "$fake/emit.log"; fi || return 1
    [[ -n $inherits ]] || ! grep -q '^Theme=' "$g" || return 1
    o=$(fake_run < /dev/null) && ! grep -q 'icon theme' <<<"$o" || return 1
  done
  printf '[Icons]\nTheme=Fluent-dark\n' > "$g"; rm -f "$fake/emit.log"
}
check old-icon-theme old_icon_theme

undo_configurator() {
  local d=$h/.local/share o
  : > "$fake/systemctl.log"
  o=$(fake_run --undo-configurator < /dev/null) || return 1; echo "$o"
  grep -qx 'systemctl --user stop sebtype-update.service' "$fake/systemctl.log" || { echo "the update check wasn't stopped"; return 1; }
  [[ ! -e $d/sebtype/configurator && ! -e $h/.config/systemd/user/sebtype-update.timer &&
    ! -e $d/applications/sebtype-configurator.desktop &&
    ! -e $d/icons/hicolor/192x192/apps/sebtype-configurator.png ]] &&
    o=$(fake_run --undo-configurator < /dev/null) && [[ -z $o ]] &&
    o=$(fake_run < /dev/null) && grep -q '^change: install SebType Configurator' <<<"$o" && configurator
}
check undo-configurator undo_configurator

undo_all() {
  local o
  : > "$fake/systemctl.log"
  o=$(fake_run --undo-all < /dev/null) || return 1; echo "$o"
  [[ -z $(PATH="$fake/bin:$PATH" XDG_CONFIG_HOME="$h/.config" kreadconfig6 --file kwinrc --group Wayland --key InputMethod) ]] &&
    [[ ! -e $h/.config/environment.d/zz-sebtype-im.conf && ! -e $h/.config/environment.d/90-sebtype-im.conf ]] &&
    grep -qx 'systemctl --user unset-environment XMODIFIERS IBUS_USE_PORTAL' "$fake/systemctl.log" &&
    [[ ! -e $fake/session-env ]] &&
    [[ ! -e $h/.local/share/sebtype/configurator ]] &&
    grep -q '^Exec=/usr/bin/wechat %U' "$h/.local/share/applications/wechat.desktop" &&
    ! grep -q 'QT_IM_MODULE=ibus' "$h/.local/share/applications/wechat.desktop" &&
    [[ ! -d $h/.local/share/sebtype/backup ]]
}
check undo-all undo_all

# --undo-all on a 0.4.x upgrader restores legacy Fcitx5 backups (groups.tsv, config, conf/*.conf) and only
# restores kwin-im.txt when the target .desktop file still exists on disk.
undo_all_04x_rollback() {
  local r=$fake/home-undo04x o existing_desktop=$fake/prev-im.desktop
  mkdir -p "$r/.config/fcitx5/conf" "$r/.local/share/sebtype/backup/20260101_000000"
  printf '[Desktop Entry]\nName=Prev\n' > "$existing_desktop"
  printf '[Wayland]\nInputMethod=/usr/share/applications/dev.sebb.SebType.desktop\n' > "$r/.config/kwinrc"
  # 1. Missing .desktop in kwin-im.txt must clear kwinrc rather than point at a nonexistent path.
  printf '/usr/share/applications/nonexistent-im.desktop' > "$r/.local/share/sebtype/backup/kwin-im.txt"
  printf 'Default\t0\trime\tsebtype\tkeyboard-us: rime: mozc:\n' > "$r/.local/share/sebtype/backup/groups.tsv"
  printf '[Groups/0]\nName=Default\nDefault Layout=us\nDefaultIM=keyboard-us\n\n[Groups/0/Items/0]\nName=keyboard-us\nLayout=\n\n[GroupOrder]\n0=Default\n' > "$r/.config/fcitx5/profile"
  printf '[Behavior]\nShareInputState=No\n' > "$r/.local/share/sebtype/backup/20260101_000000/config"
  printf 'TriggerKey=\n' > "$r/.config/fcitx5/config"
  printf 'TriggerKey=Control+semicolon\n' > "$r/.local/share/sebtype/backup/20260101_000000/clipboard.conf"
  printf 'TriggerKey=\n' > "$r/.config/fcitx5/conf/clipboard.conf"
  o=$(env -i PATH="$fake/bin:$PATH" HOME="$r" FAKE="$fake" XDG_CONFIG_HOME="$r/.config" XDG_CONFIG_DIRS="$fake/xdg" \
    XDG_DATA_HOME="$r/.local/share" timeout 60 ./setup-ime.sh --undo-all < /dev/null) || return 1
  echo "$o"
  [[ -z $(PATH="$fake/bin:$PATH" XDG_CONFIG_HOME="$r/.config" kreadconfig6 --file kwinrc --group Wayland --key InputMethod) ]] &&
    grep -qx 'DefaultIM=rime' "$r/.config/fcitx5/profile" &&
    grep -qx 'Name=rime' "$r/.config/fcitx5/profile" &&
    grep -qx 'Name=mozc' "$r/.config/fcitx5/profile" &&
    grep -qx 'ShareInputState=No' "$r/.config/fcitx5/config" &&
    grep -qx 'TriggerKey=Control+semicolon' "$r/.config/fcitx5/conf/clipboard.conf" &&
    [[ ! -d $r/.local/share/sebtype/backup ]] || return 1
  # 2. Existing .desktop in kwin-im.txt is restored.
  mkdir -p "$r/.local/share/sebtype/backup"
  printf '[Wayland]\nInputMethod=/usr/share/applications/dev.sebb.SebType.desktop\n' > "$r/.config/kwinrc"
  printf '%s' "$existing_desktop" > "$r/.local/share/sebtype/backup/kwin-im.txt"
  o=$(env -i PATH="$fake/bin:$PATH" HOME="$r" FAKE="$fake" XDG_CONFIG_HOME="$r/.config" XDG_CONFIG_DIRS="$fake/xdg" \
    XDG_DATA_HOME="$r/.local/share" timeout 60 ./setup-ime.sh --undo-all < /dev/null) || return 1
  [[ $(PATH="$fake/bin:$PATH" XDG_CONFIG_HOME="$r/.config" kreadconfig6 --file kwinrc --group Wayland --key InputMethod) == "$existing_desktop" ]]
}
check undo-all-04x-rollback undo_all_04x_rollback

# sebtype-tools perf-compare must skip reference rows cleanly when perf-reference/<machine>.tsv does not exist.
perf_compare_no_ref() {
  local pw=$fake/perf-work o tools_bin
  tools_bin=$(sebtype_tools_bin) || return 1
  mkdir -p "$pw"
  for run in 1 2; do
    printf 'start_rss_kb=20000\nja_rss_kb=220000\nfirst_hwm_kb=230000\nzh_keys_us=5000,6000\nja_keys_us=3000,4000\nzh_cpu_ms=40\n' > "$pw/sebtype-sebtype-$run.out"
    printf 'start_rss_kb=20000\nja_rss_kb=60000\nfirst_hwm_kb=70000\nzh_keys_us=1000,1500\nja_keys_us=3000,4000\nzh_cpu_ms=10\n' > "$pw/sebtype-sebtype-pinyin-$run.out"
  done
  o=$("$tools_bin" perf-compare "$pw" 2 ./perf-baseline.tsv "$pw/nonexistent-ref.tsv" nobara-pc abc123 100000000) || return 1
  echo "$o"
  grep -q $'^noref\t' <<<"$o" &&
    grep -q $'^model\tmodel-zh-p50\t' <<<"$o" &&
    grep -q $'^loaded\t.*\tyes$' <<<"$o"
}
check perf-compare-no-ref perf_compare_no_ref

doc_portal document-portal-kept after
! grep -q '^FAIL' "$results"

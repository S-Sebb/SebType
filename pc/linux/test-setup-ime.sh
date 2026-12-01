#!/usr/bin/env bash
# shellcheck disable=SC2016  # stub bodies are single-quoted; they expand when the stub runs
# Checks pc/linux/setup-ime.sh: ShellCheck, a read-only --dry-run on this PC, and a full run on a
# fake fresh account (stubbed packages, systemd, Fcitx5 and KWin calls) that must be idempotent.
# Changes nothing in the real session. One line per check in ~/scratch/SebType/<issue>/test-setup-ime-results.txt.
# Check names as arguments run only those (fresh-apply, which the later checks build on, always runs).
# Typing in real apps is the manual checklist in pc/linux/README.md.
set -uo pipefail
script=$(readlink -f "$0")
cd "$(dirname "$script")" || exit 1
# shellcheck source=../../tools/lib.sh
source ../../tools/lib.sh
# Its private Fcitx5 instances run on this PC: one test at a time, in the shared device queue.
[[ -n ${HOLDING-} ]] || exec env HOLDING=1 devq -w 1800 -m 10 -n "sebtype test-setup-ime ($(git branch --show-current))" \
  /tmp/agent-locks/devices/nobara-pc.lock bash "$script" "$@"

out=$TASK_OUT; mkdir -p "$out"
selected=("$@")
results=$out/test-setup-ime-results.txt; : > "$results"
result() { echo "$1 $2${3:+: $3}" | tee -a "$results"; }
check() { # name, command... (each run of setup-ime.sh has its own timeout)
  local name=$1; shift
  if ((${#selected[@]})) && [[ $name != fresh-apply && " ${selected[*]} " != *" $name "* ]]; then
    result SKIP "$name" "not selected"; return; fi
  if "$@" > "$out/test-setup-ime-$name.log" 2>&1; then result PASS "$name"
  else result FAIL "$name" "see $out/test-setup-ime-$name.log"; fi
}
# The user's Documents portal stays mounted (doc_portal, tools/lib.sh). Under the Configurator's test
# (DOC_PORTAL_CHECKED), which checks it before this run, the start check is skipped so that it can't put
# back a mount the Configurator lost.
[[ -n ${DOC_PORTAL_CHECKED-} ]] || doc_portal document-portal-before before

# Preflight
command -v uvx >/dev/null || { echo "preflight: uvx missing (used to run ShellCheck)"; exit 1; }
command -v kreadconfig6 >/dev/null || { echo "preflight: kreadconfig6 missing (KDE Plasma 6 needed)"; exit 1; }
# The fake account has no Rust: setup-ime.sh copies the Configurator built for it. Nor does it build
# SebType's Chinese data: each fake account's cache links the zip built for it. Both build in the shared
# build lock (tools/build.sh). A Configurator newer than its sources isn't rebuilt (setup-ime.sh's rule):
# a yanglab16 kde-emu session has no Rust, so there it is built on the host first (#596). The cached
# Chinese data needs no compiler.
app=../configurator/target/release/sebtype-configurator
if [[ -x $app && -z $(find ../configurator -path ../configurator/target -prune -o -type f -newer "$app" -print -quit) ]]; then :
elif ! ../../tools/build.sh 30 "configurator build for test-setup-ime" pc/configurator/build.sh > /dev/null 2> "$out/test-setup-ime-configurator-build.log"; then
  echo "preflight: the SebType Configurator does not build (see $out/test-setup-ime-configurator-build.log; in a kde-emu session, build it on the host: tools/build.sh 30 configurator pc/configurator/build.sh)"; exit 1
fi
rime_data=$(../../tools/build.sh 10 "rime data for test-setup-ime" data/rime/build.sh 2> "$out/test-setup-ime-rime-data.log") &&
  [[ -f $rime_data ]] ||
  { echo "preflight: SebType's Chinese data does not build (see $out/test-setup-ime-rime-data.log)"; exit 1; }
# SebType's input method (#190), with its librime inside (#527), built once and cached. The private Fcitx5s
# below run it without installing it (sebtype_run). SebType's librime as packages (librime.spec) serves the
# check with the release before #233, whose add-on used the installed librime.
# shellcheck source=../../linux/versions.sh
source ../../linux/versions.sh
own=$out/own-builds
sebtype_unpack "$own" || { echo "preflight: linux/build.sh failed"; exit 1; }
sebtype_rpm=$(sebtype_rpm "$(sebtype_key)")  # the RPM setup-ime.sh installs from this tree
librime_unpack "$own" || { echo "preflight: linux/build-librime.sh failed"; exit 1; }
read -ra own_fcitx <<<"$(sebtype_run "$own")"

check shellcheck uvx --from shellcheck-py shellcheck -x setup-ime.sh test-setup-ime.sh test-removal.sh test-upgrade.sh test-game-keys.sh perf.sh compare.sh \
  ../../linux/build.sh ../../linux/build-librime.sh ../../linux/build-installer.sh ../../linux/test-rpms.sh

# No two icon files differ only by case: a Windows checkout would keep one of them (#77).
icon_case() { ! git ls-files ../icons | tr '[:upper:]' '[:lower:]' | sort | uniq -d | grep .; }
check icon-names-differ-beyond-case icon_case

# Live dry run: must not touch the account, and on a set-up PC only the agreed cleanups remain (the typo
# keyboard line, #46; #92/#93's Win+Space toggle, 日本語 and English names and Japanese's menu icon; #102/#117's
# Chinese data and Alt+` keymap; #182's add-on hotkeys and the removal of Fcitx5's own settings; #190's
# input method, its Super+Space and its tray; and #666's Rime patches moving to rime_ice.custom.yaml, until setup reruns).
live_dry() {
  local before after
  before=$(find ~/.config/kwinrc ~/.config/kdeglobals ~/.config/environment.d ~/.config/fcitx5/config ~/.config/mozc/config1.db ~/.local/share/applications ~/.local/share/flatpak/overrides \
    ~/.local/share/icons/SebType ~/.local/share/sebtype ~/.local/share/fcitx5/inputmethod ~/.local/share/fcitx5/addon ~/.local/share/fcitx5/rime/rime_ice.custom.yaml -type f -exec md5sum {} + 2>/dev/null | sort)
  # An account never set up (a kde-emu session's empty HOME) has every change still to make.
  timeout 60 ./setup-ime.sh --dry-run | tee /dev/stderr | grep '^would:' | { [[ -d ~/.local/share/sebtype ]] || { cat >/dev/null; exit 1; }; grep -v -e 'unused Flatpak override' -e 'install SebType Configurator' -e 'typo correction to a PC keyboard' \
    -e "install SebType's Chinese data" -e "set Mozc's keymap" -e "^would: replace SebType's old librime" \
    -e 'English ⇄ the last other language' -e 'remove the old SebType icon theme' -e '^would: name \(mozc 日本語\|keyboard-us English\) ' \
    -e "turn off Fcitx5's .* hotkeys" -e "^would: remove .*, Fcitx5's own settings" -e "^would: install SebType's input method" \
    -e "^would: show SebType's tray menu" -e '^would: give Rime (fcitx5-rime) its own name back' \
    -e "^would: schedule SebType's daily update check" -e "^would: move SebType's Ctrl+Shift+F and page size out of" \
    -e '^would: move the page size of' -e '^would: Ctrl+Shift+F switches Chinese'; } && return 1
  after=$(find ~/.config/kwinrc ~/.config/kdeglobals ~/.config/environment.d ~/.config/fcitx5/config ~/.config/mozc/config1.db ~/.local/share/applications ~/.local/share/flatpak/overrides \
    ~/.local/share/icons/SebType ~/.local/share/sebtype ~/.local/share/fcitx5/inputmethod ~/.local/share/fcitx5/addon ~/.local/share/fcitx5/rime/rime_ice.custom.yaml -type f -exec md5sum {} + 2>/dev/null | sort)
  [[ $before == "$after" ]]
}
check live-dry-run live_dry

# Fake fresh account.
fake=$(mktemp -d "$out/setup-ime-fake.XXXX")
# A run cut short (timeout, error) stops what it started too: a Documents portal outlives it.
trap '[[ -n ${foreign-} ]] && kill "$foreign" 2>/dev/null; stop_sandbox "$fake" >&2; rm -rf "$fake"' EXIT
trap 'exit 143' TERM  # bash runs no EXIT trap when TERM kills it
mkdir -p "$fake"/{bin,home/.config,home/.local/share/applications,home/.local/share/flatpak/overrides}
stub() { printf '#!/usr/bin/env bash\n%s\n' "$2" > "$fake/bin/$1"; chmod +x "$fake/bin/$1"; }
# sebtype (and kcm-fcitx5 and fcitx5-configtool) is installed only when $FAKE/<package> holds its version-release;
# any other package is installed, as $FAKE/<package>'s version-release once that file exists, and not while
# it is empty, and then says so on stdout as rpm does. The fake sudo logs and applies dnf's install of SebType's
# RPM, the distro-sync of SebType's old librime back to Fedora's, and the removal and install of Fcitx5's own settings.
stub rpm 'p=${*: -1}; [[ $p == sebtype || $p == kcm-fcitx5 || $p == fcitx5-configtool || -f $FAKE/$p ]] || exit 0
[[ -s $FAKE/$p ]] || { [[ $* == *--quiet* ]] || echo "package $p is not installed"; exit 1; }; [[ $2 == --qf ]] && cat "$FAKE/$p"; true'
stub sudo "echo \"sudo \$*\" >> \"\$FAKE/sudo.log\"
[[ -e \$FAKE/sudo-fails ]] && { echo 'sudo: a password is required' >&2; exit 1; }
case \"\$*\" in
  'dnf install -y '*/sebtype-$SEBTYPE_VERSION-*) echo -n '$SEBTYPE_VERSION-$SEBTYPE_RPM_RELEASE' > \"\$FAKE/sebtype\" ;;
  'dnf remove -y '*) for p in \"\${@:4}\"; do : > \"\$FAKE/\$p\"; done ;;
  'dnf install -y kcm-fcitx5'*|'dnf install -y fcitx5-configtool'*) for p in \"\${@:4}\"; do echo -n 5.1.16-1.fc44 > \"\$FAKE/\$p\"; done ;;
  'dnf distro-sync -y librime'*) for p in \"\${@:4}\"; do echo -n '$LIBRIME_VERSION-$LIBRIME_FEDORA_RELEASE' > \"\$FAKE/\$p\"; done ;;
esac"
stub systemctl 'echo "systemctl $*" >> "$FAKE/systemctl.log"; cat "$FAKE/session-env" 2>/dev/null; true'
stub flatpak 'exit 1'
# No Fcitx5 under KWin, as the desktop's would be: the fake's stops when KWin's input method is empty (busctl
# below), unless $FAKE/fcitx-stays; $FAKE/fcitx-down: none on the bus, KWin still there. $FAKE/kwin-child: an
# fcitx5 process that KWin started is still there; $FAKE/other-user: one of another account (root's) is.
stub ps '[[ -e $FAKE/kwin-child || -e $FAKE/other-user ]] || exit 0
uid=$(id -u); [[ -e $FAKE/other-user ]] && uid=0
case "$*" in *euid=*-C\ fcitx5*) echo "$uid 30" ;; *-C\ fcitx5*) echo 30 ;; *"-p 30"*) echo kwin_wayland ;; esac'
# $FAKE/kwrite-fails: KWin's input method can't be set back to Fcitx 5.
stub kwriteconfig6 '[[ -e $FAKE/kwrite-fails && ${*: -1} == /usr/share/applications/org.fcitx.Fcitx5.desktop ]] && exit 1
exec '"$(command -v kwriteconfig6)"' "$@"'
stub qdbus6 'echo "qdbus $*" >> "$FAKE/qdbus.log"'
stub busctl 'case "$*" in
  *" emit "*) echo "$*" >> "$FAKE/emit.log" ;;
  *SetConfig*) echo "$*" >> "$FAKE/deploy.log" ;;
  *status*) [[ ! -e $FAKE/no-fcitx ]] && ! [[ $* == *Fcitx5* && ( -e $FAKE/fcitx-down || ! -e $FAKE/fcitx-stays && $(grep -s ^InputMethod= "$HOME/.config/kwinrc") == InputMethod= ) ]] && { [[ $* != *Fcitx5* || ! -e $FAKE/fcitx-pid ]] || echo "PID=$(< "$FAKE/fcitx-pid")"; } ;;
  *setForeignShortcutKeys*) echo "$*" > "$FAKE/kga.log" ;;
  *shortcutKeys*) if [[ -e $FAKE/kga.log ]]; then echo "a(ai) 1 4 268435552 0 0 0"
    else echo "a(ai) 2 4 268435552 0 0 0 4 134217824 0 0 0"; fi ;;
  *ReloadConfig*) echo reload >> "$FAKE/reload.log" ;;
  *AvailableInputMethods*) echo "a(ssssssb) 2 \"keyboard-us\" \"English\" \"\" \"\" \"\" \"en\" false \"sebtype\" \"SebType\" \"\" \"\" \"\" \"\" false" ;;
  *SetInputMethodGroupInfo*) echo "$*" > "$FAKE/set.log"
    echo "{\"type\":\"sa(ss)\",\"data\":[\"us\",[[\"sebtype\",\"\"]]]}" > "$FAKE/group" ;;
  *SetCurrentIM*) echo "$*" >> "$FAKE/current-im.log" ;;
  *InputMethodGroups*) cat "$FAKE/groups" 2>/dev/null || echo "{\"type\":\"as\",\"data\":[[\"Default\"]]}" ;;
  *InputMethodGroupInfo*) g=${*: -1}; [[ -f $FAKE/group-$g ]] && { cat "$FAKE/group-$g"; exit; }
    cat "$FAKE/group" 2>/dev/null || echo "{\"type\":\"sa(ss)\",\"data\":[\"us\",[[\"keyboard-us\",\"\"]]]}" ;;
esac'
h=$fake/home
printf '[Desktop Entry]\nName=wechat\nExec=/usr/bin/wechat %%U\n' > "$h/.local/share/applications/wechat.desktop"
printf '[Environment]\nGDK_BACKEND=x11\n' > "$h/.local/share/flatpak/overrides/com.qq.QQ"
echo 'export QT_IM_MODULE=fcitx' > "$h/.profile"
# Fcitx5's own switchers as an older setup left them, and a Mozc config with settings to keep:
# general_config (1), session_keymap (41) = MSIME, custom_roman_table (43).
mkdir -p "$h/.config/fcitx5" "$h/.config/mozc"
printf '[Hotkey]\nEnumerateWithTriggerKeys=True\n\n[Hotkey/TriggerKeys]\n0=Super+space\n\n[Hotkey/AltTriggerKeys]\n0=Shift_L\n\n[Hotkey/EnumerateForwardKeys]\n0=Control+Shift+Shift_L\n\n[Behavior]\nActiveByDefault=False\nShareInputState=No\n' > "$h/.config/fcitx5/config"
printf '\x0a\x02\x08\x01\xc8\x02\x02\xda\x02\x01x' > "$h/.config/mozc/config1.db"
printf '[Icons]\nTheme=Fluent-dark\n' > "$h/.config/kdeglobals"
# The fake account has no Rust either: the Configurator built above is newer than its sources, so
# setup-ime.sh doesn't rebuild it.
hide=()  # a wrapper for fake_run: SebType's add-on hidden, as before its install
# Its config dirs are empty too: an image whose /etc/xdg/kwinrc already picks Fcitx5 (yanglab16's kde-emu)
# would leave setup no virtual keyboard to set (#597).
mkdir -p "$fake/xdg"
# shellcheck disable=SC2086  # setup_cmd: a command line, e.g. "bash setup-ime.sh"
fake_run() { mkdir -p "$h/scratch/SebType/cache/sebtype"; ln -sf "$rime_data" "$h/scratch/SebType/cache/"
  touch "$h/scratch/SebType/cache/sebtype/${sebtype_rpm##*/}"  # a placeholder: the fake sudo installs nothing
  "${hide[@]}" env -i PATH="$fake/bin:$PATH" HOME="$h" FAKE="$fake" XDG_CONFIG_HOME="$h/.config" XDG_CONFIG_DIRS="$fake/xdg" \
  XDG_DATA_HOME="$h/.local/share" timeout 60 ${setup_cmd:-./setup-ime.sh} "$@"; }

fresh_dry() {
  local o; o=$(fake_run --dry-run < /dev/null) || return 1; echo "$o"
  [[ $(grep -c '^would:' <<<"$o") == 21 ]] && grep -q 'QT_IM_MODULE=fcitx$' <<<"$(grep warning <<<"$o")" &&
    [[ ! -e $h/.config/kwinrc && ! -e $fake/kga.log && ! -e $fake/deploy.log && $(wc -c < "$h/.config/mozc/config1.db") == 11 && ! -e $h/.config/environment.d && -f $h/.local/share/flatpak/overrides/com.qq.QQ ]]
}
check fresh-dry-run-changes-nothing fresh_dry

fresh_apply() {
  # Pinyin, which stays, keeps its layout.
  echo '{"type":"sa(ss)","data":["us",[["keyboard-us",""],["pinyin","de"]]]}' > "$fake/group"
  local o; o=$(echo n | fake_run) || return 1; echo "$o"
  [[ $(kreadconfig6 --file "$h/.config/kwinrc" --group Wayland --key InputMethod) == \
    /usr/share/applications/org.fcitx.Fcitx5.desktop ]] &&
    grep -qx 'XMODIFIERS=@im=fcitx' "$h/.config/environment.d/90-sebtype-im.conf" &&
    grep -q '^Exec=env QT_IM_MODULE=fcitx /usr/bin/wechat' "$h/.local/share/applications/wechat.desktop" &&
    [[ ! -e $h/.local/share/flatpak/overrides/com.qq.QQ ]] &&
    ls "$h"/.local/share/sebtype/backup/*/com.qq.QQ "$h"/.local/share/sebtype/backup/*/wechat.desktop &&
    grep -q 'Default us 2 sebtype  pinyin de$' "$fake/set.log" && grep -q 'SetCurrentIM s sebtype$' "$fake/current-im.log" &&
    grep -qx 'systemctl --user set-environment XMODIFIERS=@im=fcitx' "$fake/systemctl.log" && [[ ! -e $fake/sudo.log ]] &&
    cmp ../../linux/data/notificationitem.conf "$h/.local/share/fcitx5/addon/notificationitem.conf" &&
    fcitx_hotkeys && mozc_keymap && tray_icons && [[ ! -e $h/.local/share/fcitx5/inputmethod/rime.conf ]] &&
    grep -qx 'Name=日本語' "$h/.local/share/fcitx5/inputmethod/mozc.conf" &&
    grep -qx 'Name=English' "$h/.local/share/fcitx5/inputmethod/keyboard-us.conf" &&
    grep -q '^  schema/name: ".中文"' "$h/.local/share/fcitx5/rime/rime_ice.custom.yaml" &&
    grep -q '^  sebtype_typo/keyboard: pc' "$h/.local/share/fcitx5/rime/rime_ice.custom.yaml" &&
    grep -q '^  menu/page_size: 6 ' "$h/.local/share/fcitx5/rime/rime_ice.custom.yaml" &&
    grep -q 'toggle: traditionalization, accept: Control+Shift+F }' "$h/.local/share/fcitx5/rime/rime_ice.custom.yaml" &&
    [[ ! -e $h/.local/share/fcitx5/rime/default.custom.yaml ]] &&
    [[ -f $h/.local/share/fcitx5/rime/lua/sebtype_typo.lua && -f $h/.local/share/fcitx5/rime/sebtype-data.txt && -f $h/.local/share/fcitx5/rime/sebtype_readings.txt ]] && grep -q 'setForeignShortcutKeys asa(ai) 4 kwin .* 1 4 268435552 0 0 0$' "$fake/kga.log" && configurator && rime_data &&
    restarted_once "$o"
}
# What the running Fcitx5 loads only when it starts (the tray, the names) needs no login or Virtual Keyboard
# toggle (#445): setup restarts it under KWin once, at the end, with KWin's input method put back.
restarted_once() {
  [[ $(grep -c '^change: restart Fcitx5 under KWin' <<<"$1") == 1 ]] &&
    grep -q '^change: restart Fcitx5 under KWin so it loads the new SebType tray input method names$' <<<"$1" &&
    ! grep -q 'Virtual Keyboard\|log in again' <<<"$1" && [[ $(grep -c 'KWin reconfigure' "$fake/qdbus.log") -ge 3 ]] &&
    [[ $(kreadconfig6 --file "$h/.config/kwinrc" --group Wayland --key InputMethod) == /usr/share/applications/org.fcitx.Fcitx5.desktop ]]
}
# The Configurator is in the app menu, starts this account's copy of the build, and has the pig icon.
configurator() {
  local d=$h/.local/share
  cmp ../configurator/target/release/sebtype-configurator "$d/sebtype/configurator/sebtype-configurator" &&
    grep -qx "Exec=$d/sebtype/configurator/sebtype-configurator" "$d/applications/sebtype-configurator.desktop" &&
    desktop-file-validate "$d/applications/sebtype-configurator.desktop" &&
    [[ -f $d/icons/hicolor/192x192/apps/sebtype-configurator.png ]] &&
    # the daily update check (#422)
    grep -qx "ExecStart=\"$d/sebtype/configurator/sebtype-configurator\" --check-updates" "$h/.config/systemd/user/sebtype-update.service" &&
    grep -qx 'OnCalendar=daily' "$h/.config/systemd/user/sebtype-update.timer"
}
# Fcitx5's own switchers are empty, so Super+Space reaches SebType's input method (#190), all windows share
# one state, the other settings stay, Fcitx5's clipboard, Unicode and quick phrase hotkeys are empty, and Fcitx5 reloaded it.
fcitx_hotkeys() {
  local c=$h/.config/fcitx5/config
  grep -qx 'TriggerKeys=' "$c" && ! grep -q 'Super+space' "$c" &&
    ! grep -qE 'Shift_L|^\[Hotkey/(EnumerateForward|AltTrigger|Trigger)Keys' "$c" && grep -qx 'AltTriggerKeys=' "$c" &&
    grep -qx 'EnumerateForwardKeys=' "$c" && [[ $(grep -c '^EnumerateWithTriggerKeys=' "$c") == 1 ]] &&
    grep -qx 'EnumerateWithTriggerKeys=False' "$c" &&
    grep -qx 'EnumerateGroupForwardKeys=' "$c" && grep -qx 'ActiveByDefault=False' "$c" &&
    [[ $(grep -c '^ShareInputState=' "$c") == 1 ]] && grep -qx 'ShareInputState=All' "$c" &&
    grep -qx 'TriggerKey=' "${c%/*}/conf/clipboard.conf" && grep -qx 'TriggerKey=' "${c%/*}/conf/quickphrase.conf" &&
    [[ $(grep -cxE 'TriggerKey=|DirectUnicodeMode=' "${c%/*}/conf/unicode.conf") == 2 ]] &&
    ls "$h"/.local/share/sebtype/backup/*/config && [[ -e $fake/reload.log ]]
}
# SebType's Chinese data is in Rime's user folder with its marker, and the running Fcitx5 was asked to restart
# Mozc (for its new keymap) and to deploy.
rime_data() {
  local r=$h/.local/share/fcitx5/rime
  [[ $(cat "$r/sebtype-data.txt") == "$(sha256sum "$rime_data" | cut -d' ' -f1)" && -f $r/build/rime_ice.table.bin ]] &&
    ! ls "$r"/double_pinyin* "$r"/t9* 2>/dev/null &&
    [[ $(cat "$fake/deploy.log") == "$(printf '%s\n' \
      '--user call org.fcitx.Fcitx5 /controller org.fcitx.Fcitx.Controller1 SetConfig sv fcitx://config/addon/sebtype/mozc s ' \
      '--user call org.fcitx.Fcitx5 /controller org.fcitx.Fcitx.Controller1 SetConfig sv fcitx://config/addon/sebtype/deploy s ')" ]]
}
# The keymap replaces fields 41 and 42 in place; fields 1 and 43 are kept. Alt+` switches あ ⇄ ア
# (Precomposition), and nothing else: the Shift tap is the only way to English (#117).
mozc_keymap() {
  local db=$h/.config/mozc/config1.db
  cmp <(head -c 9 "$db") <(printf '\x0a\x02\x08\x01\xc8\x02\x00\xd2\x02') &&
    cmp <(tail -c 4 "$db") <(printf '\xda\x02\x01x') && grep -qF $'Precomposition\tAlt `\tInputModeSwitchKanaType' "$db" &&
    [[ $(grep -caF 'Alt `' "$db") == 1 ]] &&
    ls "$h"/.local/share/sebtype/backup/*/config1.db
}
# Setup leaves the icon theme alone (#278): the tray icons come with SebType's RPM, in hicolor.
tray_icons() {
  [[ $(kreadconfig6 --file "$h/.config/kdeglobals" --group Icons --key Theme) == Fluent-dark &&
    ! -e $h/.local/share/icons/SebType && ! -e $fake/emit.log ]]
}
# The RPM has every icon the add-on asks for: each state of pc/icons at every size it draws, for the tray's
# pixmaps (#441), and as sebtype-<state> at each hicolor size, for the menu.
rpm_icons() {
  local p n
  for p in ../icons/*/*.png; do
    cmp "$p" "$own/usr/share/sebtype/tray/${p#../icons/}" || return 1
  done
  for p in 16:16x16 22:22x22 24:24x24 32:32x32 48:48x48 64:64x64 32:16x16@2 44:22x22@2 48:24x24@2 64:32x32@2 \
    scalable:scalable; do
    for n in en zh zh-a zh-caps hira kata ja-a ja-caps zh-wait zh-off hira-wait hira-off; do
      [[ ${p%%:*} == scalable ]] && n=$n.svg || n=$n.png
      cmp "../icons/${p%%:*}/$n" "$own/usr/share/icons/hicolor/${p#*:}/status/sebtype-$n" || return 1
    done
  done
}
check rpm-has-tray-icons rpm_icons
# Another Fcitx5 of this user, such as the desktop session's, holding a deleted librime: it isn't the one
# on the fake account's bus, so setup must not restart Fcitx5 for it (#535), here and in the later reruns.
mkdir -p "$fake/foreign"; cp /usr/bin/sleep "$fake/foreign/fcitx5"; cp /usr/lib64/libz.so.1 "$fake/foreign/librime.so.1"
LD_PRELOAD=$fake/foreign/librime.so.1 "$fake/foreign/fcitx5" 1800 & foreign=$!
for ((i = 0; i < 50; i++)); do grep -q librime "/proc/$foreign/maps" 2>/dev/null && break; sleep 0.1; done
rm "$fake/foreign/librime.so.1"
check fresh-apply fresh_apply
# The Fcitx5 on the session bus holding a deleted librime is restarted, once.
deleted_libs_restart() {
  local o s=0
  grep -q 'librime\.so.* (deleted)$' "/proc/$foreign/maps" || return 1
  echo "$foreign" > "$fake/fcitx-pid"; o=$(fake_run < /dev/null) || s=$?; rm -f "$fake/fcitx-pid"; echo "$o"
  ((s == 0)) && [[ $(grep -c '^change: restart Fcitx5 under KWin so it loads SebType$' <<<"$o") == 1 ]] || return 1
  o=$(fake_run < /dev/null) || return 1; echo "$o"; ! grep -q '^change: restart Fcitx5' <<<"$o"
}
check deleted-libs-of-session-fcitx5-only deleted_libs_restart

# A page size of the user's own (as the Configurator writes it) stays when setup runs again (#163).
page_size_kept() {
  local f=$h/.local/share/fcitx5/rime/rime_ice.custom.yaml o
  sed -i 's|^  menu/page_size: .*|  menu/page_size: 8|' "$f"
  o=$(fake_run < /dev/null) || return 1; echo "$o"
  ! grep -q 'candidates per page' <<<"$o" && [[ $(grep -c '^  menu/page_size:' "$f") == 1 ]] && grep -qx '  menu/page_size: 8' "$f"
}
check page-size-kept page_size_kept

# Setups before 0.3.0 wrote the page size and Ctrl+Shift+F in default.custom.yaml, which rebuilt all the
# data's prisms (#666): they move to rime_ice.custom.yaml, the person's page size with them, and the file's
# other patches and bindings stay; a file with only SebType's goes. A rerun changes nothing.
old_rime_patches() {
  local r=$h/.local/share/fcitx5/rime o
  sed -i -e '/^  menu\/page_size:/d' -e '/Ctrl+Shift+F\|toggle: traditionalization/d' -e '/^  key_binder\/bindings\/+:$/d' "$r/rime_ice.custom.yaml"
  printf '%s\n' patch: '  menu/page_size: 8' '  schema_list: [{schema: rime_ice}]' '  # SebType: Ctrl+Shift+F switches 简/繁 (#36)' \
    '  key_binder/bindings/+:' '    - { when: always, toggle: traditionalization, accept: Control+Shift+f }' \
    '    - { when: always, toggle: traditionalization, accept: Control+Shift+F }' '    # mine' '    - { when: composing, accept: Control+j, send: Down }' \
    > "$r/default.custom.yaml"
  o=$(fake_run < /dev/null) || return 1; echo "$o"
  [[ $(cat "$r/default.custom.yaml") == $'patch:\n  schema_list: [{schema: rime_ice}]\n  key_binder/bindings/+:\n    # mine\n    - { when: composing, accept: Control+j, send: Down }' ]] &&
    grep -qx '  menu/page_size: 8' "$r/rime_ice.custom.yaml" &&
    [[ $(grep -c 'toggle: traditionalization, accept: Control+Shift+[fF] }' "$r/rime_ice.custom.yaml") == 2 ]] || return 1
  printf 'patch:\n  menu/page_size: 6  # SebType: 6 candidates per page (#163)\n' > "$r/default.custom.yaml"
  o=$(fake_run < /dev/null) || return 1; echo "$o"
  [[ ! -e $r/default.custom.yaml ]] && grep -qx '  menu/page_size: 8' "$r/rime_ice.custom.yaml" || return 1
  o=$(fake_run < /dev/null) || return 1; echo "$o"
  ! grep -q 'Ctrl+Shift+F\|page size\|per page' <<<"$o"
}
check old-rime-patches-move old_rime_patches

# Upgrade from the icon theme of an older setup (#278): the theme goes, and the theme it inherits is active
# again; without an Inherits line the Theme key goes; a theme the user picked since stays. A rerun changes nothing.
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
      [[ $(kreadconfig6 --file "$g" --group Icons --key Theme) == "$want" ]] && grep -qx 'ColorScheme=BreezeDark' "$g" &&
      if [[ $inherits == picked ]]; then [[ ! -e $fake/emit.log ]]; else grep -q iconChanged "$fake/emit.log"; fi || return 1
    [[ -n $inherits ]] || ! grep -q '^Theme=' "$g" || return 1
    o=$(fake_run < /dev/null) && ! grep -q 'icon theme' <<<"$o" || return 1
  done
  printf '[Icons]\nTheme=Fluent-dark\n' > "$g"; rm -f "$fake/emit.log"
}

# --undo-names removes the two renamed input method entries and the 中文 schema name, keeping the
# typo keyboard line; a second undo changes nothing, and setup names them again.
undo_names() {
  local d=$h/.local/share/fcitx5 o r
  # An rime.conf of the person's own, not the one setup up to 0.2.0 wrote, stays (#542).
  r=$d/inputmethod/rime.conf
  printf '[InputMethod]\nName=我的中文\nIcon=fcitx-rime\nLabel=中文\nLangCode=zh\nAddon=rime\nConfigurable=True\n' > "$r"
  o=$(fake_run --undo-names < /dev/null) || return 1; echo "$o"
  [[ $(grep -c '^change:' <<<"$o") == 3 && ! -e $d/inputmethod/mozc.conf &&
    ! -e $d/inputmethod/keyboard-us.conf ]] && ! grep -q 'schema/name' "$d/rime/rime_ice.custom.yaml" &&
    grep -q '^  sebtype_typo/keyboard: pc' "$d/rime/rime_ice.custom.yaml" &&
    o=$(fake_run --undo-names < /dev/null) && [[ -z $o ]] &&
    o=$(fake_run < /dev/null) && [[ $(grep -c '^change: \(label Chinese\|name mozc 日本語\|name keyboard-us English\)' <<<"$o") == 3 ]] &&
    grep -qx 'Name=日本語' "$d/inputmethod/mozc.conf" && grep -q '^  schema/name: ".中文"' "$d/rime/rime_ice.custom.yaml" &&
    grep -qx 'Name=我的中文' "$r" && rm "$r"
}

# --undo-configurator removes the app and its daily update check (#422), stopping a check that waits on its
# notification, and puts back the candidate window theme Picnic replaced; a second
# undo changes nothing, and setup installs it again.
undo_configurator() {
  local d=$h/.local/share c=$h/.config/fcitx5/conf/classicui.conf o
  mkdir -p "$d/fcitx5/themes/sebtype-picnic" "${c%/*}"
  printf 'Theme=Nord\nDarkTheme=default-dark\n' > "$d/fcitx5/themes/sebtype-picnic/previous"
  printf 'Vertical Candidate List=False\nTheme=sebtype-picnic\nDarkTheme=sebtype-picnic\n' > "$c"
  : > "$fake/systemctl.log"
  o=$(fake_run --undo-configurator < /dev/null) || return 1; echo "$o"
  grep -qx 'systemctl --user stop sebtype-update.service' "$fake/systemctl.log" || { echo "the update check wasn't stopped"; return 1; }
  [[ $(grep -c '^change:' <<<"$o") == 6 && ! -e $d/sebtype/configurator && ! -e $h/.config/systemd/user/sebtype-update.timer && ! -e $d/applications/sebtype-configurator.desktop &&
    ! -e $d/icons/hicolor/192x192/apps/sebtype-configurator.png && ! -e $d/fcitx5/themes/sebtype-picnic ]] &&
    [[ $(cat "$c") == $'Vertical Candidate List=False\nTheme=Nord\nDarkTheme=default-dark' ]] &&
    o=$(fake_run --undo-configurator < /dev/null) && [[ -z $o ]] &&
    o=$(fake_run < /dev/null) && grep -q '^change: install SebType Configurator' <<<"$o" && configurator
}

# A private D-Bus session for one fake account (private_dbus, tools/lib.sh).
private_bus() { # home, timeout seconds, command...
  private_dbus "$fake" -i PATH="$PATH" HOME="$1" XDG_CONFIG_HOME="$1/.config" XDG_DATA_HOME="$1/.local/share" -- \
    timeout "$2" "${@:3}"
}
# The issue's repro: a private session asks for the Documents portal, and the user's mount stays. Not
# under bwrap (own_fcitx), where the private portal can't mount at all.
portal_mount() {
  local h=$fake/portal; mkdir -p "$h"
  private_bus "$h" 20 gdbus call --session --dest org.freedesktop.portal.Documents --object-path /org/freedesktop/portal/documents \
    --method org.freedesktop.portal.Documents.GetMountPoint || return 1
  mount | grep " on $XDG_RUNTIME_DIR/doc type fuse.portal "
}
if doc_expected; then check private-bus-keeps-document-portal portal_mount
else result SKIP private-bus-keeps-document-portal "no desktop session with a Documents portal"
fi

# Japanese keys, typed into a private Fcitx5 (its own D-Bus session, no display, so the live session
# can't see it) running SebType's input method (#190) on a second fake account set up by setup-ime.sh: Shift tap toggles
# あ ⇄ English in every Mozc state, Shift+K and Ctrl+Shift don't, and Alt+` toggles あ ⇄ ア and leaves
# English alone (#117), a switch back to 日本語 ends the Shift tap's English and keeps ア (#489), each key draws the box once (#694), a page of candidates holds
# rime_ice.custom.yaml's page size, set to 7 here (Decisions #2, "6 on both"; #666), Ctrl+Backspace right after a commit undoes it only there (#376); the tray (a stand-in for Plasma's kimpanel on that bus) gets the icon of each mode. Caps Lock (A) has no D-Bus way in: it is
# checked on the desktop (pc/linux/README.md). Its fcitx5 is found by the fake HOME in its environment and
# stopped afterwards.
mozc_keys() {
  local h=$fake/jp
  mkdir -p "$h/.config/fcitx5"
  fake_run < /dev/null > /dev/null || return 1
  sed -i 's|^  menu/page_size: .*|  menu/page_size: 7|' "$h/.local/share/fcitx5/rime/rime_ice.custom.yaml"
  printf '[Groups/0]\nName=Default\nDefault Layout=us\nDefaultIM=sebtype\n\n[Groups/0/Items/0]\nName=sebtype\nLayout=\n\n[GroupOrder]\n0=Default\n' \
    > "$h/.config/fcitx5/profile"
  private_bus "$h" 60 "${own_fcitx[@]}" python3 - "$fake/fcitx5.log" <<'PY'
import re, subprocess, sys, time
from gi.repository import Gio, GLib

SHIFT, CTRL, ALT = 1, 4, 8
KEYS = {'Shift_L': (0xffe1, 50), 'Control_L': (0xffe3, 37), 'Alt_L': (0xffe9, 64), 'Escape': (0xff1b, 9),
        'Return': (0xff0d, 36), 'Tab': (0xff09, 23), 'space': (0x20, 65), 'a': (0x61, 38), 'k': (0x6b, 45),
        'K': (0x4b, 45), 'grave': (0x60, 49), 'Katakana': (0xff26, 101), 'Hiragana': (0xff25, 102),
        'BackSpace': (0xff08, 22), 'i': (0x69, 31), 's': (0x73, 39), 'h': (0x68, 43)}
MODS = {'Shift_L': SHIFT, 'Control_L': CTRL, 'Alt_L': ALT}

fcitx = subprocess.Popen(['fcitx5', '-k', '--disable=all', '--enable=dbus,dbusfrontend,keyboard,sebtype,kimpanel'],
                         stdout=subprocess.DEVNULL, stderr=open(sys.argv[1], 'w'))
bus = Gio.bus_get_sync(Gio.BusType.SESSION)
Gio.bus_own_name_on_connection(bus, 'org.kde.impanel', 0, None, None)
tray = ['']
def on_tray(_c, _s, _p, _i, name, params):
    if name == 'UpdateProperty': tray[0] = (re.findall(r'sebtype-[\w-]+', str(params.unpack())) or tray)[0]
bus.signal_subscribe(None, None, 'UpdateProperty', None, None, 0, on_tray)
def call(path, iface, method, sig=None, *args):  # never D-Bus-activates a second, default Fcitx5
    return bus.call_sync('org.fcitx.Fcitx5', path, iface, method, GLib.Variant(sig, args) if sig else None,
                         None, Gio.DBusCallFlags.NO_AUTO_START, 10000, None).unpack()
CONTROLLER, IC = ('/controller', 'org.fcitx.Fcitx.Controller1'), 'org.fcitx.Fcitx.InputContext1'
for _ in range(100):
    try: call(*CONTROLLER, 'CurrentInputMethod'); break
    except GLib.Error: time.sleep(0.1)
ic, _ = call('/org/freedesktop/portal/inputmethod', 'org.fcitx.Fcitx.InputMethod1', 'CreateInputContext',
             '(a(ss))', [('program', 'sebtype-test')])
committed, preedit = [], ['']
def on_signal(_c, _s, _p, _i, name, params):
    if name == 'CommitString': committed.append(params.unpack()[0])
    elif name == 'UpdateFormattedPreedit': preedit[0] = ''.join(s for s, _ in params.unpack()[0])
    elif name == 'UpdateClientSideUI': ui.append(params.unpack())
ui = []
bus.signal_subscribe(None, IC, None, ic, None, 0, on_signal)
call(ic, IC, 'SetCapability', '(t)', 1 << 1 | 1 << 4 | 1 << 39)  # preedit, formatted, client-side panel
call(ic, IC, 'FocusIn')
SEBTYPE = ('/sebtype', 'org.sebtype.Core1')
call(*SEBTYPE, 'SetLanguage', '(s)', 'ja')

def key(name, state=0, release=False):  # True when Fcitx5 took the key, False when it goes to the app
    sym, code = KEYS[name]
    taken = call(ic, IC, 'ProcessKeyEvent', '(uuubu)', sym, code, state, release, 0)[0]
    end = time.time() + 0.05
    while time.time() < end: GLib.MainContext.default().iteration(False)
    return taken
def tap(name, state=0):
    taken = key(name, state); key(name, state | MODS.get(name, 0), True); return taken
def chord(mod, name):
    key(mod); tap(name, MODS[mod]); key(mod, MODS[mod], True)
def shift_tap(): tap('Shift_L')
def mode():  # 'あ' or 'ア' when "a" starts a kana preedit (then cleared), 'A' when it goes to the app
    if tap('a'):
        got = preedit[0] if preedit[0] in ('あ', 'ア') else f'preedit {preedit[0]!r}'
        tap('Escape')
    else: got = 'A'
    lang = call(*SEBTYPE, 'State')[0]
    return got if lang == 'ja' else f'SebType switched to {lang}'

ok = True
def check(name, got, want):
    global ok
    ok &= got == want
    print('PASS' if got == want else 'FAIL', name, '' if got == want else f'got {got!r}, want {want!r}')

check('starts in あ', mode(), 'あ')
# #694: a key draws the box once, as fcitx5-mozc does: not again as it is at the key's release.
def frames_per_key(keys):
    counts = []
    for k in keys:
        n = len(ui); tap(k); counts.append(len(ui) - n)
    tap('Escape')
    return counts
check('each key draws the box once (shika)', frames_per_key('shika'), [1] * 5)
check('tray icon in あ', tray[0], 'sebtype-hira')
tap('Shift_L'); check('tray icon in English', tray[0], 'sebtype-ja-a'); tap('Shift_L')
tap('Katakana'); check('tray icon in ア', tray[0], 'sebtype-kata'); tap('Hiragana')
check('tray icon back in あ', tray[0], 'sebtype-hira')
for state, keys in [('composing', 'ka'), ('converting', ['k', 'a', 'space']), ('predicting', ['k', 'a', 'Tab']),
                    ('after a commit', ['k', 'a', 'Return'])]:
    for k in keys: tap(k)
    pending, before = preedit[0], len(committed)
    shift_tap()
    check(f'Shift tap {state} commits the preedit', bool(committed[before:]), bool(pending))
    check(f'Shift tap {state} turns English on', mode(), 'A')
    shift_tap(); check(f'Shift tap in English {state} is あ again', mode(), 'あ')
key('Shift_L'); tap('K', SHIFT); key('Shift_L', SHIFT, True)
check('Shift+K starts an English run', preedit[0], 'K')
tap('Escape'); check('Shift+K stays in あ', mode(), 'あ')
key('Control_L'); key('Shift_L', CTRL); key('Shift_L', CTRL | SHIFT, True); key('Control_L', CTRL, True)
check('Ctrl+Shift stays in あ', mode(), 'あ')
chord('Alt_L', 'grave'); check('Alt+` is ア', (mode(), tray[0]), ('ア', 'sebtype-kata'))
shift_tap(); check('Shift tap in ア turns English on', mode(), 'A')
chord('Alt_L', 'grave'); check('Alt+` in English stays English', mode(), 'A')
shift_tap(); check('Shift tap in English is ア again', mode(), 'ア')
chord('Alt_L', 'grave'); check('Alt+` is あ again', (mode(), tray[0]), ('あ', 'sebtype-hira'))
# #489: a switch back to 日本語 types kana at once, not the Shift tap's English it was left in, and ア stays.
chord('Alt_L', 'grave'); shift_tap()
english = call(*SEBTYPE, 'State')[1]
call(*SEBTYPE, 'SetLanguage', '(s)', 'en'); call(*SEBTYPE, 'SetLanguage', '(s)', 'ja')
check('back to 日本語 after a Shift tap types ア', (english, mode(), tray[0], call(*SEBTYPE, 'State')[3]),
      (True, 'ア', 'sebtype-kata', 'sebtype-kata'))
chord('Alt_L', 'grave')
# #443: the mouse wheel over the candidate window pages it. classicui's wheel calls the list's prev() or next()
# when it says it has that page, as the client-side panel's PrevPage and NextPage do here. A notch past the
# first or last page changes nothing, and nothing ends what is being typed.
def shown():  # the page's words, whether it has a page before and after it, and whether a word is typed
    u = ui[-1]
    return tuple(t for _, t in u[4]), u[7], u[8], bool(preedit[0])
def wheel(down):
    n = len(ui)
    call(ic, IC, 'NextPage' if down else 'PrevPage')
    end = time.time() + 0.5
    while time.time() < end and len(ui) == n: GLib.MainContext.default().iteration(False)
    end = time.time() + 0.05  # and the preedit after it
    while time.time() < end: GLib.MainContext.default().iteration(False)
    return shown()
def wheel_pages(name):
    first = shown()
    check(f'{name}: the first page has a next one', first[1:3], (False, True))
    check(f'{name}: wheel up on the first page changes nothing', wheel(False), first)
    second = wheel(True)
    check(f'{name}: wheel down shows the next page', (second[0] != first[0], second[1], second[3]), (True, True, True))
    check(f'{name}: wheel up shows the first page again', wheel(False), first)
    last, pages = first, 1
    while last[2] and pages < 100: last, pages = wheel(True), pages + 1
    check(f'{name}: wheel down reaches the last page', (last[2], last[3]), (False, True))
    check(f'{name}: wheel down on the last page changes nothing', wheel(True), last)
for k in 'kisha': tap(k)
one = shown()  # Mozc's suggestions: one page
check('the wheel over one page changes nothing', (one[1:3], wheel(True), wheel(False)), ((False, False), one, one))
tap('space'); tap('space')  # the second space shows the candidates
check("a page holds rime_ice.custom.yaml's page size", len(shown()[0]), 7)
wheel_pages('converting kisha')
tap('Escape'); tap('Escape')
# Ctrl+Backspace right after a commit (#376), in fields that keep their text as an app does (the caret at its
# end) and say it to Fcitx5 (surrounding text) or not: the commit goes and converts again as before Enter, and
# Escape gives its reading back; but never in another field, or where the app can't delete it.
def field(surrounding, text=''):
    global ic
    if ic: call(ic, IC, 'FocusOut')
    ic = call('/org/freedesktop/portal/inputmethod', 'org.fcitx.Fcitx.InputMethod1', 'CreateInputContext',
              '(a(ss))', [('program', 'sebtype-test')])[0]
    doc = {'text': text, 'deleted': []}
    def on_doc(_c, _s, _p, _i, name, params):
        if name == 'CommitString': doc['text'] += params.unpack()[0]
        elif name == 'DeleteSurroundingText':
            offset, n = params.unpack(); doc['deleted'].append((offset, n))
            end = len(doc['text']) + offset
            doc['text'] = doc['text'][:end] + doc['text'][end + n:]
        elif name == 'UpdateFormattedPreedit': preedit[0] = ''.join(s for s, _ in params.unpack()[0])
        else: return
        doc['sync'] = True
    bus.signal_subscribe(None, IC, None, ic, None, 0, on_doc)
    call(ic, IC, 'SetCapability', '(t)', 1 << 1 | 1 << 4 | 1 << 39 | (1 << 6 if surrounding else 0))
    call(ic, IC, 'FocusIn')
    doc['sync'] = surrounding
    def say():  # the app's text and caret, after each change, as apps tell it
        if surrounding and doc.pop('sync', False):
            n = len(doc['text']); call(ic, IC, 'SetSurroundingText', '(suu)', doc['text'], n, n)
    doc['say'] = say; say()
    return doc
def typed(doc, keys):
    for k in keys:
        if k == 'ctrl-bs': chord('Control_L', 'BackSpace')
        else: tap(k)
        doc['say']()
    return doc['text'], preedit[0]
convert = [*'kisha', 'space', 'Return']
doc = field(True)
check('Ctrl+Backspace after a commit deletes it and converts it again',
      (typed(doc, convert), typed(doc, ['ctrl-bs']), typed(doc, ['Escape']), typed(doc, ['Return']), doc['deleted']),
      (('記者', ''), ('', '記者'), ('', 'きしゃ'), ('きしゃ', ''), [(-2, 2)]))
typed(doc, convert)
other = field(True, 'abcd')
check('Ctrl+Backspace in another field after a commit leaves its text', (typed(other, ['ctrl-bs']), other['deleted']),
      (('abcd', ''), []))
plain = field(False)
check('Ctrl+Backspace after a commit leaves it where the app has no surrounding text',
      (typed(plain, convert), typed(plain, ['ctrl-bs', 'Escape', 'Return'])), (('記者', ''), ('記者', '')))
fcitx.terminate(); fcitx.wait(10)
sys.exit(0 if ok else 1)
PY
  local rc=$? p
  for p in $(pgrep -x fcitx5); do
    grep -qzx "HOME=$h" "/proc/$p/environ" 2>/dev/null && kill "$p"
  done
  return $rc
}
if command -v fcitx5 dbus-run-session >/dev/null && python3 -c 'from gi.repository import Gio' 2>/dev/null; then
  check mozc-shift-tap-and-alt-grave mozc_keys
else result SKIP mozc-shift-tap-and-alt-grave "needs fcitx5, dbus-run-session and python3-gobject"
fi

# The popup's mode words follow the system language (#205): a private Fcitx5 (as above) on its own fake
# account, started once with each LANGUAGE, shows 日本語 (Hiragana), 日本語（平假名） and 日本語（ひらがな）
# on a switch to 日本語. What it showed goes to popup-words.txt next to the results.
popup_words() {
  local h=$fake/popup p
  mkdir -p "$h/.config/fcitx5"
  fake_run < /dev/null > /dev/null || return 1
  printf '[Groups/0]\nName=Default\nDefault Layout=us\nDefaultIM=sebtype\n\n[Groups/0/Items/0]\nName=sebtype\nLayout=\n\n[GroupOrder]\n0=Default\n' \
    > "$h/.config/fcitx5/profile"
  # Fedora's Fcitx5 shows the compact popup (あ) by default; the words checked below are the long popup's.
  kwriteconfig6 --file "$h/.config/fcitx5/config" --group Behavior --key CompactInputMethodInformation False
  private_bus "$h" 90 "${own_fcitx[@]}" python3 - "$fake/fcitx5-popup.log" "$out/popup-words.txt" <<'PY2'
import os, subprocess, sys, time
from gi.repository import Gio, GLib

bus = Gio.bus_get_sync(Gio.BusType.SESSION)
def call(path, iface, method, sig=None, *args):
    return bus.call_sync('org.fcitx.Fcitx5', path, iface, method, GLib.Variant(sig, args) if sig else None,
                         None, Gio.DBusCallFlags.NO_AUTO_START, 10000, None).unpack()
def wait(cond, secs):
    end = time.time() + secs
    while time.time() < end and not cond():
        GLib.MainContext.default().iteration(False); time.sleep(0.02)
    return cond()
def up():
    try: call('/controller', 'org.fcitx.Fcitx.Controller1', 'CurrentInputMethod'); return True
    except GLib.Error: return False
IC, SEBTYPE = 'org.fcitx.Fcitx.InputContext1', ('/sebtype', 'org.sebtype.Core1')

def popup(language):  # the popup a Fcitx5 started with LANGUAGE=language shows on a switch to 日本語
    fcitx = subprocess.Popen(['fcitx5', '-k', '--disable=all', '--enable=dbus,dbusfrontend,keyboard,sebtype'],
                             env={**os.environ, 'LANGUAGE': language}, stdout=subprocess.DEVNULL,
                             stderr=open(sys.argv[1], 'a'))
    started = time.monotonic()
    try:
        wait(up, 10)
        ic, _ = call('/org/freedesktop/portal/inputmethod', 'org.fcitx.Fcitx.InputMethod1', 'CreateInputContext',
                     '(a(ss))', [('program', 'sebtype-test')])
        popups = []
        def on_signal(_c, _s, _p, _i, name, params):
            if name == 'UpdateClientSideUI':
                text = ''.join(s for s, _ in params.unpack()[2])
                if text: popups.append(text)
        sub = bus.signal_subscribe(None, IC, None, ic, None, 0, on_signal)
        call(ic, IC, 'SetCapability', '(t)', 1 << 1 | 1 << 4 | 1 << 39)
        call(ic, IC, 'FocusIn')
        call(ic, IC, 'SetCursorRect', '(iiii)', 120, 640, 1, 20)  # a text field's caret: the popup shows by it (#446)
        # Fcitx5 shows its own popup (SebType (English)) once after it starts, to a focused input context: its
        # group-changed timer fires 30 ms later plus up to sd-event's default 250 ms accuracy. Switching before
        # that let it land just after SebType's 日本語 popup and replace it (#221), so the switch waits for it,
        # or for 1 s after the start when it came before the focus.
        call(*SEBTYPE, 'SetLanguage', '(s)', 'en')
        wait(lambda: popups or time.monotonic() - started > 1, 5)
        popups.clear(); call(*SEBTYPE, 'SetLanguage', '(s)', 'ja')
        wait(lambda: popups, 5); wait(lambda: False, 0.3)  # and any popup that replaces it
        bus.signal_unsubscribe(sub)
        if len(popups) > 1: print(f'LANGUAGE={language}: popups {popups!r}')
        return popups[-1] if popups else None
    finally:
        fcitx.terminate(); fcitx.wait(10)

ok = True
with open(sys.argv[2], 'w') as f:
    for language, want in (('en', '日本語 (Hiragana)'), ('zh_CN', '日本語（平假名）'), ('ja', '日本語（ひらがな）')):
        got = popup(language)
        f.write(f'{language}\t{got}\n')
        ok &= got == want
        print('PASS' if got == want else 'FAIL', f'LANGUAGE={language} popup', '' if got == want else f'got {got!r}, want {want!r}')
sys.exit(0 if ok else 1)
PY2
  local rc=$?
  for p in $(pgrep -x fcitx5); do
    grep -qzx "HOME=$h" "/proc/$p/environ" 2>/dev/null && kill "$p"
  done
  return $rc
}
if command -v fcitx5 dbus-run-session >/dev/null && python3 -c 'from gi.repository import Gio' 2>/dev/null; then
  check popup-words popup_words
else result SKIP popup-words "needs fcitx5, dbus-run-session and python3-gobject"
fi

# The switch popup's pill (#476) swaps Picnic's theme.conf and keeps the box's in theme.box (#628): a theme.conf
# the Configurator writes during a popup stays when the popup ends, and after a crash during a popup the next
# start puts the box's back. A private Fcitx5 drawing with classicui on this session's X display.
pill_theme() {
  local h=$fake/pill t
  t=$h/.local/share/fcitx5/themes/sebtype-picnic
  mkdir -p "$h/.config/fcitx5/conf" "$t"
  printf '[Groups/0]\nName=Default\nDefault Layout=us\nDefaultIM=sebtype\n\n[Groups/0/Items/0]\nName=sebtype\nLayout=\n\n[GroupOrder]\n0=Default\n' \
    > "$h/.config/fcitx5/profile"
  printf 'Theme=sebtype-picnic\nDarkTheme=sebtype-picnic\n' > "$h/.config/fcitx5/conf/classicui.conf"
  printf '[InputPanel/ContentMargin]\nLeft=30\nRight=9\n\n[InputPanel/Background]\nImage=panel.svg\n' > "$t/theme.conf"
  printf '<svg xmlns="http://www.w3.org/2000/svg" width="8" height="8"><rect width="8" height="8" stroke="#000000"/></svg>\n' > "$t/panel.svg"
  private_bus "$h" 90 env DISPLAY="$DISPLAY" XAUTHORITY="${XAUTHORITY-}" "${own_fcitx[@]}" python3 - "$t" "$fake/fcitx5-pill.log" <<'PY'
import os, signal, subprocess, sys, time
from gi.repository import Gio, GLib

theme, log = sys.argv[1:]
conf, box = f'{theme}/theme.conf', f'{theme}/theme.box'
bus = Gio.bus_get_sync(Gio.BusType.SESSION)
def call(path, iface, method, sig=None, *args):
    return bus.call_sync('org.fcitx.Fcitx5', path, iface, method, GLib.Variant(sig, args) if sig else None,
                         None, Gio.DBusCallFlags.NO_AUTO_START, 10000, None).unpack()
def wait(cond, secs):
    end = time.time() + secs
    while time.time() < end and not cond(): time.sleep(0.05)
    return cond()
def up():
    try: call('/controller', 'org.fcitx.Fcitx.Controller1', 'CurrentInputMethod'); return True
    except GLib.Error: return False
def start():
    fcitx = subprocess.Popen(['fcitx5', '-k', '--disable=all', '--enable=dbus,dbusfrontend,xcb,classicui,keyboard,sebtype'],
                             stdout=subprocess.DEVNULL, stderr=open(log, 'a'))
    if not wait(up, 10): sys.exit('FAIL Fcitx5 did not start')
    return fcitx
def popup(language):  # a switch's popup by a text field's caret: the pill's theme.conf, the box's in theme.box
    ic, _ = call('/org/freedesktop/portal/inputmethod', 'org.fcitx.Fcitx.InputMethod1', 'CreateInputContext',
                 '(a(ss))', [('program', 'sebtype-test')])
    IC = 'org.fcitx.Fcitx.InputContext1'
    call(ic, IC, 'SetCapability', '(t)', 1 << 1 | 1 << 4 | 1 << 39)
    call(ic, IC, 'FocusIn')
    call(ic, IC, 'SetCursorRect', '(iiii)', 120, 640, 1, 20)
    time.sleep(1)  # past Fcitx5's own popup after its start
    call('/sebtype', 'org.sebtype.Core1', 'SetLanguage', '(s)', language)
    return wait(lambda: os.path.exists(box) and 'Image=pill.svg' in open(conf).read(), 5)
def read(path): return open(path).read()

ok = True
def result(name, passed, why=''):
    global ok; ok &= passed
    print('PASS' if passed else 'FAIL', name, '' if passed else why)

fcitx = start()
result('popup shows the pill', popup('ja'), 'no theme.box or pill theme.conf')
# The Configurator writes Picnic's theme.conf (linux.rs, set_candidates) while the pill shows.
mine = '[InputPanel/ContentMargin]\nLeft=31\nRight=9\n\n[InputPanel/Background]\nImage=panel.svg\n'
open(conf + '.tmp', 'w').write(mine); os.replace(conf + '.tmp', conf)
wait(lambda: not os.path.exists(box), 5)
result("the Configurator's theme stays after the popup", read(conf) == mine and not os.path.exists(box), repr(read(conf)))
result('a second popup shows the pill', popup('en'), 'no theme.box or pill theme.conf')
fcitx.send_signal(signal.SIGKILL); fcitx.wait(10)
fcitx = start()
wait(lambda: not os.path.exists(box), 5)
result("the box's theme is back after a crash during the popup", read(conf) == mine and not os.path.exists(box), repr(read(conf)))
fcitx.terminate(); fcitx.wait(10)
sys.exit(0 if ok else 1)
PY
}
if [[ -n ${DISPLAY-} ]] && command -v fcitx5 dbus-run-session >/dev/null && python3 -c 'from gi.repository import Gio' 2>/dev/null; then
  check pill-theme pill_theme
else result SKIP pill-theme "needs an X display, fcitx5, dbus-run-session and python3-gobject"
fi

# Upgrade from mozc_server (#233): a profile that SebType's last release with Mozc's own server learned in
# (a conversion's second candidate, picked once) and a word in SebType's user dictionary still convert the
# same in Mozc in Fcitx5's process. Both runs: a private Fcitx5 (as above) on a fourth fake account. The old
# release's mozc_server is overlaid at the path it was built for (its watchdog checks it) and stopped after.
old_rpm=$SEBTYPE_CACHE/sebtype-0.1.0-5.fc44.x86_64.rpm  # the last release before #233
mozc_upgrade() {
  local h=$fake/upgrade old=$fake/old-build p rc
  mkdir -p "$h/.config/fcitx5" "$h/.config/mozc" "$old"
  fake_run < /dev/null > /dev/null || return 1
  printf '[Groups/0]\nName=Default\nDefault Layout=us\nDefaultIM=sebtype\n\n[Groups/0/Items/0]\nName=sebtype\nLayout=\n\n[GroupOrder]\n0=Default\n' \
    > "$h/.config/fcitx5/profile"
  # SebType's user dictionary as the Configurator writes it (pc/configurator/src/mozc.rs): もふてすと → モフ試験語, a noun.
  python3 - "$h/.config/mozc/user_dictionary.db" <<'PY'
import sys
def f(n, v): return bytes([n << 3 | 2, len(v)]) + v if isinstance(v, bytes) else bytes([n << 3, v])
entry = f(1, 'もふてすと'.encode()) + f(2, 'モフ試験語'.encode()) + f(5, 1)
open(sys.argv[1], 'wb').write(f(2, f(1, 7) + f(3, b'SebType') + f(4, entry)))
PY
  rpm2cpio "$old_rpm" | (cd "$old" && cpio -idm --quiet; s=$?; cat >/dev/null; exit $s) || return 1
  local mounts; read -ra mounts <<<"$(librime_mounts "$own")"
  local old_fcitx=(env "FCITX_ADDON_DIRS=$old/usr/lib64/fcitx5:/usr/lib64/fcitx5" "XDG_DATA_DIRS=$old/usr/share:/usr/share"
    bwrap --dev-bind / / "${mounts[@]}" --overlay-src /usr/libexec --overlay-src "$old/usr/libexec" --ro-overlay /usr/libexec)
  type_ja() { # mode (learn: kikai, Space, Space, Return; check: kikai and mofutesuto, Space, Return), command...
    private_bus "$h" 60 "${@:2}" python3 - "$1" "$fake/fcitx5-upgrade-$1.log" <<'PY'
import subprocess, sys, time
from gi.repository import Gio, GLib
KEYS = {'space': (0x20, 65), 'Return': (0xff0d, 36)} | {c: (ord(c), 0) for c in 'abcdefghijklmnopqrstuvwxyz'}
fcitx = subprocess.Popen(['fcitx5', '-k', '--disable=all', '--enable=dbus,dbusfrontend,keyboard,sebtype'],
                         stdout=subprocess.DEVNULL, stderr=open(sys.argv[2], 'w'))
bus = Gio.bus_get_sync(Gio.BusType.SESSION)
def call(path, iface, method, sig=None, *args):
    return bus.call_sync('org.fcitx.Fcitx5', path, iface, method, GLib.Variant(sig, args) if sig else None,
                         None, Gio.DBusCallFlags.NO_AUTO_START, 20000, None).unpack()
CONTROLLER, IC = ('/controller', 'org.fcitx.Fcitx.Controller1'), 'org.fcitx.Fcitx.InputContext1'
for _ in range(100):
    try: call(*CONTROLLER, 'CurrentInputMethod'); break
    except GLib.Error: time.sleep(0.1)
ic, _ = call('/org/freedesktop/portal/inputmethod', 'org.fcitx.Fcitx.InputMethod1', 'CreateInputContext',
             '(a(ss))', [('program', 'sebtype-test')])
committed = []
bus.signal_subscribe(None, IC, 'CommitString', ic, None, 0, lambda *a: committed.append(a[5].unpack()[0]))
call(ic, IC, 'SetCapability', '(t)', 1 << 1 | 1 << 4 | 1 << 39)
call(ic, IC, 'FocusIn')
call('/sebtype', 'org.sebtype.Core1', 'SetLanguage', '(s)', 'ja')
def tap(name):
    sym, code = KEYS[name]
    for release in (False, True): call(ic, IC, 'ProcessKeyEvent', '(uuubu)', sym, code, 0, release, 0)
    end = time.time() + 0.05
    while time.time() < end: GLib.MainContext.default().iteration(False)
def word(romaji, spaces):
    committed.clear()
    for k in list(romaji) + ['space'] * spaces + ['Return']: tap(k)
    print(''.join(committed))
if sys.argv[1] == 'learn': word('kikai', 2)
else: word('kikai', 1); word('mofutesuto', 1)
call(*CONTROLLER, 'Exit')  # Fcitx5 saves on the way out: SYNC_DATA
fcitx.wait(20)
PY
  }
  local learned now
  learned=$(type_ja learn "${old_fcitx[@]}"); rc=$?
  for p in $(pgrep -x mozc_server); do grep -qzx "HOME=$h" "/proc/$p/environ" 2>/dev/null && kill "$p"; done
  if ((rc != 0)) || [[ -z $learned ]] || ! ls "$h/.config/mozc/segment.db"; then
    echo "the old release learned nothing: '$learned'"; return 1
  fi
  now=$(type_ja check "${own_fcitx[@]}") || return 1
  echo "picked with mozc_server: $learned; in-process now: ${now//$'\n'/, }"
  [[ $now == "$learned"$'\n'モフ試験語 ]]
}
if [[ ! -f $old_rpm ]]; then result SKIP mozc-profile-from-mozc-server "no $old_rpm (the release before #233) cached"
elif command -v fcitx5 dbus-run-session >/dev/null && python3 -c 'from gi.repository import Gio' 2>/dev/null; then
  check mozc-profile-from-mozc-server mozc_upgrade
else result SKIP mozc-profile-from-mozc-server "needs fcitx5, dbus-run-session and python3-gobject"
fi

# Chinese label (#69) and SebType's Chinese data (#102): a private Fcitx5 (as above) running SebType's input method (#190) on a
# third fake account set up by setup-ime.sh, which installs SebType's Chinese data there. Switching to it
# must show 中文 in the popup, both the long one and the compact one (the reference PC's setting; it shows
# the label the tray text uses), as fcitx5-rime's did. The same Fcitx5 checks the
# Ctrl+Shift+F key (#36): 后来 comes out as 後來 and back, and Ctrl+F reaches the app; and typo correction
# (#46) with a PC keyboard: xoaoshi (o for its neighbour i) gives 小时 first, and so does xkaoshi (k for
# the i above it), which only SebType's librime corrects (#101), and nihap (p for o) 你好 (#135); and the
# grammar plugin (#127): beirendingwei gives 被认定为, not 被人定位 as without the grammar file. The account's
# rime_ice.custom.yaml has no page size, so setup's 6 is added to it and a page shows 6 candidates (#163). 中文's
# model (#495) puts 是的 first for shide, where Rime alone puts 使得, in the box as it shows, and with Rime's
# corrections (#478) 又快又好 on page 1 for youkuaiyoouhao, and dan's characters before its 当 (#503). Each key
# draws the box once, its pinyin with the model's list, as Fcitx5's Pinyin does, and the list never reorders
# for that key (#694).
# Focus moving away mid-word types the pinyin in (#277), and so does switching to 日本語 (#301); a switch back to 中文
# ends the Shift tap's English (#489). A sync's save and
# a deploy wait until typing is idle (#373). The pinyin shows in a row over the candidates, or in the app's text
# with the Configurator's pinyin row off (#447).
rime_label() {
  local h=$fake/zh r
  r=$h/.local/share/fcitx5/rime
  mkdir -p "$h/.config/fcitx5" "$r"
  printf 'patch:\n  schema_list: [{schema: rime_ice}]\n' > "$r/default.custom.yaml"
  printf 'patch:\n  translator/spelling_hints: 9\n' > "$r/rime_ice.custom.yaml"
  fake_run < /dev/null > /dev/null || return 1
  grep -qx '  translator/spelling_hints: 9' "$r/rime_ice.custom.yaml" || { echo "rime_ice.custom.yaml lost its patch"; return 1; }
  grep -q '^  schema_list:' "$r/default.custom.yaml" || { echo "default.custom.yaml lost its patch"; return 1; }
  grep -q '^  menu/page_size: 6 ' "$r/rime_ice.custom.yaml" || { echo "rime_ice.custom.yaml has no page size 6"; return 1; }
  printf '[Groups/0]\nName=Default\nDefault Layout=us\nDefaultIM=sebtype\n\n[Groups/0/Items/0]\nName=sebtype\nLayout=\n\n[GroupOrder]\n0=Default\n' \
    > "$h/.config/fcitx5/profile"
  private_bus "$h" 120 "${own_fcitx[@]}" python3 - "$fake/fcitx5-rime.log" "$r" "$h/.config/fcitx5/config" <<'PY'
import os, subprocess, sys, time
from gi.repository import Gio, GLib

fcitx = subprocess.Popen(['fcitx5', '-k', '--disable=all', '--enable=dbus,dbusfrontend,keyboard,sebtype'],
                         stdout=subprocess.DEVNULL, stderr=open(sys.argv[1], 'w'))
bus = Gio.bus_get_sync(Gio.BusType.SESSION)
def call(path, iface, method, sig=None, *args):
    return bus.call_sync('org.fcitx.Fcitx5', path, iface, method, GLib.Variant(sig, args) if sig else None,
                         None, Gio.DBusCallFlags.NO_AUTO_START, 10000, None).unpack()
CONTROLLER, IC = ('/controller', 'org.fcitx.Fcitx.Controller1'), 'org.fcitx.Fcitx.InputContext1'
def wait(cond, secs):
    end = time.time() + secs
    while time.time() < end and not cond():
        GLib.MainContext.default().iteration(False); time.sleep(0.02)
    return cond()
def up():
    try: call(*CONTROLLER, 'CurrentInputMethod'); return True
    except GLib.Error: return False
wait(up, 10)
ic, _ = call('/org/freedesktop/portal/inputmethod', 'org.fcitx.Fcitx.InputMethod1', 'CreateInputContext',
             '(a(ss))', [('program', 'sebtype-test')])
popups, candidates, shown, ui, ui_at, panel = [], [[]], [''], [], [], ['']
def on_signal(_c, _s, _p, _i, name, params):
    if name == 'UpdateClientSideUI':
        panel[0] = ''.join(s for s, _ in params.unpack()[0])  # the pinyin row (#447)
        text = shown[0] = ''.join(s for s, _ in params.unpack()[2])
        if text: popups.append(text)
        candidates[0] = params.unpack()[4]
        ui.append(params.unpack())
        ui_at.append(time.monotonic())
committed = []
def on_commit(_c, _s, _p, _i, name, params):
    if name == 'CommitString': committed.append(params.unpack()[0])
bus.signal_subscribe(None, IC, None, ic, None, 0, on_signal)
bus.signal_subscribe(None, IC, None, ic, None, 0, on_commit)
call(ic, IC, 'SetCapability', '(t)', 1 << 1 | 1 << 4 | 1 << 39)
call(ic, IC, 'FocusIn')
CARET = (120, 640, 1, 20)
call(ic, IC, 'SetCursorRect', '(iiii)', *CARET)  # a text field's caret: the popup shows by it (#446)

SHIFT, CTRL, SUPER = 1, 4, 0x40
KEYS = {'Shift_L': (0xffe1, 50), 'Control_L': (0xffe3, 37), 'Super_L': (0xffeb, 133), 'space': (0x20, 65),
        'Escape': (0xff1b, 9), 'F': (0x46, 41), '1': (0x31, 10), **{c: (ord(c), code) for row, first in (('qwertyuiop', 24), ('asdfghjkl', 38), ('zxcvbnm', 52))
                            for code, c in enumerate(row, first)}}
def key(name, state=0, release=False):  # True when Fcitx5 took the key, False when it goes to the app
    taken = call(ic, IC, 'ProcessKeyEvent', '(uuubu)', *KEYS[name], state, release, 0)[0]
    wait(lambda: False, 0.03)
    return taken
def tap(name, state=0):
    taken = key(name, state); key(name, state, True); return taken
def ctrl(name, shift=False):  # Ctrl(+Shift)+name, pressed in order and released in reverse
    key('Control_L'); shift and key('Shift_L', CTRL)
    mods = CTRL | (SHIFT if shift else 0)
    taken = tap(name, mods)
    shift and key('Shift_L', mods, True); key('Control_L', CTRL, True)
    return taken
def first(keys):  # types keys, picks the first candidate, returns what was committed
    committed.clear()
    for c in keys: tap(c)
    tap('space'); wait(lambda: committed, 2)
    return ''.join(committed)
houlai = lambda: first('houlai')
preedit = ['']
def on_preedit(_c, _s, _p, _i, name, params):
    if name == 'UpdateFormattedPreedit': preedit[0] = ''.join(s for s, _ in params.unpack()[0])
bus.signal_subscribe(None, IC, None, ic, None, 0, on_preedit)
typing = lambda: preedit[0] or panel[0]  # in the app's text or the pinyin row
def rime_ready():  # Rime deploys on first use and takes no keys until then: n shows a preedit once it does
    tap('n'); ready = wait(lambda: typing() == 'n', 0.5); tap('Escape'); return ready

SEBTYPE = ('/sebtype', 'org.sebtype.Core1')
def switch():  # the popup text shown when switching from English to Chinese
    call(*SEBTYPE, 'SetLanguage', '(s)', 'en'); wait(lambda: False, 0.2)
    popups.clear(); call(*SEBTYPE, 'SetLanguage', '(s)', 'zh')
    wait(lambda: popups, 2); wait(lambda: False, 0.2)
    return popups[-1] if popups else None

ok = True
def check(name, got, want):
    global ok
    ok &= got == want
    print('PASS' if got == want else 'FAIL', name, '' if got == want else f'got {got!r}, want {want!r}')

switch()  # loads Rime, which deploys the schema
check('Rime deployed', wait(rime_ready, 60), True)
check('long popup reads 中文', switch(), '中文')
with open(sys.argv[3], 'a') as f: f.write('\n[Behavior]\nCompactInputMethodInformation=True\n')
call(*CONTROLLER, 'ReloadConfig')
check('compact popup reads 中文', switch(), '中文')
# #449: the popup stays its second while nothing is typed, the Win+Space keys that switched included, and the
# first typed key ends it, also one that goes to the app (1 with no pinyin) or commits.
def win_space():
    key('Super_L'); key('space', SUPER); key('space', SUPER, True); key('Super_L', SUPER, True)
def after(typing):  # what the popup shows after a switch to 中文 by Win+Space, then typing, then 0.3 s
    call(*SEBTYPE, 'SetLanguage', '(s)', 'en'); wait(lambda: False, 1.2)
    win_space(); typing(); wait(lambda: False, 0.3)
    return shown[0]
check('the popup stays after the Win+Space keys', after(lambda: None), '中文')
check('it hides by itself after its second', wait(lambda: not shown[0], 1.5), True)
check('a key that goes to the app ends it at once', after(lambda: tap('1')), '')
check('a word committed ends it at once', after(lambda: first('ni')), '')
# #446, #717: Win+Space where the app gives no caret (or a degenerate one at the corner) shows no popup.
call(ic, IC, 'SetCursorRect', '(iiii)', 0, 0, 0, 0)
check('no popup without a caret', after(lambda: None), '')
call(ic, IC, 'SetCursorRect', '(iiii)', 0, 0, 1, 1)
check('no popup for a (0,0,1,1) caret', after(lambda: None), '')
call(ic, IC, 'SetCursorRect', '(iiii)', -1, -1, 0, 0)
check('no popup for a (-1,-1,0,0) caret', after(lambda: None), '')
call(ic, IC, 'SetCursorRect', '(iiii)', *CARET)
# #717: an active popup hides at once if the caret becomes invalid mid-display.
check('invalid caret hides an active popup', after(lambda: call(ic, IC, 'SetCursorRect', '(iiii)', -1, -1, 0, 0)), '')
call(ic, IC, 'SetCursorRect', '(iiii)', *CARET)
# #717: no popup when unfocused, and Fcitx5's own focus-in popup is suppressed even if enabled in config.
call(ic, IC, 'FocusOut'); wait(lambda: False, 0.2)
popups.clear(); call(*SEBTYPE, 'SetLanguage', '(s)', 'en'); wait(lambda: False, 0.3)
check('no popup when unfocused', popups, [])
with open(sys.argv[3], 'a') as f: f.write('\n[Behavior]\nshowInputMethodInformationWhenFocusIn=True\n')
call(*CONTROLLER, 'ReloadConfig'); wait(lambda: False, 0.2)
popups.clear(); call(ic, IC, 'FocusIn'); wait(lambda: False, 0.3)
check('no Fcitx5 focus-in popup', popups, [])
call(*SEBTYPE, 'SetLanguage', '(s)', 'zh'); wait(lambda: False, 0.2)
check('simplified at first', houlai(), '后来')
check('Ctrl+Shift+F is taken', ctrl('F', shift=True), True)
check('traditional after Ctrl+Shift+F', houlai(), '後來')
ctrl('f', shift=True)  # Shift may send the lowercase keysym
check('simplified after the second Ctrl+Shift+F', houlai(), '后来')
check('Ctrl+F reaches the app', ctrl('f'), False)
check('typo xoaoshi gives 小时 first', first('xoaoshi'), '小时')
check('typo xkaoshi (k under i, SebType librime) gives 小时 first', first('xkaoshi'), '小时')
check('typo nihap (p beside o) gives 你好 first', first('nihap'), '你好')
check('beirendingwei gives 被认定为 first (the grammar file; without it 被人定位)', first('beirendingwei'), '被认定为')
# #495: 中文's model reorders Rime's list once its list comes after the keys, in the box as it shows: shide gives
# 是的 first (Rime alone: 使得), and the box never empties between the keys and the model's list.
def quiet(secs=0.15):  # candidates show and no update came for secs: the model's list, if any, is in
    wait(lambda: candidates[0], 2)
    n = len(ui)
    while wait(lambda: len(ui) > n, secs): n = len(ui)
def model_first(keys, want):
    n = len(ui)
    for c in keys: tap(c)
    wait(lambda: candidates[0] and candidates[0][0][1] == want, 3); quiet()
    lists = [u[4] for u in ui[n:]]
    shown = lists[next((i for i, l in enumerate(lists) if l), len(lists)):]
    got = (candidates[0][0][1] if candidates[0] else None, all(shown))
    tap('Escape')
    return got
check("the model's list: shide gives 是的 first, the box shown throughout", model_first('shide', '是的'), ('是的', True))
# #694: a key draws the box once, as Fcitx5's Pinyin does: its pinyin with the model's list, not first over the
# last key's list, nor again at the key's release: at most one frame within 0.15 s of each key, typed 0.2 s apart.
# None is no flash: a model slower than that on a busy machine, whose next key's list comes instead.
def frames_per_key(keys):
    most = 0
    for c in keys:
        start, n = time.monotonic(), len(ui)
        tap(c); wait(lambda: False, start + 0.2 - time.monotonic())
        most = max(most, sum(at < start + 0.15 for at in ui_at[n:]))
    wait(lambda: panel[0] == 'zhong guo', 1)
    got = most, panel[0]
    tap('Escape')
    return got
check('each key draws the box at most once (zhongguo)', frames_per_key('zhongguo'), (1, 'zhong guo'))
# Nor does a key's list reorder once it shows: Rime's correction (#478) is weighed in it, not after a pause.
def lists_after_last_key(keys):  # the lists the box shows for the last key, and whether the last has 又快又好
    for c in keys[:-1]: tap(c)
    n = len(ui); tap(keys[-1]); wait(lambda: False, 0.8)
    lists = [tuple(t for _, t in u[4]) for u in ui[n:] if u[4]]
    tap('Escape')
    return len(set(lists)), bool(lists) and '又快又好' in lists[-1]
check("the last key's list never reorders, Rime's correction in it (youkuaiyoouhao)", lists_after_last_key('youkuaiyoouhao'), (1, True))
def on_page(keys, want):  # whether want is on the first page once Rime's corrections are weighed too (0.3 s after)
    for c in keys: tap(c)
    quiet(0.6)
    got = want in [c[1] for c in candidates[0]]
    tap('Escape')
    return got
check("a slip that reads as pinyin: youkuaiyoouhao gives 又快又好 on page 1", on_page('youkuaiyoouhao', '又快又好'), True)
# #503: the model's guesses that read the letters otherwise come after Rime's first two pages, when its first is a
# dictionary word: dan's characters before 当 (dang), in the first 20 the pages show.
def dan_before_dang():
    for c in 'dan': tap(c)
    quiet(0.6)
    got = [t for _, t in candidates[0]]
    while len(got) < 20 and ui[-1][8]:
        n = len(ui); call(ic, IC, 'NextPage'); wait(lambda: len(ui) > n, 1); quiet()
        got += [t for _, t in candidates[0]]
    tap('Escape')
    got = got[:20]
    late = [c for c in '但单弹蛋淡' if c not in got or ('当' in got and got.index(c) > got.index('当'))]
    return late and (late, got)  # dan's characters missing or after 当, and the list
check("dan's characters before 当 (a misreading of the model's)", dan_before_dang(), [])
# #277: focus moving away mid-word types the pinyin in as its letters, without Rime's spaces between
# syllables, and the next word starts fresh: through Fcitx5 for an app that shows the preedit itself, and
# from SebType for one whose preedit is in Fcitx5's panel.
def away(caps):
    call(ic, IC, 'SetCapability', '(t)', caps)
    committed.clear()
    for c in 'nihao': tap(c)
    call(ic, IC, 'FocusOut'); wait(lambda: committed, 2)
    typed = ''.join(committed)
    call(ic, IC, 'FocusIn')
    return typed, first('ni')
check('focus out types in nihao (the app shows the preedit)', away(1 << 1 | 1 << 4 | 1 << 39), ('nihao', '你'))
check('focus out types in nihao (preedit in the panel)', away(1 << 39), ('nihao', '你'))
call(ic, IC, 'SetCapability', '(t)', 1 << 1 | 1 << 4 | 1 << 39)
# #301: switching to 日本語 mid-word types the pinyin in the same way, and 中文 starts fresh after it.
def switch_away():
    committed.clear()
    for c in 'nihao': tap(c)
    call(*SEBTYPE, 'SetLanguage', '(s)', 'ja'); wait(lambda: committed, 2)
    typed = ''.join(committed)
    call(*SEBTYPE, 'SetLanguage', '(s)', 'zh')
    return typed, first('ni')
check('switching to 日本語 types in nihao', switch_away(), ('nihao', '你'))
# #489: a switch back to 中文 types Chinese at once, not the Shift tap's English it was left in.
def back_from(other):  # after a Shift tap, a switch to other and back: English then, English now, the icon, ni
    tap('Shift_L'); english = call(*SEBTYPE, 'State')[1]
    call(*SEBTYPE, 'SetLanguage', '(s)', other); call(*SEBTYPE, 'SetLanguage', '(s)', 'zh')
    _, latin, _, icon = call(*SEBTYPE, 'State')
    return english, latin, icon, first('ni')
check('back to 中文 from English after a Shift tap types Chinese', back_from('en'), (True, False, 'sebtype-zh', '你'))
check('back to 中文 from 日本語 after a Shift tap types Chinese', back_from('ja'), (True, False, 'sebtype-zh', '你'))
# #447: by default the pinyin is in a row over the candidates (Fcitx5's panel), not in the app's text, and the
# app's reset (a click elsewhere in the text) types it in; the Configurator's pinyin row off puts it in the app's
# text, at once.
def where_typed():  # (the pinyin row, the app's text) while ni is typed
    for c in 'ni': tap(c)
    wait(lambda: candidates[0] and typing() == 'ni', 2); got = (panel[0], preedit[0]); tap('Escape'); return got
check('ni shows in the pinyin row', where_typed(), ('ni', ''))
def reset():
    committed.clear()
    for c in 'nihao': tap(c)
    call(ic, IC, 'Reset'); wait(lambda: committed, 2)
    return ''.join(committed)
check("the app's reset types in nihao from the pinyin row", reset(), 'nihao')
conf = os.path.join(os.environ.get('XDG_CONFIG_HOME') or os.path.expanduser('~/.config'), 'sebtype', 'sebtype.conf')
old = open(conf).read() if os.path.exists(conf) else None
os.makedirs(os.path.dirname(conf), exist_ok=True)
with open(conf, 'w') as f: f.write((old or '') + '\n[Candidates]\nPinyinRow=0\n')
call(*CONTROLLER, 'ReloadAddonConfig', '(s)', 'sebtype')
check("with the pinyin row off ni shows in the app's text", where_typed(), ('', 'ni'))
if old is None: os.remove(conf)
else: open(conf, 'w').write(old)
call(*CONTROLLER, 'ReloadAddonConfig', '(s)', 'sebtype')
check('ni shows in the pinyin row again', where_typed(), ('ni', ''))
def page(keys):  # how many candidates the first page of keys shows
    for c in keys: tap(c)
    quiet(); n = len(candidates[0]); tap('Escape'); return n
check('a page shows 6 candidates (shi)', page('shi'), 6)
# #443: the mouse wheel over the candidate window pages it. classicui's wheel calls the list's prev() or next()
# when it says it has that page, as the client-side panel's PrevPage and NextPage do here. A notch past the
# first or last page changes nothing, and nothing ends what is being typed.
def page_shown():  # the page's words, whether it has a page before and after it, and whether a word is typed
    u = ui[-1]
    return tuple(t for _, t in u[4]), u[7], u[8], bool(typing())
def wheel(down):
    n = len(ui)
    call(ic, IC, 'NextPage' if down else 'PrevPage')
    wait(lambda: len(ui) > n, 0.5); wait(lambda: False, 0.03)
    return page_shown()
def wheel_pages(name):
    first = page_shown()
    check(f'{name}: the first page has a next one', first[1:3], (False, True))
    check(f'{name}: wheel up on the first page changes nothing', wheel(False), first)
    second = wheel(True)
    check(f'{name}: wheel down shows the next page', (second[0] != first[0], second[1], second[3]), (True, True, True))
    check(f'{name}: wheel up shows the first page again', wheel(False), first)
    last, pages = first, 1
    while last[2] and pages < 100: last, pages = wheel(True), pages + 1
    check(f'{name}: wheel down reaches the last page', (last[2], last[3]), (False, True))
    check(f'{name}: wheel down on the last page changes nothing', wheel(True), last)
for c in 'shi': tap(c)
quiet()
wheel_pages('shi')
tap('Escape')
# #373: the sync's Save and its deploy asked for mid-word wait until typing is idle: the word typed on keeps what
# was typed before them, and Rime's save runs once typing stops (it writes this PC's snapshot).
def sync_mid_word():
    for c in 'ni': tap(c)
    call(*CONTROLLER, 'Save')
    call(*CONTROLLER, 'SetConfig', '(sv)', 'fcitx://config/addon/sebtype/deploy-when-idle', GLib.Variant('s', ''))
    wait(lambda: False, 1)
    return first('hao')
check('a sync and a deploy mid-word keep it: nihao gives 你好', sync_mid_word(), '你好')
def saved():
    return any(f.endswith('.userdb.txt') for _, _, files in os.walk(os.path.join(sys.argv[2], 'sync')) for f in files)
check("Rime's save runs once typing is idle", wait(saved, 30), True)
fcitx.terminate(); fcitx.wait(10)
sys.exit(0 if ok else 1)
PY
  local rc=$? p
  for p in $(pgrep -x fcitx5); do grep -qzx "HOME=$h" "/proc/$p/environ" 2>/dev/null && kill "$p"; done
  return $rc
}
if command -v fcitx5 dbus-run-session >/dev/null && python3 -c 'from gi.repository import Gio' 2>/dev/null; then
  check rime-label-and-zh-hant-key rime_label
else result SKIP rime-label-and-zh-hant-key "needs fcitx5, dbus-run-session and python3-gobject"
fi

# Private fields (#270): a private Fcitx5 (as above) with SebType's input method on its own fake account. In a field
# the app marks sensitive (Chromium's incognito windows, Qt's ImhSensitiveData), a word picked in 中文 and in
# 日本語 is not learned, and what was learned before is still first; in a field that may learn the same pick is.
# Mozc's settings file (here general_config and the MS-IME keymap) is never written for it. Forgetting 日本語 then
# leaves no history behind (#373). The Configurator's learning off (#374) is the same everywhere, and turned on
# again learns.
private_field() {
  local h=$fake/private
  mkdir -p "$h/.config/fcitx5"
  fake_run < /dev/null > /dev/null || return 1
  mkdir -p "$h/.config/mozc"
  printf '\x0a\x02\x08\x01\xc8\x02\x02' > "$h/.config/mozc/config1.db"
  printf '[Groups/0]\nName=Default\nDefault Layout=us\nDefaultIM=sebtype\n\n[Groups/0/Items/0]\nName=sebtype\nLayout=\n\n[GroupOrder]\n0=Default\n' \
    > "$h/.config/fcitx5/profile"
  private_bus "$h" 240 "${own_fcitx[@]}" python3 - "$fake/fcitx5-private.log" "$h/.config/mozc" "$PWD/../configurator/target/release/sebtype-configurator" <<'PY'
import hashlib, os, re, subprocess, sys, time
from gi.repository import Gio, GLib

CONFIG1 = os.path.join(sys.argv[2], 'config1.db')
def config1(): return os.stat(CONFIG1).st_mtime_ns, hashlib.sha256(open(CONFIG1, 'rb').read()).hexdigest()
before = config1()

fcitx = subprocess.Popen(['fcitx5', '-k', '--disable=all', '--enable=dbus,dbusfrontend,keyboard,sebtype'],
                         stdout=subprocess.DEVNULL, stderr=open(sys.argv[1], 'w'))
bus = Gio.bus_get_sync(Gio.BusType.SESSION)
def call(path, iface, method, sig=None, *args):  # never D-Bus-activates a second, default Fcitx5
    return bus.call_sync('org.fcitx.Fcitx5', path, iface, method, GLib.Variant(sig, args) if sig else None,
                         None, Gio.DBusCallFlags.NO_AUTO_START, 10000, None).unpack()
CONTROLLER, IC, SEBTYPE = ('/controller', 'org.fcitx.Fcitx.Controller1'), 'org.fcitx.Fcitx.InputContext1', ('/sebtype', 'org.sebtype.Core1')
def wait(cond, secs):
    end = time.time() + secs
    while time.time() < end and not cond():
        GLib.MainContext.default().iteration(False); time.sleep(0.02)
    return cond()
def up():
    try: call(*CONTROLLER, 'CurrentInputMethod'); return True
    except GLib.Error: return False
wait(up, 10)
ic, _ = call('/org/freedesktop/portal/inputmethod', 'org.fcitx.Fcitx.InputMethod1', 'CreateInputContext',
             '(a(ss))', [('program', 'sebtype-test')])
committed, preedit = [], ['', '']  # in the app's text, in the pinyin row (#464)
def on_signal(_c, _s, _p, _i, name, params):
    if name == 'CommitString': committed.append(params.unpack()[0])
    elif name == 'UpdateFormattedPreedit': preedit[0] = ''.join(s for s, _ in params.unpack()[0])
    elif name == 'UpdateClientSideUI': preedit[1] = ''.join(s for s, _ in params.unpack()[0])
bus.signal_subscribe(None, IC, None, ic, None, 0, on_signal)
SENSITIVE = 1 << 36
def field(sensitive):  # preedit, formatted, client-side panel; the core reads the flags at the next key
    call(ic, IC, 'SetCapability', '(t)', 1 << 1 | 1 << 4 | 1 << 39 | (SENSITIVE if sensitive else 0))
call(ic, IC, 'FocusIn')
KEYS = {'space': (0x20, 65), 'Return': (0xff0d, 36), 'Escape': (0xff1b, 9), '2': (0x32, 11), '3': (0x33, 12), '4': (0x34, 13),
        **{c: (ord(c), code) for row, first in (('qwertyuiop', 24), ('asdfghjkl', 38), ('zxcvbnm', 52))
           for code, c in enumerate(row, first)}}
def tap(name):
    for release in (False, True):
        call(ic, IC, 'ProcessKeyEvent', '(uuubu)', *KEYS[name], 0, release, 0)
        wait(lambda: False, 0.03)
def commit(keys):
    committed.clear()
    for k in keys: tap(k)
    wait(lambda: committed, 3)
    return ''.join(committed)
def rime_ready():  # Rime deploys on first use and takes no keys until then
    tap('n'); ready = wait(lambda: 'n' in preedit, 0.5); tap('Escape'); return ready
SETTINGS = os.path.expanduser('~/.config/sebtype/sebtype.conf')
RIME_PATCH = os.path.expanduser('~/.local/share/fcitx5/rime/rime_ice.custom.yaml')
PENDING = os.path.expanduser('~/.local/share/sebtype/learning-migration-pending')
learned = {}
def fresh(keys):  # 中文's model ranks by the text committed before it (#495): Escape, typed to the app, clears that
    tap('Escape'); return commit(keys)
LANGS = {  # the first candidate, and the nth picked
    'zh': (lambda: fresh([*'shishi', 'space']), lambda n: fresh([*'shishi', str(n)])),
    'ja': (lambda: fresh([*'kisha', 'space', 'Return']), lambda n: fresh([*'kisha', *['space'] * n, 'Return'])),
}
def learning(on):  # the Configurator's switch (#374), as its window sets it
    r = subprocess.run([sys.argv[3], '--learning', 'on' if on else 'off'], capture_output=True, text=True, timeout=60)
    if r.returncode: print(r.stdout[-2000:], r.stderr[-2000:])
    return r.returncode == 0

ok = True
def check(name, got, want):
    global ok
    ok &= got == want
    print('PASS' if got == want else 'FAIL', name, '' if got == want else f'got {got!r}, want {want!r}')

for lang, (first, nth) in LANGS.items():
    call(*SEBTYPE, 'SetLanguage', '(s)', lang)
    field(False)
    if lang == 'zh': check('Rime deployed', wait(rime_ready, 60), True)
    top = first()
    field(True)
    picked = nth(4)
    check(f'{lang}: a pick in a sensitive field', bool(picked) and picked != top, True)
    check(f'{lang}: a sensitive field learns nothing', first(), top)
    field(False)
    check(f'{lang}: the same pick in a field that may learn', nth(4), picked)
    check(f'{lang}: a field that may learn learns it', first(), picked)
    field(True)
    check(f'{lang}: a sensitive field keeps what was learned', first(), picked)
    # Learning off in the Configurator is the same (#374): what was learned stays in use, a pick isn't learned.
    # The file may already say off, from a try whose notice didn't reach Fcitx5: told again all the same.
    field(False)
    os.makedirs(os.path.dirname(SETTINGS), exist_ok=True)
    with open(SETTINGS, 'a') as f: f.write('[Learning]\nOn=false\n')
    check(f'{lang}: the Configurator turns learning off', learning(False), True)
    if lang == 'zh': wait(rime_ready, 60)
    check(f'{lang}: learning off keeps what was learned', first(), picked)
    other = nth(3)
    check(f'{lang}: a pick with learning off', bool(other) and other != picked, True)
    check(f'{lang}: learning off learns nothing', first(), picked)
    check(f'{lang}: the Configurator turns learning on', learning(True), True)
    if lang == 'zh': wait(rime_ready, 60)
    check(f'{lang}: learning on again keeps what was learned', first(), picked)
    check(f'{lang}: the same pick with learning on', nth(3), other)
    # Learned, it moves up from 3rd (Rime may keep the word committed more often ahead of it).
    check(f'{lang}: learning on again learns it', other in (first(), nth(2)), True)
    learned[lang] = first()
check("Mozc's config1.db untouched by learning off and on", config1(), before)
# Restrictions SebType didn't write (no SebType comment; NO_HISTORY with Chinese's learning on) are the
# person's own: a migration leaves them, and learning on (#374).
with open(RIME_PATCH) as f: patch = f.read()
with open(CONFIG1, 'rb') as f: cfg = f.read()
def old_settings(rime_line):
    with open(RIME_PATCH, 'w') as f: f.write(re.sub(r'^patch:\n', f'patch:\n  {rime_line}\n', patch, count=1, flags=re.M))
    with open(CONFIG1, 'wb') as f: f.write(cfg + b'\x90\x03\x02')  # history_learning_level (50): NO_HISTORY
def migrate():
    r = subprocess.run([sys.argv[3], '--migrate'], capture_output=True, text=True, timeout=120)
    return r.returncode, r.stderr
def idle_refresh():  # the migration's deploy and Mozc restart wait until typing is idle (5 s, #373)
    wait(lambda: False, 8); wait(rime_ready, 60); wait(lambda: False, 8)
old_settings('translator/enable_user_dict: false')
check('own restrictions: the migration runs', migrate(), (0, ''))
check('own restrictions: learning stays on', os.path.exists(SETTINGS) and 'On=false' in open(SETTINGS).read(), False)
check("own restrictions: rime-ice's patch keeps them", 'enable_user_dict: false\n' in open(RIME_PATCH).read(), True)
check("own restrictions: Mozc's NO_HISTORY stays", open(CONFIG1, 'rb').read(), cfg + b'\x90\x03\x02')
# An upgrade from a Configurator before #374, whose learning off hid what was learned (rime-ice's
# enable_user_dict, Mozc's NO_HISTORY, as it wrote them): setup's --migrate moves it to sebtype.conf, which
# keeps using it. It comes while 中文 is being typed, which the engines' refresh keeps (#373).
old_settings("translator/enable_user_dict: false  # SebType: don't learn")
call(*CONTROLLER, 'SetConfig', '(sv)', 'fcitx://config/addon/sebtype/deploy', GLib.Variant('s', ''))
call(*CONTROLLER, 'SetConfig', '(sv)', 'fcitx://config/addon/sebtype/mozc', GLib.Variant('s', ''))
hidden = {}
for lang, (first, nth) in LANGS.items():
    call(*SEBTYPE, 'SetLanguage', '(s)', lang)
    if lang == 'zh': wait(rime_ready, 60)
    hidden[lang] = first()
    check(f'{lang}: learning off before #374 hides what was learned', hidden[lang] != learned[lang], True)
call(*SEBTYPE, 'SetLanguage', '(s)', 'zh')
for k in 'shi': tap(k)
check('setup migrates learning off', migrate(), (0, ''))
check('migrating keeps what is being typed', commit([*'shi', 'space']), hidden['zh'])
check('migrated, sebtype.conf has learning off', open(SETTINGS).read().count('[Learning]\nOn=false'), 1)
check("migrated, rime-ice's patch is as before", open(RIME_PATCH).read(), patch)
check("migrated, Mozc's config1.db is as before", open(CONFIG1, 'rb').read(), cfg)
idle_refresh()
for lang, (first, nth) in LANGS.items():
    call(*SEBTYPE, 'SetLanguage', '(s)', lang)
    if lang == 'zh': wait(rime_ready, 60)
    check(f'{lang}: migrated, what was learned is back', first(), learned[lang])
    picked = nth(4)
    check(f'{lang}: migrated, a pick', bool(picked) and picked != learned[lang], True)
    check(f'{lang}: migrated, learning off learns nothing', first(), learned[lang])
check('migrated, nothing left to do', os.path.exists(PENDING), False)
# A migration cut off after it removed Rime's old setting, before Rime read its settings again: the next
# one still has Rime do it.
call(*SEBTYPE, 'SetLanguage', '(s)', 'zh')
old_settings("translator/enable_user_dict: false  # SebType: don't learn")
with open(CONFIG1, 'wb') as f: f.write(cfg)
call(*CONTROLLER, 'SetConfig', '(sv)', 'fcitx://config/addon/sebtype/deploy', GLib.Variant('s', ''))
wait(rime_ready, 60)
check('zh: learning off before #374 hides it again', LANGS['zh'][0](), hidden['zh'])
with open(RIME_PATCH, 'w') as f: f.write(patch)
os.makedirs(os.path.dirname(PENDING), exist_ok=True)
with open(PENDING, 'w') as f: f.write('rime\n')
check('the next migration runs', migrate(), (0, ''))
idle_refresh()
check('zh: after a cut-off migration, what was learned is back', LANGS['zh'][0](), learned['zh'])
check('after a cut-off migration, nothing left to do', os.path.exists(PENDING), False)
check('learning on after the migration', learning(True), True)
# Forgetting 日本語 as the Configurator does (forget_mozc): Mozc restarts at once, saving and closing, then its
# history files go; Mozc closing later (here as Fcitx5 exits) writes nothing back (#373).
HISTORY = [os.path.join(sys.argv[2], f) for f in ('segment.db', 'boundary.db', 'cform.db', '.history.db')]
call(*CONTROLLER, 'SetConfig', '(sv)', 'fcitx://config/addon/sebtype/mozc', GLib.Variant('s', ''))
removed = [f for f in HISTORY if os.path.exists(f)]
for f in removed: os.remove(f)
check('ja: forgetting finds the history Mozc saved as it closed', bool(removed), True)
fcitx.terminate(); fcitx.wait(10)
check('ja: forgotten history stays gone after Mozc closes', [f for f in HISTORY if os.path.exists(f)], [])
sys.exit(0 if ok else 1)
PY
  local rc=$? p
  for p in $(pgrep -x fcitx5); do grep -qzx "HOME=$h" "/proc/$p/environ" 2>/dev/null && kill "$p"; done
  return $rc
}
if command -v fcitx5 dbus-run-session >/dev/null && python3 -c 'from gi.repository import Gio' 2>/dev/null; then
  check private-field private_field
else result SKIP private-field "needs fcitx5, dbus-run-session and python3-gobject"
fi

# fcitx5-rime beside SebType (#542): setup on an account with SebType installed and Rime in the running Fcitx5's
# first group and another says, with the first group's change, that Rime won't type Chinese, warns of the other
# group by its name, and gives Rime its name back from an older setup's 中文; from the profile, with two other
# groups, it names both, also in a dry run, which leaves the first group's Rime for now. A private Fcitx5 (as above) asked to load
# both, with Rime picked first, loads no fcitx5-rime, also when fcitx5-rime is installed while it runs and found
# at a Refresh, so it runs no second librime on Rime's folder, and SebType's 中文 learns a pick. With both, the
# librime second to open rime_ice.userdb found it locked (one LevelDB, #532) or, with a LevelDB of each (#554),
# both opened it to write, which LevelDB never allows. Without SebType (removed), the same account's fcitx5-rime types.
both_rimes() {
  local h=$fake/both-rimes o rc
  mkdir -p "$h/.local/share/fcitx5/inputmethod"
  printf '[InputMethod]\nName=中文\nIcon=fcitx-rime\nLabel=中文\nLangCode=zh\nAddon=rime\nConfigurable=True\n' > "$h/.local/share/fcitx5/inputmethod/rime.conf"
  cp "$fake/group" "$fake/group.kept" 2>/dev/null; cp "$fake/sebtype" "$fake/sebtype.kept" 2>/dev/null
  echo -n "$SEBTYPE_VERSION-$SEBTYPE_RPM_RELEASE" > "$fake/sebtype"
  # A zh Fcitx5's first group, 默认, which busctl's plain output escapes, and a name with a space and quotes.
  echo '{"type":"as","data":[["默认","My \"Rime\" =1"]]}' > "$fake/groups"
  echo '{"type":"sa(ss)","data":["us",[["keyboard-us",""],["rime",""]]]}' > "$fake/group"
  echo '{"type":"sa(ss)","data":["us",[["rime",""]]]}' > "$fake/group-My \"Rime\" =1"
  o=$(fake_run < /dev/null); rc=$?; echo "$o"
  # The same from the profile when Fcitx5 doesn't run, in a second account.
  local h2=$fake/both-rimes-profile o2 o3 two q
  mkdir -p "$h2/.config/fcitx5"
  printf '[Groups/0]\nName=Default\nDefault Layout=us\nDefaultIM=rime\n\n[Groups/0/Items/0]\nName=rime\nLayout=\n\n[Groups/1]\nName=My=Rime\nDefault Layout=us\nDefaultIM=rime\n\n[Groups/1/Items/0]\nName=rime\nLayout=\n\n[Groups/2]\nName=Bob'"'"'s\nDefault Layout=us\nDefaultIM=rime\n\n[Groups/2/Items/0]\nName=rime\nLayout=\n\n[GroupOrder]\n0=Default\n1=My=Rime\n2=Bob'"'"'s\n' \
    > "$h2/.config/fcitx5/profile"
  touch "$fake/no-fcitx"
  o3=$(h=$h2 fake_run --dry-run < /dev/null) || rc=1; echo "$o3"
  o2=$(h=$h2 fake_run < /dev/null) || rc=1; echo "$o2"
  # A dry run before setup installs SebType says it as the run would.
  # (Where SebType isn't installed, as in a kde-emu session, there is nothing to hide.)
  local o4 hide=()
  [[ -e /usr/lib64/fcitx5/sebtype.so ]] && hide=(bwrap --dev-bind / / --ro-bind /dev/null /usr/lib64/fcitx5/sebtype.so)
  rm "$fake/sebtype"; o4=$(h=$h2 fake_run --dry-run < /dev/null) || rc=1; rm "$fake/no-fcitx"; echo "$o4"
  rm -f "$fake/groups" "$fake/group-My \"Rime\" =1" "$fake/sebtype" "$fake/group"
  mv "$fake/group.kept" "$fake/group" 2>/dev/null; mv "$fake/sebtype.kept" "$fake/sebtype" 2>/dev/null
  ((rc == 0)) &&
    grep -q "^change: make SebType's input method the one in Fcitx5 input method group 默认, .*)$" <<<"$o" &&
    grep -q "^  Rime (fcitx5-rime) won't type Chinese beside SebType: to use it again after removing SebType, add it back, or run .*setup-ime.sh --undo-all before removing SebType to get back your groups from before it (see https://.*#removing-sebtype)$" <<<"$o" &&
    [[ $(grep -c '^warning: Rime in' <<<"$o") == 1 ]] &&
    grep -qF "warning: Rime in input method group \"My \"Rime\" =1\" won't type Chinese while SebType is installed. Type Chinese with SebType's 中文: Use SebType on SebType Configurator's About page puts it in Rime's place and keeps the other input methods. Or remove the group: busctl --user call org.fcitx.Fcitx5 /controller org.fcitx.Fcitx.Controller1 RemoveInputMethodGroup s My\\ \\\"Rime\\\"\\ =1" <<<"$o" &&
    grep -q 'SetInputMethodGroupInfo ssa(ss) 默认 us 1 sebtype $' "$fake/set.log" &&
    grep -q '^change: give Rime (fcitx5-rime) its own name back' <<<"$o" &&
    [[ ! -e $h/.local/share/fcitx5/inputmethod/rime.conf ]] &&
    grep -q "^change: set SebType as the input method in .*)$" <<<"$o2" &&
    grep -q "^  Rime (fcitx5-rime) won't type Chinese" <<<"$o2" &&
    q=\' && two="^warning: Rime in input method groups \"My=Rime\", \"Bob${q}s\" won${q}t type Chinese .*\\. Or remove the groups: busctl .* s My=Rime; busctl .* s Bob\\\\${q}s\$" &&
    [[ $(grep -c '^warning: Rime in' <<<"$o2") == 1 ]] && grep -q "$two" <<<"$o2" &&
    [[ $(grep -c '^warning: Rime in' <<<"$o3") == 1 ]] && grep -q "$two" <<<"$o3" &&
    grep -q "^would: install SebType's input method" <<<"$o4" && grep -q "$two" <<<"$o4" ||
    return 1
  mkdir -p "$h/.config/fcitx5"
  printf '[Groups/0]\nName=Default\nDefault Layout=us\nDefaultIM=sebtype\n\n[Groups/0/Items/0]\nName=sebtype\nLayout=\n\n[Groups/0/Items/1]\nName=rime\nLayout=\n\n[GroupOrder]\n0=Default\n' \
    > "$h/.config/fcitx5/profile"
  # Fcitx5's add-on folder without fcitx5-rime's entry until the test installs it there.
  mkdir -p "$h/addon"; cp /usr/share/fcitx5/addon/*.conf "$h/addon/"; mv "$h/addon/rime.conf" "$h/rime-addon.conf"
  # SebType's add-on folder, writable: the test takes SebType's entry away and back.
  mkdir -p "$h/own-addon"; cp "$own"/usr/share/fcitx5/addon/*.conf "$h/own-addon/"
  private_bus "$h" 600 "${own_fcitx[@]}" --bind "$h/addon" /usr/share/fcitx5/addon \
    --bind "$h/own-addon" "$own/usr/share/fcitx5/addon" \
    python3 -u - "$out/fcitx5-both-rimes" "$h/rime-addon.conf" <<'PY'
import os, shutil, subprocess, sys, time
from gi.repository import Gio, GLib

bus = Gio.bus_get_sync(Gio.BusType.SESSION)
def call(path, iface, method, sig=None, *args):  # never D-Bus-activates a second, default Fcitx5
    return bus.call_sync('org.fcitx.Fcitx5', path, iface, method, GLib.Variant(sig, args) if sig else None,
                         None, Gio.DBusCallFlags.NO_AUTO_START, 10000, None).unpack()
CONTROLLER, IC, SEBTYPE = ('/controller', 'org.fcitx.Fcitx.Controller1'), 'org.fcitx.Fcitx.InputContext1', ('/sebtype', 'org.sebtype.Core1')
def wait(cond, secs):
    end = time.time() + secs
    while time.time() < end and not cond():
        GLib.MainContext.default().iteration(False); time.sleep(0.02)
    return cond()
def up():
    try: call(*CONTROLLER, 'CurrentInputMethod'); return True
    except GLib.Error: return False
KEYS = {'space': (0x20, 65), 'Escape': (0xff1b, 9), '2': (0x32, 11), '3': (0x33, 12), '4': (0x34, 13),
        **{c: (ord(c), code) for row, first in (('qwertyuiop', 24), ('asdfghjkl', 38), ('zxcvbnm', 52))
           for code, c in enumerate(row, first)}}
committed = []
def start(addons, log):
    fcitx = subprocess.Popen(['fcitx5', '-k', '--disable=all', '--enable=dbus,dbusfrontend,keyboard,' + addons],
                             stdout=subprocess.DEVNULL, stderr=open(log, 'w'))
    wait(up, 10)
    ic, _ = call('/org/freedesktop/portal/inputmethod', 'org.fcitx.Fcitx.InputMethod1', 'CreateInputContext',
                 '(a(ss))', [('program', 'sebtype-test')])
    def on_signal(_c, _s, _p, _i, name, params):
        if name == 'CommitString': committed.append(params.unpack()[0])
    bus.signal_subscribe(None, IC, None, ic, None, 0, on_signal)
    call(ic, IC, 'SetCapability', '(t)', 1 << 1 | 1 << 4 | 1 << 39)
    call(ic, IC, 'FocusIn')
    return fcitx, ic
def tap(ic, name):
    for release in (False, True):
        call(ic, IC, 'ProcessKeyEvent', '(uuubu)', *KEYS[name], 0, release, 0)
        wait(lambda: False, 0.03)
def commit(ic, keys):
    committed.clear()
    for k in keys: tap(ic, k)
    wait(lambda: committed, 3)
    return ''.join(committed)
def ready(ic):  # Rime deploys on first use and takes no keys until then; SebType's pinyin shows in its panel
    return not commit(ic, [*'ni', 'space']).isascii()

ok = True
def check(name, got, want):
    global ok
    ok &= got == want
    print('PASS' if got == want else 'FAIL', name, '' if got == want else f'got {got!r}, want {want!r}')

# fcitx5-rime installed while SebType's Fcitx5 runs, which finds it at a Refresh.
log = sys.argv[1] + '-installed.log'
fcitx, ic = start('sebtype,rime', log)
def listed(): return any(im[0] == 'rime' for im in call(*CONTROLLER, 'AvailableInputMethods')[0])
check('fcitx5-rime not installed yet', listed(), False)
shutil.copy(sys.argv[2], '/usr/share/fcitx5/addon/rime.conf')
call(*CONTROLLER, 'Refresh')
check('fcitx5-rime found at the Refresh', wait(listed, 5), True)
wait(lambda: False, 1)
# Fcitx5 dropped Rime from the group at its start, not knowing it: added back, as the person would.
call(*CONTROLLER, 'SetInputMethodGroupInfo', '(ssa(ss))', 'Default', 'us', [('sebtype', ''), ('rime', '')])
call(*CONTROLLER, 'SetCurrentIM', '(s)', 'rime')
wait(lambda: ready(ic), 20)
fcitx.terminate(); fcitx.wait(10)
check('Fcitx5 loaded no fcitx5-rime installed beside SebType', 'Loaded addon rime' in open(log).read(), False)

# The same with Rime picked as soon as the Refresh returns, with no wait for SebType to turn it off.
os.remove('/usr/share/fcitx5/addon/rime.conf')
log = sys.argv[1] + '-at-once.log'
fcitx, ic = start('sebtype,rime', log)
shutil.copy(sys.argv[2], '/usr/share/fcitx5/addon/rime.conf')
call(*CONTROLLER, 'Refresh')
def pick():
    call(*CONTROLLER, 'SetInputMethodGroupInfo', '(ssa(ss))', 'Default', 'us', [('sebtype', ''), ('rime', '')])
    call(*CONTROLLER, 'SetCurrentIM', '(s)', 'rime')
    return listed()
check('Rime picked right after the Refresh', wait(pick, 5), True)
wait(lambda: ready(ic), 20)
fcitx.terminate(); fcitx.wait(10)
check('Fcitx5 loaded no fcitx5-rime picked right after the Refresh', 'Loaded addon rime' in open(log).read(), False)

log = sys.argv[1] + '.log'
fcitx, ic = start('sebtype,rime', log)
call(*CONTROLLER, 'SetCurrentIM', '(s)', 'rime')
wait(lambda: ready(ic), 60)  # fcitx5-rime, if it loaded, has opened Rime's folder by now
commit(ic, [*'shishi', 'space'])
call(*CONTROLLER, 'SetCurrentIM', '(s)', 'sebtype')
call(*SEBTYPE, 'SetLanguage', '(s)', 'zh')
check("SebType's Rime deployed", wait(lambda: ready(ic), 90), True)
top = commit(ic, [*'shishi', 'space'])
picked = commit(ic, [*'shishi', '4'])
check('a 4th candidate picked', bool(picked) and picked != top, True)
check("SebType's 中文 learns it, with fcitx5-rime asked for too", commit(ic, [*'shishi', 'space']), picked)
fcitx.terminate(); fcitx.wait(10)
check('Fcitx5 loaded no fcitx5-rime beside SebType', 'Loaded addon rime' in open(log).read(), False)
check('no librime found rime_ice.userdb locked by the other', 'LOCK: already held by process' in open(log).read(), False)

# fcitx5-rime in use before SebType is installed without setup (whose restart would load SebType first), which
# Fcitx5 then finds at a Refresh: fcitx5-rime has Rime's folder open, so SebType's 中文 opens no second librime
# on it (its typing Chinese means it did). A lock error can't tell: each librime has a LevelDB of its own.
# Its entry in SebType's folder, and in the system's when this PC has SebType installed.
confs = [c for c in (os.path.join(os.environ['XDG_DATA_DIRS'].split(':')[0], 'fcitx5/addon/sebtype.conf'),
                     '/usr/share/fcitx5/addon/sebtype.conf') if os.path.exists(c)]
for c in confs: os.rename(c, c + '.off')
log = sys.argv[1] + '-rime-first.log'
fcitx, ic = start('sebtype,rime', log)
call(*CONTROLLER, 'SetInputMethodGroupInfo', '(ssa(ss))', 'Default', 'us', [('rime', '')])
call(*CONTROLLER, 'SetCurrentIM', '(s)', 'rime')
check('fcitx5-rime types before SebType is installed', wait(lambda: ready(ic), 90), True)
for c in confs: os.rename(c + '.off', c)
call(*CONTROLLER, 'Refresh')
def sebtype_listed(): return any(im[0] == 'sebtype' for im in call(*CONTROLLER, 'AvailableInputMethods')[0])
check('SebType found at the Refresh', wait(sebtype_listed, 10), True)
call(*CONTROLLER, 'SetInputMethodGroupInfo', '(ssa(ss))', 'Default', 'us', [('rime', ''), ('sebtype', '')])
call(*CONTROLLER, 'SetCurrentIM', '(s)', 'sebtype')
call(*SEBTYPE, 'SetLanguage', '(s)', 'zh')
check("SebType's 中文 opened no librime beside fcitx5-rime's", wait(lambda: ready(ic), 30), False)
fcitx.terminate(); fcitx.wait(10)

log = sys.argv[1] + '-removed.log'
fcitx, ic = start('rime', log)
call(*CONTROLLER, 'SetCurrentIM', '(s)', 'rime')
check('without SebType, fcitx5-rime types', wait(lambda: ready(ic), 90), True)
fcitx.terminate(); fcitx.wait(10)
sys.exit(0 if ok else 1)
PY
  local rc=$? p
  for p in $(pgrep -x fcitx5); do grep -qzx "HOME=$h" "/proc/$p/environ" 2>/dev/null && kill "$p"; done
  return $rc
}
# A group Fcitx5 can't read (gone since the list, or a failed call) fails the whole read of the running groups:
# never a line with two groups' fields, which named the wrong group in the warning's remove command.
group_read_fails() {
  local fns
  fns=$(sed -n '/^call() {/p; /^running_groups() {/,/^}/p; /^rime_groups() {/,/^}/p' setup-ime.sh)
  # shellcheck disable=SC2016  # the fake's own script
  bash -c 'set -euo pipefail; eval "$1"
    fcitx_on_dbus() { true; }
    call() { case "$*" in
      *AvailableInputMethods*) echo "\"sebtype\"" ;;
      *InputMethodGroups*) echo "{\"type\":\"as\",\"data\":[[\"Work\",\"Other\"]]}" ;;
      *"s Work") return 1 ;;
      *) echo "{\"type\":\"sa(ss)\",\"data\":[\"us\",[[\"rime\",\"\"]]]}" ;;
    esac; }
    ! out=$(rime_groups 2>/dev/null) && [[ -z $out ]] && [[ $(running_groups 1 2>/dev/null; echo "$?") == 1 ]]' _ "$fns"
}
check group-read-fails group_read_fails
if command -v fcitx5 dbus-run-session >/dev/null && python3 -c 'from gi.repository import Gio' 2>/dev/null &&
  [[ -f /usr/lib64/fcitx5/librime.so ]]; then
  check fcitx5-rime-beside-sebtype both_rimes
else result SKIP fcitx5-rime-beside-sebtype "needs fcitx5, fcitx5-rime, dbus-run-session and python3-gobject"
fi

# Win+Space and the tray menu (#92, #93, #117): a private Fcitx5 (as above) with SebType's input method
# (#190; SebType's Chinese data) on a fourth fake account set up by setup-ime.sh, which also puts SebType's
# tray in place of Fcitx5's, and a stand-in for Plasma's tray (a StatusNotifierWatcher on that bus) that
# reads and clicks the menu. The menu
# reads English · 中文 · 日本語 with SebType's icon names, then the active language's one switch with its
# key (中文 简 → 繁, 日本語 あ → ア, English none), which a click flips, then Fcitx5's Restart and Exit; Fcitx5's clipboard,
# Unicode and quick phrase hotkeys reach the app (#182); Win+Space toggles English and the last other language, also
# while Super stays held; a menu pick becomes the one Win+Space returns to; Rime's Shift tap still
# switches its English mode, and a Shift tap in English switches nothing.
win_space() {
  local h=$fake/menu
  mkdir -p "$h/.config/fcitx5"
  fake_run < /dev/null > /dev/null || return 1
  printf '[Groups/0]\nName=Default\nDefault Layout=us\nDefaultIM=sebtype\n\n[Groups/0/Items/0]\nName=sebtype\nLayout=\n\n[GroupOrder]\n0=Default\n' \
    > "$h/.config/fcitx5/profile"
  private_bus "$h" 120 "${own_fcitx[@]}" python3 -W ignore - "$fake/fcitx5-menu.log" <<'PY'
import glob, subprocess, sys, time
import gi
gi.require_version('GdkPixbuf', '2.0')
from gi.repository import Gio, GLib, GdkPixbuf

bus = Gio.bus_get_sync(Gio.BusType.SESSION)
WATCHER = Gio.DBusNodeInfo.new_for_xml("""<node><interface name="org.kde.StatusNotifierWatcher">
  <method name="RegisterStatusNotifierItem"><arg type="s" direction="in"/></method>
  <property name="IsStatusNotifierHostRegistered" type="b" access="read"/>
  <property name="ProtocolVersion" type="i" access="read"/></interface></node>""").interfaces[0]
items = []
def on_method(_c, sender, _p, _i, _name, _params, inv):
    items.append(sender); inv.return_value(None)
def on_prop(_c, _s, _p, _i, name):
    return GLib.Variant('b', True) if name == 'IsStatusNotifierHostRegistered' else GLib.Variant('i', 0)
bus.register_object('/StatusNotifierWatcher', WATCHER, on_method, on_prop, None)
Gio.bus_own_name_on_connection(bus, 'org.kde.StatusNotifierWatcher', 0, None, None)
# classicui is what turns the tray item (notificationitem, SebType's by the fake account's add-on entry) on.
fcitx = subprocess.Popen(['fcitx5', '-k', '--disable=all', '--enable=dbus,dbusfrontend,keyboard,sebtype,classicui,notificationitem,clipboard,unicode,quickphrase'],
                         stdout=subprocess.DEVNULL, stderr=open(sys.argv[1], 'w'))
def wait(cond, secs):  # cond may type a key, so it runs once per try: asking again after a hit would undo it
    end = time.time() + secs
    while True:
        if cond(): return True
        if time.time() >= end: return False
        GLib.MainContext.default().iteration(False); time.sleep(0.01)
def call(dest, path, iface, method, sig=None, *args):  # never D-Bus-activates a second, default Fcitx5
    return bus.call_sync(dest, path, iface, method, GLib.Variant(sig, args) if sig else None,
                         None, Gio.DBusCallFlags.NO_AUTO_START, 10000, None).unpack()
FCITX, IC, MENU = 'org.fcitx.Fcitx5', 'org.fcitx.Fcitx.InputContext1', 'com.canonical.dbusmenu'
CONTROLLER = (FCITX, '/controller', 'org.fcitx.Fcitx.Controller1')
def up():
    try: call(*CONTROLLER, 'CurrentInputMethod'); return True
    except GLib.Error: return False
wait(up, 10)
ic, _ = call(FCITX, '/org/freedesktop/portal/inputmethod', 'org.fcitx.Fcitx.InputMethod1', 'CreateInputContext',
             '(a(ss))', [('program', 'sebtype-test')])
preedit = ['', '']  # in the app's text, in the pinyin row (#464)
def on_preedit(_c, _s, _p, _i, name, params):
    if name == 'UpdateFormattedPreedit': preedit[0] = ''.join(s for s, _ in params.unpack()[0])
    elif name == 'UpdateClientSideUI': preedit[1] = ''.join(s for s, _ in params.unpack()[0])
bus.signal_subscribe(None, IC, None, ic, None, 0, on_preedit)
call(FCITX, ic, IC, 'SetCapability', '(t)', 1 << 1 | 1 << 4 | 1 << 39)
call(FCITX, ic, IC, 'FocusIn')
SUPER, SHIFT = 0x40, 1
SEBTYPE = (FCITX, '/sebtype', 'org.sebtype.Core1')
IMS = {'en': 'keyboard-us', 'zh': 'rime', 'ja': 'mozc'}  # the language, by the input method it was before
im = lambda: IMS[call(*SEBTYPE, 'State')[0]]
def key(sym, code, state=0, release=False):  # True when Fcitx5 took the key
    taken = call(FCITX, ic, IC, 'ProcessKeyEvent', '(uuubu)', sym, code, state, release, 0)[0]
    wait(lambda: False, 0.05)
    return taken
def taken(sym, code, state):  # a chord: True when Fcitx5 took it, False when it reaches the app
    t = key(sym, code, state); key(sym, code, state, True)
    key(0xff1b, 9); key(0xff1b, 9, 0, True)  # Escape closes whatever it opened
    return t
def win_space(taps=1):  # Super held, Space tapped
    key(0xffeb, 133)
    for _ in range(taps): key(0x20, 65, SUPER); key(0x20, 65, SUPER, True)
    key(0xffeb, 133, SUPER, True)
    return im()
def shift_tap():
    key(0xffe1, 50); key(0xffe1, 50, SHIFT, True)
NAMES = {'keyboard-us': 'English', 'rime': '中文', 'mozc': '日本語'}

ok = True
def check(name, got, want):
    global ok
    ok &= got == want
    print('PASS' if got == want else 'FAIL', name, '' if got == want else f'got {got!r}, want {want!r}')

check('tray item registered', bool(wait(lambda: items, 10)), True)
sni = items[0]
menu = call(sni, '/StatusNotifierItem', 'org.freedesktop.DBus.Properties', 'Get', '(ss)', 'org.kde.StatusNotifierItem', 'Menu')[0]
def menu_items():  # (id, properties) of the menu's items
    call(sni, menu, MENU, 'AboutToShow', '(i)', 0); wait(lambda: False, 0.2)
    return [(i, p) for i, p, _ in call(sni, menu, MENU, 'GetLayout', '(iias)', 0, 1, [])[1][2]]
def entries():  # (id, label, icon) of the menu's input methods: the items with a radio mark
    return [(i, p.get('label'), p.get('icon-name')) for i, p in menu_items() if 'toggle-state' in p]
# SebType's tray has no Input Method Settings item (#182, #190)
LANGUAGES, FCITX_OWN = ['English', '中文', '日本語', '-'], ['Restart', 'Exit']
def switches():  # labels between the input methods and Fcitx5's own items, '-' for a separator
    labels = [p.get('label', '-') for _, p in menu_items()]
    if labels[:4] != LANGUAGES or labels[-2:] != FCITX_OWN or 'Input Method Settings' in labels: return f'menu {labels!r}'
    return labels[4:-2]
def click(label):  # clicks a menu item, returns the switches after it
    i = next(i for i, p in menu_items() if p.get('label') == label)
    call(sni, menu, MENU, 'Event', '(isvu)', i, 'clicked', GLib.Variant('i', 0), 0)
    wait(lambda: False, 0.3)
    return switches()
def pick(name):  # clicks the input method in the tray menu
    i = next(i for i, label, _ in entries() if label == NAMES[name])
    call(sni, menu, MENU, 'Event', '(isvu)', i, 'clicked', GLib.Variant('i', 0), 0)
    wait(lambda: im() == name, 2)
    return im()

check('menu reads English · 中文 · 日本語 with SebType icon names', [e[1:] for e in entries()],
      [('English', 'sebtype-en'), ('中文', 'sebtype-zh'), ('日本語', 'sebtype-hira')])
check('starts in English', im(), 'keyboard-us')
# The tray item has no icon name but English's key at every size pc/icons draws, pixel for pixel, so a tray
# takes the one for its size and scaling as it is (#441).
def straight_argb(png):  # GdkPixbuf's RGBA rows as the item's ARGB
    px, w, n, stride = png.get_pixels(), png.get_width(), png.get_n_channels(), png.get_rowstride()
    return b''.join(bytes((r[x + 3], r[x], r[x + 1], r[x + 2])) for y in range(png.get_height())
                    for r in [px[y * stride:y * stride + w * n]] for x in range(0, w * n, n))
item = call(sni, '/StatusNotifierItem', 'org.freedesktop.DBus.Properties', 'GetAll', '(s)', 'org.kde.StatusNotifierItem')[0]
pngs = {GdkPixbuf.Pixbuf.new_from_file(p).get_width(): GdkPixbuf.Pixbuf.new_from_file(p) for p in glob.glob('../icons/*/en.png')}
check('tray item sends English at every size as pixmaps, no icon name',
      (item['IconName'], sorted((w, h, bytes(d) == straight_argb(pngs[w])) for w, h, d in item['IconPixmap'])),
      ('', [(w, w, True) for w in sorted(pngs)]))
CTRL, ALT = 4, 8
check("Fcitx5's own hotkeys reach the app: Ctrl+; Ctrl+Alt+Shift+U Ctrl+Shift+U Super+` Super+;",
      [taken(0x3b, 47, CTRL), taken(0x55, 30, CTRL | ALT | SHIFT), taken(0x55, 30, CTRL | SHIFT),
       taken(0x60, 49, SUPER), taken(0x3b, 47, SUPER)], [False] * 5)
check('English has no switch in the menu', switches(), [])
shift_tap(); check('Shift tap in English switches nothing', im(), 'keyboard-us')
check('Win+Space goes to 中文', win_space(), 'rime')
check('Win+Space is English again', win_space(), 'keyboard-us')
check('Win+Space twice with Super held toggles there and back', win_space(2), 'keyboard-us')
check('menu picks 日本語', pick('mozc'), 'mozc')
check('Win+Space from 日本語 is English', win_space(), 'keyboard-us')
check('Win+Space returns to 日本語', win_space(), 'mozc')
check('menu picks 中文', pick('rime'), 'rime')
check('Win+Space from 中文 is English', win_space(), 'keyboard-us')
check('Win+Space returns to 中文', win_space(), 'rime')
# The input method's language is the current one, as rime's (zh) and mozc's (ja) were: classicui draws the
# Chinese or Japanese forms of a glyph by it
lang_code = lambda: next(m[5] for m in call(*CONTROLLER, 'AvailableInputMethods')[0] if m[0] == 'sebtype')
check('its language is zh in 中文', lang_code(), 'zh')
pick('mozc'); pick('keyboard-us')
check('after picking 日本語 then English, Win+Space returns to 日本語', win_space(), 'mozc')
check('its language is ja in 日本語', lang_code(), 'ja')
KANA, HIRA = 'あ → ア\tAlt+`', 'ア → あ\tAlt+`'
check('日本語 has one switch, あ → ア', switches(), [KANA, '-'])
check('clicking it switches to ア', click(KANA), [HIRA, '-'])
check('clicking again is あ', click(HIRA), [KANA, '-'])
pick('rime')
def rime_ready():  # Rime deploys on first use and takes no keys until then: n shows a preedit once it does
    key(0x6e, 57); key(0x6e, 57, 0, True)
    return wait(lambda: 'n' in preedit, 0.5)
check('Rime deployed', wait(rime_ready, 60), True)
key(0xff1b, 9); key(0xff1b, 9, 0, True)
HANT, HANS = '简 → 繁\tCtrl+Shift+F', '繁 → 简\tCtrl+Shift+F'
check('中文 has one switch, 简 → 繁', switches(), [HANT, '-'])
check('clicking it switches to 繁', click(HANT), [HANS, '-'])
check('clicking again is 简', click(HANS), [HANT, '-'])
ascii_mode = lambda: call(*SEBTYPE, 'State')[1]
shift_tap(); check('Shift tap in 中文 turns its English mode on', (ascii_mode(), im()), (True, 'rime'))
shift_tap(); check('Shift tap again turns it off', (ascii_mode(), im()), (False, 'rime'))
fcitx.terminate(); fcitx.wait(10)
sys.exit(0 if ok else 1)
PY
  local rc=$? p
  for p in $(pgrep -x fcitx5); do
    grep -qzx "HOME=$h" "/proc/$p/environ" 2>/dev/null && kill "$p"
  done
  return $rc
}
if command -v fcitx5 dbus-run-session >/dev/null && python3 -c 'from gi.repository import Gio' 2>/dev/null; then
  check win-space-and-tray-menu win_space
else result SKIP win-space-and-tray-menu "needs fcitx5, dbus-run-session and python3-gobject"
fi

# Each app keeps its own language (#665), by its program name as Fcitx5's per-program state: a browser switched
# to 中文 with a word typed, then an editor focused, which starts in English and gets its keys and none of the
# browser's typing; the browser is in 中文 again, an editor switched to 中文 stays so, and a
# new app (a game) starts in English. Win+Space in an app that used none returns to the language last used.
per_app() {
  local h=$fake/menu
  mkdir -p "$h/.config/fcitx5"
  fake_run < /dev/null > /dev/null || return 1
  printf '[Groups/0]\nName=Default\nDefault Layout=us\nDefaultIM=sebtype\n\n[Groups/0/Items/0]\nName=sebtype\nLayout=\n\n[GroupOrder]\n0=Default\n' \
    > "$h/.config/fcitx5/profile"
  private_bus "$h" 120 "${own_fcitx[@]}" python3 -W ignore - "$fake/fcitx5-per-app.log" <<'PY'
import subprocess, sys, time
from gi.repository import Gio, GLib

bus = Gio.bus_get_sync(Gio.BusType.SESSION)
fcitx = subprocess.Popen(['fcitx5', '-k', '--disable=all', '--enable=dbus,dbusfrontend,keyboard,sebtype'],
                         stdout=subprocess.DEVNULL, stderr=open(sys.argv[1], 'w'))
def wait(cond, secs):
    end = time.time() + secs
    while True:
        if cond(): return True
        if time.time() >= end: return False
        GLib.MainContext.default().iteration(False); time.sleep(0.01)
FCITX, IC = 'org.fcitx.Fcitx5', 'org.fcitx.Fcitx.InputContext1'
def call(path, iface, method, sig=None, *args):
    return bus.call_sync(FCITX, path, iface, method, GLib.Variant(sig, args) if sig else None,
                         None, Gio.DBusCallFlags.NO_AUTO_START, 10000, None).unpack()
def up():
    try: call('/sebtype', 'org.sebtype.Core1', 'State'); return True
    except GLib.Error: return False
wait(up, 10)
seen = {}  # per app: its commits and whether a popup showed
def app(program):
    ic, _ = call('/org/freedesktop/portal/inputmethod', 'org.fcitx.Fcitx.InputMethod1', 'CreateInputContext',
                 '(a(ss))', [('program', program)])
    seen[ic] = {'commit': '', 'preedit': ''}
    def on(_c, _s, _p, _i, name, params):
        if name == 'CommitString': seen[ic]['commit'] += params.unpack()[0]
        # in the app's text or the pinyin row (#464)
        elif name in ('UpdateFormattedPreedit', 'UpdateClientSideUI'):
            seen[ic]['preedit'] = ''.join(s for s, _ in params.unpack()[0])
    bus.signal_subscribe(None, IC, None, ic, None, 0, on)
    call(ic, IC, 'SetCapability', '(t)', 1 << 1 | 1 << 4 | 1 << 39)
    return ic
focused = [None]
def focus(ic):  # as a window manager moves it: these contexts share no focus group, so the last one is let go
    if focused[0]: call(focused[0], IC, 'FocusOut')
    focused[0] = ic; call(ic, IC, 'FocusIn'); wait(lambda: False, 0.1)
def key(ic, sym, code, state=0):  # pressed and let go: whether the press was taken
    taken = call(ic, IC, 'ProcessKeyEvent', '(uuubu)', sym, code, state, False, 0)[0]
    call(ic, IC, 'ProcessKeyEvent', '(uuubu)', sym, code, state, True, 0); wait(lambda: False, 0.05)
    return taken
def win_space(ic):
    call(ic, IC, 'ProcessKeyEvent', '(uuubu)', 0xffeb, 133, 0, False, 0)
    key(ic, 0x20, 65, 0x40)
    call(ic, IC, 'ProcessKeyEvent', '(uuubu)', 0xffeb, 133, 0x40, True, 0)
lang = lambda: call('/sebtype', 'org.sebtype.Core1', 'State')[0]
ok = True
def check(name, got, want):
    global ok
    ok &= got == want
    print('PASS' if got == want else 'FAIL', name, '' if got == want else f'got {got!r}, want {want!r}')

browser, editor = app('firefox'), app('kate')
focus(browser); win_space(browser)
check('the browser switches to 中文', lang(), 'zh')
def rime_ready():  # Rime deploys on first use and takes no keys until then
    key(browser, 0x6e, 57)
    return wait(lambda: 'n' in seen[browser]['preedit'], 0.5)
check('Rime deployed', wait(rime_ready, 60), True)
focus(editor)
check('a new app starts in English', lang(), 'en')
check('its keys reach it: w a s d', [key(editor, s, c) for s, c in ((0x77, 25), (0x61, 38), (0x73, 39), (0x64, 40))], [False] * 4)
check("none of the browser's typing goes into it", seen[editor]['commit'], '')
focus(browser)
check('the browser is in 中文 again', lang(), 'zh')
focus(editor); win_space(editor)
check("Win+Space in the editor goes to the language last used", lang(), 'zh')
focus(browser); win_space(browser)
check('the browser back in English', lang(), 'en')
focus(editor)
check('the editor stays in 中文', lang(), 'zh')
game = app('game')
focus(game)
check('a game started now is in English', lang(), 'en')
check('its H G F reach it', [key(game, s, c) for s, c in ((0x68, 43), (0x67, 42), (0x66, 41))], [False] * 3)
fcitx.terminate(); fcitx.wait(10)
sys.exit(0 if ok else 1)
PY
  local rc=$? p
  for p in $(pgrep -x fcitx5); do
    grep -qzx "HOME=$h" "/proc/$p/environ" 2>/dev/null && kill "$p"
  done
  return $rc
}
if command -v fcitx5 dbus-run-session >/dev/null && python3 -c 'from gi.repository import Gio' 2>/dev/null; then
  check per-app-language per_app
else result SKIP per-app-language "needs fcitx5, dbus-run-session and python3-gobject"
fi

rerun() {
  echo 'XMODIFIERS=@im=fcitx' > "$fake/session-env"
  local o; o=$(fake_run < /dev/null) || return 1; echo "$o"
  grep -q '^done: 1 change(s)' <<<"$o" && grep -q "install SebType's input method" <<<"$o"
}
check rerun-only-asks-for-missing-package rerun

# SebType's input method (#190) is installed after a yes, and a rerun leaves it. The RPM is a placeholder.
sebtype_install() {
  local o; rm -f "$fake/sudo.log"; : > "$fake/sebtype"
  o=$(echo y | fake_run) || return 1; echo "$o"
  grep -q "^change: install SebType's input method" <<<"$o" &&
    [[ $(cat "$fake/sudo.log") == "sudo dnf install -y $h/scratch/SebType/cache/sebtype/${sebtype_rpm##*/}" &&
      $(cat "$fake/sebtype") == "$SEBTYPE_VERSION-$SEBTYPE_RPM_RELEASE" ]] || return 1
  o=$(fake_run < /dev/null) || return 1; echo "$o"
  ! grep -q "SebType's input method" <<<"$o"
}
check sebtype-install sebtype_install

# SebType 0.2.0's librime (#527): setup replaces the old build's packages with Fedora's after a yes, a rerun
# leaves them, --undo-librime does the same once and then nothing, also with no librime installed at all.
old_librime() {
  local old=(librime librime-lua librime-octagram) p o
  set_old() { for p in "${old[@]}"; do echo -n "$LIBRIME_VERSION-$LIBRIME_SEBTYPE_RELEASE" > "$fake/$p"; done; rm -f "$fake/sudo.log"; }
  fedora() { for p in "${old[@]}"; do [[ $(cat "$fake/$p") == "$LIBRIME_VERSION-$LIBRIME_FEDORA_RELEASE" ]] || return 1; done; }
  # Installed, so the one `y` answers this question (as in fcitx5_settings)
  [[ -s $fake/sebtype ]] || echo -n "$SEBTYPE_VERSION-$SEBTYPE_RPM_RELEASE" > "$fake/sebtype"
  set_old
  o=$(echo y | fake_run) || return 1; echo "$o"
  grep -q "^change: replace SebType's old librime librime-lua librime-octagram with Fedora's" <<<"$o" &&
    [[ $(cat "$fake/sudo.log") == "sudo dnf distro-sync -y ${old[*]}" ]] && fedora || return 1
  o=$(fake_run < /dev/null) || return 1; echo "$o"
  ! grep -q "librime" <<<"$o" || return 1
  set_old
  o=$(fake_run --undo-librime < /dev/null) || return 1; echo "$o"
  [[ $(cat "$fake/sudo.log") == "sudo dnf distro-sync -y ${old[*]}" ]] && fedora &&
    o=$(fake_run --undo-librime < /dev/null) && [[ -z $o ]] || return 1
  for p in "${old[@]}"; do : > "$fake/$p"; done
  o=$(fake_run --undo-librime < /dev/null) && [[ -z $o ]] || return 1
  for p in "${old[@]}"; do echo -n "$LIBRIME_VERSION-$LIBRIME_FEDORA_RELEASE" > "$fake/$p"; done
}
check old-librime-replaced old_librime
# Fcitx5's own settings (#182): setup removes kcm-fcitx5 and fcitx5-configtool after a yes, a rerun
# leaves it, and --undo-fcitx5 puts both back.
fcitx5_settings() {
  local o p
  for p in kcm-fcitx5 fcitx5-configtool; do echo -n 5.1.16-1.fc44 > "$fake/$p"; done; rm -f "$fake/sudo.log"
  # Installed, so the one `y` answers this question
  [[ -s $fake/sebtype ]] || echo -n "$SEBTYPE_VERSION-$SEBTYPE_RPM_RELEASE" > "$fake/sebtype"
  o=$(echo y | fake_run) || return 1; echo "$o"
  grep -q "^change: remove kcm-fcitx5 fcitx5-configtool, Fcitx5's own settings" <<<"$o" &&
    [[ $(head -1 "$fake/sudo.log") == 'sudo dnf remove -y kcm-fcitx5 fcitx5-configtool' && ! -s $fake/kcm-fcitx5 && ! -s $fake/fcitx5-configtool ]] || return 1
  o=$(fake_run < /dev/null) || return 1; echo "$o"
  ! grep -q "remove kcm-fcitx5" <<<"$o" || return 1
  o=$(fake_run --undo-fcitx5 < /dev/null) || return 1; echo "$o"
  grep -q 'sudo dnf install -y kcm-fcitx5 fcitx5-configtool' "$fake/sudo.log" && [[ -s $fake/kcm-fcitx5 && -s $fake/fcitx5-configtool ]] || return 1
  : > "$fake/kcm-fcitx5"; : > "$fake/fcitx5-configtool"  # removed again, so the later checks' `y` isn't taken
}
check fcitx5-settings-removed-and-restored fcitx5_settings
check upgrade-from-old-icon-theme old_icon_theme
check undo-configurator-and-reinstall undo_configurator
# A Configurator stuck holding sync's schedule lock (#401): the uninstall waits 30 s for it, then removes
# sync anyway and warns.
undo_lock_held() {
  local s=$h/.local/share/sebtype o t0
  mkdir -p "$s"; : > "$s/schedule.lock"; echo '{}' > "$s/sync.json"
  flock "$s/schedule.lock" sleep 50 & local holder=$!
  sleep 0.5; t0=$SECONDS
  o=$(fake_run --undo-configurator < /dev/null); local rc=$?
  pkill -P "$holder" sleep; wait "$holder"; echo "$o"
  ((rc == 0 && SECONDS - t0 >= 29)) && grep -q "^warning: .*held sync's schedule lock for 30 s" <<<"$o" &&
    [[ ! -e $s/sync.json && ! -e $s/schedule.lock ]] && fake_run < /dev/null > /dev/null
}
check undo-configurator-with-schedule-lock-held undo_lock_held
check undo-names-and-rename undo_names

# SebType's Chinese data over an account's own rime-ice (#102): it replaces the files of the same name,
# removes the dictionary source it has a prebuilt table for, and keeps learned words, settings and the
# user's custom_phrase.txt; a rerun changes nothing. --undo-chinese-data leaves Rime's folder exactly as
# it was (the files setup's other steps patch aside), a second undo changes nothing, and setup installs it again.
chinese_data() {
  local h=$fake/data r o before
  r=$h/.local/share/fcitx5/rime
  mkdir -p "$h/.config" "$r/build" "$r/lua" "$r/sync/pc"
  echo 'schema: { schema_id: rime_ice, name: own }' > "$r/rime_ice.schema.yaml"
  echo 'name: rime_ice' > "$r/rime_ice.dict.yaml"
  echo own > "$r/build/rime_ice.table.bin"; echo own > "$r/lua/own.lua"; echo '我的	wd' > "$r/custom_phrase.txt"
  echo learned > "$r/rime_ice.userdb"; echo 'patch: {}' > "$r/rime_ice.custom.yaml"
  snap() { (cd "$r" && find . \( -name '*.custom.yaml' -prune \) -o \( -type d -printf '%p/\n' \) -o -type f -exec md5sum {} + | sort); }
  before=$(snap)
  o=$(fake_run < /dev/null) || return 1; echo "$o"
  grep -q "^change: install SebType's Chinese data" <<<"$o" && grep -q 'corr:' "$r/rime_ice.schema.yaml" &&
    [[ ! -e $r/rime_ice.dict.yaml && -f $r/lua/sebtype_typo.lua && -f $r/lua/own.lua && $(cat "$r/build/rime_ice.table.bin") != own &&
      $(cat "$r/custom_phrase.txt") == '我的	wd' && $(cat "$r/rime_ice.userdb") == learned ]] || return 1
  o=$(fake_run < /dev/null) || return 1; echo "$o"
  ! grep -q 'Chinese data' <<<"$o" || return 1
  # The file the undo takes last (the manifest's first, as it goes backwards) one the data added, with no old
  # copy: the undo removes it and goes on.
  echo new > "$r/sebtype-added.txt"; sed -i '1i sebtype-added.txt' "$h/.local/share/sebtype/rime-before/files.txt"
  o=$(fake_run --undo-chinese-data < /dev/null) || return 1; echo "$o"
  [[ $(grep -c '^change:' <<<"$o") == 1 && $(snap) == "$before" && ! -e $h/.local/share/sebtype/rime-before ]] || { diff <(echo "$before") <(snap); return 1; }
  o=$(fake_run --undo-chinese-data < /dev/null) && [[ -z $o ]] &&
    o=$(fake_run < /dev/null) && grep -q "^change: install SebType's Chinese data" <<<"$o" && [[ -f $r/lua/sebtype_typo.lua ]]
}
check chinese-data-and-undo chinese_data

# Setup's user part as the sebtype RPM installs it (sebtype-setup, #421), the release's packages installed, on
# a fresh account with no checkout: it builds and installs nothing, takes the RPM's Configurator, Chinese data
# and tray entry, and a rerun changes nothing.
from_rpm() {
  local f=$fake/from-rpm o; local h=$f/home d=$f/home/.local/share
  mkdir -p "$h/.config" "$d"
  echo -n "$SEBTYPE_VERSION-$SEBTYPE_RPM_RELEASE" > "$f/sebtype"
  echo -n "$LIBRIME_VERSION-$LIBRIME_FEDORA_RELEASE" > "$f/librime"
  echo 'XMODIFIERS=@im=fcitx' > "$f/session-env"
  run() { env -i PATH="$fake/bin:$PATH" HOME="$h" FAKE="$f" XDG_CONFIG_HOME="$h/.config" XDG_DATA_HOME="$d" \
    timeout 60 "$own/usr/libexec/sebtype/setup-ime.sh" < /dev/null; }
  o=$(run) || return 1; echo "$o"
  [[ ! -e $f/sudo.log ]] && ! grep -qE '^warning: librime|Build SebType|Rust' <<<"$o" && grep -q 'Default us 1 sebtype $' "$f/set.log" &&
    cmp "$own/usr/libexec/sebtype/sebtype-configurator" "$d/sebtype/configurator/sebtype-configurator" &&
    cmp "$own/usr/libexec/sebtype/sebtype-configurator.png" "$d/icons/hicolor/192x192/apps/sebtype-configurator.png" &&
    cmp ../../linux/data/notificationitem.conf "$d/fcitx5/addon/notificationitem.conf" &&
    [[ $(cat "$d/fcitx5/rime/sebtype-data.txt") == "$(sha256sum < "$own/usr/libexec/sebtype/rime-data.zip" | cut -d' ' -f1)" ]] &&
    [[ -f $d/fcitx5/rime/build/rime_ice.table.bin ]] || return 1
  o=$(run) || return 1; echo "$o"
  grep -q '^done: 0 change(s)' <<<"$o"
}
check setup-from-rpm from_rpm

# Offline Fcitx5 profile update (#442): when Fcitx5 isn't running, setup writes ~/.config/fcitx5/profile
# directly — fresh profile, existing keyboard-us/rime/mozc profile, and an existing profile with an extra IM
# (hangul) and custom layout/group preserved, and one whose first group isn't [Groups/0] — and a rerun
# makes no profile change.
offline_profile() {
  local f=$fake/offline o p
  local h=$f/home
  p=$h/.config/fcitx5/profile
  mkdir -p "$h/.config/fcitx5" "$h/.local/share" "$h/scratch/SebType/cache"
  ln -sf "$rime_data" "$h/scratch/SebType/cache/"
  : > "$f/no-fcitx"
  echo -n "$SEBTYPE_VERSION-$SEBTYPE_RPM_RELEASE" > "$f/sebtype"
  echo -n "$LIBRIME_VERSION-$LIBRIME_FEDORA_RELEASE" > "$f/librime"
  echo 'XMODIFIERS=@im=fcitx' > "$f/session-env"
  run() { env -i PATH="$fake/bin:$PATH" HOME="$h" FAKE="$f" XDG_CONFIG_HOME="$h/.config" XDG_DATA_HOME="$h/.local/share" \
    timeout 60 ./setup-ime.sh < /dev/null; }
  # 1. Fresh profile (no file yet)
  o=$(run) || return 1; echo "$o"
  grep -qx 'Default Layout=us' "$p" && grep -qx 'DefaultIM=sebtype' "$p" && grep -qx 'Name=sebtype' "$p" &&
    ! grep -qxE 'Name=(keyboard-us|rime|mozc)' "$p" || return 1
  # Idempotent rerun
  o=$(run) || return 1
  ! grep -q 'fcitx5/profile' <<<"$o" || return 1
  # 2. Existing profile with keyboard-us, rime, mozc
  cat > "$p" <<'EOF'
[Groups/0]
Name=Default
Default Layout=us
DefaultIM=keyboard-us

[Groups/0/Items/0]
Name=keyboard-us
Layout=

[Groups/0/Items/1]
Name=rime
Layout=

[Groups/0/Items/2]
Name=mozc
Layout=

[GroupOrder]
0=Default
EOF
  o=$(run) || return 1; echo "$o"
  grep -qx 'DefaultIM=sebtype' "$p" && grep -qx 'Name=sebtype' "$p" &&
    [[ $(grep -c '^\[Groups/0/Items/' "$p") == 1 ]] &&
    ! grep -qxE 'Name=(keyboard-us|rime|mozc)' "$p" &&
    ls "$h"/.local/share/sebtype/backup/*/profile >/dev/null || return 1
  # 3. Existing profile with an extra IM (hangul), custom Default Layout, and a second group
  cat > "$p" <<'EOF'
[Groups/0]
Name=Default
Default Layout=gb
DefaultIM=keyboard-us

[Groups/0/Items/0]
Name=keyboard-us
Layout=

[Groups/0/Items/1]
Name=hangul
Layout=kr

[Groups/0/Items/2]
Name=rime
Layout=

[Groups/1]
Name=Other
Default Layout=de
DefaultIM=keyboard-de

[Groups/1/Items/0]
Name=keyboard-de
Layout=

[GroupOrder]
0=Default
1=Other
EOF
  o=$(run) || return 1; echo "$o"
  grep -qx 'Default Layout=gb' "$p" && grep -qx 'DefaultIM=sebtype' "$p" &&
    grep -qx 'Name=sebtype' "$p" && grep -qx 'Name=hangul' "$p" && grep -qx 'Layout=kr' "$p" &&
    grep -qx '\[Groups/1\]' "$p" && grep -qx 'Name=keyboard-de' "$p" && grep -qx '1=Other' "$p" &&
    ! grep -qxE 'Name=(keyboard-us|rime|mozc)' "$p" || return 1
  # 4. The first group is the one [GroupOrder] names first, not [Groups/0] (#579): SebType goes in Default,
  # Rime stays in the group Rime, and setup warns about the Rime of each.
  cat > "$p" <<'EOF'
[Groups/0]
Name=Rime
Default Layout=us
DefaultIM=rime

[Groups/0/Items/0]
Name=rime
Layout=

[Groups/1]
Name=Default
Default Layout=us
DefaultIM=keyboard-us

[Groups/1/Items/0]
Name=keyboard-us
Layout=

[Groups/1/Items/1]
Name=rime
Layout=

[GroupOrder]
0=Default
1=Rime
EOF
  o=$(run) || return 1; echo "$o"
  [[ $(awk '/^\[/ { sec = $0 } sec ~ /^\[Groups\/1[]\/]/ && /^Name=/' "$p") == $'Name=Default\nName=sebtype' &&
    $(awk '/^\[/ { sec = $0 } sec ~ /^\[Groups\/0[]\/]/ && /^Name=/' "$p") == $'Name=Rime\nName=rime' ]] &&
    grep -q "won't type Chinese beside SebType" <<<"$o" &&
    grep -q "Rime in input method group \"Rime\" won't type Chinese" <<<"$o"
}
check offline-profile-update offline_profile

# --undo-all (#582): the undos, then, with Fcitx5 stopped under KWin, SebType taken out of the current profile's
# groups (#611: groups and input methods added since setup stay; an unreadable profile, folder or backup, or a
# failed write, fails the undo and leaves profile whole), each of config, the add-on key files and Mozc's
# config1.db back from the oldest backup that has it (one no backup has stays; <time>/ before the
# Configurator's <time>_2/ whatever the locale), Fcitx5's own tray back, the backups moved aside and KWin's
# input method back. An Fcitx5 that keeps its bus name, or drops it and still runs, gets nothing changed; a
# copy that fails fails the undo and keeps the backups. This account has no record of what SebType took out of
# its groups, as one set up by SebType 0.2.0 or older (undo-all-from-record has one): each group gets that from
# the newest backup with it and no SebType in it, and one with nothing left keeps its keyboard.
undo_all() {
  local b=$h/.local/share/sebtype/backup c=$h/.config/fcitx5 o s sleeper mine p
  # Each group comes from the newest backup with it and no SebType in it: Mine from setup's (an older one
  # had no Rime yet; a group of the user's named sebtype is no input method of SebType's), Deutsch from the
  # Configurator's Use SebType after Rime was added to it, Chinese from a later Use SebType's, whose Mine and
  # Deutsch already had SebType.
  rm -f "$b/groups.tsv"  # fresh-apply's record
  mkdir -p "$b/19991231-000000" "$b/20000101-000000" "$b/20000101-000000_2" "$b/20000102-000000"
  printf '[Groups/0]\nName=Mine\n\n[Groups/0/Items/0]\nName=keyboard-us\n\n[Groups/1]\nName=Deutsch\n\n[Groups/1/Items/0]\nName=keyboard-de\n' > "$b/19991231-000000/profile"
  printf '[Groups/0]\nName=Mine\nDefaultIM=rime\n\n[Groups/0/Items/0]\nName=keyboard-us\n\n[Groups/0/Items/1]\nName=rime\n\n[Groups/1]\nName=sebtype\n\n[Groups/2]\nName=Deutsch\n\n[Groups/2/Items/0]\nName=keyboard-de\n' > "$b/20000101-000000/profile"
  printf '[Groups/0]\nName=Mine\n\n[Groups/0/Items/0]\nName=sebtype\n\n[Groups/1]\nName=Deutsch\n\n[Groups/1/Items/0]\nName=keyboard-de\n\n[Groups/1/Items/1]\nName=rime\n' > "$b/20000101-000000_2/profile"
  printf '[Groups/0]\nName=Mine\n\n[Groups/0/Items/0]\nName=sebtype\n\n[Groups/1]\nName=Deutsch\n\n[Groups/1/Items/0]\nName=sebtype\n\n[Groups/2]\nName=Chinese\nDefaultIM=rime\n\n[Groups/2/Items/0]\nName=rime\n' > "$b/20000102-000000/profile"
  printf '[Hotkey]\nTriggerKeys=mine\n' > "$b/20000101-000000/config"
  # Since setup: Mine got pinyin, a group Later was added (both kept), and a group Solo with only SebType's
  # input method, which no backup has: it keeps its place with its own keyboard, and the undo names it.
  p='[Groups/0]\nName=Mine\nDefaultIM=sebtype\n\n[Groups/0/Items/0]\nName=sebtype\n\n[Groups/0/Items/1]\nName=pinyin\n\n[Groups/2]\nName=Later\n\n[Groups/2/Items/0]\nName=keyboard-de\n\n[Groups/1]\nName=sebtype\n\n'
  p+='[Groups/3]\nName=Chinese\nDefaultIM=sebtype\n\n[Groups/3/Items/0]\nName=sebtype\n\n[Groups/4]\nName=Deutsch\n\n[Groups/4/Items/0]\nName=keyboard-de\n\n[Groups/4/Items/1]\nName=sebtype\n\n'
  p+='[Groups/5]\nName=Solo\nDefault Layout=fr\nDefaultIM=sebtype\n\n[Groups/5/Items/0]\nName=sebtype\nLayout=\n\n[GroupOrder]\n0=Mine\n1=sebtype\n2=Later\n3=Chinese\n4=Deutsch\n5=Solo\n'
  printf '%b' "$p" > "$c/profile"
  cp "$c/profile" "$fake/profile-before"
  # Nothing is changed, and the undo says so, for an Fcitx5 that keeps its name; one whose process (a sleep,
  # as its PID) outlives the name; one already off the bus but still KWin's child; and that one with KWin's
  # input method already cleared (no KWin restart to make).
  sleep 60 & sleeper=$!
  trap 'kill "$sleeper" 2>/dev/null; trap - RETURN' RETURN
  for stop in fcitx-stays fcitx-pid kwin-child kwin-cleared; do
    case $stop in
      fcitx-pid) echo "$sleeper" > "$fake/fcitx-pid" ;;
      kwin-child) touch "$fake/kwin-child" "$fake/fcitx-down" ;;
      kwin-cleared) touch "$fake/kwin-child"; kwriteconfig6 --file "$h/.config/kwinrc" --group Wayland --key InputMethod "" ;;
      *) touch "$fake/$stop" ;;
    esac
    o=$(fake_run --undo-all < /dev/null 2>&1) && { echo "$stop: succeeded"; return 1; }; echo "$o"
    rm -f "$fake/$stop" "$fake/fcitx-down" "$fake/kwin-child"
    kwriteconfig6 --file "$h/.config/kwinrc" --group Wayland --key InputMethod /usr/share/applications/org.fcitx.Fcitx5.desktop
    cmp "$c/profile" "$fake/profile-before" && [[ -d $b && -f $h/.local/share/fcitx5/addon/notificationitem.conf ]] &&
      grep -q "^error: Fcitx5 didn't .*: nothing put back" <<<"$o" && ! grep -q 'not all of' <<<"$o" || return 1
  done
  chmod 000 "$b/20000101-000000/config"
  o=$(fake_run --undo-all < /dev/null 2>&1) && { echo "a failed copy succeeded"; return 1; }; chmod 644 "$b/20000101-000000/config"; echo "$o"
  grep -q "^error: not all of Fcitx5's and Mozc's files went back" <<<"$o" && [[ -d $b ]] && ! grep -q 'changes are undone' <<<"$o" || return 1
  # A folder where config goes: the copy fails, not one into it.
  mv "$c/config" "$fake/config"; mkdir "$c/config"
  o=$(fake_run --undo-all < /dev/null 2>&1) && { echo "a copy into the folder config succeeded"; return 1; }; echo "$o"
  [[ -z $(ls -A "$c/config") ]] && grep -q "^error: not all of" <<<"$o" && [[ -d $b ]] || return 1
  rmdir "$c/config"; mv "$fake/config" "$c/config"; cp "$fake/profile-before" "$c/profile"
  # A profile it can't read, a folder it can't look in, a backup or backup folder it can't read, and a folder
  # it can't write in fail the undo and leave profile as it was.
  chmod 000 "$c/profile"
  o=$(fake_run --undo-all < /dev/null 2>&1) && { echo "an unreadable profile succeeded"; return 1; }; chmod 644 "$c/profile"; echo "$o"
  cmp "$c/profile" "$fake/profile-before" && grep -q "^error: not all of" <<<"$o" && [[ -d $b ]] || return 1
  chmod 600 "$c"
  o=$(fake_run --undo-all < /dev/null 2>&1) && { chmod 755 "$c"; echo "an unsearchable folder succeeded"; return 1; }; chmod 755 "$c"; echo "$o"
  cmp "$c/profile" "$fake/profile-before" && [[ -d $b ]] && ! grep -q 'changes are undone' <<<"$o" || return 1
  chmod 000 "$b/20000101-000000_2/profile"
  o=$(fake_run --undo-all < /dev/null 2>&1) && { echo "an unreadable backup succeeded"; return 1; }; chmod 644 "$b/20000101-000000_2/profile"; echo "$o"
  cmp "$c/profile" "$fake/profile-before" && grep -q "^error: not all of" <<<"$o" && [[ -d $b ]] || return 1
  chmod 000 "$b/20000101-000000_2"
  o=$(fake_run --undo-all < /dev/null 2>&1) && { chmod 755 "$b/20000101-000000_2"; echo "an unreadable backup folder succeeded"; return 1; }
  chmod 755 "$b/20000101-000000_2"; echo "$o"
  cmp "$c/profile" "$fake/profile-before" && grep -q "^error: not all of" <<<"$o" && [[ -d $b ]] || return 1
  chmod 555 "$c"
  o=$(fake_run --undo-all < /dev/null 2>&1) && { echo "a failed write succeeded"; return 1; }; chmod 755 "$c"; echo "$o"
  cmp "$c/profile" "$fake/profile-before" && grep -q "^error: not all of" <<<"$o" && [[ -d $b && -z $(find "$c" -name '.profile.*') ]] || return 1
  # sudo failing (no password, #654): --undo-fcitx5 fails, the groups and files still go back, the failed undo is
  # named at the end and the backups stay for the undo's rerun.
  touch "$fake/sudo-fails"; : > "$fake/kcm-fcitx5"; : > "$fake/fcitx5-configtool"  # removed, as setup leaves them
  o=$(fake_run --undo-all < /dev/null 2>&1) && { rm "$fake/sudo-fails"; echo "a failed sudo succeeded"; return 1; }; rm "$fake/sudo-fails"; echo "$o"
  # The one Name=sebtype left is the group of that name.
  [[ $(grep -cx 'Name=sebtype' "$c/profile") == 1 ]] && grep -qx 'Name=rime' "$c/profile" && [[ -d $b ]] && ! grep -q 'changes are undone' <<<"$o" &&
    [[ $(tail -1 <<<"$o") == 'error: --undo-fcitx5 failed (above); the rest is undone. Run '*' --undo-all again before removing SebType: the backups stay in '* ]] || return 1
  cp "$fake/profile-before" "$c/profile"
  # Run as bash setup-ime.sh, with no slash in its name, the undos still find it. The undos' advice to restart
  # Fcitx5 stays quiet, --undo-names' too (a name to undo again: the runs above undid them): --undo-all restarts it.
  # Another account's Fcitx5 under KWin doesn't hold the undo up.
  printf '[InputMethod]\nName=日本語\n' > "$h/.local/share/fcitx5/inputmethod/mozc.conf"
  touch "$fake/other-user"
  o=$(setup_cmd='bash setup-ime.sh' fake_run --undo-all < /dev/null); s=$?; rm "$fake/other-user"
  echo "$o"; cat "$c/profile"; ((s == 0)) || return 1
  mine=$'[Groups/0]\nName=Mine\nDefaultIM=rime\n\n[Groups/0/Items/0]\nName=keyboard-us\nLayout=\n\n[Groups/0/Items/1]\nName=rime\nLayout=\n\n[Groups/0/Items/2]\nName=pinyin\n\n'
  mine+=$'[Groups/1]\nName=sebtype\n\n[Groups/2]\nName=Later\n\n[Groups/2/Items/0]\nName=keyboard-de\n\n'
  mine+=$'[Groups/3]\nName=Chinese\nDefaultIM=rime\n\n[Groups/3/Items/0]\nName=rime\nLayout=\n\n'
  mine+=$'[Groups/4]\nName=Deutsch\n\n[Groups/4/Items/0]\nName=keyboard-de\n\n[Groups/4/Items/1]\nName=rime\nLayout=\n\n'
  mine+=$'[Groups/5]\nName=Solo\nDefault Layout=fr\nDefaultIM=keyboard-fr\n\n[Groups/5/Items/0]\nName=keyboard-fr\nLayout=\n\n'
  mine+=$'[GroupOrder]\n0=Mine\n1=sebtype\n2=Later\n3=Chinese\n4=Deutsch\n5=Solo'
  ! grep -q 'Virtual Keyboard\|log in again' <<<"$o" &&
  [[ $(cat "$c/profile") == "$mine" && $(cat "$c/config") == $'[Hotkey]\nTriggerKeys=mine\n\n[Behavior/DisabledAddons]\n0=sebtype' ]] &&
    [[ $(wc -c < "$h/.config/mozc/config1.db") == 11 ]] && grep -qx 'TriggerKey=' "$c/conf/clipboard.conf" &&
    [[ ! -e $h/.local/share/fcitx5/addon/notificationitem.conf && ! -e $b ]] && ls -d "$b"-until-* &&
    [[ ! -e $h/.local/share/sebtype/configurator && ! -e $h/.local/share/fcitx5/inputmethod/mozc.conf && ! -e $h/.local/share/fcitx5/rime/sebtype-data.txt ]] &&
    grep -q '^change: stop Fcitx5 under KWin' <<<"$o" && [[ $(grep "^warning: no backup has" <<<"$o") == 'warning: no backup has Fcitx5 group "Solo" '* ]] &&
    [[ $(kreadconfig6 --file "$h/.config/kwinrc" --group Wayland --key InputMethod) == /usr/share/applications/org.fcitx.Fcitx5.desktop ]] || return 1
  # With no record and no backup, a group with only SebType's input method, Default as setup would make it,
  # keeps its place with its keyboard and is named: nothing tells it was setup's.
  printf '[Groups/0]\nName=Default\nDefault Layout=us\nDefaultIM=sebtype\n\n[Groups/0/Items/0]\nName=sebtype\nLayout=\n\n[GroupOrder]\n0=Default\n' > "$c/profile"
  o=$(fake_run --undo-all < /dev/null) || return 1; echo "$o"; cat "$c/profile"
  [[ $(cat "$c/profile") == $'[Groups/0]\nName=Default\nDefault Layout=us\nDefaultIM=keyboard-us\n\n[Groups/0/Items/0]\nName=keyboard-us\nLayout=\n\n[GroupOrder]\n0=Default' ]] &&
    grep -q '^warning: no backup has Fcitx5 group "Default" from before SebType' <<<"$o" || return 1
  # A profile without SebType in it stays byte for byte, whatever a backup holds. The backups move to a folder
  # of their own when one for this second is there (made for each of the next 60 s, so the undo meets one).
  mkdir -p "$b/20000101-000000"; printf '[Groups/0]\nName=Old\n' > "$b/20000101-000000/profile"
  printf '# mine\n[Groups/0]\nName=sebtype\n\n\n[Groups/0/Items/0]\nName=keyboard-us\nName = sebtype' > "$c/profile"; cp "$c/profile" "$fake/profile-before"
  rm -rf "$b"-until-*
  for s in $(seq 0 59); do mkdir "$b-until-$(date -d "+$s sec" +%Y%m%d-%H%M%S)"; done
  o=$(fake_run --undo-all < /dev/null) || return 1; echo "$o"
  cmp "$c/profile" "$fake/profile-before" && ! grep -q "warning: no backup has" <<<"$o" &&
    [[ $(find "$b"-until-* -mindepth 1 | sed "s|^$b-until-[0-9-]*_2/||") == 20000101-000000$'\n'20000101-000000/profile ]] || return 1
  # The add-on the undo turned off (#628) is on again after setup, with the user's other off add-ons kept,
  # and Fcitx5 restarted to load it.
  printf '[Behavior/DisabledAddons]\n0=sebtype\n1=cloudpinyin\n' >> "$c/config"
  o=$(fake_run < /dev/null) || return 1; echo "$o"; cat "$c/config"
  grep -q "^change: turn SebType's add-on on again" <<<"$o" && grep -q '^change: restart Fcitx5 under KWin so it loads SebType$' <<<"$o" &&
    ! grep -q sebtype "$c/config" && grep -qx '0=cloudpinyin' "$c/config"
}
check undo-all undo_all
# In a locale that sorts <time>_2/ before <time>/ (en_US: punctuation counts last), <time>/ is still the oldest:
# fake_run's env -i would leave setup in the C locale.
undo_all_locale() {
  local b=$h/.local/share/sebtype/backup c=$h/.config/fcitx5 o
  rm -rf "$b"; mkdir -p "$b/20000103-000000" "$b/20000103-000000_2"
  echo first > "$b/20000103-000000/config"; echo second > "$b/20000103-000000_2/config"
  # With no record, the newest copy of a group without SebType is <time>_2/'s.
  printf '[Groups/0]\nName=Mine\n\n[Groups/0/Items/0]\nName=keyboard-us\n' > "$b/20000103-000000/profile"
  printf '[Groups/0]\nName=Mine\n\n[Groups/0/Items/0]\nName=rime\n' > "$b/20000103-000000_2/profile"
  printf '[Groups/0]\nName=Mine\n\n[Groups/0/Items/0]\nName=sebtype\n' > "$c/profile"
  o=$(setup_cmd='env LANG=en_US.UTF-8 ./setup-ime.sh' fake_run --undo-all < /dev/null) || return 1; echo "$o"
  [[ $(head -1 "$c/config") == first ]] && grep -qx 'Name=rime' "$c/profile" && ! grep -qx 'Name=keyboard-us' "$c/profile"
}
if locale -a 2>/dev/null | grep -qix 'en_US.utf-\?8'; then check undo-all-in-en-us-locale undo_all_locale
else result SKIP undo-all-in-en-us-locale "needs the en_US.UTF-8 locale (glibc-langpack-en)"; fi

# --undo-all from the record setup and the Configurator's Use SebType keep of what they took out of each
# group (#611), in accounts of their own where Fcitx5 doesn't run, so setup writes the profile itself.
# (a) Setup, Rime added to the same group, setup again: both what each took out come back, in order.
# (b) No profile, setup makes Default, a group Chinese with Rime added, then Use SebType (as linux.rs does
# it: a backup, a line in the record, Rime out): Default, which setup made, goes quietly, and Chinese gets
# Rime back. The profile is a link into the user's dotfiles, which stays a link.
# (c) A group set up by SebType 0.2.0 (in a backup only, no record) and set up again since: the record's
# input methods and the backup's keyboard-us and Rime come back, with the backup's default.
# (d) Lines as Use SebType writes them: for a group named with a space (quoted in the profile, plain in the
# record), Rime with its layout and the default Use SebType's change replaced, still current.
# (e) A profile link with only setup's group: the link goes, the dotfiles' file stays.
undo_record() {
  local f=$fake/record o p h
  run() { env -i PATH="$fake/bin:$PATH" HOME="$h" FAKE="$f" XDG_CONFIG_HOME="$h/.config" XDG_DATA_HOME="$h/.local/share" \
    timeout 60 ./setup-ime.sh "$@" < /dev/null; }
  items() { awk -v g="[Groups/$1/" 'index($0, g) == 1 { i = 1; next } /^\[/ { i = 0 } i && sub(/^Name=/, "")' "$p" | paste -sd ' '; }
  mkdir -p "$f"; : > "$f/no-fcitx"
  echo -n "$SEBTYPE_VERSION-$SEBTYPE_RPM_RELEASE" > "$f/sebtype"
  echo -n "$LIBRIME_VERSION-$LIBRIME_FEDORA_RELEASE" > "$f/librime"
  echo 'XMODIFIERS=@im=fcitx' > "$f/session-env"
  for h in "$f/a" "$f/b" "$f/c" "$f/d" "$f/e"; do
    p=$h/.config/fcitx5/profile
    mkdir -p "$h/.config/fcitx5" "$h/.local/share" "$h/scratch/SebType/cache"; ln -sf "$rime_data" "$h/scratch/SebType/cache/"
  done
  h=$f/a p=$h/.config/fcitx5/profile
  printf '[Groups/0]\nName=Mine\nDefault Layout=us\nDefaultIM=keyboard-us\n\n[Groups/0/Items/0]\nName=keyboard-us\nLayout=\n\n[GroupOrder]\n0=Mine\n' > "$p"
  o=$(run) || return 1; echo "$o"; [[ $(items 0) == sebtype ]] || return 1
  printf '[Groups/0]\nName=Mine\nDefault Layout=us\nDefaultIM=sebtype\n\n[Groups/0/Items/0]\nName=sebtype\nLayout=\n\n[Groups/0/Items/1]\nName=rime\nLayout=\n\n[GroupOrder]\n0=Mine\n' > "$p"
  o=$(run) || return 1; echo "$o"; [[ $(items 0) == sebtype ]] || return 1
  cat "$h/.local/share/sebtype/backup/groups.tsv"
  o=$(run --undo-all) || return 1; echo "$o"; cat "$p"
  [[ $(items 0) == 'keyboard-us rime' ]] && grep -qx 'DefaultIM=keyboard-us' "$p" && ! grep -q '^warning: no backup' <<<"$o" || return 1
  h=$f/b p=$h/.config/fcitx5/profile
  mkdir -p "$h/dotfiles"; ln -s ../../dotfiles/profile "$p"
  o=$(run) || return 1; echo "$o"; [[ $(items 0) == sebtype ]] || return 1
  printf '\n[Groups/1]\nName=Chinese\nDefault Layout=us\nDefaultIM=rime\n\n[Groups/1/Items/0]\nName=rime\nLayout=\n' >> "$p"
  sed -i --follow-symlinks 's/^0=Default$/0=Default\n1=Chinese/' "$p"
  mkdir "$h/.local/share/sebtype/backup/20000101-000000"; cp "$p" "$h/.local/share/sebtype/backup/20000101-000000/profile"
  printf 'Chinese\t0\trime\tsebtype\trime:\n' >> "$h/.local/share/sebtype/backup/groups.tsv"
  sed -i --follow-symlinks 's/^Name=rime$/Name=sebtype/; s/^DefaultIM=rime$/DefaultIM=sebtype/' "$p"
  cat "$p" "$h/.local/share/sebtype/backup/groups.tsv"
  o=$(run --undo-all) || return 1; echo "$o"; cat "$p"
  [[ -L $p && $(items 0) == rime ]] && grep -qx 'Name=Chinese' "$p" && ! grep -qx 'Name=Default' "$p" &&
    [[ $(sed -n '/^\[GroupOrder\]/,$p' "$p") == $'[GroupOrder]\n0=Chinese' ]] && ! grep -q '^warning: no backup' <<<"$o" || return 1
  h=$f/c p=$h/.config/fcitx5/profile
  mkdir -p "$h/.local/share/sebtype/backup/20000101-000000"
  printf '[Groups/0]\nName=Mine\nDefaultIM=rime\n\n[Groups/0/Items/0]\nName=keyboard-us\nLayout=\n\n[Groups/0/Items/1]\nName=rime\nLayout=\n' > "$h/.local/share/sebtype/backup/20000101-000000/profile"
  printf '[Groups/0]\nName=Mine\nDefault Layout=us\nDefaultIM=sebtype\n\n[Groups/0/Items/0]\nName=sebtype\nLayout=\n\n[Groups/0/Items/1]\nName=mozc\nLayout=\n\n[GroupOrder]\n0=Mine\n' > "$p"
  o=$(run) || return 1; echo "$o"; [[ $(items 0) == sebtype ]] || return 1
  o=$(run --undo-all) || return 1; echo "$o"; cat "$p"
  [[ $(items 0) == 'mozc keyboard-us rime' ]] && grep -qx 'DefaultIM=rime' "$p" || return 1
  h=$f/d p=$h/.config/fcitx5/profile
  mkdir -p "$h/.local/share/sebtype/backup"
  printf '[Groups/0]\nName="Work Chinese"\nDefault Layout=us\nDefaultIM=pinyin\n\n[Groups/0/Items/0]\nName=sebtype\nLayout=\n\n[Groups/0/Items/1]\nName=pinyin\nLayout=\n\n[GroupOrder]\n0="Work Chinese"\n' > "$p"
  printf 'Work Chinese\t0\trime\tpinyin\tkeyboard-us: rime:de\n' > "$h/.local/share/sebtype/backup/groups.tsv"
  o=$(run --undo-all) || return 1; echo "$o"; cat "$p"
  [[ $(items 0) == 'keyboard-us rime pinyin' ]] && grep -qx 'DefaultIM=rime' "$p" && grep -qx 'Layout=de' "$p" &&
    ! grep -q '^warning: no backup' <<<"$o" || return 1
  h=$f/e p=$h/.config/fcitx5/profile
  mkdir -p "$h/dotfiles"; ln -s ../../dotfiles/profile "$p"
  o=$(run) || return 1; echo "$o"
  o=$(run --undo-all) || return 1; echo "$o"
  [[ ! -L $p && ! -e $p && -f $h/dotfiles/profile ]]
}
check undo-all-from-record undo_record

# Setup with KWin set to Fcitx5 and no Fcitx5 on the bus restarts it under KWin and goes on; when KWin's input
# method can't be set back, it says so and still finishes.
kwin_fcitx_down() {
  local o o2 s s2
  touch "$fake/fcitx-down"
  o=$(fake_run < /dev/null 2>&1); s=$?; echo "$o"
  touch "$fake/kwrite-fails"
  o2=$(fake_run < /dev/null 2>&1); s2=$?; echo "$o2"
  rm -f "$fake/fcitx-down" "$fake/kwrite-fails"
  ((s == 0 && s2 == 0)) && grep -q '^change: restart Fcitx5 under KWin so it loads SebType' <<<"$o" && grep -q '^done:' <<<"$o" &&
    grep -q "^warning: couldn't set KWin's virtual keyboard back to Fcitx 5" <<<"$o2" && grep -q '^done:' <<<"$o2"
}
check kwin-fcitx5-down kwin_fcitx_down

# The fake accounts' leftover processes (portal_mount's Documents portal) stopped first: one could still unmount it.
o=$(stop_sandbox "$fake") || result FAIL sandbox-stopped "$o"
doc_portal document-portal-kept after
! grep -q '^FAIL' "$results"

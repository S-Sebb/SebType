#!/usr/bin/env bash
# Checks the SebType Configurator (#72) on Linux without touching the live desktop: unit tests, every
# string translated into 中文 and 日本語 (#118), the release build, every screen opened in English, 中文
# and 日本語 as the system language in a nested virtual KWin (screenshots kept) in SebType's own title bar
# (#439), the setup wizard's last three pages in Picnic and the System style (#444, #471; the last with steps left, #445), a private Fcitx5 and
# Rime taking what the app writes, the Picnic candidate window it writes drawn with SebType's pig (#94),
# its sync with a local sebtype_sync.py server both ways (#180), its forgetting of learned words while the engines run (#375), its daily update check against a release served here (#422), and its install by setup-ime.sh. Engine files are copies in a
# sandbox; learned words are never copied or forgotten. One line per check in
# ~/scratch/SebType/<issue>/configurator-test-results.txt; logs and screenshots next to it.
# SEBTYPE_CHECKS=a,b runs only the checks whose names start with a or b (picnic-candidate-window draws
# what private-fcitx5-and-rime wrote, so it needs that one named too).
set -uo pipefail
self=$(readlink -f "$0")  # the devq re-exec below needs a path that still resolves after this cd
cd "$(dirname "$self")" || exit 1
# shellcheck source=../../tools/lib.sh
source ../../tools/lib.sh

out=$TASK_OUT; mkdir -p "$out"
results=$out/configurator-test-results.txt; : > "$results"
result() { echo "$1 $2${3:+: $3}" | tee -a "$results"; }
selected() { # name: SEBTYPE_CHECKS, when set, has a prefix of it
  local c
  [[ -z ${SEBTYPE_CHECKS-} ]] && return
  for c in ${SEBTYPE_CHECKS//,/ }; do [[ $1 == "$c"* ]] && return; done
  return 1
}
check() { # name, timeout seconds, command or exported function...
  local name=$1 secs=$2; shift 2
  selected "$name" || return 0
  if timeout "$secs" bash -c '"$@"' _ "$@" > "$out/configurator-test-$name.log" 2>&1; then result PASS "$name"
  else result FAIL "$name" "see $out/configurator-test-$name.log"; fi
}

# Preflight
for c in dbus-run-session kwin_wayland spectacle fcitx5 desktop-file-validate; do
  command -v "$c" >/dev/null || { echo "preflight: $c missing"; exit 1; }
done
python3 -c 'import dbus, Xlib, PIL, numpy' 2>/dev/null || { echo "preflight: python3-dbus, python3-xlib, python3-pillow and python3-numpy needed"; exit 1; }
command -v xrdb >/dev/null || { echo "preflight: xrdb missing"; exit 1; }
[[ -f ~/.local/share/fcitx5/rime/rime_ice.schema.yaml ]] ||
  { echo "preflight: rime-ice (pc/linux/setup-ime.sh) needed"; exit 1; }
# SebType's input method (#190), built once and cached, runs uninstalled in the private Fcitx5s below.
# shellcheck source=../../linux/versions.sh
source ../../linux/versions.sh
own=$out/configurator-own

command -v devq >/dev/null || { echo "preflight: devq missing"; exit 1; }

# The nested sessions and setup-ime's test run under this PC's lock (devq), after the app and its unit
# tests are built in the build lock (tools/build.sh, #248).
if [[ -z ${HOLDING-} ]]; then
  sebtype_unpack "$own" || { echo "preflight: linux/build.sh failed"; exit 1; }
  ../../tools/build.sh 30 "sebtype configurator test build ($(git branch --show-current))" pc/configurator/build.sh \
    > /dev/null 2> "$out/configurator-test-build.log" ||
    { echo "preflight: the build failed, see $out/configurator-test-build.log"; exit 1; }
  # SebType's Chinese data (data/rime/build.sh, cached), the Rime folder the sandbox starts from.
  rime_data=$(../../tools/build.sh 10 "rime data for the configurator test" data/rime/build.sh 2>> "$out/configurator-test-build.log" | tail -1)
  [[ -f $rime_data ]] || { echo "preflight: data/rime/build.sh failed, see $out/configurator-test-build.log"; exit 1; }
  exec env HOLDING=1 RIME_DATA="$rime_data" devq -w 1800 -m 20 -n "sebtype configurator test ($(git branch --show-current))" \
    /tmp/agent-locks/devices/nobara-pc.lock bash "$self"
fi

# The user's Documents portal stays mounted (doc_portal, tools/lib.sh): checked before and after the run,
# and before setup-ime's test, which then skips its own start check (DOC_PORTAL_CHECKED).
doc_portal document-portal-before before
export DOC_PORTAL_CHECKED=1

own_env=$(sebtype_env "$own")  # word-split where it is used: Fcitx5 finds SebType's add-on there
export own_env

bin=$PWD/target/release/sebtype-configurator tests=$PWD/target/release/sebtype-configurator-test
check unit-tests 900 "$tests"
check every-string-translated 300 "$tests" every_string_is_translated
# The release build finds every library it links here (on yanglab16 it is built in the pinned Fedora).
release_build() { ldd "$bin" && ! ldd "$bin" | grep -q 'not found'; }
export -f release_build; export bin
check release-build 60 release_build
# Picnic's files wait for SebType's input method's theme.lock, and a killed holder's doesn't hold them up (#628).
check theme-lock 60 "$tests" --ignored --exact linux::tests::picnic_write_waits_for_the_input_methods_lock

# A sandbox account: SebType's Chinese data, settings files written here and made-up My words (#410).
# Nothing of this account's comes in: no dictionary, learned words, snapshot, backup or settings file,
# which could hold its own text (Mozc's romaji table, Fcitx5's phrases) or its sync folder.
sb=$(mktemp -d "$out/configurator-sandbox.XXXX")
# What the nested sessions start outlives their D-Bus: stopped with the sandbox (stop_sandbox, tools/lib.sh).
cleanup() { stop_sandbox "$sb"; local rc=$?; rm -rf "$sb"; return $rc; }
trap cleanup EXIT
# Each private D-Bus session runs through private_dbus (tools/lib.sh), its files removed with the sandbox.
export -f private_dbus
export RIME_DATA
sandbox() { # [dir], $sb by default
  local sb=${1:-$sb} rime=${1:-$sb}/data/fcitx5/rime
  mkdir -p "$sb/config/mozc"
  rime_folder "$RIME_DATA" "$rime"
  # A made-up installation without a sync folder.
  printf 'installation_id: "sebtype-test-pc"\n' > "$rime/installation.yaml"
  printf '# SebType: My words\n小明\txiaoming\n张伟\tzhangwei\n' > "$sb/data/fcitx5/rime/custom_phrase.txt"
  python3 - "$sb/config/mozc/user_dictionary.db" <<'PY'
import sys  # a UserDictionaryStorage (mozc.rs) with SebType's dictionary: せぶ → SebType, もふ → モフ
def varint(n):
    out = b""
    while n > 0x7f: out += bytes([n & 0x7f | 0x80]); n >>= 7
    return out + bytes([n])
def field(number, data): return varint(number << 3 | 2) + varint(len(data)) + data
def number(n, value): return varint(n << 3) + varint(value)
d = number(1, 7) + field(3, b"SebType")
for reading, word in (("せぶ", "SebType"), ("もふ", "モフ")):
    d += field(4, field(1, reading.encode()) + field(2, word.encode()) + number(5, 1))
open(sys.argv[1], "wb").write(field(2, d))
PY
  fcitx5_profile "$sb/config/fcitx5/profile" sebtype
}
sandbox

# A made-up Fcitx5 for the Rime row (#542): groups "Rime" and "Work" have fcitx5-rime's Rime beside "Default",
# the current group, which starts on SebType's as setup leaves it, not switched to its other input method;
# the last text field focused was a password field (the install's admin prompt), for which Fcitx5's current
# input method is keyboard-us (#693). It knows keyboard-us, sebtype and rime (a real Fcitx5 drops others from
# its groups); Work's first write fails. With FAKE_FCITX5_PROFILE it saves its groups there as Fcitx5 does:
# at its start, at Save and at each write. FAKE_FCITX5_MODE: no-sebtype (doesn't know SebType's yet),
# list-fails or group-fails (Work).
cat > "$sb/fake-fcitx5.py" <<'PY'
import os, dbus, dbus.service, dbus.mainloop.glib
from gi.repository import GLib
groups = {"Default": ("us", [("sebtype", ""), ("keyboard-us", "")]), "Rime": ("us", [("keyboard-us", ""), ("rime", "")]),
          "Work": ("us", [("rime", "")])}
mode, path, failed = os.environ.get("FAKE_FCITX5_MODE", ""), os.environ.get("FAKE_FCITX5_PROFILE"), set()
C = "org.fcitx.Fcitx.Controller1"
def save():
    if not path: return
    out = []
    for i, (g, (layout, ims)) in enumerate(groups.items()):
        out += [f"[Groups/{i}]", f"Name={g}", f"Default Layout={layout}", f"DefaultIM={ims[0][0]}", ""]
        out += [line for j, (im, l) in enumerate(ims) for line in (f"[Groups/{i}/Items/{j}]", f"Name={im}", f"Layout={l}", "")]
    out += ["[GroupOrder]"] + [f"{i}={g}" for i, g in enumerate(groups)]
    open(path, "w").write("\n".join(out) + "\n")
def fail(what): raise dbus.exceptions.DBusException(f"made-up failure: {what}")
class Controller(dbus.service.Object):
    @dbus.service.method(C, out_signature="s")
    def CurrentInputMethod(self): return "keyboard-us"
    @dbus.service.method(C, out_signature="s")
    def CurrentInputMethodGroup(self): return "Default"
    @dbus.service.method(C, out_signature="i")
    def State(self): return 1
    @dbus.service.method(C, out_signature="a(ssssssb)")
    def AvailableInputMethods(self):
        known = ("keyboard-us", "rime") if mode == "no-sebtype" else ("keyboard-us", "sebtype", "rime")
        return [(n, n, n, "", n, "", False) for n in known]
    @dbus.service.method(C, out_signature="as")
    def InputMethodGroups(self): return list(groups) if mode != "list-fails" else fail("InputMethodGroups")
    @dbus.service.method(C, in_signature="s", out_signature="sa(ss)")
    def InputMethodGroupInfo(self, g): return groups[g] if (mode, g) != ("group-fails", "Work") else fail(g)
    @dbus.service.method(C, in_signature="ssa(ss)")
    def SetInputMethodGroupInfo(self, g, layout, ims):
        if g == "Work" and g not in failed: failed.add(g); fail(g)
        groups[g] = (layout, [(str(i), str(l)) for i, l in ims]); save()
    @dbus.service.method(C)
    def Save(self): save()
dbus.mainloop.glib.DBusGMainLoop(set_as_default=True)
save()
name = dbus.service.BusName("org.fcitx.Fcitx5", dbus.SessionBus())
Controller(dbus.SessionBus(), "/controller")
GLib.MainLoop().run()
PY

# Use SebType on that Rime row (#542), in an account of its own for each of the fake's modes: its groups get
# SebType first, without Rime, after a backup of the profile; none changes when they can't all be read.
# shellcheck disable=SC2016  # the inner script gets its paths as arguments
rime_button() {
  local mode d rc=0 test
  for mode in "" no-sebtype list-fails group-fails; do
    d=$sb/rime-button-${mode:-ok} test=private_fake_fcitx5_unread_groups_change_nothing
    [[ -z $mode ]] && test=private_fake_fcitx5_puts_sebtype_first_in_rime_groups
    mkdir -p "$d/config/fcitx5"
    private_dbus "$d" -i PATH="$PATH" HOME="$d" XDG_CONFIG_HOME="$d/config" XDG_DATA_HOME="$d/data" \
      FAKE_FCITX5_MODE="$mode" FAKE_FCITX5_PROFILE="$d/config/fcitx5/profile" -- bash -c '
      python3 "$1" & f=$!
      for _ in $(seq 50); do busctl --user status org.fcitx.Fcitx5 >/dev/null 2>&1 && break; sleep 0.2; done
      "$2" --ignored --exact "linux::tests::$3"
      rc=$?; kill $f; exit $rc' _ "$sb/fake-fcitx5.py" "$tests" "$test" || { echo "FAIL: mode ${mode:-ok}"; rc=1; }
  done
  return $rc
}
export -f rime_button; export sb tests
check rime-button 120 rime_button

# Every screen opens and stays open in each language, set as the system's; the screenshots are kept for
# the eye, and a 中文 or 日本語 screen that looks the same as the English one fails.
shots() {
  local d=$out/configurator-shots
  rm -rf "$d"; mkdir -p "$d"
  cat > "$sb/shots.sh" <<'SH'
#!/usr/bin/env bash
bin=$1 d=$2; shift 2
exec >> "$d/status" 2>&1  # KWin doesn't pass its client's output on
unset LC_ALL LC_MESSAGES
for lang in en_US zh_CN ja_JP; do
  for spec in "$@"; do
    name=${lang%_*}-${spec%%:*}; read -ra a <<<"${spec#*:}"
    # The Ready page and About with Rime in groups of the person's (#542): a made-up Fcitx5 answers for those
    # shots; for *-rime-error, it can't read a group.
    fake=; [[ ${spec%%:*} == *-rime* ]] && {
      # The Fcitx5 an earlier screen's call started on this bus goes first.
      busctl --user --auto-start=no call org.fcitx.Fcitx5 /controller org.fcitx.Fcitx.Controller1 Exit 2>/dev/null; sleep 1
      mode=; [[ ${spec%%:*} == *-error ]] && mode=group-fails
      FAKE_FCITX5_MODE=$mode python3 "${0%/*}/fake-fcitx5.py" & fake=$!; sleep 1
    }
    LANGUAGE=$lang LANG=$lang.UTF-8 "$bin" "${a[@]}" & pid=$!
    sleep 3
    kill -0 $pid 2>/dev/null || { echo "$name: the app exited"; exit 1; }
    spectacle -b -n -a -o "$d/$name.png" 2>/dev/null
    kill $pid; wait $pid 2>/dev/null
    [[ -n $fake ]] && { kill $fake; wait $fake 2>/dev/null; }
    [[ -s $d/$name.png ]] || { echo "$name: no screenshot"; exit 1; }
    # SebType's own title bar on Wayland (#439): no KWin frame, SebType's own (#701) with its shadow showing
    # through: the Picnic outline at the window's top and left edges, its white edge inside, and the shadow
    # at the right; or the System style's grey line (the setup wizard's, #471) 10 px in, with its shadow below.
    python3 -c 'import sys; from PIL import Image
i = Image.open(sys.argv[1]).convert("RGBA"); w, h = i.size
if sys.argv[2] == "system": want = {(w // 2, 10): "B4B4B4", (10, h // 2): "B4B4B4"}; shadow = (w // 2, h - 1)
else: want = {(w // 2, 0): "5B331C", (0, h // 2): "5B331C", (w // 2, 6): "FFFFFF"}; shadow = (w - 1, h // 2)
sys.exit(any(i.getpixel(p) != (*bytes.fromhex(c), 255) for p, c in want.items()) or not 0 < i.getpixel(shadow)[3] < 255)' \
      "$d/$name.png" "${name##*-}" || { echo "$name: not in SebType's own frame"; exit 1; }
    # The wizard's window finds the pig in its own hidden launcher, there while it runs.
    [[ ${spec%%:*} != setup || -f $XDG_DATA_HOME/applications/sebtype-setup.desktop ]] ||
      { echo "$name: no launcher for the wizard's icon"; exit 1; }
    if [[ $lang != en_US && $(python3 -c 'import sys, numpy as n; from PIL import Image
a, b = (n.asarray(Image.open(f).convert("RGB")) for f in sys.argv[1:])
print("differs" if a.shape != b.shape or (a != b).any() else "same")' "$d/en-${spec%%:*}.png" "$d/$name.png") != differs ]]; then
      echo "$name: looks the same as in English"; exit 1
    fi
    echo "$name ok"
  done
done
echo all-screens-ok
SH
  chmod +x "$sb/shots.sh"
  # About shows a newer release (#422), as after a check that found one: no network in the shots. Its
  # notes are long enough to scroll in their own box (#440).
  mkdir -p "$sb/data/sebtype"
  notes="### New$(printf '\\n- **Change %s.** Something SebType does better now.' $(seq 12))"
  printf '{"auto": true, "checked": %s, "latest": "99.0.0", "notified": "", "notes": "%s"}\n' "$(date +%s)" "$notes" > "$sb/data/sebtype/update.json"
  # The wizard's last page (#445) with a global IM module to turn off, in the sandbox's own profile, and no
  # Fcitx5 on the private bus: its two steps left, each with its button; setupready-rime with the made-up
  # Fcitx5 above, its input method row done, whose groups "Rime" and "Work" have Rime, another step;
  # setupready-rime-error with Work unread; about-rime with it, without an update.
  echo 'export GTK_IM_MODULE=fcitx' > "$sb/.profile"
  private_dbus "$sb" -u WAYLAND_DISPLAY -u DISPLAY HOME="$sb" XDG_CONFIG_HOME="$sb/config" XDG_DATA_HOME="$sb/data" -- \
    kwin_wayland --virtual --no-lockscreen --socket "wl$$" --width 1000 --height 700 --exit-with-session \
    "$sb/shots.sh $bin $d 'langs:--page 0' 'keyboard:--page 1' 'theme:--page 2' 'privacy:--page 3' 'sync:--page 4' 'synclogin:--page 4 --sub 1' 'about:--page 5' 'fuzzy:--page 0 --sub 1' 'zhwords:--page 0 --sub 2' 'jawords:--page 0 --sub 3' 'setup:--setup $sb/no-installer' 'setupcommon:--setup $sb/no-installer --step 2' 'setupcommon-system:--setup $sb/no-installer --step 2 --theme system' 'setupsync:--setup $sb/no-installer --step 3' 'setupsync-system:--setup $sb/no-installer --step 3 --theme system' 'setupready:--setup $sb/no-installer --step 4' 'setupready-system:--setup $sb/no-installer --step 4 --theme system' 'setupready-rime:--setup $sb/no-installer --step 4' 'setupready-rime-error:--setup $sb/no-installer --step 4' 'about-rime:--page 5'" > "$sb/kwin.log" 2>&1
  cat "$d/status"; grep -qx all-screens-ok "$d/status"
}
export -f shots; export out sb
check every-screen-in-every-language 400 shots

# Sync & backup checks the saved login as it opens (#452): with a sebtype_sync.py server on this PC and a
# throwaway login in a private keyring, its Connection row says connected, then (the keyring's password
# changed) wrong password, then (the server stopped) unreachable. The screenshots are kept for the eye, and
# any two that look the same fail. English only: the words are checked by every-string-translated.
# shellcheck disable=SC2016  # the inner scripts get their paths as arguments
sync_check_shots() {
  local d=$sb/sync-check port shots=$out/configurator-shots
  mkdir -p "$d/server" "$d/config" "$d/data" "$shots"
  port=$(python3 -c 'import socket; s = socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1])')
  cat > "$d/shots.sh" <<'SH'
#!/usr/bin/env bash
bin=$1 tests=$2 shots=$3 d=$4 s=$5
exec >> "$d/status" 2>&1  # KWin doesn't pass its client's output on
shot() {
  LANGUAGE=en_US LANG=en_US.UTF-8 "$bin" --page 4 & pid=$!
  sleep 5  # the check: a wrong password waits a second at the server
  kill -0 $pid 2>/dev/null || { echo "$1: the app exited"; exit 1; }
  spectacle -b -n -a -o "$shots/en-$1.png" 2>/dev/null
  kill $pid; wait $pid 2>/dev/null
  [[ -s $shots/en-$1.png ]] || { echo "$1: no screenshot"; exit 1; }
  echo "$1 ok"
}
shot sync-connected
SEBTYPE_TEST_SYNC_PASSWORD=made-up-wrong-password "$tests" --ignored --exact sync::tests::private_login > /dev/null || exit 1
shot sync-login-failed
kill "$s"
shot sync-unreachable
python3 -c 'import itertools, sys, numpy as n; from PIL import Image
shots = {f: n.asarray(Image.open(f).convert("RGB")) for f in sys.argv[1:]}
same = [(a, b) for a, b in itertools.combinations(shots, 2) if shots[a].shape == shots[b].shape and (shots[a] == shots[b]).all()]
print("\n".join(f"{a} looks the same as {b}" for a, b in same) or "all-differ")' "$shots"/en-sync-{connected,login-failed,unreachable}.png
SH
  chmod +x "$d/shots.sh"
  private_dbus "$sb" -u WAYLAND_DISPLAY -u DISPLAY HOME="$d" XDG_CONFIG_HOME="$d/config" XDG_DATA_HOME="$d/data" -- bash -c '
    d=$1 port=$2 server=$3/../../sync-server/sebtype_sync.py
    SEBTYPE_TEST_SYNC_PASSWORD=$(head -c 18 /dev/urandom | base64)
    printf "%s\n" "$SEBTYPE_TEST_SYNC_PASSWORD" | python3 -I "$server" adduser --data "$d/server" --password-stdin sebtype-test || exit 1
    python3 -I "$server" serve --data "$d/server" --port "$port" > "$d/server.log" 2>&1 & s=$!
    head -c 18 /dev/urandom | base64 | gnome-keyring-daemon --unlock --components=secrets --daemonize > /dev/null
    export SEBTYPE_TEST_SYNC_SERVER=http://127.0.0.1:$port SEBTYPE_TEST_SYNC_USER=sebtype-test SEBTYPE_TEST_SYNC_PASSWORD
    "$5" --ignored --exact sync::tests::private_login > /dev/null || exit 1
    kwin_wayland --virtual --no-lockscreen --socket "wlc$$" --width 1000 --height 700 --exit-with-session \
      "$d/shots.sh $4 $5 $6 $d $s"
    kill $s 2>/dev/null; wait $s 2>/dev/null; true' _ "$d" "$port" "$PWD" "$bin" "$tests" "$shots" > "$out/configurator-test-sync-check-kwin.log" 2>&1
  cat "$d/status"; grep -qx all-differ "$d/status"
}
export -f sync_check_shots; export tests
check every-screen-sync-check 120 sync_check_shots

# Fcitx5 and Rime take the languages and Chinese settings the app writes (the ignored Rust test).
# shellcheck disable=SC2016,SC2086  # the inner script gets its paths as arguments; own_env is split
private_fcitx5() {
  private_dbus "$sb" -i PATH="$PATH" $own_env HOME="$sb" XDG_CONFIG_HOME="$sb/config" XDG_DATA_HOME="$sb/data" \
    -- bash -c '
      fcitx5 -k --disable=all --enable=dbus,keyboard,sebtype > "$1/fcitx5.log" 2>&1 & f=$!
      for _ in $(seq 50); do busctl --user status org.fcitx.Fcitx5 >/dev/null 2>&1 && break; sleep 0.2; done
      "$2" --ignored --exact linux::tests::private_fcitx5_takes_languages_and_chinese_settings
      rc=$?; kill $f; wait $f; exit $rc' _ "$sb" "$tests"
}
export -f private_fcitx5; export tests
check private-fcitx5-and-rime 300 private_fcitx5

# The Picnic window that test wrote draws SebType's pig at the start (#94), inside one flat rectangle (#461)
# with 0.2.0's round corners and shadow (#695):
# 中文 horizontal and vertical with the pinyin row over the candidates, 中文 with that row off (#447) and
# 日本語, and the popups of switches to 中文, EN and 日本語, pills bordered in the tray key's colours without
# the pig's room, then 中文 typed at once over the first, with the pig back (#476). A private Fcitx5 on X11 in a nested KWin, typed into over D-Bus. The screenshots are kept for the eye.
picnic_window() {
  cat > "$sb/picnic.sh" <<'SH'
#!/usr/bin/env bash
here=$1 sb=$2 out=$3
exec >> "$out/configurator-picnic.status" 2>&1  # KWin doesn't pass its client's output on
unset WAYLAND_DISPLAY  # Fcitx5 draws on Xwayland, where the window can be read back
echo "Xft.dpi: 96" | xrdb -merge
ui=$sb/config/fcitx5/conf/classicui.conf conf=$sb/config/sebtype/sebtype.conf
cp "$conf" "$conf.kept"
# The Rust test put setup's Chinese settings back: Rime deploys them once 中文 is typed in, here before any
# window is kept, until its build folder has been quiet for 5 s.
rime=$sb/data/fcitx5/rime; touch "$sb/picnic.start"
fcitx5 -k --disable=all --enable=dbus,dbusfrontend,xcb,classicui,keyboard,sebtype > "$out/configurator-picnic-fcitx5-deploy.log" 2>&1 & f=$!
for _ in $(seq 100); do busctl --user status org.fcitx.Fcitx5 >/dev/null 2>&1 && break; sleep 0.1; done
python3 "$here/candidate-window.py" "$sb/picnic-deploy.png" nihao zh > /dev/null
for _ in $(seq 240); do
  [[ -n $(find "$rime/build" -newer "$sb/picnic.start" -print -quit) && -z $(find "$rime/build" -newermt '5 seconds ago' -print -quit) ]] && break
  sleep 1
done
kill $f; wait $f
for o in horizontal vertical no-pinyin-row ja switch switch-en switch-ja switch-then-type; do
  sed -i "s/^Vertical Candidate List=.*/Vertical Candidate List=$([[ $o == vertical ]] && echo True || echo False)/" "$ui"
  cp "$conf.kept" "$conf"; [[ $o == no-pinyin-row ]] && printf '[Candidates]\nPinyinRow=0\n' >> "$conf"
  fcitx5 -k --disable=all --enable=dbus,dbusfrontend,xcb,classicui,keyboard,sebtype > "$out/configurator-picnic-fcitx5-$o.log" 2>&1 & f=$!
  for _ in $(seq 100); do busctl --user status org.fcitx.Fcitx5 >/dev/null 2>&1 && break; sleep 0.1; done
  sleep 3  # Rime loads its schema
  case $o in ja) keys=("nihongo  " ja) ;; switch) keys=("" zh) ;; switch-en | switch-ja) keys=("" "${o#switch-}") ;; *) keys=(nihao zh) ;; esac  # Windows' test's keys
  read -r size pink flat gap border fill icon round < <([[ $o == switch-then-type ]] && export SWITCH=1; python3 "$here/candidate-window.py" "$out/configurator-picnic-$o.png" "${keys[@]}")
  kill $f; wait $f
  # The switch popup is a pill, the language with Windows' margin round it and no pig's room, in the box's
  # cream with a border of the tray key's colour, as pc/icons/build.py wrote it for C++ (#476).
  key=$(sed -n "s/.*\"${icon#sebtype-}\") return 0x\(.*\);/\1/p" "$here/../../core/include/sebtype/keycap.h")
  if [[ $o == switch* && $o != *-then-* ]]; then
    if [[ ${flat:-0} == 1 && ${round:-0} == 1 && ${gap#-} -le 3 && -n $key && $border == "$key" && $fill == "$cream" ]]
    then echo "$o ok: $size round pill, $gap px more room left of the text, #$fill in #$border as $icon"
    else echo "$o: no round pill in the key's colour (${size:-no window}, flat ${flat:-0}, round ${round:-0}, $gap px more left, #$fill in #$border, $icon #$key)"; fi
  elif [[ ${flat:-0} == 1 && ${round:-0} == 1 && ${pink:-0} -gt 100 ]]; then
    cream=$fill  # the box's
    echo "$o ok: $size, $pink logo pixels, flat with round corners and a shadow, #$fill"
  else echo "$o: no logo in a flat, round rectangle (${size:-no window}, ${pink:-0} logo pixels, flat ${flat:-0}, round ${round:-0})"; fi
done
# The candidate box's theme is back once Fcitx5 quits, even within the popup's second.
theme=$sb/data/fcitx5/themes/sebtype-picnic
if [[ ! -e $theme/theme.box ]] && ! grep -qzP 'ContentMargin\]\nLeft=9\n' "$theme/theme.conf"; then echo "box-theme ok: back"
else echo "box-theme: $(grep -A2 ContentMargin "$theme/theme.conf" | tr '\n' ' ')"; fi
mv "$conf.kept" "$conf"
SH
  chmod +x "$sb/picnic.sh"; rm -f "$out/configurator-picnic.status"
  # shellcheck disable=SC2086  # own_env is split
  private_dbus "$sb" -u WAYLAND_DISPLAY -u DISPLAY $own_env HOME="$sb" XDG_CONFIG_HOME="$sb/config" XDG_DATA_HOME="$sb/data" -- \
    kwin_wayland --virtual --xwayland --no-lockscreen --socket "wp$$" --width 1000 --height 700 --exit-with-session \
    "$sb/picnic.sh $PWD $sb $out" > "$out/configurator-picnic-kwin.log" 2>&1
  cat "$out/configurator-picnic.status"; [[ $(grep -c ' ok: ' "$out/configurator-picnic.status") == 9 ]]
}
export -f picnic_window
check picnic-candidate-window 450 picnic_window

# Sync (#180) with a sebtype_sync.py server on this PC, both ways, then delete on the server: a sandbox
# of its own (the checks above change its settings), with a made-up device id and no sync_dir, so Rime
# writes only there, a throwaway login in a private keyring (gnome-keyring), and made-up words.
# shellcheck disable=SC2016,SC2086  # the inner script gets its paths as arguments; own_env is split
private_sync() {
  local d=$sb/sync-account rime port
  sandbox "$d"; mkdir -p "$d/server"
  rime=$d/data/fcitx5/rime
  sed -i 's|translator/enable_user_dict: false|translator/enable_user_dict: true|' "$rime/rime_ice.custom.yaml" 2>/dev/null
  rm -f "$d/config/mozc/user_dictionary.db"  # only made-up Japanese words
  port=$(python3 -c 'import socket; s = socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1])')
  private_dbus "$sb" -i PATH="$PATH" $own_env HOME="$d" XDG_CONFIG_HOME="$d/config" XDG_DATA_HOME="$d/data" \
    -- bash -c '
      d=$1 here=$2 port=$3 server=$2/../../sync-server/sebtype_sync.py
      SEBTYPE_TEST_SYNC_PASSWORD=$(head -c 18 /dev/urandom | base64)
      printf "%s\n" "$SEBTYPE_TEST_SYNC_PASSWORD" | python3 -I "$server" adduser --data "$d/server" --password-stdin sebtype-test || exit 1
      python3 -I "$server" serve --data "$d/server" --port "$port" > "$d/server.log" 2>&1 & s=$!
      head -c 18 /dev/urandom | base64 | gnome-keyring-daemon --unlock --components=secrets --daemonize > /dev/null
      fcitx5 -k --disable=all --enable=dbus,dbusfrontend,keyboard,sebtype > "$d/fcitx5.log" 2>&1 & f=$!
      for _ in $(seq 50); do busctl --user status org.fcitx.Fcitx5 >/dev/null 2>&1 && break; sleep 0.2; done
      # Rime opens its learned words (rime_ice.userdb) once 中文 is in use: one key in a private input context.
      python3 - <<"PY"
import os, time
from gi.repository import Gio, GLib
bus = Gio.bus_get_sync(Gio.BusType.SESSION)
def call(path, iface, method, sig=None, *args):
    return bus.call_sync("org.fcitx.Fcitx5", path, iface, method, GLib.Variant(sig, args) if sig else None,
                         None, Gio.DBusCallFlags.NO_AUTO_START, 10000, None).unpack()
ic, _ = call("/org/freedesktop/portal/inputmethod", "org.fcitx.Fcitx.InputMethod1", "CreateInputContext", "(a(ss))", [("program", "sebtype-test")])
call(ic, "org.fcitx.Fcitx.InputContext1", "FocusIn")
for _ in range(100):  # the sebtype add-on loads a moment after Fcitx5 is on the bus
    try:
        call("/sebtype", "org.sebtype.Core1", "SetLanguage", "(s)", "zh")
        break
    except GLib.Error:
        time.sleep(0.2)
# Rime takes no keys while it deploys after its start: "a" and Escape until its learned words are open.
userdb = os.path.join(os.environ["XDG_DATA_HOME"], "fcitx5/rime/rime_ice.userdb")
for _ in range(60):
    for sym, code in ((0x61, 38), (0xff1b, 9)):
        for release in (False, True):
            call(ic, "org.fcitx.Fcitx.InputContext1", "ProcessKeyEvent", "(uuubu)", sym, code, 0, release, 0)
    if os.path.isdir(userdb):
        break
    time.sleep(0.5)
else:
    print("Rime has no rime_ice.userdb: 中文 never came up")
PY
      export SEBTYPE_TEST_SYNC_SERVER=http://127.0.0.1:$port SEBTYPE_TEST_SYNC_USER=sebtype-test SEBTYPE_TEST_SYNC_PASSWORD
      "$here/target/release/sebtype-configurator-test" --ignored --exact sync::tests::private_server_syncs_both_ways_and_delete_clears_it
      rc=$?; kill $f $s; wait $f $s
      cp "$d/fcitx5.log" "$4/configurator-test-private-sync-fcitx5.log"
      ls -lR --time-style=+%T "$XDG_DATA_HOME/fcitx5/rime/sync" "$XDG_DATA_HOME/fcitx5/rime" > "$4/configurator-test-private-sync-rime.txt" 2>&1
      exit $rc' _ "$d" "$PWD" "$port" "$out"
}
export -f private_sync sandbox rime_folder fcitx5_profile
check private-sync 300 private_sync

# Forget learned words while Rime and Mozc are open, then type, then restart (#375): a sandbox of its own
# with learning on and a new Mozc profile (default settings, no words of this account), made-up typing only.
# shellcheck disable=SC2086  # own_env is split
private_forget() {
  local d=$sb/forget-account
  sandbox "$d"
  rm -rf "$d/config/mozc"
  sed -i 's|translator/enable_user_dict: false|translator/enable_user_dict: true|' "$d/data/fcitx5/rime/rime_ice.custom.yaml" 2>/dev/null
  rm -f "$out/forget-results.txt"
  private_dbus "$sb" -i PATH="$PATH" $own_env HOME="$d" XDG_CONFIG_HOME="$d/config" XDG_DATA_HOME="$d/data" \
    -- python3 ../linux/test-forget.py "$out" "$tests" "$bin"
}
export -f private_forget
check private-forget 600 private_forget

# Mozc's learned conversions sync (#409): a sandbox of its own with a new Mozc profile and a made-up device id
# (as private-sync's), a sebtype_sync.py server on this PC with a throwaway login in a private keyring, a
# made-up phone's record on it, and made-up typing only.
# shellcheck disable=SC2016,SC2086  # the inner script gets its paths as arguments; own_env is split
private_learned_sync() {
  local d=$sb/learned-sync-account port
  sandbox "$d"; mkdir -p "$d/server"
  rm -rf "$d/config/mozc"
  sed -i '/^sync_dir:/d; s/^installation_id:.*/installation_id: "sebtype-test-pc"/' "$d/data/fcitx5/rime/installation.yaml"
  rm -f "$out/learned-sync-results.txt" "$out/learned-sync-configurator.log"
  port=$(python3 -c 'import socket; s = socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1])')
  private_dbus "$sb" -i PATH="$PATH" $own_env HOME="$d" XDG_CONFIG_HOME="$d/config" XDG_DATA_HOME="$d/data" \
    -- bash -c '
      d=$1 here=$2 port=$3 out=$4 server=$2/../../sync-server/sebtype_sync.py
      SEBTYPE_TEST_SYNC_PASSWORD=$(head -c 18 /dev/urandom | base64)
      printf "%s\n" "$SEBTYPE_TEST_SYNC_PASSWORD" | python3 -I "$server" adduser --data "$d/server" --password-stdin sebtype-test || exit 1
      python3 -I "$server" serve --data "$d/server" --port "$port" > "$d/server.log" 2>&1 & s=$!
      head -c 18 /dev/urandom | base64 | gnome-keyring-daemon --unlock --components=secrets --daemonize > /dev/null
      export SEBTYPE_TEST_SYNC_SERVER=http://127.0.0.1:$port SEBTYPE_TEST_SYNC_USER=sebtype-test SEBTYPE_TEST_SYNC_PASSWORD
      python3 "$here/../linux/test-learned-sync.py" "$out" "$here/target/release/sebtype-configurator-test" "$here/target/release/sebtype-configurator"
      rc=$?; kill $s; wait $s; exit $rc' _ "$d" "$PWD" "$port" "$out"
}
export -f private_learned_sync
check private-learned-sync 600 private_learned_sync

# Sync when the network comes back (#377): the units the Configurator's login makes, in a private systemd
# user manager that starts nothing else, with the network trigger watching a file of the sandbox instead of
# resolv.conf (a drop-in), so the PC's network is never touched. Each sync's start and end go in runs.txt;
# its server isn't there, so it ends offline. Checked:
# - a new resolv.conf runs the real sync after it settles;
# - changes while a sync runs (held inside the sync, by holding its words.lock past the moment the sync
#   planned for them comes) come to exactly one more sync once it ends;
# - a change just after a sync waits until 2 minutes after it;
# - setup-ime.sh's uninstall, with a --network-changed and a sync waiting for the schedule lock it holds,
#   leaves no trigger, planned sync or file behind, nor does a sync that was running and ends after it (#401).
# shellcheck disable=SC2016  # the inner script gets its paths as arguments
reconnect_sync() {
  local d=$sb/reconnect-account u
  u=$d/config/systemd/user
  mkdir -p "$u/sebtype-sync.service.d" "$u/sebtype-sync-network.service.d" "$u/sebtype-sync.path.d" "$u/sebtype-sync.timer.d" "$d/data/sebtype"
  cat > "$u/sebtype-sync.service.d/runs.conf" <<EOF
[Service]
ExecStartPre=/bin/sh -c 'echo start \$(date +%%s) >> $d/runs.txt'
ExecStopPost=/bin/sh -c 'echo end \$(date +%%s) >> $d/runs.txt'
EOF
  printf '[Path]\nPathChanged=\nPathChanged=%s\n' "$d/resolv.conf" > "$u/sebtype-sync.path.d/sandbox.conf"
  # Only the network starts syncs here: no sync 2 minutes after the manager starts.
  printf '[Timer]\nOnStartupSec=\nOnUnitActiveSec=30min\n' > "$u/sebtype-sync.timer.d/sandbox.conf"
  printf '[Unit]\nDescription=Nothing\n' > "$u/sebtype-test.target"
  private_dbus "$sb" -i PATH="$PATH" HOME="$d" XDG_CONFIG_HOME="$d/config" XDG_DATA_HOME="$d/data" -- bash -c '
    d=$1 bin=$2 here=$3 units=$1/config/systemd/user own=$1/data/sebtype
    fail() { echo "FAIL: $1"; cat "$d/runs.txt" 2>/dev/null; tail -20 "$d/manager.log"; exit 1; }
    status() { sed -n "s/.*\"status\": *\"\([^\"]*\)\".*/\1/p" "$own/sync.json" 2>/dev/null; }
    until_() { local i; for ((i = 0; i < $1 * 5; i++)); do eval "$2" && return 0; sleep 0.2; done; return 1; }
    runs() { cat "$d/runs.txt" 2>/dev/null | grep -c "^$1"; }
    at() { grep "^$1" "$d/runs.txt" | sed -n "$2s/^$1 //p"; }  # start|end, the nth one
    change() { echo "nameserver 192.0.2.$1" > "$d/r.tmp"; mv "$d/r.tmp" "$d/resolv.conf"; }
    active() { systemctl --user is-active -q "$1"; }
    hold() { flock "$own/$1" sh -c "until [ -e \"$d/release-$1\" ]; do sleep 0.2; done" & }  # until release <lock>
    release() { touch "$d/release-$1"; }
    # The syncs and the network trigger see only this sandbox, never the owner'"'"'s sync.json or keyring.
    for s in sebtype-sync sebtype-sync-network; do
      printf "[Service]\nEnvironment=\"HOME=%s\" \"XDG_CONFIG_HOME=%s\" \"XDG_DATA_HOME=%s\" \"DBUS_SESSION_BUS_ADDRESS=%s\"\n" \
        "$d" "$d/config" "$d/data" "$DBUS_SESSION_BUS_ADDRESS" > "$units/$s.service.d/sandbox.conf"
    done
    SYSTEMD_LOG_TARGET=console SYSTEMD_LOG_COLOR=0 /usr/lib/systemd/systemd --user --unit=sebtype-test.target > "$d/manager.log" 2>&1 & m=$!
    # systemd leaves its inaccessible/ files without permissions: the sandbox couldn'"'"'t be removed.
    trap "release words.lock; release undo; kill $m; wait $m; cp \"$d/manager.log\" \"$4/configurator-test-reconnect-manager.log\"; chmod -R u+rwx \"\$XDG_RUNTIME_DIR\"" EXIT
    until_ 10 "[[ -S \$XDG_RUNTIME_DIR/systemd/private ]]" || fail "the private systemd didn'"'"'t start"
    head -c 18 /dev/urandom | base64 | gnome-keyring-daemon --unlock --components=secrets --daemonize > /dev/null
    printf "http://127.0.0.1:9\nsebtype-test\n%s\n" "$(head -c 18 /dev/urandom | base64)" | "$bin" --save-login ||
      fail "--save-login"
    active sebtype-sync.path && systemctl --user is-enabled -q sebtype-sync.path || fail "the network trigger isn'"'"'t on"
    echo "sync on: timer $(systemctl --user is-active sebtype-sync.timer), network trigger active, status $(status)"
    sleep 3; [[ $(runs start) == 0 ]] || fail "a sync ran before the network came back"

    hold words.lock
    t0=$(date +%s); change 1
    until_ 60 "[[ \$(runs start) == 1 ]]" || fail "no sync within a minute of the network coming back"
    echo "the network came back: a sync started $(( $(at start 1) - t0 )) s later"
    sleep 2; for i in $(seq 2 11); do change "$i"; sleep 0.1; done
    until_ 10 "active sebtype-sync-soon.timer" || fail "the changes during the sync planned nothing"
    until_ 150 "! active sebtype-sync-soon.timer" || fail "the sync planned for them never came"
    [[ $(runs end) == 0 ]] || fail "the sync ended before the one planned for the changes came"
    echo "10 changes during the sync: the sync planned for them came $(( $(date +%s) - $(at start 1) )) s into it"
    release words.lock
    until_ 60 "[[ \$(runs end) == 2 ]]" || fail "the changes during the sync were lost: $(runs start) syncs"
    sleep 20
    [[ $(runs start) == 2 ]] || fail "10 changes during a sync ran $(( $(runs start) - 1 )) syncs, not 1"
    [[ $(cut -d" " -f1 "$d/runs.txt" | uniq | wc -l) == 4 ]] || fail "two syncs at once"
    [[ $(status) == offline ]] || fail "status $(status), not offline"
    echo "once it ended: one more sync $(( $(at start 2) - $(at end 1) )) s later, never two at once, status $(status)"

    change 12
    until_ 180 "[[ \$(runs start) == 3 ]]" || fail "no sync after the change that came just after one"
    apart=$(( $(at start 3) - $(at start 2) ))
    ((apart >= 118 && apart <= 140)) || fail "syncs $apart s apart, not 2 minutes"
    echo "a change just after a sync: the next one $apart s after it"
    until_ 60 "[[ \$(runs end) == 3 ]]"
    active sebtype-sync.path || fail "the changes stopped the network trigger"

    leftovers() {  # true, naming them, if any is left
      local f
      for f in "$units"/sebtype-sync.{path,timer,service} "$units"/sebtype-sync-network.service "$own"/{sync.json,network-state,schedule.lock}; do
        [[ -e $f ]] && echo "$f"
      done | grep .
    }
    # The uninstall, held while it holds the schedule lock (its first systemctl waits for release undo).
    real=$(command -v systemctl); mkdir -p "$d/held"
    printf "#!/bin/sh\n[ \"\$2\" = disable ] && until [ -e %s/release-undo ]; do sleep 0.2; done\nexec %s \"\$@\"\n" "$d" "$real" > "$d/held/systemctl"
    chmod +x "$d/held/systemctl"
    HOME=$d PATH=$d/held:$PATH bash "$here/../linux/setup-ime.sh" --undo-configurator > "$d/undo.log" 2>&1 & undo=$!
    until_ 10 "! flock -n \"\$own/schedule.lock\" true" || fail "the uninstall doesn'"'"'t take the schedule lock"
    change 13
    until_ 10 "[[ \$(systemctl --user is-active sebtype-sync-network.service) == activating ]]" ||
      fail "--network-changed isn'"'"'t waiting for the schedule lock"
    systemctl --user start --no-block sebtype-sync.service
    sleep 2; [[ $(systemctl --user is-active sebtype-sync.service) == activating ]] ||
      fail "the sync isn'"'"'t waiting for the schedule lock"
    release undo
    wait $undo || fail "the uninstall failed: $(tail -5 "$d/undo.log")"
    until_ 30 "[[ \$(systemctl --user is-active sebtype-sync.service) != activating ]]" || fail "the waiting sync never ended"
    sleep 5
    for x in sebtype-sync.path sebtype-sync-network.service sebtype-sync-soon.timer; do
      active "$x" && fail "$x still runs after the uninstall"
    done
    left=$(leftovers) && fail "files left after the uninstall: $left"
    echo "the uninstall, with --network-changed and a sync waiting: no trigger, planned sync or file left"

    # A sync running through the uninstall (held in its pull by words.lock), ending after it.
    printf "http://127.0.0.1:9\nsebtype-test\n%s\n" "$(head -c 18 /dev/urandom | base64)" | "$bin" --save-login ||
      fail "--save-login again"
    rm "$d/release-words.lock"; hold words.lock
    systemctl --user start --no-block sebtype-sync.service
    until_ 10 "[[ \$(runs start) == 5 ]]" || fail "the second sync didn'"'"'t start"
    sleep 2
    HOME=$d bash "$here/../linux/setup-ime.sh" --undo-configurator > "$d/undo2.log" 2>&1 || fail "the second uninstall failed: $(tail -5 "$d/undo2.log")"
    release words.lock
    until_ 30 "[[ \$(systemctl --user is-active sebtype-sync.service) != activating ]]" || fail "the running sync never ended"
    left=$(leftovers) && fail "files left by the sync that ended after the uninstall: $left"
    echo "a sync running through the uninstall: no file left once it ended"
' _ "$d" "$bin" "$PWD" "$out"
}
export -f reconnect_sync
check sync-on-network-reconnect 700 reconnect_sync

# The daily update check (#422) against a release served here, with a fake notification server in a
# private D-Bus session: notified once, a click opens About, the switch and the old tags, and the shipping
# build ignoring the test's release (test-update.py).
# Nothing is downloaded or installed.
update_check() {
  local d=$sb/update-account
  mkdir -p "$d/config" "$d/data"
  private_dbus "$sb" -u WAYLAND_DISPLAY -u DISPLAY -i PATH="$PATH" HOME="$d" XDG_CONFIG_HOME="$d/config" XDG_DATA_HOME="$d/data" \
    XDG_CACHE_HOME="$d/cache" -- python3 test-update.py "$bin-update-test" "$bin"
}
export -f update_check
check update-check 300 update_check

! selected setup-ime || doc_portal document-portal-kept-before-setup-ime after
check setup-ime 900 ../linux/test-setup-ime.sh

# The sandbox's leftover processes stopped first: one could still unmount it.
o=$(cleanup) || result FAIL sandbox-stopped "$o"
trap - EXIT
doc_portal document-portal-kept after
! grep -q '^FAIL' "$results"

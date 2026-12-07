#!/usr/bin/env bash
# shellcheck disable=SC2329  # the checks run through check()
# Tests a release's Linux installer (#421, #427) as the Configurator's update installs it (#422), in a fresh
# pinned Fedora (versions.sh) with Fedora's Rime (fcitx5-rime, librime and its plugins), or with an older
# release installed over it first: --install-rpms-only installs sebtype and leaves Fedora's librime as it is,
# or puts it back where an older release had replaced it (#527); SebType's version is VERSION's, every
# installed file is the package's, the files setup's user part copies are this checkout's, every library finds
# what it links, the add-on uses SebType's own Pinyin/Wubi engine (no librime), the package needs only sonames Fedora keeps across releases,
# Fcitx5 loads the add-on, sebtype-setup runs cleanly as a normal user, a Rime profile from before the update
# keeps its learned words, My words and settings, a system update and a later
# librime-predict install work, removing sebtype leaves Fedora's Rime working, and with sebtype installed
# again the upgrade to the next Fedora release goes through and Fcitx5 still loads it (#540).
#
#   linux/test-rpms.sh [--skip-release-upgrade] INSTALLER [OLD_INSTALLER]
#                                                  # SebType-setup-<version>-linux-x86_64.sh (CI's artifact
#                                                  # sebtype-linux-setup); OLD_INSTALLER: a release's, e.g. 0.2.0's
#
# One line per check; logs in ~/scratch/SebType/<task>/test-rpms/. Exits 0 only when all pass.
set -uo pipefail
here=$(cd "$(dirname "$0")" && pwd)
# shellcheck source-path=SCRIPTDIR source=versions.sh
source "$here/versions.sh"

if [[ ${1-} != --inside ]]; then
  # shellcheck source-path=SCRIPTDIR source=../tools/lib.sh
  source "$here/../tools/lib.sh"
  skip_release_upgrade=0
  pos=()
  while (($#)); do
    case $1 in
      --skip-release-upgrade) skip_release_upgrade=1 ;;
      --) shift; pos+=("$@"); break ;;
      -*) echo "usage: linux/test-rpms.sh [--skip-release-upgrade] INSTALLER [OLD_INSTALLER]" >&2; exit 2 ;;
      *) pos+=("$1") ;;
    esac
    shift
  done
  ((${#pos[@]} >= 1 && ${#pos[@]} <= 2)) || {
    echo "usage: linux/test-rpms.sh [--skip-release-upgrade] INSTALLER [OLD_INSTALLER]" >&2
    exit 2
  }
  installer=$(readlink -f "${pos[0]}")
  old=${pos[1]:+$(readlink -f "${pos[1]}")}
  command -v podman >/dev/null || { echo "preflight: podman missing"; exit 1; }
  for f in "$installer" ${old:+"$old"}; do [[ -f $f ]] || { echo "preflight: $f missing"; exit 1; }; done
  log=$TASK_OUT/test-rpms; rm -rf "$log"; mkdir -p "$log"
  inside_args=(--inside)
  ((skip_release_upgrade)) && inside_args+=(--skip-release-upgrade)
  exec podman run --rm -v "$installer:/installer.sh:ro,z" ${old:+-v "$old:/old.sh:ro,z"} -v "$here/..:/src:ro,z" \
    -v "$log:/log:z" "$BUILD_IMAGE" bash /src/linux/test-rpms.sh "${inside_args[@]}"
fi

shift
skip_release_upgrade=0
while (($#)); do
  case $1 in
    --skip-release-upgrade) skip_release_upgrade=1 ;;
    *) echo "unknown internal option: $1" >&2; exit 2 ;;
  esac
  shift
done

failed=0
check() { # name function...: each within 15 minutes (timeout can't run a function); exit 77 skips it
  local name=$1 pid watch rc t=$SECONDS; shift
  "$@" > "/log/$name.log" 2>&1 & pid=$!
  { sleep 900; kill "$pid"; } 2>/dev/null & watch=$!
  wait "$pid"; rc=$?
  kill "$watch" 2>/dev/null
  if ((rc == 0)); then echo "PASS $name ($((SECONDS - t))s)"
  elif ((rc == 77)); then echo "SKIP $name: $(tail -n 1 "/log/$name.log")"
  else echo "FAIL $name ($((SECONDS - t))s): see test-rpms/$name.log"; tail -n 30 "/log/$name.log" || true; failed=1; fi
}
rime=(librime librime-lua librime-octagram librime-tools fcitx5-rime)

echo 'throttle=35M' >> /etc/dnf/dnf.conf
dnf -y -q install fcitx5 "${rime[@]}" binutils dbus-daemon python3-gobject-base > /log/before.log 2>&1 ||
  { echo "preflight: Fedora's fcitx5 and Rime don't install (see test-rpms/before.log)"; exit 1; }
if [[ -f /old.sh ]]; then
  sh /old.sh --install-rpms-only > /log/old.log 2>&1 || { echo "preflight: the old installer fails (see test-rpms/old.log)"; exit 1; }
fi
rpm -qa --qf '%{NAME}-%{VERSION}-%{RELEASE}\n' 'sebtype*' 'librime*' 'fcitx5-rime*' | sort > /log/packages-before.txt

# A user's legacy Rime + Mozc profile from before the update, which it must keep (#540, #564, #565):
# 3000 learned Chinese words in LevelDB + My words + Traditional Chinese on, and legacy Mozc
# user_dictionary.db (SebType + other dict), config1.db (HalfWidthSpace=true), and mozc_learned.txt.
home=/tmp/sebtype-tester user_rime=/tmp/sebtype-tester/.local/share/fcitx5/rime user_mozc=/tmp/sebtype-tester/.config/mozc
as_tester() { chroot --userspec=1000:1000 / env HOME="$home" USER=tester "$@"; }
seed_profile() {
  local header i
  echo "tester:x:1000:1000::$home:/bin/bash" >> /etc/passwd  # for D-Bus
  mkdir -p "$user_rime" "$user_mozc" && chown -R 1000:1000 "$home" || return 1
  header=$'# Rime user dictionary\n#@/db_name\trime_ice\n#@/db_type\tuserdb\n#@/rime_version\t1.16.1'
  { echo "$header"; for ((i = 1; i <= 3000; i++)); do printf 'ce shi %d \t测试词条%d\tc=3 d=3 t=1\n' "$i" "$i"; done; } > /tmp/learned.txt
  printf '%s\nling \t另一条\tc=1 d=1 t=1\n' "$header" > /tmp/one-more.txt
  as_tester sh -c "cd $user_rime && rime_dict_manager --restore /tmp/learned.txt && rime_dict_manager --restore /tmp/one-more.txt &&
    printf '# SebType: My words\n测词\tceci\n' > custom_phrase.txt && printf 'patch:\n  switches/@2/reset: 1\n' > rime_ice.custom.yaml" &&
    ls "$user_rime"/rime_ice.userdb/*.ldb &&
    as_tester python3 - "$user_mozc" <<'PY'
import os, sys
d = sys.argv[1]
def varint(n):
    out = bytearray()
    while n > 0x7f: out.append((n & 0x7f) | 0x80); n >>= 7
    out.append(n); return bytes(out)
def fld(n, v):
    if isinstance(v, bytes): return varint(n << 3 | 2) + varint(len(v)) + v
    return varint(n << 3) + varint(v)
def entry(r, w, pos): return fld(4, fld(1, r.encode()) + fld(2, w.encode()) + fld(5, pos))
d1 = fld(2, fld(1, 7) + fld(3, b"SebType") + entry("もふてすと", "モフ試験語", 1))
d2 = fld(2, fld(1, 8) + fld(3, b"Other") + entry("がいぶ", "外部語", 1))
open(os.path.join(d, "user_dictionary.db"), "wb").write(d1 + d2)
# config1.db: space_character_form (47) = FUNDAMENTAL_HALF_WIDTH (2)
open(os.path.join(d, "config1.db"), "wb").write(fld(47, 2))
open(os.path.join(d, "mozc_learned.txt"), "w", encoding="utf-8").write(
    "# SebType mozc_learned 1\nきしゃ\t汽車\t1700000100\n"
)
PY
}
seed_profile > /log/seed-profile.log 2>&1 || { echo "preflight: the Rime profile doesn't seed (see test-rpms/seed-profile.log)"; exit 1; }

# Fedora's Rime packages are Fedora's and as Fedora packed them, and those not installed before still aren't.
fedora_rime() {
  local p
  for p in "${rime[@]}"; do
    [[ $(rpm -q --qf '%{RELEASE}' "$p") == *.fc44 && $(rpm -q --qf '%{RELEASE}' "$p") != *sebtype* ]] || { echo "$p: $(rpm -q "$p")"; return 1; }
  done
  rpm -V "${rime[@]}" || return 1
  for p in librime-predict librime-devel; do
    ! rpm -q "$p" || { echo "$p was installed"; return 1; }
  done
}

# The update's admin step (#427): extracts and verifies the embedded RPM and installs sebtype; Fedora's librime
# stays, or comes back where an older release had put SebType's in its place.
update() {
  sh /installer.sh --help &&
    sh /installer.sh --install-rpms-only
}
check update-installs update

# sebtype is VERSION's; Fedora's Rime is Fedora's; setup's versions.sh knows VERSION.
versions() {
  local want
  want=$(< /src/VERSION)
  [[ $(rpm -q --qf '%{VERSION}-%{RELEASE}' sebtype) == "$want-$SEBTYPE_RPM_RELEASE" ]] || { echo "sebtype: $(rpm -q sebtype), not $want"; return 1; }
  fedora_rime &&
    [[ $(bash -c 'source /usr/libexec/sebtype/versions.sh; echo "$SEBTYPE_VERSION"') == "$want" ]]
}
check versions versions

# Every file of the package is as packed (size, digest, mode, links).
verify() { rpm -V sebtype && rpm -ql sebtype; }
check files-as-packed verify

# The add-on uses SebType's own zero-GPL Pinyin/Wubi Chinese (#564, #738) and Japanese (#565) engines:
# it links no librime, Mozc, protobuf, glog, yaml-cpp, leveldb, snappy or lua, exports no Rime/Mozc
# symbols, ships zero libsebtype-mozc.so, and carries zero GPL-3.0 code.
no_librime() {
  local so=/usr/lib64/fcitx5/sebtype.so lic
  ! ldd "$so" | grep -iE 'rime|mozc|protobuf|glog|yaml-cpp|leveldb|snappy|lua' &&
    ! nm -D --defined-only "$so" | grep -E 'rime_get_api|Rime[A-Z]|4rime|sebtype_mozc' &&
    nm -D --defined-only "$so" | grep -q fcitx_addon_factory_instance &&
    [[ ! -e /usr/lib64/sebtype/libsebtype-mozc.so && ! -d /usr/lib64/sebtype ]] &&
    lic=$(rpm -q --qf '%{LICENSE}\n' sebtype) && ! grep -qiE '(^|[^A-Za-z])GPL-3\.0' <<<"$lic"
}
check no-librime-or-mozc no_librime

# The package needs no library a Fedora release may drop or rename (#540): the add-on links marisa and
# OpenCC statically, and needs only glibc's, GCC's, Fcitx5's, libpng's and fontconfig's.
stable_sonames() {
  local requires
  requires=$(rpm -q --requires sebtype) || return 1
  ! grep '\.so' <<<"$requires" |
    grep -vE '^(libc|libm|libstdc\+\+|libgcc_s|ld-linux-x86-64)\.so\.[0-9]+\(|^libFcitx5(Core|Config|Utils)\.so|^libpng16\.so\.16\(|^libfontconfig\.so\.1\('
}
check stable-sonames stable_sonames

# Fcitx5 loads the add-on and its input method, without a display, in its own D-Bus session.
# Exits as soon as both log lines appear, keeping 20 s as the upper-bound timeout.
fcitx5_loads() {
  local h logf rc
  h=$(mktemp -d)
  logf=$(mktemp)
  HOME=$h timeout 20 dbus-run-session -- bash -c '
    logf=$1
    fcitx5 --verbose="*=5" --disable=all --enable=dbus,keyboard,sebtype >"$logf" 2>&1 &
    pid=$!
    ok=0
    for ((i = 0; i < 100; i++)); do
      if grep -q "Loaded addon sebtype" "$logf" && grep -q "input method(s) in addon sebtype" "$logf"; then
        ok=1
        break
      fi
      kill -0 "$pid" 2>/dev/null || break
      sleep 0.2
    done
    kill "$pid" 2>/dev/null || true
    wait "$pid" 2>/dev/null || true
    exit $((1 - ok))
  ' _ "$logf"
  rc=$?
  ((rc == 0)) || cat "$logf"
  rm -rf "$h" "$logf"
  return "$rc"
}
check fcitx5-loads fcitx5_loads

expected() {
  local f
  for f in /usr/lib64/fcitx5/sebtype.so /usr/share/fcitx5/addon/sebtype.conf \
    /usr/share/sebtype/fcitx5/addon/notificationitem.conf /usr/libexec/sebtype/sebtype-configurator \
    /usr/share/sebtype/zh.dict /usr/share/sebtype/wb86.dict /usr/share/sebtype/ja.dict \
    /usr/share/sebtype/chinese.gguf /usr/share/sebtype/japanese.gguf \
    /usr/share/licenses/sebtype/ja-dict-SOURCE.txt; do
    [[ -s $f ]] || { echo "missing: $f"; return 1; }
  done
  for f in /usr/lib64/sebtype/libsebtype-mozc.so /usr/libexec/sebtype/rime-data.zip /usr/libexec/sebtype/mozc-keymap.tsv; do
    [[ ! -e $f ]] || { echo "unexpected legacy file: $f"; return 1; }
  done
  [[ $(readlink -f /usr/bin/sebtype-setup) == /usr/libexec/sebtype/setup-ime.sh ]] || { echo "sebtype-setup isn't setup"; return 1; }
  # The licences of the dictionaries and static libraries the add-on carries (zero GPL-3.0).
  for f in llama.cpp marisa-trie opencc rapidjson zh-dict wb86-dict ja-dict; do
    [[ -s /usr/share/licenses/sebtype/$f-LICENSE ]] || { echo "missing: $f's licence"; return 1; }
  done
  for f in librime librime-lua librime-octagram glog yaml-cpp snappy leveldb lua protobuf abseil utf8-range mozc; do
    [[ ! -e /usr/share/licenses/sebtype/$f-LICENSE ]] || { echo "unexpected legacy licence: $f"; return 1; }
  done
  if rpm -ql sebtype | grep -qiE 'libsebtype-mozc|mozc-keymap|licenses/sebtype/.*mozc'; then
    echo "unexpected Mozc file or licence in sebtype RPM"
    return 1
  fi
  # The Configurator's crates (#548; the spec's %check checks that each has its text): Slint's Royalty-free
  # licence, and dbus's (in keyring's libdbus-sys).
  f=/usr/share/licenses/sebtype/configurator-crates-LICENSE
  { grep -q 'Slint Royalty-free Desktop, Mobile, and Web Applications License' "$f" && grep -q 'Academic Free License' "$f" &&
    grep -qx '  libdbus-sys [0-9.]*' "$f"; } || { echo "not the Configurator's crates' licences: $f"; return 1; }
  # What setup's user part copies is this checkout's.
  # rpmbuild makes setup's #!/usr/bin/env bash /usr/bin/bash.
  cmp <(tail -n +2 /src/pc/linux/setup-ime.sh) <(tail -n +2 /usr/libexec/sebtype/setup-ime.sh) &&
    cmp /src/linux/data/notificationitem.conf /usr/share/sebtype/fcitx5/addon/notificationitem.conf &&
    cmp /src/android/app/src/main/res/mipmap-xxxhdpi/ic_launcher_round.png /usr/libexec/sebtype/sebtype-configurator.png
}
check files-expected expected

links() { local out; { out=$(ldd "$1") && ! grep 'not found' <<<"$out"; } || { echo "$1: $out"; return 1; }; }
libraries() {
  local f bad=0
  while read -r f; do
    [[ -f $f && $(head -c 4 "$f") == $'\x7fELF' ]] || continue
    echo "$f"
    links "$f" || bad=1
  done < <(rpm -ql sebtype)
  return "$bad"
}
check libraries-found libraries

dict_data() {
  [[ $(head -c 4 /usr/share/sebtype/zh.dict) == SBZH ]] &&
    [[ $(head -c 4 /usr/share/sebtype/wb86.dict) == SBWB ]] &&
    [[ $(head -c 4 /usr/share/sebtype/ja.dict) == SBJA ]] &&
    [[ $(head -c 4 /usr/share/sebtype/chinese.gguf) == GGUF ]] &&
    [[ $(head -c 4 /usr/share/sebtype/japanese.gguf) == GGUF ]]
}
check dict-and-model-data dict_data

# Runs without a window: setup's --migrate on an account with nothing to move.
# and was built from this checkout's sources, not kept from an earlier build (#423).
configurator() {
  HOME=$(mktemp -d) /usr/libexec/sebtype/sebtype-configurator --migrate &&
    [[ $(/usr/libexec/sebtype/sebtype-configurator --sources) == "$(configurator_sources /src)" ]]
}
check configurator-runs configurator

# The user part of the installer: sebtype-setup runs cleanly as a non-root user (without needing useradd/su),
# on the profile seeded before the update, migrates Rime & Mozc data into ~/.local/share/sebtype/{chinese,japanese},
# and writes ~/.config/fcitx5/profile with sebtype even when Fcitx5 isn't running (#442, #564, #565).
user_setup() {
  local profile=$home/.config/fcitx5/profile
  as_tester /usr/bin/sebtype-setup </dev/null &&
    [[ -x "$home/.local/share/sebtype/configurator/sebtype-configurator" ]] &&
    grep -qx 'Exec=/usr/libexec/sebtype/sebtype-configurator' "$home/.local/share/applications/sebtype-configurator.desktop" &&
    grep -qx 'ExecStart="/usr/libexec/sebtype/sebtype-configurator" --check-updates' "$home/.config/systemd/user/sebtype-update.service" &&
    [[ -f "$home/.local/share/sebtype/chinese/.rime-migrated" ]] &&
    [[ -f "$home/.local/share/sebtype/japanese/.mozc-migrated" ]] &&
    [[ ! -e "$home/.local/share/fcitx5/rime/sebtype-data.txt" ]] &&
    [[ -f "$profile" ]] &&
    grep -qx 'Name=sebtype' "$profile" &&
    ! grep -qxE 'Name=(keyboard-us|rime|mozc)' "$profile"
}
check user-setup user_setup

# The profile seeded before the update keeps every learned word, My words and settings after migrating off
# librime (#540, #564) and Mozc (#565), Fcitx5 loads PinyinEngine/Wubi86 and KanaKanjiEngine+japanese.gguf,
# verifies real D-Bus Japanese typing ("nihongo " -> "日本語"), Forget, ReloadAddonConfig reloading ja_my_words.tsv,
# and Fcitx5's fallback migration prefers /usr/libexec/sebtype/sebtype-configurator over a stale per-user copy.
learned_words() {
  local zh_dir=$home/.local/share/sebtype/chinese ja_dir=$home/.local/share/sebtype/japanese conf=$home/.config/sebtype/sebtype.conf n
  n=$(grep -c '测试词条' "$zh_dir/zh_learned.tsv") || true
  echo "$n of 3000 entries migrated into zh_learned.tsv"
  ((n == 3000)) || return 1
  grep -q '另一条' "$zh_dir/zh_learned.tsv" || { echo "second restore entry was lost"; return 1; }
  grep -qx $'测词\tceci' "$zh_dir/zh_my_words.tsv" || { echo "Chinese My words were lost"; return 1; }
  grep -qx 'Traditional=true' "$conf" || { echo "Traditional setting was lost"; return 1; }
  grep -q $'きしゃ\t汽車' "$ja_dir/ja_learned.tsv" || { echo "Japanese learned word was lost"; return 1; }
  grep -qx $'もふてすと\tモフ試験語\t1' "$ja_dir/ja_my_words.tsv" || { echo "Japanese My words were lost"; return 1; }
  grep -qx $'がいぶ\t外部語\t1' "$ja_dir/ja_imported/mozc_migrated.tsv" || { echo "Japanese other dict was lost"; return 1; }
  grep -qx 'HalfWidthSpace=true' "$conf" || { echo "HalfWidthSpace setting was lost"; return 1; }
  as_tester timeout 60 dbus-run-session -- python3 - "$conf" "$ja_dir" <<'PY' || return 1
import os, subprocess, sys, time
from gi.repository import Gio, GLib

conf, ja_dir = sys.argv[1], sys.argv[2]
fcitx = subprocess.Popen(["fcitx5", "--disable=all", "--enable=dbus,dbusfrontend,keyboard,sebtype"])
try:
    bus = Gio.bus_get_sync(Gio.BusType.SESSION)
    def call(path, iface, method, sig=None, *args):
        return bus.call_sync(
            "org.fcitx.Fcitx5", path, iface, method,
            GLib.Variant(sig, args) if sig else None,
            None, Gio.DBusCallFlags.NO_AUTO_START, 10000, None,
        ).unpack()

    SEBTYPE = ("/sebtype", "org.sebtype.Core1")
    CTRL = ("/controller", "org.fcitx.Fcitx.Controller1")
    IC = "org.fcitx.Fcitx.InputContext1"

    for _ in range(100):
        try:
            call(*SEBTYPE, "State")
            break
        except GLib.Error:
            if fcitx.poll() is not None:
                raise RuntimeError(f"fcitx5 exited early: {fcitx.returncode}")
            time.sleep(0.2)
    else:
        raise RuntimeError("timed out waiting for Fcitx5 /sebtype D-Bus")

    ic, _ = call(
        "/org/freedesktop/portal/inputmethod",
        "org.fcitx.Fcitx.InputMethod1",
        "CreateInputContext",
        "(a(ss))",
        [("program", "sebtype-rpm-test")],
    )
    committed = []
    def on_signal(_c, _s, _p, _i, name, params):
        if name == "CommitString":
            committed.append(params.unpack()[0])
    bus.signal_subscribe(None, IC, "CommitString", ic, None, 0, on_signal)
    call(ic, IC, "SetCapability", "(t)", (1 << 1) | (1 << 4))
    call(ic, IC, "FocusIn")
    call(*SEBTYPE, "SetLanguage", "(s)", "zh")
    state = call(*SEBTYPE, "State")
    assert state[3] == "sebtype-zh", f"unexpected Pinyin state: {state}"

    KEYS = {
        **{c: (ord(c), 0) for c in "abcdefghijklmnopqrstuvwxyz"},
        " ": (0x20, 65),
        "\n": (0xFF0D, 36),
    }
    def pump(secs=0.05):
        end = time.time() + secs
        while time.time() < end:
            GLib.MainContext.default().iteration(False)
            time.sleep(0.005)
    def type_keys(seq):
        committed.clear()
        for ch in seq:
            sym, code = KEYS[ch]
            call(ic, IC, "ProcessKeyEvent", "(uuubu)", sym, code, 0, False, 0)
            call(ic, IC, "ProcessKeyEvent", "(uuubu)", sym, code, 0, True, 0)
            pump(0.03)
        pump(0.2)
        return "".join(committed)

    # 1. Pinyin mode: "nihao " commits 你好; "g " does NOT commit Wubi level-1 一.
    open(conf, "w").write("[Chinese]\nTraditional=false\n[Japanese]\nHalfWidthSpace=true\n")
    call(*CTRL, "ReloadAddonConfig", "(s)", "sebtype")
    got = type_keys("nihao ")
    assert got == "你好", f"Pinyin nihao committed {got!r}, want '你好'"
    got_g = type_keys("g ")
    assert got_g != "一", f"Pinyin g unexpectedly committed Wubi code '一'"

    # 2. Hot-swap to Wubi 86 via sebtype.conf + ReloadAddonConfig: "g " commits 一 (#738).
    open(conf, "w").write("[Chinese]\nTraditional=false\nScheme=wubi86\n[Japanese]\nHalfWidthSpace=true\n")
    call(*CTRL, "ReloadAddonConfig", "(s)", "sebtype")
    call(*CTRL, "SetConfig", "(sv)", "fcitx://config/addon/sebtype/deploy", GLib.Variant("s", ""))
    got_wb = type_keys("g ")
    assert got_wb == "一", f"Wubi 86 g committed {got_wb!r}, want '一'"

    # 3. Hot-swap back to Pinyin: "nihao " commits 你好 again.
    open(conf, "w").write("[Chinese]\nTraditional=true\n[Japanese]\nHalfWidthSpace=true\n")
    call(*CTRL, "ReloadAddonConfig", "(s)", "sebtype")
    got_back = type_keys("nihao ")
    assert got_back == "你好", f"Pinyin after swap committed {got_back!r}, want '你好'"

    # 4. Native Japanese KanaKanjiEngine + japanese.gguf (#565):
    # "nihongo \n" commits 日本語; migrated My word and learned word work; Forget clears learned but keeps My words;
    # ReloadAddonConfig reloads newly added ja_my_words.tsv entries.
    call(*SEBTYPE, "SetLanguage", "(s)", "ja")
    ja_state = call(*SEBTYPE, "State")
    assert ja_state[3] == "sebtype-hira", f"unexpected Japanese state: {ja_state}"
    got_ja = type_keys("nihongo \n")
    assert got_ja == "日本語", f"Japanese nihongo committed {got_ja!r}, want '日本語'"
    got_my = type_keys("mofutesuto \n")
    assert got_my == "モフ試験語", f"migrated Japanese My word committed {got_my!r}, want 'モフ試験語'"
    got_learned = type_keys("kisha \n")
    assert got_learned == "汽車", f"migrated Japanese learned word committed {got_learned!r}, want '汽車'"

    # ReloadAddonConfig reloads ja_my_words.tsv without restarting Fcitx5.
    with open(os.path.join(ja_dir, "ja_my_words.tsv"), "a", encoding="utf-8") as f:
        f.write("せぶてすと\tセブ試験\t1\n")
    call(*CTRL, "ReloadAddonConfig", "(s)", "sebtype")
    got_reloaded = type_keys("sebutesuto \n")
    assert got_reloaded == "セブ試験", f"reloaded Japanese My word committed {got_reloaded!r}, want 'セブ試験'"

    # Forget("ja") wipes ja_learned.{tsv,wal}, writes ja_learned.forgotten, and preserves ja_my_words.tsv.
    forget_err = call(*SEBTYPE, "Forget", "(s)", "ja")[0]
    assert forget_err == "", f"Forget('ja') failed: {forget_err!r}"
    assert not os.path.exists(os.path.join(ja_dir, "ja_learned.tsv")), "ja_learned.tsv survived Forget"
    assert not os.path.exists(os.path.join(ja_dir, "ja_learned.wal")), "ja_learned.wal survived Forget"
    assert os.path.isfile(os.path.join(ja_dir, "ja_learned.forgotten")), "ja_learned.forgotten missing after Forget"
    got_after_forget = type_keys("mofutesuto \n")
    assert got_after_forget == "モフ試験語", f"My word lost after Forget: {got_after_forget!r}"
    got_kisha_after = type_keys("kisha \n")
    assert got_kisha_after != "汽車", f"forgotten word 汽車 stayed first after Forget: {got_kisha_after!r}"

    call(*CTRL, "Exit")
    fcitx.wait(timeout=10)
finally:
    if fcitx.poll() is None:
        fcitx.terminate()
        fcitx.wait(timeout=5)
PY

  # Upgrade migration with a stale per-user configurator binary: Fcitx5 must prefer the RPM binary
  # (/usr/libexec/sebtype/sebtype-configurator) and never run the stale per-user copy, migrating both
  # legacy Rime and legacy Mozc cleanly.
  local stale_home=/tmp/sebtype-stale-upgrade
  rm -rf "$stale_home"
  mkdir -p "$stale_home/.local/share/fcitx5/rime" "$stale_home/.config/mozc" "$stale_home/.local/share/sebtype/configurator" "$stale_home/.config/fcitx5"
  printf '# SebType: My words\n升级词\tshengji\n' > "$stale_home/.local/share/fcitx5/rime/custom_phrase.txt"
  printf 'patch:\n  switches/@2/reset: 1  # SebType: start in 繁體\n' > "$stale_home/.local/share/fcitx5/rime/rime_ice.custom.yaml"
  python3 - "$stale_home/.config/mozc" <<'PY'
import os, sys
d = sys.argv[1]
def varint(n):
    out = bytearray()
    while n > 0x7f: out.append((n & 0x7f) | 0x80); n >>= 7
    out.append(n); return bytes(out)
def fld(n, v):
    if isinstance(v, bytes): return varint(n << 3 | 2) + varint(len(v)) + v
    return varint(n << 3) + varint(v)
entry = fld(4, fld(1, "あっぷ".encode()) + fld(2, "アップ語".encode()) + fld(5, 1))
open(os.path.join(d, "user_dictionary.db"), "wb").write(fld(2, fld(1, 9) + fld(3, b"SebType") + entry))
open(os.path.join(d, "config1.db"), "wb").write(fld(47, 2))
open(os.path.join(d, "mozc_learned.txt"), "w", encoding="utf-8").write(
    "# SebType mozc_learned 1\nとうき\t冬季\t1700000200\n"
)
PY
  printf '[Groups/0]\nName=Default\nDefault Layout=us\nDefaultIM=sebtype\n\n[Groups/0/Items/0]\nName=sebtype\nLayout=\n\n[GroupOrder]\n0=Default\n' \
    > "$stale_home/.config/fcitx5/profile"
  cat > "$stale_home/.local/share/sebtype/configurator/sebtype-configurator" <<'EOF'
#!/bin/sh
touch "$HOME/.stale-bin-called"
sleep 30
exit 42
EOF
  chmod +x "$stale_home/.local/share/sebtype/configurator/sebtype-configurator"
  chown -R 1000:1000 "$stale_home"
  chroot --userspec=1000:1000 / env HOME="$stale_home" USER=tester timeout 20 dbus-run-session -- bash -c '
    set -euo pipefail
    fcitx5 --disable=all --enable=dbus,keyboard,sebtype &
    pid=$!
    trap '\''kill "$pid" 2>/dev/null || true'\'' EXIT
    ready=0
    for ((i = 0; i < 60; i++)); do
      if busctl --user call org.fcitx.Fcitx5 /sebtype org.sebtype.Core1 State >/dev/null 2>&1; then
        ready=1
        break
      fi
      sleep 0.2
    done
    ((ready)) || { echo "fcitx5 timed out during stale-binary upgrade migration"; exit 1; }
    busctl --user call org.fcitx.Fcitx5 /controller org.fcitx.Fcitx.Controller1 Exit
    wait "$pid"
    trap - EXIT
  ' || return 1
  [[ ! -e "$stale_home/.stale-bin-called" ]] || { echo "stale per-user configurator binary was executed"; return 1; }
  [[ -f "$stale_home/.local/share/sebtype/chinese/.rime-migrated" ]] || { echo "fallback Rime migration did not complete"; return 1; }
  [[ -f "$stale_home/.local/share/sebtype/japanese/.mozc-migrated" ]] || { echo "fallback Mozc migration did not complete"; return 1; }
  grep -qx $'升级词\tshengji' "$stale_home/.local/share/sebtype/chinese/zh_my_words.tsv" || { echo "fallback migration lost Chinese My words"; return 1; }
  grep -qx $'あっぷ\tアップ語\t1' "$stale_home/.local/share/sebtype/japanese/ja_my_words.tsv" || { echo "fallback migration lost Japanese My words"; return 1; }
  grep -q $'とうき\t冬季' "$stale_home/.local/share/sebtype/japanese/ja_learned.tsv" || { echo "fallback migration lost Japanese learned words"; return 1; }
  grep -qx 'Traditional=true' "$stale_home/.config/sebtype/sebtype.conf" || { echo "fallback migration lost Traditional setting"; return 1; }
  grep -qx 'HalfWidthSpace=true' "$stale_home/.config/sebtype/sebtype.conf" || { echo "fallback migration lost HalfWidthSpace setting"; return 1; }
  rm -rf "$stale_home"
}
check learned-words-kept learned_words

# A system update (Nobara's updater runs distro-sync, which moves every package to the repositories' version,
# #527) and an upgrade change neither sebtype nor Fedora's Rime.
system_update() {
  dnf -y --best distro-sync && dnf -y upgrade &&
    [[ $(rpm -q --qf '%{VERSION}-%{RELEASE}' sebtype) == "$(< /src/VERSION)-$SEBTYPE_RPM_RELEASE" ]] && fedora_rime
}
check system-update system_update

# Fedora's librime-predict installs later, beside Fedora's librime.
predict() { dnf -y install librime-predict && rpm -V librime-predict; }
check librime-predict-later predict

# Removing sebtype leaves Fedora's Rime installed, as packed and finding what it links.
remove() {
  local f
  dnf -y remove sebtype && ! rpm -q sebtype && rpm -V "${rime[@]}" librime-predict || return 1
  for f in /usr/lib64/fcitx5/librime.so /usr/lib64/librime.so.1 /usr/lib64/rime-plugins/*.so; do
    links "$f" || return 1
  done
}
check remove-leaves-fedora-rime remove

# The next Fedora release's upgrade (dnf --releasever distro-sync, #540) goes through with sebtype installed,
# keeps it, and every library still finds what it links and the add-on loads. Skipped only while Fedora's
# mirrors say that release has no repository yet.
release_upgrade() {
  local next meta
  next=$(($(rpm -E %fedora) + 1))
  meta=$(curl --limit-rate 35M -sSf --retry 3 "https://mirrors.fedoraproject.org/metalink?repo=fedora-$next&arch=$(uname -m)") || return 1
  if grep -q 'invalid repo' <<<"$meta"; then echo "Fedora $next has no repository yet"; return 77; fi
  sh /installer.sh --install-rpms-only && dnf -y --releasever="$next" distro-sync &&
    [[ $(rpm -E %fedora) == "$next" ]] && rpm -V sebtype && libraries && fcitx5_loads
}
if ((skip_release_upgrade)); then
  echo "SKIP release-upgrade: skipped (--skip-release-upgrade)"
else
  check release-upgrade release_upgrade
fi

exit $failed

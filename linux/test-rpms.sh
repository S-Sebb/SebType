#!/usr/bin/env bash
# shellcheck disable=SC2329  # the checks run through check()
# Tests a release's Linux installer (#421, #427, #789) as the Configurator's update installs it (#422), in a
# fresh pinned Fedora (versions.sh), or with an older release installed over it first:
# - Zero fcitx5* RPM dependencies and zero LGPL-2.1 license files
# - ABI-stable core OS sonames only (stable_sonames)
# - Headless /usr/bin/sebtype-im D-Bus smoke test (Control1 + IBus portal + mock StatusNotifierWatcher)
# - Fresh install and 0.4.x upgrade migration (classicui.conf -> sebtype.conf [Candidates], 90-sebtype-im.conf
#   -> zz-sebtype-im.conf with @im=sebtype + IBUS_USE_PORTAL=1, wechat.desktop -> QT_IM_MODULE=ibus IBUS_USE_PORTAL=1, old Fcitx5 shims cleaned)
# - Legacy Rime & Mozc learned words, My words, settings, hot-swap, ReloadConfig, Forget, and fallback migration
# - Clean removal and next Fedora release upgrade (dnf --releasever distro-sync)
#
#   linux/test-rpms.sh [--skip-release-upgrade] INSTALLER [OLD_INSTALLER]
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
has_old=0; [[ -f /old.sh ]] && has_old=1

echo 'throttle=35M' >> /etc/dnf/dnf.conf
if ((has_old)); then
  # Upgrade test over an older release (e.g. 0.2.0): keep Fedora's Rime intact and restore Fedora's librime.
  dnf -y -q install fcitx5 "${rime[@]}" binutils dbus-daemon python3-gobject-base > /log/before.log 2>&1 ||
    { echo "preflight: Fedora's fcitx5 and Rime don't install (see test-rpms/before.log)"; exit 1; }
  sh /old.sh --install-rpms-only > /log/old.log 2>&1 || { echo "preflight: the old installer fails (see test-rpms/old.log)"; exit 1; }
else
  # Fresh install test: ZERO fcitx5 packages in the container! Only librime-tools for seeding a legacy LevelDB fixture.
  dnf -y -q install librime-tools binutils dbus-daemon python3-gobject-base > /log/before.log 2>&1 ||
    { echo "preflight: container test prerequisites failed to install (see test-rpms/before.log)"; exit 1; }
fi
rpm -qa --qf '%{NAME}-%{VERSION}-%{RELEASE}\n' 'sebtype*' 'librime*' 'fcitx5*' | sort > /log/packages-before.txt

# Seed a user's legacy Rime + Mozc profile AND 0.4.x Fcitx5 upgrade artifacts (#540, #564, #565, #789).
home=/tmp/sebtype-tester user_rime=/tmp/sebtype-tester/.local/share/fcitx5/rime user_mozc=/tmp/sebtype-tester/.config/mozc
as_tester() { chroot --userspec=1000:1000 / env HOME="$home" USER=tester "$@"; }
seed_profile() {
  local header i
  echo "tester:x:1000:1000::$home:/bin/bash" >> /etc/passwd  # for D-Bus
  mkdir -p "$user_rime" "$user_mozc" \
    "$home/.config/fcitx5/conf" \
    "$home/.config/environment.d" \
    "$home/.config/autostart" \
    "$home/.local/share/fcitx5/addon" \
    "$home/.local/share/fcitx5/themes/sebtype-picnic" \
    "$home/.local/share/applications" &&
    chown -R 1000:1000 "$home" || return 1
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
  # Seed 0.4.x upgrade artifacts to verify seamless cutover during sebtype-setup.
  as_tester sh -c "
    printf 'Vertical Candidate List=True\nFont=\"Noto Sans 16\"\nTheme=sebtype-picnic\n' > '$home/.config/fcitx5/conf/classicui.conf'
    printf '[Addon]\nName=SebType Tray\nLibrary=sebtype\n' > '$home/.local/share/fcitx5/addon/notificationitem.conf'
    printf '[Metadata]\nName=SebType Picnic\n' > '$home/.local/share/fcitx5/themes/sebtype-picnic/theme.conf'
    printf '[Groups/0]\nName=Default\nDefault Layout=us\nDefaultIM=sebtype\n\n[Groups/0/Items/0]\nName=sebtype\nLayout=\n\n[GroupOrder]\n0=Default\n' > '$home/.config/fcitx5/profile'
    printf 'XMODIFIERS=@im=fcitx\n' > '$home/.config/environment.d/90-sebtype-im.conf'
    printf '[Desktop Entry]\nName=WeChat\nExec=env QT_IM_MODULE=fcitx /usr/bin/wechat %%U\n' > '$home/.local/share/applications/wechat.desktop'
    printf '[Desktop Entry]\nName=WeChat\nExec=env QT_IM_MODULE=fcitx QT_ACCESSIBILITY=1 QT_LINUX_ACCESSIBILITY_ALWAYS_ON=1 /usr/bin/wechat %%U\n' > '$home/.config/autostart/wechat.desktop'
  "
}
seed_profile > /log/seed-profile.log 2>&1 || { echo "preflight: profile seed failed (see test-rpms/seed-profile.log)"; exit 1; }

fedora_rime() {
  ((has_old)) || return 0
  local p
  for p in "${rime[@]}"; do
    [[ $(rpm -q --qf '%{RELEASE}' "$p") == *.fc44 && $(rpm -q --qf '%{RELEASE}' "$p") != *sebtype* ]] || { echo "$p: $(rpm -q "$p")"; return 1; }
  done
  rpm -V "${rime[@]}" || return 1
  for p in librime-predict librime-devel; do
    ! rpm -q "$p" || { echo "$p was installed"; return 1; }
  done
}

# 1. Install the RPM via the self-extracting installer.
update() {
  sh /installer.sh --help &&
    sh /installer.sh --install-rpms-only
}
check update-installs update

# 2. Version and Fedora Rime checks.
versions() {
  local want
  want=$(< /src/VERSION)
  [[ $(rpm -q --qf '%{VERSION}-%{RELEASE}' sebtype) == "$want-$SEBTYPE_RPM_RELEASE" ]] || { echo "sebtype: $(rpm -q sebtype), not $want"; return 1; }
  fedora_rime &&
    [[ $(bash -c 'source /usr/libexec/sebtype/versions.sh; echo "$SEBTYPE_VERSION"') == "$want" ]]
}
check versions versions

# 3. Every file of the package is as packed.
verify() { rpm -V sebtype && rpm -ql sebtype; }
check files-as-packed verify

# 4. Zero Fcitx5 dependencies, zero LGPL-2.1, zero GPL-3.0, zero librime/Mozc.
no_fcitx5_or_lgpl() {
  local bin=/usr/bin/sebtype-im reqs lic files
  reqs=$(rpm -q --requires sebtype) || return 1
  ! grep -qiE 'fcitx5|librime|mozc' <<<"$reqs" || { echo "unexpected dependency in Requires:"; grep -iE 'fcitx5|librime|mozc' <<<"$reqs"; return 1; }
  if ((!has_old)); then
    ! rpm -qa 'fcitx5*' | grep . || { echo "fcitx5 package was installed on fresh install"; rpm -qa 'fcitx5*'; return 1; }
  fi
  ! ldd "$bin" | grep -iE 'fcitx|rime|mozc|protobuf|glog|yaml-cpp|leveldb|snappy|lua' || return 1
  ! nm -D --defined-only "$bin" | grep -E 'rime_get_api|Rime[A-Z]|4rime|sebtype_mozc|fcitx_addon' || return 1
  lic=$(rpm -q --qf '%{LICENSE}\n' sebtype) || return 1
  echo "License: $lic"
  ! grep -qiE '(^|[^A-Za-z])GPL-3\.0|LGPL-2\.1' <<<"$lic" || { echo "disallowed license in RPM: $lic"; return 1; }
  files=$(rpm -ql sebtype) || return 1
  ! grep -qiE 'fcitx5|LGPL-2\.1|libsebtype-mozc|mozc-keymap|licenses/sebtype/.*mozc' <<<"$files" || {
    echo "unexpected legacy file in sebtype RPM:"
    grep -iE 'fcitx5|LGPL-2\.1|libsebtype-mozc|mozc-keymap|licenses/sebtype/.*mozc' <<<"$files"
    return 1
  }
}
check no-fcitx5-or-lgpl no_fcitx5_or_lgpl

# 5. Only ABI-frozen Fedora core OS SONAMEs (#540, #789).
stable_sonames() {
  local requires bad
  requires=$(rpm -q --requires sebtype) || return 1
  bad=$(grep '\.so' <<<"$requires" |
    grep -vE '^(libc|libm|libstdc\+\+|libgcc_s|ld-linux-x86-64)\.so\.[0-9]+\(|^libsystemd\.so\.0\(|^libwayland-client\.so\.0\(|^libxkbcommon\.so\.0\(|^libxcb(-randr)?\.so\.0\(|^libxcb\.so\.1\(|^libcairo\.so\.2\(|^libpango(cairo)?-1\.0\.so\.0\(|^libg(object|lib)-2\.0\.so\.0\(|^libpng16\.so\.16\(|^libfontconfig\.so\.1\(' || true)
  if [[ -n $bad ]]; then
    echo "unexpected non-allowlisted sonames:"
    echo "$bad"
    return 1
  fi
  grep '\.so' <<<"$requires"
}
check stable-sonames stable_sonames

# 6. Headless /usr/bin/sebtype-im D-Bus smoke test (Control1 + IBus portal + mock StatusNotifierWatcher).
daemon_loads() {
  local h
  h=$(mktemp -d)
  HOME=$h XDG_CONFIG_HOME=$h/.config XDG_DATA_HOME=$h/.local/share timeout 30 dbus-run-session -- python3 - /src/VERSION <<'PY'
import os, subprocess, sys, time
from gi.repository import Gio, GLib

want_ver = open(sys.argv[1], encoding="utf-8").read().strip()
bus = Gio.bus_get_sync(Gio.BusType.SESSION)
ctx = GLib.MainContext.default()

WATCHER_XML = """
<node><interface name="org.kde.StatusNotifierWatcher">
  <method name="RegisterStatusNotifierItem"><arg type="s" name="service" direction="in"/></method>
  <property name="RegisteredStatusNotifierItems" type="as" access="read"/>
  <property name="IsStatusNotifierHostRegistered" type="b" access="read"/>
  <property name="ProtocolVersion" type="i" access="read"/>
</interface></node>
"""
registered = []
node = Gio.DBusNodeInfo.new_for_xml(WATCHER_XML)
def on_watcher(_c, _s, _p, _i, method, params, inv):
    if method == "RegisterStatusNotifierItem":
        registered.append(params.unpack()[0])
    inv.return_value(None)
bus.register_object("/StatusNotifierWatcher", node.interfaces[0], on_watcher, None, None)
bus.call_sync("org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus",
              "RequestName", GLib.Variant("(su)", ("org.kde.StatusNotifierWatcher", 0)),
              GLib.VariantType("(u)"), Gio.DBusCallFlags.NONE, 5000, None)

def wait_until(pred, timeout=8.0, desc="condition"):
    end = time.monotonic() + timeout
    while time.monotonic() < end:
        if pred():
            return
        if not ctx.iteration(False):
            time.sleep(0.01)
    raise RuntimeError(f"timed out waiting for {desc}")

def has_name(name):
    return bus.call_sync("org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus",
                         "NameHasOwner", GLib.Variant("(s)", (name,)),
                         GLib.VariantType("(b)"), Gio.DBusCallFlags.NONE, 5000, None).unpack()[0]

proc = subprocess.Popen(["/usr/bin/sebtype-im", "--headless"])
try:
    wait_until(lambda: has_name("dev.sebb.SebType"), desc="dev.sebb.SebType")
    wait_until(lambda: has_name("org.freedesktop.portal.IBus"), desc="org.freedesktop.portal.IBus")

    def ctrl(method, sig=None, *args):
        return bus.call_sync("dev.sebb.SebType", "/dev/sebb/SebType", "dev.sebb.SebType.Control1",
                             method, GLib.Variant(sig, args) if sig else None, None,
                             Gio.DBusCallFlags.NO_AUTO_START, 10000, None).unpack()

    assert ctrl("Version") == (want_ver,), ctrl("Version")
    assert ctrl("State") == ("en", False, False, "sebtype-en"), ctrl("State")

    # Tray registration + IconPixmap + DBusMenu
    wait_until(lambda: len(registered) >= 1, desc="SNI registration")
    tray = registered[-1]
    pixmaps = bus.call_sync(tray, "/StatusNotifierItem", "org.freedesktop.DBus.Properties", "Get",
                            GLib.Variant("(ss)", ("org.kde.StatusNotifierItem", "IconPixmap")),
                            GLib.VariantType("(v)"), Gio.DBusCallFlags.NONE, 5000, None).unpack()[0]
    assert len(pixmaps) >= 6, len(pixmaps)
    rev, layout = bus.call_sync(tray, "/MenuBar", "com.canonical.dbusmenu", "GetLayout",
                                GLib.Variant("(iias)", (0, -1, [])), None,
                                Gio.DBusCallFlags.NONE, 5000, None).unpack()
    labels = {c[1].get("label", ""): c[0] for c in layout[2]}
    assert {"English", "中文 (拼音)", "日本語", "Restart", "Exit"} <= set(labels), labels

    # IBus typing smoke check
    ic = bus.call_sync("org.freedesktop.portal.IBus", "/org/freedesktop/IBus", "org.freedesktop.IBus.Portal",
                       "CreateInputContext", GLib.Variant("(s)", ("rpm-smoke",)),
                       GLib.VariantType("(o)"), Gio.DBusCallFlags.NONE, 5000, None).unpack()[0]
    commits = []
    bus.signal_subscribe("org.freedesktop.portal.IBus", "org.freedesktop.IBus.InputContext", "CommitText",
                         ic, None, 0, lambda _c, _s, _p, _i, _n, p: commits.append(p.unpack()[0][2]))
    bus.call_sync("org.freedesktop.portal.IBus", ic, "org.freedesktop.IBus.InputContext", "SetCapabilities",
                  GLib.Variant("(u)", (1 | (1 << 3),)), None, Gio.DBusCallFlags.NONE, 5000, None)
    bus.call_sync("org.freedesktop.portal.IBus", ic, "org.freedesktop.IBus.InputContext", "FocusIn",
                  None, None, Gio.DBusCallFlags.NONE, 5000, None)
    ctrl("SetLanguage", "(s)", "zh")
    for kv in [ord(c) for c in "nihao"] + [0x20]:
        bus.call_sync("org.freedesktop.portal.IBus", ic, "org.freedesktop.IBus.InputContext", "ProcessKeyEvent",
                      GLib.Variant("(uuu)", (kv, 0, 0)), None, Gio.DBusCallFlags.NONE, 5000, None)
        bus.call_sync("org.freedesktop.portal.IBus", ic, "org.freedesktop.IBus.InputContext", "ProcessKeyEvent",
                      GLib.Variant("(uuu)", (kv, 0, 1 << 30)), None, Gio.DBusCallFlags.NONE, 5000, None)
    wait_until(lambda: "你好" in "".join(commits), desc="IBus Pinyin commit 你好")

    ctrl("Quit")
    assert proc.wait(timeout=10) == 0
finally:
    if proc.poll() is None:
        proc.terminate()
        proc.wait(timeout=5)
print("daemon-loads OK")
PY
  local rc=$?
  rm -rf "$h"
  return "$rc"
}
check daemon-loads daemon_loads

# 7. Expected installed files, licenses, and exact checkout parity.
expected() {
  local f
  for f in /usr/bin/sebtype-im /usr/share/applications/dev.sebb.SebType.desktop \
    /usr/share/sebtype/picnic-pig.png /usr/libexec/sebtype/sebtype-configurator \
    /usr/share/sebtype/zh.dict /usr/share/sebtype/wb86.dict /usr/share/sebtype/ja.dict \
    /usr/share/sebtype/chinese.sblm /usr/share/sebtype/japanese.sblm \
    /usr/share/licenses/sebtype/ja-dict-SOURCE.txt; do
    [[ -s $f ]] || { echo "missing: $f"; return 1; }
  done
  for f in /usr/lib64/fcitx5/sebtype.so /usr/share/fcitx5/addon/sebtype.conf \
    /usr/share/sebtype/fcitx5/addon/notificationitem.conf \
    /usr/lib64/sebtype/libsebtype-mozc.so /usr/libexec/sebtype/rime-data.zip /usr/libexec/sebtype/mozc-keymap.tsv; do
    [[ ! -e $f ]] || { echo "unexpected legacy file: $f"; return 1; }
  done
  [[ $(readlink -f /usr/bin/sebtype-setup) == /usr/libexec/sebtype/setup-ime.sh ]] || { echo "sebtype-setup isn't setup"; return 1; }
  for f in zh-dict wb86-dict ja-dict; do
    [[ -s /usr/share/licenses/sebtype/$f-LICENSE ]] || { echo "missing: $f's licence"; return 1; }
  done
  for f in librime librime-lua librime-octagram glog yaml-cpp snappy leveldb lua protobuf abseil utf8-range mozc; do
    [[ ! -e /usr/share/licenses/sebtype/$f-LICENSE ]] || { echo "unexpected legacy licence: $f"; return 1; }
  done
  f=/usr/share/licenses/sebtype/configurator-crates-LICENSE
  if ! { grep -q 'rune ' "$f" &&
    grep -q 'SIL Open Font License' "$f" &&
    grep -q 'Rubik' "$f" &&
    grep -q 'Pixelify Sans' "$f" &&
    grep -q 'Jersey 10' "$f"; }; then
    echo "not the Configurator's crates' and bundled fonts' licences: $f"; return 1
  fi
  same_bytes() { [[ $(sha256sum < "$1") == $(sha256sum < "$2") ]]; }
  [[ $(tail -n +2 /src/pc/linux/setup-ime.sh | sha256sum) == $(tail -n +2 /usr/libexec/sebtype/setup-ime.sh | sha256sum) ]] &&
    same_bytes /src/linux/data/dev.sebb.SebType.desktop /usr/share/applications/dev.sebb.SebType.desktop &&
    same_bytes /src/windows/data/sebtype-logo.png /usr/share/sebtype/picnic-pig.png &&
    same_bytes /src/android/app/src/main/res/mipmap-xxxhdpi/ic_launcher_round.png /usr/libexec/sebtype/sebtype-configurator.png
}
check files-expected expected

# 8. Every ELF links cleanly.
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

# 9. Dictionary and model magic bytes.
dict_data() {
  [[ $(head -c 4 /usr/share/sebtype/zh.dict) == SBZH ]] &&
    [[ $(head -c 4 /usr/share/sebtype/wb86.dict) == SBWB ]] &&
    [[ $(head -c 4 /usr/share/sebtype/ja.dict) == SBJA ]] &&
    [[ $(head -c 4 /usr/share/sebtype/chinese.sblm) == SBLM ]] &&
    [[ $(head -c 4 /usr/share/sebtype/japanese.sblm) == SBLM ]]
}
check dict-and-model-data dict_data

# 10. Configurator runs headless and matches checkout sources.
configurator() {
  HOME=$(mktemp -d) /usr/libexec/sebtype/sebtype-configurator --migrate &&
    [[ $(/usr/libexec/sebtype/sebtype-configurator --sources) == "$(configurator_sources /src)" ]]
}
check configurator-runs configurator

# 11. User setup + 0.4.x upgrade cutover (classicui.conf -> sebtype.conf, @im=sebtype, WeChat launcher & autostart IBus portal, stale /etc/environment warning, Fcitx5 autostart mask, shim cleanup).
user_setup() {
  local conf=$home/.config/sebtype/sebtype.conf out etc_env_bak=/tmp/etc-environment.bak created_fcitx5_autostart=0
  if [[ -f /etc/environment ]]; then cp -p /etc/environment "$etc_env_bak"; fi
  printf '\n# XMODIFIERS=@im=fcitx\nXMODIFIERS=@im=fcitx\n' >> /etc/environment
  if [[ ! -f /etc/xdg/autostart/org.fcitx.Fcitx5.desktop ]]; then
    mkdir -p /etc/xdg/autostart
    printf '[Desktop Entry]\nType=Application\nName=Fcitx 5\nExec=/usr/bin/fcitx5\n' > /etc/xdg/autostart/org.fcitx.Fcitx5.desktop
    created_fcitx5_autostart=1
  fi
  out=$(as_tester /usr/bin/sebtype-setup </dev/null)
  local rc=$?
  if [[ -f $etc_env_bak ]]; then mv -f "$etc_env_bak" /etc/environment; else rm -f /etc/environment; fi
  if ((created_fcitx5_autostart)); then rm -f /etc/xdg/autostart/org.fcitx.Fcitx5.desktop; fi
  echo "$out"
  ((rc == 0)) &&
    [[ -x "$home/.local/share/sebtype/configurator/sebtype-configurator" ]] &&
    grep -qx 'Exec=/usr/libexec/sebtype/sebtype-configurator' "$home/.local/share/applications/sebtype-configurator.desktop" &&
    grep -qx 'ExecStart="/usr/libexec/sebtype/sebtype-configurator" --check-updates' "$home/.config/systemd/user/sebtype-update.service" &&
    [[ -f "$home/.local/share/sebtype/chinese/.rime-migrated" ]] &&
    [[ -f "$home/.local/share/sebtype/japanese/.mozc-migrated" ]] &&
    grep -qx 'Picnic=1' "$conf" &&
    grep -qx 'FontSize=16' "$conf" &&
    grep -qx 'Vertical=1' "$conf" &&
    grep -qx 'XMODIFIERS=@im=sebtype' "$home/.config/environment.d/zz-sebtype-im.conf" &&
    grep -qx 'IBUS_USE_PORTAL=1' "$home/.config/environment.d/zz-sebtype-im.conf" &&
    [[ ! -e "$home/.config/environment.d/90-sebtype-im.conf" ]] &&
    grep -q 'QT_IM_MODULE=ibus IBUS_USE_PORTAL=1' "$home/.local/share/applications/wechat.desktop" &&
    ! grep -q 'QT_IM_MODULE=fcitx' "$home/.local/share/applications/wechat.desktop" &&
    grep -qx 'Exec=env QT_IM_MODULE=ibus IBUS_USE_PORTAL=1 QT_ACCESSIBILITY=1 QT_LINUX_ACCESSIBILITY_ALWAYS_ON=1 /usr/bin/wechat %U' "$home/.config/autostart/wechat.desktop" &&
    ! grep -q 'QT_IM_MODULE=fcitx' "$home/.config/autostart/wechat.desktop" &&
    grep -qx 'Hidden=true' "$home/.config/autostart/org.fcitx.Fcitx5.desktop" &&
    grep -q 'warning: stale Fcitx XMODIFIERS set, remove or update it to @im=sebtype: /etc/environment:' <<<"$out" &&
    ! grep -q 'warning: stale Fcitx XMODIFIERS.*# XMODIFIERS' <<<"$out" &&
    grep -q 'warning: this session had XMODIFIERS=@im=fcitx; remove the stale line(s) above, then log out and in again .*QQ and WeChat' <<<"$out" &&
    [[ ! -e "$home/.local/share/fcitx5/addon/notificationitem.conf" ]] &&
    [[ ! -e "$home/.local/share/fcitx5/themes/sebtype-picnic" ]] &&
    ! grep -qx 'Name=sebtype' "$home/.config/fcitx5/profile" || return 1
  # Verify --undo-all reverts WeChat launcher & autostart and removes SebType's Fcitx5 autostart mask cleanly.
  local undo_home=/tmp/sebtype-undo-wechat undo_sr=/tmp/sebtype-undo-sr
  rm -rf "$undo_home" "$undo_sr"
  mkdir -p "$undo_home/.config/autostart" "$undo_home/.local/share/applications" "$undo_sr/etc/xdg/autostart"
  printf '[Desktop Entry]\nType=Application\nName=Fcitx 5\nExec=/usr/bin/fcitx5\n' > "$undo_sr/etc/xdg/autostart/org.fcitx.Fcitx5.desktop"
  printf '[Desktop Entry]\nName=WeChat\nExec=env QT_IM_MODULE=fcitx /usr/bin/wechat %%U\n' > "$undo_home/.local/share/applications/wechat.desktop"
  printf '[Desktop Entry]\nName=WeChat\nExec=env QT_IM_MODULE=fcitx QT_ACCESSIBILITY=1 /usr/bin/wechat %%U\n' > "$undo_home/.config/autostart/wechat.desktop"
  chown -R 1000:1000 "$undo_home"
  chroot --userspec=1000:1000 / env HOME="$undo_home" USER=tester SEBTYPE_SYS_ROOT="$undo_sr" /usr/bin/sebtype-setup </dev/null >/dev/null &&
    grep -qx 'XMODIFIERS=@im=sebtype' "$undo_home/.config/environment.d/zz-sebtype-im.conf" &&
    grep -qx 'IBUS_USE_PORTAL=1' "$undo_home/.config/environment.d/zz-sebtype-im.conf" &&
    grep -qx 'Exec=env QT_IM_MODULE=ibus IBUS_USE_PORTAL=1 /usr/bin/wechat %U' "$undo_home/.local/share/applications/wechat.desktop" &&
    grep -qx 'Exec=env QT_IM_MODULE=ibus IBUS_USE_PORTAL=1 QT_ACCESSIBILITY=1 /usr/bin/wechat %U' "$undo_home/.config/autostart/wechat.desktop" &&
    grep -qx 'Hidden=true' "$undo_home/.config/autostart/org.fcitx.Fcitx5.desktop" &&
    chroot --userspec=1000:1000 / env HOME="$undo_home" USER=tester SEBTYPE_SYS_ROOT="$undo_sr" /usr/bin/sebtype-setup --undo-all </dev/null >/dev/null &&
    [[ ! -e "$undo_home/.config/environment.d/zz-sebtype-im.conf" && ! -e "$undo_home/.config/environment.d/90-sebtype-im.conf" ]] &&
    grep -qx 'Exec=env QT_IM_MODULE=fcitx /usr/bin/wechat %U' "$undo_home/.local/share/applications/wechat.desktop" &&
    grep -qx 'Exec=env QT_IM_MODULE=fcitx QT_ACCESSIBILITY=1 /usr/bin/wechat %U' "$undo_home/.config/autostart/wechat.desktop" &&
    [[ ! -e "$undo_home/.config/autostart/org.fcitx.Fcitx5.desktop" ]]
  rc=$?
  rm -rf "$undo_home" "$undo_sr"
  return "$rc"
}
check user-setup user_setup

# 12. Migrated learned words, My words, hot-swap, ReloadConfig, Forget, and stale-binary fallback migration.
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
daemon = subprocess.Popen(["/usr/bin/sebtype-im", "--headless"])
try:
    bus = Gio.bus_get_sync(Gio.BusType.SESSION)
    ctx = GLib.MainContext.default()

    def ctrl(method, sig=None, *args):
        return bus.call_sync(
            "dev.sebb.SebType", "/dev/sebb/SebType", "dev.sebb.SebType.Control1", method,
            GLib.Variant(sig, args) if sig else None, None,
            Gio.DBusCallFlags.NO_AUTO_START, 10000, None,
        ).unpack()

    for _ in range(100):
        try:
            ctrl("State")
            break
        except GLib.Error:
            if daemon.poll() is not None:
                raise RuntimeError(f"sebtype-im exited early: {daemon.returncode}")
            time.sleep(0.1)
    else:
        raise RuntimeError("timed out waiting for dev.sebb.SebType")

    ic = bus.call_sync(
        "org.freedesktop.portal.IBus", "/org/freedesktop/IBus", "org.freedesktop.IBus.Portal",
        "CreateInputContext", GLib.Variant("(s)", ("sebtype-rpm-test",)),
        GLib.VariantType("(o)"), Gio.DBusCallFlags.NO_AUTO_START, 10000, None,
    ).unpack()[0]
    committed = []
    def on_signal(_c, _s, _p, _i, name, params):
        if name == "CommitText":
            committed.append(params.unpack()[0][2])
    bus.signal_subscribe("org.freedesktop.portal.IBus", "org.freedesktop.IBus.InputContext",
                         "CommitText", ic, None, 0, on_signal)
    def ic_call(method, sig=None, *args):
        return bus.call_sync(
            "org.freedesktop.portal.IBus", ic, "org.freedesktop.IBus.InputContext", method,
            GLib.Variant(sig, args) if sig else None, None,
            Gio.DBusCallFlags.NO_AUTO_START, 10000, None,
        )
    ic_call("SetCapabilities", "(u)", (1 << 0) | (1 << 3))
    ic_call("FocusIn")
    ctrl("SetLanguage", "(s)", "zh")
    state = ctrl("State")
    assert state[3] == "sebtype-zh", f"unexpected Pinyin state: {state}"

    KEYS = {**{c: ord(c) for c in "abcdefghijklmnopqrstuvwxyz"}, " ": 0x20, "\n": 0xFF0D}
    def pump(secs=0.05):
        end = time.time() + secs
        while time.time() < end:
            ctx.iteration(False)
            time.sleep(0.005)
    def type_keys(seq):
        committed.clear()
        for ch in seq:
            kv = KEYS[ch]
            ic_call("ProcessKeyEvent", "(uuu)", kv, 0, 0)
            ic_call("ProcessKeyEvent", "(uuu)", kv, 0, 1 << 30)
            pump(0.02)
        pump(0.15)
        return "".join(committed)

    # 1. Both Pinyin (zh) and Wubi 86 (wb) enabled simultaneously (#918):
    open(conf, "w").write("[Languages]\nOrder=en,zh,wb,ja\n[Chinese]\nTraditional=false\n[Japanese]\nHalfWidthSpace=true\n")
    ctrl("ReloadConfig")
    ctrl("SetLanguage", "(s)", "zh")
    assert ctrl("State")[3] == "sebtype-py"
    got = type_keys("nihao ")
    assert got == "你好", f"Pinyin nihao committed {got!r}, want '你好'"
    got_g = type_keys("g ")
    assert got_g != "一", "Pinyin g unexpectedly committed Wubi code '一'"

    # Switch straight to Wubi 86 without restarting or hot-swapping: "g " commits 一.
    ctrl("SetLanguage", "(s)", "wb")
    assert ctrl("State")[3] == "sebtype-wb"
    got_wb = type_keys("g ")
    assert got_wb == "一", f"Wubi 86 g committed {got_wb!r}, want '一'"

    # Switch straight back to Pinyin: "nihao " commits 你好 again.
    ctrl("SetLanguage", "(s)", "zh")
    got_back = type_keys("nihao ")
    assert got_back == "你好", f"Pinyin after switch committed {got_back!r}, want '你好'"

    # 2. Legacy [Chinese] Scheme=wubi86 read-side migration maps zh -> wb automatically (#918).
    open(conf, "w").write("[Languages]\nOrder=en,zh,ja\n[Chinese]\nTraditional=false\nScheme=wubi86\n[Japanese]\nHalfWidthSpace=true\n")
    ctrl("ReloadConfig")
    ctrl("SetLanguage", "(s)", "wb")
    assert ctrl("State")[3] == "sebtype-zh"
    ctrl("Deploy", "(b)", False)
    got_migrated = type_keys("g ")
    assert got_migrated == "一", f"Legacy Scheme=wubi86 migration committed {got_migrated!r}, want '一'"

    # Restore default order with Traditional=true.
    open(conf, "w").write("[Languages]\nOrder=en,zh,ja\n[Chinese]\nTraditional=true\n[Japanese]\nHalfWidthSpace=true\n")
    ctrl("ReloadConfig")
    ctrl("SetLanguage", "(s)", "zh")
    got_trad = type_keys("nihao ")
    assert got_trad == "你好", f"Pinyin after restore committed {got_trad!r}, want '你好'"

    # 4. Native Japanese KanaKanjiEngine + japanese.sblm (#565):
    ctrl("SetLanguage", "(s)", "ja")
    ja_state = ctrl("State")
    assert ja_state[3] == "sebtype-hira", f"unexpected Japanese state: {ja_state}"
    got_ja = type_keys("nihongo \n")
    assert got_ja == "日本語", f"Japanese nihongo committed {got_ja!r}, want '日本語'"
    got_my = type_keys("mofutesuto \n")
    assert got_my == "モフ試験語", f"migrated Japanese My word committed {got_my!r}, want 'モフ試験語'"
    got_learned = type_keys("kisha \n")
    assert got_learned == "汽車", f"migrated Japanese learned word committed {got_learned!r}, want '汽車'"

    # ReloadConfig reloads ja_my_words.tsv without restarting sebtype-im.
    with open(os.path.join(ja_dir, "ja_my_words.tsv"), "a", encoding="utf-8") as f:
        f.write("せぶてすと\tセブ試験\t1\n")
    ctrl("ReloadConfig")
    got_reloaded = type_keys("sebutesuto \n")
    assert got_reloaded == "セブ試験", f"reloaded Japanese My word committed {got_reloaded!r}, want 'セブ試験'"

    # Forget("ja") wipes ja_learned.{tsv,wal}, writes ja_learned.forgotten, and preserves ja_my_words.tsv.
    forget_err = ctrl("Forget", "(s)", "ja")[0]
    assert forget_err == "", f"Forget('ja') failed: {forget_err!r}"
    assert not os.path.exists(os.path.join(ja_dir, "ja_learned.tsv")), "ja_learned.tsv survived Forget"
    assert not os.path.exists(os.path.join(ja_dir, "ja_learned.wal")), "ja_learned.wal survived Forget"
    assert os.path.isfile(os.path.join(ja_dir, "ja_learned.forgotten")), "ja_learned.forgotten missing after Forget"
    got_after_forget = type_keys("mofutesuto \n")
    assert got_after_forget == "モフ試験語", f"My word lost after Forget: {got_after_forget!r}"
    got_kisha_after = type_keys("kisha \n")
    assert got_kisha_after != "汽車", f"forgotten word 汽車 stayed first after Forget: {got_kisha_after!r}"

    ctrl("Quit")
    daemon.wait(timeout=10)
finally:
    if daemon.poll() is None:
        daemon.terminate()
        daemon.wait(timeout=5)
PY

  # Upgrade migration with a stale per-user configurator binary: sebtype-im must prefer the RPM binary
  # (/usr/libexec/sebtype/sebtype-configurator) and never run the stale per-user copy.
  local stale_home=/tmp/sebtype-stale-upgrade
  rm -rf "$stale_home"
  mkdir -p "$stale_home/.local/share/fcitx5/rime" "$stale_home/.config/mozc" "$stale_home/.local/share/sebtype/configurator"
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
  cat > "$stale_home/.local/share/sebtype/configurator/sebtype-configurator" <<'EOF'
#!/bin/sh
touch "$HOME/.stale-bin-called"
sleep 30
exit 42
EOF
  chmod +x "$stale_home/.local/share/sebtype/configurator/sebtype-configurator"
  chown -R 1000:1000 "$stale_home"
  chroot --userspec=1000:1000 / env HOME="$stale_home" USER=tester timeout 20 dbus-run-session -- python3 - <<'PY' || return 1
import subprocess, sys, time
from gi.repository import Gio, GLib

daemon = subprocess.Popen(["/usr/bin/sebtype-im", "--headless"])
try:
    bus = Gio.bus_get_sync(Gio.BusType.SESSION, None)
    deadline = time.monotonic() + 12.0
    ready = False
    while time.monotonic() < deadline:
        try:
            bus.call_sync("dev.sebb.SebType", "/dev/sebb/SebType",
                          "dev.sebb.SebType.Control1", "State",
                          None, GLib.VariantType("(sbbs)"),
                          Gio.DBusCallFlags.NONE, 1000, None)
            ready = True
            break
        except Exception:
            time.sleep(0.1)
    if not ready:
        sys.exit("sebtype-im timed out during stale-binary upgrade migration")
    bus.call_sync("dev.sebb.SebType", "/dev/sebb/SebType",
                  "dev.sebb.SebType.Control1", "Quit",
                  None, None, Gio.DBusCallFlags.NONE, 2000, None)
    daemon.wait(timeout=5)
finally:
    if daemon.poll() is None:
        daemon.terminate()
        daemon.wait(timeout=5)
PY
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

# 13. System update keeps sebtype intact.
system_update() {
  local best=--best
  if ((has_old)); then
    # Legacy 0.2.0 leaves Fedora's fcitx5-qt6 installed, which SebType 0.5.0 no longer depends on,
    # so an upstream Fedora qt6-qtbase/fcitx5-qt6 rebuild lag must not break SebType CI.
    best=--no-best
  fi
  dnf -y "$best" distro-sync && dnf -y "$best" upgrade &&
    [[ $(rpm -q --qf '%{VERSION}-%{RELEASE}' sebtype) == "$(< /src/VERSION)-$SEBTYPE_RPM_RELEASE" ]] && fedora_rime
}
check system-update system_update

# 14. Clean removal (and if Fedora Rime was present in the upgrade test, leaves it intact).
if ((has_old)); then
  predict() { dnf -y install librime-predict && rpm -V librime-predict; }
  check librime-predict-later predict
  remove() {
    local f
    dnf -y remove sebtype && ! rpm -q sebtype && rpm -V "${rime[@]}" librime-predict || return 1
    for f in /usr/lib64/fcitx5/librime.so /usr/lib64/librime.so.1 /usr/lib64/rime-plugins/*.so; do
      links "$f" || return 1
    done
  }
  check remove-leaves-fedora-rime remove
else
  remove_clean() {
    dnf -y remove sebtype && ! rpm -q sebtype && [[ ! -e /usr/bin/sebtype-im && ! -e /usr/share/applications/dev.sebb.SebType.desktop ]]
  }
  check remove-clean remove_clean
fi

# 15. Next Fedora release upgrade (dnf --releasever distro-sync, #540).
release_upgrade() {
  local next meta
  next=$(($(rpm -E %fedora) + 1))
  meta=$(curl --limit-rate 35M -sSf --retry 3 "https://mirrors.fedoraproject.org/metalink?repo=fedora-$next&arch=$(uname -m)") || return 1
  if grep -q 'invalid repo' <<<"$meta"; then echo "Fedora $next has no repository yet"; return 77; fi
  sh /installer.sh --install-rpms-only && dnf -y --releasever="$next" distro-sync &&
    [[ $(rpm -E %fedora) == "$next" ]] && rpm -V sebtype && libraries && daemon_loads
}
if ((skip_release_upgrade)); then
  echo "SKIP release-upgrade: skipped (--skip-release-upgrade)"
else
  check release-upgrade release_upgrade
fi

exit $failed

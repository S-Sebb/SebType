#!/usr/bin/env bash
# shellcheck disable=SC2016  # the checks are single-quoted; they expand in the session
# Installing SebType over itself just upgrades (#703), on yanglab16, in a fresh kde-emu session of its own (stopped
# at the end): this tree's self-extracting installer, as a person runs it, first on a new account, where the setup
# wizard shows Welcome and, after Install, Common settings; then, with Common settings changed and a sync login
# saved (a local sebtype_sync.py with a throwaway login), again: it must finish by itself with no wizard page but
# Installing, keep the settings and the login, and the login must still sync. Read through AT-SPI
# (setup-wizard.py). The admin prompt (pkexec) is sudo without a password here, and systemd's user manager, which
# a kde-emu session lacks, a stub for the login's save. The RPM and installer are built on the host first.
# One line per check in ~/t3-apps/SebType/scratch/<issue>/test-upgrade/results.txt, logs beside it.
set -uo pipefail
script=$(readlink -f "$0")
cd "$(dirname "$script")" || exit 1
# shellcheck source=../../tools/lib.sh
source ../../tools/lib.sh
# shellcheck source=../../linux/versions.sh
source ../../linux/versions.sh
out=$TASK_OUT/test-upgrade; mkdir -p "$out"
results=$out/results.txt; : > "$results"

command -v kde-emu >/dev/null || { echo "preflight: kde-emu missing (yanglab16 only)"; exit 1; }
rpm=$(sebtype_rpm "$(sebtype_key)")
[[ -f $rpm ]] || ../../linux/build.sh > /dev/null 2> "$out/rpm-build.log" ||
  { echo "preflight: linux/build.sh failed (see $out/rpm-build.log)"; exit 1; }
mkdir -p "$out/rpm" && cp -f "$rpm" "$out/rpm/$SEBTYPE_RPM"
installer=$out/SebType-setup.sh
../../linux/build-installer.sh "$out/rpm" "$installer" > "$out/installer-build.log" 2>&1 ||
  { echo "preflight: linux/build-installer.sh failed (see $out/installer-build.log)"; exit 1; }
session=$(kde-emu start) || { echo "preflight: kde-emu start failed"; exit 1; }
trap 'kde-emu "$session" stop >/dev/null 2>&1' EXIT
trap 'exit 143' TERM

failed=
check() { # name, seconds, shell commands run in the session: after a failure the later checks, which build on it, skip
  if [[ -n $failed ]]; then echo "SKIP $1: after $failed" | tee -a "$results"; return; fi
  if timeout "$2" kde-emu "$session" run bash -c "$helpers
$3" > "$out/$1.log" 2>&1; then echo "PASS $1" | tee -a "$results"
  else failed=$1; echo "FAIL $1: see $out/$1.log" | tee -a "$results"; fi
}
helpers="set -euo pipefail
out=$out installer=$installer wizard=$PWD/setup-wizard.py server=$PWD/../../sync-server/sebtype_sync.py"'
app=~/.local/share/sebtype/configurator/sebtype-configurator
url=http://127.0.0.1:8765 user=sebtype-upgrade-test
texts() { python3 "$wizard" texts; }
# Waits up to $2 s for the wizard to show $1.
shows() { for _ in $(seq "$2"); do texts | grep -qxF "$1" && return; sleep 1; done; echo "no \"$1\" in $2 s; it shows:"; texts; return 1; }
# The installer in the background, as a person starts it; its exit code in $out/$1.exit once it ends.
start() { rm -f "$out/$1.exit"; (sh "$installer" > "$out/$1-installer.log" 2>&1; echo $? > "$out/$1.exit") & }
# The login works: a sync with it goes through (sync.json says synced).
syncs() { "$app" --sync && grep -q "\"status\": *\"synced\"" ~/.local/share/sebtype/sync.json; }'

# Setup's admin prompt and sudo ask nothing here.
if ! kde-emu "$session" root bash -c "echo '$USER ALL=(ALL) NOPASSWD: ALL' > /etc/sudoers.d/test-upgrade &&
  printf '#!/bin/sh\nexec sudo -n \"\$@\"\n' > /usr/local/bin/pkexec && chmod 755 /usr/local/bin/pkexec" > "$out/session.log" 2>&1; then
  echo "preflight: the session's setup failed (see $out/session.log)"; exit 1
fi

# Fcitx5 under KWin, as a Plasma login starts it; the sync server with its throwaway login.
check session 60 'kwriteconfig6 --notify --file kwinrc --group Wayland --key InputMethod /usr/share/applications/org.fcitx.Fcitx5.desktop
rm -rf "$out/sync-server"; head -c 18 /dev/urandom | base64 > "$out/password"
python3 -I "$server" adduser --data "$out/sync-server" --password-stdin "$user" < "$out/password"
setsid python3 -I "$server" serve --data "$out/sync-server" --port 8765 > "$out/sync-server.log" 2>&1 < /dev/null &
for _ in $(seq 30); do (: < /dev/tcp/127.0.0.1/8765) 2>/dev/null && exit 0; sleep 1; done; echo "no sync server"; exit 1'
check new-account-shows-wizard 900 'start fresh
shows "Hi! Let'"'"'s set up SebType" 60
python3 "$wizard" click Install
shows "Common settings" 600
texts
# Installed by now: the wizard ends here (its own pages are the setup wizard'"'"'s tests, pc/configurator/test.sh).
kill "$(pgrep -f "sebtype-configurator --setup ")"'
check settings-and-login-saved 120 '"$app" --common-settings set picnic=0 page-size=8
mkdir -p "$out/stub"; printf "#!/bin/sh\nexit 0\n" > "$out/stub/systemctl"; chmod 755 "$out/stub/systemctl"
{ echo "$url"; echo "$user"; cat "$out/password"; } | PATH=$out/stub:$PATH "$app" --save-login
cat ~/.local/share/sebtype/sync.json; syncs'
check upgrade-shows-no-wizard 900 'start upgrade
# A check that needs something done shows the last page: here every one should pass.
while [[ ! -f $out/upgrade.exit ]]; do
  texts >> "$out/upgrade-texts.txt"
  ! grep -qxF "Almost ready" "$out/upgrade-texts.txt" || { echo "a ready check failed:"; texts; exit 1; }
  sleep 0.5
done
sort -u "$out/upgrade-texts.txt"
[[ $(cat "$out/upgrade.exit") == 0 ]] || { echo "the installer exited with $(cat "$out/upgrade.exit")"; cat "$out/upgrade-installer.log"; exit 1; }
for page in "Hi! Let'"'"'s set up SebType" "Common settings" "Account sync" "SebType is ready!"; do
  ! grep -qxF "$page" "$out/upgrade-texts.txt" || { echo "the upgrade showed \"$page\""; exit 1; }
done'
check upgrade-kept-settings-and-login 120 '"$app" --common-settings get "$out/common.txt"; cat "$out/common.txt"
grep -qx picnic=0 "$out/common.txt" && grep -qx page-size=8 "$out/common.txt"
cat ~/.local/share/sebtype/sync.json; grep -q "\"enabled\": *true" ~/.local/share/sebtype/sync.json
sed -i "s/\"status\": *\"synced\"/\"status\": \"not-yet\"/" ~/.local/share/sebtype/sync.json; syncs'

rm -rf "$out/sync-server" "$out/password" "$out/rpm"
! grep -q '^FAIL' "$results"

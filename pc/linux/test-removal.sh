#!/usr/bin/env bash
# shellcheck disable=SC2016  # the checks are single-quoted; they expand in the session
# Removing SebType end to end (#582, #789), on yanglab16, in a fresh kde-emu session of its own (a real
# Plasma and KWin; stopped at the end): this tree's RPM is installed and sebtype-setup run (switching KWin
# to dev.sebb.SebType.desktop and starting sebtype-im), then sebtype-setup --undo-all and dnf remove sebtype
# restore KWin's previous InputMethod, remove zz-sebtype-im.conf and Configurator, and stop sebtype-im;
# then installed and set up again, sebtype-im comes back under KWin.
# One line per check in ~/t3-apps/SebType/scratch/<issue>/test-removal/results.txt, logs beside it.
set -uo pipefail
script=$(readlink -f "$0")
cd "$(dirname "$script")" || exit 1
# shellcheck source=../../tools/lib.sh
source ../../tools/lib.sh
out=$TASK_OUT/test-removal; mkdir -p "$out"
results=$out/results.txt; : > "$results"

command -v kde-emu >/dev/null || { echo "preflight: kde-emu missing (yanglab16 only)"; exit 1; }
rpm=$(sebtype_rpm "$(sebtype_key)")
[[ -f $rpm ]] || ../../linux/build.sh > /dev/null 2> "$out/rpm-build.log" ||
  { echo "preflight: linux/build.sh failed (see $out/rpm-build.log)"; exit 1; }
session=$(kde-emu start) || { echo "preflight: kde-emu start failed"; exit 1; }
trap 'kde-emu "$session" stop >/dev/null 2>&1' EXIT
trap 'exit 143' TERM

in_session() { timeout 600 kde-emu "$session" run bash -c "$1"; }
failed=
check() {
  if [[ -n $failed ]]; then echo "SKIP $1: after $failed" | tee -a "$results"; return; fi
  if in_session "$helpers
$2" > "$out/$1.log" 2>&1; then echo "PASS $1" | tee -a "$results"
  else failed=$1; echo "FAIL $1: see $out/$1.log" | tee -a "$results"; fi
}
helpers='set -euo pipefail
im_get() { kreadconfig6 --file kwinrc --group Wayland --key InputMethod; }
sebtype_up() { for _ in $(seq 50); do busctl --user status dev.sebb.SebType >/dev/null 2>&1 && return; sleep 0.2; done; return 1; }
sebtype_down() { for _ in $(seq 50); do ! busctl --user status dev.sebb.SebType >/dev/null 2>&1 && ! pgrep -x sebtype-im >/dev/null && return 0; sleep 0.2; done; return 1; }'

if ! kde-emu "$session" root bash -c "echo '$USER ALL=(ALL) NOPASSWD: ALL' > /etc/sudoers.d/test-removal" > "$out/session.log" 2>&1; then
  echo "preflight: the session's setup failed (see $out/session.log)"; exit 1
fi

check install-and-setup "sudo dnf install -y $rpm
"'prev=$(im_get); echo "prev=$prev" > ~/.prev-im
sebtype-setup </dev/null
sebtype_up
[[ $(im_get) == /usr/share/applications/dev.sebb.SebType.desktop ]] &&
  grep -qx "XMODIFIERS=@im=sebtype" ~/.config/environment.d/zz-sebtype-im.conf &&
  grep -qx "IBUS_USE_PORTAL=1" ~/.config/environment.d/zz-sebtype-im.conf &&
  [[ ! -e ~/.config/environment.d/90-sebtype-im.conf ]] &&
  [[ -x ~/.local/share/sebtype/configurator/sebtype-configurator ]]'

check undo-all 'prev=$(sed "s/^prev=//" ~/.prev-im)
o=$(sebtype-setup --undo-all </dev/null) || { echo "$o"; exit 1; }; echo "$o"
sebtype_down
[[ $(im_get) == "$prev" ]] &&
  [[ ! -e ~/.config/environment.d/zz-sebtype-im.conf && ! -e ~/.config/environment.d/90-sebtype-im.conf && ! -e ~/.local/share/sebtype/configurator ]]'

check dnf-remove 'sudo dnf remove -y sebtype
! rpm -q sebtype && [[ ! -e /usr/bin/sebtype-im && ! -e /usr/share/applications/dev.sebb.SebType.desktop ]]'

check install-again "sudo dnf install -y $rpm
"'sebtype-setup </dev/null
sebtype_up
[[ $(im_get) == /usr/share/applications/dev.sebb.SebType.desktop ]] &&
  busctl --user call dev.sebb.SebType /dev/sebb/SebType dev.sebb.SebType.Control1 State | grep -q "sebtype-en"'

! grep -q '^FAIL' "$results"

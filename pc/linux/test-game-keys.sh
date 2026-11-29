#!/usr/bin/env bash
# A game's keys while another app types 中文 (#665), on Linux: pc/linux/test-game-keys.sh
# A private Fcitx5 running SebType's input method (linux/build.sh of this tree, unpacked as test-setup-ime.sh does)
# in a nested KWin (virtual) in its own D-Bus session (tools/lib.sh's private_dbus), never the live one. The game's
# X server is a rootful Xwayland in it with no window manager: SDL3 waits for its window to be mapped, which KWin's
# own Xwayland never did in a kde-emu session. A browser (a D-Bus client) is switched to 中文 and types; then a
# game, pc/linux/sdl-game.py (SDL2 with text input on, as SDL2 starts it, on X11 through Fcitx5's XIM frontend,
# which SDL3 on X11 uses with XMODIFIERS=@im=fcitx, as setup-ime.sh sets it), gets W A S D H G F as typed
# (game-keys-reach-the-game). Win+Space in the game turns its 中文 on, and SebType then takes its keys: they did go
# through SebType (game-keys-reach-sebtype).
# The game is left in English, and the browser is still in 中文 (browser-keeps-chinese). A native Wayland game
# isn't checked: nothing here can type into a nested KWin's Wayland clients.
# One line per check in $TASK_OUT/game-keys/results.txt, logs beside it; exit 0 when all pass.
set -uo pipefail
here=$(cd "$(dirname "$0")" && pwd)
source "$here/../../tools/lib.sh"
# shellcheck source-path=SCRIPTDIR source=../../linux/versions.sh
source "$here/../../linux/versions.sh"
out=$TASK_OUT/game-keys; mkdir -p "$out"; : > "$out/results.txt"
work=$(mktemp -d "$TASK_OUT/game-keys.XXXXXX"); trap 'rm -rf "$work"' EXIT
for x in kwin_wayland Xwayland fcitx5 bwrap devq xdotool; do
  command -v $x >/dev/null || { echo "preflight: $x missing"; exit 1; }
done
python3 -c 'import ctypes; ctypes.CDLL("libSDL2-2.0.so.0"); from gi.repository import Gio' 2>/dev/null ||
  { echo "preflight: SDL2 (sdl2-compat) or python3-gobject missing"; exit 1; }
sebtype_unpack "$work/own" || { echo "preflight: linux/build.sh failed"; exit 1; }

h=$work/home
mkdir -p "$h/.config/fcitx5"
printf '%s\n' '[Groups/0]' Name=Default 'Default Layout=us' DefaultIM=sebtype '[Groups/0/Items/0]' Name=sebtype \
  '[GroupOrder]' 0=Default > "$h/.config/fcitx5/profile"
cat > "$work/inner.sh" <<EOF
#!/usr/bin/env bash
Xwayland -displayfd 3 -geometry 1000x700 -noreset 3> "$work/display" > "$out/xwayland.log" 2>&1 & x=\$!
for _ in \$(seq 100); do [[ -s "$work/display" ]] && break; sleep 0.1; done
export DISPLAY=:\$(cat "$work/display")
WAYLAND_DISPLAY= fcitx5 -k --disable=all --enable=dbus,dbusfrontend,xcb,xim,keyboard,sebtype > "$out/fcitx5.log" 2>&1 & f=\$!
timeout 240 python3 -W ignore "$here/test-game-keys.py" "$out" "$here/sdl-game.py"; echo \$? > "$work/rc"
kill \$f \$x
EOF
chmod +x "$work/inner.sh"
read -ra env <<<"$(sebtype_env "$work/own")"
session="$(declare -f private_dbus); private_dbus ${work@Q} -u WAYLAND_DISPLAY -u DISPLAY ${env[*]@Q} \
  HOME=${h@Q} XDG_CONFIG_HOME=${h@Q}/.config XDG_DATA_HOME=${h@Q}/.local/share -- kwin_wayland --virtual \
  --no-lockscreen --socket wl-sebtype-$$ --width 1000 --height 700 --exit-with-session '$work/inner.sh'"
devq -w 2000 -m 8 -n "sebtype game keys" /tmp/agent-locks/devices/nobara-pc.lock bash -c "$session" > "$out/kwin.log" 2>&1
rc=$(cat "$work/rc" 2>/dev/null || echo 1)
cat "$out/results.txt"
exit "$rc"

#!/usr/bin/env bash
# A game's keys while another app types 中文 (#665, #789), on Linux: pc/linux/test-game-keys.sh
# A private sebtype-im (linux/build.sh of this tree, unpacked as test-setup-ime.sh does) runs in a nested
# KWin (virtual) in its own D-Bus session (tools/lib.sh's private_dbus), never the live one. The game's
# X server is a rootful Xwayland in it with no window manager. A browser (IBus portal client) is switched to
# 中文; then a game, pc/linux/sdl-game.py (SDL2 with text input on, on X11 through sebtype-im's self-owned XIM
# server with XMODIFIERS=@im=sebtype), gets W A S D H G F as typed (game-keys-reach-the-game). Win+Space in
# the game turns its 中文 on, and SebType then takes its keys (game-keys-reach-sebtype).
# The game is left in English, and the browser is still in 中文 (browser-keeps-chinese).
# One line per check in $TASK_OUT/game-keys/results.txt, logs beside it; exit 0 when all pass.
set -uo pipefail
here=$(cd "$(dirname "$0")" && pwd)
source "$here/../../tools/lib.sh"
# shellcheck source-path=SCRIPTDIR source=../../linux/versions.sh
source "$here/../../linux/versions.sh"
out=$TASK_OUT/game-keys; mkdir -p "$out"; : > "$out/results.txt"
work=$(mktemp -d "$TASK_OUT/game-keys.XXXXXX"); trap 'rm -rf "$work"' EXIT
for x in kwin_wayland Xwayland devq xdotool; do
  command -v $x >/dev/null || { echo "preflight: $x missing"; exit 1; }
done
grep -q 'libSDL2-2\.0\.so\.0' < <(ldconfig -p 2>/dev/null) ||
  { echo "preflight: SDL2 (libSDL2-2.0.so.0 / sdl2-compat) missing"; exit 1; }
tools_bin=$(sebtype_tools_bin) || { echo "preflight: sebtype-tools build failed"; exit 1; }
sebtype_unpack "$work/own" || { echo "preflight: linux/build.sh failed"; exit 1; }

h=$work/home
mkdir -p "$h/.config"
cat > "$work/inner.sh" <<EOF
#!/usr/bin/env bash
Xwayland -displayfd 3 -geometry 1000x700 -noreset 3> "$work/display" > "$out/xwayland.log" 2>&1 & x=\$!
for _ in \$(seq 100); do [[ -s "$work/display" ]] && break; sleep 0.1; done
export DISPLAY=:\$(cat "$work/display")
WAYLAND_DISPLAY= "\$SEBTYPE_IM" > "$out/sebtype-im.log" 2>&1 & f=\$!
timeout 240 "$tools_bin" test-game-keys "$out"; echo \$? > "$work/rc"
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

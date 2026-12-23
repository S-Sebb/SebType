#!/usr/bin/env bash
# Tests SebType's installer (#73) on TCSBackEnd (Windows Server 2022) from yanglab16, in the background,
# and puts TCSBackEnd back as found. One command, no arguments, in tcs-vpn's namespace (devices skill):
#   systemctl --user start tcs-vpn; tcs-run bash pc/windows/setup/test-tcsbackend.sh
# (settings go through env: tcs-run env PERF_RUN=1 bash …; stop the VPN after).
# PERF_RUN=1 is the performance run (#54, #659), the same as ONLY=compare: SebType's 中文 and 日本語,
# COMPARE_RUNS runs (default 5) each, interleaved, against the numbers of Weixin IME (#674) and the Microsoft
# Japanese IME stored for TCSBackEnd (pc/windows/perf-reference/TCSBackEnd.tsv, #685). When they are stale
# (another Windows build or IME version, or a row measured another way) or with PERF_REFERENCE=1, both
# references run in turn with SebType's, the same keys through each, and the file is rewritten from their
# runs, to be committed. compare-table.py turns them into the side-by-side table ($out/compare.md, and
# ~/scratch/SebType/<issue>/compare-windows-<time>.md), one line per row: FAIL where SebType is worse than
# the reference by more than the run-to-run noise. SOAK_MIN and COMPARE_IMES (comma-separated) narrow it.
# ONLY=picnic runs only the Picnic candidate window's pictures (#162), with TCSBackEnd's own checks.
# ONLY=alt-grave runs only 日本語's Alt+` and Shift tap sequence in Notepad, 20 times (#640).
# ONLY=per-app runs only an input method per app window, a game's closed keyboard or disabled context getting
# its keys as typed, and each window's own language (#665).
# ONLY=quick-english runs only a switch into 中文 and 日本語 ending the Shift tap's English (#489).
# ONLY=box-per-key runs only each 中文 and 日本語 key drawing the candidate window once (#694).
# ONLY=upgrade runs only the update from the SebType before #190 (Weasel and Mozc; its setup from the
# newest successful "Windows setup" run on main without windows/build.ps1), typing and uninstall, with
# TCSBackEnd's own checks.
# ONLY=sync runs only sync with your own server (#180): a local sebtype_sync.py with a throwaway login,
# made-up words both ways through the Configurator's task, and the uninstall's sync first (test.ps1).
# ONLY=sync-page runs only the setup wizard's sync page (#435, #465, #468, #471): an install as a person does
# it, Inno handing over to the Configurator's wizard, its sync page given a wrong password (the status in the
# page, Save anyway), a closed port and then a local sebtype_sync.py's throwaway login, with pictures
# (73-5-*, 73-6-*), then a silent uninstall.
# ONLY=setup-upgrade runs only Setup over SebType (#703): an install as a person does it (its pages, then the
# setup wizard's), Common settings changed and a local sebtype_sync.py's throwaway login saved and synced, then
# Setup again, which must show only its progress, its setup wizard end without a window, and keep the settings
# and the login (a sync with it), then a silent uninstall.
# ONLY=common-page runs only the setup wizard's Common settings page (#444, #471) in 中文: a new account's
# settings shown (Picnic), English and 日本語 only kept through the wizard (and through a silent /TASKS), others
# chosen and saved by Next, each read back from the Configurator, with
# pictures (73-4-common-zh*, 73-6-ready-zh) and each page in both themes and languages (73-wizard-*), and the
# ready page's step with SebType's 日本語 taken off the language list, its button putting it back (#445).
# ONLY=not-ready runs only the tray key while 中文 or 日本語 isn't ready (#275): test-not-ready.ps1 in the
# test user's Remote Desktop session, its pictures in ~/scratch/SebType/<issue>/screens/windows-<SCALE>-<time>.
# ONLY=forget runs only forgetting learned words while the server runs (#375): test-forget.ps1 as the test user.
# ONLY=learned runs only Mozc's learned conversions sync (#409): test-learned-sync.ps1 as the test user.
# ONLY=update runs only the daily update check (#422): its task after Setup, test-update.ps1 as the test user
# against a release served on TCSBackEnd (nothing downloaded), the update's admin side (start-setup.ps1) refusing
# a changed setup and upgrading from its checked copy, and the task and copies gone after uninstall.
# ONLY=uninstall-open runs only the uninstall with the Configurator open (#642).
# ONLY=private runs only private fields and the Configurator's learning off (#270, #374): test-private.ps1 in
# the test user's Remote Desktop session.
# ONLY=deploy-race runs only two /deploy at once with no server (#641), as Setup's own and the setup wizard's
# Next: test.ps1's deploy-race as the test user.
# SCALE=150 (100 to 500) sets the session's display scaling (Remote Desktop's desktop scale factor).
# It takes SebType-setup-*.exe from the "Windows setup" CI run of this commit (gh; SETUP_RUN=<run id> for
# another run's, such as main's for a release), or else from build/, and pushes them (TCSBackEnd's downloads
# are fast, its uploads capped),
# runs test.ps1 elevated in the Administrator session (disconnected; the game backend there is never
# touched) and opens the test user's Remote Desktop session in FreeRDP inside headless gamescope (no
# window here, no sound) through an SSH tunnel, typing the typing checks' keys into FreeRDP
# (rdp-keys.py) so they arrive as a keyboard's (the compare runs' keys are typed in the session:
# test.ps1, #689). Needs gh, gamescope, xfreerdp, python3-xlib, ImageMagick and `ssh TCSBackEnd`.
# Output: one line per check; logs in $out, the installer's pages in
# ~/scratch/SebType/<issue>/73-*.png (117-*, 162-*, 205-*: the tray menus, the candidate window, the popup).
# Where the time went: $out/times.txt and logs/*-times.txt. Takes the device lock; exit 0 only if every check
# passes and TCSBackEnd ends as found.
set -uo pipefail
here=$(cd "$(dirname "$0")" && pwd)
repo=$(cd "$here/../../.." && pwd)
source "$repo/tools/lib.sh"
stamp=$(date +%Y%m%d-%H%M%S)
out=$TASK_OUT/73-setup-tcsbackend-$stamp  # each run its own: none deletes another's
lock=/tmp/agent-locks/devices/tcsbackend.lock
[ -n "${PERF_RUN:-}" ] && export ONLY=compare
# How long test.ps1 may take: the comparison's runs and soak take longer (test.ps1 waits as long for its driver).
# The lock is taken for all four input methods; the wait is set again once the stored references are read.
compare_imes=${COMPARE_IMES:-sebtype-zh,weixin,sebtype-ja,msime}
timeout_min() {
  minutes=60
  [ "${ONLY:-}" = compare ] && minutes=$(( 35 + 3 * ${COMPARE_RUNS:-5} * $(tr ',' '\n' <<<"$compare_imes" | wc -l) + ${SOAK_MIN:-12} ))
}
timeout_min
branch=$(git -C "$repo" branch --show-current)
if [ -z "${HOLDING:-}" ]; then
  exec env HOLDING=1 devq -w 3600 -m $((minutes + 15)) -n "sebtype installer test on TCSBackEnd ($branch)" "$lock" bash "$0"
fi
mkdir -p "$out"
# Where a run's time goes: $out/times.txt here, logs/*-times.txt from test.ps1.
t0=$(date +%s)
mark() { echo "$(date +%T) +$(( $(date +%s) - t0 ))s $*" >> "$out/times.txt"; }
mark start

missing= kept=
command -v gamescope >/dev/null && command -v xfreerdp >/dev/null && command -v magick >/dev/null ||
  missing='needs gamescope, xfreerdp and ImageMagick'
tools_bin=$(sebtype_tools_bin) || missing=${missing:-'sebtype-tools build failed'}
# The setup CI built from this commit, else one built here into build/ (ISCC under Wine, from CI's other
# artifacts) while CI's Mozc build still runs.
head=$(git -C "$repo" rev-parse HEAD)
# Success is picked in -q, not with --status success, which can leave out a successful run for hours (#511).
run=${SETUP_RUN:-$(gh run list -R S-Sebb/SebType --workflow windows-setup.yml --commit "$head" --json databaseId,conclusion \
  -q '[.[] | select(.conclusion == "success")][0].databaseId // empty' 2>/dev/null)}
if [ -n "$run" ]; then
  gh run download -R S-Sebb/SebType "$run" -n sebtype-setup -D "$out/in" >/dev/null 2>&1 || missing=${missing:-"downloading sebtype-setup from run $run failed"}
  exe=$(ls "$out"/in/SebType-setup-*.exe 2>/dev/null | head -1)
  # The Configurator's test build, which takes test-update.ps1's release on 127.0.0.1 (#422)
  [ "${ONLY:-}" = update ] && { gh run download -R S-Sebb/SebType "$run" -n sebtype-configurator-update-test -D "$out/in" >/dev/null 2>&1 ||
    missing=${missing:-"downloading sebtype-configurator-update-test from run $run failed"}; }
  # The Rust sync server binary, used by sync, sync-page, setup-upgrade and learned checks (#870).
  case "${ONLY:-}" in
    sync|sync-page|setup-upgrade|learned)
      gh run download -R S-Sebb/SebType "$run" -n sebtype-sync -D "$out/in" >/dev/null 2>&1 ||
        missing=${missing:-"downloading sebtype-sync from run $run failed"} ;;
  esac
else
  exe=$(ls -t "$repo"/build/SebType-setup-*.exe 2>/dev/null | head -1)
fi
update_test=
[ "${ONLY:-}" = update ] && { update_test=$(ls "$out"/in/sebtype-configurator-update-test.exe 2>/dev/null) || missing=${missing:-'no sebtype-configurator-update-test.exe: CI builds it'}; }
sync_server=
case "${ONLY:-}" in
  sync|sync-page|setup-upgrade|learned)
    sync_server=$(ls "$out"/in/sebtype-sync.exe "$repo"/build/sebtype-sync.exe 2>/dev/null | head -1)
    [ -n "$sync_server" ] || missing=${missing:-'no sebtype-sync.exe: CI builds it'} ;;
esac
[ -n "$exe" ] || missing=${missing:-"no SebType-setup-*.exe: no successful Windows setup run for $head yet, none in build/"}
old=
if [ "${ONLY:-}" = upgrade ]; then
  git -C "$repo" fetch -q origin main
  for r in $(gh run list -R S-Sebb/SebType --workflow windows-setup.yml --branch main --limit 50 \
      --json databaseId,headSha,conclusion -q '.[] | select(.conclusion == "success") | "\(.databaseId):\(.headSha)"' 2>/dev/null); do
    git -C "$repo" cat-file -e "${r#*:}:windows/build.ps1" 2>/dev/null && continue
    gh run download -R S-Sebb/SebType "${r%%:*}" -n sebtype-setup -D "$out/old" >/dev/null 2>&1 && old=$(ls "$out"/old/SebType-setup-*.exe 2>/dev/null | head -1)
    break
  done
  [ -n "$old" ] || missing=${missing:-'no setup of the SebType before #190 from a main run'}
fi
echo "setup: ${exe:-none}${run:+ (CI run $run)}" > "$out/input.txt"
mark 'CI artifacts downloaded'
# The VPN resets about one SSH handshake in ten (#570). A reset handshake ran nothing on TCSBackEnd, so it is
# tried again; a connection that drops later with output isn't, as its command may have run. sshd refusing a
# connection over its MaxStartups is a reset handshake too, which scp -q reports only as "scp: Connection closed"
# (#573). On a lossy route into China a handshake can also take over a minute and time out (RemoteVibe #214).
# "Connection to ... timed out" is also OpenSSH's packet timeout after a command ran, so a command that prints
# nothing may run twice: every tps without output must be safe to repeat. A copy is tried again however it
# failed: copying again changes nothing, and the route also resets copies midway.
handshake_reset() { [ -n "$1" ] && ! grep -qvE '^(kex_exchange_identification: .*|Connection (reset|closed) by .*|scp: Connection closed|ssh: connect to host .*|Connection timed out during banner exchange|Connection to .* timed out)$' <<<"$1"; }
again() {  # COMMAND...: runs it, with its stderr in its stdout, again (up to 5 times) while all it said was a reset handshake, or while scp fails
  local res r i
  for i in 1 2 3 4 5; do
    res=$("$@" 2>&1); r=$?
    [ "$r" -ne 0 ] && [ "$i" -lt 5 ] && { [ "$1" = scp ] || handshake_reset "$res"; } && { sleep 30; continue; }
    break
  done
  [ -n "$res" ] && printf '%s\n' "$res"
  return "$r"
}
# Every ssh and scp to TCSBackEnd: a slow handshake gets a minute, and a connection silent for 2 minutes ends.
so=(-o ConnectTimeout=60 -o ServerAliveInterval=15 -o ServerAliveCountMax=8)
ssh_up() {  # TCSBackEnd answers, tried for up to about 5 minutes: the route can degrade for minutes
  local end=$((SECONDS + 300))
  until timeout 75 ssh "${so[@]}" -o BatchMode=yes TCSBackEnd 'echo ok' 2>/dev/null | grep -q '^ok'; do
    [ "$SECONDS" -lt "$end" ] || return 1
    echo "$(date -u +%T) ssh TCSBackEnd: no answer yet" >&2
    sleep 30
  done
}
ssh_up || missing=${missing:-'ssh TCSBackEnd fails: connect the SoftEther VPN'}
[ -n "$missing" ] && { echo "BLOCKED preflight: $missing"; exit 1; }

tps() {  # Windows PowerShell 5.1 on TCSBackEnd, script on stdin; output as text (not CLIXML), UTF-8
  local script enc file
  script=$(echo '[Console]::OutputEncoding=[Text.Encoding]::UTF8; $ProgressPreference="SilentlyContinue"'; cat)
  enc=$(printf '%s\n' "$script" | iconv -t UTF-16LE | base64 -w0)
  local ps="powershell -NoProfile -NonInteractive -OutputFormat Text"
  if [ "${#enc}" -le 8000 ]; then
    again timeout "${T:-180}" ssh "${so[@]}" TCSBackEnd "$ps -EncodedCommand $enc" | grep -av '^#< CLIXML\|^<Objs' | tr -d '\r'
    return
  fi
  # Over cmd.exe's 8191 characters the command never starts (命令行太长, #677): a file instead, UTF-16 with its
  # BOM as PowerShell 5.1 reads it, which deletes itself first (PowerShell has read it by then).
  file=sebtype-tps-$$-$RANDOM.ps1
  { printf '\xff\xfe'; printf 'Remove-Item -LiteralPath $PSCommandPath\n%s\n' "$script" | iconv -t UTF-16LE; } > "$out/$file"
  again scp "${so[@]}" -q "$out/$file" "TCSBackEnd:C:/Windows/Temp/$file" >/dev/null || { rm -f "$out/$file"; return 1; }
  rm -f "$out/$file"
  again timeout "${T:-180}" ssh "${so[@]}" TCSBackEnd "$ps -ExecutionPolicy Bypass -File C:\\Windows\\Temp\\$file" | grep -av '^#< CLIXML\|^<Objs' | tr -d '\r'
}
state() {
  tps <<'EOF'
$u = 'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall', 'HKLM:\SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall'
"sessions: $((query user 2>&1 | Select-Object -Skip 1 | ForEach-Object { $_.Trim() -replace '^(\S+)\s+(?:\S+\s+)?(\d+)\s+(\S+).*', '$1 $2 $3' }) -join ' | ')"
"languages: $(((Get-WinUserLanguageList) | ForEach-Object { "$($_.LanguageTag)=$($_.InputMethodTips -join ',')" }) -join '; ')"
"installed: $((Get-ChildItem $u | Where-Object { $_.GetValue('DisplayName') -match '^(SebType|Mozc|小狼毫|Weasel)' } | ForEach-Object { $_.GetValue('DisplayName') }) -join ', ')"
"hkcu tip sha: $((reg.exe query 'HKCU\Software\Microsoft\CTF\TIP' /s | Out-String).GetHashCode())"
"hklm tip: $((Get-ChildItem HKLM:\SOFTWARE\Microsoft\CTF\TIP).PSChildName -join ',')"
"hotkeys sha: $((reg.exe query 'HKCU\Control Panel\Input Method\Hot Keys' /s | Out-String).GetHashCode())"
"folders: $(("$env:ProgramFiles\SebType", 'C:\sebtype-setup-test', "$env:LOCALAPPDATA\SebType-setup-test", "$env:LOCALAPPDATA\SebType", 'HKLM:\SOFTWARE\SebType', 'HKLM:\SOFTWARE\WOW6432Node\Rime', 'C:\Windows\Temp\sebtype-tps-*.ps1' | ForEach-Object { Test-Path $_ }) -join ' ')"
"backend: $((Get-Process TaikoLocalServer -ErrorAction SilentlyContinue | ForEach-Object { "pid $($_.Id) session $($_.SessionId)" }) -join ', ')"
"users: $((Get-LocalUser).Name -join ',')  profiles: $((Get-CimInstance Win32_UserProfile).LocalPath -join ',')"
"administrators: $((Get-LocalGroupMember -SID S-1-5-32-544).Name -join ',')  remote desktop users: $((Get-LocalGroupMember -SID S-1-5-32-555).Name -join ',')"
"tasks: $((Get-ScheduledTask -TaskName SebType* -ErrorAction SilentlyContinue).TaskName -join ',')"
# A rename left pending in SebType's folder makes the next Setup ask for a restart, which TCSBackEnd never gets.
"pending renames in SebType's folder: $(@((Get-ItemProperty 'HKLM:\SYSTEM\CurrentControlSet\Control\Session Manager').PendingFileRenameOperations | Where-Object { $_ -like '*\Program Files\SebType*' }).Count)"
EOF
}
read_state() {  # state into $1, read again (up to 3 times) while a dropped connection cut it short: it only reads
  local i
  for i in 1 2 3; do
    state > "$1"
    grep -q "^pending renames in SebType's folder: " "$1" && return
  done
  return 1
}
cleanup() {  # what a run that died may leave: its session, user, profile, SebType, Weasel, Mozc, tasks and files
  # Uninstalling a text service late can change the Administrator's language list: it goes back as found.
  # $kept keeps the run folder: it holds the only copy of logs that couldn't be fetched.
  { echo "\$adminLanguages = '$(sed -n 's/^languages: //p' "$out/before.txt")'; \$kept = '$kept'"; cat; } <<'EOF' | T=900 tps
Get-ScheduledTask -TaskName SebType-setup*, 'SebType sync', 'SebType update check' -ErrorAction SilentlyContinue | Unregister-ScheduledTask -Confirm:$false
Get-CimInstance Win32_Process | Where-Object { $_.CommandLine -match 'sebtype-setup-test' -or $_.ExecutablePath -match '\\(is-[^\\]+\.tmp|_iu[^\\]+)\\' } |
  ForEach-Object { Stop-Process -Id $_.ProcessId -Force -ErrorAction SilentlyContinue }
# the session first: an account deleted while its session runs leaves its profile loaded until a reboot
query.exe session 2>$null | ForEach-Object { if ("$_" -match '\ssebtype-test\s+(\d+)\s') { logoff.exe $Matches[1] } }
$app = 'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\{5C1E7A52-3D8B-4F7E-9E0B-7B3B5A1C7354}_is1'
if (Test-Path $app) { Start-Process -Wait "$env:ProgramFiles\SebType\unins000.exe" '/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART'; Start-Sleep 20 }
$w = Get-ItemProperty HKLM:\SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall\Weasel -ErrorAction SilentlyContinue
if ($w -and $w.PSObject.Properties['SebType']) { Get-Process Weasel* -ErrorAction SilentlyContinue | Stop-Process -Force; Start-Process -Wait ($w.UninstallString -replace '"') '/S'; Start-Sleep 10 }
$m = Get-ChildItem HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall | Where-Object { $_.GetValue('DisplayName') -eq 'Mozc' }
if ($m) { Get-Process mozc_* -ErrorAction SilentlyContinue | Stop-Process -Force; Start-Process -Wait msiexec.exe '/x', $m.PSChildName, '/qn', '/norestart' }
if ($u = Get-LocalUser sebtype-test -ErrorAction SilentlyContinue) {
    for ($i = 0; $i -lt 60 -and (Get-CimInstance Win32_UserProfile | Where-Object { $_.SID -eq $u.SID.Value -and $_.Loaded }); $i++) { Start-Sleep 2 }
    Get-CimInstance Win32_UserProfile | Where-Object SID -EQ $u.SID.Value | Remove-CimInstance
    Remove-LocalUser sebtype-test
}
if (-not (Test-Path $app)) { Remove-Item -Recurse -Force "$env:ProgramFiles\SebType" -ErrorAction SilentlyContinue }
# A process stopped above can hold a file in it for a moment yet (#665's run left the folder): tried again.
if (-not $kept) {
  foreach ($i in 1..10) { Remove-Item -Recurse -Force C:\sebtype-setup-test -ErrorAction SilentlyContinue; if (-not (Test-Path C:\sebtype-setup-test)) { break }; Start-Sleep 2 }
}
Remove-Item -Recurse -Force "$env:LOCALAPPDATA\SebType-setup-test" -ErrorAction SilentlyContinue
# tps's script files whose ssh failed after their copy (each removes itself once it runs)
Remove-Item -Force C:\Windows\Temp\sebtype-tps-*.ps1 -ErrorAction SilentlyContinue
if ((((Get-WinUserLanguageList) | ForEach-Object { "$($_.LanguageTag)=$($_.InputMethodTips -join ',')" }) -join '; ') -ne $adminLanguages) {
    $list = $null
    foreach ($e in $adminLanguages -split '; ') {
        $tag, $tips = $e -split '=', 2
        if ($list) { $list.Add($tag) } else { $list = New-WinUserLanguageList $tag }
        $l = $list[$list.Count - 1]; $l.InputMethodTips.Clear(); $tips -split ',' | Where-Object { $_ } | ForEach-Object { $l.InputMethodTips.Add($_) }
    }
    Set-WinUserLanguageList $list -Force -WarningAction SilentlyContinue
    "Administrator's languages put back: $adminLanguages"
}
EOF
}

# An empty or cut state would pass every check below, and leave the cleanup nothing to put back.
read_state "$out/before.txt" || { echo "BLOCKED preflight: TCSBackEnd's state could not be read in full (3 tries)"; exit 1; }
mark 'state before read'
grep -q '^installed: .' "$out/before.txt" && { echo "BLOCKED preflight: SebType, Weasel or Mozc is installed on TCSBackEnd already ($(grep '^installed:' "$out/before.txt"))"; exit 1; }
grep -q '^folders: .*True' "$out/before.txt" && { echo "BLOCKED preflight: a SebType or test folder, or a tps script in C:\\Windows\\Temp, exists on TCSBackEnd already ($(grep '^folders:' "$out/before.txt"))"; exit 1; }
grep -qE '^users: \S*\bsebtype-test\b' "$out/before.txt" && { echo "BLOCKED preflight: a sebtype-test user exists on TCSBackEnd already"; exit 1; }
grep -qE "^pending renames in SebType's folder: [1-9]" "$out/before.txt" && { echo "BLOCKED preflight: renames pending in C:\\Program Files\\SebType until a restart (Setup would ask for one)"; exit 1; }

reference=$repo/pc/windows/perf-reference/TCSBackEnd.tsv stale=
if [ "${ONLY:-}" = compare ]; then
  # What the stored references depend on: the Windows build and each one's registered text service's version.
  tps <<'EOF' > "$out/versions.txt"
$v = Get-ItemProperty 'HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion'
"$($v.ProductName) $($v.DisplayVersion) build $($v.CurrentBuild).$($v.UBR)"
foreach ($c in '{86598FB9-66A2-463E-B9C2-AEB906D477AD}', '{03B5835F-F03C-411B-9CE2-AA23E1171E36}') {
  $dll = (Get-ItemProperty "Registry::HKEY_CLASSES_ROOT\CLSID\$c\InprocServer32" -ErrorAction SilentlyContinue).'(default)'
  if ($dll -and (Test-Path $dll)) { "$(Split-Path -Leaf $dll) $((Get-Item $dll).VersionInfo.ProductVersion)" } else { 'not installed' }
}
EOF
  mapfile -t versions < "$out/versions.txt"
  # Unread, they would leave the stored numbers unchecked (or store an error as a version)
  [ "${#versions[@]}" = 3 ] || { echo "BLOCKED preflight: the Windows build and the references' versions not read ($(paste -sd' ' "$out/versions.txt"))"; exit 1; }
  stale=$("$tools_bin" compare-table stale "$reference" TCSBackEnd "${versions[@]}")
  [ "${PERF_REFERENCE:-}" = 1 ] && stale=${stale:-PERF_REFERENCE=1}
  if [ -n "$stale" ]; then
    reference_info="INFO compare-reference: stale (${stale//$'\n'/; }): Weixin IME and the Microsoft Japanese IME run too"
  else
    reference_info="INFO compare-reference: SebType against the stored references (${reference#"$repo/"})"
    [ -z "${COMPARE_IMES:-}" ] && compare_imes=sebtype-zh,sebtype-ja
  fi
  echo "$reference_info"
  imes_arg=" -CompareImes $compare_imes"
  timeout_min
  # A reference measured with uncommitted harness changes says so
  harness=$(git -C "$repo" rev-parse --short HEAD)$([ -z "$(git -C "$repo" status --porcelain -- pc/windows/setup tools/perf_reference.py)" ] || echo +changes)
fi

# shellcheck disable=SC2016
sed "s/ PERFRUN/${ONLY:+ -Only $ONLY}${SOAK_MIN:+ -SoakMinutes $SOAK_MIN}${imes_arg:-}${COMPARE_RUNS:+ -CompareRuns $COMPARE_RUNS}/" > "$out/run.ps1" <<'EOF'
$d = 'C:\sebtype-setup-test'
Start-Transcript "$d\run.log" | Out-Null
try {
    powershell.exe -NoProfile -ExecutionPolicy Bypass -File "$d\test.ps1" PERFRUN
    "test exit $LASTEXITCODE"
} catch { "wrapper error: $_" } finally {
    Stop-Transcript | Out-Null
    New-Item "$d\done" | Out-Null
}
EOF
echo 'New-Item -ItemType Directory C:\sebtype-setup-test, C:\sebtype-setup-test\old | Out-Null' | tps
if [ -n "$old" ] && ! again scp "${so[@]}" -q "$old" TCSBackEnd:C:/sebtype-setup-test/old/; then
  echo "FAIL prepare: copying the old setup to TCSBackEnd failed"; cleanup; exit 1
fi
if ! again scp "${so[@]}" -q "$here/test.ps1" "$here/test-not-ready.ps1" "$here/test-forget.ps1" "$here/test-learned-sync.ps1" "$here/test-private.ps1" "$here/test-update.ps1" "$here/test-update-user.ps1" ${update_test:+"$update_test"} ${sync_server:+"$sync_server"} "$here/TsfHost.cs" "$exe" "$out/run.ps1" \
  TCSBackEnd:C:/sebtype-setup-test/; then
  echo "FAIL prepare: copying the inputs to TCSBackEnd failed"; cleanup; exit 1
fi
mark 'inputs uploaded'
# test.ps1 in the Administrator session, elevated, through a one-off task (ssh runs outside it).
tps <<'EOF'
$a = New-ScheduledTaskAction -Execute powershell.exe -Argument '-NoProfile -ExecutionPolicy Bypass -File C:\sebtype-setup-test\run.ps1'
$p = New-ScheduledTaskPrincipal -UserId Administrator -LogonType Interactive -RunLevel Highest
Register-ScheduledTask SebType-setup-test -Action $a -Principal $p -Force | Out-Null
Start-ScheduledTask SebType-setup-test
EOF

# The test user's session, once test.ps1 has made the user and written its logon.
tunnel= rdp=
end=$((SECONDS + 600))  # each tps can take minutes on a slow route: bounded by time too
for i in $(seq 1 60); do
  [ "$SECONDS" -lt "$end" ] || break
  logon=$(echo 'Get-Content "$env:LOCALAPPDATA\SebType-setup-test\rdp-logon.txt" -ErrorAction SilentlyContinue' | tps | tr -d '\r')
  [ -n "$logon" ] && break
  [ "$(echo 'Test-Path C:\sebtype-setup-test\done' | tps | tr -d '\r')" = True ] && break
  sleep 5
done
mark 'test user logon read'
if [ -n "${logon:-}" ]; then
  # Remote Desktop one way; the other way, the typing checks reach rdp-keys.py, which types into FreeRDP
  # on gamescope's display, so the keys reach Windows as a keyboard's scancodes.
  # Retried: a forward can fail for a few seconds, e.g. while the last run's sshd still holds the port.
  tunnel_start() {
    local try i
    for try in 1 2 3 4 5; do
      ssh "${so[@]}" -N -o ExitOnForwardFailure=yes -L 13389:127.0.0.1:3389 -R 127.0.0.1:47812:127.0.0.1:47812 TCSBackEnd 2>>"$out/tunnel.log" & tunnel=$!
      for i in $(seq 1 20); do ss -ltn | grep -q '127.0.0.1:13389 ' && break; kill -0 "$tunnel" 2>/dev/null || break; sleep 0.5; done
      sleep 2  # the remote forward is set up after the local one
      kill -0 "$tunnel" 2>/dev/null && ss -ltn | grep -q '127.0.0.1:13389 ' && return
      kill "$tunnel" 2>/dev/null; tunnel=; sleep 5
    done
    return 1
  }
  tunnel_start
  # The password is this run's own, for a user test.ps1 removes when it ends. /timeout: the test user's first
  # logon may take longer than FreeRDP's 9 s wait for the session's activation (#694's runs, from 1 December).
  rdp_start() {
    rdp_tries=$((${rdp_tries:-0} + 1))
    gamescope --backend headless -W 1280 -H 800 -- bash -c '"$1" rdp-keys 47812 >"$2" 2>&1 & shift 2; exec xfreerdp "$@"' \
      _ "$tools_bin" "$out/rdp-keys.log" /v:127.0.0.1:13389 /u:"$(sed -n 1p <<<"$logon")" \
      /p:"$(sed -n 2p <<<"$logon")" /cert:ignore /timeout:60000 /size:1280x800 /scale-desktop:"${SCALE:-100}" /audio-mode:none -clipboard \
      >>"$out/freerdp.log" 2>&1 & rdp=$!
  }
  rdp_start
fi
mark 'Remote Desktop started'
finished=
deadline=$(( $(date +%s) + minutes * 60 ))
while [ "$(date +%s)" -lt "$deadline" ]; do
  [ "$(echo 'Test-Path C:\sebtype-setup-test\done' | tps | tr -d '\r')" = True ] && { finished=1; break; }
  # FreeRDP gone before the test is done (its connection failed or dropped, as on a VPN gap): connected again,
  # up to 3 times, with its keys server. Without it the test user never logs on and test.ps1 waits 50 minutes.
  if [ -n "$rdp" ] && ! kill -0 "$rdp" 2>/dev/null && [ "$rdp_tries" -lt 4 ]; then
    pkill -f "$tools_bin rdp-keys 47812"
    for i in $(seq 1 25); do pgrep -f "$tools_bin rdp-keys 47812" >/dev/null || break; sleep 0.2; done  # its port is bound again
    # A VPN gap of over 2 minutes ends the tunnel too (ServerAlive): FreeRDP would find only a dead port.
    kill -0 "$tunnel" 2>/dev/null || { mark 'tunnel ended: started again'; tunnel_start; }
    mark "Remote Desktop ended: started again (try $((rdp_tries + 1)))"
    rdp_start
  fi
  sleep 5
done
[ -n "$rdp" ] && { pkill -f "$tools_bin rdp-keys 47812"; pkill -P "$rdp" 2>/dev/null; kill "$rdp" 2>/dev/null; }
[ -n "$tunnel" ] && kill "$tunnel" 2>/dev/null

mark 'test.ps1 done'
mkdir -p "$out/logs"
# One file: scp pays a round trip per file, which made 60 files take a minute.
echo 'tar -cf C:\sebtype-setup-test\logs.tar -C C:\sebtype-setup-test\out . -C C:\sebtype-setup-test run.log' | tps >/dev/null
if again scp "${so[@]}" -q TCSBackEnd:C:/sebtype-setup-test/logs.tar "$out/" >/dev/null 2>&1 && tar -xf "$out/logs.tar" -C "$out/logs"; then
  rm "$out/logs.tar"
else
  kept=1; echo 'FAIL logs: fetching logs.tar failed, so the run folder stays on TCSBackEnd: C:\sebtype-setup-test (the next run is blocked until it is removed)'
fi
[ -z "$finished" ] && echo "FAIL test-run: test.ps1 didn't finish in $minutes minutes (logs: $out/logs)"
for png in "$out"/logs/73-*.png "$out"/logs/117-*.png "$out"/logs/162-*.png "$out"/logs/205-*.png; do
  [ -e "$png" ] && magick "$png" -resize '1000x1000>' "$TASK_OUT/$(basename "$png")"
done
if [ -d "$out/logs/275" ]; then
  screens=$TASK_OUT/screens/windows-${SCALE:-100}-$stamp
  mkdir -p "$screens"
  cp "$out"/logs/275/*.png "$out/logs/275/not-ready-results.txt" "$screens/" 2>/dev/null
fi
# A check's line is in the driver's own file (the test user's side) and copied into setup-results.txt when it
# ends: a run cut short by the driver's time limit never copies them, so its file is read too, once each.
for f in setup-results driver-results; do
  iconv -f UTF-8 "$out/logs/$f.txt" 2>/dev/null | sed 's/^\xef\xbb\xbf//'
done | grep -aE '^(PASS|FAIL|SKIP|BLOCKED|INFO) ' | awk '!seen[$0]++' | tee "$out/results.txt"
[ -s "$out/results.txt" ] || echo "FAIL results: test.ps1 wrote no results (logs: $out/logs)"
if [ "${ONLY:-}" = compare ]; then
  # Its exit says only whether a row is worse, which its FAIL lines say too; no table at all is a FAIL of its own.
  # A stale reference is compared with this run's reference runs, and stored from them.
  measured=(); [ -n "$stale" ] && measured=(measured TCSBackEnd "${versions[@]}" "$harness" "COMPARE_RUNS=${COMPARE_RUNS:-5}")
  echo "$reference_info" >> "$out/results.txt"  # shown at the start already
  { "$tools_bin" compare-table "$out/logs" "$out/compare.md" "$reference" "${measured[@]}" || [ -s "$out/compare.md" ] ||
    echo "FAIL compare-table: sebtype-tools compare-table wrote no table (logs: $out/logs)"; } | tee -a "$out/results.txt"
  cp "$out/compare.md" "$TASK_OUT/compare-windows-$stamp.md" 2>/dev/null
fi
mark 'logs fetched'
cleanup > "$out/cleanup.txt"
mark 'cleaned up'
read_state "$out/after.txt" || echo "FAIL state-after: TCSBackEnd's state could not be read in full"
mark 'state after read'
if diff <(grep -v '^tasks' "$out/before.txt") <(grep -v '^tasks' "$out/after.txt") > "$out/state.diff"; then
  echo "PASS tcsbackend-as-found"
else
  echo "FAIL tcsbackend-as-found: see $out/state.diff"
fi
[ -n "$finished" ] && [ -s "$out/results.txt" ] && ! grep -aqE '^(FAIL|SKIP|BLOCKED) ' "$out/results.txt" && [ ! -s "$out/state.diff" ]

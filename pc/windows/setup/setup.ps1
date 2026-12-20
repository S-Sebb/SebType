<#
SebType's Windows setup steps (#73), run by SebType's installer (sebtype.iss), which installs this file
in SebType's folder. Why each step exists: pc/windows/README.md.

  setup.ps1 -Machine -Languages en,zh,ja        # elevated: replaces the Weasel and Mozc SebType had before
  setup.ps1 -User -Save                         # as the user, first
  setup.ps1 -User -Languages en,zh,ja           # as the user: settings
  setup.ps1 -Machine -Undo / -User -Undo        # uninstall

-Languages lists SebType's languages to set up: en (the US layout first), zh (SebType's 中文: Pinyin and
Wubi 86) and ja (SebType's 日本語: Kana-Kanji). Both are profiles of SebType's text service (windows/, #190),
which Setup installs and registers next to this file with its server. A language set up before and left out now is removed as at
uninstall, its learned words deleted. Safe to rerun: an upgrade reruns both with the new files and keeps
learned words. -User saves how the account was before its first run (%LOCALAPPDATA%\SebType\setup.json
and backup\), and -User -Undo puts that back. -User logs to %LOCALAPPDATA%\SebType\setup.log; -Machine
to -Log.
Saved as UTF-8 with a BOM: Windows PowerShell 5.1 reads a file without one in the ANSI code page.
#>
param(
  [switch]$Machine,
  [switch]$User,
  [string]$Languages = '',
  [switch]$Undo,
  [switch]$Save,
  [string]$RimeData = '',
  [string]$Log
)
# Windows PowerShell 5.1, which every Windows has: PowerShell 7's language list cmdlets fail on some
# Windows versions (PowerShell issue #14102, seen on Server 2022).
$ErrorActionPreference = 'Stop'
# Started from PowerShell 7, Windows PowerShell inherits its PSModulePath, and finds PowerShell 7's
# modules (Microsoft.PowerShell.Utility's Get-FileHash) before its own, which it can't load (#299).
$env:PSModulePath = [Environment]::GetEnvironmentVariable('PSModulePath', 'Machine')
Set-StrictMode -Version Latest
$want = @(if (-not $Undo) { $Languages -split '[, ]+' | Where-Object { $_ } })
if ($want | Where-Object { $_ -notin 'en', 'zh', 'ja' }) { throw "-Languages takes en, zh and ja, not '$Languages'" }

# SebType's text services: English passthrough, 中文, and 日本語 profiles (windows/src/tip/tip.h).
$Clsid = '{D4E5C593-4F73-475F-936C-0E29A6FE7A02}'
$EnClsid = '{5F3A9C1E-2B74-4D8A-9E61-7C4B8A1D3E05}'
$EnProfile = '{9C6E4D12-7A3B-4E8F-B251-3D8C6F9E1A42}'
$ZhProfile = '{8AA7DDAC-A4B8-4437-9C0B-8698879EC987}'
$JaProfile = '{B148FB02-C235-45D6-996C-672C783ECD48}'
$EnTip = "0409:$EnClsid$EnProfile"
$ZhTip = "0804:$Clsid$ZhProfile"
$JaTip = "0411:$Clsid$JaProfile"
# What SebType installed before #190: Weasel's TSF ids (WeaselTSF/Globals.cpp) for Simplified Chinese, and
# Mozc's OSS text service and profile.
$WeaselClsid = '{A3F4CDED-B1E9-41EE-9CA6-7B4D0DE6CB0A}'
$WeaselTip = "0804:${WeaselClsid}{3D02CAB6-2B8E-4781-BA20-1C9267529467}"
$MozcClsid = '{10A67BC8-22FA-4A59-90DC-2546652C56BF}'
$MozcProfile = '{186F700C-71CF-43FE-A00E-AACB1D9E6D3D}'
$MozcTip = "0411:$MozcClsid$MozcProfile"
$UsTip = '0409:00000409'
$Tags = @{ en = 'en-US'; zh = 'zh-Hans-CN'; ja = 'ja' }
$WeaselUninstall = 'HKLM:\SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall\Weasel'  # Weasel's installer is 32-bit
$MachineKey = 'HKLM:\SOFTWARE\SebType'

function Get-RegValue([string]$key, [string]$name) {
  $item = Get-Item $key -ErrorAction SilentlyContinue
  if ($item) { $item.GetValue($name) }
}
# The installed Weasel: its folder, version and SebType build mark (null when not installed).
function Get-Weasel {
  $root = Get-RegValue 'HKLM:\SOFTWARE\WOW6432Node\Rime\Weasel' WeaselRoot
  $uninst = Get-ItemProperty $WeaselUninstall -ErrorAction SilentlyContinue
  if (-not $root -or -not $uninst) { return $null }
  [pscustomobject]@{
    Root = $root
    Version = $uninst.DisplayVersion
    SebType = Get-RegValue $WeaselUninstall SebType
    Uninstaller = ($uninst.UninstallString -replace '"', '')
  }
}
function Get-MozcProduct {  # the OSS Mozc MSI's product code, if installed
  $key = Get-ChildItem 'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall' |
    Where-Object { $_.GetValue('DisplayName') -eq 'Mozc' } | Select-Object -First 1
  if ($key) { $key.PSChildName }
}
$Server = Join-Path $PSScriptRoot 'sebtype-server.exe'
# This session's SebType server: /quit saves the learned words and releases mapped dictionaries.
function Get-Server { Get-Process sebtype-server -ErrorAction SilentlyContinue | Where-Object SessionId -EQ (Get-Process -Id $PID).SessionId }
function Stop-Server {
  if (Get-Server) {
    (Start-Process -PassThru -FilePath $Server -ArgumentList '/quit').WaitForExit()
    Get-Server | Wait-Process -Timeout 10 -ErrorAction SilentlyContinue
    Get-Server | Stop-Process -Force -ErrorAction SilentlyContinue
    Get-Server | Wait-Process -Timeout 5 -ErrorAction SilentlyContinue  # until it lets go of its mapped files
  }
}
# Mozc's server holds its files (SebType's from before #233, next to this file, or the Mozc SebType had
# before); without admin, only this user's own stop.
function Stop-Mozc {
  Get-Process mozc_* -ErrorAction SilentlyContinue | Where-Object { $_.Path -like '*\Mozc\*' -or $_.Path -like "$PSScriptRoot\*" } |
    Stop-Process -Force -ErrorAction SilentlyContinue
}


# ===================================================================================== the machine
if ($Machine) {
  if ($Log) { Start-Transcript -Append $Log | Out-Null }
  if (-not (Test-Path $MachineKey)) { New-Item $MachineKey | Out-Null }  # -Force would wipe an existing key's values
  # SebType's text service (registered by Setup) replaces the Weasel and Mozc SebType installed before
  # #190. Their learned words stay in the folders the text service uses.
  $w = Get-Weasel
  if ($w -and $w.SebType) {
    Write-Output "removing SebType's Weasel $($w.SebType)"
    Stop-Process -Name WeaselServer -Force -ErrorAction SilentlyContinue
    # -Wait here: the uninstaller reruns itself from %TEMP%, and -Wait waits for that copy too.
    Start-Process -Wait -FilePath $w.Uninstaller -ArgumentList '/S'
    for ($t = 0; (Test-Path $WeaselUninstall) -and $t -lt 60; $t++) { Start-Sleep 1 }
    if (Test-Path $WeaselUninstall) { throw "Weasel's uninstaller didn't remove Weasel" }
    # It leaves its text service's COM class, TSF categories and the empty Rime folder.
    Remove-Item "HKLM:\SOFTWARE\Classes\CLSID\$WeaselClsid", "HKLM:\SOFTWARE\Microsoft\CTF\TIP\$WeaselClsid", 'HKLM:\SOFTWARE\WOW6432Node\Rime' -Recurse -ErrorAction SilentlyContinue
    Get-Item (Split-Path $w.Root) -ErrorAction SilentlyContinue | Where-Object { -not (Get-ChildItem $_.FullName -Force) } | Remove-Item
  }
  $product = Get-MozcProduct
  $installed = Get-RegValue $MachineKey Mozc
  if ($product -and $installed) {
    Write-Output "removing Mozc $installed"
    Stop-Mozc
    msiexec /x $product /qn /norestart | Out-Null
    if (Get-MozcProduct) { throw 'Mozc is still installed' }
    Remove-ItemProperty $MachineKey Mozc
  }
  if ($Undo) { Remove-Item $MachineKey -Recurse }
  Write-Output "machine: done ($(if ($Undo) { 'removed' } else { $want -join ',' }))"
  exit 0
}
if (-not $User) { throw 'say -Machine or -User' }


# ======================================================================================== the user
$RimeUser = Join-Path $env:APPDATA 'Rime'
$ZhUser = Join-Path $env:APPDATA 'SebType\chinese'
$JaUser = Join-Path $env:APPDATA 'SebType\japanese'
$MozcUser = Join-Path $env:USERPROFILE 'AppData\LocalLow\Mozc'
$MozcLocal = Join-Path $env:LOCALAPPDATA 'Mozc'
$StateDir = Join-Path $env:LOCALAPPDATA 'SebType'
$StateFile = Join-Path $StateDir 'setup.json'
$ToggleKey = 'HKCU:\Keyboard Layout\Toggle'
$ToggleNames = 'Hotkey', 'Language Hotkey', 'Layout Hotkey'
New-Item -ItemType Directory -Force $StateDir | Out-Null
$UserLog = Join-Path $StateDir 'setup.log'
Start-Transcript -Append $UserLog | Out-Null
$warned = $false
# After an undo nothing of SebType's stays: its log and folders go too, unless something else is in them,
# or the log holds a warning about what may be left.
function Remove-UserFolder {
  Stop-Transcript | Out-Null
  if (-not $warned) { Remove-Item $UserLog }
  Remove-Item (Join-Path $StateDir 'rime-data') -Recurse -Force -ErrorAction SilentlyContinue  # a killed run's unpack
  foreach ($dir in (Join-Path $StateDir 'backup'), $StateDir) {
    Get-Item $dir -ErrorAction SilentlyContinue | Where-Object { -not (Get-ChildItem $_.FullName -Force) } | Remove-Item
  }
}

# Get-WinUserLanguageList writes its list as one object, which the pipeline doesn't always unroll.
function Get-Languages {
  $list = Get-WinUserLanguageList
  @(for ($i = 0; $i -lt $list.Count; $i++) { [pscustomobject]@{ Tag = $list[$i].LanguageTag; Tips = @($list[$i].InputMethodTips) } })
}
function Set-Languages($languages) {
  $list = New-WinUserLanguageList $languages[0].Tag
  $list.Clear()
  foreach ($l in $languages) {
    $lang = New-Object Microsoft.InternationalSettings.Commands.WinUserLanguage $l.Tag
    $lang.InputMethodTips.Clear()
    foreach ($tip in $l.Tips) { $lang.InputMethodTips.Add($tip) }
    $list.Add($lang)
  }
  Set-WinUserLanguageList $list -Force -WarningAction SilentlyContinue
}
function Format-Languages($languages) { ($languages | ForEach-Object { "$($_.Tag)[$($_.Tips -join ',')]" }) -join ' ' }
# A missing key is no error (a new user has no hotkeys). reg.exe prints its result on stderr, which 5.1
# turns into a terminating error under Stop (2>$null doesn't stop that), so it runs in a Continue scope.
function Export-Key($key, $file) {
  & { $ErrorActionPreference = 'Continue'; reg.exe export $key $file /y 2>&1 | Out-Null }
  if ($LASTEXITCODE) { $null } else { $file }
}
function Import-Key($file) { & { $ErrorActionPreference = 'Continue'; reg.exe import $file 2>&1 | Out-Null } }
Add-Type -Namespace SebType -Name User32 -MemberDefinition @'
[DllImport("user32.dll")] public static extern bool SystemParametersInfo(uint a, uint b, System.IntPtr c, uint d);
[DllImport("advapi32.dll", CharSet = CharSet.Unicode)] public static extern bool CredDeleteW(string target, uint type, uint flags);
'@
function Update-ToggleKeys { [void][SebType.User32]::SystemParametersInfo(0x5B, 0, [IntPtr]::Zero, 0) } # SPI_SETLANGTOGGLE

# How the account was before SebType's first run, so -Undo can put it back. Written before anything changes.
if (Test-Path $StateFile) {
  $state = Get-Content $StateFile -Raw -Encoding utf8 | ConvertFrom-Json
} elseif ($Undo) {
  Write-Output 'user: nothing to undo'; Remove-UserFolder; exit 0
} else {
  $backup = Join-Path $StateDir "backup\$(Get-Date -Format yyyyMMdd-HHmmss)"
  New-Item -ItemType Directory -Force $backup | Out-Null
  $default = Get-WinDefaultInputMethodOverride
  $state = [pscustomobject][ordered]@{
    Backup = $backup
    Chosen = @()  # the languages SebType set up last time
    # Without SebType's own input methods: Windows adds a newly registered text service to every
    # logged-on user's list, so the machine step has put them there already.
    Languages = @(Get-Languages | ForEach-Object { $_.Tips = @($_.Tips | Where-Object { $_ -notin $EnTip, $ZhTip, $JaTip, $WeaselTip, $MozcTip }); $_ } | Where-Object { $_.Tips })
    DefaultInputMethod = if ($default) { $default.InputMethodTip } else { $null }
    LegacySwitchingMode = (Get-WinLanguageBarOption).IsLegacySwitchingMode
    Toggle = [pscustomobject]@{}
    # Windows prunes this user's text service settings (HKCU ...\CTF\TIP) when the language list changes.
    RegBackups = @(@((Export-Key 'HKCU\Control Panel\Input Method\Hot Keys' "$backup\hotkeys.reg"),
        (Export-Key 'HKCU\Software\Microsoft\CTF\TIP' "$backup\tip.reg")) | Where-Object { $_ })
    # The text services the account had settings for, without SebType's (see Languages).
    # A new account may have none yet (seen in #271's test user).
    TipKeys = @(Get-ChildItem 'HKCU:\Software\Microsoft\CTF\TIP' -ErrorAction SilentlyContinue | ForEach-Object PSChildName | Where-Object { $_ -notin $Clsid, $EnClsid, $WeaselClsid, $MozcClsid })
  }
  foreach ($name in $ToggleNames) { $state.Toggle | Add-Member $name (Get-RegValue $ToggleKey $name) }
}
function Save-State { $state | ConvertTo-Json -Depth 5 | Set-Content $StateFile -Encoding utf8 }
Save-State
# -Save, before the machine step: removing the Weasel and Mozc SebType had before changes the account's
# settings, which would otherwise look like the account's own from before SebType.
if ($Save) { Write-Output 'user: saved how the account is before SebType'; Stop-Transcript | Out-Null; exit 0 }
$removed = @($state.Chosen | Where-Object { $_ -notin $want })

# Sync (#180): if sync was ever on, this account's learned words and dictionary go to the server first,
# before the steps below delete them (Decisions #2, #73). The Configurator's sync does it, with the
# login from Credential Manager. The server's copy is never deleted here; the Configurator's own button
# does that. When that sync fails (offline, say), the words it couldn't send aren't deleted but moved to
# $Unsynced (#271), and come back when their language is set up again; Setup's message says where (exit 2).
$SyncFile = Join-Path $StateDir 'sync.json'
$Unsynced = Join-Path $StateDir 'unsynced'
$hasSync = Test-Path $SyncFile
$unsent = $kept = $false
if ($removed -and $hasSync) {
  $p = Start-Process -Wait -PassThru (Join-Path $PSScriptRoot 'sebtype-configurator.exe') '--sync-before-removal'
  $unsent = $p.ExitCode -ne 0
  Write-Output "user: $(if ($unsent) { 'sync failed' } else { 'synced' }) before learned words are deleted (exit $($p.ExitCode))"
}
# Removes a language's learned words, or keeps them in $Unsynced when the sync couldn't send them.
# Surfaces move/remove failures cleanly instead of silently swallowing errors.
function Remove-Words([string]$dir, [string]$name, [bool]$keep = $unsent) {
  if (-not (Test-Path $dir)) { return 'deleted' }
  if (-not $keep) {
    Remove-Item $dir -Recurse -Force
    return 'deleted'
  }
  New-Item -ItemType Directory -Force $Unsynced | Out-Null
  $target = Join-Path $Unsynced $name
  if (Test-Path $target) { Remove-Item $target -Recurse -Force }
  Move-Item $dir $target
  $script:kept = $true
  "kept in $target, not synced"
}
# Words kept that way come back when their language is set up again (including legacy Rime/Mozc unsynced backups).
foreach ($l in @(@('zh', $ZhUser, 'Chinese'), @('zh', $RimeUser, 'Rime'), @('ja', $JaUser, 'Japanese'), @('ja', $MozcUser, 'Mozc'))) {
  $from = Join-Path $Unsynced $l[2]
  if ($l[0] -in $want -and (Test-Path $from)) {
    Stop-Server
    if ($l[0] -eq 'ja') { Stop-Mozc }
    New-Item -ItemType Directory -Force $l[1] | Out-Null
    Get-ChildItem $from -Force | ForEach-Object {
      Remove-Item (Join-Path $l[1] $_.Name) -Recurse -Force -ErrorAction SilentlyContinue
      Move-Item $_.FullName $l[1]
    }
    Remove-Item $from
    Write-Output "user: learned words back from $from"
  }
}
Get-Item $Unsynced -ErrorAction SilentlyContinue | Where-Object { -not (Get-ChildItem $_.FullName -Force) } | Remove-Item

# Chinese: SebType's own zero-GPL Pinyin (zh.dict) and Wubi 86 (wb86.dict) engines (#564, #738), installed
# beside sebtype-server.exe with no Rime deployment step. Existing %APPDATA%\Rime user data is migrated once
# into %APPDATA%\SebType\chinese via /deploy.
$redeploy = $false
if ('zh' -in $want) {
  if (-not (Test-Path $Server)) { throw "SebType's text service isn't installed next to setup.ps1" }
  foreach ($dict in 'zh.dict', 'wb86.dict') {
    if (-not (Test-Path (Join-Path $PSScriptRoot $dict))) { throw "$dict isn't installed next to setup.ps1" }
  }
  New-Item -ItemType Directory -Force $ZhUser | Out-Null
  if ((Test-Path $RimeUser) -and -not (Test-Path (Join-Path $ZhUser 'zh_migrated.stamp')) -and -not (Test-Path (Join-Path $ZhUser '.rime-migrated'))) {
    $redeploy = $true
  }
}

# Japanese: SebType's own zero-GPL KanaKanjiEngine (ja.dict + japanese.sblm, #565), installed beside
# sebtype-server.exe with no Mozc DLL or keymap patch. Existing legacy Mozc user data
# (%USERPROFILE%\AppData\LocalLow\Mozc or %LOCALAPPDATA%\Mozc) is migrated once into
# %APPDATA%\SebType\japanese via /deploy.
if ('ja' -in $want) {
  if (-not (Test-Path $Server)) { throw "SebType's text service isn't installed next to setup.ps1" }
  foreach ($asset in 'ja.dict', 'japanese.sblm') {
    if (-not (Test-Path (Join-Path $PSScriptRoot $asset))) { throw "$asset isn't installed next to setup.ps1" }
  }
  New-Item -ItemType Directory -Force $JaUser | Out-Null
  if (((Test-Path $MozcUser) -or (Test-Path $MozcLocal)) -and -not (Test-Path (Join-Path $JaUser 'ja_migrated.stamp')) -and -not (Test-Path (Join-Path $JaUser '.mozc-migrated'))) {
    $redeploy = $true
  }
}

# The language list: SebType's languages first, EN (US layout first) → 中 (SebType's 中文 only) → 日
# (SebType's 日本語 only), which Win+Space cycles in this order; then the list from before SebType without them, then any
# language added since. -Undo puts the list from before back.
$now = Get-Languages
$sebtype = @($want | ForEach-Object { $Tags[$_] })
$en = $now | Where-Object Tag -EQ 'en-US'
$entry = @{
  en = [pscustomobject]@{ Tag = 'en-US'; Tips = @($EnTip) + @(if ($en) { $en.Tips | Where-Object { $_ -notin $EnTip, $UsTip } }) }
  zh = [pscustomobject]@{ Tag = 'zh-Hans-CN'; Tips = @($ZhTip) }
  ja = [pscustomobject]@{ Tag = 'ja'; Tips = @($JaTip) }
}
$list = @(foreach ($l in 'en', 'zh', 'ja') { if ($l -in $want) { $entry[$l] } }) +
  @($state.Languages | Where-Object { $_.Tag -notin $sebtype }) +
  @($now | Where-Object { $_.Tag -notin $sebtype -and $_.Tag -notin @($state.Languages.Tag) -and $_.Tag -notin $Tags.Values })
if ((Format-Languages $now) -ne (Format-Languages $list)) {
  Write-Output "user: input methods $(Format-Languages $list) (were $(Format-Languages $now))"
  Set-Languages $list
}
# Windows adds a new text service's profile for this user disabled, and a disabled one gets no keys and
# no tray icon (seen with Mozc on Server 2022).
foreach ($p in @(if ('en' -in $want) { "$EnClsid\LanguageProfile\0x00000409\$EnProfile" }) +
               @(if ('zh' -in $want) { "$Clsid\LanguageProfile\0x00000804\$ZhProfile" }) +
               @(if ('ja' -in $want) { "$Clsid\LanguageProfile\0x00000411\$JaProfile" })) {
  $profileKey = "HKCU:\Software\Microsoft\CTF\TIP\$p"
  New-Item -Force $profileKey | Out-Null
  Set-ItemProperty $profileKey Enable 1 -Type DWord
}
# The settings Windows kept for the Weasel and Mozc SebType had before, which the machine step removed.
Remove-Item "HKCU:\Software\Microsoft\CTF\TIP\$WeaselClsid", "HKCU:\Software\Microsoft\CTF\TIP\$MozcClsid" -Recurse -ErrorAction SilentlyContinue
# Windows can take a while to apply a language list right after another change (over 10 s for a new
# account's first one, on TCSBackEnd).
for ($i = 0; $i -lt 120 -and (Format-Languages (Get-Languages)) -ne (Format-Languages $list); $i++) { Start-Sleep -Milliseconds 500 }
if ($i -eq 120) { throw "Windows didn't take the input methods $(Format-Languages $list)" }

if ('en' -in $removed) {
  $curDefault = Get-WinDefaultInputMethodOverride
  if ($curDefault -and $curDefault.InputMethodTip -eq $EnTip) {
    if ($state.DefaultInputMethod) { Set-WinDefaultInputMethodOverride -InputTip $state.DefaultInputMethod }
    else { Remove-ItemProperty 'HKCU:\Control Panel\International\User Profile' InputMethodOverride -ErrorAction SilentlyContinue }
  }
  Remove-Item "HKCU:\Software\Microsoft\CTF\TIP\$EnClsid\LanguageProfile\0x00000409" -Recurse -ErrorAction SilentlyContinue
  Write-Output 'user: English removed'
}
# Chinese gone: its learned words with it; if upgrading from pre-#564 SebType, preserve/remove the live
# Rime folder through Remove-Words before restoring any pre-SebType RimeBackup (so unsynced legacy words
# are never lost when sync fails, and re-adding Chinese does not resurrect deleted words).
# After the list above: until then apps' text service would start the server again.
if ('zh' -in $removed) {
  Stop-Server
  $words = Remove-Words $ZhUser 'Chinese'
  if ($state.PSObject.Properties['RimeBackup'] -and $state.RimeBackup) {
    $rimeWords = Remove-Words $RimeUser 'Rime'
    if ($rimeWords -ne 'deleted') { $words = "$words; legacy Rime $rimeWords" }
    Copy-Item $state.RimeBackup $RimeUser -Recurse
  } elseif (Test-Path (Join-Path $RimeUser 'sebtype-data.txt')) {
    $rimeWords = Remove-Words $RimeUser 'Rime'
    if ($rimeWords -ne 'deleted') { $words = "$words; legacy Rime $rimeWords" }
  }
  Remove-Item "HKCU:\Software\Microsoft\CTF\TIP\$Clsid\LanguageProfile\0x00000804", "HKCU:\Software\Microsoft\CTF\TIP\$WeaselClsid" -Recurse -ErrorAction SilentlyContinue
  if ($state.PSObject.Properties['RimeSettingsExisted'] -and -not $state.RimeSettingsExisted) {
    Remove-Item 'HKCU:\Software\Rime' -Recurse -ErrorAction SilentlyContinue
  }
  Write-Output "user: Chinese removed, its learned words $words"
}
if ('ja' -in $removed) {
  Stop-Server
  Stop-Mozc
  $words = Remove-Words $JaUser 'Japanese'
  if ($state.PSObject.Properties['MozcBackup']) {
    if ($state.MozcBackup) {
      $mozcWords = Remove-Words $MozcUser 'Mozc'
      if ($mozcWords -ne 'deleted') { $words = "$words; legacy Mozc $mozcWords" }
      Copy-Item $state.MozcBackup $MozcUser -Recurse
    } elseif (Test-Path $MozcUser) {
      $mozcWords = Remove-Words $MozcUser 'Mozc'
      if ($mozcWords -ne 'deleted') { $words = "$words; legacy Mozc $mozcWords" }
    }
  }
  Remove-Item "HKCU:\Software\Microsoft\CTF\TIP\$Clsid\LanguageProfile\0x00000411", "HKCU:\Software\Microsoft\CTF\TIP\$MozcClsid" -Recurse -ErrorAction SilentlyContinue
  Write-Output "user: Japanese removed, its learned words $words"
}

if (-not $Undo) {
  # If the account had an explicit default input method override pointing at the removed US layout,
  # migrate it to SebType's English profile so new windows use SebType's English icon too (#846).
  if ('en' -in $want) {
    $curDefault = Get-WinDefaultInputMethodOverride
    if ($curDefault -and $curDefault.InputMethodTip -eq $UsTip) {
      Set-WinDefaultInputMethodOverride -InputTip $EnTip
      Write-Output "user: default input method override updated to $EnTip"
    }
  }
  # Win+Space is the only language switch: no Alt+Shift / Ctrl+Shift switch keys (3 = none). Each app
  # window keeps its own input method, and a new one starts with the first in the list, the home language
  # (#665): a game started while another app types 中文 gets English keys.
  if ($ToggleNames | Where-Object { "$(Get-RegValue $ToggleKey $_)" -ne '3' }) {
    Write-Output 'user: Alt+Shift and Ctrl+Shift switch keys off'
    New-Item $ToggleKey -Force | Out-Null
    foreach ($name in $ToggleNames) { Set-ItemProperty $ToggleKey $name '3' }
    Update-ToggleKeys
  }
  $bar = Get-WinLanguageBarOption
  if (-not $bar.IsLegacySwitchingMode) { Set-WinLanguageBarOption -UseLegacySwitchMode:$true -UseLegacyLanguageBar:$bar.IsLegacyLanguageBar }

  # Learning off from before #374 hid what was learned (rime-ice's enable_user_dict, Mozc's NO_HISTORY): the
  # Configurator moves it to sebtype.conf, which keeps using it, before the engines next start.
  $p = Start-Process -Wait -PassThru (Join-Path $PSScriptRoot 'sebtype-configurator.exe') '--migrate'
  Write-Output "user: learning settings $(if ($p.ExitCode) { "not migrated (exit $($p.ExitCode)), the Configurator tries again when it starts" } else { 'current' })"
  # The daily update check (#422): the Configurator's --check-updates as this user while they are logged
  # on, which its toast needs; a day missed runs at the next chance. A newer release shows a toast; the
  # Configurator's "Check for updates automatically" turns it off. Registered with schtasks /xml rather
  # than Register-ScheduledTask so it works without elevation (just like SebType sync in windows.rs).
  $taskXml = Join-Path $env:TEMP "sebtype-update-task-$PID.xml"
  $exe = [Security.SecurityElement]::Escape((Join-Path $PSScriptRoot 'sebtype-configurator.exe'))
  $who = [Security.SecurityElement]::Escape("$env:USERDOMAIN\$env:USERNAME")
  $xml = @"
<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <Triggers>
    <CalendarTrigger>
      <StartBoundary>2026-01-01T12:00:00</StartBoundary>
      <RandomDelay>PT1H</RandomDelay>
      <ScheduleByDay><DaysInterval>1</DaysInterval></ScheduleByDay>
    </CalendarTrigger>
  </Triggers>
  <Principals>
    <Principal id="Author"><UserId>$who</UserId><LogonType>InteractiveToken</LogonType><RunLevel>LeastPrivilege</RunLevel></Principal>
  </Principals>
  <Settings>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <StartWhenAvailable>true</StartWhenAvailable>
    <ExecutionTimeLimit>PT1H</ExecutionTimeLimit>
  </Settings>
  <Actions Context="Author">
    <Exec><Command>$exe</Command><Arguments>--check-updates</Arguments></Exec>
  </Actions>
</Task>
"@
  [IO.File]::WriteAllText($taskXml, $xml, [Text.Encoding]::Unicode)
  try {
    $out = & { $ErrorActionPreference = 'Continue'; schtasks.exe /create /tn 'SebType update check' /xml $taskXml /f 2>&1 }
    if ($LASTEXITCODE) { throw "scheduling 'SebType update check' failed ($LASTEXITCODE): $($out -join ' ')" }
  } finally { Remove-Item $taskXml -ErrorAction SilentlyContinue }
  Write-Output 'user: daily update check scheduled'
  # Migrate legacy %APPDATA%\Rime and %USERPROFILE%\AppData\LocalLow\Mozc user data into
  # %APPDATA%\SebType\{chinese,japanese} once (runs in this user's server or locally when none runs).
  # Setup starts no server (from an elevated Setup it would be out of the apps' reach): the text service
  # starts it at the first key, the Run key at logon.
  if ($redeploy) {
    $t = [Diagnostics.Stopwatch]::StartNew()
    $p = Start-Process -PassThru -FilePath $Server -ArgumentList '/deploy'
    if (-not $p.WaitForExit(330000)) { Stop-Process -Id $p.Id -Force; throw "SebType deploy/migration took over 5 minutes" }
    if ($p.ExitCode) { throw "SebType deploy/migration failed ($($p.ExitCode))" }
    Write-Output "user: SebType migrated/deployed in $([int]$t.Elapsed.TotalSeconds) s"
  }
  $state.Chosen = $want
  Save-State
  Write-Output "user: done ($($want -join ','))"
  if ($kept) { exit 2 }
  exit 0
}

# Undo: the rest of how the account was before SebType.
if ($state.DefaultInputMethod) {
  Set-WinDefaultInputMethodOverride -InputTip $state.DefaultInputMethod
} else {
  $curDefault = Get-WinDefaultInputMethodOverride
  if ($curDefault -and $curDefault.InputMethodTip -in $EnTip, $ZhTip, $JaTip) {
    Remove-ItemProperty 'HKCU:\Control Panel\International\User Profile' InputMethodOverride -ErrorAction SilentlyContinue
  }
}
foreach ($f in $state.RegBackups) { Import-Key $f }
# Windows makes text service settings for the account as engines come and go (SebType's, and Microsoft's
# Japanese IME when Mozc goes): only the ones from before stay.
Get-ChildItem 'HKCU:\Software\Microsoft\CTF\TIP' -ErrorAction SilentlyContinue | Where-Object { $_.PSChildName -notin @($state.TipKeys) } |
  Remove-Item -Recurse -ErrorAction SilentlyContinue
New-Item $ToggleKey -Force | Out-Null
foreach ($name in $ToggleNames) {
  $v = $state.Toggle.$name
  if ($null -eq $v) { Remove-ItemProperty $ToggleKey $name -ErrorAction SilentlyContinue } else { Set-ItemProperty $ToggleKey $name $v }
}
Update-ToggleKeys
$bar = Get-WinLanguageBarOption
if ($bar.IsLegacySwitchingMode -ne $state.LegacySwitchingMode) {
  Set-WinLanguageBarOption -UseLegacySwitchMode:$state.LegacySwitchingMode -UseLegacyLanguageBar:$bar.IsLegacyLanguageBar
}
# Sync's schedule, its login in Credential Manager (a generic credential, named `<user>.<service>` by
# the Configurator) and its files. The server's copy stays (Decisions #2). With the Configurator's schedule lock
# (sync.rs, schedule_locked), so a Configurator's startup refresh can't make the task again: it waits,
# then finds sync.json gone (#401). Released before the lock file goes, so none locks a new one meanwhile.
# A Configurator holds it for seconds; one stuck holding it (suspended, or waiting on schtasks) mustn't
# stop the uninstall: after 30 s, or on any error but the lock being held, this goes on without it.
$ScheduleLock = Join-Path $StateDir 'schedule.lock'
$lock = $unlocked = $null
try {
  $lock = if (Test-Path $StateDir) { [IO.File]::Open($ScheduleLock, 'OpenOrCreate', 'ReadWrite', 'ReadWrite, Delete') }
  $deadline = (Get-Date).AddSeconds(30)
  # Overlaps the Configurator's lock, all of the file; FileStream.Lock doesn't wait.
  while ($lock) {
    try { $lock.Lock(0, 1); break } catch {
      $e = $_.Exception; while ($e.InnerException) { $e = $e.InnerException }
      if (($e.HResult -band 0xFFFF) -ne 33) { throw }  # ERROR_LOCK_VIOLATION: someone holds it
      if ((Get-Date) -gt $deadline) { throw 'held for 30 s' }
      Start-Sleep -Milliseconds 100
    }
  }
} catch {
  $unlocked = "$($_.Exception.Message)"
  if ($lock) { $lock.Close(); $lock = $null }
}
& { $ErrorActionPreference = 'Continue'; schtasks.exe /delete /tn 'SebType sync' /f 2>&1 | Out-Null }
[void][SebType.User32]::CredDeleteW('login.SebType sync', 1, 0)  # CRED_TYPE_GENERIC
# The daily update check (#422), its state and downloads.
& { $ErrorActionPreference = 'Continue'; schtasks.exe /delete /tn 'SebType update check' /f 2>&1 | Out-Null }
Remove-Item (Join-Path $StateDir 'update.json'), (Join-Path $StateDir 'updates') -Recurse -Force -ErrorAction SilentlyContinue
Remove-Item $SyncFile, (Join-Path $StateDir 'sync.lock'), (Join-Path $StateDir 'sebtype_sync.py'), (Join-Path $StateDir 'sync-bridge') -Recurse -Force -ErrorAction SilentlyContinue
if ($lock) { $lock.Close() }
Remove-Item $ScheduleLock -Force -ErrorAction SilentlyContinue
if ($unlocked) {
  $warned = $true
  $left = @(if (Get-ScheduledTask -TaskName 'SebType sync' -ErrorAction SilentlyContinue) { "the 'SebType sync' task" }) +
    @('sync.json', 'schedule.lock' | Where-Object { Test-Path (Join-Path $StateDir $_) })
  Write-Output ("user: warning: sync removed without its schedule lock ($unlocked); a SebType Configurator still running " +
    "may make the 'SebType sync' task again. Left: $(if ($left) { $left -join ', ' } else { 'nothing' })")
}
# SebType's own settings (the candidate window's).
$conf = Join-Path $env:APPDATA 'SebType\sebtype.conf'
Remove-Item $conf -ErrorAction SilentlyContinue
Get-Item (Split-Path $conf) -ErrorAction SilentlyContinue | Where-Object { -not (Get-ChildItem $_.FullName -Force) } | Remove-Item
Remove-Item $StateFile, $state.Backup -Recurse -Force
Write-Output 'user: undone; input methods, switch keys and per-window setting as before SebType'
Remove-UserFolder
if ($kept) { exit 2 }
exit 0

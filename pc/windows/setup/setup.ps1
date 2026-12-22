<#
SebType's Windows setup wrapper (#73, #870 Phase 2), run by SebType's installer (sebtype.iss), which installs
this file in SebType's folder. Why each step exists: pc/windows/README.md.

  setup.ps1 -Machine -Languages en,zh,ja        # elevated: replaces legacy Weasel and Mozc
  setup.ps1 -User -Save                         # as the user, first
  setup.ps1 -User -Languages en,zh,ja           # as the user: settings
  setup.ps1 -Machine -Undo / -User -Undo        # uninstall

State tracking (%LOCALAPPDATA%\SebType\setup.json and backup\), registry updates, Task Scheduler registration,
migration, unsynced word preservation, and undo logic live in sebtype-configurator.exe (--setup-windows).
This thin wrapper keeps only the Windows PowerShell 5.1 International language-list cmdlets.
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
# modules before its own, which it can't load (#299).
$env:PSModulePath = [Environment]::GetEnvironmentVariable('PSModulePath', 'Machine')
Set-StrictMode -Version Latest

$Configurator = Join-Path $PSScriptRoot 'sebtype-configurator.exe'
if (-not (Test-Path $Configurator)) { throw "sebtype-configurator.exe isn't installed next to setup.ps1" }

function Quote-Arg([string]$a) {
  if ($a -eq '') { return '""' }
  if ($a -match '[\s"]') { return '"' + ($a -replace '(\\*)"', '$1$1\"' -replace '(\\+)$', '$1$1') + '"' }
  return $a
}

# Runs sebtype-configurator.exe and returns only a single object { Code, Lines } so captured stdout/stderr
# never pollutes the return value; callers emit Lines at top level into both stdout and Start-Transcript.
function Invoke-Configurator([string[]]$Arguments) {
  $psi = New-Object Diagnostics.ProcessStartInfo
  $psi.FileName = $Configurator
  $psi.Arguments = ($Arguments | ForEach-Object { Quote-Arg $_ }) -join ' '
  $psi.UseShellExecute = $false
  $psi.CreateNoWindow = $true
  $psi.RedirectStandardOutput = $true
  $psi.RedirectStandardError = $true
  $psi.StandardOutputEncoding = [Text.UTF8Encoding]::new($false)
  $psi.StandardErrorEncoding = [Text.UTF8Encoding]::new($false)
  $p = [Diagnostics.Process]::Start($psi)
  $stderrTask = $p.StandardError.ReadToEndAsync()
  $stdout = $p.StandardOutput.ReadToEnd()
  $stderr = $stderrTask.GetAwaiter().GetResult()
  $p.WaitForExit()
  $lines = New-Object Collections.Generic.List[string]
  foreach ($text in $stdout, $stderr) {
    if ($text) {
      foreach ($line in ($text -split "`r?`n")) {
        if ($line -ne '') { $lines.Add($line) }
      }
    }
  }
  return [pscustomobject]@{ Code = [int]$p.ExitCode; Lines = $lines.ToArray() }
}

if ($Machine) {
  if ($Log) { Start-Transcript -Append $Log | Out-Null }
  try {
    $cliArgs = @('--setup-windows', 'machine')
    if ($Undo) { $cliArgs += '--undo' } elseif ($Languages) { $cliArgs += @('--languages', $Languages) }
    $res = Invoke-Configurator $cliArgs
    foreach ($line in $res.Lines) { Write-Output $line }
    if ($res.Code -ne 0) { throw "sebtype-configurator --setup-windows machine failed (exit $($res.Code))" }
    exit 0
  } finally {
    if ($Log) { Stop-Transcript | Out-Null }
  }
}
if (-not $User) { throw 'say -Machine or -User' }

$StateDir = Join-Path $env:LOCALAPPDATA 'SebType'
New-Item -ItemType Directory -Force $StateDir | Out-Null
$UserLog = Join-Path $StateDir 'setup.log'
Start-Transcript -Append $UserLog | Out-Null

function Remove-UserFolder([bool]$KeepLog) {
  Stop-Transcript | Out-Null
  if (-not $KeepLog -and (Test-Path $UserLog)) { Remove-Item $UserLog -ErrorAction SilentlyContinue }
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
    foreach ($tip in @($l.Tips)) { $lang.InputMethodTips.Add($tip) }
    $list.Add($lang)
  }
  Set-WinUserLanguageList $list -Force -WarningAction SilentlyContinue
}

function Format-Languages($languages) { ($languages | ForEach-Object { "$($_.Tag)[$(@($_.Tips) -join ',')]" }) -join ' ' }

function Write-Snapshot([string]$Path) {
  $default = Get-WinDefaultInputMethodOverride
  $snap = [pscustomobject][ordered]@{
    Languages = @(Get-Languages)
    DefaultInputMethod = if ($default) { $default.InputMethodTip } else { $null }
    LegacySwitchingMode = [bool](Get-WinLanguageBarOption).IsLegacySwitchingMode
  }
  [IO.File]::WriteAllText($Path, ($snap | ConvertTo-Json -Depth 5), [Text.UTF8Encoding]::new($false))
}

$snapFile = Join-Path $env:TEMP "sebtype-snap-$PID.json"
$planFile = Join-Path $env:TEMP "sebtype-plan-$PID.json"
try {
  Write-Snapshot $snapFile

  if ($Save) {
    $res = Invoke-Configurator @('--setup-windows', 'user-save', '--snapshot-file', $snapFile)
    foreach ($line in $res.Lines) { Write-Output $line }
    if ($res.Code -ne 0) { throw "sebtype-configurator --setup-windows user-save failed (exit $($res.Code))" }
    Stop-Transcript | Out-Null
    exit 0
  }

  $prepArgs = @('--setup-windows', 'user-prepare', '--snapshot-file', $snapFile, '--plan-out', $planFile)
  if ($Undo) { $prepArgs += '--undo' } elseif ($Languages) { $prepArgs += @('--languages', $Languages) }
  $res = Invoke-Configurator $prepArgs
  foreach ($line in $res.Lines) { Write-Output $line }
  if ($res.Code -ne 0) { throw "sebtype-configurator --setup-windows user-prepare failed (exit $($res.Code))" }

  $plan = [IO.File]::ReadAllText($planFile, [Text.UTF8Encoding]::new($false)) | ConvertFrom-Json
  if ($plan.NothingToUndo) {
    Remove-UserFolder $false
    exit 0
  }

  $targetLangs = @($plan.TargetLanguages)
  if ($targetLangs.Count -gt 0) {
    if ($plan.LanguagesChanged) {
      Write-Output "user: input methods $($plan.TargetLanguagesFormatted) (were $($plan.CurrentLanguagesFormatted))"
      Set-Languages $targetLangs
    }
    for ($i = 0; $i -lt 120 -and (Format-Languages (Get-Languages)) -ne $plan.TargetLanguagesFormatted; $i++) { Start-Sleep -Milliseconds 500 }
    if ($i -eq 120) { throw "Windows didn't take the input methods $($plan.TargetLanguagesFormatted)" }
  }

  if ($plan.DefaultImAction) {
    if ($plan.DefaultImAction.Action -eq 'Set') {
      Set-WinDefaultInputMethodOverride -InputTip $plan.DefaultImAction.Tip
      if ($plan.DefaultImLog) { Write-Output $plan.DefaultImLog }
    } elseif ($plan.DefaultImAction.Action -eq 'Clear') {
      Remove-ItemProperty 'HKCU:\Control Panel\International\User Profile' InputMethodOverride -ErrorAction SilentlyContinue
    }
  }
  if ($null -ne $plan.TargetLegacySwitchingMode) {
    $bar = Get-WinLanguageBarOption
    Set-WinLanguageBarOption -UseLegacySwitchMode:([bool]$plan.TargetLegacySwitchingMode) -UseLegacyLanguageBar:$bar.IsLegacyLanguageBar
  }

  if ($Undo) {
    $undoArgs = @('--setup-windows', 'user-undo')
    if ($plan.Unsent) { $undoArgs += '--unsent' }
    $res = Invoke-Configurator $undoArgs
    foreach ($line in $res.Lines) { Write-Output $line }
    if ($res.Code -notin 0, 2, 10, 12) { throw "sebtype-configurator --setup-windows user-undo failed (exit $($res.Code))" }
    $warned = $res.Code -in 10, 12
    $exitCode = if ($res.Code -in 2, 12) { 2 } else { 0 }
    Remove-UserFolder $warned
    exit $exitCode
  }

  $applyArgs = @('--setup-windows', 'user-apply')
  if ($Languages) { $applyArgs += @('--languages', $Languages) }
  if ($plan.Unsent) { $applyArgs += '--unsent' }
  if ($plan.Redeploy) { $applyArgs += '--redeploy' }
  $res = Invoke-Configurator $applyArgs
  foreach ($line in $res.Lines) { Write-Output $line }
  if ($res.Code -notin 0, 2) { throw "sebtype-configurator --setup-windows user-apply failed (exit $($res.Code))" }
  Stop-Transcript | Out-Null
  exit $res.Code
} finally {
  Remove-Item $snapFile, $planFile -Force -ErrorAction SilentlyContinue
}

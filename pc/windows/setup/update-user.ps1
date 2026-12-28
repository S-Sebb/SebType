<#
An update's own side on Windows (#422), as the person who clicked Update..., not elevated: the Configurator
starts it from SebType's folder in Program Files with the download it checked.

    powershell -File update-user.ps1 -Setup <the download> -Sha <its SHA-256 from the release>
    powershell -File update-user.ps1 -NoSetup     # the tests': the person's steps only

Setup's steps for the person who runs it (sebtype.iss) run here, as this person, and Setup (start-setup.ps1,
elevated: one UAC prompt) does only the machine's, so an administrator who approves UAC for them gets none of
them. Prints "approved" once UAC is approved: the Configurator then closes, so Setup can replace it; exit 2
and "cancelled": UAC wasn't. After Setup: the person's steps, the download's folder removed, and the About
page opens again, with what failed if anything did (update-error.txt).
#>
param([string]$Setup, [string]$Sha, [int]$OwnerPid = 0, [switch]$NoSetup)
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
$App = $PSScriptRoot
$State = "$env:LOCALAPPDATA\SebType"
$UpdateLog = Join-Path $State 'update.log'
$approved = $false
function Log($msg) {
  try {
    New-Item -ItemType Directory -Force $State | Out-Null
    $stamp = Get-Date -Format 'yyyy-MM-dd HH:mm:ss'
    Add-Content -LiteralPath $UpdateLog -Encoding utf8 -Value "[$stamp] $msg" -ErrorAction SilentlyContinue
  } catch {}
}
function Fail($why) {
  Log "FAIL (approved=$approved): $why"
  if (-not $approved) { [Console]::Out.WriteLine("error: $why"); [Console]::Out.Flush(); exit 1 }
  New-Item -ItemType Directory -Force $State | Out-Null
  [IO.File]::WriteAllText((Join-Path $State 'update-error.txt'), $why)
  Start-Process "$App\sebtype-configurator.exe" '--update'
  exit 1
}
trap { Fail $_.Exception.Message }
function Quote-Arg([string]$a) {
  if ($a -eq '') { return '""' }
  if ($a -match '[\s"]') { return '"' + ($a -replace '(\\*)"', '$1$1\"' -replace '(\\+)$', '$1$1') + '"' }
  return $a
}
function Step([string[]]$arguments, [int]$timeoutSec = 0) {
  Log "running setup.ps1 $($arguments -join ' ') (timeout=$(if ($timeoutSec -gt 0) { "${timeoutSec}s" } else { 'none' }))"
  $argList = (@('-NoProfile', '-NonInteractive', '-ExecutionPolicy', 'Bypass', '-File', "$App\setup.ps1") + $arguments |
    ForEach-Object { Quote-Arg $_ }) -join ' '
  $proc = Start-Process -FilePath "$env:SystemRoot\System32\WindowsPowerShell\v1.0\powershell.exe" `
    -ArgumentList $argList -WindowStyle Hidden -PassThru
  $null = $proc.Handle
  if ($timeoutSec -gt 0) {
    if (-not $proc.WaitForExit($timeoutSec * 1000)) {
      Log "setup.ps1 $($arguments -join ' ') timed out after ${timeoutSec}s; terminating"
      try { $proc.Kill() } catch {}
      Fail "setup.ps1 $($arguments -join ' ') timed out after ${timeoutSec}s (%LOCALAPPDATA%\SebType\setup.log)"
    }
  }
  $proc.WaitForExit()
  $code = $proc.ExitCode
  Log "setup.ps1 $($arguments -join ' ') exited with $code"
  # 2: done, but learned words a sync couldn't send were kept (setup.ps1, #271)
  if ($code -notin 0, 2) { Fail "setup.ps1 $($arguments -join ' ') exited with $code (%LOCALAPPDATA%\SebType\setup.log)" }
}
function Stop-ServerBeforeUpdate {
  $serverExe = Join-Path $App 'sebtype-server.exe'
  if (-not (Test-Path $serverExe)) { return }
  $sessionId = (Get-Process -Id $PID).SessionId
  $running = @(Get-Process sebtype-server -ErrorAction SilentlyContinue | Where-Object SessionId -EQ $sessionId)
  if (-not $running) { return }
  Log "stopping sebtype-server (count=$($running.Count))"
  try {
    $q = Start-Process -PassThru -WindowStyle Hidden -FilePath $serverExe -ArgumentList '/quit'
    $null = $q.Handle
    if (-not $q.WaitForExit(10000)) {
      Log 'sebtype-server /quit timed out after 10s; terminating helper'
      try { $q.Kill() } catch {}
    }
  } catch {
    Log "sebtype-server /quit failed: $($_.Exception.Message)"
  }
  Get-Process sebtype-server -ErrorAction SilentlyContinue |
    Where-Object SessionId -EQ $sessionId |
    Wait-Process -Timeout 5 -ErrorAction SilentlyContinue
  $left = @(Get-Process sebtype-server -ErrorAction SilentlyContinue | Where-Object SessionId -EQ $sessionId)
  if ($left) {
    Log "sebtype-server still running after /quit; force-stopping (count=$($left.Count))"
    $left | Stop-Process -Force -ErrorAction SilentlyContinue
    $left | Wait-Process -Timeout 3 -ErrorAction SilentlyContinue
  }
}
Log "update-user started (NoSetup=$NoSetup, OwnerPid=$OwnerPid)"
# As Setup does first: this person's server saves the learned words and stops (bounded, never hanging),
# and how the account is before SebType is kept (once).
Stop-ServerBeforeUpdate
Step @('-User', '-Save') 60
$hSetup = [IntPtr]::Zero
$pSetup = $null
if (-not $NoSetup) {
  if ($Sha -notmatch '^[0-9a-fA-F]{64}$' -or $Setup.Contains('"')) { Fail "not a download and its SHA-256: $Setup $Sha" }
  # Attach the UAC prompt to the foreground Configurator window when available so it surfaces cleanly (#768).
  $ownerHwnd = [IntPtr]::Zero
  if ($OwnerPid -gt 0) {
    try {
      $ownerProc = Get-Process -Id $OwnerPid -ErrorAction SilentlyContinue
      if ($ownerProc -and $ownerProc.MainWindowHandle -ne [IntPtr]::Zero) {
        $ownerHwnd = $ownerProc.MainWindowHandle
      }
    } catch {}
  }
  $arguments = "-NoProfile -NonInteractive -ExecutionPolicy Bypass -File `"$App\start-setup.ps1`" -Setup `"$Setup`" -Sha $Sha"
  $psExe = "$env:SystemRoot\System32\WindowsPowerShell\v1.0\powershell.exe"
  $useShellExec = $false
  try {
    Add-Type -Namespace SebType -Name Uac -MemberDefinition @'
[StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
public struct SHELLEXECUTEINFO {
  public int cbSize;
  public uint fMask;
  public System.IntPtr hwnd;
  public string lpVerb;
  public string lpFile;
  public string lpParameters;
  public string lpDirectory;
  public int nShow;
  public System.IntPtr hInstApp;
  public System.IntPtr lpIDList;
  public string lpClass;
  public System.IntPtr hkeyClass;
  public uint dwHotKey;
  public System.IntPtr hIcon;
  public System.IntPtr hProcess;
}
[DllImport("shell32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
public static extern bool ShellExecuteEx(ref SHELLEXECUTEINFO lpExecInfo);
[DllImport("kernel32.dll", SetLastError = true)]
public static extern uint WaitForSingleObject(System.IntPtr hHandle, uint dwMilliseconds);
[DllImport("kernel32.dll", SetLastError = true)]
public static extern bool GetExitCodeProcess(System.IntPtr hProcess, out uint lpExitCode);
[DllImport("kernel32.dll", SetLastError = true)]
public static extern bool CloseHandle(System.IntPtr hObject);
public static int LaunchElevated(System.IntPtr hwnd, string file, string args, out System.IntPtr hProcess) {
  SHELLEXECUTEINFO info = new SHELLEXECUTEINFO();
  info.cbSize = Marshal.SizeOf(typeof(SHELLEXECUTEINFO));
  info.fMask = 0x00000040;
  info.hwnd = hwnd;
  info.lpVerb = "runas";
  info.lpFile = file;
  info.lpParameters = args;
  info.nShow = 0;
  if (!ShellExecuteEx(ref info)) {
    hProcess = System.IntPtr.Zero;
    return Marshal.GetLastWin32Error();
  }
  hProcess = info.hProcess;
  return 0;
}
public static int WaitAndClose(System.IntPtr hProcess) {
  if (hProcess == System.IntPtr.Zero) return 0;
  try {
    WaitForSingleObject(hProcess, 0xFFFFFFFF);
    uint code = 0;
    if (!GetExitCodeProcess(hProcess, out code)) return 1;
    return unchecked((int)code);
  } finally {
    CloseHandle(hProcess);
  }
}
'@
    $useShellExec = $true
  } catch {
    Log "Add-Type SebType.Uac unavailable, falling back to Start-Process: $($_.Exception.Message)"
  }
  # Signal Configurator that pre-UAC steps finished and the UAC prompt is about to appear (#768).
  [Console]::Out.WriteLine('elevating'); [Console]::Out.Flush()
  if ($useShellExec) {
    Log "requesting UAC elevation via ShellExecuteEx (ownerHwnd=$ownerHwnd)"
    $err = [SebType.Uac]::LaunchElevated($ownerHwnd, $psExe, $arguments, [ref]$hSetup)
    if ($err -eq 1223) {
      Log 'UAC cancelled by user'
      [Console]::Out.WriteLine('cancelled'); [Console]::Out.Flush()
      exit 2
    }
    if ($err -ne 0) { Fail "couldn't start the elevated installer (Win32 error $err)" }
  } else {
    Log 'requesting UAC elevation via Start-Process'
    try {
      $pSetup = Start-Process -FilePath $psExe -Verb RunAs -WindowStyle Hidden -PassThru -ArgumentList $arguments
      $null = $pSetup.Handle
    } catch {
      $native = $null
      if ($_.Exception.InnerException -is [ComponentModel.Win32Exception]) {
        $native = $_.Exception.InnerException.NativeErrorCode
      } elseif ($_.Exception -is [ComponentModel.Win32Exception]) {
        $native = $_.Exception.NativeErrorCode
      }
      if ($native -eq 1223) {
        Log 'UAC cancelled by user'
        [Console]::Out.WriteLine('cancelled'); [Console]::Out.Flush()
        exit 2
      }
      Fail "couldn't start the elevated installer: $($_.Exception.Message)"
    }
  }
}
$approved = $true
Log 'UAC approved'
[Console]::Out.WriteLine('approved'); [Console]::Out.Flush()
if (-not $NoSetup) {
  if ($hSetup -ne [IntPtr]::Zero) {
    $setupExit = [SebType.Uac]::WaitAndClose($hSetup)
  } elseif ($null -ne $pSetup) {
    $pSetup.WaitForExit()
    $setupExit = $pSetup.ExitCode
  } else {
    $setupExit = 0
  }
  Log "start-setup.ps1 exited with $setupExit"
  # The download stays until here: the admin side copies it once it runs.
  # Only recursively delete the parent folder when it is a direct child directory of $State\updates.
  try {
    $setupFull = [IO.Path]::GetFullPath($Setup)
    $setupDir = ([IO.Path]::GetDirectoryName($setupFull)).TrimEnd('\', '/')
    $setupParent = [IO.Path]::GetDirectoryName($setupDir)
    $updatesRoot = [IO.Path]::GetFullPath((Join-Path $State 'updates')).TrimEnd('\', '/')
    if ($setupParent -and [string]::Equals($setupParent.TrimEnd('\', '/'), $updatesRoot, [StringComparison]::OrdinalIgnoreCase)) {
      Remove-Item -LiteralPath $setupDir -Recurse -Force -ErrorAction SilentlyContinue
    } else {
      Remove-Item -LiteralPath $setupFull -Force -ErrorAction SilentlyContinue
    }
  } catch {
    Remove-Item -LiteralPath $Setup -Force -ErrorAction SilentlyContinue
  }
  if ($setupExit -eq 90) { Fail "the setup isn't the release's" }
  if ($setupExit -ne 0) { Fail "Setup exited with $setupExit ($App\setup.log)" }
}
# The languages Setup set up (preserving migrated or Configurator-changed languages in setup.json).
$languages = ''
$setupJson = Join-Path $State 'setup.json'
if (Test-Path $setupJson) {
  try {
    $chosen = @((Get-Content -Raw -Encoding utf8 $setupJson | ConvertFrom-Json).Chosen | Where-Object { $_ -in 'en', 'zh', 'wb', 'ja' })
    if ($chosen.Count -gt 0) { $languages = $chosen -join ',' }
  } catch {}
}
if (-not $languages) {
  $key = 'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\{5C1E7A52-3D8B-4F7E-9E0B-7B3B5A1C7354}_is1'
  $languages = ((Get-ItemProperty $key -ErrorAction SilentlyContinue).'Inno Setup: Selected Tasks' -split '[, ]+' | Where-Object { $_ -in 'en', 'zh', 'wb', 'ja' }) -join ','
}
if ($languages) {
  Step @('-User', '-Languages', $languages) 0
} else {
  Step @('-User') 0
}
Log 'reopening Configurator About page'
Start-Process "$App\sebtype-configurator.exe" '--update'
exit 0

; SebType's Windows installer (#73): one SebType-setup-<version>.exe that installs, upgrades and
; uninstalls everything SebType needs on Windows, in the Picnic look (Decisions #2). Built by
; .github/workflows/windows-setup.yml:
;   ISCC /DIn=<folder of the workflow's artifacts> [/DBuild=<n>] pc/windows/setup/sebtype.iss
; It installs SebType's text service and server (windows/, #190) with SebType's own zero-GPL Chinese
; Pinyin/Wubi 86 engines (zh.dict, wb86.dict, chinese.sblm, #564, #738) and Japanese Kana-Kanji engine
; (ja.dict, japanese.sblm, #565). The steps themselves are setup.ps1's: -Machine (elevated) removes the
; Weasel and Mozc that SebType installed before #190, -User (as the person who runs Setup) sets up their
; account. Why each step exists: ../README.md.

; The version is SebType's one version, the phone's too (VERSION, #420).
#define VersionFile FileOpen(SourcePath + "\..\..\..\VERSION")
#define Version Trim(FileRead(VersionFile))
#expr FileClose(VersionFile)
#ifndef Build
  #define Build "0"
#endif
#ifndef In
  #error /DIn=<folder with the artifacts of windows-setup.yml> is required
#endif
#define Pictures In + "\setup-pictures"
#define Repo SourcePath + "\..\..\.."

#define Service In + "\sebtype-service"
#if !FileExists(Service + "\sebtype-server.exe") || !FileExists(Service + "\sebtype.dll") || !FileExists(Service + "\sebtype-en.dll") || !FileExists(Service + "\x86\sebtype.dll") || !FileExists(Service + "\x86\sebtype-en.dll") || !FileExists(Service + "\zh.dict") || !FileExists(Service + "\wb86.dict") || !FileExists(Service + "\ja.dict") || !FileExists(Service + "\chinese.sblm") || !FileExists(Service + "\japanese.sblm")
  #error SebType's text service, dictionaries or models (windows/build.ps1) are missing from /DIn
#endif

[Setup]
AppId={{5C1E7A52-3D8B-4F7E-9E0B-7B3B5A1C7354}
AppName=SebType
AppVersion={#Version}.{#Build}
AppVerName=SebType {#Version}
AppPublisher=Seb
AppPublisherURL=https://github.com/S-Sebb/SebType
DefaultDirName={autopf}\SebType
DisableDirPage=yes
DisableProgramGroupPage=yes
DisableReadyPage=yes
; Setup copies the files; then the Configurator's setup wizard shows the rest, as on Linux (#471).
DisableFinishedPage=yes
DisableWelcomePage=no
; Windows loads text services registered for the whole PC only, so SebType installs as admin.
PrivilegesRequired=admin
; Apps keep the text service loaded; PrepareToInstall moves it aside instead of asking to close them.
CloseApplications=no
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0
OutputDir=out
OutputBaseFilename=SebType-setup-{#Version}
SetupIconFile={#Pictures}\sebtype.ico
UninstallDisplayIcon={app}\sebtype.ico
UninstallDisplayName=SebType
SolidCompression=yes
; Windows' language, switchable before anything else shows; English where it isn't one of these.
ShowLanguageDialog=yes
LanguageDetectionMethod=uilanguage
; Picnic (#73, look B): the checkered cloth behind every page, the cream card with the pig.
WizardStyle=modern hidebevels
WizardBackColor=#FBE9D6
WizardBackImageFile={#Pictures}\cloth.png
WizardImageFile={#Pictures}\welcome-1.png,{#Pictures}\welcome-2.png
WizardSmallImageFile={#Pictures}\small-1.png,{#Pictures}\small-2.png

[Languages]
Name: "en"; MessagesFile: "compiler:Default.isl"
Name: "zh"; MessagesFile: "ChineseSimplified.isl"
Name: "ja"; MessagesFile: "compiler:Languages\Japanese.isl"

[Messages]
en.WelcomeLabel1=Hi! Let's install SebType
zh.WelcomeLabel1=欢迎安装 SebType
ja.WelcomeLabel1=SebType をインストールしましょう
en.WelcomeLabel2=SebType types Chinese, Japanese and English on this PC, just like on your phone.%n%nIt sets up Chinese (SebType's Pinyin and Wubi 86), Japanese (SebType's Romaji) and the SebType Configurator, and makes Win+Space the one key that switches language.
zh.WelcomeLabel2=SebType 让你在电脑上像在手机上一样流畅输入中文、日语和英文。%n%n安装程序将为你配置中文（SebType 拼音与五笔86）、日语（SebType 罗马字）以及 SebType 设置，并统一使用 Win+Space 切换输入语言。
ja.WelcomeLabel2=SebType で、この PC でもスマホと同じように中国語・日本語・英語を入力できます。%n%n中国語（SebType のピンインと五筆86）、日本語（SebType のローマ字）と SebType 設定をインストールし、言語の切り替えを Win+Space ひとつにします。
en.WizardSelectTasks=Your languages
zh.WizardSelectTasks=选择输入语言
ja.WizardSelectTasks=使う言語
en.SelectTasksDesc=Pick what you'd like.
zh.SelectTasksDesc=选择需要安装的语言与选项。
ja.SelectTasksDesc=インストールする言語とオプションを選んでください。
en.SelectTasksLabel2=SebType sets these up for you. Click Install when you're ready.
zh.SelectTasksLabel2=SebType 将为你配置以下项目，准备就绪后点击“安装”即可开始。
ja.SelectTasksLabel2=選んだ項目を SebType がセットアップします。準備ができたら［インストール］をクリックしてください。
en.WizardInstalling=Installing SebType
zh.WizardInstalling=正在安装 SebType
ja.WizardInstalling=SebType をインストールしています
en.InstallingLabel=This takes about a minute. Please wait.
zh.InstallingLabel=安装大约需要一分钟，请稍候。
ja.InstallingLabel=1 分ほどかかります。しばらくお待ちください。
ClickFinish=
en.ConfirmUninstall=Remove SebType from this PC?%n%nThe words SebType has learned on this PC are deleted with it.
zh.ConfirmUninstall=确定要从这台电脑卸载 SebType 吗？%n%nSebType 在这台电脑上已学习的词库也会一并删除。
ja.ConfirmUninstall=この PC から SebType を削除しますか？%n%nこの PC で SebType が学習した語句もあわせて削除されます。
en.UninstalledAll=SebType was removed. Your keyboard is back to how it was before.
zh.UninstalledAll=SebType 已卸载，键盘与输入法设置已恢复原状。
ja.UninstalledAll=SebType を削除しました。キーボードは元どおりです。
en.WizardUninstalling=Removing SebType
zh.WizardUninstalling=正在卸载 SebType
ja.WizardUninstalling=SebType を削除しています
en.UninstallStatusLabel=Bye for now! Removing SebType from this PC.
zh.UninstallStatusLabel=正在从这台电脑卸载 SebType，请稍候。
ja.UninstallStatusLabel=この PC から SebType を削除しています。しばらくお待ちください。

[CustomMessages]
en.Languages=Languages (Win+Space switches between them)
zh.Languages=输入语言（使用 Win+Space 切换）
ja.Languages=言語（Win+Space で切り替え）
en.English=English (the US keyboard)
zh.English=English（美式键盘）
ja.English=English（US キーボード）
en.Chinese=中文 (拼音) Chinese (Pinyin)
zh.Chinese=中文（拼音）
ja.Chinese=中文 (拼音) 中国語（ピンイン）
en.Wubi=中文 (五笔) Chinese (Wubi 86)
zh.Wubi=中文（五笔86）
ja.Wubi=中文 (五笔) 中国語（五筆86）
en.Japanese=日本語 Japanese (Romaji)
zh.Japanese=日语（罗马字）
ja.Japanese=日本語（ローマ字）
en.Shortcuts=Shortcuts
zh.Shortcuts=快捷方式
ja.Shortcuts=ショートカット
en.Desktop=SebType Configurator on the desktop
zh.Desktop=创建“SebType 设置”桌面快捷方式
ja.Desktop=デスクトップに SebType 設定のショートカットを作成
en.Configurator=SebType Configurator
zh.Configurator=SebType 设置
ja.Configurator=SebType 設定
en.NoLanguage=Pick at least one language.
zh.NoLanguage=请至少选择一种输入语言。
ja.NoLanguage=言語を 1 つ以上選んでください。
en.Engines=Installing the input methods...
zh.Engines=正在安装输入法组件…
ja.Engines=入力方式をインストールしています…
en.Account=Setting up your keyboard...
zh.Account=正在配置键盘与输入法…
ja.Account=キーボードを設定しています…
en.OpeningWizard=Opening setup wizard...
zh.OpeningWizard=正在打开设置向导…
ja.OpeningWizard=セットアップウィザードを開いています…
en.Undoing=Putting your old keyboards back...
zh.Undoing=正在恢复原有的输入法设置…
ja.Undoing=元のキーボード設定に戻しています…
en.Failed=Something went wrong while setting up SebType (step "%1", code %2).%n%nThe details are in %3. Running Setup again usually fixes it.
zh.Failed=安装 SebType 时遇到问题（步骤“%1”，错误代码 %2）。%n%n详情请查看 %3。重新运行安装程序通常可以解决此问题。
ja.Failed=SebType のセットアップ中に問題が発生しました（手順「%1」、コード %2）。%n%n詳しくは %3 を確認してください。もう一度セットアップを実行すると直ることがあります。
en.Kept=SebType couldn't send the words it learned on this PC to your sync server, so it kept them in %1.%n%nThey come back when you set up SebType with that language again.
zh.Kept=SebType 未能将这台电脑上已学习的词库上传至同步服务器，已将其保留在 %1。%n%n下次安装 SebType 并选择该语言时，这些词库会自动恢复。
ja.Kept=この PC で SebType が学習した語句を同期サーバーに送信できなかったため、%1 に残しました。%n%nもう一度その言語で SebType をセットアップすると復元されます。
en.UpdateWindowTitle=Update - SebType
zh.UpdateWindowTitle=更新 - SebType
ja.UpdateWindowTitle=アップデート - SebType
en.UpdateWelcomeLabel1=Update SebType
zh.UpdateWelcomeLabel1=更新 SebType
ja.UpdateWelcomeLabel1=SebType をアップデート
en.UpdateWelcomeLabel2=This updates SebType on this PC to the latest version.%n%nYour existing settings and learned words will be kept.
zh.UpdateWelcomeLabel2=将这台电脑上的 SebType 更新到最新版本。%n%n你现有的设置和已学习的词库都会保留。
ja.UpdateWelcomeLabel2=この PC の SebType を最新バージョンにアップデートします。%n%nこれまでの設定や学習した語句はそのまま残ります。
en.UpdateWizardInstalling=Updating SebType
zh.UpdateWizardInstalling=正在更新 SebType
ja.UpdateWizardInstalling=SebType をアップデートしています
en.UpdateInstallingLabel=This takes about a minute. Your existing settings and learned words will be kept.
zh.UpdateInstallingLabel=大约需要一分钟。你现有的设置和已学习的词库都会保留。
ja.UpdateInstallingLabel=1 分ほどかかります。これまでの設定や学習した語句はそのまま残ります。
en.UpdateEngines=Updating the input methods...
zh.UpdateEngines=正在更新输入法…
ja.UpdateEngines=入力方式をアップデートしています…
en.UpdateAccount=Updating your keyboard settings...
zh.UpdateAccount=正在更新键盘配置…
ja.UpdateAccount=キーボード設定を更新しています…
en.UpdateFailed=Something went wrong while updating SebType (step "%1", code %2).%n%nThe details are in %3. Running Setup again usually fixes it.
zh.UpdateFailed=更新 SebType 时遇到问题（步骤“%1”，错误代码 %2）。%n%n详情请查看 %3。重新运行安装程序通常可以解决此问题。
ja.UpdateFailed=SebType のアップデート中に問題が発生しました（手順「%1」、コード %2）。%n%n詳しくは %3 を確認してください。もう一度セットアップを実行すると直ることがあります。
; Next checks the address and login before it saves them (#452), as the Configurator's Save does.

[Tasks]
Name: "en"; Description: "{cm:English}"; GroupDescription: "{cm:Languages}"
Name: "zh"; Description: "{cm:Chinese}"; GroupDescription: "{cm:Languages}"
Name: "wb"; Description: "{cm:Wubi}"; GroupDescription: "{cm:Languages}"; Flags: unchecked
Name: "ja"; Description: "{cm:Japanese}"; GroupDescription: "{cm:Languages}"
Name: "desktopicon"; Description: "{cm:Desktop}"; GroupDescription: "{cm:Shortcuts}"; Flags: unchecked

[Files]
Source: "setup.ps1"; DestDir: "{app}"; Flags: ignoreversion
; The Configurator's update (#422): the person's side and the admin side, run from here, where only admins write.
Source: "update-user.ps1"; DestDir: "{app}"; Flags: ignoreversion
Source: "start-setup.ps1"; DestDir: "{app}"; Flags: ignoreversion
; The text service (64-bit, and 32-bit for 32-bit apps), its server, SebType's dictionaries and models.
; An app that has the text service loaded keeps it until it closes.
Source: "{#Service}\sebtype-server.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#Service}\sebtype.dll"; DestDir: "{app}"; Flags: ignoreversion regserver
Source: "{#Service}\x86\sebtype.dll"; DestDir: "{app}\x86"; Flags: ignoreversion regserver 32bit
Source: "{#Service}\sebtype-en.dll"; DestDir: "{app}"; Flags: ignoreversion regserver
Source: "{#Service}\x86\sebtype-en.dll"; DestDir: "{app}\x86"; Flags: ignoreversion regserver 32bit
; 中文's and 日本語's models (#495, #565, #790) and zero-GPL binary dictionaries (#564, #565, #738).
Source: "{#Service}\chinese.sblm"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#Service}\japanese.sblm"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#Service}\zh.dict"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#Service}\wb86.dict"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#Service}\ja.dict"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#In}\sebtype-configurator\sebtype-configurator.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#Pictures}\sebtype.ico"; DestDir: "{app}"; Flags: ignoreversion
; The licences of what SebType ships (#544, #564, #565, #738), one folder per part so that no library's text
; replaces another's: SebType's own, server\ (what sebtype-server.exe links and bundles, including zh.dict,
; wb86.dict, and ja.dict), and configurator\ (the crates in sebtype-configurator.exe, configurator.yml's, #548).
Source: "{#Repo}\LICENSE-SebType"; DestDir: "{app}\licenses"; DestName: "SebType-LICENSE.txt"; Flags: ignoreversion
Source: "{#Repo}\NOTICE"; DestDir: "{app}\licenses"; DestName: "SebType-NOTICE.txt"; Flags: ignoreversion
Source: "{#Service}\licenses\*"; DestDir: "{app}\licenses\server"; Flags: ignoreversion
Source: "{#In}\sebtype-configurator\crates-LICENSE.txt"; DestDir: "{app}\licenses\configurator"; Flags: ignoreversion
; The uninstaller's look: it runs from {app}, without Setup's own files.
Source: "{#Pictures}\cloth.png"; DestDir: "{app}\look"; Flags: ignoreversion
Source: "{#Pictures}\small-1.png"; DestDir: "{app}\look"; Flags: ignoreversion
Source: "{#Pictures}\small-2.png"; DestDir: "{app}\look"; Flags: ignoreversion
Source: "{#Repo}\art\fonts\Jersey10-Regular.ttf"; DestDir: "{app}\look"; Flags: ignoreversion
Source: "{#Repo}\art\fonts\Nunito-Bold.ttf"; DestDir: "{app}\look"; Flags: ignoreversion
Source: "{#Repo}\art\fonts\OFL-Jersey10.txt"; DestDir: "{app}\look"; Flags: ignoreversion
Source: "{#Repo}\art\fonts\OFL-Nunito.txt"; DestDir: "{app}\look"; Flags: ignoreversion
; Setup's own, unpacked when needed.
Source: "{#Repo}\art\fonts\Jersey10-Regular.ttf"; Flags: dontcopy
Source: "{#Repo}\art\fonts\Nunito-Bold.ttf"; Flags: dontcopy

[Icons]
; The update's toast (#422) shows under this shortcut's AppUserModelID (windows.rs, AUMID).
Name: "{autoprograms}\{cm:Configurator}"; Filename: "{app}\sebtype-configurator.exe"; IconFilename: "{app}\sebtype.ico"; AppUserModelID: "SebType.Configurator"
Name: "{autodesktop}\{cm:Configurator}"; Filename: "{app}\sebtype-configurator.exe"; IconFilename: "{app}\sebtype.ico"; Tasks: desktopicon

[Registry]
; The server starts at logon, as each user; the text service also starts it when it isn't running.
Root: HKLM; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: string; ValueName: "SebType"; ValueData: """{app}\sebtype-server.exe"""; Flags: uninsdeletevalue

; A click on the update's toast (#422) opens sebtype-configurator:update: the Configurator's About page.
Root: HKLM; Subkey: "Software\Classes\sebtype-configurator"; ValueType: string; ValueData: "URL:SebType Configurator"; Flags: uninsdeletekey
Root: HKLM; Subkey: "Software\Classes\sebtype-configurator"; ValueType: string; ValueName: "URL Protocol"; ValueData: ""
Root: HKLM; Subkey: "Software\Classes\sebtype-configurator\shell\open\command"; ValueType: string; ValueData: """{app}\sebtype-configurator.exe"" --update"

[Run]
; Without the wizard: a new account's Common settings, or /COMMON="picnic=0 page-size=7 …" (the wizard's keys).
Filename: "{app}\sebtype-configurator.exe"; Parameters: "--common-settings set{code:UpgradeFlag} {param:COMMON|}"; Flags: runasoriginaluser runhidden; Check: SilentCommon

; What SebType installed before #233 for Mozc's own server (its C++ runtime too), left by PrepareToInstall
; where it was still loaded.
[InstallDelete]
; the licences as the last version had them: this one installs its own (#544)
Type: filesandordirs; Name: "{app}\licenses"
; Bundled Python from SebType before #870 (sync is now native Rust inside sebtype-configurator.exe)
Type: filesandordirs; Name: "{app}\python"
; librime and Rime data from SebType before #564 (moved aside in PrepareToInstall if still loaded)
Type: files; Name: "{app}\rime.dll*"
Type: files; Name: "{app}\rime-data.zip"
Type: filesandordirs; Name: "{app}\data"
; Mozc DLL and keymap from SebType before #565 (moved aside in PrepareToInstall if still loaded)
Type: files; Name: "{app}\sebtype-mozc.dll*"
Type: files; Name: "{app}\mozc-keymap.tsv"
Type: files; Name: "{app}\mozc_server.exe*"
Type: files; Name: "{app}\msvcp140*.dll*"
Type: files; Name: "{app}\vcruntime140*.dll*"
; legacy pre-0.5.0 .gguf models replaced by sebtype-rt .sblm (#790)
Type: files; Name: "{app}\*.gguf"
Type: files; Name: "{app}\*.gguf.*.old"

[UninstallDelete]
; the update's checked copies of Setup (#422, start-setup.ps1)
Type: filesandordirs; Name: "{app}\updates"
Type: files; Name: "{app}\setup.log"
Type: files; Name: "{app}\sebtype.dll.*.old"
Type: files; Name: "{app}\x86\sebtype.dll.*.old"
Type: files; Name: "{app}\sebtype-en.dll.*.old"
Type: files; Name: "{app}\x86\sebtype-en.dll.*.old"
Type: files; Name: "{app}\sebtype-server.exe.*.old"
Type: files; Name: "{app}\zh.dict.*.old"
Type: files; Name: "{app}\wb86.dict.*.old"
Type: files; Name: "{app}\ja.dict.*.old"
Type: files; Name: "{app}\chinese.sblm.*.old"
Type: files; Name: "{app}\japanese.sblm.*.old"
Type: files; Name: "{app}\rime.dll.*.old"
Type: files; Name: "{app}\sebtype-mozc.dll.*.old"
Type: files; Name: "{app}\mozc_server.exe.*.old"
Type: files; Name: "{app}\msvcp140*.dll.*.old"
Type: files; Name: "{app}\vcruntime140*.dll.*.old"

[Code]
const
  Ink = $222F4A;    // Picnic's ink #4A2F22 and key berry #C2506A, as TColor ($BBGGRR)
  Berry = $6A50C2;
  FR_PRIVATE = $10;
  SDDL_REVISION_1 = 1;
  PM_REMOVE = 1;
  WAIT_OBJECT_0 = 0;
  WAIT_FAILED = $FFFFFFFF;

type
  TSecurityAttributes = record
    nLength: Cardinal;
    lpSecurityDescriptor: Cardinal;
    bInheritHandle: Integer;
  end;

  TWinPoint = record
    X: Longint;
    Y: Longint;
  end;

  TWinMsg = record
    hwnd: Cardinal;
    message: Cardinal;
    wParam: Cardinal;
    lParam: Longint;
    time: Cardinal;
    pt: TWinPoint;
  end;

var
  FailCode: Integer;
  // SebType was here before this Setup: an upgrade, which skips the pages (#703) and keeps the candidate
  // window style (#471).
  WasInstalled: Boolean;

function AddFontResourceEx(Name: String; Flags: Cardinal; Reserved: Cardinal): Integer;
  external 'AddFontResourceExW@gdi32.dll stdcall';
function RemoveFontResourceEx(Name: String; Flags: Cardinal; Reserved: Cardinal): Integer;
  external 'RemoveFontResourceExW@gdi32.dll stdcall';
function MoveFileEx(Existing: String; New: String; Flags: Cardinal): Boolean;
  external 'MoveFileExW@kernel32.dll stdcall';
function GetCurrentProcessId: Cardinal;
  external 'GetCurrentProcessId@kernel32.dll stdcall';
function GetTickCount: Cardinal;
  external 'GetTickCount@kernel32.dll stdcall';
function ConvertStringSecurityDescriptorToSecurityDescriptorW(
  StringSecurityDescriptor: String;
  StringSDRevision: Cardinal;
  var SecurityDescriptor: Cardinal;
  SecurityDescriptorSize: Cardinal): Boolean;
  external 'ConvertStringSecurityDescriptorToSecurityDescriptorW@advapi32.dll stdcall';
function LocalFree(hMem: Cardinal): Cardinal;
  external 'LocalFree@kernel32.dll stdcall';
function CreateEventW(
  var lpEventAttributes: TSecurityAttributes;
  bManualReset: Boolean;
  bInitialState: Boolean;
  lpName: String): THandle;
  external 'CreateEventW@kernel32.dll stdcall';
function WaitForSingleObject(hHandle: THandle; dwMilliseconds: Cardinal): Cardinal;
  external 'WaitForSingleObject@kernel32.dll stdcall';
function CloseHandle(hObject: THandle): Boolean;
  external 'CloseHandle@kernel32.dll stdcall';
function PeekMessageW(
  var lpMsg: TWinMsg;
  hWnd: THandle;
  wMsgFilterMin: Cardinal;
  wMsgFilterMax: Cardinal;
  wRemoveMsg: Cardinal): Boolean;
  external 'PeekMessageW@user32.dll stdcall';
function TranslateMessage(var lpMsg: TWinMsg): Boolean;
  external 'TranslateMessage@user32.dll stdcall';
function DispatchMessageW(var lpMsg: TWinMsg): Longint;
  external 'DispatchMessageW@user32.dll stdcall';

// SebType's languages Setup sets up, as setup.ps1 -Languages takes them.
function Chosen: String;
begin
  Result := '';
  if WizardIsTaskSelected('en') then Result := Result + ',en';
  if WizardIsTaskSelected('zh') then Result := Result + ',zh';
  if WizardIsTaskSelected('wb') then Result := Result + ',wb';
  if WizardIsTaskSelected('ja') then Result := Result + ',ja';
  Delete(Result, 1, 1);
end;

function PowerShell(Arguments: String): String;
begin
  Result := '-NoProfile -NonInteractive -ExecutionPolicy Bypass -File "' + ExpandConstant('{app}\setup.ps1') + '" ' + Arguments;
end;

// A silent Setup or uninstall shows no message: /VERYSILENT without /SUPPRESSMSGBOXES still shows a
// SuppressibleMsgBox, which nobody can click when Setup runs in session 0, so Setup would never exit (#311).
function Silent: Boolean;
begin
  if IsUninstaller then
    Result := UninstallSilent
  else
    Result := WizardSilent;
end;

procedure Tell(Text: String; Typ: TMsgBoxType);
begin
  Log(Text);
  if not Silent then
    MsgBox(Text, Typ, MB_OK);
end;

// /NOUSERSTEPS: the Configurator's update (#422, update-user.ps1) runs Setup elevated, so the original
// user may be the administrator who approved UAC; it runs the person's steps itself, as them.
function NoUserSteps: Boolean;
var
  I: Integer;
begin
  Result := False;
  for I := 1 to ParamCount do
    if CompareText(ParamStr(I), '/NOUSERSTEPS') = 0 then
      Result := True;
end;

// True when the caller explicitly passed /TASKS=... or /MERGETASKS=... on Setup's command line.
function HasExplicitTasks: Boolean;
var
  I: Integer;
  P: String;
begin
  Result := False;
  for I := 1 to ParamCount do
  begin
    P := Uppercase(ParamStr(I));
    if (Pos('/TASKS=', P) = 1) or (Pos('/MERGETASKS=', P) = 1) then
      Result := True;
  end;
end;

// Runs a setup.ps1 step; on failure says so (logged only in a silent run) and makes Setup's exit code 1.
procedure Step(Name, Arguments, LogFile: String; AsOriginalUser: Boolean);
var
  Code: Integer;
  Ok: Boolean;
begin
  if AsOriginalUser then
    Ok := ExecAsOriginalUser('powershell.exe', PowerShell(Arguments), '', SW_HIDE, ewWaitUntilTerminated, Code)
  else
    Ok := Exec('powershell.exe', PowerShell(Arguments), '', SW_HIDE, ewWaitUntilTerminated, Code);
  // 2: done, but learned words the sync couldn't send were kept rather than deleted (setup.ps1, #271).
  if Ok and (Code = 2) then
    Tell(FmtMessage(CustomMessage('Kept'), ['%LOCALAPPDATA%\SebType\unsynced']), mbInformation)
  else if not Ok or (Code <> 0) then
  begin
    Log(Format('setup.ps1 %s failed: %d', [Arguments, Code]));
    FailCode := 1;
    if WasInstalled then
      Tell(FmtMessage(CustomMessage('UpdateFailed'), [Name, IntToStr(Code), LogFile]), mbError)
    else
      Tell(FmtMessage(CustomMessage('Failed'), [Name, IntToStr(Code), LogFile]), mbError);
  end;
end;

procedure Restyle(C: TNewStaticText; FontName: String; Size: Integer; Colour: TColor);
begin
  C.StyleElements := C.StyleElements - [seFont];
  if FontName <> '' then
    C.Font.Name := FontName;
  if Size > 0 then
    C.Font.Size := Size;
  C.Font.Color := Colour;
end;

// Headings in the app's fonts: Jersey 10 for English. It has no Chinese or Japanese letters, so those
// get their own system font, bold, in the same berry.
procedure Heading(C: TNewStaticText; Size: Integer);
begin
  if ActiveLanguage = 'en' then
    Restyle(C, 'Jersey 10', Size, Berry)
  else
  begin
    if ActiveLanguage = 'zh' then
      Restyle(C, 'Microsoft YaHei UI', Size * 2 div 3, Berry)
    else
      Restyle(C, 'Yu Gothic UI', Size * 2 div 3, Berry);
    C.Font.Style := [fsBold];
  end;
end;

// Body text in Nunito where it is English only (Nunito has no CJK letters), else the dialog font.
procedure Body(C: TNewStaticText);
begin
  if ActiveLanguage = 'en' then
    Restyle(C, 'Nunito', 0, Ink)
  else
    Restyle(C, '', 0, Ink);
end;

// The app's fonts, loaded from {tmp} for this process only. A loaded font file can't be deleted, so they
// are let go before Setup or the uninstaller removes {tmp}, and never loaded from {app}.
procedure LoadFonts;
begin
  AddFontResourceEx(ExpandConstant('{tmp}\Jersey10-Regular.ttf'), FR_PRIVATE, 0);
  AddFontResourceEx(ExpandConstant('{tmp}\Nunito-Bold.ttf'), FR_PRIVATE, 0);
end;

procedure UnloadFonts;
begin
  RemoveFontResourceEx(ExpandConstant('{tmp}\Jersey10-Regular.ttf'), FR_PRIVATE, 0);
  RemoveFontResourceEx(ExpandConstant('{tmp}\Nunito-Bold.ttf'), FR_PRIVATE, 0);
end;

function Scale: String;
begin
  if ScaleX(100) >= 150 then Result := '2' else Result := '1';
end;

procedure InitializeWizard;
begin
  ExtractTemporaryFile('Jersey10-Regular.ttf');
  ExtractTemporaryFile('Nunito-Bold.ttf');
  LoadFonts;
  Heading(WizardForm.WelcomeLabel1, 24);
  Heading(WizardForm.PageNameLabel, 16);
  WizardForm.WelcomeLabel1.Height := ScaleY(40);
  WizardForm.WelcomeLabel2.Top := WizardForm.WelcomeLabel1.Top + ScaleY(44);
  WizardForm.PageNameLabel.Top := WizardForm.PageNameLabel.Top - ScaleY(6);
  WizardForm.PageNameLabel.Height := WizardForm.PageNameLabel.Height + ScaleY(8);
  Body(WizardForm.WelcomeLabel2);
  Body(WizardForm.PageDescriptionLabel);
  Body(WizardForm.SelectTasksLabel);
  Body(WizardForm.FilenameLabel);
  Restyle(WizardForm.StatusLabel, '', 0, Ink);
  if WasInstalled then
  begin
    WizardForm.Caption := CustomMessage('UpdateWindowTitle');
    WizardForm.WelcomeLabel1.Caption := CustomMessage('UpdateWelcomeLabel1');
    WizardForm.WelcomeLabel2.Caption := CustomMessage('UpdateWelcomeLabel2');
  end;
end;

// The setup wizard after the file copy, unless Setup runs silently, for an update (/NOUSERSTEPS) or failed.
function UserWizard: Boolean;
begin
  Result := not Silent and not NoUserSteps and (FailCode = 0);
end;

function SilentCommon: Boolean;
begin
  Result := Silent and not NoUserSteps and (FailCode = 0);
end;

function UpgradeFlag(Param: String): String;
begin
  if WasInstalled then
    Result := ' --upgrade'
  else
    Result := '';
end;

function InitializeSetup: Boolean;
begin
  WasInstalled := RegKeyExists(HKLM, 'SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\{5C1E7A52-3D8B-4F7E-9E0B-7B3B5A1C7354}_is1');
  Result := True;
end;

// An upgrade just upgrades (#703): no Welcome and no languages page, the languages chosen last time
// (UsePreviousTasks), and the setup wizard only if its ready check finds something to do.
function ShouldSkipPage(PageID: Integer): Boolean;
begin
  Result := WasInstalled and ((PageID = wpWelcome) or (PageID = wpSelectTasks));
end;

function NextButtonClick(CurPageID: Integer): Boolean;
begin
  Result := True;
  if (CurPageID = wpSelectTasks) and (Chosen = '') then
  begin
    Tell(CustomMessage('NoLanguage'), mbInformation);
    Result := False;
  end;
end;

procedure CurPageChanged(CurPageID: Integer);
begin
  if CurPageID = wpSelectTasks then
    WizardForm.NextButton.Caption := SetupMessage(msgButtonInstall);
  if (CurPageID = wpInstalling) and WasInstalled then
  begin
    WizardForm.PageNameLabel.Caption := CustomMessage('UpdateWizardInstalling');
    WizardForm.PageDescriptionLabel.Caption := CustomMessage('UpdateInstallingLabel');
  end;
  // With every page before it skipped, Setup stops on Ready despite DisableReadyPage (the wizard is still hidden
  // then, and Inno's ClickToStartPage never goes past Ready): an upgrade clicks its Install itself (#703). Posted,
  // so it's handled once the wizard shows; the click a button tells its parent (WM_COMMAND), which VCL takes
  // in the background too, unlike BM_CLICK's mouse messages.
  // Not silently: Setup clicks through every page itself then, and the posted click would be handled while
  // PrepareToInstall's Exec waits, starting the install again inside it.
  if WasInstalled and not WizardSilent and (CurPageID = wpReady) then
    PostMessage(WizardForm.NextButton.Parent.Handle, $0111, 0, WizardForm.NextButton.Handle);
end;

// The servers stop so their files can be replaced: SebType's saves the learned words first, for the
// person running Setup (the uninstaller runs as them, and can't run anything as the original user);
// other users' stop as they are (learned words are WAL-appended as they come).
procedure StopServers(AsOriginalUser: Boolean);
var
  Code: Integer;
begin
  // With /NOUSERSTEPS the person's own server has saved and quit already (update-user.ps1).
  if FileExists(ExpandConstant('{app}\sebtype-server.exe')) and not (AsOriginalUser and NoUserSteps) then begin
    // Upgrading from a pre-#564 librime install: ask the old server to snapshot its Rime userdb before exit.
    if FileExists(ExpandConstant('{app}\rime.dll')) then begin
      if AsOriginalUser then
        ExecAsOriginalUser(ExpandConstant('{app}\sebtype-server.exe'), '/sync', '', SW_HIDE, ewWaitUntilTerminated, Code)
      else
        Exec(ExpandConstant('{app}\sebtype-server.exe'), '/sync', '', SW_HIDE, ewWaitUntilTerminated, Code);
    end;
    if AsOriginalUser then
      ExecAsOriginalUser(ExpandConstant('{app}\sebtype-server.exe'), '/quit', '', SW_HIDE, ewWaitUntilTerminated, Code)
    else
      Exec(ExpandConstant('{app}\sebtype-server.exe'), '/quit', '', SW_HIDE, ewWaitUntilTerminated, Code);
  end;
  Exec('taskkill.exe', '/f /im sebtype-server.exe', '', SW_HIDE, ewWaitUntilTerminated, Code);
  Log('taskkill sebtype-server.exe: ' + IntToStr(Code));  // 0 stopped, 128 none running
  // Mozc's own server, from SebType before #233: SebType's /quit above had it save the learned words.
  Exec('taskkill.exe', '/f /im mozc_server.exe', '', SW_HIDE, ewWaitUntilTerminated, Code);
  Log('taskkill mozc_server.exe: ' + IntToStr(Code));
end;
// A loaded file can't be replaced but can be renamed: the new one goes in its place, apps load it when they
// next start, and the next Setup deletes the old one. Servers count too: a running app's text service starts
// its server again at its next key. Not deleted at the next restart: a rename pending in its folder makes
// the next Setup ask for a restart first.
procedure MoveAside(Path: String);
var
  Old: String;
  N: Integer;
begin
  if not FileExists(Path) then
    Exit;
  N := 0;
  repeat
    N := N + 1;
    Old := Path + '.' + IntToStr(N) + '.old';
  until not FileExists(Old) or DeleteFile(Old);
  if not RenameFile(Path, Old) then
    Log('could not move aside ' + Path);
end;
function PrepareToInstall(var NeedsRestart: Boolean): String;
begin
  StopServers(True);
  MoveAside(ExpandConstant('{app}\sebtype.dll'));
  MoveAside(ExpandConstant('{app}\x86\sebtype.dll'));
  MoveAside(ExpandConstant('{app}\sebtype-en.dll'));
  MoveAside(ExpandConstant('{app}\x86\sebtype-en.dll'));
  MoveAside(ExpandConstant('{app}\sebtype-server.exe'));
  MoveAside(ExpandConstant('{app}\zh.dict'));
  MoveAside(ExpandConstant('{app}\wb86.dict'));
  MoveAside(ExpandConstant('{app}\ja.dict'));
  MoveAside(ExpandConstant('{app}\chinese.sblm'));
  MoveAside(ExpandConstant('{app}\japanese.sblm'));
  MoveAside(ExpandConstant('{app}\rime.dll'));
  MoveAside(ExpandConstant('{app}\sebtype-mozc.dll'));
  // Mozc's own server and its C++ runtime, from SebType before #233 ([InstallDelete] deletes them)
  MoveAside(ExpandConstant('{app}\mozc_server.exe'));
  MoveAside(ExpandConstant('{app}\msvcp140.dll'));
  MoveAside(ExpandConstant('{app}\msvcp140_1.dll'));
  MoveAside(ExpandConstant('{app}\msvcp140_2.dll'));
  MoveAside(ExpandConstant('{app}\vcruntime140.dll'));
  MoveAside(ExpandConstant('{app}\vcruntime140_1.dll'));
  Result := '';
end;
// Keep Setup visible with a marquee until the Configurator setup wizard window is ready (#933),
// then close seamlessly without a blank gap.
procedure LaunchWizardAndWait;
var
  EventName: String;
  SD: Cardinal;
  SA: TSecurityAttributes;
  hEvent: THandle;
  Params: String;
  Code: Integer;
  StartTick, Elapsed, WaitRes: Cardinal;
  Msg: TWinMsg;
begin
  WizardForm.StatusLabel.Caption := CustomMessage('OpeningWizard');
  WizardForm.ProgressGauge.Style := npbstMarquee;
  while PeekMessageW(Msg, 0, 0, 0, PM_REMOVE) do
  begin
    TranslateMessage(Msg);
    DispatchMessageW(Msg);
  end;

  EventName := 'Local\SebTypeWizardReady-' + IntToStr(GetCurrentProcessId) + '-' + IntToStr(GetTickCount);
  SD := 0;
  // Grant SYNCHRONIZE (0x00100000) | EVENT_MODIFY_STATE (0x00000002) to Authenticated Users.
  if not ConvertStringSecurityDescriptorToSecurityDescriptorW('D:(A;;0x00100002;;;AU)', SDDL_REVISION_1, SD, 0) then
  begin
    Log('ConvertStringSecurityDescriptorToSecurityDescriptorW failed; using default SD');
    SD := 0;
  end;

  SA.nLength := SizeOf(SA);
  SA.lpSecurityDescriptor := SD;
  SA.bInheritHandle := 0;
  hEvent := CreateEventW(SA, True, False, EventName);
  if hEvent = 0 then
    Log('CreateEventW failed for ' + EventName);

  Params := '--setup-after-install --lang ' + ActiveLanguage + UpgradeFlag('') + ' --ready-event "' + EventName + '"';
  try
    if ExecAsOriginalUser(ExpandConstant('{app}\sebtype-configurator.exe'), Params, '', SW_SHOWNORMAL, ewNoWait, Code) then
    begin
      Log('Parameters: ' + Params);
      if hEvent <> 0 then
      begin
        StartTick := GetTickCount;
        repeat
          WaitRes := WaitForSingleObject(hEvent, 50);
          while PeekMessageW(Msg, 0, 0, 0, PM_REMOVE) do
          begin
            TranslateMessage(Msg);
            DispatchMessageW(Msg);
          end;
          Elapsed := GetTickCount - StartTick;
        until (WaitRes = WAIT_OBJECT_0) or (WaitRes = WAIT_FAILED) or (Elapsed >= 20000);
      end;
    end
    else
      Log('ExecAsOriginalUser failed for sebtype-configurator.exe: ' + IntToStr(Code));
  finally
    if hEvent <> 0 then
      CloseHandle(hEvent);
    if SD <> 0 then
      LocalFree(SD);
  end;
end;

procedure CurStepChanged(CurStep: TSetupStep);
begin
  if CurStep <> ssPostInstall then
    Exit;
  if WasInstalled then
    WizardForm.StatusLabel.Caption := CustomMessage('UpdateEngines')
  else
    WizardForm.StatusLabel.Caption := CustomMessage('Engines');
  StopServers(True);  // one an app started again from the old files since PrepareToInstall
  // How the account is before SebType, saved before the machine step changes it.
  if not NoUserSteps then
    Step('-User -Save', '-User -Save', '%LOCALAPPDATA%\SebType\setup.log', True);
  Step('-Machine', '-Machine -Languages ' + Chosen + ' -Log "' + ExpandConstant('{app}\setup.log') + '"',
    ExpandConstant('{app}\setup.log'), False);
  // The account of the person who started Setup, not the administrator's it may run as.
  if NoUserSteps then
    Exit;
  if WasInstalled then
    WizardForm.StatusLabel.Caption := CustomMessage('UpdateAccount')
  else
    WizardForm.StatusLabel.Caption := CustomMessage('Account');
  // On an upgrade without an explicit /TASKS= override, omit -Languages so setup.ps1 -User carries
  // forward the user's Chosen languages from setup.json (preserving Wubi enabled in Configurator or
  // migrated from Scheme=wubi86) instead of reverting to Inno's stale saved tasks.
  if WasInstalled and not HasExplicitTasks then
    Step('-User', '-User', '%LOCALAPPDATA%\SebType\setup.log', True)
  else
    Step('-User', '-User -Languages ' + Chosen, '%LOCALAPPDATA%\SebType\setup.log', True);
  if UserWizard then
    LaunchWizardAndWait;
end;
function GetCustomSetupExitCode: Integer;
begin
  Result := FailCode;
end;

procedure DeinitializeSetup;
begin
  UnloadFonts;
end;

procedure InitializeUninstallProgressForm;
var
  Look: String;
  Cloth: TBitmapImage;
begin
  Look := ExpandConstant('{app}\look');
  UninstallProgressForm.WizardSmallBitmapImage.PngImage.LoadFromFile(Look + '\small-' + Scale + '.png');
  Cloth := TBitmapImage.Create(UninstallProgressForm);
  Cloth.PngImage.LoadFromFile(Look + '\cloth.png');
  WizardSetBackImage([Cloth.PngImage], True, True, 255);
  FileCopy(Look + '\Jersey10-Regular.ttf', ExpandConstant('{tmp}\Jersey10-Regular.ttf'), False);
  FileCopy(Look + '\Nunito-Bold.ttf', ExpandConstant('{tmp}\Nunito-Bold.ttf'), False);
  LoadFonts;
  Heading(UninstallProgressForm.PageNameLabel, 16);
  UninstallProgressForm.PageNameLabel.Top := UninstallProgressForm.PageNameLabel.Top - ScaleY(6);
  UninstallProgressForm.PageNameLabel.Height := UninstallProgressForm.PageNameLabel.Height + ScaleY(8);
  Body(UninstallProgressForm.PageDescriptionLabel);
  Restyle(UninstallProgressForm.StatusLabel, '', 0, Ink);
end;

// What apps still have loaded (the text service, until they close) goes to %TEMP%, as a rename on the same
// drive can: no restart, and nothing pending in the folder to stop a new Setup. If %TEMP% is on another
// drive, fall back to a same-volume sibling *.old name (skipping files already ending in .old) and schedule
// removal on reboot via RestartReplace when the file cannot be deleted right away.
procedure MoveOut(Dir: String);
var
  F: TFindRec;
  N, M: Integer;
  Path, Old, Tick: String;
begin
  N := 0;
  if FindFirst(Dir + '\*', F) then
    try
      repeat
        if (F.Attributes and FILE_ATTRIBUTE_DIRECTORY = 0) and (Pos('unins', F.Name) <> 1) then
        begin
          Path := Dir + '\' + F.Name;
          if not DeleteFile(Path) then
          begin
            N := N + 1;
            Old := ExpandConstant('{%TEMP}\SebType-') +
              GetDateTimeString('yyyymmddhhnnss', #0, #0) + '-' + IntToStr(N) + '-' + F.Name;
            if not RenameFile(Path, Old) then
            begin
              if CompareText(ExtractFileExt(F.Name), '.old') = 0 then
              begin
                Log('scheduling reboot removal for ' + Path);
                RestartReplace(Path, '');
              end
              else
              begin
                Tick := IntToStr(GetTickCount);
                M := 0;
                repeat
                  M := M + 1;
                  Old := Path + '.' + Tick + '-' + IntToStr(M) + '.old';
                until not FileExists(Old) or DeleteFile(Old);
                if RenameFile(Path, Old) then
                begin
                  if (not DeleteFile(Old)) and FileExists(Old) then
                  begin
                    Log('scheduling reboot removal for ' + Old);
                    RestartReplace(Old, '');
                  end;
                end
                else
                begin
                  Log('could not move out ' + Path + '; scheduling reboot removal');
                  RestartReplace(Path, '');
                end;
              end;
            end;
          end;
        end;
      until not FindNext(F);
    finally
      FindClose(F);
    end;
end;

// The text service an app has loaded can't be deleted, which the uninstaller would report as not removed: it
// moves out to %TEMP% (or a same-volume sibling *.old name if %TEMP% is on another drive) where the app keeps
// it, and an unloaded copy takes its place for the uninstaller to unregister and delete. Where no app has it,
// the moved one is deleted at once; if a same-volume fallback file is still locked, schedule removal on
// reboot via RestartReplace so uninstall doesn't leave it behind.
procedure MoveOutLoaded(Path, Tag: String);
var
  Old, Tick: String;
  N: Integer;
  SameVolume: Boolean;
begin
  if not FileExists(Path) then
    Exit;
  SameVolume := False;
  Old := ExpandConstant('{%TEMP}\SebType-') + GetDateTimeString('yyyymmddhhnnss', #0, #0) + '-' + Tag + ExtractFileName(Path);
  if not RenameFile(Path, Old) then begin
    SameVolume := True;
    Tick := IntToStr(GetTickCount);
    N := 0;
    repeat
      N := N + 1;
      Old := Path + '.' + Tick + '-' + IntToStr(N) + '.old';
    until not FileExists(Old) or DeleteFile(Old);
    if not RenameFile(Path, Old) then begin
      Log('could not move out loaded ' + Path);
      Exit;
    end;
  end;
  if not FileCopy(Old, Path, False) then
    Log('could not copy back ' + Path);
  if (not DeleteFile(Old)) and SameVolume and FileExists(Old) then begin
    Log('scheduling reboot removal for ' + Old);
    RestartReplace(Old, '');
  end;
end;

// What else runs from {app}, for every user: the Configurator, a scheduled --sync or
// --check-updates. A running exe can't be deleted, and the Configurator works in {app} ([Run]), which keeps
// the folder from going (#642). The uninstaller has no Restart Manager step to close them, so this stops
// them; the servers stop first, with /quit, so that they save the learned words. Not the uninstaller's
// unins000.exe.
procedure StopApps;
var
  Code: Integer;
  App: String;
begin
  App := ExpandConstant('{app}');
  StringChangeEx(App, '''', '''''', True);  // in a PowerShell string: ' doubled
  ExecAndLogOutput('powershell.exe', '-NoProfile -NonInteractive -Command "$app = ''' + App + '\'';' +
    ' $p = @(Get-CimInstance Win32_Process | Where-Object { $_.ExecutablePath -and $_.ExecutablePath.StartsWith($app, ''OrdinalIgnoreCase'') -and $_.Name -notlike ''unins*'' });' +
    ' foreach ($x in $p) { ''stopping '' + $x.Name + '' '' + $x.ProcessId; Stop-Process -Id $x.ProcessId -Force -ErrorAction SilentlyContinue };' +
    ' foreach ($x in $p) { Wait-Process -Id $x.ProcessId -Timeout 10 -ErrorAction SilentlyContinue }"',
    '', SW_HIDE, ewWaitUntilTerminated, Code, nil);
end;

// The uninstaller runs elevated as the person removing SebType, whose account it puts back. The servers
// stop first: a running one writes its folder again, so the account is put back only once they are gone.
// So does the Configurator: one left open would make the sync task again (#642).
procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
begin
  if CurUninstallStep = usPostUninstall then begin
    StopServers(False);
    StopApps;
    DeleteFile(ExpandConstant('{app}\uninstalling'));
    MoveOut(ExpandConstant('{app}\x86'));
    MoveOut(ExpandConstant('{app}'));
    // The uninstaller tried to remove {app} before this step, while those files were still in it.
    if (not RemoveDir(ExpandConstant('{app}\x86'))) and DirExists(ExpandConstant('{app}\x86')) then begin
      Log('scheduling reboot removal for ' + ExpandConstant('{app}\x86'));
      RestartReplace(ExpandConstant('{app}\x86'), '');
    end;
    if (not RemoveDir(ExpandConstant('{app}'))) and DirExists(ExpandConstant('{app}')) then begin
      Log('scheduling reboot removal for ' + ExpandConstant('{app}'));
      RestartReplace(ExpandConstant('{app}'), '');
    end;
  end;
  if CurUninstallStep <> usUninstall then
    Exit;
  UninstallProgressForm.StatusLabel.Caption := CustomMessage('Undoing');
  // Apps' text services start no server from here on (an app did while the account was put back, and the
  // server and Mozc's were running when their files were deleted).
  SaveStringToFile(ExpandConstant('{app}\uninstalling'), '', False);
  StopServers(False);
  StopApps;
  UninstallProgressForm.ProgressBar.Position := UninstallProgressForm.ProgressBar.Max div 3;
  Step('-Machine -Undo', '-Machine -Undo -Log "' + ExpandConstant('{app}\setup.log') + '"', ExpandConstant('{app}\setup.log'), False);
  UninstallProgressForm.ProgressBar.Position := UninstallProgressForm.ProgressBar.Max * 2 div 3;
  Step('-User -Undo', '-User -Undo', '%LOCALAPPDATA%\SebType\setup.log', False);
  StopServers(False);
  MoveOutLoaded(ExpandConstant('{app}\sebtype.dll'), '');
  MoveOutLoaded(ExpandConstant('{app}\x86\sebtype.dll'), 'x86-');
  MoveOutLoaded(ExpandConstant('{app}\sebtype-en.dll'), '');
  MoveOutLoaded(ExpandConstant('{app}\x86\sebtype-en.dll'), 'x86-');
end;

procedure DeinitializeUninstall;
begin
  UnloadFonts;
end;

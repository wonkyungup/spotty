; Spotty installer for Windows (Inno Setup 6).
;
; Build from the repository root after `cargo build --release`:
;   iscc /DAppVersion=1.0.3 installer\spotty.iss
; The installer lands in target\installer\Spotty-Setup-<version>-x64.exe. For
; ARM64, build with --target aarch64-pc-windows-msvc and pass
;   /DArch=arm64 /DSourceExe=..\target\aarch64-pc-windows-msvc\release\spotty.exe
;
; It installs for all users under Program Files (one UAC prompt), and sets up
; the scheduled task that starts Spotty as administrator, so the first start
; needs no prompt of its own. Uninstalling removes the task and the sign-in
; entry, and asks whether to delete the settings and the saved index.

#ifndef AppVersion
  #define AppVersion "1.0.3"
#endif
#ifndef Arch
  #define Arch "x64"
#endif
#ifndef SourceExe
  #define SourceExe "..\target\release\spotty.exe"
#endif

[Setup]
; Never change AppId: upgrades and the uninstaller find Spotty by it.
AppId={{491469F6-1C26-4BFF-B030-9920B29CE96F}
AppName=Spotty
AppVersion={#AppVersion}
AppVerName=Spotty {#AppVersion}
AppPublisher=Spotty
AppPublisherURL=https://github.com/wonkyungup/spotty
AppSupportURL=https://github.com/wonkyungup/spotty/issues
AppUpdatesURL=https://github.com/wonkyungup/spotty/releases
VersionInfoVersion={#AppVersion}
DefaultDirName={autopf}\Spotty
DefaultGroupName=Spotty
DisableProgramGroupPage=yes
PrivilegesRequired=admin
#if Arch == "arm64"
ArchitecturesAllowed=arm64
ArchitecturesInstallIn64BitMode=arm64
#else
; x64compatible also lets it run on ARM64 Windows, emulated.
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
#endif
MinVersion=10.0
SetupIconFile=..\crates\spotty-app\assets\spotty.ico
UninstallDisplayIcon={app}\spotty.exe
UninstallDisplayName=Spotty
OutputDir=..\target\installer
OutputBaseFilename=Spotty-Setup-{#AppVersion}-{#Arch}
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern
; Spotty is closed by PrepareToInstall below, not through Restart Manager.
CloseApplications=no
; The sign-in entry is the installing user's, as Spotty itself writes it.
UsedUserAreasWarning=no

[Languages]
Name: "en"; MessagesFile: "compiler:Default.isl"
Name: "ko"; MessagesFile: "compiler:Languages\Korean.isl"
Name: "ja"; MessagesFile: "compiler:Languages\Japanese.isl"
; Inno Setup ships Chinese only as an unofficial translation, kept here
; (from jrsoftware/issrc, tag is-6_7_4, Files/Languages/Unofficial).
Name: "zh"; MessagesFile: "languages\ChineseSimplified.isl"

[CustomMessages]
en.StartAtSignIn=Start Spotty when I sign in to Windows
ko.StartAtSignIn=Windows에 로그인할 때 Spotty 시작
ja.StartAtSignIn=Windows へのサインイン時に Spotty を起動する
zh.StartAtSignIn=登录 Windows 时启动 Spotty
en.SettingUp=Setting up Spotty to start as administrator...
ko.SettingUp=Spotty가 관리자 권한으로 시작되도록 설정하는 중...
ja.SettingUp=Spotty を管理者として起動するよう設定しています...
zh.SettingUp=正在将 Spotty 设置为以管理员身份启动...
en.DeleteData=Also delete Spotty's settings and saved index?%n%n%1
ko.DeleteData=Spotty의 설정과 저장된 인덱스도 삭제할까요?%n%n%1
ja.DeleteData=Spotty の設定と保存されたインデックスも削除しますか?%n%n%1
zh.DeleteData=是否同时删除 Spotty 的设置和已保存的索引?%n%n%1

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked
Name: "autostart"; Description: "{cm:StartAtSignIn}"; Flags: unchecked

[Files]
Source: "{#SourceExe}"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\LICENSE"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\Spotty"; Filename: "{app}\spotty.exe"
Name: "{autodesktop}\Spotty"; Filename: "{app}\spotty.exe"; Tasks: desktopicon

[Registry]
; The same value Spotty's own "Start with Windows" writes.
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: string; ValueName: "Spotty"; ValueData: """{app}\spotty.exe"" --background"; Tasks: autostart; Flags: uninsdeletevalue

[Run]
Filename: "{app}\spotty.exe"; Parameters: "--register-task"; StatusMsg: "{cm:SettingUp}"; Flags: runhidden waituntilterminated
; Started as the signed-in user, it hands over to the task: no UAC prompt.
Filename: "{app}\spotty.exe"; Description: "{cm:LaunchProgram,Spotty}"; Flags: nowait postinstall skipifsilent runasoriginaluser

[UninstallRun]
Filename: "{sys}\taskkill.exe"; Parameters: "/F /IM spotty.exe"; Flags: runhidden waituntilterminated; RunOnceId: "StopSpotty"
Filename: "{app}\spotty.exe"; Parameters: "--unregister-task"; Flags: runhidden waituntilterminated; RunOnceId: "RemoveTask"

[Code]
procedure StopSpotty();
var
  Code: Integer;
begin
  Exec(ExpandConstant('{sys}\taskkill.exe'), '/F /IM spotty.exe', '', SW_HIDE, ewWaitUntilTerminated, Code);
  Sleep(500);
end;

// An older Spotty still running (often in the notification area) would keep
// spotty.exe locked.
function PrepareToInstall(var NeedsRestart: Boolean): String;
begin
  StopSpotty();
  Result := '';
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  Data: String;
begin
  if CurUninstallStep = usPostUninstall then
  begin
    Data := ExpandConstant('{localappdata}\Spotty');
    if DirExists(Data) and not UninstallSilent() then
      if MsgBox(FmtMessage(CustomMessage('DeleteData'), [Data]), mbConfirmation, MB_YESNO or MB_DEFBUTTON2) = IDYES then
        DelTree(Data, True, True, True);
  end;
end;

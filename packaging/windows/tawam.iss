; Inno Setup script for the Windows installer (the release workflow builds it):
;
;   iscc /DAppVersion=1.2.0 /DBundle=app\build\windows\x64\runner\Release packaging\windows\tawam.iss
;
; Asks who to install for. Just me needs no administrator and goes to
; %LOCALAPPDATA%\Programs\Tawam; all users goes to Program Files. Offers to start
; tawamd at sign-in (the same Run value the app's own setting uses) and to make
; Tawam open phone numbers. The Tawam camera is offered for all users only: it's
; registered for the whole machine and loads into any app that lists cameras,
; elevated ones too, so its DLL must sit where only administrators can write.

#ifndef AppVersion
  #define AppVersion "0.0.0"
#endif
#ifndef Bundle
  #define Bundle "..\..\app\build\windows\x64\runner\Release"
#endif
; Windows' file version takes numbers only: 1.0.0-rc1 -> 1.0.0.
#define Dash Pos("-", AppVersion)
#if Dash > 0
  #define NumericVersion Copy(AppVersion, 1, Dash - 1)
#else
  #define NumericVersion AppVersion
#endif
#define AppId "app.tawam.Desktop"

[Setup]
AppId={{30E5BDE9-ACBB-4A03-8ED4-9B3325581735}
AppName=Tawam
AppVersion={#AppVersion}
AppVerName=Tawam {#AppVersion}
AppPublisher=Kimagy
AppPublisherURL=https://tawam.app
AppSupportURL=https://github.com/tawam-app/tawam/issues
AppUpdatesURL=https://github.com/tawam-app/tawam/releases
AppCopyright=Copyright (C) 2026 Kimagy. GPL-3.0-or-later.
VersionInfoVersion={#NumericVersion}
; As text, the version as tagged (1.0.0-rc1), like the programs inside: code
; signing checks they match (docs/code-signing.md).
VersionInfoTextVersion={#AppVersion}
VersionInfoProductTextVersion={#AppVersion}
DefaultDirName={autopf}\Tawam
DisableProgramGroupPage=yes
; The camera's safety rests on the folder: see CameraAllowed.
DisableDirPage=yes
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog commandline
; For all users, autostart still goes to the installing user's own Run value.
UsedUserAreasWarning=no
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0
SetupIconFile=..\..\app\windows\runner\resources\app_icon.ico
UninstallDisplayIcon={app}\tawam.exe
UninstallDisplayName=Tawam
WizardStyle=modern
Compression=lzma2/max
SolidCompression=yes
OutputDir=..\..\dist
OutputBaseFilename=tawam-{#AppVersion}-windows-x64-setup
; tawamd and the window are closed by [Code] below, before files are replaced.
CloseApplications=no

[Tasks]
Name: autostart; Description: "Start Tawam when I sign in, so the phone stays connected"
Name: camera; Description: "Register the Tawam camera for video call apps"; Flags: unchecked; Check: CameraAllowed

[Files]
Source: "{#Bundle}\*"; Excludes: "tawam_camera.dll"; DestDir: "{app}"; Flags: ignoreversion recursesubdirs createallsubdirs
; Registered if asked for, and unregistered again by the uninstaller. An app may
; have it loaded during an update, hence the restart flags. The camera window's
; sender needs the file either way.
Source: "{#Bundle}\tawam_camera.dll"; DestDir: "{app}"; Flags: ignoreversion regserver restartreplace uninsrestartdelete; Tasks: camera
Source: "{#Bundle}\tawam_camera.dll"; DestDir: "{app}"; Flags: ignoreversion; Tasks: not camera
Source: "..\..\LICENSE"; DestDir: "{app}"; DestName: "LICENSE.txt"; Flags: ignoreversion
; The Rust crates' notices (tawamd's and the app's library), from `just licenses`.
Source: "..\..\app\assets\licenses\rust.txt"; DestDir: "{app}"; DestName: "THIRD-PARTY-NOTICES.txt"; Flags: ignoreversion

[Icons]
; The same shortcut tawamd writes: it carries the app ID that toasts need.
Name: "{autoprograms}\Tawam"; Filename: "{app}\tawam.exe"; AppUserModelID: "{#AppId}"; Comment: "Your phone and desktop, twinned"

[Registry]
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: string; ValueName: "Tawam"; ValueData: """{app}\tawamd.exe"""; Tasks: autostart; Flags: uninsdeletevalue
; tel: links: Windows lists Tawam under "Choose defaults by link type", but
; only the user can make it the default there.
Root: HKA; Subkey: "Software\Classes\Tawam.tel"; ValueType: string; ValueData: "Phone number"; Flags: uninsdeletekey
Root: HKA; Subkey: "Software\Classes\Tawam.tel"; ValueType: string; ValueName: "URL Protocol"; ValueData: ""
Root: HKA; Subkey: "Software\Classes\Tawam.tel\DefaultIcon"; ValueType: string; ValueData: """{app}\tawam.exe"",0"
Root: HKA; Subkey: "Software\Classes\Tawam.tel\shell\open\command"; ValueType: string; ValueData: """{app}\tawam.exe"" ""%1"""
Root: HKA; Subkey: "Software\Tawam\Capabilities"; ValueType: string; ValueName: "ApplicationName"; ValueData: "Tawam"; Flags: uninsdeletekey
Root: HKA; Subkey: "Software\Tawam\Capabilities"; ValueType: string; ValueName: "ApplicationDescription"; ValueData: "Calls clicked phone numbers from your phone"
Root: HKA; Subkey: "Software\Tawam\Capabilities\URLAssociations"; ValueType: string; ValueName: "tel"; ValueData: "Tawam.tel"
Root: HKA; Subkey: "Software\RegisteredApplications"; ValueType: string; ValueName: "Tawam"; ValueData: "Software\Tawam\Capabilities"; Flags: uninsdeletevalue

[Run]
Filename: "ms-settings:defaultapps?registeredAppUser=Tawam"; Description: "Choose Tawam for phone numbers (opens Windows Settings)"; Flags: shellexec postinstall skipifsilent nowait
Filename: "{app}\tawam.exe"; Description: "Open Tawam"; Flags: postinstall skipifsilent nowait

[UninstallDelete]
; What tawamd writes for this user: its shortcut's stamp, Send to entries, the toasts' app ID.
Type: files; Name: "{userprograms}\Tawam.target"
Type: files; Name: "{userappdata}\Microsoft\Windows\SendTo\Tawam - *.lnk"

[Code]
// taskkill returns before the process has gone, and the uninstaller doesn't
// retry a file still in use: repeat until there's nothing left to kill (128).
procedure StopProgram(Name: String);
var
  Code, Tries: Integer;
begin
  Tries := 0;
  repeat
    Exec(ExpandConstant('{sys}\taskkill.exe'), '/F /IM ' + Name, '', SW_HIDE, ewWaitUntilTerminated, Code);
    Tries := Tries + 1;
    if Code = 0 then
      Sleep(250);
  until (Code <> 0) or (Tries >= 40);
end;

procedure StopTawam;
begin
  StopProgram('tawamd.exe');
  StopProgram('tawam.exe');
  Sleep(500);
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
begin
  StopTawam;
  Result := '';
end;

function InitializeUninstall: Boolean;
begin
  StopTawam;
  Result := True;
end;

// Installing for all users isn't enough: /DIR= can name a folder others can
// write to (anything new under C:\ is one). Program Files is not.
function CameraAllowed: Boolean;
var
  Root, Dir: String;
begin
  Root := Lowercase(ExpandConstant('{commonpf64}\'));
  Dir := Lowercase(WizardDirValue);
  Result := IsAdminInstallMode and (Pos(Root, Dir) = 1) and (Pos('..', Dir) = 0);
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
begin
  if CurUninstallStep = usPostUninstall then
    RegDeleteKeyIncludingSubkeys(HKCU, 'Software\Classes\AppUserModelId\{#AppId}');
end;

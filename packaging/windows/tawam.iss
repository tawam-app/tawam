; Inno Setup script for the Windows installer (the release workflow builds it):
;
;   iscc /DAppVersion=1.2.0 /DBundle=app\build\windows\x64\runner\Release packaging\windows\tawam.iss
;
; Installs for the current user, no administrator needed, to
; %LOCALAPPDATA%\Programs\Tawam. Offers to start tawamd at sign-in (the same
; Run value the app's own setting uses), to register the Tawam camera (that one
; step asks for administrator), and to make Tawam open phone numbers.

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
; The Tawam camera's DirectShow filter (app/windows/camera/camera.cpp).
#define CameraClsid "{{DEF8EC6B-376D-4C97-80FF-0C0940DAF1DF}"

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
DefaultDirName={autopf}\Tawam
DisableProgramGroupPage=yes
DisableDirPage=auto
PrivilegesRequired=lowest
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
Name: camera; Description: "Register the Tawam camera for video call apps (asks for administrator)"; Flags: unchecked

[Files]
Source: "{#Bundle}\*"; DestDir: "{app}"; Flags: ignoreversion recursesubdirs createallsubdirs
Source: "..\..\LICENSE"; DestDir: "{app}"; DestName: "LICENSE.txt"; Flags: ignoreversion
; The Rust crates' notices (tawamd's and the app's library), from `just licenses`.
Source: "..\..\app\assets\licenses\rust.txt"; DestDir: "{app}"; DestName: "THIRD-PARTY-NOTICES.txt"; Flags: ignoreversion

[Icons]
; The same shortcut tawamd writes: it carries the app ID that toasts need.
Name: "{userprograms}\Tawam"; Filename: "{app}\tawam.exe"; AppUserModelID: "{#AppId}"; Comment: "Your phone and desktop, twinned"

[Registry]
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: string; ValueName: "Tawam"; ValueData: """{app}\tawamd.exe"""; Tasks: autostart; Flags: uninsdeletevalue
; tel: links: Windows lists Tawam under "Choose defaults by link type", but
; only the user can make it the default there.
Root: HKCU; Subkey: "Software\Classes\Tawam.tel"; ValueType: string; ValueData: "Phone number"; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\Tawam.tel"; ValueType: string; ValueName: "URL Protocol"; ValueData: ""
Root: HKCU; Subkey: "Software\Classes\Tawam.tel\DefaultIcon"; ValueType: string; ValueData: """{app}\tawam.exe"",0"
Root: HKCU; Subkey: "Software\Classes\Tawam.tel\shell\open\command"; ValueType: string; ValueData: """{app}\tawam.exe"" ""%1"""
Root: HKCU; Subkey: "Software\Tawam\Capabilities"; ValueType: string; ValueName: "ApplicationName"; ValueData: "Tawam"; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Tawam\Capabilities"; ValueType: string; ValueName: "ApplicationDescription"; ValueData: "Calls clicked phone numbers from your phone"
Root: HKCU; Subkey: "Software\Tawam\Capabilities\URLAssociations"; ValueType: string; ValueName: "tel"; ValueData: "Tawam.tel"
Root: HKCU; Subkey: "Software\RegisteredApplications"; ValueType: string; ValueName: "Tawam"; ValueData: "Software\Tawam\Capabilities"; Flags: uninsdeletevalue

[Run]
Filename: "{sys}\regsvr32.exe"; Parameters: "/s ""{app}\tawam_camera.dll"""; Verb: runas; Flags: shellexec waituntilterminated; Tasks: camera; StatusMsg: "Registering the Tawam camera..."
Filename: "ms-settings:defaultapps?registeredAppUser=Tawam"; Description: "Choose Tawam for phone numbers (opens Windows Settings)"; Flags: shellexec postinstall skipifsilent nowait
Filename: "{app}\tawam.exe"; Description: "Open Tawam"; Flags: postinstall skipifsilent nowait

[UninstallRun]
Filename: "{sys}\regsvr32.exe"; Parameters: "/u /s ""{app}\tawam_camera.dll"""; Verb: runas; Flags: shellexec waituntilterminated; Check: CameraRegistered; RunOnceId: "UnregisterCamera"

[UninstallDelete]
; What tawamd writes for this user: its shortcut's stamp, Send to entries, the toasts' app ID.
Type: files; Name: "{userprograms}\Tawam.target"
Type: files; Name: "{userappdata}\Microsoft\Windows\SendTo\Tawam - *.lnk"

[Code]
procedure StopTawam;
var
  Code: Integer;
begin
  Exec(ExpandConstant('{sys}\taskkill.exe'), '/F /IM tawamd.exe /IM tawam.exe', '', SW_HIDE, ewWaitUntilTerminated, Code);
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

function CameraRegistered: Boolean;
begin
  Result := RegKeyExists(HKLM64, 'Software\Classes\CLSID\{#CameraClsid}');
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
begin
  if CurUninstallStep = usPostUninstall then
    RegDeleteKeyIncludingSubkeys(HKCU, 'Software\Classes\AppUserModelId\{#AppId}');
end;

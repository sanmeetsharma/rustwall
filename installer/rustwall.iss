#define MyAppName "RustWall"
#define MyAppVersion "0.3.1"
#define MyAppPublisher "Sanmeet Sharma"
#define MyAppURL "https://github.com/sanmeetsharma/rustwall"
#define MyAppExeName "rustwall.exe"
#ifndef ExePath
  #define ExePath "..\target\release\rustwall.exe"
#endif

[Setup]
AppId={{D9C6A342-93D4-4F81-8E64-5D4F2E8B9011}
AppName={#MyAppName}
AppVersion={#MyAppVersion}
AppPublisher={#MyAppPublisher}
AppPublisherURL={#MyAppURL}
AppSupportURL={#MyAppURL}
AppUpdatesURL={#MyAppURL}
DefaultDirName={localappdata}\Programs\{#MyAppName}
DefaultGroupName={#MyAppName}
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog
OutputDir=..\dist
OutputBaseFilename=RustWall-Setup-{#MyAppVersion}
SetupIconFile=..\assets\rustwall.ico
UninstallDisplayIcon={app}\rustwall.ico
Compression=lzma2/ultra64
SolidCompression=yes
WizardStyle=modern
AppMutex=Local\RustWallSingleInstanceMutex
CloseApplications=yes
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked
Name: "startup"; Description: "Start {#MyAppName} automatically when Windows starts"; GroupDescription: "Startup:"

[Files]
Source: "{#ExePath}"; DestDir: "{app}"; DestName: "{#MyAppExeName}"; Flags: ignoreversion
Source: "..\assets\rustwall.ico"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\README.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\LICENSE"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{group}\{#MyAppName}"; Filename: "{app}\{#MyAppExeName}"; IconFilename: "{app}\rustwall.ico"
Name: "{group}\Uninstall {#MyAppName}"; Filename: "{uninstallexe}"
Name: "{autodesktop}\{#MyAppName}"; Filename: "{app}\{#MyAppExeName}"; IconFilename: "{app}\rustwall.ico"; Tasks: desktopicon

[Registry]
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: string; ValueName: "RustWall"; ValueData: """{app}\{#MyAppExeName}"""; Flags: uninsdeletevalue; Tasks: startup

[Run]
Filename: "{app}\{#MyAppExeName}"; Description: "{cm:LaunchProgram,{#StringChange(MyAppName, '&', '&&')}}"; Flags: nowait postinstall skipifsilent

[UninstallRun]
Filename: "{app}\{#MyAppExeName}"; Parameters: "--quit"; Flags: runhidden waituntilterminated; RunOnceId: "StopRustWall"

[Code]
const
  WM_CLOSE = $0010;

procedure CloseRunningRustWall();
var
  Hwnd: HWND;
  Attempts: Integer;
  ResultCode: Integer;
begin
  if CheckForMutexes('Local\RustWallSingleInstanceMutex') then
  begin
    Hwnd := FindWindowByClassName('RustWallControllerClass');
    if Hwnd = 0 then
      Hwnd := FindWindowByClassName('RustWallDesktopWindowClass');
    if Hwnd <> 0 then
    begin
      PostMessage(Hwnd, WM_CLOSE, 0, 0);
      Attempts := 0;
      while CheckForMutexes('Local\RustWallSingleInstanceMutex') and (Attempts < 20) do
      begin
        Sleep(100);
        Attempts := Attempts + 1;
      end;
    end;
    if CheckForMutexes('Local\RustWallSingleInstanceMutex') then
    begin
      Exec('taskkill.exe', '/F /IM rustwall.exe', '', SW_HIDE, ewWaitUntilTerminated, ResultCode);
      Sleep(300);
    end;
  end;
end;

function InitializeSetup(): Boolean;
begin
  CloseRunningRustWall();
  Result := True;
end;

function InitializeUninstall(): Boolean;
begin
  CloseRunningRustWall();
  Result := True;
end;

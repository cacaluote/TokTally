; TokTally Windows Installer Script (Inno Setup 6.6+)
; Build locally:
;   iscc /DAppVersion=0.1.0 packaging\windows\TokTally.iss

#ifndef AppVersion
  #define AppVersion "0.1.0"
#endif

#define AppName "TokTally"
#define AppPublisher "TokTally"
#define AppURL "https://github.com/cacaluote/TokTally"
#define AppExeName "TokTally.exe"

[Setup]
AppId={{8F9F4D6C-6A62-4C9B-B741-5E1B88E4A7D2}
AppName={#AppName}
AppVersion={#AppVersion}
AppVerName={#AppName} {#AppVersion}
AppPublisher={#AppPublisher}
AppPublisherURL={#AppURL}
AppSupportURL={#AppURL}/issues
AppUpdatesURL={#AppURL}/releases
DefaultDirName={autopf}\{#AppName}
DefaultGroupName={#AppName}
AllowNoIcons=yes
LicenseFile=..\..\LICENSE
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog
OutputDir=..\..\dist
OutputBaseFilename=TokTally-v{#AppVersion}-windows-x64-setup
SetupIconFile=..\..\crates\toktally-ui\assets\toktally.ico
UninstallDisplayIcon={app}\{#AppExeName}
UninstallDisplayName={#AppName}
Compression=lzma2/ultra64
SolidCompression=yes
WizardStyle=modern dynamic
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
CloseApplications=yes
RestartApplications=no

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked
Name: "autostart"; Description: "Launch TokTally automatically at Windows sign-in (minimized to tray)"; GroupDescription: "Startup:"; Flags: unchecked

[Files]
Source: "..\..\target\release\TokTally.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\target\release\toktally-cli.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\LICENSE"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{group}\{#AppName}"; Filename: "{app}\{#AppExeName}"
Name: "{group}\Uninstall {#AppName}"; Filename: "{uninstallexe}"
Name: "{autodesktop}\{#AppName}"; Filename: "{app}\{#AppExeName}"; Tasks: desktopicon

[Registry]
; Optional launch-at-login during setup; always clean up the Run entry on uninstall
; (even if the user toggled launch-at-login later inside TokTally Settings).
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: string; ValueName: "TokTally"; ValueData: """{app}\{#AppExeName}"" --minimized"; Tasks: autostart; Flags: uninsdeletevalue
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: none; ValueName: "TokTally"; Flags: uninsdeletevalue

[Run]
Filename: "{app}\{#AppExeName}"; Description: "{cm:LaunchProgram,{#StringChange(AppName, '&', '&&')}}"; Flags: nowait postinstall skipifsilent

[Code]
procedure InitializeWizard();
var
  ExtraOffset: Integer;
begin
  // Work around Inno Setup's high-DPI TNewCheckListBox left-edge checkbox clipping
  // on Windows 11 (where themed checkboxes scale up with DPI while level-0 text indent
  // keeps 96-DPI metrics, shifting CheckRect.Left into negative X).
  ExtraOffset := ScaleX(13) - 13;
  if ExtraOffset > 0 then
    WizardForm.TasksList.Offset := 4 + ExtraOffset;
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  HomeDir: String;
  DataDir: String;
begin
  if CurUninstallStep = usPostUninstall then
  begin
    HomeDir := Trim(ExpandConstant('{%USERPROFILE}'));
    if HomeDir <> '' then
    begin
      DataDir := AddBackslash(HomeDir) + '.toktally';
      if DirExists(DataDir) then
      begin
        if MsgBox(
          'Do you also want to remove your local TokTally database and settings (' + DataDir + ')?' + #13#10 +
          'Choose No to preserve your historical usage records for future reinstalls.',
          mbConfirmation, MB_YESNO or MB_DEFBUTTON2) = IDYES then
        begin
          DelTree(DataDir, True, True, True);
        end;
      end;
    end;
  end;
end;

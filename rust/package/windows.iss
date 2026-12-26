; Windows installer for StreamFLOW (Inno Setup 6). Built by CI:
;   ISCC /DAppVersion=0.8.0 /DExe=<path>\streamflow.exe /DOut=<folder> rust\package\windows.iss
; For the current user only: no administrator rights, and the same folder AI apps are already pointed at.
#ifndef AppVersion
  #error AppVersion is missing
#endif
[Setup]
AppId={{B7C2E0C4-5B0E-4C62-9A53-6E1F0A7D51B9}
AppName=StreamFLOW
AppVersion={#AppVersion}
AppVerName=StreamFLOW {#AppVersion}
AppPublisher=Arun Geetha Viswanathan
AppPublisherURL=https://arunviswanathan91.github.io/streamflow/
AppSupportURL=https://github.com/arunviswanathan91/StreamFlow/issues
VersionInfoVersion={#AppVersion}
PrivilegesRequired=lowest
DefaultDirName={localappdata}\Programs\StreamFLOW
DisableDirPage=auto
DisableProgramGroupPage=yes
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0
OutputDir={#Out}
OutputBaseFilename=StreamFLOW-{#AppVersion}-windows-setup
SetupIconFile=..\..\build\icon.ico
UninstallDisplayIcon={app}\streamflow.exe
UninstallDisplayName=StreamFLOW
WizardStyle=modern
Compression=lzma2
SolidCompression=yes
ChangesAssociations=yes
; asks before closing a StreamFLOW that is running, so unsaved work is not lost
CloseApplications=yes
RestartApplications=no

[Tasks]
Name: desktopicon; Description: "Put an icon on the desktop"; Flags: unchecked

[Files]
Source: "{#Exe}"; DestDir: "{app}"; DestName: "streamflow.exe"; Flags: ignoreversion restartreplace
Source: "..\..\LICENSE"; DestDir: "{app}"; DestName: "LICENSE.txt"; Flags: ignoreversion
Source: "..\..\NOTICE"; DestDir: "{app}"; DestName: "NOTICE.txt"; Flags: ignoreversion
Source: "..\..\THIRD-PARTY-NOTICES.txt"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\StreamFLOW"; Filename: "{app}\streamflow.exe"
Name: "{autodesktop}\StreamFLOW"; Filename: "{app}\streamflow.exe"; Tasks: desktopicon

[Registry]
; StreamFLOW's own workspaces open in it. FCS and FlowJo files only get it under "Open with": what opens them now stays.
Root: HKCU; Subkey: "Software\Classes\StreamFLOW.Workspace"; ValueType: string; ValueData: "StreamFLOW workspace"; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\StreamFLOW.Workspace\DefaultIcon"; ValueType: string; ValueData: "{app}\streamflow.exe,0"
Root: HKCU; Subkey: "Software\Classes\StreamFLOW.Workspace\shell\open\command"; ValueType: string; ValueData: """{app}\streamflow.exe"" ""%1"""
Root: HKCU; Subkey: "Software\Classes\.sfw"; ValueType: string; ValueData: "StreamFLOW.Workspace"; Flags: uninsdeletevalue
Root: HKCU; Subkey: "Software\Classes\StreamFLOW.Data"; ValueType: string; ValueData: "Flow cytometry data"; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\StreamFLOW.Data\DefaultIcon"; ValueType: string; ValueData: "{app}\streamflow.exe,0"
Root: HKCU; Subkey: "Software\Classes\StreamFLOW.Data\shell\open\command"; ValueType: string; ValueData: """{app}\streamflow.exe"" ""%1"""
Root: HKCU; Subkey: "Software\Classes\.fcs\OpenWithProgids"; ValueType: string; ValueName: "StreamFLOW.Data"; ValueData: ""; Flags: uninsdeletevalue
Root: HKCU; Subkey: "Software\Classes\.wsp\OpenWithProgids"; ValueType: string; ValueName: "StreamFLOW.Data"; ValueData: ""; Flags: uninsdeletevalue

[Run]
Filename: "{app}\streamflow.exe"; Description: "Start StreamFLOW"; Flags: nowait postinstall skipifsilent

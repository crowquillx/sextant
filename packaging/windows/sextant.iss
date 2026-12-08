; Sextant installer. Per user: installs under %LOCALAPPDATA%\Programs and never asks for
; administrator rights (Sextant should not run elevated; see docs\WINDOWS.md).
; Built by packaging\windows\package.ps1, which passes AppVersion, Stage, OutDir and OutName.

#ifndef AppVersion
  #error AppVersion is not defined: run packaging\windows\package.ps1
#endif

[Setup]
; Never change the AppId: it is how an update finds the previous installation.
AppId={{6C0B5F0E-6B0C-4C55-9E4B-5E3D5B0A7C21}
AppName=Sextant
AppVersion={#AppVersion}
AppPublisher=Sextant
DefaultDirName={autopf}\Sextant
DefaultGroupName=Sextant
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
OutputDir={#OutDir}
OutputBaseFilename={#OutName}
Compression=lzma2
SolidCompression=yes
WizardStyle=modern
LicenseFile={#Stage}\LICENSE.txt
UninstallDisplayIcon={app}\sextant.exe
; An update replaces a running copy: ask it to quit first.
CloseApplications=yes

[Tasks]
Name: "autostart"; Description: "Start Sextant when I sign in"; Flags: unchecked

[Files]
Source: "{#Stage}\sextant.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#Stage}\LICENSE.txt"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#Stage}\NOTICE.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#Stage}\README.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#Stage}\WINDOWS.md"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\Sextant"; Filename: "{app}\sextant.exe"

[Registry]
; The same value `sextant install --autostart` writes, so the switch in Settings shows it.
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: string; ValueName: "Sextant"; ValueData: """{app}\sextant.exe"""; Tasks: autostart; Flags: uninsdeletevalue

[Run]
Filename: "{app}\sextant.exe"; Description: "Start Sextant"; Flags: nowait postinstall skipifsilent

[UninstallRun]
; Stops a running copy so its files can be removed. Settings and history are left in place.
Filename: "{app}\sextant.exe"; Parameters: "quit"; Flags: runhidden skipifdoesntexist; RunOnceId: "QuitSextant"

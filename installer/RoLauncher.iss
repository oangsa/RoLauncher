#ifndef Version
  #error Release Version must be supplied by build-installer.ps1
#endif
#ifndef Payload
  #error Payload must point to the complete packaged application
#endif

[Setup]
AppId={{F2E0EED4-6CF4-4FBA-9B4A-52E2C52BC5B5}
AppName=RoLauncher
AppVersion={#Version}
AppPublisher=oangsa
AppPublisherURL=https://github.com/oangsa/RoLauncher
AppSupportURL=https://github.com/oangsa/RoLauncher/issues
AppUpdatesURL=https://github.com/oangsa/RoLauncher/releases
DefaultDirName={localappdata}\Programs\RoLauncher
DefaultGroupName=RoLauncher
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0.17763
LicenseFile=..\LICENSE
SetupIconFile=..\assets\RoLauncher.ico
UninstallDisplayIcon={app}\RoLauncher.exe
DisableProgramGroupPage=yes
WizardStyle=modern
Compression=lzma2/normal
SolidCompression=yes
CloseApplications=no
RestartApplications=no
#ifdef TestInstaller
; Fixture installation must not be blocked by the developer's running real app.
AppMutex=Local\RoLauncherInstallerFixture
#else
AppMutex=Local\RoLauncherSupervisor,Local\RbxToolsSupervisor
#endif
OutputBaseFilename=rolauncher-v{#Version}-setup-x64
#ifdef TestInstaller
Uninstallable=no
CreateUninstallRegKey=no
UsePreviousAppDir=no
#else
UsePreviousAppDir=yes
#endif

[Tasks]
Name: desktopicon; Description: "Create a desktop shortcut"; Flags: unchecked
#ifndef TestInstaller
Name: browserlauncher; Description: "Register RoLauncher for Roblox browser links"; Flags: checkedonce
#endif

[Files]
Source: "{#Payload}\*"; DestDir: "{app}"; Flags: ignoreversion recursesubdirs createallsubdirs

[Icons]
#ifndef TestInstaller
Name: "{userprograms}\RoLauncher"; Filename: "{app}\RoLauncher.exe"
Name: "{userdesktop}\RoLauncher"; Filename: "{app}\RoLauncher.exe"; Tasks: desktopicon
#endif

[Run]
#ifndef TestInstaller
Filename: "{app}\RoLauncher.exe"; Parameters: "--register-browser-launcher"; Tasks: browserlauncher; Flags: waituntilterminated skipifsilent
#endif
Filename: "{app}\RoLauncher.exe"; Description: "Launch RoLauncher"; Flags: nowait postinstall skipifsilent

[Code]
#ifndef TestInstaller
function InitializeUninstall(): Boolean;
var
  Launcher: String;
  ExitCode: Integer;
begin
  Launcher := ExpandConstant('{app}\RoLauncher.exe');
  Result := not FileExists(Launcher);
  if not Result then
    if Exec(Launcher, '--restore-browser-launcher', '', SW_HIDE, ewWaitUntilTerminated, ExitCode) then
      Result := ExitCode = 0;
  if not Result then
    MsgBox('RoLauncher could not restore the previous browser launcher. Close RoLauncher and retry uninstall.', mbError, MB_OK);
end;
#endif

function PrepareToInstall(var NeedsRestart: Boolean): String;
var
  ExistingMS, ExistingLS, NewMS, NewLS: Cardinal;
begin
  Result := '';
  NewMS := ({#VersionMajor} shl 16) or {#VersionMinor};
  NewLS := {#VersionPatch} shl 16;
  if GetVersionNumbers(ExpandConstant('{app}\RoLauncher.exe'), ExistingMS, ExistingLS) then
    if (ExistingMS > NewMS) or ((ExistingMS = NewMS) and (ExistingLS > NewLS)) then
      Result := 'A newer version of RoLauncher is already installed. This installer will not downgrade it.';
end;

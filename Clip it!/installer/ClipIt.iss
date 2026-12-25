; Inno Setup script for Clip it!.
; Built by tools/package_release.ps1 or .github/workflows/release.yml:
;   ISCC.exe /DAppVersion=2.17.0 /DSourceDir=..\dist-rust\ClipIt installer\ClipIt.iss

#ifndef AppVersion
  #define AppVersion "0.0.0"
#endif
#ifndef SourceDir
  #define SourceDir "..\dist-rust\ClipIt"
#endif
#define AppName "Clip it!"
#define AppExe "clip-it.exe"

[Setup]
AppId={{6F1A7C2E-3B9D-4E58-9A41-2C7D8E5F1B90}
AppName={#AppName}
AppVersion={#AppVersion}
AppVerName={#AppName} {#AppVersion}
AppPublisher={#AppName}
DefaultDirName={localappdata}\Programs\{#AppName}
DisableDirPage=yes
DisableProgramGroupPage=yes
DisableReadyPage=yes
PrivilegesRequired=lowest
OutputDir=..\dist
OutputBaseFilename=ClipIt-Setup-{#AppVersion}
SetupIconFile=..\assets\icon.ico
UninstallDisplayIcon={app}\{#AppExe}
UninstallDisplayName={#AppName}
VersionInfoProductName={#AppName}
VersionInfoDescription={#AppName} Setup
VersionInfoCompany={#AppName}
VersionInfoVersion={#AppVersion}
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern
; Matches winutil::MUTEX_NAME
#ifdef BundleTest
; Isolated verification uses the same payload without changing an existing install.
Uninstallable=no
CreateAppDir=yes
UsePreviousAppDir=no
CloseApplications=no
#else
AppMutex=ClipItRunning
CloseApplications=force
#endif
RestartApplications=no
ChangesAssociations=yes
; The app updater checks the launcher architecture before running Setup.
UseSetupLdr=x64
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible

[Tasks]
Name: "desktopicon"; Description: "Create a desktop shortcut"; Flags: unchecked

[Files]
Source: "{#SourceDir}\ffmpeg.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#SourceDir}\FFmpeg-LICENSE.txt"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#SourceDir}\FFmpeg-README.txt"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#SourceDir}\*"; Excludes: "ffmpeg.exe,FFmpeg-LICENSE.txt,FFmpeg-README.txt"; DestDir: "{app}"; Flags: ignoreversion recursesubdirs createallsubdirs

#ifndef BundleTest
[Icons]
Name: "{autoprograms}\{#AppName}"; Filename: "{app}\{#AppExe}"
Name: "{autodesktop}\{#AppName}"; Filename: "{app}\{#AppExe}"; Tasks: desktopicon

[Run]
; Runs automatically after `/SP- /SILENT` updates so Clip it! restarts cleanly
Filename: "{app}\{#AppExe}"; Description: "Open {#AppName}"; Flags: nowait postinstall; Check: LaunchFromSetup

[Registry]
; Remove Clip it!'s "Start with Windows" entry on uninstall
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueName: "{#AppName}"; Flags: uninsdeletevalue dontcreatekey
; Remove Clip it! from the "Open with" lists. The app adds itself when it starts (winutil::register_open_with)
Root: HKCU; Subkey: "Software\Classes\ClipIt.Media"; Flags: uninsdeletekey dontcreatekey
Root: HKCU; Subkey: "Software\Classes\.mp4\OpenWithProgids"; ValueName: "ClipIt.Media"; Flags: uninsdeletevalue dontcreatekey
Root: HKCU; Subkey: "Software\Classes\.mkv\OpenWithProgids"; ValueName: "ClipIt.Media"; Flags: uninsdeletevalue dontcreatekey
Root: HKCU; Subkey: "Software\Classes\.mov\OpenWithProgids"; ValueName: "ClipIt.Media"; Flags: uninsdeletevalue dontcreatekey
Root: HKCU; Subkey: "Software\Classes\.webm\OpenWithProgids"; ValueName: "ClipIt.Media"; Flags: uninsdeletevalue dontcreatekey
Root: HKCU; Subkey: "Software\Classes\.wav\OpenWithProgids"; ValueName: "ClipIt.Media"; Flags: uninsdeletevalue dontcreatekey
Root: HKCU; Subkey: "Software\Classes\.m4a\OpenWithProgids"; ValueName: "ClipIt.Media"; Flags: uninsdeletevalue dontcreatekey
Root: HKCU; Subkey: "Software\Classes\.flac\OpenWithProgids"; ValueName: "ClipIt.Media"; Flags: uninsdeletevalue dontcreatekey
Root: HKCU; Subkey: "Software\Classes\.mp3\OpenWithProgids"; ValueName: "ClipIt.Media"; Flags: uninsdeletevalue dontcreatekey
Root: HKCU; Subkey: "Software\Classes\.ogg\OpenWithProgids"; ValueName: "ClipIt.Media"; Flags: uninsdeletevalue dontcreatekey
Root: HKCU; Subkey: "Software\Classes\.opus\OpenWithProgids"; ValueName: "ClipIt.Media"; Flags: uninsdeletevalue dontcreatekey
Root: HKCU; Subkey: "Software\Classes\.jpg\OpenWithProgids"; ValueName: "ClipIt.Media"; Flags: uninsdeletevalue dontcreatekey
Root: HKCU; Subkey: "Software\Classes\.jpeg\OpenWithProgids"; ValueName: "ClipIt.Media"; Flags: uninsdeletevalue dontcreatekey
Root: HKCU; Subkey: "Software\Classes\.png\OpenWithProgids"; ValueName: "ClipIt.Media"; Flags: uninsdeletevalue dontcreatekey

[Code]
procedure CurStepChanged(CurStep: TSetupStep);
begin
  { v2.30 retired this voice model. Remove it only once the new files are in place. }
  if CurStep = ssPostInstall then
    DelTree(ExpandConstant('{app}\models\asr'), True, True, True);
end;

procedure RemoveAppData;
var
  Data: String;
begin
  { Only names the app creates. Anything else in this folder stays. }
  Data := ExpandConstant('{userappdata}\{#AppName}\');
  DelTree(Data + 'Player', True, True, True);
  DelTree(Data + 'ced', True, True, True);
  DelTree(Data + 'updates', True, True, True);
  DelTree(Data + 'settings*.json', False, True, False);
  DelTree(Data + 'settings*.tmp', False, True, False);
  DelTree(Data + 'history*.json', False, True, False);
  DelTree(Data + 'history*.tmp', False, True, False);
  DelTree(Data + 'clip_it.log*', False, True, False);
  DeleteFile(Data + 'last-fault.txt');
  DeleteFile(Data + 'session.json');
  DeleteFile(Data + 'update-feed.json');
  DeleteFile(Data + 'kws_empty.txt');
  DeleteFile(Data + 'notification.wav');
  RemoveDir(ExpandConstant('{userappdata}\{#AppName}'));
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
begin
  { Updates run Setup, never the uninstaller, so this can't touch an update. }
  if CurUninstallStep <> usPostUninstall then
    Exit;
  { Small preview pictures. The app makes them again when needed. }
  DelTree(ExpandConstant('{localappdata}\{#AppName}\thumbnails-v1'), True, True, True);
  RemoveDir(ExpandConstant('{localappdata}\{#AppName}'));
  if UninstallSilent then
    Exit;
  if MsgBox('Also remove your {#AppName} settings, Library titles and favorites?' + #13#10#13#10
    + 'Your saved clips and screenshots stay on this PC either way. Choose No if you might reinstall.',
    mbConfirmation, MB_YESNO or MB_DEFBUTTON2) = IDYES then
    RemoveAppData;
end;

function LaunchFromSetup: Boolean;
begin
  { Startup updates use a helper to restore the previous launch mode, even on failure. }
  Result := ExpandConstant('{param:CLIPSTARTUP|0}') <> '1';
end;
#endif

; hxtra-editor installer for Inno Setup: iscc /DAppVersion=1.2.3 installer.iss
; Installs for the current user, without elevation. A newer installer replaces the installed version.

#ifndef AppVersion
  #error Pass the version with /DAppVersion=x.y.z
#endif
#ifndef BinDir
  #define BinDir "target\release"
#endif
#define AppName "HXtra Editor"
#define OldAppName "hxtra-editor"
#define AppExe "hxtra-editor.exe"
#define AppUrl "https://github.com/danisommer/hxtra-editor"
#define DataDir "{userappdata}\hxtra-editor"

[Setup]
AppId={{9C1E6B52-3F0A-4E57-9B7D-2A64C8D1F3B5}
AppName={#AppName}
AppVersion={#AppVersion}
AppPublisher=danisommer
AppPublisherURL={#AppUrl}
AppSupportURL={#AppUrl}/issues
AppUpdatesURL={#AppUrl}/releases
DefaultDirName={autopf}\hxtra-editor
DisableDirPage=yes
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
MinVersion=10.0
ShowLanguageDialog=auto
WizardStyle=modern
SetupIconFile=crates\hxs-gui\assets\icon.ico
AppMutex=Local\HXtraEditor.Window
UninstallDisplayName={#AppName}
UninstallDisplayIcon={app}\{#AppExe}
VersionInfoVersion={#AppVersion}
OutputDir=target\release
OutputBaseFilename=hxtra-editor-Setup
Compression=lzma2/max
SolidCompression=yes

[Languages]
Name: "en"; MessagesFile: "compiler:Default.isl"
Name: "ptbr"; MessagesFile: "compiler:Languages\BrazilianPortuguese.isl"

[CustomMessages]
en.RemoveData=Also remove the model catalog and the logs of {#AppName}? Backups in Documents are kept.
ptbr.RemoveData=Remover também o catálogo de modelos e os logs do {#AppName}? Os backups em Documentos são mantidos.

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

[Files]
Source: "{#BinDir}\hxtra-editor.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#BinDir}\hxs.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "LICENSE"; DestDir: "{app}"; DestName: "LICENSE.txt"

[InstallDelete]
Type: files; Name: "{autoprograms}\{#OldAppName}.lnk"
Type: files; Name: "{autodesktop}\{#OldAppName}.lnk"

[Icons]
Name: "{autoprograms}\{#AppName}"; Filename: "{app}\{#AppExe}"
Name: "{autodesktop}\{#AppName}"; Filename: "{app}\{#AppExe}"; Tasks: desktopicon

[Run]
Filename: "{app}\{#AppExe}"; Description: "{cm:LaunchProgram,{#AppName}}"; Flags: nowait postinstall skipifsilent

[Code]
procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
begin
  if (CurUninstallStep = usPostUninstall) and (not UninstallSilent()) and DirExists(ExpandConstant('{#DataDir}')) then
    if MsgBox(CustomMessage('RemoveData'), mbConfirmation, MB_YESNO or MB_DEFBUTTON2) = IDYES then
      DelTree(ExpandConstant('{#DataDir}'), True, True, True);
end;

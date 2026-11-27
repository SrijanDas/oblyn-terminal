; Oblyn Terminal's Windows installer (Inno Setup 6), built by apps/windows/scripts/package.sh with the version and
; the staged files passed in. Installs for the current user, with no administrator prompt: the program under
; %LOCALAPPDATA%\Programs\Oblyn Terminal, a Start menu entry, `oblyn-terminal` on PATH, and "Open Oblyn Terminal
; here" on folders' right-click menus.

#ifndef Version
  #error Pass /DVersion=x.y.z
#endif
#ifndef Stage
  #error Pass /DStage=<folder with bin, lib and share>
#endif
#ifndef Out
  #define Out "."
#endif

[Setup]
AppId={{3C9A6F2B-8E41-4D7A-A5B2-61F0C8D94E17}
AppName=Oblyn Terminal
AppVersion={#Version}
AppVerName=Oblyn Terminal {#Version}
AppPublisher=Srijan Das
DefaultDirName={localappdata}\Programs\Oblyn Terminal
DefaultGroupName=Oblyn Terminal
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
OutputDir={#Out}
OutputBaseFilename=OblynTerminal-{#Version}-Setup
SetupIconFile=oblyn-terminal.ico
UninstallDisplayIcon={app}\bin\oblyn-terminal.exe
Compression=lzma2
SolidCompression=yes
WizardStyle=modern
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
ChangesEnvironment=yes

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "Create a &desktop shortcut"; Flags: unchecked
Name: "addtopath"; Description: "Add Oblyn Terminal to PATH (takes effect in new terminals)"
Name: "foldermenu"; Description: "Add ""Open Oblyn Terminal here"" to the right-click menu of folders"

[Files]
Source: "{#Stage}\*"; DestDir: "{app}"; Flags: ignoreversion recursesubdirs createallsubdirs

[Icons]
Name: "{group}\Oblyn Terminal"; Filename: "{app}\bin\oblyn-terminal.exe"
Name: "{autodesktop}\Oblyn Terminal"; Filename: "{app}\bin\oblyn-terminal.exe"; Tasks: desktopicon

[Registry]
Root: HKCU; Subkey: "Environment"; ValueType: expandsz; ValueName: "Path"; ValueData: "{olddata};{app}\bin"; Tasks: addtopath; Check: NotOnPath(ExpandConstant('{app}\bin'))
Root: HKCU; Subkey: "Software\Classes\Directory\shell\OblynTerminal"; ValueType: string; ValueName: ""; ValueData: "Open Oblyn Terminal here"; Tasks: foldermenu; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\Directory\shell\OblynTerminal"; ValueType: string; ValueName: "Icon"; ValueData: "{app}\bin\oblyn-terminal.exe"; Tasks: foldermenu
Root: HKCU; Subkey: "Software\Classes\Directory\shell\OblynTerminal\command"; ValueType: string; ValueName: ""; ValueData: """{app}\bin\oblyn-terminal.exe"" ""%1"""; Tasks: foldermenu
Root: HKCU; Subkey: "Software\Classes\Directory\Background\shell\OblynTerminal"; ValueType: string; ValueName: ""; ValueData: "Open Oblyn Terminal here"; Tasks: foldermenu; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\Directory\Background\shell\OblynTerminal"; ValueType: string; ValueName: "Icon"; ValueData: "{app}\bin\oblyn-terminal.exe"; Tasks: foldermenu
Root: HKCU; Subkey: "Software\Classes\Directory\Background\shell\OblynTerminal\command"; ValueType: string; ValueName: ""; ValueData: """{app}\bin\oblyn-terminal.exe"" ""%V"""; Tasks: foldermenu

[Run]
Filename: "{app}\bin\oblyn-terminal.exe"; Description: "Open Oblyn Terminal"; Flags: nowait postinstall skipifsilent

[UninstallDelete]
Type: filesandordirs; Name: "{app}"

[Code]).
Root: HKCU; Subkey: "Environment"; ValueType: expandsz; ValueName: "Path"; ValueData: "{olddata};{app}\bin"; Tasks: addtopath; Check: NotOnPath(ExpandConstant('{app}\bin'))
; A folder's right-click menu, and the menu of the empty space inside one.
Root: HKCU; Subkey: "Software\Classes\Directory\shell\Oblyn"; ValueType: string; ValueName: ""; ValueData: "Open with Oblyn"; Tasks: foldermenu; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\Directory\shell\Oblyn"; ValueType: string; ValueName: "Icon"; ValueData: "{app}\bin\oblyn.exe"; Tasks: foldermenu
Root: HKCU; Subkey: "Software\Classes\Directory\shell\Oblyn\command"; ValueType: string; ValueName: ""; ValueData: """{app}\bin\oblyn.exe"" ""%1"""; Tasks: foldermenu
Root: HKCU; Subkey: "Software\Classes\Directory\Background\shell\Oblyn"; ValueType: string; ValueName: ""; ValueData: "Open with Oblyn"; Tasks: foldermenu; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\Directory\Background\shell\Oblyn"; ValueType: string; ValueName: "Icon"; ValueData: "{app}\bin\oblyn.exe"; Tasks: foldermenu
Root: HKCU; Subkey: "Software\Classes\Directory\Background\shell\Oblyn\command"; ValueType: string; ValueName: ""; ValueData: """{app}\bin\oblyn.exe"" ""%V"""; Tasks: foldermenu
Root: HKCU; Subkey: "Software\Classes\*\shell\Oblyn"; ValueType: string; ValueName: ""; ValueData: "Open with Oblyn"; Tasks: filemenu; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\*\shell\Oblyn"; ValueType: string; ValueName: "Icon"; ValueData: "{app}\bin\oblyn.exe"; Tasks: filemenu
Root: HKCU; Subkey: "Software\Classes\*\shell\Oblyn\command"; ValueType: string; ValueName: ""; ValueData: """{app}\bin\oblyn.exe"" ""%1"""; Tasks: filemenu

[Run]
Filename: "{app}\bin\oblyn.exe"; Description: "Open Oblyn"; Flags: nowait postinstall skipifsilent

[UninstallDelete]
Type: filesandordirs; Name: "{app}"

[Code]
function NotOnPath(Dir: string): Boolean;
var
  Path: string;
begin
  if not RegQueryStringValue(HKCU, 'Environment', 'Path', Path) then
    Path := '';
  Result := Pos(';' + Uppercase(Dir) + ';', ';' + Uppercase(Path) + ';') = 0;
end;

// Uninstalling takes the folder back out of PATH.
procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  Path, Dir: string;
  P: Integer;
begin
  if CurUninstallStep <> usPostUninstall then
    exit;
  if not RegQueryStringValue(HKCU, 'Environment', 'Path', Path) then
    exit;
  Dir := ExpandConstant('{app}\bin');
  P := Pos(';' + Uppercase(Dir), Uppercase(Path));
  if P > 0 then
  begin
    Delete(Path, P, Length(Dir) + 1);
    RegWriteExpandStringValue(HKCU, 'Environment', 'Path', Path);
  end;
end;

#ifndef MyAppVersion
  #define MyAppVersion "0.1.11"
#endif
#ifndef MyOutputBaseFilename
  #define MyOutputBaseFilename "feathertex-windows-x86_64-setup"
#endif
#ifndef MyRootDir
  #define MyRootDir "..\.."
#endif
#ifndef MyDistDir
  #define MyDistDir "..\..\dist"
#endif
#ifndef MyExePath
  #define MyExePath "..\..\target\release\feathertex.exe"
#endif

[Setup]
AppId={{D64E9F4A-7C8B-4E12-9B51-2A7E8F640F21}
AppName=FeatherTex
AppVersion={#MyAppVersion}
AppVerName=FeatherTex {#MyAppVersion}
AppPublisher=framrt
AppPublisherURL=https://github.com/framrt/FeatherTex
AppSupportURL=https://github.com/framrt/FeatherTex/issues
AppUpdatesURL=https://github.com/framrt/FeatherTex/releases
DefaultDirName={autopf}\FeatherTex
DefaultGroupName=FeatherTex
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog
#if VER >= EncodeVer(6,3,0,0)
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
#else
ArchitecturesAllowed=x64
ArchitecturesInstallIn64BitMode=x64
#endif
LicenseFile={#MyRootDir}\LICENSE
SetupIconFile={#MyRootDir}\assets\feathertex.ico
UninstallDisplayIcon={app}\feathertex.exe
UninstallDisplayName=FeatherTex
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern
ChangesAssociations=yes
ChangesEnvironment=yes
CloseApplications=force
OutputDir={#MyDistDir}
OutputBaseFilename={#MyOutputBaseFilename}

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked
Name: "assoc_tex"; Description: "Associate .tex, .bib, .sty, and .cls files with FeatherTex"; GroupDescription: "File associations:"
Name: "addtopath"; Description: "Add FeatherTex to user PATH"; GroupDescription: "System integration:"; Flags: unchecked

[Files]
Source: "{#MyExePath}"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#MyRootDir}\LICENSE"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#MyRootDir}\demo\main.tex"; DestDir: "{app}\demo"; Flags: ignoreversion
Source: "{#MyRootDir}\demo\references.bib"; DestDir: "{app}\demo"; Flags: ignoreversion
Source: "{#MyRootDir}\demo\chapters\intro.tex"; DestDir: "{app}\demo\chapters"; Flags: ignoreversion
Source: "{#MyRootDir}\demo\chapters\results.tex"; DestDir: "{app}\demo\chapters"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\FeatherTex"; Filename: "{app}\feathertex.exe"
Name: "{autodesktop}\FeatherTex"; Filename: "{app}\feathertex.exe"; Tasks: desktopicon

[Registry]
; Register application for Open With & shell launch
Root: HKA; Subkey: "Software\Classes\Applications\feathertex.exe"; ValueType: string; ValueName: "FriendlyAppName"; ValueData: "FeatherTex"; Flags: uninsdeletekey
Root: HKA; Subkey: "Software\Classes\Applications\feathertex.exe\DefaultIcon"; ValueType: string; ValueName: ""; ValueData: "{app}\feathertex.exe,0"
Root: HKA; Subkey: "Software\Classes\Applications\feathertex.exe\shell\open\command"; ValueType: string; ValueName: ""; ValueData: """{app}\feathertex.exe"" ""%1"""

; ProgID for LaTeX / BibTeX files
Root: HKA; Subkey: "Software\Classes\FeatherTex.Document"; ValueType: string; ValueName: ""; ValueData: "FeatherTex LaTeX Document"; Flags: uninsdeletekey; Tasks: assoc_tex
Root: HKA; Subkey: "Software\Classes\FeatherTex.Document\DefaultIcon"; ValueType: string; ValueName: ""; ValueData: "{app}\feathertex.exe,0"; Tasks: assoc_tex
Root: HKA; Subkey: "Software\Classes\FeatherTex.Document\shell\open\command"; ValueType: string; ValueName: ""; ValueData: """{app}\feathertex.exe"" ""%1"""; Tasks: assoc_tex

Root: HKA; Subkey: "Software\Classes\.tex"; ValueType: string; ValueName: ""; ValueData: "FeatherTex.Document"; Flags: uninsdeletevalue; Tasks: assoc_tex
Root: HKA; Subkey: "Software\Classes\.tex\OpenWithProgids"; ValueType: string; ValueName: "FeatherTex.Document"; ValueData: ""; Flags: uninsdeletevalue; Tasks: assoc_tex

Root: HKA; Subkey: "Software\Classes\.bib"; ValueType: string; ValueName: ""; ValueData: "FeatherTex.Document"; Flags: uninsdeletevalue; Tasks: assoc_tex
Root: HKA; Subkey: "Software\Classes\.bib\OpenWithProgids"; ValueType: string; ValueName: "FeatherTex.Document"; ValueData: ""; Flags: uninsdeletevalue; Tasks: assoc_tex

Root: HKA; Subkey: "Software\Classes\.sty"; ValueType: string; ValueName: ""; ValueData: "FeatherTex.Document"; Flags: uninsdeletevalue; Tasks: assoc_tex
Root: HKA; Subkey: "Software\Classes\.sty\OpenWithProgids"; ValueType: string; ValueName: "FeatherTex.Document"; ValueData: ""; Flags: uninsdeletevalue; Tasks: assoc_tex

Root: HKA; Subkey: "Software\Classes\.cls"; ValueType: string; ValueName: ""; ValueData: "FeatherTex.Document"; Flags: uninsdeletevalue; Tasks: assoc_tex
Root: HKA; Subkey: "Software\Classes\.cls\OpenWithProgids"; ValueType: string; ValueName: "FeatherTex.Document"; ValueData: ""; Flags: uninsdeletevalue; Tasks: assoc_tex

; Optional user PATH integration
Root: HKCU; Subkey: "Environment"; ValueType: expandsz; ValueName: "Path"; ValueData: "{olddata};{app}"; Tasks: addtopath; Check: NeedsAddPath(ExpandConstant('{app}'))

[Run]
Filename: "{app}\feathertex.exe"; Description: "{cm:LaunchProgram,FeatherTex}"; Flags: nowait postinstall skipifsilent

[Code]
function NeedsAddPath(Param: string): boolean;
var
  OrigPath: string;
begin
  if not RegQueryStringValue(HKEY_CURRENT_USER, 'Environment', 'Path', OrigPath) then
  begin
    Result := True;
    exit;
  end;
  Result := Pos(';' + Uppercase(Param) + ';', ';' + Uppercase(OrigPath) + ';') = 0;
end;

procedure RemoveFromUserPath(PathToRemove: string);
var
  OrigPath, TargetUpper, Remaining, Segment, NewPath: string;
  SemiPos: Integer;
begin
  if not RegQueryStringValue(HKEY_CURRENT_USER, 'Environment', 'Path', OrigPath) then
    exit;

  TargetUpper := Uppercase(PathToRemove);
  Remaining := OrigPath;
  NewPath := '';

  while Length(Remaining) > 0 do
  begin
    SemiPos := Pos(';', Remaining);
    if SemiPos > 0 then
    begin
      Segment := Copy(Remaining, 1, SemiPos - 1);
      Remaining := Copy(Remaining, SemiPos + 1, Length(Remaining) - SemiPos);
    end
    else
    begin
      Segment := Remaining;
      Remaining := '';
    end;

    if (Length(Segment) > 0) and (Uppercase(Segment) <> TargetUpper) then
    begin
      if Length(NewPath) > 0 then
        NewPath := NewPath + ';' + Segment
      else
        NewPath := Segment;
    end;
  end;

  if NewPath <> OrigPath then
    RegWriteExpandStringValue(HKEY_CURRENT_USER, 'Environment', 'Path', NewPath);
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
begin
  if CurUninstallStep = usPostUninstall then
    RemoveFromUserPath(ExpandConstant('{app}'));
end;


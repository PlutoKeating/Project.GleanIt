; GleanIt for Windows: a per-user installer that needs no administrator (Inno Setup 7).
; Built by scripts/releases/windows.sh: iscc /DAppVersion=<X.Y.Z> /DSourceDir=<staged programs> /DOutputDir=<folder> gleanit.iss
; Programs go to bin and the window to window, both under %LOCALAPPDATA%\GleanIt.App; memories stay in the data folder glit
; uses. After copying, glit registers the sign-in start and connects the coding tools on this machine. Uninstalling undoes
; both and keeps the memories.

#ifndef AppVersion
  #error AppVersion is required
#endif
#ifndef SourceDir
  #error SourceDir is required
#endif
#ifndef OutputDir
  #define OutputDir "."
#endif

[Setup]
AppId={{4B0B7B0C-6D0C-4B0E-9D53-2E7A6F1C9A42}
AppName=GleanIt
AppVersion={#AppVersion}
AppVerName=GleanIt {#AppVersion}
AppPublisher=PlutoKeating
AppPublisherURL=https://gleanit.causally.xyz
AppSupportURL=https://gleanit.causally.xyz/docs/
VersionInfoProductName=GleanIt
VersionInfoProductTextVersion={#AppVersion}
VersionInfoVersion={#AppVersion}.0
VersionInfoDescription=GleanIt Setup
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0.17763
DefaultDirName={localappdata}\GleanIt.App
DisableDirPage=yes
DisableProgramGroupPage=yes
DisableReadyPage=yes
OutputDir={#OutputDir}
OutputBaseFilename=gleanit-setup-{#AppVersion}
SetupIconFile=..\..\..\crates\gleanit-tray\resources\gleanit.ico
UninstallDisplayIcon={app}\bin\gleanit-tray.exe
UninstallDisplayName=GleanIt
LicenseFile=..\..\..\LICENSE
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern
ChangesEnvironment=yes
CloseApplications=no

[Languages]
Name: "en"; MessagesFile: "compiler:Default.isl"
#if FileExists(AddBackslash(CompilerPath) + "Languages\ChineseSimplified.isl")
Name: "zh"; MessagesFile: "compiler:Languages\ChineseSimplified.isl"
#endif

[InstallDelete]
Type: filesandordirs; Name: "{app}\bin\web"
Type: filesandordirs; Name: "{app}\window"

[Files]
Source: "{#SourceDir}\*"; DestDir: "{app}"; Flags: ignoreversion recursesubdirs createallsubdirs

[Icons]
Name: "{userprograms}\GleanIt"; Filename: "{app}\window\GleanIt.App.exe"; WorkingDir: "{app}\window"

[Run]
Filename: "{app}\bin\glit.exe"; Parameters: "install --runtime-root ""{app}"" --version {#AppVersion} --entry installer --register --daemon ""{app}\bin\gleanitd.exe"" --tray ""{app}\bin\gleanit-tray.exe"""; Flags: runhidden waituntilterminated
Filename: "{app}\bin\glit.exe"; Parameters: "connect"; Flags: runhidden waituntilterminated
Filename: "{app}\window\GleanIt.App.exe"; Description: "{cm:LaunchProgram,GleanIt}"; Flags: nowait postinstall skipifsilent

[UninstallRun]
Filename: "{sys}\taskkill.exe"; Parameters: "/F /IM GleanIt.App.exe"; Flags: runhidden waituntilterminated; RunOnceId: "GleanItWindow"
Filename: "{app}\bin\glit.exe"; Parameters: "uninstall"; Flags: runhidden waituntilterminated; RunOnceId: "GleanItUninstall"

[Code]
const
  EnvironmentKey = 'Environment';

function BinDir(): String;
begin
  Result := ExpandConstant('{app}\bin');
end;

// Remove our folder from the user's PATH, then put it back at the end when installing.
procedure SetPath(Present: Boolean);
var
  Paths, Rest, Part: String;
  Cut: Integer;
begin
  if not RegQueryStringValue(HKCU, EnvironmentKey, 'Path', Paths) then Paths := '';
  Rest := '';
  while Paths <> '' do begin
    Cut := Pos(';', Paths);
    if Cut = 0 then Cut := Length(Paths) + 1;
    Part := Copy(Paths, 1, Cut - 1);
    Paths := Copy(Paths, Cut + 1, Length(Paths));
    if (Part <> '') and (CompareText(Part, BinDir()) <> 0) then begin
      if Rest <> '' then Rest := Rest + ';';
      Rest := Rest + Part;
    end;
  end;
  if Present then begin
    if Rest <> '' then Rest := Rest + ';';
    Rest := Rest + BinDir();
  end;
  if Rest = '' then RegDeleteValue(HKCU, EnvironmentKey, 'Path')
  else RegWriteExpandStringValue(HKCU, EnvironmentKey, 'Path', Rest);
end;

// The background service, the tray and the window hold their files open, so they stop before files are replaced.
function PrepareToInstall(var NeedsRestart: Boolean): String;
var
  Code: Integer;
begin
  if FileExists(BinDir() + '\glit.exe') then
    Exec(BinDir() + '\glit.exe', 'down', '', SW_HIDE, ewWaitUntilTerminated, Code);
  Exec(ExpandConstant('{sys}\taskkill.exe'), '/F /IM gleanit-tray.exe /IM GleanIt.App.exe', '', SW_HIDE, ewWaitUntilTerminated, Code);
  Result := '';
end;

procedure CurStepChanged(CurStep: TSetupStep);
begin
  if CurStep = ssPostInstall then SetPath(True);
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
begin
  if CurUninstallStep = usUninstall then SetPath(False);
end;

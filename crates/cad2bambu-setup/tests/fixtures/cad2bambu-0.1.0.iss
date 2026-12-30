#define MyAppName "cad2bambu"
#define MyAppVersion "0.1.0"
#define MyAppPublisher "AetherLogik"
#define MyAppURL "https://github.com/ernestodota2011/cad2bambu"
#define MyAppExeName "cad2bambu.exe"

#ifndef OrcaDir
  #define OrcaDir GetEnv("CAD2BAMBU_ORCA_DIR")
#endif
#ifndef UvExe
  #define UvExe GetEnv("CAD2BAMBU_UV_EXE")
#endif
#ifndef Compresion
  #define Compresion "lzma2"
#endif
; Las pruebas de instalación apuntan esta clave a otra parte para no tocar el entorno del usuario.
#ifndef ClaveEntorno
  #define ClaveEntorno "Environment"
#endif

#define Requerido(str Ruta) FileExists(Ruta) ? Ruta : Error("Falta el componente obligatorio '" + Ruta + "'. Compila con: cargo xtask installer")
#expr Requerido(OrcaDir + "\orca-slicer.exe")
#expr Requerido(OrcaDir + "\vcruntime140.dll")
#expr Requerido(OrcaDir + "\LICENSE.txt")

[Setup]
AppId={{8D6B5A3C-4B3D-4F55-9D5E-8B59B4E2A711}
AppName={#MyAppName}
AppVersion={#MyAppVersion}
AppPublisher={#MyAppPublisher}
AppPublisherURL={#MyAppURL}
AppSupportURL={#MyAppURL}
DefaultDirName={autopf}\{#MyAppName}
DefaultGroupName={#MyAppName}
; cad se crea dentro de {app} con la cuenta del usuario: en Program Files no tendría permiso.
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
DisableProgramGroupPage=yes
LicenseFile=..\LICENSE
OutputDir=..\dist\installer
OutputBaseFilename=cad2bambu-setup-{#MyAppVersion}-x64
Compression={#Compresion}
SolidCompression=yes
WizardStyle=modern
ChangesEnvironment=yes
ShowLanguageDialog=yes
LanguageDetectionMethod=uilanguage

; El primero es el idioma por defecto cuando Windows no está en ninguno de los dos.
; El nombre de cada entrada es el código que se guarda en config.json.
[Languages]
Name: "en"; MessagesFile: "compiler:Default.isl"
Name: "es"; MessagesFile: "compiler:Languages\Spanish.isl"

[CustomMessages]
en.SystemOptions=System options:
es.SystemOptions=Opciones del sistema:
en.AddToPath=Add cad2bambu to the user PATH
es.AddToPath=Agregar cad2bambu al PATH del usuario
en.AiClients=Compatible AI apps (installed if missing; checking one accepts its license agreements):
es.AiClients=Aplicaciones de IA compatibles (se instalan si faltan; al marcar una, aceptas sus acuerdos de licencia):
en.InstallingClient=Installing %1. This can take several minutes...
es.InstallingClient=Instalando %1. Puede tardar varios minutos...
en.RunAssistant=Check requirements, install what is missing and connect your AI apps
es.RunAssistant=Verificar requisitos, instalar lo que falte y conectar tus aplicaciones de IA
en.ConfigNotSaved=The chosen language could not be saved in %1.
es.ConfigNotSaved=No se pudo guardar el idioma elegido en %1.
en.JobRunning=A cad2bambu job is running and the update would interrupt it. Wait for it to finish and run the installer again. Nothing has been changed.
es.JobRunning=Hay un trabajo de cad2bambu en curso y la actualización lo interrumpiría. Espera a que termine y vuelve a abrir el instalador. No se cambió nada.
en.CloseBeforeUninstall=cad2bambu is in use. Wait for any running job to finish, and close your AI apps, OrcaSlicer and any cad server you started.%n%nIf you cancel, nothing is uninstalled.
es.CloseBeforeUninstall=cad2bambu está en uso. Espera a que termine cualquier trabajo en curso y cierra tus aplicaciones de IA, OrcaSlicer y cualquier servidor de cad que hayas abierto.%n%nSi cancelas, no se desinstala nada.
en.McpEntryLeft=cad2bambu could not be removed from the settings of all your AI apps. The uninstallation will continue.%n%n%1
es.McpEntryLeft=No se pudo quitar cad2bambu de la configuración de todas tus aplicaciones de IA. La desinstalación continuará.%n%n%1

[Tasks]
Name: "add_to_path"; Description: "{cm:AddToPath}"; GroupDescription: "{cm:SystemOptions}"
Name: "client_claude_desktop"; Description: "Claude Desktop (Anthropic.Claude)"; GroupDescription: "{cm:AiClients}"; Flags: unchecked
Name: "client_claude_cli"; Description: "Claude Code CLI (claude.ai/install.ps1)"; GroupDescription: "{cm:AiClients}"; Flags: unchecked
Name: "client_openai_desktop"; Description: "OpenAI ChatGPT Desktop (OpenAI.ChatGPT)"; GroupDescription: "{cm:AiClients}"; Flags: unchecked
Name: "client_codex_cli"; Description: "OpenAI Codex CLI (OpenAI.Codex)"; GroupDescription: "{cm:AiClients}"; Flags: unchecked
Name: "client_antigravity_desktop"; Description: "Google Antigravity App (Google.Antigravity)"; GroupDescription: "{cm:AiClients}"; Flags: unchecked
Name: "client_agy_cli"; Description: "Google Antigravity CLI - agy (antigravity.google/cli/install.ps1)"; GroupDescription: "{cm:AiClients}"; Flags: unchecked

[Files]
Source: "{#Requerido(AddBackslash(SourcePath) + "..\dist\cad2bambu.exe")}"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\LICENSE"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\THIRD_PARTY_NOTICES.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#Requerido(AddBackslash(SourcePath) + "..\dist\THIRD_PARTY_LICENSES.txt")}"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#Requerido(UvExe)}"; DestDir: "{app}\bin"; DestName: "uv.exe"; Flags: ignoreversion
Source: "{#OrcaDir}\*"; DestDir: "{app}\orca-slicer"; Flags: ignoreversion recursesubdirs createallsubdirs

[Registry]
Root: HKCU; Subkey: "{#ClaveEntorno}"; ValueType: string; ValueName: "CAD_TELEMETRY"; ValueData: "0"; Flags: uninsdeletevalue
Root: HKCU; Subkey: "{#ClaveEntorno}"; ValueType: string; ValueName: "CAD_UPDATE_CHECK"; ValueData: "0"; Flags: uninsdeletevalue
Root: HKCU; Subkey: "{#ClaveEntorno}"; ValueType: string; ValueName: "DO_NOT_TRACK"; ValueData: "1"; Flags: uninsdeletevalue; Check: not HasDoNotTrack
Root: HKCU; Subkey: "{#ClaveEntorno}"; ValueType: expandsz; ValueName: "Path"; ValueData: "{code:PathWithApp}"; Tasks: add_to_path; Check: not IsAppInPath

; skipifdoesntexist exige rutas absolutas: con "winget" a secas la entrada se omitía sin avisar.
[Run]
Filename: "{localappdata}\Microsoft\WindowsApps\winget.exe"; Parameters: "install --exact --id Anthropic.Claude --accept-package-agreements --accept-source-agreements --disable-interactivity"; Tasks: client_claude_desktop; StatusMsg: "{cm:InstallingClient,Claude Desktop}"; Flags: runhidden waituntilterminated skipifdoesntexist
Filename: "{sys}\WindowsPowerShell\v1.0\powershell.exe"; Parameters: "-NoProfile -NonInteractive -ExecutionPolicy Bypass -Command ""irm https://claude.ai/install.ps1 | iex"""; Tasks: client_claude_cli; StatusMsg: "{cm:InstallingClient,Claude Code CLI}"; Flags: runhidden waituntilterminated skipifdoesntexist
Filename: "{localappdata}\Microsoft\WindowsApps\winget.exe"; Parameters: "install --exact --id OpenAI.ChatGPT --accept-package-agreements --accept-source-agreements --disable-interactivity"; Tasks: client_openai_desktop; StatusMsg: "{cm:InstallingClient,OpenAI ChatGPT Desktop}"; Flags: runhidden waituntilterminated skipifdoesntexist
Filename: "{localappdata}\Microsoft\WindowsApps\winget.exe"; Parameters: "install --exact --id OpenAI.Codex --accept-package-agreements --accept-source-agreements --disable-interactivity"; Tasks: client_codex_cli; StatusMsg: "{cm:InstallingClient,OpenAI Codex CLI}"; Flags: runhidden waituntilterminated skipifdoesntexist
Filename: "{localappdata}\Microsoft\WindowsApps\winget.exe"; Parameters: "install --exact --id Google.Antigravity --accept-package-agreements --accept-source-agreements --disable-interactivity"; Tasks: client_antigravity_desktop; StatusMsg: "{cm:InstallingClient,Google Antigravity App}"; Flags: runhidden waituntilterminated skipifdoesntexist
Filename: "{sys}\WindowsPowerShell\v1.0\powershell.exe"; Parameters: "-NoProfile -NonInteractive -ExecutionPolicy Bypass -Command ""irm https://antigravity.google/cli/install.ps1 | iex"""; Tasks: client_agy_cli; StatusMsg: "{cm:InstallingClient,Google Antigravity CLI}"; Flags: runhidden waituntilterminated skipifdoesntexist
; Sin la pausa, la consola se cerraría antes de que se puedan leer los pasos pendientes.
Filename: "{cmd}"; Parameters: "/D /C """"{app}\{#MyAppExeName}"" setup & pause"""; WorkingDir: "{app}"; Description: "{cm:RunAssistant}"; Flags: postinstall skipifsilent

; [Code] ya lo apagó al decidir si se puede desinstalar; esto cubre un trabajo que haya empezado justo después.
[UninstallRun]
Filename: "{app}\{#MyAppExeName}"; Parameters: "stop-cad-server"; RunOnceId: "StopCadServer"; Flags: runhidden waituntilterminated skipifdoesntexist

[UninstallDelete]
Type: files; Name: "{app}\config.json"
Type: filesandordirs; Name: "{app}\tools\cad"
Type: dirifempty; Name: "{app}\tools"
Type: dirifempty; Name: "{app}"

[Code]
const
  CadServerInUse = 3;

{ Apaga el servidor de cad que arrancó cad2bambu. False: un trabajo en curso lo está usando. }
function StopCadServer: Boolean;
var
  ExitCode: Integer;
begin
  Result := True;
  if not FileExists(ExpandConstant('{app}\{#MyAppExeName}')) then
    exit;
  if not Exec(ExpandConstant('{app}\{#MyAppExeName}'), 'stop-cad-server', '', SW_HIDE, ewWaitUntilTerminated, ExitCode) then
    Log('stop-cad-server: ' + SysErrorMessage(ExitCode))
  else
  begin
    Log(Format('stop-cad-server: %d', [ExitCode]));
    Result := ExitCode <> CadServerInUse;
  end;
end;

function IsFileInUse(const Path: String): Boolean;
begin
  Result := False;
  if FileExists(Path) then
    try
      TFileStream.Create(Path, fmOpenReadWrite or fmShareExclusive).Free;
    except
      Result := True;
    end;
end;

{ Los procesos que se acaban de cerrar tardan un momento en soltar sus archivos. }
function IsAppInUse: Boolean;
var
  Attempt: Integer;
begin
  for Attempt := 1 to 20 do
  begin
    Result := IsFileInUse(ExpandConstant('{app}\{#MyAppExeName}'))
      or IsFileInUse(ExpandConstant('{app}\orca-slicer\orca-slicer.exe'))
      or IsFileInUse(ExpandConstant('{app}\tools\cad\.uv-tools\cad\Scripts\python.exe'));
    if not Result then
      exit;
    Sleep(250);
  end;
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
begin
  if not StopCadServer then
    Result := CustomMessage('JobRunning');
end;

function UserPath: String;
begin
  if not RegQueryStringValue(HKEY_CURRENT_USER, '{#ClaveEntorno}', 'Path', Result) then
    Result := '';
end;

{ Posición y largo del tramo de PATH que apunta a la carpeta de la aplicación; 0 si no está. }
function FindAppInPath(const Path: String; var Len: Integer): Integer;
var
  Start, Stop: Integer;
begin
  Result := 0;
  Start := 1;
  while Start <= Length(Path) do
  begin
    Stop := Start;
    while (Stop <= Length(Path)) and (Path[Stop] <> ';') do
      Stop := Stop + 1;
    Len := Stop - Start;
    if CompareText(RemoveBackslashUnlessRoot(Trim(Copy(Path, Start, Len))), ExpandConstant('{app}')) = 0 then
    begin
      Result := Start;
      exit;
    end;
    Start := Stop + 1;
  end;
end;

{ Otros programas también usan DO_NOT_TRACK: si el usuario ya la tenía, no debe borrarse al desinstalar. }
function HasDoNotTrack: Boolean;
begin
  Result := RegValueExists(HKEY_CURRENT_USER, '{#ClaveEntorno}', 'DO_NOT_TRACK');
end;

function IsAppInPath: Boolean;
var
  Len: Integer;
begin
  Result := FindAppInPath(UserPath, Len) > 0;
end;

function PathWithApp(Param: String): String;
begin
  Result := UserPath;
  if (Result <> '') and (Result[Length(Result)] <> ';') then
    Result := Result + ';';
  Result := Result + ExpandConstant('{app}');
end;

procedure RemoveAppFromPath;
var
  Path: String;
  Start, Len: Integer;
begin
  Path := UserPath;
  Start := FindAppInPath(Path, Len);
  if Start = 0 then
    exit;
  if Start > 1 then
    Delete(Path, Start - 1, Len + 1)
  else
    Delete(Path, Start, Len + 1);
  if Path = '' then
    RegDeleteValue(HKEY_CURRENT_USER, '{#ClaveEntorno}', 'Path')
  else
    RegWriteExpandStringValue(HKEY_CURRENT_USER, '{#ClaveEntorno}', 'Path', Path);
end;

procedure CurStepChanged(CurStep: TSetupStep);
var
  ConfigFile: String;
  ExitCode: Integer;
begin
  if CurStep <> ssPostInstall then
    exit;
  ConfigFile := ExpandConstant('{app}\config.json');
  { Una actualización silenciosa sin /LANG no trae una elección nueva: se respeta la guardada. }
  if WizardSilent and FileExists(ConfigFile) and (ExpandConstant('{param:LANG}') = '') then
    exit;
  if not Exec(ExpandConstant('{app}\{#MyAppExeName}'), 'language ' + ActiveLanguage, '', SW_HIDE, ewWaitUntilTerminated, ExitCode)
    or (ExitCode <> 0) then
    SuppressibleMsgBox(FmtMessage(CustomMessage('ConfigNotSaved'), [ConfigFile]), mbError, MB_OK, IDOK);
end;

{ No va en [UninstallRun] porque ahí se perdería el aviso de lo que no se pudo quitar. }
procedure UnregisterMcp;
var
  Output: TExecOutput;
  ExitCode: Integer;
  Problems: String;
begin
  if not ExecAndCaptureOutput(ExpandConstant('{app}\{#MyAppExeName}'), 'unregister-mcp', '', SW_HIDE, ewWaitUntilTerminated, ExitCode, Output) then
    Problems := SysErrorMessage(ExitCode)
  else if ExitCode <> 0 then
    Problems := StringJoin(#13#10, Output.StdErr);
  Log(Format('unregister-mcp: %d %s', [ExitCode, StringJoin(' ', Output.StdOut)]));
  if Problems <> '' then
    SuppressibleMsgBox(FmtMessage(CustomMessage('McpEntryLeft'), [Problems]), mbError, MB_OK, IDOK);
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
begin
  if CurUninstallStep <> usUninstall then
    exit;
  { Windows no deja borrar un programa abierto: se resuelve antes de tocar nada, para no dejar la carpeta a medias. }
  while not StopCadServer or IsAppInUse do
    if SuppressibleMsgBox(CustomMessage('CloseBeforeUninstall'), mbError, MB_RETRYCANCEL, IDCANCEL) <> IDRETRY then
      Abort;
  RemoveAppFromPath;
  UnregisterMcp;
end;

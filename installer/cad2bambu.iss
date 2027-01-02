; Las pruebas de instalación cambian el nombre y el identificador para no tocar la instalación real.
#ifndef MyAppName
  #define MyAppName "cad2bambu"
#endif
#ifndef IdApp
  #define IdApp "{{8D6B5A3C-4B3D-4F55-9D5E-8B59B4E2A711}"
#endif
#define MyAppVersion "0.7.0"
#define MyAppPublisher "AetherLogik"
#define MyAppURL "https://github.com/ernestodota2011/cad2bambu"
#define MyAppExeName "cad2bambu.exe"
#define PanelExeName "cad2bambu-panel.exe"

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
; Y esta carpeta, para no borrar la de la persona.
#ifndef DatosPanel
  #define DatosPanel "{localappdata}\com.aetherlogik.cad2bambu"
#endif

#define Requerido(str Ruta) FileExists(Ruta) ? Ruta : Error("Falta el componente obligatorio '" + Ruta + "'. Compila con: cargo xtask installer")

[Setup]
AppId={#IdApp}
AppName={#MyAppName}
AppVersion={#MyAppVersion}
AppPublisher={#MyAppPublisher}
AppPublisherURL={#MyAppURL}
AppSupportURL={#MyAppURL}
DefaultDirName={autopf}\{#MyAppName}
DefaultGroupName={#MyAppName}
; cad se crea dentro de {app} con la cuenta del usuario: en Program Files no tendría permiso.
PrivilegesRequired=lowest
; Lo que abre el instalador la hereda, también sin permiso de administrador, y con ella uv no llega a su
; Python: lo tiene detrás de un enlace de carpeta (error 448). Evita que un enlace puesto por otra persona
; lleve al instalador a escribir donde ella no puede. Aquí no hace falta mientras instale sin pedir ese
; permiso y solo en carpetas de quien instala. Lo exige `cargo xtask check` con la prueba
; script_without_redirection_guard_only_writes_in_the_users_own_folders: si falla, no la cambies, quita esto.
RedirectionGuard=no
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
; Lo que no se pudo hacer sin ventana, y su motivo, queda en un archivo de la carpeta temporal.
SetupLogging=yes
UninstallLogging=yes

; El primero es el idioma por defecto cuando Windows no está en ninguno de los dos.
; El nombre de cada entrada es el código que se guarda en config.json.
[Languages]
Name: "en"; MessagesFile: "compiler:Default.isl"
Name: "es"; MessagesFile: "compiler:Languages\Spanish.isl"

[CustomMessages]
en.SystemOptions=System options:
es.SystemOptions=Opciones del sistema:
en.AddToPath=Be able to use cad2bambu from a terminal too
es.AddToPath=Poder usar cad2bambu también desde una terminal
en.AiClients=Compatible AI apps (installed if missing; checking one accepts its license agreements):
es.AiClients=Aplicaciones de IA compatibles (se instalan si faltan; al marcar una, aceptas sus acuerdos de licencia):
en.SetupWindow=Finish the setup in the window that just opened...
es.SetupWindow=Termina la configuración en la ventana que se abrió...
en.RunAssistant=Check requirements, install what is missing and connect your AI apps
es.RunAssistant=Verificar requisitos, instalar lo que falte y conectar tus aplicaciones de IA
en.OpenPanel=Open cad2bambu
es.OpenPanel=Abrir cad2bambu
en.ConfigNotSaved=The chosen language could not be saved in %1.
es.ConfigNotSaved=No se pudo guardar el idioma elegido en %1.
en.BeforeContinuing=One step before continuing
es.BeforeContinuing=Un paso antes de continuar
en.JobRunning=A cad2bambu job is running. Wait for it to finish.
es.JobRunning=Hay un trabajo de cad2bambu en curso. Espera a que termine.
en.AppInUse=cad2bambu is open. Close its window and your AI apps completely, also next to the Windows clock, and close OrcaSlicer and any cad server you started. If you cannot find what to close, restart Windows.
es.AppInUse=cad2bambu está abierto. Cierra su ventana y, por completo, tus aplicaciones de IA, también junto al reloj de Windows, y cierra OrcaSlicer y cualquier servidor de cad que hayas abierto. Si no encuentras qué cerrar, reinicia Windows.
en.ServerNotChecked=The program that creates the parts (cad) could not be checked or closed.%n%nReason: %1%n%nIf you continue and a part is being created, it will be lost.
es.ServerNotChecked=No se pudo comprobar o cerrar el programa que crea las piezas (cad).%n%nMotivo: %1%n%nSi continúas y se está creando una pieza, se perderá.
en.NothingChanged=Nothing has been changed.
es.NothingChanged=No se cambió nada.
en.CancelChangesNothing=If you cancel, nothing is changed.
es.CancelChangesNothing=Si cancelas, no se cambia nada.
en.Retry=&Try again
es.Retry=&Reintentar
en.Continue=&Continue
es.Continue=&Continuar
en.Cancel=Cancel
es.Cancel=Cancelar
en.NoReason=cad2bambu.exe ended with code %1 and did not say why.
es.NoReason=cad2bambu.exe terminó con el código %1 y no dijo por qué.
en.PathNotChanged=Your user PATH could not be changed and is as it was. You can edit it yourself: the cad2bambu folder is %1.
es.PathNotChanged=No se pudo cambiar el PATH de tu usuario y sigue como estaba. Puedes cambiarlo tú: la carpeta de cad2bambu es %1.
en.NotPutBack=The new version was not installed, and the previous one could not be put back completely. Restart Windows and open this installer again.
es.NotPutBack=La versión nueva no se instaló y la anterior no se pudo devolver completa. Reinicia Windows y abre otra vez este instalador.
en.McpEntryLeft=cad2bambu could not be removed from the settings of all your AI apps. The uninstallation will continue.%n%n%1
es.McpEntryLeft=No se pudo quitar cad2bambu de la configuración de todas tus aplicaciones de IA. La desinstalación continuará.%n%n%1

; checkedonce: una actualización no recuerda las apps de IA elegidas antes, o las instalaría otra vez.
[Tasks]
Name: "add_to_path"; Description: "{cm:AddToPath}"; GroupDescription: "{cm:SystemOptions}"
Name: "client_claude_desktop"; Description: "Claude"; GroupDescription: "{cm:AiClients}"; Flags: unchecked checkedonce
Name: "client_claude_cli"; Description: "Claude Code"; GroupDescription: "{cm:AiClients}"; Flags: unchecked checkedonce
Name: "client_openai_desktop"; Description: "ChatGPT"; GroupDescription: "{cm:AiClients}"; Flags: unchecked checkedonce
Name: "client_codex_cli"; Description: "Codex"; GroupDescription: "{cm:AiClients}"; Flags: unchecked checkedonce
Name: "client_antigravity_desktop"; Description: "Antigravity"; GroupDescription: "{cm:AiClients}"; Flags: unchecked checkedonce
Name: "client_agy_cli"; Description: "Antigravity CLI"; GroupDescription: "{cm:AiClients}"; Flags: unchecked checkedonce

; Un instalador que se cortó a media copia deja su archivo temporal.
[InstallDelete]
Type: files; Name: "{app}\is-*.tmp"
Type: files; Name: "{app}\bin\is-*.tmp"
; Hasta la 0.4.0 la ventana usaba WebView2. Solo esa carpeta: al lado está la actualización en curso.
Type: filesandordirs; Name: "{#DatosPanel}\EBWebView"

[Files]
Source: "{#Requerido(AddBackslash(SourcePath) + "..\dist\cad2bambu.exe")}"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#Requerido(AddBackslash(SourcePath) + "..\dist\" + PanelExeName)}"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\LICENSE"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\THIRD_PARTY_NOTICES.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#Requerido(AddBackslash(SourcePath) + "..\dist\THIRD_PARTY_LICENSES.txt")}"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#Requerido(UvExe)}"; DestDir: "{app}\bin"; DestName: "uv.exe"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\{#MyAppName}"; Filename: "{app}\{#PanelExeName}"

[Registry]
Root: HKCU; Subkey: "{#ClaveEntorno}"; ValueType: string; ValueName: "CAD_TELEMETRY"; ValueData: "0"; Flags: uninsdeletevalue; Check: not HasVariable('CAD_TELEMETRY')
Root: HKCU; Subkey: "{#ClaveEntorno}"; ValueType: string; ValueName: "CAD_UPDATE_CHECK"; ValueData: "0"; Flags: uninsdeletevalue; Check: not HasVariable('CAD_UPDATE_CHECK')
Root: HKCU; Subkey: "{#ClaveEntorno}"; ValueType: string; ValueName: "DO_NOT_TRACK"; ValueData: "1"; Flags: uninsdeletevalue; Check: not HasVariable('DO_NOT_TRACK')
Root: HKCU; Subkey: "{#ClaveEntorno}"; ValueType: expandsz; ValueName: "Path"; ValueData: "{code:PathWithApp}"; Tasks: add_to_path; Check: CanAddAppToPath

; Con apps de IA marcadas, [Code] ya abrió esta misma ventana.
[Run]
Filename: "{cmd}"; Parameters: "{code:SetupWindow}"; WorkingDir: "{app}"; Description: "{cm:RunAssistant}"; Flags: postinstall skipifsilent; Check: not HasChosenClients
Filename: "{app}\{#PanelExeName}"; Description: "{cm:OpenPanel}"; Flags: postinstall nowait skipifsilent

; [Code] ya lo apagó al decidir si se puede desinstalar; esto cubre un trabajo que haya empezado justo después.
[UninstallRun]
Filename: "{app}\{#MyAppExeName}"; Parameters: "stop-cad-server"; RunOnceId: "StopCadServer"; Flags: runhidden waituntilterminated skipifdoesntexist

[UninstallDelete]
; Lo que guarda la ventana: las actualizaciones y, si viene de la 0.4.0, los restos de WebView2.
Type: filesandordirs; Name: "{#DatosPanel}"
; Los ajustes, la lista de piezas recientes, las holguras probadas y los turnos entre programas. Las piezas están donde las guardó la persona.
Type: filesandordirs; Name: "{code:StateDir}"
Type: files; Name: "{app}\is-*.tmp"
Type: files; Name: "{app}\bin\is-*.tmp"
Type: dirifempty; Name: "{app}\bin"
Type: files; Name: "{app}\config.json"
Type: filesandordirs; Name: "{app}\tools\cad"
Type: dirifempty; Name: "{app}\tools"
Type: filesandordirs; Name: "{app}\previous"
Type: filesandordirs; Name: "{app}\replaced"
Type: dirifempty; Name: "{app}"

[Code]
const
  CadServerInUse = 3;
  ClientsNotInstalled = 20;

var
  CustomExitCode: Integer;
  AppDir: String;
  IsPreviousAside: Boolean;

{ La misma que elige cad2bambu.exe. }
function StateDir(Param: String): String;
begin
  Result := GetEnv('XDG_STATE_HOME');
  if Result = '' then
    Result := GetEnv('USERPROFILE') + '\.local\state';
  Result := Result + '\cad2bambu';
end;

{ La ventana de cad2bambu actualiza sin páginas, pero con una persona delante. }
function IsFromPanel: Boolean;
begin
  Result := ExpandConstant('{param:PANEL}') = '1';
end;

function IsSilent: Boolean;
begin
  if IsUninstaller then
    Result := UninstallSilent
  else
    Result := WizardSilent and not IsFromPanel;
end;

{ En modo silencioso no hay quien cierre un aviso: queda en el registro. }
procedure Warn(const Text: String);
begin
  if IsSilent then
    Log(Text)
  else
    SuppressibleMsgBox(Text, mbError, MB_OK, IDOK);
end;

{ Ejecuta cad2bambu.exe sin ventana. Si no devuelve 0, Reason dice por qué. }
function RunApp(const Params: String; var Reason: String): Integer;
var
  Output: TExecOutput;
begin
  Reason := '';
  try
    if not ExecAndCaptureOutput(ExpandConstant('{app}\{#MyAppExeName}'), Params, '', SW_HIDE, ewWaitUntilTerminated, Result, Output) then
    begin
      Reason := SysErrorMessage(Result);
      Result := -1;
    end
    else if Result <> 0 then
      Reason := Trim(StringJoin(#13#10, Output.StdErr));
  except
    Reason := GetExceptionMessage;
    Result := -1;
  end;
  if (Result <> 0) and (Reason = '') then
    Reason := FmtMessage(CustomMessage('NoReason'), [IntToStr(Result)]);
  Log(Format('%s: %d'#13#10'%s'#13#10'%s', [Params, Result, StringJoin(#13#10, Output.StdOut), Reason]));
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

{ El servidor de cad corre a la vez con el Python de su entorno y con el de uv, que está aparte. }
function IsCadInUse: Boolean;
var
  Cad, Python: String;
  Found: TFindRec;
begin
  Cad := ExpandConstant('{app}\tools\cad\');
  Result := IsFileInUse(Cad + '.bin\cad.exe') or IsFileInUse(Cad + '.uv-tools\cad\Scripts\python.exe');
  if not Result and FindFirst(Cad + '.uv-python\*', Found) then
    try
      repeat
        Python := Cad + '.uv-python\' + Found.Name;
        Result := IsFileInUse(Python + '\python.exe') or IsFileInUse(Python + '\pythonw.exe');
      until Result or not FindNext(Found);
    finally
      FindClose(Found);
    end;
end;

function IsAppInUse: Boolean;
begin
  { cad solo se borra al desinstalar: una actualización no lo toca. }
  Result := IsFileInUse(ExpandConstant('{app}\{#MyAppExeName}'))
    or IsFileInUse(ExpandConstant('{app}\{#PanelExeName}'))
    or IsFileInUse(ExpandConstant('{app}\bin\uv.exe'))
    or IsFileInUse(ExpandConstant('{app}\orca-slicer\orca-slicer.exe'))
    or (IsUninstaller and IsCadInUse);
end;

function MovePrograms(const Source, Target: String; const Programs: TArrayOfString): Boolean;
var
  Index: Integer;
  OldName, NewName: String;
begin
  Result := True;
  for Index := 0 to GetArrayLength(Programs) - 1 do
  begin
    OldName := Source + '\' + Programs[Index];
    NewName := Target + '\' + Programs[Index];
    if Result and FileOrDirExists(OldName) then
    begin
      DelTree(NewName, False, True, True);
      Result := ForceDirectories(ExtractFileDir(NewName)) and RenameFile(OldName, NewName);
    end;
  end;
end;

function PutPreviousBack: Boolean;
begin
  Result := MovePrograms(AppDir + '\previous', AppDir, ['{#MyAppExeName}', '{#PanelExeName}', 'bin\uv.exe', 'orca-slicer']);
  if Result then
    DelTree(AppDir + '\previous', True, True, True);
end;

{ Toma su nombre al final: una copia cortada no debe volver nunca a su sitio. }
function CopyAside(const Name: String): Boolean;
var
  Partial: String;
begin
  Partial := AppDir + '\previous\partial.tmp';
  Result := not FileExists(AppDir + '\' + Name)
    or (CopyFile(AppDir + '\' + Name, Partial, False) and RenameFile(Partial, AppDir + '\previous\' + Name));
end;

{ orca-slicer venía hasta la 0.2.2: se aparta con lo demás y, al terminar, se borra con ello.
  Inno no devuelve los archivos que ya reemplazó. Por eso la versión anterior se aparta entera antes de
  copiar la nueva, y vuelve a su sitio si la nueva no llega a quedar instalada. La ventana y cad2bambu.exe
  se copian en vez de moverse: si el instalador muere aquí, queda una ventana que ofrece terminar. }
function SetPreviousAside: Boolean;
begin
  AppDir := ExpandConstant('{app}');
  IsPreviousAside := True;
  { Si la PC se apagó a media actualización, lo que funciona sigue apartado. }
  Result := PutPreviousBack;
  { Sin cad2bambu.exe es la primera instalación: lo que haya en la carpeta es de la persona. }
  if Result and FileExists(AppDir + '\{#MyAppExeName}') then
  begin
    Result := ForceDirectories(AppDir + '\previous')
      and CopyAside('{#MyAppExeName}')
      and CopyAside('{#PanelExeName}')
      and MovePrograms(AppDir, AppDir + '\previous', ['bin\uv.exe', 'orca-slicer']);
    if not Result then
      PutPreviousBack;
  end;
end;

{ Primero cambia de nombre: un resto que no se deje borrar no debe volver nunca a su sitio. El antivirus
  puede retenerlo un momento. }
procedure DeletePrevious;
var
  Attempt: Integer;
begin
  IsPreviousAside := False;
  for Attempt := 1 to 20 do
  begin
    DelTree(AppDir + '\replaced', True, True, True);
    if not DirExists(AppDir + '\previous') or RenameFile(AppDir + '\previous', AppDir + '\replaced') then
      break;
    Log('previous todavía está en uso');
    Sleep(250);
  end;
  DelTree(AppDir + '\replaced', True, True, True);
end;

{ Los procesos que se acaban de cerrar tardan un momento en soltar sus archivos. }
function CanReplaceFiles: Boolean;
var
  Attempt: Integer;
begin
  for Attempt := 1 to 20 do
  begin
    Result := not IsAppInUse and (IsUninstaller or SetPreviousAside);
    if Result then
      exit;
    Sleep(250);
  end;
end;

{ Apaga el servidor de cad que arrancó cad2bambu y comprueba que nada esté abierto, para no dejar la
  carpeta a medias. Si no se puede seguir, Obstacle dice por qué y no se cambió nada. }
function IsReadyToChange(var Obstacle: String): Boolean;
var
  ExitCode, Buttons, Answer: Integer;
  Reason: String;
  Labels: TArrayOfString;
  IgnoresServer: Boolean;
begin
  IgnoresServer := False;
  repeat
    Obstacle := '';
    Buttons := MB_RETRYCANCEL;
    Labels := [CustomMessage('Retry'), CustomMessage('Cancel')];
    if not IgnoresServer and FileExists(ExpandConstant('{app}\{#MyAppExeName}')) then
    begin
      ExitCode := RunApp('stop-cad-server', Reason);
      if ExitCode = CadServerInUse then
        Obstacle := CustomMessage('JobRunning')
      else if ExitCode <> 0 then
      begin
        Obstacle := FmtMessage(CustomMessage('ServerNotChecked'), [Reason]);
        Buttons := MB_ABORTRETRYIGNORE;
        Labels := [CustomMessage('Retry'), CustomMessage('Continue'), CustomMessage('Cancel')];
      end;
    end;
    if (Obstacle = '') and not CanReplaceFiles then
      Obstacle := CustomMessage('AppInUse');
    Result := Obstacle = '';
    if Result then
      exit;
    Log(Obstacle);
    if IsSilent then
      exit;
    Answer := SuppressibleTaskDialogMsgBox(CustomMessage('BeforeContinuing'), Obstacle + #13#10#13#10 + CustomMessage('CancelChangesNothing'), mbError, Buttons, Labels, 0, IDCANCEL);
    IgnoresServer := IgnoresServer or (Answer = IDIGNORE);
  until (Answer <> IDRETRY) and (Answer <> IDIGNORE);
end;

{ Sin ventana se comprueba aquí: el motivo que devuelve PrepareToInstall sale siempre en un cuadro que
  se queda esperando, y al devolver False en modo silencioso el instalador termina solo. }
function NextButtonClick(CurPageID: Integer): Boolean;
var
  Obstacle: String;
begin
  Result := not WizardSilent or (CurPageID <> wpReady) or IsReadyToChange(Obstacle);
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
begin
  if not WizardSilent and not IsReadyToChange(Result) then
    Result := Result + #13#10#13#10 + CustomMessage('NothingChanged');
end;

function HasVariable(Name: String): Boolean;
begin
  Result := RegValueExists(HKEY_CURRENT_USER, '{#ClaveEntorno}', Name);
end;

{ False: hay un PATH pero no se pudo leer. Escribirlo borraría lo que tiene. }
function ReadUserPath(var Path: String): Boolean;
begin
  Path := '';
  Result := RegQueryStringValue(HKEY_CURRENT_USER, '{#ClaveEntorno}', 'Path', Path) or not HasVariable('Path');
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

function CanAddAppToPath: Boolean;
var
  Path: String;
  Len: Integer;
begin
  Result := ReadUserPath(Path) and (FindAppInPath(Path, Len) = 0);
end;

function PathWithApp(Param: String): String;
begin
  ReadUserPath(Result);
  if (Result <> '') and (Result[Length(Result)] <> ';') then
    Result := Result + ';';
  Result := Result + ExpandConstant('{app}');
end;

procedure RemoveAppFromPath;
var
  Path: String;
  Start, Len: Integer;
  Changed: Boolean;
begin
  Changed := ReadUserPath(Path);
  if Changed then
  begin
    Start := FindAppInPath(Path, Len);
    if Start = 0 then
      exit;
    if Start > 1 then
      Delete(Path, Start - 1, Len + 1)
    else
      Delete(Path, Start, Len + 1);
    if Path = '' then
      Changed := RegDeleteValue(HKEY_CURRENT_USER, '{#ClaveEntorno}', 'Path')
    else
      Changed := RegWriteExpandStringValue(HKEY_CURRENT_USER, '{#ClaveEntorno}', 'Path', Path);
  end;
  if not Changed then
    Warn(FmtMessage(CustomMessage('PathNotChanged'), [ExpandConstant('{app}')]));
end;

procedure AddIfChosen(var Clients: String; const Task, Client: String);
begin
  if not WizardIsTaskSelected(Task) then
    exit;
  if Clients <> '' then
    Clients := Clients + ',';
  Clients := Clients + Client;
end;

{ Las apps de IA marcadas, con los nombres que entiende cad2bambu.exe. }
function ChosenClients: String;
begin
  Result := '';
  AddIfChosen(Result, 'client_claude_desktop', 'claude-desktop');
  AddIfChosen(Result, 'client_claude_cli', 'claude-cli');
  AddIfChosen(Result, 'client_openai_desktop', 'chatgpt-desktop');
  AddIfChosen(Result, 'client_codex_cli', 'codex-cli');
  AddIfChosen(Result, 'client_antigravity_desktop', 'antigravity-desktop');
  AddIfChosen(Result, 'client_agy_cli', 'agy-cli');
end;

function HasChosenClients: Boolean;
begin
  Result := ChosenClients <> '';
end;

{ Sin la pausa, la consola se cerraría antes de que se pueda leer lo que falta. }
function SetupWindow(Options: String): String;
begin
  Result := '/D /C ""' + ExpandConstant('{app}\{#MyAppExeName}') + '" setup' + Options + ' & pause"';
end;

{ Instalar una app de IA puede fallar o pedir algo, y [Run] no mira el resultado: con ventana, la
  persona lo ve en la de setup; sin ella, queda en el registro y en el código de salida. }
procedure InstallChosenClients;
var
  ExitCode: Integer;
  Reason: String;
begin
  if WizardSilent then
  begin
    if RunApp('install-clients ' + ChosenClients, Reason) <> 0 then
      CustomExitCode := ClientsNotInstalled;
    exit;
  end;
  WizardForm.StatusLabel.Caption := CustomMessage('SetupWindow');
  if not Exec(ExpandConstant('{cmd}'), SetupWindow(' --clients ' + ChosenClients), ExpandConstant('{app}'), SW_SHOWNORMAL, ewWaitUntilTerminated, ExitCode) then
    Warn(SysErrorMessage(ExitCode));
end;

procedure SaveLanguage;
var
  ConfigFile, Reason: String;
  HasChoice: Boolean;
begin
  ConfigFile := StateDir('') + '\config.json';
  { Hasta la 0.6.4 estaba junto al programa, y vale hasta que se guarda algo. }
  HasChoice := FileExists(ConfigFile) or FileExists(ExpandConstant('{app}\config.json'));
  { Una actualización silenciosa sin /LANG no trae una elección nueva: se respeta la guardada. }
  if WizardSilent and HasChoice and (ExpandConstant('{param:LANG}') = '') then
    exit;
  if RunApp('language ' + ActiveLanguage, Reason) <> 0 then
    Warn(FmtMessage(CustomMessage('ConfigNotSaved'), [ConfigFile]) + #13#10#13#10 + Reason);
end;

procedure CurStepChanged(CurStep: TSetupStep);
var
  Path, Reason: String;
begin
  if CurStep <> ssPostInstall then
    exit;
  DeletePrevious;
  SaveLanguage;
  if WizardIsTaskSelected('add_to_path') and not ReadUserPath(Path) then
    Warn(FmtMessage(CustomMessage('PathNotChanged'), [ExpandConstant('{app}')]));
  { Una actualización silenciosa no pasa por setup, y la guía de las apps de IA se quedaría en la anterior. }
  if RunApp('refresh-skill', Reason) <> 0 then
    Warn(Reason);
  if HasChosenClients then
    InstallChosenClients;
end;

function GetCustomSetupExitCode: Integer;
begin
  Result := CustomExitCode;
end;

procedure InitializeWizard;
begin
  AppDir := WizardDirValue;
end;

{ Inno lo llama siempre al cerrarse, también si se canceló o falló a media copia. }
procedure DeinitializeSetup;
var
  Attempt, ErrorCode: Integer;
begin
  for Attempt := 1 to 20 do
  begin
    if not IsPreviousAside or PutPreviousBack then
      break;
    if Attempt = 20 then
      Warn(CustomMessage('NotPutBack'));
    Sleep(250);
  end;
  if IsFromPanel and not Exec(AppDir + '\{#PanelExeName}', '', AppDir, SW_SHOWNORMAL, ewNoWait, ErrorCode) then
    Log(SysErrorMessage(ErrorCode));
end;

{ No va en [UninstallRun] porque ahí se perdería el aviso de lo que no se pudo quitar. }
procedure UnregisterMcp;
var
  Reason: String;
begin
  if RunApp('unregister-mcp', Reason) <> 0 then
    Warn(FmtMessage(CustomMessage('McpEntryLeft'), [Reason]));
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  Obstacle: String;
begin
  if CurUninstallStep <> usUninstall then
    exit;
  if not IsReadyToChange(Obstacle) then
    Abort;
  RemoveAppFromPath;
  UnregisterMcp;
end;

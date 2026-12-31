//! Con el permiso de la persona, cierra lo que tiene abierto cad2bambu.exe para poder actualizarlo, y
//! después vuelve a abrir las apps que cerró. Las reconoce por su carpeta: el nombre no basta, porque
//! `claude.exe` es tanto la app de escritorio como la de terminal.

use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use std::{env, fs, iter, thread};

use cad2bambu_core::{CoreError, ErrorCode, is_job_running, tr};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::connections::AppFamily;
use crate::mcp_config::atomic_write_text;
use crate::process::{ask_with_limit, utf8_powershell_args};

const INPUT_ENV: &str = "CAD2BAMBU_INPUT";
/// Una app con varias ventanas las cierra de una en una.
const SCRIPT_LIMIT: Duration = Duration::from_secs(120);
const REOPEN_LIMIT: Duration = Duration::from_secs(20);
const REOPEN_POLL: Duration = Duration::from_secs(1);
/// Pasado un día, abrir una app de repente ya no se entendería.
const CLOSED_MAX_AGE_SECS: u64 = 24 * 60 * 60;
const MAX_ANCESTORS: usize = 64;

/// La línea de órdenes puede llevar secretos: solo se pide la de cad2bambu.exe.
const LIST: &str = "
$ErrorActionPreference = 'Stop'
$orders = @{}
Get-CimInstance Win32_Process -Filter 'Name=''cad2bambu.exe''' -Property ProcessId,CommandLine |
  ForEach-Object { $orders[$_.ProcessId] = $_.CommandLine }
$all = Get-CimInstance Win32_Process -Property ProcessId,ParentProcessId,CreationDate,ExecutablePath |
  ForEach-Object {
    @{
      pid = $_.ProcessId
      parent = $_.ParentProcessId
      created = $(if ($_.CreationDate) { $_.CreationDate.ToFileTimeUtc() } else { 0 })
      exe = [string]$_.ExecutablePath
      order = [string]$orders[$_.ProcessId]
    }
  }
ConvertTo-Json -InputObject @($all) -Compress";

/// Mientras `$found` siga abierto, Windows no da su número a otro proceso.
const FIND: &str = "
$ErrorActionPreference = 'Stop'
function Find($want) {
  try { $found = [Diagnostics.Process]::GetProcessById($want.pid) } catch { return }
  if ($null -eq $found.Handle) { return }
  $now = Get-CimInstance Win32_Process -Filter ('ProcessId=' + $want.pid) -Property CreationDate,ExecutablePath
  if ($now.CreationDate -and $now.CreationDate.ToFileTimeUtc() -eq $want.created -and $now.ExecutablePath -eq $want.exe) { $found }
}";

/// Contesta «hidden» si la app sigue en marcha sin ninguna ventana. Si no contesta nada, se cerró o
/// tiene una ventana que no se cierra, casi siempre porque le pregunta algo a la persona.
const CLOSE: &str = "
$want = $env:CAD2BAMBU_INPUT | ConvertFrom-Json
$app = Find $want
if (-not $app) { exit }
$last = $null
while (-not $app.WaitForExit(250)) {
  $app.Refresh()
  $window = $app.MainWindowHandle
  if ($window -ne $last) {
    $last = $window
    $until = [DateTime]::UtcNow.AddMilliseconds($want.patience)
    if ($window -ne [IntPtr]::Zero -and -not $app.CloseMainWindow()) { exit }
  } elseif ([DateTime]::UtcNow -gt $until) {
    if ($window -eq [IntPtr]::Zero) { 'hidden' }
    exit
  }
}";

/// Lo que no se deje terminar se ve al volver a mirar los procesos.
const STOP: &str = "
foreach ($want in ($env:CAD2BAMBU_INPUT | ConvertFrom-Json)) {
  $found = Find $want
  if (-not $found) { continue }
  if ($want.hidden -and $found.MainWindowHandle -ne [IntPtr]::Zero) { exit }
  try { $found.Kill() } catch { continue }
  $null = $found.WaitForExit(5000)
}";

const START_ID: &str = "
$ErrorActionPreference = 'Stop'
$app = Get-StartApps | Where-Object { $_.AppID -like ($env:CAD2BAMBU_INPUT + '!*') } | Select-Object -First 1
[Console]::Out.Write($app.AppID)";

#[derive(Debug, PartialEq)]
struct KnownApp {
    family: AppFamily,
    /// Dentro de `%LOCALAPPDATA%`.
    local_folders: &'static [&'static str],
    /// Dentro de `%ProgramFiles%`.
    shared_folders: &'static [&'static str],
    /// Nombre y editor de su paquete de la Tienda.
    package: Option<&'static str>,
    /// El programa que tiene la ventana. Sin él, vale el primero que se abrió.
    program: Option<&'static str>,
}

static KNOWN_APPS: [KnownApp; 3] = [
    KnownApp {
        family: AppFamily::Claude,
        local_folders: &["AnthropicClaude", r"Programs\claude"],
        shared_folders: &[],
        package: Some("Claude_pzs8sxrjxfjjc"),
        program: Some("claude.exe"),
    },
    KnownApp {
        family: AppFamily::OpenAi,
        local_folders: &[],
        shared_folders: &[],
        package: Some("OpenAI.Codex_2p2nqsd0c76g0"),
        program: None,
    },
    KnownApp {
        family: AppFamily::Antigravity,
        local_folders: &[r"Programs\Antigravity"],
        shared_folders: &["Antigravity"],
        package: None,
        program: Some("Antigravity.exe"),
    },
];

/// Dónde está instalada una app conocida.
#[derive(Debug, Clone, PartialEq)]
struct Home {
    app: &'static KnownApp,
    folder: PathBuf,
    is_package: bool,
}

impl Home {
    fn is_main(&self, exe: &Path) -> bool {
        self.app.program.is_none_or(|name| is_named(exe, name))
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
struct Process {
    pid: u32,
    parent: u32,
    created: i64,
    /// Vacía si Windows no deja verla.
    exe: PathBuf,
    order: String,
}

impl Process {
    /// Windows reutiliza los números: solo junto a la hora dicen de qué proceso se habla.
    fn id(&self) -> (u32, i64) {
        (self.pid, self.created)
    }

    fn target(&self) -> Value {
        json!({"pid": self.pid, "created": self.created, "exe": self.exe})
    }

    fn is_mcp_server(&self) -> bool {
        let order = self.order.to_lowercase();
        let after_name = order.rsplit("cad2bambu").next().unwrap_or_default();
        let mut args = after_name
            .trim_start_matches(".exe")
            .trim_start_matches('"')
            .split_whitespace();
        args.next() == Some("mcp")
    }
}

#[derive(Debug, Clone, PartialEq)]
struct OpenApp {
    home: Home,
    main: Process,
}

/// Lo que impide actualizar y tiene que cerrar la persona.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Obstacle {
    Working,
    OtherWindow,
    Slicer,
}

#[derive(Debug, Default)]
struct InUse {
    apps: Vec<OpenApp>,
    servers: Vec<Process>,
    /// Los servidores que no abrió una app conocida: son de una terminal, un editor u otro programa.
    sessions: Vec<Process>,
    obstacle: Option<Obstacle>,
}

impl InUse {
    fn ids(&self) -> Vec<(u32, i64)> {
        let apps = self.apps.iter().map(|app| &app.main);
        apps.chain(&self.sessions).map(Process::id).collect()
    }

    fn still_open(&self, stuck: bool) -> StillOpen {
        let is_open = |family: &AppFamily| self.apps.iter().any(|a| a.home.app.family == *family);
        StillOpen {
            apps: AppFamily::ALL.into_iter().filter(is_open).collect(),
            sessions: !self.sessions.is_empty(),
            stuck,
        }
    }
}

/// Lo que hay que cerrar para actualizar.
#[derive(Debug, PartialEq, Serialize)]
pub struct StillOpen {
    pub apps: Vec<AppFamily>,
    pub sessions: bool,
    /// Se intentó cerrar y sigue abierto.
    pub stuck: bool,
}

#[derive(Debug, PartialEq, Serialize)]
pub struct Reopened {
    /// Las apps que se cerraron y no se pudieron volver a abrir.
    pub missing: Vec<AppFamily>,
    /// Si alguna sesión de terminal o editor se quedó sin cad2bambu.
    pub sessions: bool,
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct Closed {
    at_unix: u64,
    sessions: bool,
    apps: Vec<ClosedApp>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ClosedApp {
    family: AppFamily,
    open: HowToOpen,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum HowToOpen {
    Program(PathBuf),
    /// El identificador con el que el menú Inicio abre una app de la Tienda.
    Package(String),
}

pub struct Surroundings {
    pub install_dir: PathBuf,
    pub local_app_data: PathBuf,
    pub program_files: PathBuf,
    /// Donde se apunta lo que se cerró, para abrirlo aunque esta ventana ya no exista.
    pub closed_file: PathBuf,
    /// Lo que se espera a que una app se cierre antes de darla por escondida o preguntando algo.
    pub patience: Duration,
    pub is_job_running: fn() -> Result<bool, CoreError>,
}

#[derive(Default)]
struct Work {
    /// Lo que la persona vio y aceptó cerrar.
    shown: Vec<(u32, i64)>,
    /// El instalador ya está abierto: la próxima ventana abrirá las apps.
    handed_over: bool,
}

pub struct RunningApps {
    around: Surroundings,
    work: Mutex<Work>,
    abandoned: AtomicBool,
}

impl RunningApps {
    pub fn new(around: Surroundings) -> Self {
        Self {
            around,
            work: Mutex::default(),
            abandoned: AtomicBool::new(false),
        }
    }

    pub fn on_this_pc(install_dir: PathBuf, closed_file: PathBuf) -> Self {
        let folder = |name| env::var_os(name).map(PathBuf::from).unwrap_or_default();
        Self::new(Surroundings {
            install_dir,
            local_app_data: folder("LOCALAPPDATA"),
            program_files: folder("ProgramFiles"),
            closed_file,
            patience: Duration::from_secs(10),
            is_job_running,
        })
    }

    /// Llama a `install` cuando nada tiene abierto cad2bambu. Si hay algo que cerrar y la persona no
    /// lo ha aceptado todavía, o si algo no se dejó cerrar, no instala y dice qué es.
    pub fn close_then(
        &self,
        accepted: bool,
        install: impl FnOnce() -> Result<(), CoreError>,
    ) -> Result<Option<StillOpen>, CoreError> {
        let mut work = self.work();
        self.can_go_on()?;
        // Si no se pudo mirar, el instalador lo comprueba otra vez y dice qué hay que cerrar.
        if let Ok(now) = self.look() {
            if let Some(obstacle) = now.obstacle {
                return Err(in_the_way(obstacle));
            }
            let ids = now.ids();
            if !ids.is_empty() {
                let saw_all = ids.iter().all(|id| work.shown.contains(id));
                if !accepted || !saw_all {
                    work.shown = ids;
                    return Ok(Some(now.still_open(false)));
                }
                if let Some(left) = self.close(&now)? {
                    return Ok(Some(left));
                }
            }
        }
        self.can_go_on()?;
        install()?;
        work.handed_over = true;
        Ok(None)
    }

    /// Abre las apps que se cerraron y siguen cerradas. La lista se usa una sola vez.
    pub fn reopen(&self) -> Reopened {
        self.open_closed().0
    }

    fn open_closed(&self) -> (Reopened, Closed) {
        let work = self.work();
        let closed = if work.handed_over {
            Closed::default()
        } else {
            self.take_closed()
        };
        let running = if closed.apps.is_empty() {
            Vec::new()
        } else {
            processes().unwrap_or_default()
        };
        let to_open = AppFamily::ALL.into_iter().filter(|family| {
            closed.apps.iter().any(|app| app.family == *family) && !self.is_open(&running, *family)
        });
        let (mut opening, mut missing): (Vec<_>, Vec<_>) = to_open.partition(|family| {
            let mut known = closed.apps.iter().filter(|app| app.family == *family);
            known.any(|app| self.can_open(app) && open(&app.open))
        });
        let started = Instant::now();
        while !opening.is_empty() && started.elapsed() < REOPEN_LIMIT {
            thread::sleep(REOPEN_POLL);
            let running = processes().unwrap_or_default();
            opening.retain(|family| !self.is_open(&running, *family));
        }
        missing.append(&mut opening);
        let reopened = Reopened {
            missing,
            sessions: closed.sessions,
        };
        (reopened, closed)
    }

    pub fn has_closed(&self) -> bool {
        self.around.closed_file.is_file()
    }

    /// Para cuando se cierra la ventana a medias: deja de cerrar apps y abre las que cerró.
    pub fn abandon(&self) {
        self.abandoned.store(true, Ordering::SeqCst);
        let (reopened, mut closed) = self.open_closed();
        closed
            .apps
            .retain(|app| reopened.missing.contains(&app.family));
        // Esta ventana ya no se ve: lo que falte lo cuenta la próxima.
        if !closed.apps.is_empty() || closed.sessions {
            let _ = self.note(|noted| *noted = closed);
        }
    }

    fn work(&self) -> MutexGuard<'_, Work> {
        self.work.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn can_go_on(&self) -> Result<(), CoreError> {
        if self.abandoned.load(Ordering::SeqCst) {
            return Err(not_closed());
        }
        match (self.around.is_job_running)() {
            Ok(false) => Ok(()),
            Ok(true) => Err(job_running()),
            Err(_) => Err(not_closed()),
        }
    }

    /// Lo que quedó abierto, si quedó algo.
    fn close(&self, now: &InUse) -> Result<Option<StillOpen>, CoreError> {
        // Una app que no se sabría volver a abrir no se cierra: se le pide a la persona.
        let apps: Vec<(&OpenApp, ClosedApp)> = now
            .apps
            .iter()
            .filter_map(|app| Some((app, self.how_to_open(app)?)))
            .collect();
        self.note(|closed| closed.apps.extend(apps.iter().map(|(_, app)| app.clone())))?;
        for (app, _) in &apps {
            self.can_go_on()?;
            self.close_app(app)?;
        }
        let mut left = self.look()?;
        // El servidor de una app cerrada puede tardar en irse. Los de las sesiones se cortan solo si
        // ya no queda ninguna app por cerrar: si no, tal vez no se instale.
        let all_closed = left.apps.is_empty();
        let servers: Vec<Value> = left
            .sessions
            .iter()
            .filter(|server| now.servers.contains(server))
            .filter(|server| all_closed || !now.sessions.contains(server))
            .map(Process::target)
            .collect();
        if !servers.is_empty() {
            self.can_go_on()?;
            if all_closed && !now.sessions.is_empty() {
                self.note(|closed| closed.sessions = true)?;
            }
            stop(servers)?;
            left = self.look()?;
        }
        Ok((!left.servers.is_empty()).then(|| left.still_open(true)))
    }

    fn close_app(&self, app: &OpenApp) -> Result<(), CoreError> {
        let mut main = app.main.target();
        main["patience"] = json!(self.around.patience.as_millis());
        let answer = powershell(&format!("{FIND}{CLOSE}"), &main.to_string())?;
        if answer.trim() != "hidden" {
            return Ok(());
        }
        self.can_go_on()?;
        let all = processes()?;
        let mut main = app.main.target();
        // Si la persona la abrió otra vez entre medias, no se termina.
        main["hidden"] = json!(true);
        let others = self.others_of(&all, app).map(Process::target);
        stop(iter::once(main).chain(others).collect())
    }

    /// Los demás procesos de la app, sin los programas ajenos que abrió: un navegador, por ejemplo.
    fn others_of<'a>(
        &'a self,
        all: &'a [Process],
        app: &'a OpenApp,
    ) -> impl Iterator<Item = &'a Process> {
        all.iter().filter(move |process| {
            ancestors(all, process).any(|ancestor| ancestor.id() == app.main.id())
                && (self.home_of(&process.exe).as_ref() == Some(&app.home)
                    || self.is_our_server(process))
        })
    }

    fn look(&self) -> Result<InUse, CoreError> {
        Ok(self.in_use(&processes()?))
    }

    fn in_use(&self, all: &[Process]) -> InUse {
        let mut found = InUse::default();
        for process in all {
            let Some(program) = self.our_program(process) else {
                continue;
            };
            match program.to_str() {
                Some("cad2bambu.exe") if process.is_mcp_server() => {
                    found.servers.push(process.clone());
                    match self.app_behind(all, process) {
                        Some(app) if found.apps.contains(&app) => {}
                        Some(app) => found.apps.push(app),
                        None => found.sessions.push(process.clone()),
                    }
                }
                Some("cad2bambu.exe" | r"bin\uv.exe") => found.obstacle = Some(Obstacle::Working),
                Some("cad2bambu-panel.exe") if process.pid != std::process::id() => {
                    found.obstacle = Some(Obstacle::OtherWindow);
                }
                _ if program.starts_with("orca-slicer") => {
                    found.obstacle = Some(Obstacle::Slicer);
                }
                _ => {}
            }
        }
        found
    }

    /// Su lugar dentro de la carpeta instalada, en minúsculas.
    fn our_program(&self, process: &Process) -> Option<PathBuf> {
        let install_dir = comparable(&self.around.install_dir);
        let exe = comparable(&process.exe);
        Some(exe.strip_prefix(install_dir).ok()?.to_path_buf())
    }

    fn is_our_server(&self, process: &Process) -> bool {
        self.our_program(process).as_deref() == Some(Path::new("cad2bambu.exe"))
            && process.is_mcp_server()
    }

    /// La app de escritorio que abrió `server`. Decide quien lo abrió directamente: un programa de
    /// terminal lanzado desde una app puede tener trabajo que no se recupera.
    fn app_behind(&self, all: &[Process], server: &Process) -> Option<OpenApp> {
        let mut chain = ancestors(all, server)
            .skip_while(|process| is_named(&process.exe, "cmd.exe"))
            .peekable();
        let home = self.home_of(&chain.peek()?.exe)?;
        let main = chain
            .take_while(|process| self.home_of(&process.exe).as_ref() == Some(&home))
            .filter(|process| home.is_main(&process.exe))
            .last()?
            .clone();
        Some(OpenApp { home, main })
    }

    fn home_of(&self, exe: &Path) -> Option<Home> {
        let exe = comparable(exe);
        let Surroundings {
            local_app_data,
            program_files,
            ..
        } = &self.around;
        KNOWN_APPS.iter().find_map(|app| {
            let local = app.local_folders.iter().map(|f| local_app_data.join(f));
            let shared = app.shared_folders.iter().map(|f| program_files.join(f));
            let mut folders = local.chain(shared).map(|folder| comparable(&folder));
            let folder = folders.find(|folder| exe.starts_with(folder));
            let is_package = folder.is_none();
            let folder =
                folder.or_else(|| package_folder(&program_files.join("WindowsApps"), app, &exe))?;
            Some(Home {
                app,
                folder,
                is_package,
            })
        })
    }

    fn is_open(&self, all: &[Process], family: AppFamily) -> bool {
        all.iter().any(|process| {
            self.home_of(&process.exe)
                .is_some_and(|home| home.app.family == family && home.is_main(&process.exe))
        })
    }

    fn how_to_open(&self, app: &OpenApp) -> Option<ClosedApp> {
        let known = app.home.app;
        let open = if app.home.is_package {
            HowToOpen::Package(powershell(START_ID, known.package?).ok()?)
        } else {
            // La carpeta de la versión en marcha desaparece si la app se actualiza al cerrarse; el
            // programa de la carpeta principal, no.
            let stable = app.home.folder.join(known.program?);
            HowToOpen::Program(if stable.is_file() {
                stable
            } else {
                app.main.exe.clone()
            })
        };
        let app = ClosedApp {
            family: known.family,
            open,
        };
        self.can_open(&app).then_some(app)
    }

    /// La lista pudo cambiarla otro programa: de ella solo se abren las apps conocidas.
    fn can_open(&self, app: &ClosedApp) -> bool {
        match &app.open {
            HowToOpen::Program(exe) => {
                exe.is_file()
                    && self.home_of(exe).is_some_and(|home| {
                        home.app.family == app.family && !home.is_package && home.is_main(exe)
                    })
            }
            HowToOpen::Package(id) => KNOWN_APPS
                .iter()
                .filter(|known| known.family == app.family)
                .filter_map(|known| known.package)
                .any(|package| is_start_id_of(package, id)),
        }
    }

    fn note(&self, change: impl FnOnce(&mut Closed)) -> Result<(), CoreError> {
        let mut closed = self.closed();
        change(&mut closed);
        closed.at_unix = unix_now();
        let text = serde_json::to_string_pretty(&closed).map_err(|_| not_closed())?;
        atomic_write_text(&self.around.closed_file, &text).map_err(|_| not_closed())
    }

    fn closed(&self) -> Closed {
        fs::read(&self.around.closed_file)
            .ok()
            .and_then(|text| serde_json::from_slice::<Closed>(&text).ok())
            .filter(|closed| {
                let age = unix_now().checked_sub(closed.at_unix);
                age.is_some_and(|age| age < CLOSED_MAX_AGE_SECS)
            })
            .unwrap_or_default()
    }

    /// La borra antes de abrir nada, para que otra ventana no lo repita.
    fn take_closed(&self) -> Closed {
        let closed = self.closed();
        let _ = fs::remove_file(&self.around.closed_file);
        closed
    }
}

/// De quien lo abrió hacia arriba. Un padre más joven que su hijo es otro proceso, que heredó el
/// número del que ya terminó.
fn ancestors<'a>(all: &'a [Process], process: &Process) -> impl Iterator<Item = &'a Process> {
    let parent_of = move |child: &Process| {
        all.iter().find(|parent| {
            parent.pid == child.parent
                && parent.pid != child.pid
                && (1..=child.created).contains(&parent.created)
        })
    };
    iter::successors(parent_of(process), move |child| parent_of(child)).take(MAX_ANCESTORS)
}

/// `WindowsApps\<nombre>_<versión>_<arquitectura>_<recurso>_<editor>`, si es la de esta app.
fn package_folder(packages: &Path, app: &KnownApp, exe: &Path) -> Option<PathBuf> {
    let packages = comparable(packages);
    let inside = exe.strip_prefix(&packages).ok()?;
    let folder = inside.components().next()?.as_os_str().to_str()?;
    let (name, _) = folder.split_once('_')?;
    let (_, publisher) = folder.rsplit_once('_')?;
    let package = format!("{name}_{publisher}");
    package
        .eq_ignore_ascii_case(app.package?)
        .then(|| packages.join(folder))
}

fn is_start_id_of(package: &str, id: &str) -> bool {
    let is_plain = |name: &str| {
        !name.is_empty()
            && name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte))
    };
    id.split_once('!')
        .is_some_and(|(found, name)| found.eq_ignore_ascii_case(package) && is_plain(name))
}

/// Una misma ruta se puede escribir con otras mayúsculas, abreviada o a través de un enlace.
fn comparable(path: &Path) -> PathBuf {
    let real = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let text = real.to_string_lossy().to_lowercase();
    PathBuf::from(text.strip_prefix(r"\\?\").unwrap_or(&text))
}

fn is_named(exe: &Path, name: &str) -> bool {
    exe.file_name()
        .is_some_and(|found| found.eq_ignore_ascii_case(name))
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

fn in_windows(relative: &str) -> PathBuf {
    let windows = env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
    Path::new(&windows).join(relative)
}

/// El explorador de Windows abre las apps como la persona normal, aunque este programa tenga más
/// permisos. Su respuesta no dice si se abrieron.
fn open(app: &HowToOpen) -> bool {
    let target = match app {
        HowToOpen::Program(exe) => exe.display().to_string(),
        HowToOpen::Package(id) => format!(r"shell:AppsFolder\{id}"),
    };
    Command::new(in_windows("explorer.exe"))
        .raw_arg(format!("\"{target}\""))
        .spawn()
        .is_ok()
}

fn processes() -> Result<Vec<Process>, CoreError> {
    serde_json::from_str(&powershell(LIST, "")?).map_err(|_| not_closed())
}

fn stop(targets: Vec<Value>) -> Result<(), CoreError> {
    let targets = Value::from(targets).to_string();
    powershell(&format!("{FIND}{STOP}"), &targets).map(drop)
}

fn powershell(script: &str, input: &str) -> Result<String, CoreError> {
    let mut command = Command::new(in_windows(
        r"System32\WindowsPowerShell\v1.0\powershell.exe",
    ));
    command
        .args(utf8_powershell_args(script))
        .env(INPUT_ENV, input);
    match ask_with_limit(&mut command, SCRIPT_LIMIT) {
        Ok(output) if output.success => Ok(output.stdout),
        _ => Err(not_closed()),
    }
}

fn job_running() -> CoreError {
    CoreError::new(
        ErrorCode::Busy,
        tr!(
            es: "Hay un trabajo de cad2bambu en curso.",
            en: "A cad2bambu job is running.",
        ),
        tr!(
            es: "Espera a que termine y vuelve a intentarlo.",
            en: "Wait for it to finish and try again.",
        ),
    )
}

fn not_closed() -> CoreError {
    CoreError::new(
        ErrorCode::ProcessFailed,
        tr!(
            es: "Windows no dejó cerrar lo que está usando cad2bambu.",
            en: "Windows did not allow closing what is using cad2bambu.",
        ),
        tr!(
            es: "Cierra tú tus apps de IA por completo, también junto al reloj de Windows, y vuelve a intentarlo.",
            en: "Close your AI apps completely yourself, also next to the Windows clock, and try again.",
        ),
    )
}

fn in_the_way(obstacle: Obstacle) -> CoreError {
    let (message, remedy) = match obstacle {
        Obstacle::Working => (
            tr!(
                es: "cad2bambu está terminando algo en otra ventana.",
                en: "cad2bambu is finishing something in another window.",
            ),
            tr!(
                es: "Espera un momento o cierra esa ventana, y vuelve a intentarlo.",
                en: "Wait a moment or close that window, and try again.",
            ),
        ),
        Obstacle::OtherWindow => (
            tr!(
                es: "Hay otra ventana de cad2bambu abierta.",
                en: "Another cad2bambu window is open.",
            ),
            tr!(
                es: "Ciérrala y vuelve a intentarlo.",
                en: "Close it and try again.",
            ),
        ),
        Obstacle::Slicer => (
            tr!(
                es: "El OrcaSlicer que viene con cad2bambu está abierto.",
                en: "The OrcaSlicer that comes with cad2bambu is open.",
            ),
            tr!(
                es: "Guarda lo que tengas en él, ciérralo y vuelve a intentarlo.",
                en: "Save what you have in it, close it and try again.",
            ),
        ),
    };
    CoreError::new(ErrorCode::Busy, message, remedy)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Stdio;

    const SERVER: &str = r"Q:\cad2bambu\cad2bambu.exe";
    const CLAUDE: &str = r"Q:\Local\AnthropicClaude\app-1.2.3\claude.exe";
    const CLAUDE_CLI: &str = r"Q:\Users\Ana\.local\bin\claude.exe";
    const CMD: &str = r"Q:\Windows\System32\cmd.exe";

    fn apps_in(root: &Path) -> RunningApps {
        RunningApps::new(Surroundings {
            install_dir: root.join("cad2bambu"),
            local_app_data: root.join("Local"),
            program_files: root.join("Program Files"),
            closed_file: root.join("closed.json"),
            patience: Duration::ZERO,
            is_job_running: || Ok(false),
        })
    }

    fn apps() -> RunningApps {
        apps_in(Path::new(r"Q:\"))
    }

    /// `pid` también es la hora: cada uno se abrió después del que tiene un número menor.
    fn process(pid: u32, parent: u32, exe: &str) -> Process {
        Process {
            pid,
            parent,
            created: pid.into(),
            exe: exe.into(),
            order: if exe == SERVER {
                format!("\"{exe}\" mcp")
            } else {
                String::new()
            },
        }
    }

    #[test]
    fn the_app_that_opened_the_server_is_found_by_its_folder() {
        let claude_store =
            r"Q:\Program Files\WindowsApps\Claude_1.9.0.0_x64__pzs8sxrjxfjjc\app\Claude.exe";
        let codex = r"Q:\Program Files\WindowsApps\OpenAI.Codex_26.1.0.0_x64__2p2nqsd0c76g0\app";
        let codex_window = format!(r"{codex}\Codex.exe");
        let codex_engine = format!(r"{codex}\resources\codex.exe");
        let antigravity = r"q:\local\programs\antigravity\ANTIGRAVITY.EXE";
        let engine = r"Q:\Local\Programs\Antigravity\resources\bin\language_server.exe";
        let explorer = r"Q:\Windows\explorer.exe";
        for (family, chain) in [
            (AppFamily::Claude, vec![CLAUDE, CLAUDE]),
            (AppFamily::Claude, vec![claude_store]),
            (AppFamily::Claude, vec![CLAUDE, CMD]),
            (
                AppFamily::OpenAi,
                vec![codex_window.as_str(), codex_engine.as_str()],
            ),
            (AppFamily::Antigravity, vec![antigravity, engine]),
        ] {
            let mut all = vec![process(10, 1, explorer)];
            for exe in chain.iter().chain([&SERVER]) {
                let parent = all.last().unwrap().pid;
                all.push(process(parent + 1, parent, exe));
            }
            let found = apps().in_use(&all);
            assert_eq!(found.still_open(false).apps, [family], "{chain:?}");
            assert_eq!(found.apps[0].main, all[1], "{chain:?}");
            assert!(found.sessions.is_empty() && found.obstacle.is_none());
        }
    }

    #[test]
    fn a_terminal_an_editor_or_a_stranger_is_never_taken_for_an_app() {
        let app = process(20, 1, CLAUDE);
        let reused = Process {
            created: 99,
            ..app.clone()
        };
        let unknown_time = Process {
            created: 0,
            ..app.clone()
        };
        for (why, before) in [
            ("claude de terminal", vec![process(20, 1, CLAUDE_CLI)]),
            (
                "claude de terminal abierto desde la app",
                vec![process(19, 1, CLAUDE), process(20, 19, CLAUDE_CLI)],
            ),
            (
                "editor",
                vec![process(
                    20,
                    1,
                    r"Q:\Local\Programs\Microsoft VS Code\Code.exe",
                )],
            ),
            (
                "carpeta parecida",
                vec![process(20, 1, r"Q:\Local\AnthropicClaude2\claude.exe")],
            ),
            (
                "mismo nombre de paquete, otro editor",
                vec![process(
                    20,
                    1,
                    r"Q:\Program Files\WindowsApps\Claude_1.0.0.0_x64__otroeditor123\Claude.exe",
                )],
            ),
            ("quien lo abrió ya terminó", vec![]),
            ("número reutilizado", vec![reused]),
            ("hora desconocida", vec![unknown_time]),
        ] {
            let mut all = before;
            all.push(process(30, 20, SERVER));
            let found = apps().in_use(&all);
            assert!(found.apps.is_empty(), "{why}");
            assert_eq!(found.sessions.len(), 1, "{why}");
        }
    }

    #[test]
    fn what_does_not_use_cad2bambu_is_left_out() {
        let found = apps().in_use(&[
            process(10, 1, CLAUDE),
            process(11, 1, r"Q:\Program Files\Bambu Studio\bambu-studio.exe"),
            process(12, 1, r"Q:\Otra\cad2bambu.exe"),
            process(13, 1, r"Q:\cad2bambu\cad\python.exe"),
            process(std::process::id(), 1, r"Q:\cad2bambu\cad2bambu-panel.exe"),
            process(15, 1, ""),
        ]);
        assert!(found.servers.is_empty() && found.obstacle.is_none());
    }

    #[test]
    fn the_person_is_asked_to_close_what_may_hold_their_work() {
        let with_order = |order: &str| Process {
            order: order.into(),
            ..process(10, 1, SERVER)
        };
        for (blocker, expected) in [
            (
                process(10, 1, r"Q:\cad2bambu\orca-slicer\orca-slicer.exe"),
                Obstacle::Slicer,
            ),
            (
                process(10, 1, r"Q:\cad2bambu\cad2bambu-panel.exe"),
                Obstacle::OtherWindow,
            ),
            (with_order("cad2bambu.exe setup"), Obstacle::Working),
            (with_order(""), Obstacle::Working),
        ] {
            assert_eq!(apps().in_use(&[blocker]).obstacle, Some(expected));
        }
        for order in [
            r#""C:\Ana María\cad2bambu\cad2bambu.exe" mcp --no-notify"#,
            r"C:\cad2bambu\CAD2BAMBU.EXE mcp",
            "cad2bambu  mcp",
        ] {
            assert!(with_order(order).is_mcp_server(), "{order}");
        }
    }

    #[test]
    fn ending_an_app_spares_the_programs_it_opened() {
        let all = [
            process(10, 1, CLAUDE),
            process(11, 10, CLAUDE),
            process(12, 11, SERVER),
            process(13, 10, r"Q:\Program Files\Navegador\navegador.exe"),
            process(14, 10, CLAUDE_CLI),
            process(15, 1, CLAUDE),
            // Su padre terminó y otro proceso de la app heredó el número.
            Process {
                created: 5,
                ..process(16, 10, CLAUDE)
            },
        ];
        let apps = apps();
        let found = apps.in_use(&all);
        let app = &found.apps[0];
        let others: Vec<u32> = apps.others_of(&all, app).map(|p| p.pid).collect();
        assert_eq!((app.main.pid, others), (10, vec![11, 12]));
    }

    #[test]
    fn a_process_that_inherited_the_number_is_not_ended() {
        let mut child = Command::new(in_windows(r"System32\ping.exe"))
            .args(["-n", "60", "127.0.0.1"])
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        let all = processes().unwrap();
        let found = all.iter().find(|p| p.pid == child.id()).unwrap();
        let before = Process {
            created: found.created - 1,
            ..found.clone()
        };
        stop(vec![before.target()]).unwrap();
        assert_eq!(child.try_wait().unwrap(), None);
        stop(vec![found.target()]).unwrap();
        assert!(child.try_wait().unwrap().is_some());
    }

    #[test]
    fn only_a_known_app_that_exists_is_opened_from_the_list() {
        let root = tempfile::tempdir().unwrap();
        let apps = apps_in(root.path());
        let exe = |relative: &str| {
            let exe = root.path().join(relative);
            fs::create_dir_all(exe.parent().unwrap()).unwrap();
            fs::write(&exe, "").unwrap();
            HowToOpen::Program(exe)
        };
        let package = |id: &str| HowToOpen::Package(id.into());
        let good = exe(r"Local\AnthropicClaude\claude.exe");
        let missing = root.path().join(r"Local\Programs\claude\claude.exe");
        let around = root.path().join(r"Local\AnthropicClaude\..\otro.exe");
        exe(r"Local\otro.exe");
        for (family, open, expected) in [
            (AppFamily::Claude, good.clone(), true),
            (AppFamily::Antigravity, good, false),
            (AppFamily::Claude, HowToOpen::Program(missing), false),
            (AppFamily::Claude, HowToOpen::Program(around), false),
            (AppFamily::Claude, exe(r"Local\otro\claude.exe"), false),
            (
                AppFamily::Claude,
                exe(r"Local\AnthropicClaude\otro.exe"),
                false,
            ),
            (
                AppFamily::Claude,
                package("Claude_pzs8sxrjxfjjc!Claude"),
                true,
            ),
            (
                AppFamily::OpenAi,
                package("OpenAI.Codex_2p2nqsd0c76g0!App"),
                true,
            ),
            (
                AppFamily::OpenAi,
                package("Claude_pzs8sxrjxfjjc!Claude"),
                false,
            ),
            (AppFamily::Claude, package("Otra_8wekyb3d8bbwe!App"), false),
            (AppFamily::Claude, package("Claude_pzs8sxrjxfjjc!"), false),
            (
                AppFamily::Claude,
                package(r#"Claude_pzs8sxrjxfjjc!a" /e,C:\"#),
                false,
            ),
            (AppFamily::Claude, package("Claude_pzs8sxrjxfjjc"), false),
        ] {
            let app = ClosedApp { family, open };
            assert_eq!(apps.can_open(&app), expected, "{app:?}");
        }
    }

    #[test]
    fn a_list_that_is_damaged_or_old_opens_nothing() {
        let root = tempfile::tempdir().unwrap();
        let apps = apps_in(root.path());
        let list = |at_unix: u64| {
            json!({"at_unix": at_unix, "sessions": true, "apps": [
                {"family": "claude", "open": {"program": r"C:\Windows\System32\calc.exe"}}
            ]})
            .to_string()
        };
        let now = unix_now();
        for (text, expected) in [
            (list(now), 1),
            (list(now - CLOSED_MAX_AGE_SECS), 0),
            (list(now + 3600), 0),
            ("{".into(), 0),
            (list(now).replace("claude", "calculadora"), 0),
        ] {
            fs::write(root.path().join("closed.json"), &text).unwrap();
            assert_eq!(apps.take_closed().apps.len(), expected, "{text}");
            assert!(!apps.has_closed(), "se usa una sola vez");
        }
    }
}

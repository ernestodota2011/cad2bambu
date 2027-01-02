use crate::cad_cli::{CAD_TIMEOUT, CadOutput, cad_failed, run_cad_blocking};
use crate::cad_guard;
use crate::cad_watch::{CadWatch, WATCH_PREFIX, workers_of};
use crate::manifest::relative_name;
use crate::process::kill_tree;
use crate::temp_dirs::{for_each_abandoned, removed, wait_for_release};
use crate::{CoreError, ErrorCode, ToolchainPaths, state, tr};
use serde::Deserialize;
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

const GATE_FILE: &str = "cad-server.gate";
const USERS_FILE: &str = "cad-server.users";
const OWNED_FILE: &str = "cad-server.owned";
const STATUS_ARGS: &[&str] = &["server", "status", "--json"];
/// Margen entre escribir la marca sin pid y que el servidor quede arrancado: lo que se le deja a
/// `cad server start`, que sigue adelante aunque muera quien lo lanzó.
const START_WINDOW: Duration = CAD_TIMEOUT;
/// Consultar al servidor abre un `cad` cada vez.
const START_POLL: Duration = Duration::from_secs(2);
const GATE_TIMEOUT: Duration = Duration::from_secs(300);
const GATE_POLL: Duration = Duration::from_millis(100);
/// Quien desinstala o actualiza está mirando: tras este margen se da por ocupado.
const STOP_GATE_TIMEOUT: Duration = Duration::from_secs(10);

/// Uso del servidor local de `cad` por un trabajo. Hay un solo servidor por usuario y varios
/// procesos cad2bambu pueden coincidir, así que la cuenta de usuarios vive en candados de archivo
/// (el sistema los suelta aunque el proceso muera): `gate` serializa arranque y apagado, `users`
/// lo comparte cada trabajo activo y `owned` guarda el pid del servidor que arrancó cad2bambu.
pub(crate) struct CadServerSession {
    toolchain: ToolchainPaths,
    dir: PathBuf,
    gate: Option<File>,
    usage: Option<File>,
    watch: CadWatch,
}

impl CadServerSession {
    pub async fn open(toolchain: &ToolchainPaths) -> Result<Self, CoreError> {
        Self::open_in(toolchain, state::dir()?).await
    }

    async fn open_in(toolchain: &ToolchainPaths, dir: PathBuf) -> Result<Self, CoreError> {
        fs::create_dir_all(&dir).map_err(|e| lock_err(&dir, &e))?;
        let gate = wait_for_gate(&dir).await?;
        let is_shared = in_use(&dir)?;
        let users_path = dir.join(USERS_FILE);
        let usage = open_lock_file(&users_path)?;
        usage.lock_shared().map_err(|e| lock_err(&users_path, &e))?;

        reclaim_abandoned(toolchain, &dir, is_shared)?;
        let watch = CadWatch::create_in(&dir)?;
        if let Some(Err(e)) = watch.record().map(cad_guard::launch) {
            // El trabajo puede terminar bien sin guardián, y si no, limpia el siguiente.
            let _ = writeln!(std::io::stderr(), "cad2bambu: {e}");
        }
        let mut session = Self {
            toolchain: toolchain.clone(),
            dir,
            watch,
            gate: Some(gate),
            usage: Some(usage),
        };
        session.ensure_running()?;
        session.gate = None;
        Ok(session)
    }

    fn ensure_running(&self) -> Result<(), CoreError> {
        let owned = self.dir.join(OWNED_FILE);
        if let Some(server) = server_status(&self.toolchain, &self.dir)? {
            return adopt_or_disown(&owned, &server);
        }

        // La marca va antes del arranque: si este proceso muere a medias, el guardián o el siguiente
        // trabajo apagan el servidor.
        begin_start(&owned)?;
        // Con el mismo entorno que `cad run`, el motor que el servidor deja cargado sirve para ese
        // trabajo; con otro, se cargaría dos veces.
        let started = run_cad_blocking(
            &self.toolchain,
            &["server", "start"],
            &self.dir,
            self.watch.env()?,
            CAD_TIMEOUT,
        )?;
        if !started.success() {
            return Err(server_failed("cad server start", &started));
        }
        let server = server_status(&self.toolchain, &self.dir)?.ok_or_else(|| {
            CoreError::new(
                ErrorCode::ProcessFailed,
                tr!(
                    es: "El servidor local de cad se cerró justo después de arrancar.",
                    en: "The local cad server closed right after starting.",
                ),
                tr!(
                    es: "Repite la operación. Si vuelve a pasar, revisa que el antivirus no bloquee cad.",
                    en: "Try again. If it happens again, check that your antivirus is not blocking cad.",
                ),
            )
        })?;
        if started.stdout.contains("already running") {
            return adopt_or_disown(&owned, &server);
        }
        write_marker(&owned, &server.pid.to_string())
    }

    pub fn watch(&self) -> &CadWatch {
        &self.watch
    }

    pub async fn close(mut self) -> Result<(), CoreError> {
        tokio::task::spawn_blocking(move || self.shutdown())
            .await
            .map_err(|e| join_err(&e))?
    }

    fn shutdown(&mut self) -> Result<(), CoreError> {
        let Some(usage) = self.usage.take() else {
            return Ok(());
        };
        let _gate = match self.gate.take() {
            Some(gate) => gate,
            None => lock_gate(&self.dir)?,
        };
        drop(usage);

        let is_ours = !in_use(&self.dir)? && self.dir.join(OWNED_FILE).is_file();
        let workers = workers_of(self.watch.path());
        if !is_ours && workers.is_empty() {
            return Ok(());
        }
        let server = server_status(&self.toolchain, &self.dir)?;
        // Un trabajo cortado deja a su trabajador ocupado: seguiría gastando, y `cad server stop` lo
        // espera varios segundos.
        kill_busy(server.as_ref(), &workers);
        if is_ours {
            stop_if_owned(&self.toolchain, &self.dir, server.as_ref())?;
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CadServerStop {
    /// No hay servidor, o el que hay no lo arrancó cad2bambu.
    NothingToStop,
    Stopped,
    /// Un trabajo de cad2bambu lo está usando: sigue encendido.
    InUse,
}

/// Apaga el servidor de `cad` solo si lo arrancó cad2bambu y quedó encendido, por ejemplo tras un
/// cierre forzado.
pub fn stop_owned_cad_server() -> Result<CadServerStop, CoreError> {
    stop_owned_in(
        ToolchainPaths::discover_cad,
        &state::dir()?,
        STOP_GATE_TIMEOUT,
    )
}

/// `cad` se busca solo si hay algo que apagar: una instalación sin él también se desinstala.
fn stop_owned_in(
    find_cad: impl FnOnce() -> Result<ToolchainPaths, CoreError>,
    dir: &Path,
    timeout: Duration,
) -> Result<CadServerStop, CoreError> {
    if !dir.join(OWNED_FILE).is_file() {
        return Ok(CadServerStop::NothingToStop);
    }
    let Some(_gate) = lock_gate_within(dir, timeout)? else {
        return Ok(CadServerStop::InUse);
    };
    if in_use(dir)? {
        return Ok(CadServerStop::InUse);
    }
    Ok(match stop_left_running(&find_cad()?, dir)? {
        Leftover::Stopped => CadServerStop::Stopped,
        Leftover::Nothing => CadServerStop::NothingToStop,
        Leftover::Starting => CadServerStop::InUse,
    })
}

#[derive(PartialEq, Eq)]
enum Leftover {
    Nothing,
    Stopped,
    /// Quien lo arrancaba murió a medias: todavía no responde, pero puede terminar de encenderse.
    Starting,
}

/// Apaga el servidor que arrancó un trabajo que ya no está. Requiere tener `gate` y que nadie lo use.
fn stop_left_running(toolchain: &ToolchainPaths, dir: &Path) -> Result<Leftover, CoreError> {
    // Antes de preguntar: si el plazo vence mientras `cad` responde, se pregunta otra vez.
    let may_appear = is_starting(&dir.join(OWNED_FILE));
    let server = match server_status(toolchain, dir) {
        Ok(None) | Err(_) if may_appear => return Ok(Leftover::Starting),
        server => server?,
    };
    Ok(if stop_if_owned(toolchain, dir, server.as_ref())? {
        Leftover::Stopped
    } else {
        Leftover::Nothing
    })
}

/// Espera a que termine el trabajo que tiene bloqueada la ficha `record`. Si murió sin limpiar, apaga
/// y borra lo que dejó.
pub fn guard_cad_job(record: &Path) -> Result<(), CoreError> {
    guard_in(ToolchainPaths::discover_cad, &state::dir()?, record)
}

fn guard_in(
    find_cad: impl FnOnce() -> Result<ToolchainPaths, CoreError>,
    dir: &Path,
    record: &Path,
) -> Result<(), CoreError> {
    wait_for_release(record).map_err(|e| lock_err(record, &e))?;
    let gate = lock_gate(dir)?;
    let is_shared = in_use(dir)?;
    let is_ours = !is_shared && dir.join(OWNED_FILE).is_file();
    // Un trabajo que terminó bien ya borró su ficha y apagó el servidor.
    let mut starting = None;
    if is_ours || record.exists() {
        let toolchain = find_cad()?;
        reclaim_abandoned(&toolchain, dir, is_shared)?;
        if is_ours && stop_left_running(&toolchain, dir)? == Leftover::Starting {
            starting = Some(toolchain);
        }
    }
    drop(gate);
    for_each_abandoned(dir, crate::job::clean_abandoned);

    // Entre consultas se suelta `gate`: un trabajo nuevo no espera y se queda con el servidor.
    while let Some(toolchain) = &starting {
        std::thread::sleep(START_POLL);
        let _gate = lock_gate(dir)?;
        if in_use(dir)? || stop_left_running(toolchain, dir)? != Leftover::Starting {
            starting = None;
        }
    }
    Ok(())
}

/// Requiere tener `gate`: sin él, un trabajo nuevo podría contar con el servidor que se apaga.
fn in_use(dir: &Path) -> Result<bool, CoreError> {
    let path = dir.join(USERS_FILE);
    match open_lock_file(&path)?.try_lock() {
        Ok(()) => Ok(false),
        Err(TryLockError::WouldBlock) => Ok(true),
        Err(TryLockError::Error(e)) => Err(lock_err(&path, &e)),
    }
}

/// Limpia lo que dejaron los trabajos que murieron: sus trabajadores en el servidor y las carpetas de
/// su vigilancia. Requiere tener `gate`.
fn reclaim_abandoned(
    toolchain: &ToolchainPaths,
    dir: &Path,
    is_shared: bool,
) -> Result<(), CoreError> {
    let is_watch = |path: &Path| relative_name(path).starts_with(WATCH_PREFIX);
    let mut abandoned = Vec::new();
    for_each_abandoned(dir, |path| {
        if is_watch(path) {
            abandoned.push(path.to_path_buf());
        }
        false
    });
    if !is_shared {
        // Sin nadie más usando el servidor, toda vigilancia que quede sobra, también las que no
        // tienen ficha porque son de una versión anterior.
        let left = fs::read_dir(dir).map_err(|e| lock_err(dir, &e))?;
        let left = left.flatten().map(|entry| entry.path());
        abandoned.extend(left.filter(|path| is_watch(path) && path.is_dir()));
    }
    let workers: Vec<u64> = abandoned
        .iter()
        .flat_map(|watch| workers_of(watch))
        .collect();
    if !workers.is_empty() {
        kill_busy(server_status(toolchain, dir)?.as_ref(), &workers);
    }
    for watch in abandoned {
        removed(&watch);
    }
    for_each_abandoned(dir, |path| is_watch(path) && !path.exists());
    Ok(())
}

fn kill_busy(server: Option<&RunningServer>, workers: &[u64]) {
    let busy = server.map(|server| server.workers.as_slice());
    for worker in busy.unwrap_or_default() {
        if worker.busy && workers.contains(&worker.pid) {
            kill_tree(worker.pid);
        }
    }
}

fn server_status(
    toolchain: &ToolchainPaths,
    dir: &Path,
) -> Result<Option<RunningServer>, CoreError> {
    parse_server_status(&run_cad_blocking(
        toolchain,
        STATUS_ARGS,
        dir,
        Vec::new(),
        CAD_TIMEOUT,
    )?)
}

fn stop_if_owned(
    toolchain: &ToolchainPaths,
    dir: &Path,
    server: Option<&RunningServer>,
) -> Result<bool, CoreError> {
    let owned = dir.join(OWNED_FILE);
    if !owned.is_file() {
        return Ok(false);
    }
    let ours = server.is_some_and(|server| owns(&owned, server));
    if ours {
        stop_server(toolchain, dir)?;
    }
    crate::job::remove_if_present(&owned)?;
    Ok(ours)
}

fn stop_server(toolchain: &ToolchainPaths, dir: &Path) -> Result<(), CoreError> {
    let stopped = run_cad_blocking(toolchain, &["server", "stop"], dir, Vec::new(), CAD_TIMEOUT)?;
    if stopped.success() {
        return Ok(());
    }
    Err(server_failed("cad server stop", &stopped))
}

fn server_failed(what: &str, output: &CadOutput) -> CoreError {
    cad_failed(
        what,
        output,
        &tr!(
            es: "Repite la operación. Si vuelve a pasar, reinicia la PC y revisa que el antivirus no bloquee cad.",
            en: "Try again. If it happens again, restart the PC and check that your antivirus is not blocking cad.",
        ),
    )
}

#[derive(Deserialize)]
struct RunningServer {
    pid: u64,
    /// Segundos que lleva encendido.
    up: Option<f64>,
    #[serde(default)]
    workers: Vec<ServerWorker>,
}

#[derive(Deserialize)]
struct ServerWorker {
    pid: u64,
    #[serde(default)]
    busy: bool,
}

fn parse_server_status(status: &CadOutput) -> Result<Option<RunningServer>, CoreError> {
    match serde_json::from_str::<Option<RunningServer>>(status.stdout.trim()) {
        Ok(None) if status.success() => Ok(None),
        Ok(Some(server)) => Ok(Some(server)),
        _ => Err(server_failed("cad server status", status)),
    }
}

impl Drop for CadServerSession {
    fn drop(&mut self) {
        if let Err(e) = self.shutdown() {
            // `eprintln!` entra en pánico si el cliente MCP ya cerró stderr, y en `Drop` eso aborta.
            let _ = writeln!(std::io::stderr(), "cad2bambu: {e}");
        }
    }
}

fn owns(marker: &Path, server: &RunningServer) -> bool {
    if let Some(start) = InterruptedStart::read(marker) {
        // Es nuestro solo si nació entonces.
        return server.up.is_some_and(|up| {
            let born = unix_seconds(SystemTime::now()) - up;
            (start.first - 1.0..start.deadline()).contains(&born)
        });
    }
    fs::read_to_string(marker).is_ok_and(|text| text.trim() == server.pid.to_string())
}

/// Marca sin pid: quien arrancaba el servidor murió antes de saberlo. Si además murió el trabajo
/// siguiente, el servidor que aparezca puede ser de cualquiera de los dos.
struct InterruptedStart {
    /// Hora del primer arranque que pudo quedar a medias. Es el contenido de la marca.
    first: f64,
    /// Hora del último: la del archivo.
    last: f64,
}

impl InterruptedStart {
    const PREFIX: &str = "starting ";

    fn read(marker: &Path) -> Option<Self> {
        let text = fs::read_to_string(marker).ok()?;
        let last = unix_seconds(fs::metadata(marker).and_then(|m| m.modified()).ok()?);
        let first = match text.trim() {
            "" => last,
            text => text.strip_prefix(Self::PREFIX)?.parse().ok()?,
        };
        Some(Self { first, last })
    }

    fn deadline(&self) -> f64 {
        self.last + START_WINDOW.as_secs_f64()
    }
}

fn unix_seconds(at: SystemTime) -> f64 {
    at.duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0.0, |since| since.as_secs_f64())
}

/// Si `cad` aún puede terminar un arranque que se cortó.
fn is_starting(marker: &Path) -> bool {
    InterruptedStart::read(marker)
        .is_some_and(|start| unix_seconds(SystemTime::now()) < start.deadline())
}

/// Cada arranque tiene su plazo entero, sin olvidar uno anterior que siga a medias.
fn begin_start(marker: &Path) -> Result<(), CoreError> {
    let now = unix_seconds(SystemTime::now());
    let first = InterruptedStart::read(marker)
        .filter(|start| now < start.deadline())
        .map_or(now, |start| start.first);
    write_marker(marker, &format!("{}{first}", InterruptedStart::PREFIX))
}

/// Con el servidor ya encendido: su pid queda en la marca si lo arrancó cad2bambu, y si no, se quita.
fn adopt_or_disown(marker: &Path, server: &RunningServer) -> Result<(), CoreError> {
    if owns(marker, server) {
        write_marker(marker, &server.pid.to_string())
    } else {
        crate::job::remove_if_present(marker)
    }
}

fn write_marker(path: &Path, content: &str) -> Result<(), CoreError> {
    fs::write(path, content).map_err(|e| lock_err(path, &e))
}

fn open_lock_file(path: &Path) -> Result<File, CoreError> {
    OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)
        .map_err(|e| lock_err(path, &e))
}

fn lock_gate(dir: &Path) -> Result<File, CoreError> {
    lock_gate_within(dir, GATE_TIMEOUT)?.ok_or_else(gate_timed_out)
}

/// Como [`lock_gate`], pero se puede cancelar mientras espera.
async fn wait_for_gate(dir: &Path) -> Result<File, CoreError> {
    let path = dir.join(GATE_FILE);
    let gate = open_lock_file(&path)?;
    let started = Instant::now();
    while !try_gate(&gate, &path)? {
        if started.elapsed() > GATE_TIMEOUT {
            return Err(gate_timed_out());
        }
        tokio::time::sleep(GATE_POLL).await;
    }
    Ok(gate)
}

fn gate_timed_out() -> CoreError {
    CoreError::new(
        ErrorCode::ProcessTimeout,
        tr!(
            es: "Otro trabajo de cad2bambu lleva demasiado tiempo arrancando o apagando el servidor de cad.",
            en: "Another cad2bambu job has been starting or stopping the cad server for too long.",
        ),
        tr!(
            es: "Espera a que termine o cierra los procesos cad2bambu colgados.",
            en: "Wait for it to finish, or close any cad2bambu processes that are not responding.",
        ),
    )
}

fn try_gate(gate: &File, path: &Path) -> Result<bool, CoreError> {
    match gate.try_lock() {
        Ok(()) => Ok(true),
        Err(TryLockError::WouldBlock) => Ok(false),
        Err(TryLockError::Error(e)) => Err(lock_err(path, &e)),
    }
}

fn lock_gate_within(dir: &Path, timeout: Duration) -> Result<Option<File>, CoreError> {
    lock_within(&dir.join(GATE_FILE), timeout)
}

/// `None` si otro proceso no suelta el candado a tiempo.
pub(crate) fn lock_within(path: &Path, timeout: Duration) -> Result<Option<File>, CoreError> {
    let gate = open_lock_file(path)?;
    let started = Instant::now();
    while !try_gate(&gate, path)? {
        if started.elapsed() > timeout {
            return Ok(None);
        }
        std::thread::sleep(GATE_POLL);
    }
    Ok(Some(gate))
}

fn lock_err(path: &Path, e: &std::io::Error) -> CoreError {
    CoreError::new(
        ErrorCode::IoError,
        tr!(es: "No se pudo usar {}: {e}", en: "Could not use {}: {e}", path.display()),
        tr!(
            es: "Verifica permisos de escritura en tu carpeta de usuario.",
            en: "Check that you can write to your user folder.",
        ),
    )
}

fn join_err(e: &tokio::task::JoinError) -> CoreError {
    CoreError::new(
        ErrorCode::ProcessFailed,
        tr!(
            es: "Se interrumpió la gestión del servidor de cad: {e}",
            en: "Managing the cad server was interrupted: {e}",
        ),
        tr!(es: "Repite la operación.", en: "Try again."),
    )
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::temp_dirs::TrackedDir;
    use tempfile::TempDir;

    /// `cad` de mentira: el archivo `on` representa al servidor encendido y `log` lo que se le pidió,
    /// con el valor de `CAD_ENGINE_BODIES`. Sin `run.txt`, `cad run` falla.
    pub(crate) struct FakeCad {
        pub root: TempDir,
        pub toolchain: ToolchainPaths,
    }

    impl FakeCad {
        pub fn new() -> Self {
            let root = TempDir::new().unwrap();
            let cad_exe = root
                .path()
                .join(if cfg!(windows) { "cad.cmd" } else { "cad" });
            fs::write(&cad_exe, FAKE_CAD).unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(&cad_exe, fs::Permissions::from_mode(0o755)).unwrap();
            }
            let toolchain = ToolchainPaths {
                cad_exe,
                uv_install_dir: None,
                uv_python_dir: None,
                uv_tool_dir: None,
                uv_cache_dir: None,
                uv_tool_bin_dir: None,
                bambu_studio_exe: root.path().join("bambu-studio"),
                bambu_profiles_dir: root.path().to_path_buf(),
            };
            Self { root, toolchain }
        }

        pub fn is_on(&self) -> bool {
            self.root.path().join("on").is_file()
        }

        pub fn turn_on(&self) {
            fs::write(self.root.path().join("on"), "{\"pid\": 77, \"up\": 0.5}").unwrap();
        }

        pub fn calls(&self, needle: &str) -> usize {
            fs::read_to_string(self.root.path().join("log"))
                .unwrap_or_default()
                .lines()
                .filter(|l| l.contains(needle))
                .count()
        }

        /// Deja listo un `cad run` que imprime `output`, anota `watched` como la vigilancia y exporta
        /// el `pieza.3mf` de la raíz.
        pub fn prepare_run(&self, output: &str, watched: &str) {
            fs::write(self.root.path().join("run.txt"), output).unwrap();
            fs::write(self.root.path().join("watch.jsonl"), watched).unwrap();
        }

        /// Deja listo lo que responde `cad threemf dfm`.
        pub fn prepare_dfm(&self, code: i32, report: &str) {
            fs::write(self.root.path().join("dfm.json"), report).unwrap();
            fs::write(self.root.path().join("dfm.code"), code.to_string()).unwrap();
        }

        /// Deja listo lo que mide el script de medidas; hasta entonces, ningún agujero.
        pub fn prepare_measures(&self, answer: &str) {
            fs::write(self.root.path().join("measures.json"), answer).unwrap();
        }

        /// Carpeta con lo que el script escribe por su cuenta donde corre.
        pub fn written_by_the_script(&self) -> PathBuf {
            let dir = self.root.path().join("writes");
            fs::create_dir_all(&dir).unwrap();
            dir
        }

        pub async fn session(&self) -> CadServerSession {
            CadServerSession::open_in(&self.toolchain, self.root.path().join("state"))
                .await
                .unwrap()
        }

        fn stop_owned(&self) -> Result<CadServerStop, CoreError> {
            stop_owned_in(
                || Ok(self.toolchain.clone()),
                &self.root.path().join("state"),
                Duration::from_secs(5),
            )
        }
    }

    // Windows no deja que dos `cmd` abran el registro a la vez: sin repetir, se pierden llamadas.
    #[cfg(windows)]
    const FAKE_CAD: &str = "@echo off\r\n\
        :note\r\n\
        (echo %* [%CAD_ENGINE_BODIES%]>>\"%~dp0log\") 2>nul || goto note\r\n\
        if \"%1 %2\"==\"server status\" (if exist \"%~dp0on\" (type \"%~dp0on\") else (echo null)) & exit /b 0\r\n\
        if \"%1 %2\"==\"server start\" if exist \"%~dp0late\" move /y \"%~dp0late\" \"%~dp0on\" >nul & echo the cad server is already running & exit /b 0\r\n\
        if \"%1 %2\"==\"server start\" (echo {\"pid\": 41}>\"%~dp0on\" & echo started the cad server) & exit /b 0\r\n\
        if \"%1 %2\"==\"server stop\" (del \"%~dp0on\" & echo stopped) & exit /b 0\r\n\
        if \"%2 %~nx3\"==\"--no-project cad_measure.py\" if exist \"%~dp0measures.json\" copy /y \"%~dp0measures.json\" \"%~5\" >nul & exit /b 0\r\n\
        if \"%2 %~nx3\"==\"--no-project cad_measure.py\" (echo {\"features\": []}>\"%~5\") & exit /b 0\r\n\
        if \"%2 %~nx3\"==\"--no-project cad2bambu.py\" copy /y \"%~dp0logo.answer\" \"%~5\" >nul & exit /b 0\r\n\
        if \"%1\"==\"run\" if exist \"%~dp0watch.jsonl\" for /f \"delims=;\" %%p in (\"%PYTHONPATH%\") do copy /y \"%~dp0watch.jsonl\" \"%%p\\77.jsonl\" >nul\r\n\
        if \"%1\"==\"run\" if exist \"%~dp0writes\" copy /y \"%~dp0writes\\*\" . >nul\r\n\
        if \"%1\"==\"run\" if exist \"%~dp0run.txt\" type \"%~dp0run.txt\" & exit /b 0\r\n\
        if \"%1 %2\"==\"model export\" copy /y \"%~dp0pieza.3mf\" \"%~4\" >nul & exit /b 0\r\n\
        if \"%1 %2\"==\"threemf snapshot\" copy /y \"%~dp0pieza.3mf\" \"%~4\" >nul & exit /b 0\r\n\
        if \"%1 %2\"==\"threemf dfm\" if exist \"%~dp0dfm.json\" type \"%~dp0dfm.json\" & for /f %%c in ('type \"%~dp0dfm.code\"') do exit /b %%c\r\n\
        if \"%1 %2\"==\"threemf dfm\" echo {\"findings\": []}& exit /b 0\r\n\
        echo http://127.0.0.1/x?token=s3cr3t 1>&2\r\n\
        exit /b 1\r\n";

    #[cfg(unix)]
    const FAKE_CAD: &str = "#!/bin/sh\n\
        here=$(dirname \"$0\")\n\
        echo \"$@ [$CAD_ENGINE_BODIES]\" >> \"$here/log\"\n\
        case \"$1 $2\" in\n\
        'server status') cat \"$here/on\" 2>/dev/null || echo null; exit 0;;\n\
        'server start') [ -f \"$here/late\" ] && mv \"$here/late\" \"$here/on\" && echo 'already running' && exit 0; echo '{\"pid\": 41}' > \"$here/on\"; echo 'started the cad server'; exit 0;;\n\
        'server stop') rm -f \"$here/on\"; exit 0;;\n\
        'model export'|'threemf snapshot') cp \"$here/pieza.3mf\" \"$4\"; exit 0;;\n\
        'threemf dfm') [ -f \"$here/dfm.json\" ] && cat \"$here/dfm.json\" && exit $(cat \"$here/dfm.code\"); echo '{\"findings\": []}'; exit 0;;\n\
        esac\n\
        if [ \"$(basename \"$2\")\" = cad_measure.py ]; then\n\
        cp \"$here/measures.json\" \"$4\" 2>/dev/null || echo '{\"features\": []}' > \"$4\"; exit 0\n\
        fi\n\
        if [ \"$(basename \"$2\")\" = cad2bambu.py ]; then cp \"$here/logo.answer\" \"$4\"; exit 0; fi\n\
        if [ \"$1\" = run ]; then\n\
        [ -f \"$here/watch.jsonl\" ] && cp \"$here/watch.jsonl\" \"${PYTHONPATH%%:*}/77.jsonl\"\n\
        [ -d \"$here/writes\" ] && cp \"$here\"/writes/* .\n\
        [ -f \"$here/run.txt\" ] && cat \"$here/run.txt\" && exit 0\n\
        fi\n\
        echo 'http://127.0.0.1/x?token=s3cr3t' >&2\n\
        exit 1\n";

    #[tokio::test]
    async fn starts_the_server_when_needed_and_stops_only_its_own() {
        let cad = FakeCad::new();
        let session = cad.session().await;
        assert!(cad.is_on());
        session.close().await.unwrap();
        assert!(!cad.is_on(), "debe apagar el servidor que arrancó");

        cad.turn_on();
        cad.session().await.close().await.unwrap();
        assert!(cad.is_on(), "el servidor de otra persona sigue encendido");
        assert_eq!(cad.calls("server start"), 1);
        assert_eq!(cad.calls("server stop"), 1);
    }

    #[tokio::test]
    async fn concurrent_jobs_share_one_server_until_the_last_one_ends() {
        let cad = FakeCad::new();
        let first = cad.session().await;
        let second = cad.session().await;
        first.close().await.unwrap();
        assert!(cad.is_on(), "el segundo trabajo todavía lo usa");
        second.close().await.unwrap();
        assert!(!cad.is_on());
        assert_eq!(cad.calls("server start"), 1);
    }

    #[tokio::test]
    async fn dropped_session_stops_the_server_and_orphans_are_reclaimed() {
        let cad = FakeCad::new();
        drop(cad.session().await);
        assert!(
            !cad.is_on(),
            "una tarea cancelada no deja el servidor encendido"
        );

        // Un proceso muerto a la fuerza deja la marca con el pid del servidor que arrancó.
        cad.turn_on();
        fs::write(cad.root.path().join("state").join(OWNED_FILE), "77").unwrap();
        cad.session().await.close().await.unwrap();
        assert!(!cad.is_on());

        // La marca de un servidor anterior no da derecho sobre el que hay ahora.
        cad.turn_on();
        fs::write(cad.root.path().join("state").join(OWNED_FILE), "41").unwrap();
        cad.session().await.close().await.unwrap();
        assert!(cad.is_on());
    }

    /// Un proceso que hace de trabajador del servidor. Se cierra al soltarlo.
    pub(crate) struct Worker(std::process::Child);

    impl Worker {
        fn start() -> Self {
            Self::start_in(&std::env::temp_dir())
        }

        /// Con esa carpeta de trabajo, que Windows no deja borrar mientras el proceso viva.
        pub fn start_in(dir: &Path) -> Self {
            let (program, args) = if cfg!(windows) {
                ("ping", ["-n", "60", "127.0.0.1"].as_slice())
            } else {
                ("sleep", ["60"].as_slice())
            };
            let mut command = std::process::Command::new(program);
            command.args(args).current_dir(dir);
            command.stdout(std::process::Stdio::null());
            Self(command.spawn().unwrap())
        }

        fn pid(&self) -> u32 {
            self.0.id()
        }

        pub fn is_alive(&mut self) -> bool {
            // Matar un proceso tarda un instante.
            std::thread::sleep(Duration::from_millis(200));
            self.0.try_wait().unwrap().is_none()
        }

        /// Lo anota como hace la vigilancia dentro del trabajador.
        pub fn is_watched_from(&self, watch: &Path) {
            let log = watch.join(format!("{}.jsonl", self.pid()));
            fs::write(log, "{\"event\": \"armed\", \"worker\": true}\n").unwrap();
        }
    }

    impl Drop for Worker {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    /// Enciende el servidor 77 con esos trabajadores y si están ocupados.
    pub(crate) fn turn_on_with(cad: &FakeCad, workers: &[(&Worker, bool)]) {
        let workers: Vec<String> = workers
            .iter()
            .map(|(worker, busy)| format!("{{\"pid\": {}, \"busy\": {busy}}}", worker.pid()))
            .collect();
        let status = format!(
            "{{\"pid\": 77, \"up\": 0.5, \"workers\": [{}]}}",
            workers.join(", ")
        );
        fs::write(cad.root.path().join("on"), status).unwrap();
    }

    #[tokio::test]
    async fn the_next_job_recovers_what_a_dead_one_left_and_spares_the_others() {
        let cad = FakeCad::new();
        let state = cad.root.path().join("state");
        let live = cad.session().await;
        let [mut of_the_dead, mut of_the_live, mut of_the_person] =
            [Worker::start(), Worker::start(), Worker::start()];
        of_the_live.is_watched_from(live.watch().path());
        let dead = TrackedDir::create_in(&state, WATCH_PREFIX, &state).unwrap();
        of_the_dead.is_watched_from(dead.path());
        let dead_watch = dead.path().to_path_buf();
        dead.abandon();
        // De una versión sin fichas: mientras haya otro trabajo no se sabe de quién es.
        let unknown = state.join("cad-watch-antigua");
        fs::create_dir(&unknown).unwrap();
        turn_on_with(
            &cad,
            &[
                (&of_the_dead, true),
                (&of_the_live, true),
                (&of_the_person, true),
            ],
        );

        let next = cad.session().await;
        assert!(!of_the_dead.is_alive());
        assert!(of_the_live.is_alive());
        assert!(of_the_person.is_alive());
        assert!(!dead_watch.exists());
        assert!(live.watch().path().is_dir() && unknown.is_dir());
        next.close().await.unwrap();
        assert!(cad.is_on() && of_the_live.is_alive());

        drop(live);
        assert!(!of_the_live.is_alive(), "su trabajo se cortó");
        assert!(of_the_person.is_alive());
        cad.session().await.close().await.unwrap();
        assert!(!unknown.exists());
    }

    #[tokio::test]
    async fn the_guard_waits_for_the_job_and_cleans_only_after_a_dead_one() {
        let cad = FakeCad::new();
        let state = cad.root.path().join("state");
        let guard = |record: PathBuf| {
            let (toolchain, state) = (cad.toolchain.clone(), state.clone());
            std::thread::spawn(move || guard_in(|| Ok(toolchain), &state, &record))
        };

        let session = cad.session().await;
        let waiting = guard(session.watch().record().unwrap().to_path_buf());
        std::thread::sleep(Duration::from_millis(300));
        assert!(!waiting.is_finished() && cad.is_on());
        session.close().await.unwrap();
        waiting.join().unwrap().unwrap();
        assert_eq!(cad.calls("server stop"), 1, "ya lo apagó el trabajo");

        // Lo que deja un cierre forzado: ficha suelta, trabajador ocupado y servidor con marca.
        let mut worker = Worker::start();
        let dead = TrackedDir::create_in(&state, WATCH_PREFIX, &state).unwrap();
        worker.is_watched_from(dead.path());
        let watch = dead.path().to_path_buf();
        let record = dead.record().unwrap().to_path_buf();
        turn_on_with(&cad, &[(&worker, true)]);
        fs::write(state.join(OWNED_FILE), "77").unwrap();
        let waiting = guard(record.clone());
        std::thread::sleep(Duration::from_millis(300));
        assert!(!waiting.is_finished() && worker.is_alive());
        dead.abandon();
        waiting.join().unwrap().unwrap();
        assert!(!worker.is_alive() && !cad.is_on());
        assert!(!watch.exists() && !record.exists() && !state.join(OWNED_FILE).exists());
    }

    #[tokio::test]
    async fn the_guard_of_a_dead_job_leaves_the_server_to_the_others() {
        let cad = FakeCad::new();
        let state = cad.root.path().join("state");
        let live = cad.session().await;
        let dead = TrackedDir::create_in(&state, WATCH_PREFIX, &state).unwrap();
        let record = dead.record().unwrap().to_path_buf();
        dead.abandon();
        guard_in(|| Ok(cad.toolchain.clone()), &state, &record).unwrap();
        assert!(cad.is_on() && live.watch().path().is_dir());
        assert!(!record.exists());
        live.close().await.unwrap();
        assert!(!cad.is_on());
    }

    /// Lo que deja un cierre forzado mientras el servidor arranca: la marca vacía y `cad` a medias.
    fn interrupted_start(cad: &FakeCad) -> (PathBuf, PathBuf) {
        let state = cad.root.path().join("state");
        fs::create_dir_all(&state).unwrap();
        let dead = TrackedDir::create_in(&state, WATCH_PREFIX, &state).unwrap();
        let record = dead.record().unwrap().to_path_buf();
        dead.abandon();
        fs::write(state.join(OWNED_FILE), "").unwrap();
        (state, record)
    }

    #[test]
    fn the_guard_stops_a_server_that_finishes_starting_after_the_job_died() {
        let cad = FakeCad::new();
        let (state, record) = interrupted_start(&cad);
        std::thread::scope(|scope| {
            let guard = scope.spawn(|| guard_in(|| Ok(cad.toolchain.clone()), &state, &record));
            std::thread::sleep(Duration::from_millis(1500));
            fs::write(cad.root.path().join("on"), "todavía no").unwrap();
            std::thread::sleep(Duration::from_millis(2500));
            assert!(!guard.is_finished() && state.join(OWNED_FILE).is_file());
            cad.turn_on();
            guard.join().unwrap().unwrap();
        });
        assert!(!cad.is_on() && !state.join(OWNED_FILE).exists() && !record.exists());
    }

    #[test]
    fn the_guard_stops_waiting_when_the_server_never_starts() {
        let cad = FakeCad::new();
        let (state, record) = interrupted_start(&cad);
        let marker = OpenOptions::new().write(true).open(state.join(OWNED_FILE));
        let long_ago = SystemTime::now() - START_WINDOW - Duration::from_secs(1);
        marker.unwrap().set_modified(long_ago).unwrap();
        guard_in(|| Ok(cad.toolchain.clone()), &state, &record).unwrap();
        assert!(!state.join(OWNED_FILE).exists() && !record.exists());
        assert_eq!(cad.calls("server stop"), 0);
    }

    #[tokio::test]
    async fn the_next_job_adopts_a_server_that_was_still_starting() {
        let cad = FakeCad::new();
        interrupted_start(&cad);
        fs::write(cad.root.path().join("late"), "{\"pid\": 77, \"up\": 0.0}").unwrap();
        cad.session().await.close().await.unwrap();
        assert!(!cad.is_on());
    }

    #[tokio::test]
    async fn a_second_interrupted_start_gets_its_own_time_to_finish() {
        let cad = FakeCad::new();
        let (state, _) = interrupted_start(&cad);
        let mark = state.join(OWNED_FILE);
        let almost_expired = SystemTime::now() - START_WINDOW + Duration::from_millis(1500);
        let file = OpenOptions::new().write(true).open(&mark).unwrap();
        file.set_modified(almost_expired).unwrap();
        drop(file);

        begin_start(&mark).unwrap();
        std::thread::sleep(Duration::from_secs(2));
        assert_eq!(cad.stop_owned().unwrap(), CadServerStop::InUse);
        // El que aparece puede ser el del primer arranque o el del segundo.
        for up in [0.5, START_WINDOW.as_secs_f64() - 5.0] {
            begin_start(&mark).unwrap();
            let on = format!("{{\"pid\": 77, \"up\": {up}}}");
            fs::write(cad.root.path().join("on"), on).unwrap();
            let file = fs::read_to_string(&mark).unwrap();
            assert_eq!(cad.stop_owned().unwrap(), CadServerStop::Stopped, "{up}");
            fs::write(&mark, file).unwrap();
        }
    }

    #[test]
    fn uninstalling_does_not_miss_a_server_that_is_still_starting() {
        let cad = FakeCad::new();
        let (state, _) = interrupted_start(&cad);
        let stop = || {
            stop_owned_in(
                || Ok(cad.toolchain.clone()),
                &state,
                Duration::from_millis(500),
            )
        };
        assert_eq!(stop().unwrap(), CadServerStop::InUse);
        cad.turn_on();
        assert_eq!(stop().unwrap(), CadServerStop::Stopped);
        assert!(!cad.is_on());
    }

    #[tokio::test]
    async fn an_idle_worker_is_left_to_the_server() {
        let cad = FakeCad::new();
        let mut worker = Worker::start();
        turn_on_with(&cad, &[(&worker, false)]);
        let session = cad.session().await;
        worker.is_watched_from(session.watch().path());
        session.close().await.unwrap();
        assert!(cad.is_on() && worker.is_alive());
    }

    #[tokio::test]
    async fn uninstalling_stops_only_a_server_we_left_running() {
        let cad = FakeCad::new();
        let state = cad.root.path().join("state");
        let stop = || cad.stop_owned().unwrap();
        assert_eq!(stop(), CadServerStop::NothingToStop, "nunca se usó");

        let session = cad.session().await;
        assert_eq!(stop(), CadServerStop::InUse);
        assert!(cad.is_on());
        session.close().await.unwrap();

        cad.turn_on();
        assert_eq!(stop(), CadServerStop::NothingToStop);
        fs::write(state.join(OWNED_FILE), "41").unwrap();
        assert_eq!(
            stop(),
            CadServerStop::NothingToStop,
            "la marca es de un servidor anterior"
        );
        assert!(cad.is_on());

        fs::write(state.join(OWNED_FILE), "77").unwrap();
        assert_eq!(stop(), CadServerStop::Stopped);
        assert!(!cad.is_on());
        assert!(!state.join(OWNED_FILE).exists());
    }

    #[test]
    fn stopping_needs_cad_only_when_there_is_something_to_stop() {
        let state = TempDir::new().unwrap();
        let without_cad = || {
            stop_owned_in(
                || Err(CoreError::new(ErrorCode::ToolNotFound, "sin cad", "")),
                state.path(),
                Duration::ZERO,
            )
        };
        assert_eq!(without_cad().unwrap(), CadServerStop::NothingToStop);

        fs::write(state.path().join(OWNED_FILE), "77").unwrap();
        assert_eq!(without_cad().unwrap_err().code, ErrorCode::ToolNotFound);

        // Otro proceso está arrancando o apagando el servidor.
        let _gate = lock_gate(state.path()).unwrap();
        assert_eq!(without_cad().unwrap(), CadServerStop::InUse);
    }

    #[tokio::test]
    async fn a_mark_without_pid_only_claims_the_server_started_right_after_it() {
        let cad = FakeCad::new();
        let state = cad.root.path().join("state");
        fs::create_dir_all(&state).unwrap();
        let mark = state.join(OWNED_FILE);

        fs::write(&mark, "").unwrap();
        let hour_ago = SystemTime::now() - Duration::from_secs(3600);
        let file = OpenOptions::new().write(true).open(&mark).unwrap();
        file.set_modified(hour_ago).unwrap();
        drop(file);
        cad.turn_on();
        assert_eq!(cad.stop_owned().unwrap(), CadServerStop::NothingToStop);
        assert!(cad.is_on(), "lo arrancó otra persona mucho después");

        fs::write(&mark, "").unwrap();
        assert_eq!(cad.stop_owned().unwrap(), CadServerStop::Stopped);
        assert!(!cad.is_on());
    }

    #[tokio::test]
    async fn a_server_replaced_during_the_job_is_left_running() {
        let cad = FakeCad::new();
        let session = cad.session().await;
        cad.turn_on();
        session.close().await.unwrap();
        assert!(cad.is_on(), "el pid ya no es el que arrancamos");
    }
}

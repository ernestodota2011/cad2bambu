use crate::cad_cli::{CAD_TIMEOUT, CadOutput, run_cad, run_cad_blocking, run_cad_with};
use crate::cad_watch::CadWatch;
use crate::{CoreError, ErrorCode, ToolchainPaths, tr};
use serde::Deserialize;
use std::env;
use std::ffi::OsString;
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

const STATE_ENV: &str = "XDG_STATE_HOME";
const GATE_FILE: &str = "cad-server.gate";
const USERS_FILE: &str = "cad-server.users";
const OWNED_FILE: &str = "cad-server.owned";
const STATUS_ARGS: &[&str] = &["server", "status", "--json"];
/// Margen entre escribir la marca vacía y que el servidor quede arrancado.
const START_WINDOW: Duration = Duration::from_secs(30);
const GATE_TIMEOUT: Duration = Duration::from_secs(300);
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
        Self::open_in(
            toolchain,
            state_dir(env::var_os(STATE_ENV), env::home_dir())?,
        )
        .await
    }

    async fn open_in(toolchain: &ToolchainPaths, dir: PathBuf) -> Result<Self, CoreError> {
        fs::create_dir_all(&dir).map_err(|e| lock_err(&dir, &e))?;
        let gate_dir = dir.clone();
        let gate = tokio::task::spawn_blocking(move || lock_gate(&gate_dir))
            .await
            .map_err(|e| join_err(&e))??;
        let users_path = dir.join(USERS_FILE);
        let usage = open_lock_file(&users_path)?;
        usage.lock_shared().map_err(|e| lock_err(&users_path, &e))?;

        let watch = CadWatch::create_in(&dir)?;
        let mut session = Self {
            toolchain: toolchain.clone(),
            dir,
            watch,
            gate: Some(gate),
            usage: Some(usage),
        };
        session.ensure_running().await?;
        session.gate = None;
        Ok(session)
    }

    async fn ensure_running(&self) -> Result<(), CoreError> {
        let owned = self.dir.join(OWNED_FILE);
        if let Some(server) = self.running_server().await? {
            if !owns(&owned, &server) {
                crate::job::remove_if_present(&owned)?;
            }
            return Ok(());
        }

        // La marca va antes del arranque: si este proceso muere a medias, el siguiente trabajo apaga el servidor.
        write_marker(&owned, "")?;
        // Con el mismo entorno que `cad run`, el motor que el servidor deja cargado sirve para ese
        // trabajo; con otro, se cargaría dos veces.
        let started = run_cad_with(
            &self.toolchain,
            &["server", "start"],
            &self.dir,
            CAD_TIMEOUT,
            self.watch.env()?,
        )
        .await?;
        if !started.success() {
            return Err(CoreError::new(
                ErrorCode::ProcessFailed,
                tr!(
                    es: "No se pudo arrancar el servidor local de cad (código {:?}): {}",
                    en: "Could not start the local cad server (code {:?}): {}",
                    started.code,
                    started.combined(),
                ),
                tr!(
                    es: "Ejecuta 'cad server start' a mano para ver el detalle y verifica que el antivirus no lo bloquee.",
                    en: "Run 'cad server start' yourself to see the details, and check that your antivirus is not blocking it.",
                ),
            ));
        }
        if started.stdout.contains("already running") {
            return crate::job::remove_if_present(&owned);
        }
        let server = self.running_server().await?.ok_or_else(|| {
            CoreError::new(
                ErrorCode::ProcessFailed,
                tr!(
                    es: "El servidor local de cad se cerró justo después de arrancar.",
                    en: "The local cad server closed right after starting.",
                ),
                tr!(
                    es: "Ejecuta 'cad server start --foreground' para ver el motivo.",
                    en: "Run 'cad server start --foreground' to see why.",
                ),
            )
        })?;
        write_marker(&owned, &server.pid.to_string())
    }

    async fn running_server(&self) -> Result<Option<RunningServer>, CoreError> {
        parse_server_status(&run_cad(&self.toolchain, STATUS_ARGS, &self.dir, CAD_TIMEOUT).await?)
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

        if in_use(&self.dir)? {
            return Ok(());
        }
        stop_if_owned(&self.toolchain, &self.dir).map(|_| ())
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
        &state_dir(env::var_os(STATE_ENV), env::home_dir())?,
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
    Ok(if stop_if_owned(&find_cad()?, dir)? {
        CadServerStop::Stopped
    } else {
        CadServerStop::NothingToStop
    })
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

fn stop_if_owned(toolchain: &ToolchainPaths, dir: &Path) -> Result<bool, CoreError> {
    let owned = dir.join(OWNED_FILE);
    if !owned.is_file() {
        return Ok(false);
    }
    let status = run_cad_blocking(toolchain, STATUS_ARGS, dir, CAD_TIMEOUT)?;
    let ours = parse_server_status(&status)?.is_some_and(|server| owns(&owned, &server));
    if ours {
        stop_server(toolchain, dir)?;
    }
    crate::job::remove_if_present(&owned)?;
    Ok(ours)
}

fn stop_server(toolchain: &ToolchainPaths, dir: &Path) -> Result<(), CoreError> {
    let stopped = run_cad_blocking(toolchain, &["server", "stop"], dir, CAD_TIMEOUT)?;
    if stopped.success() {
        return Ok(());
    }
    Err(CoreError::new(
        ErrorCode::ProcessFailed,
        tr!(
            es: "No se pudo apagar el servidor local de cad (código {:?}): {}",
            en: "Could not stop the local cad server (code {:?}): {}",
            stopped.code,
            stopped.combined(),
        ),
        tr!(es: "Ejecuta 'cad server stop'.", en: "Run 'cad server stop'."),
    ))
}

#[derive(Deserialize)]
struct RunningServer {
    pid: u64,
    /// Segundos que lleva encendido.
    up: Option<f64>,
}

fn parse_server_status(status: &CadOutput) -> Result<Option<RunningServer>, CoreError> {
    match serde_json::from_str::<Option<RunningServer>>(status.stdout.trim()) {
        Ok(None) if status.success() => Ok(None),
        Ok(Some(server)) => Ok(Some(server)),
        _ => Err(CoreError::new(
            ErrorCode::ProcessFailed,
            tr!(
                es: "No se pudo consultar el servidor local de cad (código {:?}): {}",
                en: "Could not check the local cad server (code {:?}): {}",
                status.code,
                status.combined(),
            ),
            tr!(
                es: "Verifica que text-to-cad sea la versión 0.11.30 y que 'cad server status' responda.",
                en: "Check that text-to-cad is version 0.11.30 and that 'cad server status' responds.",
            ),
        )),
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

/// Fuera de `%LOCALAPPDATA%` a propósito: Windows lo virtualiza para las apps MSIX (Claude Desktop)
/// y un CLI en una terminal no vería los mismos candados.
fn state_dir(state_home: Option<OsString>, home: Option<PathBuf>) -> Result<PathBuf, CoreError> {
    state_home
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| home.map(|home| home.join(".local").join("state")))
        .map(|state| state.join("cad2bambu"))
        .ok_or_else(|| {
            CoreError::new(
                ErrorCode::ConfigError,
                tr!(
                    es: "Windows no indica cuál es la carpeta de tu usuario.",
                    en: "Windows does not say which folder is your user folder.",
                ),
                tr!(
                    es: "Define la variable {STATE_ENV} con una carpeta de tu usuario.",
                    en: "Set the {STATE_ENV} variable to a folder of your user.",
                ),
            )
        })
}

fn owns(marker: &Path, server: &RunningServer) -> bool {
    let Ok(text) = fs::read_to_string(marker) else {
        return false;
    };
    if !text.trim().is_empty() {
        return text.trim() == server.pid.to_string();
    }
    // Marca sin pid: el proceso murió mientras arrancaba el servidor. Es nuestro solo si nació entonces.
    let marked = fs::metadata(marker).and_then(|m| m.modified());
    let age = marked
        .ok()
        .and_then(|at| SystemTime::now().duration_since(at).ok());
    match (age, server.up) {
        (Some(age), Some(up)) => {
            let after_mark = age.as_secs_f64() - up;
            (-1.0..START_WINDOW.as_secs_f64()).contains(&after_mark)
        }
        _ => false,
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
    lock_gate_within(dir, GATE_TIMEOUT)?.ok_or_else(|| {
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
    })
}

/// `None` si otro proceso no suelta el candado a tiempo.
fn lock_gate_within(dir: &Path, timeout: Duration) -> Result<Option<File>, CoreError> {
    let path = dir.join(GATE_FILE);
    let gate = open_lock_file(&path)?;
    let started = Instant::now();
    loop {
        match gate.try_lock() {
            Ok(()) => return Ok(Some(gate)),
            Err(TryLockError::Error(e)) => return Err(lock_err(&path, &e)),
            Err(TryLockError::WouldBlock) if started.elapsed() > timeout => return Ok(None),
            Err(TryLockError::WouldBlock) => std::thread::sleep(Duration::from_millis(100)),
        }
    }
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
                orca_slicer_exe: root.path().join("orca-slicer"),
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

    #[cfg(windows)]
    const FAKE_CAD: &str = "@echo off\r\n\
        echo %* [%CAD_ENGINE_BODIES%]>>\"%~dp0log\"\r\n\
        if \"%1 %2\"==\"server status\" (if exist \"%~dp0on\" (type \"%~dp0on\") else (echo null)) & exit /b 0\r\n\
        if \"%1 %2\"==\"server start\" (echo {\"pid\": 41}>\"%~dp0on\" & echo started the cad server) & exit /b 0\r\n\
        if \"%1 %2\"==\"server stop\" (del \"%~dp0on\" & echo stopped) & exit /b 0\r\n\
        if \"%1\"==\"run\" if exist \"%~dp0watch.jsonl\" for /f \"delims=;\" %%p in (\"%PYTHONPATH%\") do copy /y \"%~dp0watch.jsonl\" \"%%p\\77.jsonl\" >nul\r\n\
        if \"%1\"==\"run\" if exist \"%~dp0run.txt\" type \"%~dp0run.txt\" & exit /b 0\r\n\
        if \"%1 %2\"==\"model export\" copy /y \"%~dp0pieza.3mf\" \"%~4\" >nul & exit /b 0\r\n\
        if \"%1 %2\"==\"threemf snapshot\" copy /y \"%~dp0pieza.3mf\" \"%~4\" >nul & exit /b 0\r\n\
        if \"%1 %2\"==\"threemf dfm\" echo {\"findings\": []}& exit /b 0\r\n\
        echo http://127.0.0.1/x?token=s3cr3t 1>&2\r\n\
        exit /b 1\r\n";

    #[cfg(unix)]
    const FAKE_CAD: &str = "#!/bin/sh\n\
        here=$(dirname \"$0\")\n\
        echo \"$@ [$CAD_ENGINE_BODIES]\" >> \"$here/log\"\n\
        case \"$1 $2\" in\n\
        'server status') cat \"$here/on\" 2>/dev/null || echo null; exit 0;;\n\
        'server start') echo '{\"pid\": 41}' > \"$here/on\"; echo 'started the cad server'; exit 0;;\n\
        'server stop') rm -f \"$here/on\"; exit 0;;\n\
        'model export'|'threemf snapshot') cp \"$here/pieza.3mf\" \"$4\"; exit 0;;\n\
        'threemf dfm') echo '{\"findings\": []}'; exit 0;;\n\
        esac\n\
        if [ \"$1\" = run ]; then\n\
        [ -f \"$here/watch.jsonl\" ] && cp \"$here/watch.jsonl\" \"${PYTHONPATH%%:*}/77.jsonl\"\n\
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
    fn the_locks_live_in_the_folder_of_the_user_or_nowhere() {
        let home = || Some(PathBuf::from("casa"));
        let in_home = Path::new("casa").join(".local/state/cad2bambu");
        assert_eq!(state_dir(None, home()).unwrap(), in_home);
        assert_eq!(state_dir(Some("".into()), home()).unwrap(), in_home);
        assert_eq!(
            state_dir(Some("estado".into()), home()).unwrap(),
            Path::new("estado").join("cad2bambu")
        );
        let err = state_dir(None, None).unwrap_err();
        assert_eq!(err.code, ErrorCode::ConfigError);
        assert!(err.remedy.contains(STATE_ENV), "{err}");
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

//! Programas que se ejecutan para un trabajo y no lo sobreviven.

use std::fs::File;
use std::io::{self, Read, Seek};
use std::process::{Command, Stdio};
use std::thread::sleep;
use std::time::{Duration, Instant};
use tokio::process::Child;

const POLL_INTERVAL: Duration = Duration::from_millis(50);
/// Lo que tarda Windows, como mucho, en terminar un proceso que ya se mandó cerrar.
const DEATH_TIMEOUT: Duration = Duration::from_secs(3);

/// Sin ventana de consola propia y sin compartir la nuestra: así un Ctrl+C o cerrar la ventana solo
/// nos llega a nosotros, que apagamos todo en orden.
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[derive(Debug)]
pub(crate) struct Finished {
    pub code: Option<i32>,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

#[derive(Debug)]
pub(crate) enum RunError {
    NotLaunched(io::Error),
    TimedOut,
    Output(io::Error),
}

/// Ejecuta `command` y todo lo que abra. Al terminar, al vencer `limit` o al soltar el futuro no queda
/// vivo ninguno.
pub(crate) async fn run(mut command: Command, limit: Duration) -> Result<Finished, RunError> {
    let capture = Capture::attach(&mut command)?;
    let mut running = Running::start(command).map_err(RunError::NotLaunched)?;
    let status = tokio::time::timeout(limit, running.child.wait())
        .await
        .map_err(|_| RunError::TimedOut)?
        .map_err(RunError::NotLaunched)?;
    drop(running);
    capture.finish(status.code())
}

/// Espera solo a `command`: lo que deje abierto sigue vivo. No necesita runtime, así que sirve en
/// `Drop`.
pub(crate) fn run_detached(mut command: Command, limit: Duration) -> Result<Finished, RunError> {
    let capture = Capture::attach(&mut command)?;
    hide_window(&mut command);
    let mut child = command.spawn().map_err(RunError::NotLaunched)?;
    let started = Instant::now();
    loop {
        match child.try_wait().map_err(RunError::NotLaunched)? {
            Some(status) => return capture.finish(status.code()),
            None if started.elapsed() > limit => {
                child.kill().map_err(RunError::NotLaunched)?;
                return Err(RunError::TimedOut);
            }
            None => sleep(POLL_INTERVAL),
        }
    }
}

/// Mata un proceso que abrió otro programa, con todo lo que cuelgue de él.
pub(crate) fn kill_tree(pid: u64) {
    #[cfg(windows)]
    let mut command = {
        let windows = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
        let mut command =
            Command::new(std::path::Path::new(&windows).join(r"System32\taskkill.exe"));
        command.args(["/F", "/T", "/PID"]);
        command
    };
    #[cfg(not(windows))]
    let mut command = {
        let mut command = Command::new("kill");
        command.arg("-9");
        command
    };
    command.arg(pid.to_string());
    let _ = run_detached(command, Duration::from_secs(10));
}

pub(crate) fn hide_window(command: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    #[cfg(not(windows))]
    let _ = command;
}

struct Running {
    child: Child,
    #[cfg(windows)]
    tree: Option<win32job::Job>,
}

impl Running {
    fn start(mut command: Command) -> io::Result<Self> {
        hide_window(&mut command);
        let mut command = tokio::process::Command::from(command);
        command.kill_on_drop(true);
        #[cfg(windows)]
        {
            let mut limits = win32job::ExtendedLimitInfo::new();
            limits.limit_kill_on_job_close();
            let tree = win32job::Job::create_with_limit_info(&limits)?;
            let mut child = command.spawn()?;
            if let Some(handle) = child.raw_handle()
                && let Err(e) = tree.assign_process(handle as isize)
                // Windows tampoco admite en el grupo a uno que ya terminó.
                && child.try_wait()?.is_none()
            {
                return Err(e.into());
            }
            Ok(Self {
                child,
                tree: Some(tree),
            })
        }
        #[cfg(not(windows))]
        Ok(Self {
            child: command.spawn()?,
        })
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        // Cerrar el grupo mata a todos los que siguen dentro.
        #[cfg(windows)]
        self.tree.take();
        // Mientras muere, el proceso retiene su carpeta de trabajo y no deja borrarla.
        let started = Instant::now();
        while matches!(self.child.try_wait(), Ok(None)) && started.elapsed() < DEATH_TIMEOUT {
            let _ = self.child.start_kill();
            sleep(Duration::from_millis(10));
        }
    }
}

/// La salida va a archivos temporales y no a tuberías: `cad server start` deja un proceso
/// desacoplado y, si heredara una tubería, la lectura no terminaría mientras el servidor viva.
struct Capture {
    stdout: File,
    stderr: File,
}

impl Capture {
    fn attach(command: &mut Command) -> Result<Self, RunError> {
        let new = || tempfile::tempfile().map_err(RunError::Output);
        let share = |file: &File| file.try_clone().map_err(RunError::Output);
        let capture = Self {
            stdout: new()?,
            stderr: new()?,
        };
        command
            .stdin(Stdio::null())
            .stdout(share(&capture.stdout)?)
            .stderr(share(&capture.stderr)?);
        Ok(capture)
    }

    fn finish(mut self, code: Option<i32>) -> Result<Finished, RunError> {
        let read = |file: &mut File| {
            let mut bytes = Vec::new();
            file.rewind()?;
            file.read_to_end(&mut bytes)?;
            Ok(bytes)
        };
        Ok(Finished {
            code,
            stdout: read(&mut self.stdout).map_err(RunError::Output)?,
            stderr: read(&mut self.stderr).map_err(RunError::Output)?,
        })
    }
}

#[cfg(all(test, windows))]
pub(crate) mod tests {
    use super::*;
    use std::fs;
    use std::path::{Path, PathBuf};

    /// Programa que abre otro, espera a que ese otro arranque y no termina. El segundo tiene abierto
    /// `hijo.txt`, así que el archivo no se puede borrar mientras viva.
    pub(crate) fn endless_program(dir: &Path) -> PathBuf {
        let exe = dir.join("sin-fin.cmd");
        fs::write(
            &exe,
            "@echo off\r\n\
             start /b cmd /c \"ping -n 60 127.0.0.1 >\"%~dp0hijo.txt\"\"\r\n\
             :espera\r\n\
             if not exist \"%~dp0hijo.txt\" goto espera\r\n\
             echo listo>\"%~dp0listo.txt\"\r\n\
             ping -n 60 127.0.0.1 >nul\r\n",
        )
        .unwrap();
        exe
    }

    /// Si murió el proceso que abrió [`endless_program`].
    pub(crate) fn its_child_is_dead(dir: &Path) -> bool {
        assert!(dir.join("listo.txt").is_file(), "no llegó a arrancar");
        // Windows suelta los archivos de un proceso un instante después de matarlo.
        (0..20).any(|_| {
            sleep(Duration::from_millis(50));
            fs::remove_file(dir.join("hijo.txt")).is_ok()
        })
    }

    #[tokio::test]
    async fn a_program_that_ends_leaves_nothing_running_and_its_output_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("deja-abierto.cmd");
        fs::write(
            &exe,
            "@echo off\r\n\
             start /b cmd /c \"ping -n 60 127.0.0.1 >\"%~dp0hijo.txt\"\"\r\n\
             :espera\r\n\
             if not exist \"%~dp0hijo.txt\" goto espera\r\n\
             echo listo>\"%~dp0listo.txt\"\r\n\
             echo hecho\r\n\
             exit /b 7\r\n",
        )
        .unwrap();
        let started = Instant::now();
        let done = run(Command::new(&exe), Duration::from_secs(30))
            .await
            .unwrap();
        assert_eq!(done.code, Some(7));
        assert_eq!(done.stdout, b"hecho\r\n");
        assert!(started.elapsed() < Duration::from_secs(20));
        assert!(its_child_is_dead(dir.path()));
    }

    #[tokio::test]
    async fn dropping_the_future_kills_the_whole_tree() {
        let dir = tempfile::tempdir().unwrap();
        let exe = endless_program(dir.path());
        let ready = async {
            while !dir.path().join("listo.txt").is_file() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        };
        tokio::select! {
            _ = run(Command::new(&exe), Duration::from_secs(50)) => panic!("terminó solo"),
            () = ready => {}
        }
        assert!(its_child_is_dead(dir.path()));
    }
}

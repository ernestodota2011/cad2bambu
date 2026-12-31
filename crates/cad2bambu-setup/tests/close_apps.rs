//! Cierra y vuelve a abrir apps de mentira: copias de un programa que se compila aquí, en carpetas
//! temporales que imitan las de verdad. Ninguna app real está en esas carpetas, así que no las toca.
//! Lo que se abre se termina por su número de proceso.
//! `cargo test -p cad2bambu-setup --test close_apps -- --ignored`
#![cfg(windows)]

use cad2bambu_core::{CoreError, ErrorCode};
use cad2bambu_setup::connections::AppFamily::{self, Antigravity, Claude};
use cad2bambu_setup::process::run_powershell;
use cad2bambu_setup::running_apps::{Reopened, RunningApps, StillOpen, Surroundings};
use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread::sleep;
use std::time::{Duration, Instant};

/// Lee junto a él qué hacer cuando le piden cerrarse (`mode.txt`: `closes`, `hides` o `asks`) y qué
/// servidor abrir (`server.txt`). Sin modo no tiene ventana. Termina solo a los dos minutos.
const FAKE: &str = r#"
using System; using System.Diagnostics; using System.Drawing; using System.IO; using System.Windows.Forms;
class Window : Form { protected override bool ShowWithoutActivation { get { return true; } } }
static class Fake {
  static string Read(string name) {
    string file = AppDomain.CurrentDomain.BaseDirectory + name;
    return File.Exists(file) ? File.ReadAllText(file) : "";
  }
  [STAThread] static void Main() {
    string mode = Read("mode.txt"), server = Read("server.txt");
    if (server != "") Process.Start(new ProcessStartInfo(server, "mcp") { UseShellExecute = false });
    var end = new Timer { Interval = 120000, Enabled = true };
    end.Tick += delegate { Environment.Exit(0); };
    if (mode == "") { Application.Run(); return; }
    var window = new Window { StartPosition = FormStartPosition.Manual, Location = new Point(-4000, -4000) };
    window.FormClosing += delegate(object sender, FormClosingEventArgs closing) {
      closing.Cancel = mode != "closes";
      if (mode == "hides") window.Hide();
    };
    Application.Run(window);
  }
}
"#;

const SERVER: &str = r"cad2bambu\cad2bambu.exe";
/// El que abre la persona, y el de la versión en marcha, como los instala Claude Desktop.
const CLAUDE: &str = r"Local\AnthropicClaude\claude.exe";
const CLAUDE_APP: &str = r"Local\AnthropicClaude\app-1.0.0\claude.exe";
const ANTIGRAVITY: &str = r"Local\Programs\Antigravity\Antigravity.exe";
const TERMINAL: &str = r"terminal\claude.exe";

struct Pc(tempfile::TempDir);

impl Pc {
    fn new() -> Self {
        let pc = Self(tempfile::tempdir().unwrap());
        fs::write(pc.path("fake.cs"), FAKE).unwrap();
        let script = format!(
            "Add-Type -TypeDefinition ([IO.File]::ReadAllText('{}')) -OutputAssembly '{}' \
             -OutputType WindowsApplication -ReferencedAssemblies System.Windows.Forms,System.Drawing",
            pc.path("fake.cs").display(),
            pc.path("fake.exe").display(),
        );
        let built = run_powershell(&script, Duration::from_secs(60)).unwrap();
        assert!(built.success, "{}", built.stderr);
        pc.install(SERVER, "", false);
        pc
    }

    fn path(&self, relative: &str) -> PathBuf {
        self.0.path().join(relative)
    }

    fn install(&self, exe: &str, mode: &str, uses_cad2bambu: bool) {
        let exe = self.path(exe);
        fs::create_dir_all(exe.parent().unwrap()).unwrap();
        fs::copy(self.path("fake.exe"), &exe).unwrap();
        fs::write(exe.with_file_name("mode.txt"), mode).unwrap();
        if uses_cad2bambu {
            let server = self.path(SERVER).display().to_string();
            fs::write(exe.with_file_name("server.txt"), server).unwrap();
        }
    }

    fn start(&self, exe: &str, mode: &str, uses_cad2bambu: bool) {
        self.install(exe, mode, uses_cad2bambu);
        let (before, servers) = (self.running(exe).len(), self.running(SERVER).len());
        drop(Command::new(self.path(exe)).spawn().unwrap());
        self.wait_for(exe, before + 1);
        self.wait_for(SERVER, servers + usize::from(uses_cad2bambu));
        // La ventana se abre un momento después que el proceso.
        sleep(Duration::from_secs(1));
    }

    fn running(&self, relative: &str) -> Vec<u32> {
        let script = format!(
            "Get-CimInstance Win32_Process -Property ProcessId,ExecutablePath | \
             Where-Object {{ $_.ExecutablePath -and $_.ExecutablePath.EndsWith('{}\\{relative}', 'OrdinalIgnoreCase') }} | \
             ForEach-Object {{ $_.ProcessId }}",
            self.0.path().file_name().unwrap().display(),
        );
        let found = run_powershell(&script, Duration::from_secs(30)).unwrap();
        assert!(found.success, "{}", found.stderr);
        let pids = found.stdout.lines();
        pids.map(|pid| pid.trim().parse().unwrap()).collect()
    }

    fn wait_for(&self, exe: &str, count: usize) {
        let started = Instant::now();
        while self.running(exe).len() != count {
            assert!(started.elapsed() < Duration::from_secs(20), "{exe}");
            sleep(Duration::from_millis(200));
        }
    }

    fn end(&self, exe: &str) {
        for pid in self.running(exe) {
            let _ = Command::new("taskkill")
                .args(["/F", "/PID", &pid.to_string()])
                .output();
        }
    }

    /// La ventana que se abre: otra distinta tras el instalador.
    fn window(&self, is_job_running: fn() -> Result<bool, CoreError>) -> RunningApps {
        RunningApps::new(Surroundings {
            install_dir: self.path("cad2bambu"),
            local_app_data: self.path("Local"),
            program_files: self.path("Program Files"),
            closed_file: self.path(r"updates\closed-apps.json"),
            patience: Duration::from_secs(3),
            is_job_running,
        })
    }
}

impl Drop for Pc {
    fn drop(&mut self) {
        for exe in [CLAUDE, CLAUDE_APP, ANTIGRAVITY, TERMINAL, SERVER] {
            self.end(exe);
        }
    }
}

fn no_job() -> Result<bool, CoreError> {
    Ok(false)
}

fn not_yet() -> Result<(), CoreError> {
    panic!("no debía abrir el instalador")
}

fn left(apps: &[AppFamily], sessions: bool, stuck: bool) -> Option<StillOpen> {
    Some(StillOpen {
        apps: apps.to_vec(),
        sessions,
        stuck,
    })
}

fn reopened(missing: &[AppFamily], sessions: bool) -> Reopened {
    Reopened {
        missing: missing.to_vec(),
        sessions,
    }
}

#[test]
#[ignore = "abre ventanas de prueba durante unos segundos"]
fn only_the_app_that_uses_cad2bambu_is_closed_and_the_next_window_opens_it() {
    let pc = Pc::new();
    pc.install(CLAUDE, "closes", true);
    pc.start(CLAUDE_APP, "closes", true);
    pc.start(ANTIGRAVITY, "closes", false);
    pc.start(TERMINAL, "", true);
    let window = pc.window(no_job);

    // Volver a pulsar «Actualizar» no es dar permiso, y en otra ventana la persona no ha visto nada.
    for (window, accepted) in [
        (&window, false),
        (&window, false),
        (&pc.window(no_job), true),
    ] {
        let asked = window.close_then(accepted, not_yet).unwrap();
        assert_eq!(asked, left(&[Claude], true, false));
    }
    assert_eq!(pc.running(CLAUDE_APP).len(), 1, "sin permiso no se cierra");
    assert_eq!(pc.running(SERVER).len(), 2);

    let mut installed = false;
    let done = window.close_then(true, || {
        installed = pc.running(SERVER).is_empty();
        Ok(())
    });
    assert_eq!(done.unwrap(), None);
    assert!(installed, "el instalador se abre con todo cerrado");
    assert!(pc.running(CLAUDE_APP).is_empty());
    assert_eq!(pc.running(ANTIGRAVITY).len(), 1);
    assert_eq!(pc.running(TERMINAL).len(), 1);
    // Entre el instalador y la ventana nueva, esta ya no abre nada.
    assert_eq!(window.reopen(), reopened(&[], false));

    let next = pc.window(no_job);
    assert_eq!(next.reopen(), reopened(&[], true));
    assert_eq!(pc.running(CLAUDE).len(), 1, "por su acceso estable");
    assert_eq!(pc.running(ANTIGRAVITY).len(), 1, "la que no se cerró");
    assert_eq!(next.reopen(), reopened(&[], false), "una sola vez");
    assert_eq!(pc.running(CLAUDE).len(), 1);
}

#[test]
#[ignore = "abre ventanas de prueba durante unos segundos"]
fn an_app_that_only_hides_is_ended_and_comes_back_if_the_update_fails() {
    let pc = Pc::new();
    pc.start(CLAUDE_APP, "hides", true);
    let window = pc.window(no_job);
    window.close_then(false, not_yet).unwrap();
    let failed = window.close_then(true, || {
        assert!(pc.running(CLAUDE_APP).is_empty() && pc.running(SERVER).is_empty());
        Err(CoreError::new(ErrorCode::ProcessFailed, "no abrió", ""))
    });
    assert_eq!(failed.unwrap_err().message, "no abrió");
    assert!(window.has_closed());

    assert_eq!(window.reopen(), reopened(&[], false));
    assert_eq!(pc.running(CLAUDE_APP).len(), 1);
    assert!(!window.has_closed());
}

#[test]
#[ignore = "abre ventanas de prueba durante unos segundos"]
fn an_app_that_asks_something_is_left_to_the_person() {
    let pc = Pc::new();
    pc.start(CLAUDE_APP, "closes", true);
    pc.start(ANTIGRAVITY, "asks", true);
    pc.start(TERMINAL, "", true);
    let window = pc.window(no_job);
    window.close_then(false, not_yet).unwrap();
    let stuck = window.close_then(true, not_yet).unwrap();
    assert_eq!(stuck, left(&[Antigravity], true, true));
    assert_eq!(pc.running(ANTIGRAVITY).len(), 1);
    let servers = pc.running(SERVER).len();
    assert_eq!(
        servers, 2,
        "si no se va a instalar, la terminal sigue conectada"
    );

    // «Ahora no» devuelve la que sí se cerró y no abre dos veces la otra.
    assert_eq!(window.reopen(), reopened(&[], false));
    assert_eq!(pc.running(CLAUDE_APP).len(), 1);
    assert_eq!(pc.running(ANTIGRAVITY).len(), 1);

    // La persona cierra las dos y repite: ya no hay nada que preguntar.
    for exe in [CLAUDE_APP, ANTIGRAVITY, SERVER] {
        pc.end(exe);
    }
    assert_eq!(window.close_then(false, || Ok(())).unwrap(), None);
}

#[test]
#[ignore = "abre ventanas de prueba durante unos segundos"]
fn the_permission_covers_only_what_was_shown_and_ends_with_the_window() {
    let pc = Pc::new();
    pc.start(CLAUDE_APP, "closes", true);
    let window = pc.window(no_job);
    window.close_then(false, not_yet).unwrap();
    pc.start(ANTIGRAVITY, "closes", true);
    let asked = window.close_then(true, not_yet).unwrap();
    assert_eq!(asked, left(&[Claude, Antigravity], false, false));
    assert_eq!(pc.running(SERVER).len(), 2);

    window.abandon();
    window.close_then(true, not_yet).unwrap_err();
    assert_eq!(pc.running(CLAUDE_APP).len(), 1);
    assert_eq!(pc.running(ANTIGRAVITY).len(), 1);
}

#[test]
#[ignore = "abre ventanas de prueba durante unos segundos"]
fn a_running_job_stops_everything_before_the_first_app_is_closed() {
    static QUESTIONS: AtomicUsize = AtomicUsize::new(0);
    /// El trabajo empieza después de que la persona acepta.
    fn starts_later() -> Result<bool, CoreError> {
        Ok(QUESTIONS.fetch_add(1, Ordering::SeqCst) >= 2)
    }
    let pc = Pc::new();
    pc.start(CLAUDE_APP, "closes", true);
    pc.start(TERMINAL, "", true);
    let busy = pc.window(|| Ok(true));
    let err = busy.close_then(true, not_yet).unwrap_err();
    assert_eq!(err.code, ErrorCode::Busy);

    let window = pc.window(starts_later);
    window.close_then(false, not_yet).unwrap();
    let err = window.close_then(true, not_yet).unwrap_err();
    assert_eq!(err.code, ErrorCode::Busy);
    assert_eq!(pc.running(CLAUDE_APP).len(), 1);
    assert_eq!(pc.running(SERVER).len(), 2);
}

#[test]
#[ignore = "abre ventanas de prueba durante unos segundos"]
fn an_app_that_cannot_be_opened_again_is_named() {
    let pc = Pc::new();
    pc.start(CLAUDE_APP, "closes", true);
    let window = pc.window(no_job);
    window.close_then(false, not_yet).unwrap();
    window.close_then(true, || Ok(())).unwrap();
    let list = pc.path(r"updates\closed-apps.json");
    let noted = fs::read(&list).unwrap();
    // Se abre, pero termina enseguida.
    fs::copy(r"C:\Windows\System32\rundll32.exe", pc.path(CLAUDE_APP)).unwrap();
    // La ventana que se va no puede decirlo: lo dice la siguiente.
    pc.window(no_job).abandon();
    assert_eq!(pc.window(no_job).reopen(), reopened(&[Claude], false));

    fs::remove_file(pc.path(CLAUDE_APP)).unwrap();
    fs::write(&list, &noted).unwrap();
    assert_eq!(pc.window(no_job).reopen(), reopened(&[Claude], false));

    // Una lista cambiada por otro programa no sirve para abrir lo que él quiera.
    pc.install(TERMINAL, "", false);
    let mut changed: serde_json::Value = serde_json::from_slice(&noted).unwrap();
    changed["apps"][0]["open"]["program"] = pc.path(TERMINAL).display().to_string().into();
    fs::write(&list, changed.to_string()).unwrap();
    assert_eq!(pc.window(no_job).reopen(), reopened(&[Claude], false));
    assert!(pc.running(TERMINAL).is_empty());
}

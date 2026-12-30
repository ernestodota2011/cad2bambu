//! Compila el instalador con otra identidad, otra clave de registro y carpetas temporales, y lo
//! instala, actualiza y desinstala de verdad. No toca la instalación, el PATH ni las apps de IA de
//! esta PC. Necesita Inno Setup 7 y el ejecutable compilado:
//! `cargo build -p cad2bambu; cargo test -p cad2bambu-setup --test windows_installer -- --ignored`
//! Con `CAD2BAMBU_0_1_0_EXE`, la actualización parte del ejecutable publicado en vez del actual.
#![cfg(windows)]

use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::thread::sleep;
use std::time::{Duration, Instant};

const SCRIPT: &str = include_str!("../../../installer/cad2bambu.iss");
/// El guion con el que se publicó la 0.1.0, para probar la actualización desde ella.
const SCRIPT_0_1_0: &str = include_str!("fixtures/cad2bambu-0.1.0.iss");
const RUN_LIMIT: Duration = Duration::from_secs(90);
const SILENT: [&str; 4] = ["/VERYSILENT", "/NORESTART", "/LANG=es", "/CURRENTUSER"];
/// Los códigos que documenta el manual para quien instala en modo silencioso.
const STOPPED_BEFORE_CHANGES: i32 = 1;
const CLIENTS_NOT_INSTALLED: i32 = 20;

/// Hace de cad2bambu.exe: apunta con qué lo llamaron y contesta lo que diga `<subcomando>.txt`,
/// con el código en la primera línea y el error en las demás.
const DOUBLE: &str = r#"
fn main() {
    let dir = std::path::PathBuf::from(std::env::var_os("CAD2BAMBU_DOUBLE").unwrap());
    let args: Vec<String> = std::env::args().skip(1).collect();
    let calls = dir.join("calls.txt");
    let before = std::fs::read_to_string(&calls).unwrap_or_default();
    std::fs::write(&calls, before + &args.join(" ") + "\n").unwrap();
    let answer = std::fs::read_to_string(dir.join(args[0].clone() + ".txt")).unwrap_or_default();
    let (code, error) = answer.split_once('\n').unwrap_or((&answer, ""));
    eprint!("{error}");
    std::process::exit(code.parse().unwrap_or(0));
}
"#;

struct Trial {
    dir: tempfile::TempDir,
    id: String,
}

impl Trial {
    fn new() -> Self {
        let dir = tempfile::Builder::new()
            .prefix("cad2bambu-prueba-")
            .tempdir()
            .unwrap();
        for folder in ["installer", "dist", "orca", "home", "double"] {
            fs::create_dir(dir.path().join(folder)).unwrap();
        }
        for file in [
            "LICENSE",
            "THIRD_PARTY_NOTICES.md",
            "dist/THIRD_PARTY_LICENSES.txt",
            "uv.exe",
            "orca/orca-slicer.exe",
            "orca/vcruntime140.dll",
            "orca/LICENSE.txt",
        ] {
            fs::write(dir.path().join(file), file).unwrap();
        }
        let id = dir.path().file_name().unwrap().to_str().unwrap().to_owned();
        Self { dir, id }
    }

    fn path(&self, relative: &str) -> PathBuf {
        self.dir.path().join(relative)
    }

    fn app(&self) -> String {
        self.path("app").to_str().unwrap().to_owned()
    }

    fn registry_key(&self) -> String {
        format!(r"HKCU\Software\{}", self.id)
    }

    /// Falla antes de compilar si el guion pudiera tocar la instalación o el entorno reales.
    fn compile(&self, script: &str, exe: &Path, name: &str) -> PathBuf {
        for isolated in ["AppId={#IdApp}", "AppName={#MyAppName}", "#ifndef IdApp"] {
            assert!(script.contains(isolated), "{isolated}");
        }
        assert!(!script.contains("'Environment'"));
        for line in script.lines().filter(|line| line.starts_with("Root:")) {
            assert!(line.contains("{#ClaveEntorno}"), "{line}");
        }
        fs::write(self.path("installer/cad2bambu.iss"), script).unwrap();
        fs::copy(exe, self.path("dist/cad2bambu.exe")).unwrap();
        let iscc = std::env::var_os("CAD2BAMBU_ISCC").map_or_else(
            || {
                let programs = std::env::var_os("LOCALAPPDATA").unwrap();
                Path::new(&programs).join(r"Programs\Inno Setup 7\ISCC.exe")
            },
            PathBuf::from,
        );
        let out = Command::new(iscc)
            .arg("/Q")
            .arg(format!("/O{}", self.dir.path().display()))
            .arg(format!("/F{name}"))
            .arg("/DCompresion=none")
            .arg(format!("/DIdApp={}", self.id))
            .arg(format!("/DMyAppName={}", self.id))
            .arg(format!(r"/DClaveEntorno=Software\{}", self.id))
            .arg(format!("/DOrcaDir={}", self.path("orca").display()))
            .arg(format!("/DUvExe={}", self.path("uv.exe").display()))
            .arg(self.path("installer/cad2bambu.iss"))
            .output()
            .unwrap();
        assert!(out.status.success(), "{}", text(&out));
        self.path(&format!("{name}.exe"))
    }

    fn compile_current(&self) -> PathBuf {
        self.compile(SCRIPT, &built_exe(), "actual")
    }

    fn compile_with_double(&self) -> PathBuf {
        assert!(!SCRIPT.contains("winget"), "instalaría apps en esta PC");
        let source = self.path("double/main.rs");
        let exe = self.path("double/double.exe");
        fs::write(&source, DOUBLE).unwrap();
        let out = Command::new("rustc")
            .args(["--edition=2024", "-o"])
            .args([&exe, &source])
            .output()
            .unwrap();
        assert!(out.status.success(), "{}", text(&out));
        self.compile(SCRIPT, &exe, "doble")
    }

    fn double_answers(&self, subcommand: &str, code: i32, error: &str) {
        let file = self.path("double").join(format!("{subcommand}.txt"));
        fs::write(file, format!("{code}\n{error}")).unwrap();
    }

    /// Las llamadas que recibió el doble desde la última vez.
    fn double_calls(&self) -> Vec<String> {
        let file = self.path("double/calls.txt");
        let calls = fs::read_to_string(&file).unwrap_or_default();
        let _ = fs::remove_file(file);
        calls.lines().map(str::to_owned).collect()
    }

    /// Las apps de IA, cad y los temporales del proceso quedan dentro de `home`.
    fn command(&self, exe: &Path) -> Command {
        let home = self.path("home");
        let mut command = Command::new(exe);
        for variable in [
            "USERPROFILE",
            "APPDATA",
            "LOCALAPPDATA",
            "XDG_STATE_HOME",
            "TEMP",
            "TMP",
        ] {
            command.env(variable, &home);
        }
        command
            .env("CAD2BAMBU_DOUBLE", self.path("double"))
            .env_remove("CAD2BAMBU_CAD_EXE")
            .env_remove("CAD2BAMBU_LANG")
            .stdin(Stdio::null());
        command
    }

    /// Sin /SUPPRESSMSGBOXES: si algo pregunta en modo silencioso, vence el plazo.
    fn run(&self, exe: &Path, args: &[&str]) -> (i32, String) {
        let log = self.path("registro.txt");
        let _ = fs::remove_file(&log);
        let mut child = self
            .command(exe)
            .args(SILENT)
            .args(args)
            .arg(format!("/LOG={}", log.display()))
            .spawn()
            .unwrap();
        let code = wait(&mut child);
        (code, fs::read_to_string(log).unwrap_or_default())
    }

    fn install(&self, installer: &Path, tasks: &str) -> (i32, String) {
        let dir = format!("/DIR={}", self.app());
        self.run(installer, &[&dir, &format!("/TASKS={tasks}")])
    }

    fn uninstall(&self) -> (i32, String) {
        let result = self.run(&self.path("app/unins000.exe"), &[]);
        let start = Instant::now();
        while result.0 == 0 && self.path("app").exists() && start.elapsed() < RUN_LIMIT / 9 {
            sleep(Duration::from_millis(100));
        }
        result
    }

    fn set_value(&self, name: &str, kind: &str, data: &str) {
        let out = Command::new("reg")
            .args(["add", &self.registry_key(), "/f", "/v", name])
            .args(["/t", kind, "/d", data])
            .output()
            .unwrap();
        assert!(out.status.success(), "{}", text(&out));
    }

    /// Tipo y contenido, sin expandir.
    fn value(&self, name: &str) -> Option<String> {
        let out = Command::new("reg")
            .args(["query", &self.registry_key(), "/v", name])
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&out.stdout).into_owned();
        let line = text.lines().find(|line| line.contains("REG_"))?;
        Some(line[line.find("REG_")?..].replacen("    ", " ", 1))
    }

    fn values(&self) -> [Option<String>; 4] {
        ["Path", "CAD_TELEMETRY", "CAD_UPDATE_CHECK", "DO_NOT_TRACK"].map(|name| self.value(name))
    }

    /// Cada archivo de la app con su contenido, para comprobar que no cambió nada.
    fn installed_files(&self) -> Vec<(PathBuf, Vec<u8>)> {
        let mut folders = vec![self.path("app")];
        let mut files = Vec::new();
        while let Some(folder) = folders.pop() {
            for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
                if entry.path().is_dir() {
                    folders.push(entry.path());
                } else {
                    files.push((entry.path(), fs::read(entry.path()).unwrap_or_default()));
                }
            }
        }
        files.sort();
        files
    }
}

impl Drop for Trial {
    fn drop(&mut self) {
        let uninstall = format!(
            r"HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall\{}_is1",
            self.id
        );
        for key in [self.registry_key(), uninstall] {
            let _ = Command::new("reg").args(["delete", &key, "/f"]).output();
        }
    }
}

fn text(out: &Output) -> String {
    [&out.stdout, &out.stderr]
        .map(|bytes| String::from_utf8_lossy(bytes).into_owned())
        .concat()
}

fn wait(child: &mut Child) -> i32 {
    let start = Instant::now();
    while start.elapsed() < RUN_LIMIT {
        if let Some(status) = child.try_wait().unwrap() {
            return status.code().unwrap();
        }
        sleep(Duration::from_millis(50));
    }
    let pid = child.id().to_string();
    let _ = Command::new("taskkill")
        .args(["/T", "/F", "/PID", &pid])
        .output();
    panic!("se quedó esperando a una persona");
}

/// El ejecutable de este mismo perfil de compilación, que está en una carpeta por encima.
fn built_exe() -> PathBuf {
    let test = std::env::current_exe().unwrap();
    test.ancestors()
        .skip(1)
        .map(|folder| folder.join("cad2bambu.exe"))
        .find(|exe| exe.is_file())
        .expect("ejecuta antes: cargo build -p cad2bambu")
}

fn expandable(path: &str) -> Option<String> {
    Some(format!("REG_EXPAND_SZ {path}"))
}

fn text_value(value: &str) -> Option<String> {
    Some(format!("REG_SZ {value}"))
}

const THEIRS: &str = r"C:\Uno;%USERPROFILE%\Dos";

#[test]
#[ignore = "instala de verdad en carpetas temporales; necesita Inno Setup 7"]
fn the_path_comes_back_exactly_as_it_was() {
    let pc = Trial::new();
    let installer = pc.compile_current();
    let app = pc.app();

    pc.set_value("Path", "REG_EXPAND_SZ", THEIRS);
    for time in ["instalar", "reinstalar"] {
        assert_eq!(pc.install(&installer, "add_to_path").0, 0, "{time}");
        let zero = text_value("0");
        assert_eq!(
            pc.values(),
            [
                expandable(&format!("{THEIRS};{app}")),
                zero.clone(),
                zero,
                text_value("1")
            ],
            "{time}"
        );
        assert!(pc.path("app/config.json").is_file());
    }
    assert_eq!(pc.uninstall().0, 0);
    assert_eq!(pc.values(), [expandable(THEIRS), None, None, None]);
    assert!(!pc.path("app").exists());

    for (before, after) in [
        (format!(r"C:\Uno;{app};C:\Dos"), Some(r"C:\Uno;C:\Dos")),
        (format!(r"C:\Uno;C:\Dos;{app}\"), Some(r"C:\Uno;C:\Dos")),
        (format!(r"{app};C:\Uno"), Some(r"C:\Uno")),
        (app.clone(), None),
        (r"C:\Uno;;C:\Dos;".into(), Some(r"C:\Uno;;C:\Dos;")),
    ] {
        pc.set_value("Path", "REG_EXPAND_SZ", &before);
        let had_it = before.contains(&app);
        let tasks = if had_it { "add_to_path" } else { "" };
        assert_eq!(pc.install(&installer, tasks).0, 0);
        assert_eq!(pc.value("Path"), expandable(&before));
        assert_eq!(pc.uninstall().0, 0);
        assert_eq!(pc.value("Path"), after.and_then(expandable), "{before}");
    }
}

#[test]
#[ignore = "instala de verdad en carpetas temporales; necesita Inno Setup 7"]
fn what_the_person_already_had_is_neither_changed_nor_deleted() {
    let pc = Trial::new();
    let installer = pc.compile_current();
    pc.set_value("Path", "REG_BINARY", "0102");
    for name in ["CAD_TELEMETRY", "CAD_UPDATE_CHECK", "DO_NOT_TRACK"] {
        pc.set_value(name, "REG_SZ", "suya");
    }
    let before = pc.values();

    let (code, log) = pc.install(&installer, "add_to_path");
    assert_eq!(code, 0);
    assert_eq!(pc.values(), before);
    assert!(log.contains("No se pudo cambiar el PATH"), "{log}");
    assert_eq!(pc.uninstall().0, 0);
    assert_eq!(pc.values(), before);
}

#[test]
#[ignore = "instala de verdad en carpetas temporales; necesita Inno Setup 7"]
fn updating_from_0_1_0_and_uninstalling_leaves_nothing_behind() {
    let pc = Trial::new();
    let isolated = SCRIPT_0_1_0
        .replace("#define MyAppName \"cad2bambu\"", "#ifndef IdApp\n#endif")
        .replace(
            "AppId={{8D6B5A3C-4B3D-4F55-9D5E-8B59B4E2A711}",
            "AppId={#IdApp}",
        );
    let published = std::env::var_os("CAD2BAMBU_0_1_0_EXE").map_or_else(built_exe, PathBuf::from);
    let old = pc.compile(&isolated, &published, "anterior");
    let new = pc.compile_current();

    pc.set_value("Path", "REG_EXPAND_SZ", THEIRS);
    assert_eq!(pc.install(&old, "add_to_path").0, 0);
    let after_old = pc.values();
    let config = pc.path("app/config.json");
    fs::write(&config, "{\n  \"language\": \"en\",\n  \"suyo\": 1\n}\n").unwrap();
    let theirs = fs::read(&config).unwrap();

    // Como la lanzaría un gestor de programas: sin idioma ni tareas, que se recuerdan.
    let dir = format!("/DIR={}", pc.app());
    let mut child = pc
        .command(&new)
        .args(["/VERYSILENT", "/NORESTART", &dir])
        .spawn()
        .unwrap();
    assert_eq!(wait(&mut child), 0);
    assert_eq!(pc.values(), after_old);
    assert_eq!(fs::read(&config).unwrap(), theirs);
    let installed = fs::read(pc.path("app/cad2bambu.exe")).unwrap();
    assert!(installed == fs::read(built_exe()).unwrap());

    assert_eq!(pc.uninstall().0, 0);
    assert_eq!(pc.values(), [expandable(THEIRS), None, None, None]);
    assert!(!pc.path("app").exists());
}

#[test]
#[ignore = "instala de verdad en carpetas temporales; necesita Inno Setup 7"]
fn a_running_job_stops_the_update_and_the_uninstall_before_any_change() {
    let pc = Trial::new();
    let installer = pc.compile_current();
    pc.set_value("Path", "REG_EXPAND_SZ", THEIRS);
    assert_eq!(pc.install(&installer, "add_to_path").0, 0);
    fs::write(pc.path("app/LICENSE"), "de la versión instalada").unwrap();
    let (files, values) = (pc.installed_files(), pc.values());

    let state = pc.path("home/cad2bambu");
    fs::create_dir(&state).unwrap();
    fs::write(state.join("cad-server.owned"), "").unwrap();
    let users = File::create(state.join("cad-server.users")).unwrap();
    users.lock_shared().unwrap();
    let (code, log) = pc.install(&installer, "add_to_path");
    assert_eq!(code, STOPPED_BEFORE_CHANGES);
    assert!(
        log.contains("Hay un trabajo de cad2bambu en curso"),
        "{log}"
    );
    let (code, log) = pc.uninstall();
    assert_ne!(code, 0);
    assert!(
        log.contains("Hay un trabajo de cad2bambu en curso"),
        "{log}"
    );
    assert!(pc.installed_files() == files);
    assert_eq!(pc.values(), values);

    drop(users);
    fs::remove_file(state.join("cad-server.owned")).unwrap();
    assert_eq!(pc.install(&installer, "add_to_path").0, 0);
    assert!(pc.installed_files() != files);
    assert_eq!(pc.uninstall().0, 0);
    assert!(!pc.path("app").exists());
}

#[test]
#[ignore = "instala de verdad en carpetas temporales; necesita Inno Setup 7"]
fn an_open_program_stops_the_update_or_the_uninstall_before_any_change() {
    let pc = Trial::new();
    let installer = pc.compile_current();
    assert_eq!(pc.install(&installer, "").0, 0);
    let values = pc.values();

    // El Python con el que uv ejecuta el servidor de cad vive fuera de su entorno.
    let python = pc.path(r"app\tools\cad\.uv-python\cpython-3.14\python.exe");
    fs::create_dir_all(python.parent().unwrap()).unwrap();
    fs::copy(r"C:\Windows\System32\PING.EXE", &python).unwrap();
    let files = pc.installed_files();
    let mut server = pc
        .command(&python)
        .args(["-n", "300", "127.0.0.1"])
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let (uninstalled, log) = pc.uninstall();
    server.kill().unwrap();
    server.wait().unwrap();
    assert_ne!(uninstalled, 0);
    assert!(log.contains("cad2bambu está abierto"), "{log}");
    assert!(pc.installed_files() == files);

    let mut mcp = pc
        .command(&pc.path("app/cad2bambu.exe"))
        .arg("mcp")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let (updated, log) = pc.install(&installer, "");
    mcp.kill().unwrap();
    mcp.wait().unwrap();
    assert_eq!(updated, STOPPED_BEFORE_CHANGES);
    assert!(log.contains("cad2bambu está abierto"), "{log}");
    assert!(pc.installed_files() == files);
    assert_eq!(pc.values(), values);

    assert_eq!(pc.uninstall().0, 0);
    assert!(!pc.path("app").exists());
}

#[test]
#[ignore = "instala de verdad en carpetas temporales; necesita Inno Setup 7"]
fn an_unchecked_server_stops_a_silent_change_and_leaves_the_reason() {
    let pc = Trial::new();
    let installer = pc.compile_with_double();
    assert_eq!(pc.install(&installer, "").0, 0);
    let files = pc.installed_files();

    for (error, reason) in [
        ("cad no respondió", "cad no respondió"),
        ("", "terminó con el código 1"),
    ] {
        pc.double_answers("stop-cad-server", 1, error);
        let (code, log) = pc.install(&installer, "");
        assert_eq!(code, STOPPED_BEFORE_CHANGES);
        assert!(log.contains(reason), "{log}");
        let (code, log) = pc.uninstall();
        assert_ne!(code, 0);
        assert!(log.contains(reason), "{log}");
        assert!(pc.installed_files() == files);
    }

    pc.double_answers("stop-cad-server", 0, "");
    pc.double_answers("unregister-mcp", 7, "");
    let (code, log) = pc.uninstall();
    assert_eq!(code, 0);
    assert!(log.contains("terminó con el código 7"), "{log}");
}

#[test]
#[ignore = "instala de verdad en carpetas temporales; necesita Inno Setup 7"]
fn a_silent_install_asks_for_the_chosen_apps_and_says_if_one_is_missing() {
    let pc = Trial::new();
    let installer = pc.compile_with_double();
    let all = "client_claude_desktop,client_claude_cli,client_openai_desktop,client_codex_cli,client_antigravity_desktop,client_agy_cli";
    let all_names = "install-clients claude-desktop,claude-cli,chatgpt-desktop,codex-cli,antigravity-desktop,agy-cli";
    for (tasks, call, answer, code) in [
        (all, Some(all_names), 1, CLIENTS_NOT_INSTALLED),
        ("client_codex_cli", Some("install-clients codex-cli"), 0, 0),
        ("", None, 1, 0),
    ] {
        pc.double_answers("install-clients", answer, "");
        pc.double_calls();
        let (exit, log) = pc.install(&installer, tasks);
        assert_eq!(exit, code, "{log}");
        let calls = pc.double_calls();
        let about_apps: Vec<_> = calls.iter().filter(|c| c.contains("clients")).collect();
        assert_eq!(about_apps, call.iter().collect::<Vec<_>>());
    }
    assert_eq!(pc.uninstall().0, 0);
}

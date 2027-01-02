//! Compila el instalador con otra identidad, otra clave de registro y carpetas temporales, y lo
//! instala, actualiza y desinstala de verdad. No toca la instalación, el PATH ni las apps de IA de
//! esta PC. Necesita Inno Setup 7 y el ejecutable compilado:
//! `cargo build -p cad2bambu; cargo test -p cad2bambu-setup --test windows_installer -- --ignored`
//! Con `CAD2BAMBU_0_1_0_EXE`, la actualización parte del ejecutable publicado en vez del actual.
#![cfg(windows)]

use cad2bambu_core::update::INSTALLER_ARGS;
use std::fs::{self, File};
use std::io::Write;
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
/// con el código en la primera línea y el error en las demás. Sin argumentos hace de la ventana.
/// Si está `python-de-uv`, apunta también si puede leer lo que hay detrás de ese enlace.
const DOUBLE: &str = r#"
fn main() {
    let dir = std::path::PathBuf::from(std::env::var_os("CAD2BAMBU_DOUBLE").unwrap());
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() {
        args.push("panel".into());
    }
    let link = dir.join("python-de-uv");
    if std::fs::symlink_metadata(&link).is_ok() && std::fs::read_dir(&link).is_err() {
        args.push("(enlace bloqueado)".into());
    }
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
            "dist/cad2bambu-panel.exe",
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

    /// Como lo dejaban las versiones hasta la 0.2.2.
    fn add_orca_slicer(&self) {
        fs::create_dir(self.path("app/orca-slicer")).unwrap();
        for file in ["orca-slicer.exe", "LICENSE.txt"] {
            fs::write(self.path("app/orca-slicer").join(file), file).unwrap();
        }
    }

    fn path(&self, relative: &str) -> PathBuf {
        self.dir.path().join(relative)
    }

    fn app(&self) -> String {
        self.path("app").to_str().unwrap().to_owned()
    }

    fn shortcut(&self) -> PathBuf {
        self.path(r"home\AppData\Roaming\Microsoft\Windows\Start Menu\Programs")
            .join(format!("{}.lnk", self.id))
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
        // Se cambia al compilar, o solo cuenta al elegir una app de IA, que aquí no se hace.
        for line in script.lines().filter(|l| l.contains("{localappdata}")) {
            let isolated = ["#define DatosPanel", "Tasks: client_"];
            assert!(isolated.iter().any(|part| line.contains(part)), "{line}");
        }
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
            .arg(format!(
                "/DDatosPanel={}",
                self.path("datos-panel").display()
            ))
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
        self.compile_script_with_double(SCRIPT, "doble")
    }

    fn compile_script_with_double(&self, script: &str, name: &str) -> PathBuf {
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
        fs::copy(&exe, self.path("dist/cad2bambu-panel.exe")).unwrap();
        self.compile(script, &exe, name)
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

    /// Las llamadas hasta que se abre la ventana, que el instalador no espera.
    fn calls_until_the_window_opens(&self) -> Vec<String> {
        let start = Instant::now();
        while start.elapsed() < RUN_LIMIT / 9 {
            let calls = fs::read_to_string(self.path("double/calls.txt")).unwrap_or_default();
            if calls.lines().any(|call| call.starts_with("panel")) {
                return self.double_calls();
            }
            sleep(Duration::from_millis(50));
        }
        panic!("la ventana no volvió a abrirse");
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
        self.run_as(&SILENT, exe, args)
    }

    /// Como lo abre la ventana. Aquí nadie contesta a los avisos: cada uno se cierra con «Cancelar».
    fn update_from_the_window(&self, installer: &Path) -> (i32, String) {
        self.run_as(
            &INSTALLER_ARGS,
            installer,
            &["/LANG=es", "/SUPPRESSMSGBOXES"],
        )
    }

    fn run_as(&self, mode: &[&str], exe: &Path, args: &[&str]) -> (i32, String) {
        let log = self.path("registro.txt");
        let _ = fs::remove_file(&log);
        let mut child = self
            .command(exe)
            .args(mode)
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
        assert!(pc.path("home/cad2bambu/config.json").is_file());
        assert!(!pc.path("app/config.json").exists());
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
    let theirs = pc.path("app/bin/suyo.txt");
    fs::create_dir_all(theirs.parent().unwrap()).unwrap();
    fs::write(&theirs, "suyo").unwrap();

    let (code, log) = pc.install(&installer, "add_to_path");
    assert_eq!(code, 0);
    assert!(theirs.is_file());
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
    let shared = pc.path("home/cad2bambu/config.json");
    // El instalador de entonces llamó al programa de ahora, que ya guarda en el sitio nuevo.
    let _ = fs::remove_file(&shared);
    fs::write(&config, "{\n  \"language\": \"en\",\n  \"suyo\": 1\n}\n").unwrap();
    let theirs = fs::read(&config).unwrap();
    let under_way = pc.path("datos-panel/updates/state.json");
    for kept in [&under_way, &pc.path("datos-panel/EBWebView/Default/Cache")] {
        fs::create_dir_all(kept.parent().unwrap()).unwrap();
        fs::write(kept, "{}").unwrap();
    }

    // Como la lanzaría un gestor de programas: sin idioma ni tareas, que se recuerdan.
    let dir = format!("/DIR={}", pc.app());
    let update = || {
        let mut child = pc
            .command(&new)
            .args(["/VERYSILENT", "/NORESTART", &dir])
            .spawn()
            .unwrap();
        assert_eq!(wait(&mut child), 0);
    };
    update();
    assert_eq!(pc.values(), after_old);
    assert_eq!(fs::read(&config).unwrap(), theirs);
    assert!(!shared.exists());
    // Lo mismo cuando los ajustes ya están en su sitio nuevo.
    fs::create_dir_all(shared.parent().unwrap()).unwrap();
    fs::rename(&config, &shared).unwrap();
    update();
    assert_eq!(fs::read(&shared).unwrap(), theirs);
    assert!(!config.exists());
    let installed = fs::read(pc.path("app/cad2bambu.exe")).unwrap();
    assert!(installed == fs::read(built_exe()).unwrap());
    assert!(pc.path("app/cad2bambu-panel.exe").is_file());
    assert!(!pc.path("app/orca-slicer").exists());
    let shortcut = pc.shortcut();
    assert!(shortcut.is_file(), "{}", shortcut.display());
    assert!(under_way.is_file() && !pc.path("datos-panel/EBWebView").exists());
    let state = pc.path("home/cad2bambu");
    fs::create_dir_all(&state).unwrap();
    fs::write(state.join("pieces.json"), "[]").unwrap();
    let neighbour = pc.path("home/otro-programa");
    fs::create_dir(&neighbour).unwrap();
    for cut in ["app/is-ABCDE.tmp", "app/bin/is-FGHIJ.tmp"] {
        fs::write(pc.path(cut), "a medias").unwrap();
    }

    assert_eq!(pc.uninstall().0, 0);
    assert!(!state.exists() && neighbour.is_dir());
    assert_eq!(pc.values(), [expandable(THEIRS), None, None, None]);
    assert!(!pc.path("app").exists() && !pc.path("datos-panel").exists());
    assert!(!shortcut.exists());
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
    fs::create_dir_all(&state).unwrap();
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

#[test]
#[ignore = "instala de verdad en carpetas temporales; necesita Inno Setup 7"]
fn a_silent_update_does_not_install_the_ai_apps_again() {
    let pc = Trial::new();
    let installer = pc.compile_with_double();
    assert_eq!(pc.install(&installer, "client_codex_cli").0, 0);
    let chosen = "install-clients codex-cli".to_owned();
    assert!(pc.double_calls().contains(&chosen));

    let dir = format!("/DIR={}", pc.app());
    for time in ["primera", "segunda"] {
        assert_eq!(pc.run(&installer, &[&dir]).0, 0);
        let calls = pc.double_calls();
        assert!(
            !calls.iter().any(|call| call.contains("clients")),
            "{time}: {calls:?}"
        );
        assert!(
            calls.iter().any(|call| call == "refresh-skill"),
            "{time}: {calls:?}"
        );
    }
}

#[test]
#[ignore = "instala de verdad en carpetas temporales; necesita Inno Setup 7"]
fn an_update_from_the_window_changes_everything_or_nothing_and_opens_it_again() {
    let pc = Trial::new();
    let installer = pc.compile_with_double();
    assert_eq!(pc.install(&installer, "client_codex_cli").0, 0);
    fs::write(pc.path("app/config.json"), "{\"suyo\": 1}").unwrap();
    fs::write(pc.path("app/bin/uv.exe"), "versión anterior").unwrap();
    pc.add_orca_slicer();
    pc.double_calls();
    let files = pc.installed_files();

    pc.double_answers("stop-cad-server", 3, "");
    let (code, log) = pc.update_from_the_window(&installer);
    assert_eq!(code, STOPPED_BEFORE_CHANGES);
    assert!(
        log.contains("Hay un trabajo de cad2bambu en curso"),
        "{log}"
    );
    pc.calls_until_the_window_opens();
    assert!(pc.installed_files() == files);
    pc.double_answers("stop-cad-server", 0, "");

    // El segundo solo se nota al apartar la carpeta, con otros programas ya apartados.
    for open in ["app/cad2bambu.exe", "app/orca-slicer/LICENSE.txt"] {
        let held = File::open(pc.path(open)).unwrap();
        let (code, log) = pc.update_from_the_window(&installer);
        assert_eq!(code, STOPPED_BEFORE_CHANGES, "{open}");
        assert!(log.contains("cad2bambu está abierto"), "{log}");
        pc.calls_until_the_window_opens();
        assert!(pc.installed_files() == files, "{open}");
        drop(held);
    }

    let (code, log) = pc.update_from_the_window(&installer);
    assert_eq!(code, 0, "{log}");
    let calls = pc.calls_until_the_window_opens();
    assert!(
        !calls.iter().any(|call| call.contains("clients")),
        "{calls:?}"
    );
    assert!(
        calls.iter().any(|call| call == "refresh-skill"),
        "{calls:?}"
    );
    assert_eq!(fs::read(pc.path("app/bin/uv.exe")).unwrap(), b"uv.exe");
    assert_eq!(
        fs::read(pc.path("app/config.json")).unwrap(),
        b"{\"suyo\": 1}"
    );
    for gone in ["orca-slicer", "previous", "replaced"] {
        assert!(!pc.path("app").join(gone).exists(), "{gone}");
    }
    assert_eq!(pc.uninstall().0, 0);
    assert!(!pc.path("app").exists());
}

#[test]
#[ignore = "instala de verdad en carpetas temporales; necesita Inno Setup 7"]
fn an_update_that_fails_halfway_leaves_the_previous_version_working() {
    let pc = Trial::new();
    let installer = pc.compile_with_double();
    assert_eq!(pc.install(&installer, "").0, 0);
    // Se copia después de los dos primeros programas, y una carpeta con ese nombre no deja.
    let obstacle = pc.path("app/THIRD_PARTY_NOTICES.md");
    fs::remove_file(&obstacle).unwrap();
    fs::create_dir(&obstacle).unwrap();
    fs::write(obstacle.join("algo.txt"), "").unwrap();
    pc.add_orca_slicer();
    for old in [
        "app/cad2bambu.exe",
        "app/cad2bambu-panel.exe",
        "app/bin/uv.exe",
    ] {
        // Un programa sigue funcionando con algo añadido al final.
        let mut file = File::options().append(true).open(pc.path(old)).unwrap();
        file.write_all("versión anterior".as_bytes()).unwrap();
    }
    pc.double_calls();
    let without_uninstaller = || {
        let mut files = pc.installed_files();
        files
            .retain(|(path, _)| !path.ends_with("unins000.exe") && !path.ends_with("unins000.dat"));
        files
    };
    let files = without_uninstaller();

    let (code, log) = pc.update_from_the_window(&installer);
    assert_ne!(code, 0);
    assert_ne!(code, STOPPED_BEFORE_CHANGES, "{log}");
    pc.calls_until_the_window_opens();
    assert!(without_uninstaller() == files);

    // Como si la PC se hubiera apagado con la versión anterior apartada.
    fs::create_dir(pc.path("app/previous")).unwrap();
    fs::rename(pc.path("app/bin"), pc.path("app/previous/bin")).unwrap();
    let (code, _) = pc.update_from_the_window(&installer);
    assert_ne!(code, 0);
    pc.calls_until_the_window_opens();
    assert!(without_uninstaller() == files);

    fs::remove_dir_all(&obstacle).unwrap();
    assert_eq!(pc.update_from_the_window(&installer).0, 0);
    pc.calls_until_the_window_opens();
    assert_eq!(fs::read(pc.path("app/bin/uv.exe")).unwrap(), b"uv.exe");
    assert_eq!(pc.uninstall().0, 0);
    assert!(!pc.path("app").exists());
}

/// Matar el instalador es lo único que no le deja devolver la versión anterior.
#[test]
#[ignore = "instala de verdad en carpetas temporales; necesita Inno Setup 7"]
fn an_update_killed_before_copying_anything_still_leaves_a_window_to_open() {
    let pc = Trial::new();
    // Con programas tan pequeños, ese instante no dura lo bastante para acertarle.
    let step = "if CurStep <> ssPostInstall then";
    assert_eq!(SCRIPT.matches(step).count(), 1);
    let pause = format!("if CurStep = ssInstall then Sleep(20000);\n  {step}");
    let slow = pc.compile_script_with_double(&SCRIPT.replace(step, &pause), "lento");
    let installer = pc.compile_with_double();
    assert_eq!(pc.install(&installer, "").0, 0);
    let programs = ["app/cad2bambu.exe", "app/cad2bambu-panel.exe"];
    for old in programs {
        let mut file = File::options().append(true).open(pc.path(old)).unwrap();
        file.write_all("versión anterior".as_bytes()).unwrap();
    }
    let before = programs.map(|program| fs::read(pc.path(program)).unwrap());
    // Lo último que aparta.
    pc.add_orca_slicer();

    let mut child = pc
        .command(&slow)
        .args(INSTALLER_ARGS)
        .args(["/LANG=es", "/SUPPRESSMSGBOXES"])
        .spawn()
        .unwrap();
    let start = Instant::now();
    while !pc.path("app/previous/orca-slicer").exists() {
        assert!(start.elapsed() < RUN_LIMIT, "no apartó la versión anterior");
        sleep(Duration::from_millis(1));
    }
    let out = Command::new("taskkill")
        .args(["/T", "/F", "/PID", &child.id().to_string()])
        .output()
        .unwrap();
    // El de fuera se cierra solo en cuanto muere el de dentro, a veces antes de que le toque.
    let is_gone = child.try_wait().unwrap().is_some();
    assert!(out.status.success() || is_gone, "{}", text(&out));
    child.wait().unwrap();
    assert!(
        !pc.path("app/bin/uv.exe").exists(),
        "ya había empezado a copiar"
    );

    for (program, content) in programs.iter().zip(&before) {
        assert!(
            fs::read(pc.path(program)).is_ok_and(|now| now == *content),
            "{program}"
        );
    }
    assert!(pc.path("app/previous").is_dir());

    assert_eq!(pc.update_from_the_window(&installer).0, 0);
    pc.calls_until_the_window_opens();
    assert!(!pc.path("app/previous").exists());
    assert!(!pc.path("app/orca-slicer").exists());
    assert_eq!(pc.uninstall().0, 0);
    assert!(!pc.path("app").exists());
}

/// uv llega a su Python por un enlace de carpeta que crea la persona, sin permisos de administrador.
#[test]
#[ignore = "instala de verdad en carpetas temporales; necesita Inno Setup 7"]
fn what_the_installer_opens_can_follow_the_links_that_uv_creates() {
    let pc = Trial::new();
    let installer = pc.compile_with_double();
    fs::create_dir(pc.path("python-real")).unwrap();
    let out = Command::new("cmd")
        .args(["/D", "/C", "mklink", "/J"])
        .args([pc.path(r"double\python-de-uv"), pc.path("python-real")])
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", text(&out));

    assert_eq!(pc.install(&installer, "client_codex_cli").0, 0);
    let mut calls = pc.double_calls();
    assert_eq!(pc.update_from_the_window(&installer).0, 0);
    calls.extend(pc.calls_until_the_window_opens());
    assert_eq!(pc.uninstall().0, 0);
    calls.extend(pc.double_calls());
    for expected in ["language", "install-clients", "panel", "unregister-mcp"] {
        assert!(
            calls.iter().any(|call| call.starts_with(expected)),
            "{expected}: {calls:?}"
        );
    }
    let blocked: Vec<_> = calls.iter().filter(|c| c.contains("bloqueado")).collect();
    assert!(blocked.is_empty(), "{blocked:?}");
}

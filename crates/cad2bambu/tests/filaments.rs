use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use serde_json::{Value, json};
use tempfile::TempDir;

/// Copia del ejecutable con sus ajustes y sin toolchain: nada de la PC de pruebas se usa.
struct Installed {
    root: TempDir,
    exe: PathBuf,
}

impl Installed {
    fn new() -> Self {
        let root = TempDir::new().unwrap();
        let dir = root.path().join("Íñigo Peña");
        fs::create_dir(&dir).unwrap();
        let exe = dir.join("cad2bambu.exe");
        fs::copy(env!("CARGO_BIN_EXE_cad2bambu"), &exe).unwrap();
        let app = Self { root, exe };
        fs::create_dir_all(app.config().parent().unwrap()).unwrap();
        app
    }

    fn config(&self) -> PathBuf {
        ["estado", "cad2bambu", "config.json"]
            .iter()
            .fold(self.root.path().to_path_buf(), |at, name| at.join(name))
    }

    fn command(&self, language: &str, args: &[&str]) -> Command {
        let mut command = Command::new(&self.exe);
        command
            .args(args)
            .env("CAD2BAMBU_LANG", language)
            .env("CAD2BAMBU_CAD_EXE", self.root.path().join("no-existe.exe"))
            .env("XDG_STATE_HOME", self.root.path().join("estado"))
            .env("USERPROFILE", self.root.path())
            .env("APPDATA", self.root.path().join("Roaming"))
            .env("LOCALAPPDATA", self.root.path().join("Local"));
        command
    }

    fn run(&self, language: &str, args: &[&str]) -> Output {
        self.command(language, args).output().unwrap()
    }

    fn stdout(&self, language: &str, args: &[&str]) -> String {
        let out = self.run(language, args);
        assert!(out.status.success(), "{out:?}");
        text(out.stdout)
    }
}

fn text(bytes: Vec<u8>) -> String {
    String::from_utf8(bytes).expect("la salida redirigida es UTF-8")
}

fn read_json(path: &Path) -> Value {
    serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
}

#[test]
fn the_command_shows_the_value_and_where_it_comes_from_and_saves_a_new_one() {
    let app = Installed::new();
    let shown = app.stdout("es", &["filaments"]);
    assert!(
        shown.starts_with("Filamentos cargables: 8\nOrigen: valor por defecto"),
        "{shown}"
    );
    let shown = app.stdout("en", &["filaments"]);
    assert!(
        shown.starts_with("Loadable filaments: 8\nSource: the default"),
        "{shown}"
    );
    assert!(!app.config().exists(), "mostrar no escribe");

    fs::write(app.config(), "{\"language\":\"es\",\"otra\":\"año\"}").unwrap();
    for (language, saved, current, count) in [
        (
            "es",
            "Ajuste guardado en ",
            "Filamentos cargables: 12",
            "12",
        ),
        ("en", "Setting saved in ", "Loadable filaments: 4", "4"),
    ] {
        let shown = app.stdout(language, &["filaments", count]);
        assert!(shown.starts_with(saved), "{shown}");
        assert!(shown.contains(current), "{shown}");
        assert!(
            shown.contains(&app.config().display().to_string()),
            "{shown}"
        );
    }
    assert_eq!(
        read_json(&app.config()),
        json!({"language": "es", "otra": "año", "filament_slots": 4})
    );

    // Así guarda el instalador el idioma al actualizar.
    app.stdout("es", &["language", "en"]);
    assert_eq!(
        read_json(&app.config()),
        json!({"language": "en", "otra": "año", "filament_slots": 4})
    );
}

#[test]
fn an_unusable_saved_value_is_reported_and_does_not_stop_the_command() {
    let app = Installed::new();
    fs::write(app.config(), "{\"filament_slots\": 25}").unwrap();
    for (language, warning, shown) in [
        (
            "es",
            "Se ignora \"filament_slots\": 25",
            "Filamentos cargables: 8",
        ),
        (
            "en",
            "Ignoring \"filament_slots\": 25",
            "Loadable filaments: 8",
        ),
    ] {
        let out = app.run(language, &["filaments"]);
        assert!(out.status.success(), "{out:?}");
        assert!(text(out.stderr).contains(warning));
        assert!(text(out.stdout).starts_with(shown));
    }
    let out = app.run("es", &["filaments", "21"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(text(out.stderr).starts_with("Cantidad de filamentos no válida: '21'."));
    assert_eq!(fs::read(app.config()).unwrap(), b"{\"filament_slots\": 25}");
}

#[test]
fn convert_rejects_twenty_one_colors_before_looking_for_the_programs() {
    let app = Installed::new();
    let colors = vec!["#4A6FA5"; 21].join(",");
    for (language, message) in [
        ("es", "Pediste 21 colores"),
        ("en", "You asked for 21 colors"),
    ] {
        let out = app.run(
            language,
            &[
                "convert", "--input", "no.3mf", "--out", "salida", "--colors", &colors,
            ],
        );
        assert_eq!(out.status.code(), Some(1));
        let error = text(out.stderr);
        assert!(error.contains(message), "{error}");
    }
}

/// Una llamada a una herramienta por el servidor de verdad, abierto solo para ella.
fn call(app: &Installed, tool: &str, arguments: Value) -> Value {
    let mut server = app
        .command("es", &["mcp", "--no-notify"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut stdin = server.stdin.take().unwrap();
    for message in [
        json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": {"name": "prueba", "version": "1"},
        }}),
        json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
        json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {
            "name": tool,
            "arguments": arguments,
        }}),
    ] {
        writeln!(stdin, "{message}").unwrap();
    }
    let reply = BufReader::new(server.stdout.take().unwrap())
        .lines()
        .map(|line| serde_json::from_str::<Value>(&line.unwrap()).unwrap())
        .find(|message| message["id"] == 2)
        .expect("el servidor responde a la llamada");
    drop(stdin);
    server.wait().unwrap();
    reply["result"].clone()
}

fn answer(result: &Value) -> &str {
    result["content"][0]["text"].as_str().unwrap()
}

/// Devuelve el texto del error de `design_and_convert_p2s`.
fn design(app: &Installed, out_dir: &Path, colors: Value, loadable: Option<usize>) -> String {
    let mut arguments = json!({
        "script_code": "print('no debe correr')",
        "output_dir": out_dir,
        "job_name": "pieza",
        "expected_size_mm": [40, 31, 48],
        "expected_bodies": 1,
        "expected_fits": [],
        "filament_colors": colors,
    });
    if let Some(count) = loadable {
        arguments["loadable_filaments"] = json!(count);
    }
    let result = call(app, "design_and_convert_p2s", arguments);
    assert_eq!(result["isError"], true, "{result}");
    assert!(!out_dir.exists(), "ni el script se llegó a escribir");
    answer(&result).to_string()
}

#[test]
fn a_tested_fit_is_saved_and_listed_in_another_chat() {
    let app = Installed::new();
    let fits = app.config().with_file_name("fits.json");
    let waiting = json!({"known": [], "tests": [{
        "job_name": "rodamiento",
        "object": {"shape": "round", "diameter_mm": 22.0, "depth_mm": 7.0},
        "peg": false,
        "material": "Bambu PETG HF",
        "layer_height_mm": 0.2,
        "strength": "normal",
        "allowances_mm": [0.0, 0.1, 0.2, 0.3, 0.4],
    }]});
    fs::write(&fits, waiting.to_string()).unwrap();
    let pending = "- rodamiento: hueco para un objeto de Ø22 mm, en Bambu PETG HF, capas de 0.2 mm";
    let tested = "en Bambu PETG HF, capas de 0.2 mm: con 0.2 mm de holgura entra a mano, sin juego";
    let listed = || {
        let result = call(&app, "check_environment", json!({}));
        let text = answer(&result).to_string();
        (text.contains(pending), text.contains(tested))
    };
    assert_eq!(listed(), (true, false));

    let save = |name: &str| {
        let arguments = json!({"job_name": name, "number": 3, "feel": "slide"});
        call(&app, "save_fit_result", arguments)
    };
    assert_eq!(save("otra")["isError"], true);
    assert_eq!(
        read_json(&fits),
        waiting,
        "un nombre que no existe no cambia nada"
    );
    let saved = save("rodamiento");
    assert!(answer(&saved).contains(tested), "{saved}");
    assert_eq!(listed(), (false, true));
}

#[test]
fn design_and_convert_rejects_twenty_one_colors_before_writing_or_building_the_model() {
    let app = Installed::new();
    let out_dir = app.root.path().join("salida");
    let error = design(&app, &out_dir, json!(vec!["#4A6FA5"; 21]), None);
    assert!(error.contains("Pediste 21 colores"), "{error}");
}

#[test]
fn how_many_filaments_fit_is_asked_before_building_and_only_once() {
    let app = Installed::new();
    let out_dir = app.root.path().join("salida");
    let two = json!(["#4A6FA5", "#D9822B"]);
    let error = design(&app, &out_dir, two.clone(), None);
    assert!(error.contains("Pregúntale cuántos AMS tiene"), "{error}");
    assert!(!app.config().exists(), "sin respuesta no se guarda nada");

    // Ya contestado, lo siguiente que falta en esta copia son los programas.
    for loadable in [Some(4), None] {
        let error = design(&app, &out_dir, two.clone(), loadable);
        assert!(error.starts_with("Toolchain incompleto"), "{error}");
        assert_eq!(read_json(&app.config()), json!({"filament_slots": 4}));
    }
}

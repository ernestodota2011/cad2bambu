use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde_json::{Value, json};
use tempfile::TempDir;

/// Copia del ejecutable en su propia carpeta y con sus propios ajustes.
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

    fn run(&self, variable: Option<&str>, args: &[&str]) -> Output {
        let mut command = Command::new(&self.exe);
        command
            .args(args)
            .env_remove("CAD2BAMBU_LANG")
            .env("XDG_STATE_HOME", self.root.path().join("estado"))
            .env("USERPROFILE", self.root.path())
            .env("APPDATA", self.root.path().join("Roaming"))
            .env("LOCALAPPDATA", self.root.path().join("Local"));
        if let Some(variable) = variable {
            command.env("CAD2BAMBU_LANG", variable);
        }
        command.output().unwrap()
    }

    fn stdout(&self, variable: Option<&str>, args: &[&str]) -> String {
        let out = self.run(variable, args);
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
fn the_variable_wins_over_the_saved_language_and_windows_comes_last() {
    let app = Installed::new();
    let windows = app.stdout(None, &["language"]);
    assert!(!windows.contains("config.json") && !windows.contains("CAD2BAMBU_LANG"));

    for (saved, title, variable, other_title) in [
        (
            "es",
            "Idioma actual: español (es)",
            "en",
            "Current language: English (en)",
        ),
        (
            "en",
            "Current language: English (en)",
            "es",
            "Idioma actual: español (es)",
        ),
    ] {
        fs::write(app.config(), format!("{{\"language\":\"{saved}\"}}")).unwrap();
        let shown = app.stdout(None, &["language"]);
        assert!(shown.starts_with(title), "{shown}");
        assert!(
            shown.contains(&app.config().display().to_string()),
            "{shown}"
        );
        let shown = app.stdout(Some(variable), &["language"]);
        assert!(shown.starts_with(other_title), "{shown}");
        assert!(shown.contains("CAD2BAMBU_LANG"), "{shown}");
    }
}

#[test]
fn changing_the_language_keeps_the_rest_of_the_config() {
    let app = Installed::new();
    fs::write(
        app.config(),
        "\u{feff}{\"language\":\"en\",\"otra\":\"año\"}",
    )
    .unwrap();

    let shown = app.stdout(None, &["language", "es"]);
    assert!(shown.starts_with("Idioma guardado en "), "{shown}");
    assert_eq!(
        read_json(&app.config()),
        json!({"language": "es", "otra": "año"})
    );
    assert!(app.stdout(None, &["--help"]).contains("Muestra la versión"));

    let shown = app.stdout(None, &["language", "en"]);
    assert!(shown.starts_with("Language saved in "), "{shown}");
    assert_eq!(
        read_json(&app.config()),
        json!({"language": "en", "otra": "año"})
    );
    assert!(app.stdout(None, &["--help"]).contains("Shows the version"));
}

#[test]
fn the_settings_of_an_older_version_are_used_until_something_is_saved() {
    let app = Installed::new();
    let older = app.exe.with_file_name("config.json");
    let theirs = r#"{"language":"es","filament_slots":12,"otra":"año"}"#;
    fs::write(&older, theirs).unwrap();
    for (command, value) in [
        ("language", "Idioma actual: español (es)"),
        ("filaments", "Filamentos cargables: 12"),
    ] {
        let shown = app.stdout(None, &[command]);
        assert!(shown.starts_with(value), "{shown}");
        assert!(shown.contains(&older.display().to_string()), "{shown}");
    }
    assert!(!app.config().exists(), "mostrar no escribe");

    app.stdout(None, &["language", "en"]);
    assert_eq!(
        read_json(&app.config()),
        json!({"language": "en", "filament_slots": 12, "otra": "año"})
    );
    assert_eq!(fs::read_to_string(&older).unwrap(), theirs);
    let shown = app.stdout(None, &["language"]);
    assert!(
        shown.starts_with("Current language: English (en)"),
        "{shown}"
    );

    // Uno dañado no se da por vacío: al guardar encima se perdería lo demás.
    fs::remove_file(app.config()).unwrap();
    fs::write(&older, "{").unwrap();
    let out = app.run(Some("es"), &["filaments", "4"]);
    assert_eq!(out.status.code(), Some(1));
    let error = text(out.stderr);
    assert!(error.contains(&older.display().to_string()), "{error}");
    assert!(!app.config().exists());
}

#[test]
fn an_unusable_config_is_reported_and_does_not_stop_the_command() {
    let app = Installed::new();
    fs::write(app.config(), "{\"language\": ").unwrap();
    let out = app.run(None, &["--version"]);
    assert!(out.status.success());
    assert!(text(out.stdout).starts_with("cad2bambu "));
    let warning = text(out.stderr);
    assert!(
        warning.contains(&app.config().display().to_string()),
        "{warning}"
    );

    let out = app.run(Some("es"), &["language", "en"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(text(out.stderr).contains("No se pudo leer"));
    assert_eq!(fs::read(app.config()).unwrap(), b"{\"language\": ");
}

#[test]
fn stopping_the_server_with_nothing_running_lets_the_installer_continue() {
    let app = Installed::new();
    for (variable, message) in [
        ("es", "No hay un servidor de cad de cad2bambu encendido."),
        ("en", "No cad server started by cad2bambu is running."),
    ] {
        let shown = app.stdout(Some(variable), &["stop-cad-server"]);
        assert_eq!(shown.trim_end(), message);
    }
}

#[test]
fn a_running_job_keeps_the_server_and_tells_the_installer_to_wait() {
    let app = Installed::new();
    let state = app.root.path().join("estado").join("cad2bambu");
    fs::create_dir_all(&state).unwrap();
    let owned = state.join("cad-server.owned");
    fs::write(&owned, "4242").unwrap();
    let job = fs::File::create(state.join("cad-server.users")).unwrap();
    job.lock_shared().unwrap();

    let out = app.run(Some("es"), &["stop-cad-server"]);
    assert_eq!(out.status.code(), Some(3), "lo espera el instalador");
    let shown = text(out.stderr);
    assert!(
        shown.contains("Hay un trabajo de cad2bambu en curso"),
        "{shown}"
    );
    assert_eq!(fs::read(&owned).unwrap(), b"4242");
}

#[test]
fn unregistering_removes_this_copy_and_reports_what_it_could_not_check() {
    let app = Installed::new();
    let claude = app.root.path().join(".claude.json");
    let codex = app.root.path().join(".codex").join("config.toml");
    fs::create_dir(codex.parent().unwrap()).unwrap();
    for (variable, removed, unchanged, advice) in [
        (
            "es",
            "se quitó de 1 archivo(s)",
            "que quedó sin cambios: TOML",
            "\nSi ese archivo",
        ),
        (
            "en",
            "was removed from 1 file(s)",
            "left unchanged: invalid TOML",
            "\nIf that file",
        ),
    ] {
        let entry = json!({"command": app.exe, "args": ["mcp"]});
        let config = json!({"mcpServers": {"cad2bambu": entry, "otro": {}}});
        fs::write(&claude, config.to_string()).unwrap();
        fs::write(&codex, "[roto\n").unwrap();

        let out = app.run(Some(variable), &["unregister-mcp"]);
        assert_eq!(out.status.code(), Some(1));
        let (stdout, stderr) = (text(out.stdout), text(out.stderr));
        assert!(stdout.contains(removed), "{stdout}");
        assert!(stderr.contains(unchanged), "{stderr}");
        assert!(stderr.contains(advice), "{stderr}");
        assert_eq!(read_json(&claude), json!({"mcpServers": {"otro": {}}}));
        assert_eq!(fs::read(&codex).unwrap(), b"[roto\n");

        fs::remove_file(&codex).unwrap();
        let again = app.stdout(Some(variable), &["unregister-mcp"]);
        assert!(again.contains(" 0 "), "{again}");
    }
}

#[test]
fn registering_installs_the_skill_and_a_changed_one_is_reported_without_failing() {
    let app = Installed::new();
    let claude = app.root.path().join(".local").join("bin");
    fs::create_dir_all(&claude).unwrap();
    fs::write(claude.join("claude.exe"), "").unwrap();
    let folder: PathBuf = [".claude", "skills", "cad2bambu"].iter().collect();
    let folder = app.root.path().join(folder);
    let skill = folder.join("SKILL.md");

    for (variable, installed, not_updated, deleted, not_deleted) in [
        (
            "es",
            "Skill de cad2bambu instalada en ",
            "así que no se actualizó.",
            "Se borró la skill de cad2bambu de ",
            "así que no se borró.",
        ),
        (
            "en",
            "cad2bambu skill installed in ",
            "so it was not updated.",
            "The cad2bambu skill was deleted from ",
            "so it was not deleted.",
        ),
    ] {
        let shown = app.stdout(Some(variable), &["register-mcp"]);
        let line = format!("{installed}{}.", folder.display());
        assert!(shown.contains(&line), "{shown}");
        let shown = app.stdout(Some(variable), &["unregister-mcp"]);
        let line = format!("{deleted}{}.", folder.display());
        assert!(shown.contains(&line), "{shown}");
        assert!(!folder.exists());

        app.stdout(Some(variable), &["register-mcp"]);
        let mine = format!("{}\nMi regla.\n", fs::read_to_string(&skill).unwrap());
        fs::write(&skill, &mine).unwrap();
        let out = app.run(Some(variable), &["register-mcp"]);
        assert!(out.status.success());
        assert!(text(out.stderr).contains(not_updated));
        let out = app.run(Some(variable), &["unregister-mcp"]);
        assert_eq!(out.status.code(), Some(1));
        assert!(text(out.stderr).contains(not_deleted));
        assert_eq!(fs::read_to_string(&skill).unwrap(), mine);
        fs::remove_dir_all(&folder).unwrap();
    }
}

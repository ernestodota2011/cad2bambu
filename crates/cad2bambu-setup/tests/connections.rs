use cad2bambu_core::ErrorCode;
use cad2bambu_core::lang::{Language, use_in_this_thread};
use cad2bambu_setup::AgentClientKind::{self, *};
use cad2bambu_setup::connections::{
    AppConnection, AppFamily, ConnectionState, app_connections, connect_app, connection_data,
    disconnect_app,
};
use cad2bambu_setup::mcp_config::{McpRegistrationReport, McpTargetPaths, unregister_mcp};
use cad2bambu_setup::preflight::MockSystemProbe;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use tempfile::TempDir;

const CLAUDE_SKILL: &str = ".claude/skills/cad2bambu";
const SHARED_BY_LINK: [(&str, &str); 2] = [
    (".agents/skills", ".claude/skills"),
    (".claude/skills", ".agents/skills"),
];

/// Una PC simulada: las apps salen del `MockSystemProbe` y su configuración, de una carpeta temporal.
struct Pc {
    _dir: TempDir,
    home: PathBuf,
    probe: MockSystemProbe,
    exe: PathBuf,
    /// Otra copia. Su nombre no puede salir en ningún mensaje, porque lo lleva el archivo de la app.
    other_exe: PathBuf,
}

impl Pc {
    fn with(clients: &[AgentClientKind]) -> Self {
        let dir = TempDir::new().unwrap();
        let home = dir.path().join("Íñigo Peña");
        fs::create_dir(&home).unwrap();
        let (exe, other_exe) = (home.join("cad2bambu.exe"), home.join("s3cr3t.exe"));
        fs::write(&exe, "").unwrap();
        fs::write(&other_exe, "").unwrap();

        let mut probe = MockSystemProbe::healthy_windows_default(Path::new(r"C:\cad2bambu"));
        probe.remove_path_bin("claude");
        for (variable, folder) in [
            ("USERPROFILE", ""),
            ("APPDATA", r"AppData\Roaming"),
            ("LOCALAPPDATA", r"AppData\Local"),
        ] {
            probe.set_env(variable, &home.join(folder).to_string_lossy());
        }
        let mut pc = Self {
            _dir: dir,
            home,
            probe,
            exe,
            other_exe,
        };
        clients.iter().for_each(|client| pc.install(client));
        pc
    }

    fn install(&mut self, client: &AgentClientKind) {
        let local = self.home.join(r"AppData\Local");
        let packages = local.join("Packages");
        let app = self.home.join("app.exe");
        match client {
            ClaudeDesktop => self.probe.add_dir(&packages.join("Claude_x")),
            ClaudeCli => self.probe.add_path_bin("claude", app),
            OpenAiDesktop => self.probe.add_dir(&packages.join("OpenAI.Codex_x")),
            CodexCli => self.probe.add_path_bin("codex", app),
            AntigravityDesktop => self
                .probe
                .add_file_path(&local.join(r"Programs\Antigravity\Antigravity.exe"), "exe"),
            AgyCli => self.probe.add_path_bin("agy", app),
        }
        // Todo lo que se va a escribir está dentro de la carpeta temporal.
        for path in self.config_files() {
            assert!(path.starts_with(&self.home), "{}", path.display());
        }
    }

    fn paths(&self) -> McpTargetPaths {
        McpTargetPaths::from_probe(&self.probe).unwrap()
    }

    fn config_files(&self) -> Vec<PathBuf> {
        let paths = self.paths();
        let mut files = vec![
            paths.claude_json,
            paths.claude_desktop_roaming_config,
            paths.codex_config_toml,
            paths.antigravity_mcp_json,
        ];
        files.extend(paths.claude_msix_configs);
        files
    }

    fn write(&self, path: &Path, contents: impl AsRef<[u8]>) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, contents).unwrap();
    }

    fn connect(&self, family: AppFamily) -> McpRegistrationReport {
        let report = connect_app(&self.probe, family, &self.exe).unwrap();
        assert!(report.problems.is_empty(), "{:?}", report.problems);
        assert!(
            report.skill_problems.is_empty(),
            "{:?}",
            report.skill_problems
        );
        report
    }

    /// Desconecta sin problemas y devuelve las carpetas de skills que se borraron.
    fn disconnect(&self, family: AppFamily) -> Vec<PathBuf> {
        let report = disconnect_app(&self.probe, family, &self.exe).unwrap();
        assert!(report.problems.is_empty(), "{:?}", report.problems);
        report.skill_folders
    }

    fn connection(&self, family: AppFamily) -> AppConnection {
        let connections = app_connections(&self.probe, &self.exe).unwrap();
        assert!(connections.iter().map(|app| app.family).eq(AppFamily::ALL));
        let found = connections.into_iter().find(|app| app.family == family);
        found.unwrap()
    }

    fn assert_state(&self, family: AppFamily, state: ConnectionState) {
        let connection = self.connection(family);
        assert_eq!(connection.state, state, "{connection:?}");
        assert_eq!(connection.detail, None);
    }

    /// El motivo de una conexión rota, que nunca cita lo que hay dentro del archivo.
    fn broken(&self, family: AppFamily) -> String {
        let connection = self.connection(family);
        assert_eq!(connection.state, ConnectionState::Broken, "{connection:?}");
        let detail = connection.detail.unwrap();
        assert!(!detail.contains("s3cr3t"), "{detail}");
        detail
    }

    /// Cada archivo que hay en el perfil, con su contenido. No sigue enlaces.
    fn files(&self) -> BTreeMap<PathBuf, Vec<u8>> {
        let mut found = BTreeMap::new();
        let mut pending = vec![self.home.clone()];
        while let Some(folder) = pending.pop() {
            for entry in fs::read_dir(folder).unwrap() {
                let entry = entry.unwrap();
                let kind = entry.file_type().unwrap();
                if kind.is_dir() {
                    pending.push(entry.path());
                } else if kind.is_file() {
                    found.insert(entry.path(), fs::read(entry.path()).unwrap());
                }
            }
        }
        found
    }

    /// Unión de NTFS, que no pide permisos de administrador como un enlace simbólico.
    fn junction(&self, link: &str, target: &str) {
        let (link, target) = (self.home.join(link), self.home.join(target));
        fs::create_dir_all(link.parent().unwrap()).unwrap();
        fs::create_dir_all(&target).unwrap();
        let made = Command::new("cmd")
            .args(["/D", "/C", "mklink", "/J"])
            .args([link, target].map(|path| path.components().collect::<PathBuf>()))
            .output()
            .unwrap();
        assert!(made.status.success(), "{made:?}");
    }
}

fn family_of_skill(folder: &str) -> AppFamily {
    if folder.starts_with(".claude") {
        AppFamily::Claude
    } else {
        AppFamily::OpenAi
    }
}

#[test]
fn each_family_connects_and_disconnects_without_touching_the_others() {
    let pc = Pc::with(&AgentClientKind::ALL);
    for path in pc.config_files() {
        let is_toml = path.extension().is_some_and(|ext| ext == "toml");
        let text = if is_toml {
            "# mío\r\nmodel = \"x\"\r\n\r\n[mcp_servers.otro]\r\ncommand = \"o\"\r\n"
        } else {
            "{\n  \"n\": 1.10,\n  \"mcpServers\": {\n    \"otro\": {\"command\": \"o\"}\n  }\n}\n"
        };
        pc.write(&path, text);
    }
    let original = pc.files();
    for family in AppFamily::ALL {
        assert!(pc.connection(family).installed);
        pc.assert_state(family, ConnectionState::NotConnected);
    }

    for family in AppFamily::ALL {
        let others = AppFamily::ALL.into_iter().filter(|other| *other != family);
        for other in others.clone() {
            pc.connect(other);
        }
        let without_it = pc.files();
        pc.assert_state(family, ConnectionState::NotConnected);

        let first = pc.connect(family);
        assert_eq!(first.skill_folders.len(), 1);
        let connected = pc.files();
        assert_ne!(connected, without_it);
        pc.connect(family);
        assert_eq!(pc.files(), connected);
        for family in AppFamily::ALL {
            pc.assert_state(family, ConnectionState::Connected);
        }

        assert_eq!(pc.disconnect(family), first.skill_folders);
        assert_eq!(pc.files(), without_it);
        pc.assert_state(family, ConnectionState::NotConnected);
        for other in others {
            pc.assert_state(other, ConnectionState::Connected);
            pc.disconnect(other);
        }
        assert_eq!(pc.files(), original);
    }
    assert!(pc.disconnect(AppFamily::Claude).is_empty());

    // La skill de otra familia tampoco se toca si su entrada se borró a mano.
    pc.connect(AppFamily::OpenAi);
    pc.write(&pc.paths().codex_config_toml, "");
    let without_it = pc.files();
    pc.connect(AppFamily::Claude);
    assert_eq!(pc.disconnect(AppFamily::Claude).len(), 1);
    assert_eq!(pc.files(), without_it);
}

#[test]
fn a_broken_connection_says_why_and_connecting_again_repairs_it() {
    let pc = Pc::with(&[ClaudeDesktop, CodexCli]);
    let paths = pc.paths();
    let gone = pc.home.join("s3cr3t-borrado.exe");
    for (language, no_program, other_copy, missing) in [
        (
            Language::Es,
            "un programa que no se encuentra",
            "otra copia de cad2bambu",
            "Falta la conexión",
        ),
        (
            Language::En,
            "a program that cannot be found",
            "another copy of cad2bambu",
            "The connection is missing",
        ),
    ] {
        let _language = use_in_this_thread(language);
        for (command, why) in [
            (json!(gone), no_program),
            (json!(pc.other_exe), other_copy),
            (json!(null), no_program),
        ] {
            let json = json!({"mcpServers": {"cad2bambu": {"command": command}}}).to_string();
            let toml = match &command {
                Value::Null => "[mcp_servers.cad2bambu]\nenv = { T = \"s3cr3t\" }\n".into(),
                command => format!("[mcp_servers.cad2bambu]\ncommand = {command}\n"),
            };
            for (family, path, text) in [
                (AppFamily::Claude, &paths.claude_msix_configs[0], json),
                (AppFamily::OpenAi, &paths.codex_config_toml, toml),
            ] {
                pc.connect(family);
                pc.write(path, text);
                let detail = pc.broken(family);
                assert!(detail.contains(why), "{detail}");
                assert!(detail.contains(&path.display().to_string()), "{detail}");
                pc.connect(family);
                pc.assert_state(family, ConnectionState::Connected);
            }
        }

        let path = &paths.claude_desktop_roaming_config;
        for without_entry in [None, Some("{\"token\": \"s3cr3t\"}")] {
            fs::remove_file(path).unwrap();
            if let Some(text) = without_entry {
                pc.write(path, text);
            }
            let detail = pc.broken(AppFamily::Claude);
            assert!(detail.contains(missing), "{detail}");
            assert!(detail.contains(&path.display().to_string()), "{detail}");
            pc.connect(AppFamily::Claude);
            pc.assert_state(AppFamily::Claude, ConnectionState::Connected);
        }
    }
}

#[test]
fn a_file_that_cannot_be_understood_is_broken_and_stays_as_it_was() {
    let _language = use_in_this_thread(Language::Es);
    let pc = Pc::with(&AgentClientKind::ALL);
    let paths = pc.paths();
    pc.connect(AppFamily::Antigravity);
    for (family, path, text, position) in [
        (
            AppFamily::Claude,
            &paths.claude_json,
            &b"{\n  \"token\": s3cr3t}"[..],
            "línea 2, columna",
        ),
        (
            AppFamily::OpenAi,
            &paths.codex_config_toml,
            b"a = 1\ntoken = s3cr3t\n",
            "línea 2",
        ),
        (
            AppFamily::OpenAi,
            &paths.codex_config_toml,
            b"token = \"s3cr3t \xff\"\n",
            "",
        ),
    ] {
        pc.write(path, text);
        let detail = pc.broken(family);
        assert!(detail.contains(position), "{detail}");
        assert!(detail.contains(&path.display().to_string()), "{detail}");

        let connected = connect_app(&pc.probe, family, &pc.exe).unwrap();
        let disconnected = disconnect_app(&pc.probe, family, &pc.exe).unwrap();
        for problems in [connected.problems, disconnected.problems] {
            let [problem] = &problems[..] else {
                panic!("{problems:?}");
            };
            assert!(problem.message.contains(&path.display().to_string()));
            assert!(!problem.to_string().contains("s3cr3t"), "{problem}");
        }
        assert_eq!(fs::read(path).unwrap(), text);
        pc.assert_state(AppFamily::Antigravity, ConnectionState::Connected);
    }
}

#[test]
fn only_the_installed_apps_of_the_family_are_connected() {
    let mut pc = Pc::with(&[ClaudeCli]);
    let paths = pc.paths();
    let before = pc.files();
    for (language, not_found) in [
        (Language::Es, "No se encontró"),
        (Language::En, "were not found"),
    ] {
        let _language = use_in_this_thread(language);
        for family in [AppFamily::OpenAi, AppFamily::Antigravity] {
            assert!(!pc.connection(family).installed);
            pc.assert_state(family, ConnectionState::NotConnected);
            let err = connect_app(&pc.probe, family, &pc.exe).unwrap_err();
            assert_eq!(err.code, ErrorCode::ToolNotFound);
            assert!(err.message.contains(not_found), "{err}");
            assert!(err.remedy.contains("https://"), "{err}");
        }
    }
    assert_eq!(pc.files(), before);

    let report = pc.connect(AppFamily::Claude);
    assert_eq!(
        report.updated_files,
        std::slice::from_ref(&paths.claude_json)
    );
    assert!(!paths.claude_desktop_roaming_config.exists());
    pc.assert_state(AppFamily::Claude, ConnectionState::Connected);

    pc.install(&ClaudeDesktop);
    let detail = pc.broken(AppFamily::Claude);
    let desktop = paths.claude_desktop_roaming_config.display().to_string();
    assert!(detail.contains(&desktop), "{detail}");
    pc.connect(AppFamily::Claude);
    pc.assert_state(AppFamily::Claude, ConnectionState::Connected);

    // La persona desinstaló Codex, o no se detecta: su entrada sigue ahí y se puede quitar.
    pc.install(&CodexCli);
    pc.connect(AppFamily::OpenAi);
    pc.probe.remove_path_bin("codex");
    assert!(!pc.connection(AppFamily::OpenAi).installed);
    pc.assert_state(AppFamily::OpenAi, ConnectionState::Connected);
    assert_eq!(pc.disconnect(AppFamily::OpenAi).len(), 1);
    pc.assert_state(AppFamily::OpenAi, ConnectionState::NotConnected);
}

#[test]
fn the_entry_of_another_copy_is_reported_and_left_alone() {
    let _language = use_in_this_thread(Language::Es);
    let pc = Pc::with(&AgentClientKind::ALL);
    for family in AppFamily::ALL {
        connect_app(&pc.probe, family, &pc.other_exe).unwrap();
        let before = pc.files();
        let report = disconnect_app(&pc.probe, family, &pc.exe).unwrap();
        assert!(report.updated_files.is_empty());
        // La otra copia sigue conectada, y la skill explica cómo usarla.
        assert!(report.skill_folders.is_empty());
        assert_eq!(pc.files(), before);
        let files = if family == AppFamily::Claude { 3 } else { 1 };
        assert_eq!(report.problems.len(), files, "{:?}", report.problems);
        for problem in &report.problems {
            assert!(problem.message.contains("no se quitó"), "{problem}");
            assert!(!problem.to_string().contains("s3cr3t"), "{problem}");
        }

        pc.connect(family);
        assert_eq!(pc.disconnect(family).len(), 1);
        pc.assert_state(family, ConnectionState::NotConnected);
    }

    connect_app(&pc.probe, AppFamily::Claude, &pc.other_exe).unwrap();
    let removed = unregister_mcp(&pc.paths(), &pc.exe);
    assert!(removed.problems.is_empty(), "{:?}", removed.problems);
    assert_eq!(removed.skill_folders, [pc.home.join(CLAUDE_SKILL)]);
}

/// Con una carpeta de skills enlazada a la de otra familia, la skill es la misma para las dos.
#[test]
fn a_shared_skill_stays_until_the_last_family_that_uses_it_disconnects() {
    for (link, real) in SHARED_BY_LINK {
        let (linked, owner) = (family_of_skill(link), family_of_skill(real));
        for (first, last) in [(owner, linked), (linked, owner)] {
            let pc = Pc::with(&[ClaudeCli, CodexCli, AgyCli]);
            pc.junction(link, real);
            let skill = pc.home.join(real).join("cad2bambu");
            pc.connect(AppFamily::Antigravity);
            pc.connect(owner);
            pc.connect(linked);

            assert!(pc.disconnect(first).is_empty());
            assert!(skill.join("SKILL.md").is_file());
            pc.assert_state(first, ConnectionState::NotConnected);
            pc.assert_state(last, ConnectionState::Connected);

            assert_eq!(pc.disconnect(last), std::slice::from_ref(&skill));
            assert!(!skill.exists());
            assert!(pc.home.join(link).is_symlink());
            assert_eq!(pc.disconnect(AppFamily::Antigravity).len(), 1);
        }
    }
}

#[test]
fn the_connection_data_can_be_pasted_in_another_app() {
    let exe = Path::new(r"C:\Users\Íñigo Peña\cad2bambu.exe");
    let data: Value = serde_json::from_str(&connection_data(exe)).unwrap();
    assert_eq!(
        data,
        json!({"mcpServers": {"cad2bambu": {"command": exe, "args": ["mcp"]}}})
    );
}

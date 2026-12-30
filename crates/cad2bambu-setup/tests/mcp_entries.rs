use cad2bambu_core::lang::{Language, use_in_this_thread};
use cad2bambu_setup::AgentClientKind;
use cad2bambu_setup::mcp_config::{
    McpTargetPaths, check_registered_apps, merge_codex_toml, merge_mcp_servers_json,
    register_mcp_for_clients, unregister_mcp,
};
use cad2bambu_setup::preflight::MockSystemProbe;
use std::fs;
use std::path::{Path, PathBuf};
use tempfile::TempDir;

struct Home {
    dir: TempDir,
    targets: McpTargetPaths,
    exe: PathBuf,
}

impl Home {
    fn new() -> Self {
        let dir = TempDir::new().unwrap();
        let at = |path: &str| dir.path().join(path);
        let exe = at("Íñigo Peña/cad2bambu.exe");
        fs::create_dir_all(exe.parent().unwrap()).unwrap();
        fs::write(&exe, "").unwrap();
        fs::write(at("otro.exe"), "").unwrap();
        Self {
            targets: McpTargetPaths {
                user_home: dir.path().to_path_buf(),
                claude_json: at(".claude.json"),
                claude_desktop_roaming_config: at("Roaming/Claude/claude_desktop_config.json"),
                claude_msix_configs: vec![at("Packages/Claude_x/claude_desktop_config.json")],
                codex_config_toml: at(".codex/config.toml"),
                antigravity_mcp_json: at(".gemini/config/mcp_config.json"),
            },
            dir,
            exe,
        }
    }

    fn files(&self) -> Vec<&PathBuf> {
        let targets = &self.targets;
        [
            &targets.claude_json,
            &targets.claude_desktop_roaming_config,
            &targets.antigravity_mcp_json,
        ]
        .into_iter()
        .chain(&targets.claude_msix_configs)
        .chain([&targets.codex_config_toml])
        .collect()
    }

    /// Escribe `before` con EXE en lugar del ejecutable, quita la entrada y compara byte a byte.
    fn check(&self, path: &Path, before: &str, after: &str) {
        let exe = serde_json::to_string(&self.exe).unwrap();
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, before.replace("EXE", &exe)).unwrap();
        let report = unregister_mcp(&self.targets, &self.exe);
        assert!(report.problems.is_empty(), "{:?}", report.problems);
        assert_eq!(fs::read_to_string(path).unwrap(), after);
        assert_eq!(report.updated_files.is_empty(), before == after);
        fs::remove_file(path).unwrap();
    }

    /// Registra sobre `before`, compara con `registered` (con EXE en lugar del ejecutable), repite
    /// el registro sin que cambie nada, quita la entrada y compara con `removed`.
    fn check_round_trip(&self, path: &Path, before: &str, registered: &str, removed: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, before).unwrap();
        for _ in 0..2 {
            self.register(path);
            assert_eq!(fs::read_to_string(path).unwrap(), self.with_exe(registered));
        }
        let report = unregister_mcp(&self.targets, &self.exe);
        assert!(report.problems.is_empty(), "{:?}", report.problems);
        assert_eq!(fs::read_to_string(path).unwrap(), removed);
        fs::remove_file(path).unwrap();
    }

    fn register(&self, path: &Path) {
        if path == self.targets.codex_config_toml {
            merge_codex_toml(path, &self.exe).unwrap();
        } else {
            merge_mcp_servers_json(path, &self.exe).unwrap();
        }
    }

    /// `'EXE'` es la ruta como la escribe TOML y `EXE` como la escribe JSON.
    fn with_exe(&self, text: &str) -> String {
        text.replace("'EXE'", &format!("'{}'", self.exe.display()))
            .replace("EXE", &serde_json::to_string(&self.exe).unwrap())
    }
}

#[test]
fn registering_in_json_only_adds_our_entry_and_removing_restores_the_file() {
    let home = Home::new();
    for (before, registered) in [
        (
            "{\n  \"z\": 1.10,\n  \"mcpServers\": {\n    \"otro\": {\"command\": \"o\"}\n  },\n  \"a\": 12345678901234567890123,\n  \"b\": 1e400\n}\n",
            "{\n  \"z\": 1.10,\n  \"mcpServers\": {\n    \"otro\": {\"command\": \"o\"},\n    \"cad2bambu\": {\n      \"command\": EXE,\n      \"args\": [\"mcp\"]\n    }\n  },\n  \"a\": 12345678901234567890123,\n  \"b\": 1e400\n}\n",
        ),
        (
            "\u{feff}{\r\n\t\"z\": \"\\u00f1\",\r\n\r\n\t\"mcpServers\": {},\r\n\t\"a\": [ 1,2 ]\r\n}",
            "\u{feff}{\r\n\t\"z\": \"\\u00f1\",\r\n\r\n\t\"mcpServers\": {\r\n\t\t\"cad2bambu\": {\r\n\t\t\t\"command\": EXE,\r\n\t\t\t\"args\": [\"mcp\"]\r\n\t\t}\r\n\t},\r\n\t\"a\": [ 1,2 ]\r\n}",
        ),
        (
            "{\"b\":1,\"mcpServers\":{\"otro\":{}},\"a\":2}",
            "{\"b\":1,\"mcpServers\":{\"otro\":{}, \"cad2bambu\": {\"command\": EXE, \"args\": [\"mcp\"]}},\"a\":2}",
        ),
        (
            "{\n    \"mcpServers\" : { \"otro\": {} }\n}",
            "{\n    \"mcpServers\" : { \"otro\": {}, \"cad2bambu\": {\"command\": EXE, \"args\": [\"mcp\"]} }\n}",
        ),
    ] {
        home.check_round_trip(&home.targets.claude_json, before, registered, before);
    }
}

/// La baja no puede saber si `mcpServers` ya estaba, así que la deja vacía, sin efecto en la app.
#[test]
fn registering_creates_the_missing_json_containers() {
    let home = Home::new();
    let path = &home.targets.claude_json;
    let created = "{\n  \"mcpServers\": {\n    \"cad2bambu\": {\n      \"command\": EXE,\n      \"args\": [\"mcp\"]\n    }\n  }\n}";
    let left = "{\n  \"mcpServers\": {}\n}";
    for (before, ending) in [
        ("", "\n"),
        (" \r\n", "\r\n"),
        ("{}", ""),
        ("{ }\n", "\n"),
        ("{\r\n}", ""),
    ] {
        for bom in ["", "\u{feff}"] {
            let line_break = if before.contains('\r') { "\r\n" } else { "\n" };
            let expect = |text: &str| format!("{bom}{}{ending}", text.replace('\n', line_break));
            let before = format!("{bom}{before}");
            home.check_round_trip(path, &before, &expect(created), &expect(left));
        }
    }
    home.check_round_trip(
        path,
        "{\n  \"a\": 1\n}\n",
        "{\n  \"a\": 1,\n  \"mcpServers\": {\n    \"cad2bambu\": {\n      \"command\": EXE,\n      \"args\": [\"mcp\"]\n    }\n  }\n}\n",
        "{\n  \"a\": 1,\n  \"mcpServers\": {}\n}\n",
    );

    home.register(path);
    let text = fs::read_to_string(path).unwrap();
    assert_eq!(text, home.with_exe(created) + "\n");
}

#[test]
fn registering_again_updates_our_entry_and_keeps_what_the_person_set() {
    let home = Home::new();
    let (json, toml) = (&home.targets.claude_json, &home.targets.codex_config_toml);
    for (path, before, after) in [
        (
            json,
            "{\"mcpServers\": {\"cad2bambu\": {\"env\": {\"CAD2BAMBU_NO_NOTIFY\": \"1\"},  \"command\": \"viejo.exe\"}, \"otro\": 1}}",
            "{\"mcpServers\": {\"cad2bambu\": {\"env\": {\"CAD2BAMBU_NO_NOTIFY\": \"1\"},  \"command\": EXE, \"args\": [\"mcp\"]}, \"otro\": 1}}",
        ),
        (
            json,
            "{\"mcpServers\": {\"cad2bambu\": null}}",
            "{\"mcpServers\": {\"cad2bambu\": {\"command\": EXE, \"args\": [\"mcp\"]}}}",
        ),
        (
            toml,
            "[mcp_servers.cad2bambu] # c\r\nargs = [\r\n  \"x\",\r\n] # a\r\ncommand = \"viejo.exe\" # b\r\n\r\n[mcp_servers.cad2bambu.env]\r\nA = \"1\"\r\n",
            "[mcp_servers.cad2bambu] # c\r\ntool_timeout_sec = 3600\r\nargs = [\"mcp\"] # a\r\ncommand = 'EXE' # b\r\n\r\n[mcp_servers.cad2bambu.env]\r\nA = \"1\"\r\n",
        ),
        (
            toml,
            "[mcp_servers.cad2bambu] # c\r\nenabled = true\r\n[z]\r\n",
            "[mcp_servers.cad2bambu] # c\r\ncommand = 'EXE'\r\nargs = [\"mcp\"]\r\ntool_timeout_sec = 3600\r\nenabled = true\r\n[z]\r\n",
        ),
        (
            toml,
            "[mcp_servers]\r\ncad2bambu = { enabled = true, command = \"viejo.exe\" } # c\r\n",
            "[mcp_servers]\r\ncad2bambu = { enabled = true, command = 'EXE', args = [\"mcp\"], tool_timeout_sec = 3600 } # c\r\n",
        ),
        (
            toml,
            "mcp_servers = { cad2bambu = {}, z = {} }\n",
            "mcp_servers = { cad2bambu = { command = 'EXE', args = [\"mcp\"], tool_timeout_sec = 3600 }, z = {} }\n",
        ),
        (
            toml,
            "mcp_servers.cad2bambu.args = []\nmcp_servers.cad2bambu.command = \"viejo.exe\"\n",
            "mcp_servers.cad2bambu.args = [\"mcp\"]\nmcp_servers.cad2bambu.command = 'EXE'\n",
        ),
        (
            toml,
            "[mcp_servers.cad2bambu.env]\nA = \"1\"\n",
            "[mcp_servers.cad2bambu.env]\nA = \"1\"\n\n[mcp_servers.cad2bambu]\ncommand = 'EXE'\nargs = [\"mcp\"]\ntool_timeout_sec = 3600\n",
        ),
        (
            toml,
            "a = 1\n[mcp_servers.cad2bambu]",
            "a = 1\n[mcp_servers.cad2bambu]\ncommand = 'EXE'\nargs = [\"mcp\"]\ntool_timeout_sec = 3600",
        ),
        (
            toml,
            "[mcp_servers.cad2bambu]\ncommand = \"viejo.exe\"\ntool_timeout_sec = 60.5 # mío\n",
            "[mcp_servers.cad2bambu]\nargs = [\"mcp\"]\ncommand = 'EXE'\ntool_timeout_sec = 60.5 # mío\n",
        ),
    ] {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, before).unwrap();
        for _ in 0..2 {
            home.register(path);
            assert_eq!(fs::read_to_string(path).unwrap(), home.with_exe(after));
        }
    }
}

#[test]
fn registering_in_toml_only_adds_our_entry_and_removing_restores_the_file() {
    let home = Home::new();
    let path = &home.targets.codex_config_toml;
    let entry =
        "[mcp_servers.cad2bambu]\ncommand = 'EXE'\nargs = [\"mcp\"]\ntool_timeout_sec = 3600";
    for (before, separator, ending) in [
        ("", "", "\n"),
        ("\u{feff}", "", "\n"),
        ("a = 1", "\n\n", ""),
        ("# mío\n[mcp_servers.otro]\ncommand = \"o\"\n", "\n", "\n"),
        (
            "\u{feff}# mío\r\nx = [ 1,2 ]  # n\r\n\r\n[mcp_servers]\r\notro = {command=\"o\"}\r\n[z]\r\nt = \"\"\"\r\nñ\r\n\"\"\"\r\n",
            "\r\n",
            "\r\n",
        ),
        ("mcp_servers.otro.command = \"o\"\n# fin\n\n", "\n", "\n"),
    ] {
        let line_break = if before.contains('\r') { "\r\n" } else { "\n" };
        let entry = entry.replace('\n', line_break);
        let registered = format!("{before}{separator}{entry}{ending}");
        home.check_round_trip(path, before, &registered, before);
    }
    let inline = "\u{feff}mcp_servers = { otro = { command = \"y\" } } # c\r\nz = 1\r\n";
    home.check_round_trip(
        path,
        inline,
        "\u{feff}mcp_servers = { otro = { command = \"y\" }, cad2bambu = { command = 'EXE', args = [\"mcp\"], tool_timeout_sec = 3600 } } # c\r\nz = 1\r\n",
        inline,
    );
}

#[test]
fn registering_rejects_what_it_does_not_understand_without_touching_it() {
    let home = Home::new();
    let (json, toml) = (&home.targets.claude_json, &home.targets.codex_config_toml);
    let register_json: fn(&Path, &Path) -> _ = merge_mcp_servers_json;
    for (path, register, texts) in [
        (
            json,
            register_json,
            &[
                "{\"token\": s3cr3t}",
                "{\"token\": \"s3cr3t\",}",
                "{\"token\": \"s3cr3t\"} x",
                "\"s3cr3t\"",
                "[\"s3cr3t\"]",
                "{\"mcpServers\": null}",
                "{\"mcpServers\": \"s3cr3t\"}",
                "{\"mcpServers\": [\"s3cr3t\"]}",
            ][..],
        ),
        (
            toml,
            merge_codex_toml,
            &[
                "token = s3cr3t",
                "mcp_servers = \"s3cr3t\"\n",
                "[[mcp_servers]]\nx = 1\n",
                "[mcp_servers]\ncad2bambu = \"s3cr3t\"\n",
                "mcp_servers.cad2bambu.env.T = \"s3cr3t\"\n",
            ],
        ),
    ] {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        for text in texts {
            fs::write(path, text).unwrap();
            let err = register(path, &home.exe).unwrap_err();
            assert!(!err.to_string().contains("s3cr3t"), "{err}");
            assert_eq!(fs::read_to_string(path).unwrap(), *text);
        }
    }
}

#[test]
fn json_keeps_every_other_byte() {
    let home = Home::new();
    for (before, after) in [
        (
            "{\"z\": 1.10, \"mcpServers\": {\"cad2bambu\": {\"command\": EXE, \"args\": [\"mcp\"]}}, \"a\": 12345678901234567890123}",
            "{\"z\": 1.10, \"mcpServers\": {}, \"a\": 12345678901234567890123}",
        ),
        (
            "\u{feff}{\r\n\t\"mcpServers\": {\r\n\t\t\"cad2bambu\" : { \"command\": EXE },\r\n\t\t\"otro\": {\"command\": \"ñ, } \\\" cad2bambu\"}\r\n\t}\r\n}",
            "\u{feff}{\r\n\t\"mcpServers\": {\r\n\t\t\"otro\": {\"command\": \"ñ, } \\\" cad2bambu\"}\r\n\t}\r\n}",
        ),
        (
            "{\n  \"mcpServers\": {\n    \"a\": {},\n    \"cad2bambu\": {\"command\": EXE},\n    \"b\": {}\n  }\n}\n",
            "{\n  \"mcpServers\": {\n    \"a\": {},\n    \"b\": {}\n  }\n}\n",
        ),
        (
            "{\n  \"mcpServers\": {\n    \"a\": {},\n    \"cad2bambu\": {\"command\": EXE}\n  }\n}\n",
            "{\n  \"mcpServers\": {\n    \"a\": {}\n  }\n}\n",
        ),
    ] {
        home.check(&home.targets.claude_json, before, after);
    }
}

#[test]
fn toml_keeps_comments_and_other_servers() {
    let home = Home::new();
    for (before, after) in [
        (
            "# mío\r\nmodel = \"x\" # nota\r\n\r\n[mcp_servers.otro]\r\ncommand = \"o\"\r\n# tras otro\r\n\r\n# sobre cad2bambu\r\n[mcp_servers.cad2bambu] # cabecera\r\ncommand = EXE\r\nargs = [\r\n  \"mcp\", # fin\r\n]\r\n\r\n[mcp_servers.cad2bambu.env]\r\nA = \"1\"\r\n# final\r\n[z]\r\nn = \"ñ\"\r\n",
            "# mío\r\nmodel = \"x\" # nota\r\n\r\n[mcp_servers.otro]\r\ncommand = \"o\"\r\n# tras otro\r\n\r\n# sobre cad2bambu\r\n\r\n# final\r\n[z]\r\nn = \"ñ\"\r\n",
        ),
        (
            "[mcp_servers]\ncad2bambu = { command = EXE, args = [\"mcp\"] } # c\notro = { command = \"y\" } # o\n",
            "[mcp_servers]\notro = { command = \"y\" } # o\n",
        ),
        (
            "mcp_servers.cad2bambu.command = EXE\nmcp_servers.otro.command = \"y\"\nmcp_servers.cad2bambu.args = [\"mcp\"]\n",
            "mcp_servers.otro.command = \"y\"\n",
        ),
        (
            "mcp_servers = { cad2bambu = { command = EXE }, otro = { command = \"y\" } } # c\n",
            "mcp_servers = { otro = { command = \"y\" } } # c\n",
        ),
    ] {
        home.check(&home.targets.codex_config_toml, before, after);
    }
}

#[test]
fn removing_undoes_the_registration_in_every_file() {
    let home = Home::new();
    let toml = "# mío\n[mcp_servers.otro]\ncommand = \"o\"\n";
    let json = "{\n  \"mcpServers\": {\n    \"otro\": {\n      \"command\": \"o\"\n    }\n  }\n}\n";
    for path in home.files() {
        let is_toml = path.extension().is_some_and(|ext| ext == "toml");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, if is_toml { toml } else { json }).unwrap();
    }
    let clients = [
        AgentClientKind::ClaudeDesktop,
        AgentClientKind::CodexCli,
        AgentClientKind::AgyCli,
    ];
    let registered = register_mcp_for_clients(&home.targets, &clients, &home.exe);
    assert_eq!(registered.updated_files.len(), home.files().len());

    let report = unregister_mcp(&home.targets, &home.exe);
    assert!(report.problems.is_empty(), "{:?}", report.problems);
    assert_eq!(report.updated_files.len(), home.files().len());
    for path in home.files() {
        let is_toml = path.extension().is_some_and(|ext| ext == "toml");
        let text = fs::read_to_string(path).unwrap();
        assert_eq!(text, if is_toml { toml } else { json });
    }
}

#[test]
fn entries_of_another_installation_and_missing_files_are_left_alone() {
    let home = Home::new();
    let report = unregister_mcp(&home.targets, &home.exe);
    assert!(report.updated_files.is_empty() && report.problems.is_empty());
    for path in home.files() {
        assert!(!path.exists(), "{}", path.display());
    }
    assert!(!home.dir.path().join(".codex").exists());

    let other = serde_json::to_string(&home.dir.path().join("otro.exe")).unwrap();
    for command in [
        &other,
        "\"cad2bambu\"",
        "\"C:\\\\no-existe\\\\cad2bambu.exe\"",
    ] {
        let json = format!("{{\"mcpServers\":{{\"cad2bambu\":{{\"command\":{command}}}}}}}");
        home.check(&home.targets.claude_json, &json, &json);
        let toml = format!("[mcp_servers.cad2bambu]\ncommand = {command}\n");
        home.check(&home.targets.codex_config_toml, &toml, &toml);
    }
    for other_shape in [
        "",
        "{\"mcpServers\": null}",
        "{\"mcpServers\": {\"cad2bambu\": 1}}",
    ] {
        home.check(&home.targets.claude_json, other_shape, other_shape);
    }
}

#[test]
fn an_invalid_file_is_reported_untouched_and_the_rest_are_cleaned() {
    let home = Home::new();
    let exe = serde_json::to_string(&home.exe).unwrap();
    let broken = "{\"mcpServers\": {\"cad2bambu\": ";
    let broken_toml = "a = 1\ntoken = s3cr3t\n";
    let valid = format!("{{\"mcpServers\": {{\"cad2bambu\": {{\"command\": {exe}}}}}}}");
    for path in home.files() {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
    }
    for (language, message) in [
        (Language::Es, "que quedó sin cambios"),
        (Language::En, "which was left unchanged"),
    ] {
        let _language = use_in_this_thread(language);
        fs::write(&home.targets.claude_json, broken).unwrap();
        fs::write(&home.targets.codex_config_toml, broken_toml).unwrap();
        fs::write(&home.targets.antigravity_mcp_json, &valid).unwrap();

        let report = unregister_mcp(&home.targets, &home.exe);
        assert_eq!(
            report.updated_files,
            std::slice::from_ref(&home.targets.antigravity_mcp_json)
        );
        assert_eq!(report.problems.len(), 2);
        for (problem, path) in report
            .problems
            .iter()
            .zip([&home.targets.claude_json, &home.targets.codex_config_toml])
        {
            assert!(problem.message.contains(message), "{problem}");
            assert!(problem.message.contains(&path.display().to_string()));
            assert!(!problem.message.contains("s3cr3t"), "{problem}");
        }
        assert_eq!(
            fs::read_to_string(&home.targets.claude_json).unwrap(),
            broken
        );
        assert_eq!(
            fs::read_to_string(&home.targets.codex_config_toml).unwrap(),
            broken_toml
        );
    }
}

/// Lo que se registró y los avisos, con una app por archivo.
fn register(home: &Home, clients: &[AgentClientKind]) -> (Vec<PathBuf>, Vec<String>) {
    let report = register_mcp_for_clients(&home.targets, clients, &home.exe);
    let problems = report.problems.into_iter().map(|problem| problem.message);
    (report.updated_files, problems.collect())
}

#[test]
fn a_broken_file_is_named_and_does_not_stop_the_other_apps() {
    let clients = [AgentClientKind::CodexCli, AgentClientKind::ClaudeCli];
    let home = Home::new();
    let (codex, claude) = (&home.targets.codex_config_toml, &home.targets.claude_json);
    let skill = |app: &str| home.dir.path().join(app).join("skills/cad2bambu/SKILL.md");
    fs::create_dir_all(codex.parent().unwrap()).unwrap();
    let broken = "token = s3cr3t\n";
    fs::write(codex, broken).unwrap();
    fs::write(claude, "{\"tema\": 1}").unwrap();

    let (updated, problems) = register(&home, &clients);
    assert_eq!(updated, std::slice::from_ref(claude));
    let [problem] = &problems[..] else {
        panic!("{problems:?}");
    };
    assert!(problem.contains(&codex.display().to_string()), "{problem}");
    assert!(!problem.contains("s3cr3t"), "{problem}");
    assert_eq!(fs::read_to_string(codex).unwrap(), broken);
    assert!(fs::read_to_string(claude).unwrap().contains("cad2bambu"));
    // Sin el servidor, la skill mandaría a la IA a usar herramientas que no tiene.
    assert!(skill(".claude").is_file());
    assert!(!skill(".agents").exists());

    fs::write(codex, "a = 1\n").unwrap();
    let (updated, problems) = register(&home, &clients);
    assert_eq!(updated, [codex.clone(), claude.clone()]);
    assert!(problems.is_empty(), "{problems:?}");
    assert!(skill(".agents").is_file());
}

/// Antigravity cuenta en segundos y Claude Code en milisegundos. La app de escritorio de Claude no
/// documenta ningún límite para su archivo, así que ahí no se escribe nada.
#[test]
fn each_app_gets_its_own_time_limit_and_keeps_the_one_the_person_set() {
    let home = Home::new();
    let targets = &home.targets;
    let clients = [AgentClientKind::ClaudeDesktop, AgentClientKind::AgyCli];
    let entry = |path: &Path| {
        let text = fs::read_to_string(path).unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&text).unwrap();
        parsed["mcpServers"]["cad2bambu"].clone()
    };
    let keys = |path: &Path| {
        let entry = entry(path);
        let keys = entry.as_object().unwrap().keys().cloned();
        keys.collect::<std::collections::BTreeSet<_>>()
    };

    register(&home, &clients);
    assert_eq!(entry(&targets.antigravity_mcp_json)["timeoutSeconds"], 3600);
    assert_eq!(entry(&targets.claude_json)["timeout"], 3_600_000);
    let desktop = &targets.claude_desktop_roaming_config;
    assert!(keys(desktop).into_iter().eq(["args", "command"]));
    assert_eq!(keys(&targets.antigravity_mcp_json).len(), 3);

    for (path, theirs) in [
        (&targets.antigravity_mcp_json, "\"timeoutSeconds\": -1"),
        (&targets.claude_json, "\"timeout\": 60000"),
    ] {
        let before = format!("{{\"mcpServers\": {{\"cad2bambu\": {{{theirs}}}}}}}");
        fs::write(path, before).unwrap();
        register(&home, &clients);
        let text = fs::read_to_string(path).unwrap();
        assert!(text.contains(theirs), "{text}");
        assert_eq!(text.matches("timeout").count(), 1, "{text}");
    }
}

#[test]
fn without_a_user_folder_nothing_is_written_somewhere_else() {
    let mut probe = MockSystemProbe::healthy_windows_default(Path::new(r"C:\cad2bambu"));
    assert!(!format!("{:?}", McpTargetPaths::from_probe(&probe)).contains("Public"));
    probe.env_vars.remove("USERPROFILE");
    assert!(!format!("{:?}", McpTargetPaths::from_probe(&probe)).contains("Public"));
}

#[test]
fn an_app_counts_as_connected_only_if_its_entry_points_to_a_program_that_exists() {
    let _language = use_in_this_thread(Language::Es);
    let home = Home::new();
    let targets = &home.targets;
    let mut probe = MockSystemProbe::healthy_windows_default(Path::new(r"C:\cad2bambu"));
    for (variable, folder) in [
        ("USERPROFILE", &targets.user_home),
        (
            "APPDATA",
            &targets.user_home.join("AppData").join("Roaming"),
        ),
    ] {
        probe.set_env(variable, &folder.to_string_lossy());
    }
    let paths = McpTargetPaths::from_probe(&probe).unwrap();
    let all = [
        AgentClientKind::ClaudeDesktop,
        AgentClientKind::ClaudeCli,
        AgentClientKind::CodexCli,
        AgentClientKind::AgyCli,
    ];
    let check = || check_registered_apps(&probe, &all);

    assert!(!check().passed);
    assert!(!paths.claude_json.exists());

    // Claude Code y la app de escritorio no comparten la conversación, solo un archivo.
    register_mcp_for_clients(&paths, &[AgentClientKind::ClaudeCli], &home.exe);
    let one = check();
    assert!(one.passed);
    let expected = "Conectadas: Claude Code CLI. Sin conectar: Claude Desktop, Codex CLI, AGY CLI.";
    assert_eq!(one.detail, expected);

    register_mcp_for_clients(&paths, &all, &home.exe);
    assert!(!check().detail.contains("Sin conectar"));

    let gone = home.dir.path().join("borrado.exe");
    register_mcp_for_clients(&paths, &[AgentClientKind::CodexCli], &gone);
    let broken = check();
    assert!(!broken.passed);
    assert!(
        broken
            .detail
            .contains("Conectadas: Claude Desktop, Claude Code CLI, AGY CLI.")
    );
    assert!(broken.detail.contains("Codex CLI") && broken.detail.contains("borrado.exe"));

    fs::write(&paths.codex_config_toml, "token = s3cr3t\n").unwrap();
    let unreadable = check();
    assert!(!unreadable.passed);
    assert!(unreadable.detail.contains("config.toml: TOML inválido"));
    assert!(!unreadable.detail.contains("s3cr3t"));
}

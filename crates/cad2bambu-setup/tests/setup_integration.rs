use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use cad2bambu_core::ErrorCode;
use cad2bambu_core::lang::{Language, use_in_this_thread};
use cad2bambu_setup::AgentClientKind;
use cad2bambu_setup::cad_tool::cad_exe;
use cad2bambu_setup::installer::{
    CommandRunner, InstallPlan, InstallStep, StepFailures, run_steps,
};
use cad2bambu_setup::mcp_config::{
    McpTargetPaths, antigravity_cli_add_args, merge_codex_toml, merge_mcp_servers_json,
    register_mcp_for_clients,
};
use cad2bambu_setup::preflight::{
    CommandOutput, MIN_FREE_DISK_BYTES, MockSystemProbe, PreflightConfig,
    apply_cad_privacy_hardening, check_system_disk, is_bambu_firstguide_finished, run_preflight,
};
use cad2bambu_setup::versions::{ComponentVersion, StableManifest, validate_stable_manifest};
use tempfile::tempdir;

#[derive(Default)]
struct MockCommandRunner {
    responses: BTreeMap<String, Result<CommandOutput, String>>,
    executed: Mutex<Vec<String>>,
}

impl MockCommandRunner {
    fn executed_commands(&self) -> Vec<String> {
        self.executed.lock().map(|g| g.clone()).unwrap_or_default()
    }
}

impl CommandRunner for MockCommandRunner {
    fn run_shell_command(&self, command: &str) -> Result<CommandOutput, String> {
        if let Ok(mut guard) = self.executed.lock() {
            guard.push(command.to_string());
        }
        if let Some(resp) = self.responses.get(command) {
            return resp.clone();
        }
        Ok(CommandOutput {
            success: true,
            status_code: Some(0),
            stdout: String::new(),
            stderr: String::new(),
        })
    }
}

#[test]
fn preflight_passes_when_all_six_requirements_are_healthy() {
    let install_dir = Path::new(r"C:\Program Files\cad2bambu");
    let probe = MockSystemProbe::healthy_windows_default(install_dir);
    let report = run_preflight(
        &probe,
        &PreflightConfig {
            target_install_dir: install_dir.to_path_buf(),
            selected_clients: vec![AgentClientKind::ClaudeCli],
        },
    );
    assert!(report.all_passed, "report: {report:?}");
    assert_eq!(report.checks.len(), 6);
    assert!(report.checks.iter().all(|c| c.passed));
}

#[test]
fn sabotage_each_of_six_requirements_turns_red_with_url_and_steps() {
    let install_dir = Path::new(r"C:\Program Files\cad2bambu");
    let base_cfg = PreflightConfig {
        target_install_dir: install_dir.to_path_buf(),
        selected_clients: vec![],
    };

    let mut p1 = MockSystemProbe::healthy_windows_default(install_dir);
    p1.free_bytes = MIN_FREE_DISK_BYTES - 1;
    let r1 = run_preflight(&p1, &base_cfg);
    assert!(!r1.all_passed);
    assert!(!r1.checks[0].passed);
    assert_eq!(r1.checks[0].id, "system_disk");
    assert!(r1.checks[0].official_url.is_some());
    assert!(!r1.checks[0].manual_steps.is_empty());

    let mut p2 = MockSystemProbe::healthy_windows_default(install_dir);
    p2.remove_file(Path::new(r"C:\Windows\System32\msvcp140.dll"));
    let r2 = run_preflight(&p2, &base_cfg);
    assert!(!r2.checks[1].passed);
    assert_eq!(r2.checks[1].id, "vcredist_x64");
    assert_eq!(
        r2.checks[1].official_url.as_deref(),
        Some("https://aka.ms/vs/17/release/vc_redist.x64.exe")
    );
    assert!(
        r2.checks[1]
            .auto_install_cmd
            .as_deref()
            .unwrap()
            .contains("Microsoft.VCRedist.2015+.x64")
    );
    assert!(r2.checks[1].manual_steps.len() >= 3);

    let mut p3 = MockSystemProbe::healthy_windows_default(install_dir);
    p3.remove_file(Path::new(r"C:\Users\Usuario\.local\bin\claude.exe"));
    p3.remove_path_bin("claude");
    let r3 = run_preflight(&p3, &base_cfg);
    assert!(!r3.checks[2].passed);
    assert_eq!(r3.checks[2].id, "agent_clients");
    assert!(r3.checks[2].official_url.is_some());
    for clue in ["system tray", "Sign in"] {
        assert!(
            r3.checks[2].manual_steps.iter().any(|s| s.contains(clue)),
            "{clue}"
        );
    }

    let mut p4 = MockSystemProbe::healthy_windows_default(install_dir);
    p4.remove_file(Path::new(
        r"C:\Program Files\Bambu Studio\resources\profiles\BBL\machine\Bambu Lab P2S 0.4 nozzle.json",
    ));
    let r4 = run_preflight(&p4, &base_cfg);
    assert!(!r4.checks[3].passed);
    assert_eq!(r4.checks[3].id, "bambu_studio_p2s");
    assert_eq!(
        r4.checks[3].official_url.as_deref(),
        Some("https://bambulab.com/en/download/studio")
    );
    assert!(
        r4.checks[3]
            .auto_install_cmd
            .as_deref()
            .unwrap()
            .contains("Bambulab.Bambustudio")
    );
    assert!(!r4.checks[3].manual_steps.is_empty());

    let mut p5 = MockSystemProbe::healthy_windows_default(install_dir);
    p5.add_file(
        r"C:\Users\Usuario\AppData\Roaming\BambuStudio\BambuStudio.conf",
        "{\"firstguide\": {\"finish\": false}}\n# MD5 checksum 1234abcd\n",
    );
    let r5 = run_preflight(&p5, &base_cfg);
    assert!(!r5.checks[4].passed);
    assert_eq!(r5.checks[4].id, "bambu_firstguide");
    assert_eq!(r5.checks[4].manual_steps.len(), 4);
    assert!(r5.checks[4].manual_steps[1].contains("North America"));
    assert!(r5.checks[4].manual_steps[2].contains("Bambu Lab P2S"));

    let mut p6 = MockSystemProbe::healthy_windows_default(install_dir);
    p6.remove_file(&install_dir.join("orca-slicer").join("LICENSE.txt"));
    let r6 = run_preflight(&p6, &base_cfg);
    assert!(!r6.checks[5].passed);
    assert_eq!(r6.checks[5].id, "bundled_tools");
    let page = r6.checks[5].official_url.as_ref().unwrap();
    assert!(page.contains("OrcaSlicer"), "{page}");
    assert!(!r6.checks[5].manual_steps.is_empty());

    let mut p7 = MockSystemProbe::healthy_windows_default(install_dir);
    p7.remove_file(&cad_exe(install_dir));
    let r7 = run_preflight(&p7, &base_cfg);
    let page = r7.checks[5].official_url.as_ref().unwrap();
    assert!(page.contains("text-to-cad"), "{page}");
}

fn fails(code: i32) -> Result<CommandOutput, String> {
    Ok(CommandOutput {
        success: false,
        status_code: Some(code),
        stdout: String::new(),
        stderr: "detalle del instalador".into(),
    })
}

/// Todo lo que lee la persona cuando falta algo: revisión, plan, motivos y guías.
fn everything_shown_when_all_checks_fail() -> Vec<String> {
    let install_dir = Path::new(r"C:\cad2bambu");
    let mut probe = MockSystemProbe::healthy_windows_default(install_dir);
    probe.free_bytes = 0;
    probe.files.clear();
    probe.path_bins.clear();
    let report = run_preflight(
        &probe,
        &PreflightConfig {
            target_install_dir: install_dir.to_path_buf(),
            selected_clients: vec![],
        },
    );
    assert!(report.checks.iter().all(|check| !check.passed));
    for check in report.checks.iter().chain(&report.bundled_repairs) {
        let says_how_to_go_on = |step: &String| {
            ["menú Inicio", "Start menu", "instalador", "installer"]
                .iter()
                .any(|way| step.contains(way))
        };
        assert!(
            check.manual_steps.iter().any(says_how_to_go_on),
            "{check:?}"
        );
    }
    let plan = InstallPlan::from_preflight(&report, &[AgentClientKind::ClaudeCli]);

    let mut failing = MockCommandRunner::default();
    for (step, code) in plan.steps.iter().zip([-1978335189, -1978334974]) {
        failing.responses.insert(step.command.clone(), fails(code));
    }
    let failures = run_steps(&plan.steps, &failing);
    assert_eq!(failures.len(), 2);
    let attempted = plan.steps.clone();
    let missing = plan.into_missing(&attempted, &failures);

    let mut shown = Vec::new();
    for check in report.checks.into_iter().chain(report.bundled_repairs) {
        shown.extend([check.title, check.detail]);
        shown.extend(check.manual_steps);
    }
    for guide in missing {
        shown.push(guide.title);
        shown.extend(guide.failure_reason);
        shown.extend(guide.manual_steps);
    }
    let catalog = StableManifest::verified_baseline().components;
    shown.extend(catalog.into_iter().filter_map(|component| component.note));
    shown
}

#[test]
fn a_failed_setup_reads_entirely_in_the_chosen_language() {
    const SPANISH: [&str; 8] = [
        " el ", " la ", " que ", " de ", " en ", " y ", " con ", " o ",
    ];
    const ENGLISH: [&str; 8] = [
        " the ", " that ", " of ", " in ", " and ", " with ", " or ", " is ",
    ];
    let has = |text: &str, words: [&str; 8]| words.iter().any(|word| text.contains(word));

    let [spanish, english] = [Language::Es, Language::En].map(|language| {
        let _language = use_in_this_thread(language);
        everything_shown_when_all_checks_fail()
    });
    assert_eq!(spanish.len(), english.len());
    for text in &spanish {
        assert!(!has(text, ENGLISH), "{text}");
    }
    for text in &english {
        assert!(!has(text, SPANISH), "{text}");
        assert!(
            !text.contains(['á', 'é', 'í', 'ó', 'ú', 'ñ', '¿', '¡']),
            "{text}"
        );
    }
    let healthy = MockSystemProbe::healthy_windows_default(Path::new(r"C:\cad2bambu"));
    let system = check_system_disk(&healthy, Path::new(r"C:\cad2bambu")).detail;
    for text in spanish.iter().chain(&english).chain([&system]) {
        let text = text.replace("uv-x86_64-pc-windows-msvc.zip", "");
        for jargon in ["x86_64", "GiB", "bytes", "cleanmgr", "arch "] {
            assert!(!text.contains(jargon), "{jargon}: {text}");
        }
    }
    let accents: String = spanish.concat();
    for letter in ['á', 'é', 'í', 'ó', 'ú'] {
        assert!(accents.contains(letter), "{letter}");
    }
}

#[test]
fn detects_all_six_official_clients_including_msix_and_desktop_only() {
    let install_dir = Path::new(r"C:\Program Files\cad2bambu");
    let mut probe = MockSystemProbe::healthy_windows_default(install_dir);
    probe.remove_file(Path::new(r"C:\Users\Usuario\.local\bin\claude.exe"));
    probe.remove_path_bin("claude");

    probe.add_dir(Path::new(
        r"C:\Users\Usuario\AppData\Local\Packages\Claude_pzs8sxrjxfjjc\LocalCache\Roaming\Claude",
    ));
    probe.add_dir(Path::new(
        r"C:\Users\Usuario\AppData\Local\Packages\OpenAI.Codex_2w7x9abc",
    ));
    probe.add_path_bin("codex", PathBuf::from(r"C:\Tools\codex.exe"));
    probe.add_file(
        r"C:\Users\Usuario\AppData\Local\Programs\Antigravity\Antigravity.exe",
        "exe",
    );
    probe.add_file(r"C:\Users\Usuario\AppData\Local\agy\bin\agy.exe", "exe");

    let report = run_preflight(
        &probe,
        &PreflightConfig {
            target_install_dir: install_dir.to_path_buf(),
            selected_clients: vec![
                AgentClientKind::ClaudeDesktop,
                AgentClientKind::OpenAiDesktop,
                AgentClientKind::CodexCli,
                AgentClientKind::AntigravityDesktop,
                AgentClientKind::AgyCli,
            ],
        },
    );
    assert!(report.all_passed);
    assert_eq!(report.detected_clients.len(), 5);
}

#[test]
fn parses_bambu_studio_conf_with_trailing_md5_checksum_comment() {
    let valid_conf = "{\n  \"app\": {\"region\": \"North America\"},\n  \"firstguide\": {\n    \"finish\": true\n  }\n}\n# MD5 checksum 1234abcd\n";
    assert_eq!(is_bambu_firstguide_finished(valid_conf), Ok(true));

    let sabotaged_conf =
        "{\n  \"firstguide\": {\n    \"finish\": false\n  }\n}\n# MD5 checksum 1234abcd\n";
    assert_eq!(is_bambu_firstguide_finished(sabotaged_conf), Ok(false));
}

#[test]
fn non_destructive_json_merge_for_claude_msix_and_antigravity_preserves_existing_mcp() {
    let temp = tempdir().unwrap();
    let user_dir = temp.path().join("user");
    let roaming_dir = temp.path().join("roaming");
    let local_dir = temp.path().join("local");
    let msix_cfg = local_dir
        .join("Packages")
        .join("Claude_pzs8sxrjxfjjc")
        .join("LocalCache")
        .join("Roaming")
        .join("Claude")
        .join("claude_desktop_config.json");
    let claude_json = user_dir.join(".claude.json");
    let claude_roaming = roaming_dir
        .join("Claude")
        .join("claude_desktop_config.json");
    let antigravity_json = user_dir
        .join(".gemini")
        .join("config")
        .join("mcp_config.json");
    let codex_toml = user_dir.join(".codex").join("config.toml");

    fs::create_dir_all(claude_json.parent().unwrap()).unwrap();
    fs::create_dir_all(msix_cfg.parent().unwrap()).unwrap();
    fs::create_dir_all(antigravity_json.parent().unwrap()).unwrap();

    fs::write(
        &claude_json,
        "{\n  \"mcpServers\": {\n    \"existing-mcp\": {\"command\": \"existing.exe\", \"args\": []}\n  },\n  \"theme\": \"dark\"\n}\n",
    )
    .unwrap();
    fs::write(
        &msix_cfg,
        "{\n  \"mcpServers\": {\n    \"existing-mcp\": {\"command\": \"msix.exe\", \"args\": []}\n  }\n}\n",
    )
    .unwrap();
    fs::write(
        &antigravity_json,
        "{\n  \"mcpServers\": {\n    \"existing-mcp\": {\"command\": \"agy-other.exe\", \"args\": [\"serve\"]}\n  }\n}\n",
    )
    .unwrap();

    let targets = McpTargetPaths {
        user_home: user_dir.clone(),
        claude_json: claude_json.clone(),
        claude_desktop_roaming_config: claude_roaming.clone(),
        claude_msix_configs: vec![msix_cfg.clone()],
        codex_config_toml: codex_toml,
        antigravity_mcp_json: antigravity_json.clone(),
    };

    let exe = Path::new(r"C:\Program Files\cad2bambu\cad2bambu.exe");
    let report = register_mcp_for_clients(
        &targets,
        &[
            AgentClientKind::ClaudeDesktop,
            AgentClientKind::AntigravityDesktop,
        ],
        exe,
    );
    assert_eq!(report.updated_files.len(), 4);

    for path in [&claude_json, &msix_cfg, &antigravity_json] {
        let parsed: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap();
        assert!(parsed["mcpServers"]["existing-mcp"].is_object());
        assert_eq!(
            parsed["mcpServers"]["cad2bambu"]["command"],
            serde_json::json!(r"C:\Program Files\cad2bambu\cad2bambu.exe")
        );
        assert_eq!(
            parsed["mcpServers"]["cad2bambu"]["args"],
            serde_json::json!(["mcp"])
        );
    }

    let claude_parsed: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&claude_json).unwrap()).unwrap();
    assert_eq!(claude_parsed["theme"], serde_json::json!("dark"));

    let cli_args = antigravity_cli_add_args(exe);
    assert_eq!(
        cli_args,
        vec![
            "mcp",
            "add",
            "-t",
            "stdio",
            "cad2bambu",
            "--",
            r"C:\Program Files\cad2bambu\cad2bambu.exe",
            "mcp"
        ]
    );
}

#[test]
fn non_destructive_codex_toml_merge_preserves_comments_and_other_servers() {
    let temp = tempdir().unwrap();
    let toml_path = temp.path().join("config.toml");
    let original = "# comentario del usuario\nmodel = \"gpt-5-codex\"\n\n[mcp_servers.otro]\n# otro comentario importante\ncommand = \"otro.exe\"\nargs = [\"--stdio\"]\n";
    fs::write(&toml_path, original).unwrap();

    let exe = Path::new(r"C:\Program Files\cad2bambu\cad2bambu.exe");
    merge_codex_toml(&toml_path, exe).unwrap();

    let updated = fs::read_to_string(&toml_path).unwrap();
    assert!(updated.contains("# comentario del usuario"));
    assert!(updated.contains("# otro comentario importante"));
    assert!(updated.contains("[mcp_servers.otro]"));
    assert!(updated.contains("[mcp_servers.cad2bambu]"));

    let doc: toml_edit::DocumentMut = updated.parse().unwrap();
    assert_eq!(
        doc["mcp_servers"]["otro"]["command"].as_str(),
        Some("otro.exe")
    );
    assert_eq!(
        doc["mcp_servers"]["cad2bambu"]["command"].as_str(),
        Some(r"C:\Program Files\cad2bambu\cad2bambu.exe")
    );
    let args: Vec<&str> = doc["mcp_servers"]["cad2bambu"]["args"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v.as_str())
        .collect();
    assert_eq!(args, vec!["mcp"]);
}

#[test]
fn anti_beta_guard_rejects_beta_and_bambu_connect_and_chatgpt_beta() {
    let mut beta_manifest = StableManifest::verified_baseline();
    beta_manifest.components[0].version = "2.5.6-beta.1".into();
    let err = validate_stable_manifest(&beta_manifest).unwrap_err();
    assert_eq!(err.code, ErrorCode::ValidationFailed);

    let mut connect_manifest = StableManifest::verified_baseline();
    connect_manifest.components.push(ComponentVersion {
        id: "bambu_connect".into(),
        name: "Bambu Connect".into(),
        version: "v2.7.1-beta.12".into(),
        prerelease: false,
        package_id: None,
        note: None,
        official_url: "https://bambulab.com".into(),
    });
    assert!(validate_stable_manifest(&connect_manifest).is_err());

    let mut chatgpt_beta = StableManifest::verified_baseline();
    chatgpt_beta.components.push(ComponentVersion {
        id: "chatgpt_beta".into(),
        name: "ChatGPT Beta".into(),
        version: "1.0.0".into(),
        prerelease: false,
        package_id: Some("9N8CJ4W95TBZ".into()),
        note: None,
        official_url: "https://apps.microsoft.com/detail/9N8CJ4W95TBZ".into(),
    });
    assert!(validate_stable_manifest(&chatgpt_beta).is_err());
}

#[test]
fn every_step_is_tried_and_the_new_check_decides_what_is_missing() {
    let _language = use_in_this_thread(Language::Es);
    let step = |id: &str| InstallStep {
        id: id.into(),
        title: format!("Programa {id}"),
        command: format!("instalar {id}"),
        official_url: "https://ejemplo.test".into(),
        manual_steps: vec!["a mano".into()],
    };
    let attempted = ["roto", "ya-estaba", "sin-rastro", "bien", "sin-winget"].map(step);
    let mut runner = MockCommandRunner::default();
    for (id, answer) in [
        ("roto", fails(1603)),
        ("ya-estaba", fails(-1978335189)),
        ("sin-winget", Err("no se pudo ejecutar".into())),
    ] {
        runner.responses.insert(format!("instalar {id}"), answer);
    }

    let failures = run_steps(&attempted, &runner);
    assert_eq!(runner.executed_commands().len(), attempted.len());
    let after = InstallPlan {
        steps: vec![step("roto"), step("sin-rastro"), step("sin-winget")],
        manual_only_guides: vec![],
    };
    let reasons: Vec<_> = after
        .into_missing(&attempted, &failures)
        .into_iter()
        .map(|guide| (guide.id, guide.failure_reason.unwrap()))
        .collect();
    assert_eq!(
        reasons,
        [
            (
                "roto",
                "no se pudo terminar la instalación. Vuelve a intentarlo; si no tienes internet, conéctate antes.\n  Detalle técnico: código 1603. detalle del instalador"
            ),
            (
                "sin-rastro",
                "su instalador terminó sin error, pero todavía no aparece en tu PC"
            ),
            ("sin-winget", "no se pudo ejecutar"),
        ]
        .map(|(id, why)| (id.to_string(), why.to_string()))
    );

    let untouched = InstallPlan {
        steps: vec![step("roto")],
        manual_only_guides: vec![],
    };
    let declined = untouched.into_missing(&[], &StepFailures::new());
    assert_eq!(declined[0].failure_reason, None);
    assert_eq!(declined[0].manual_steps, ["a mano"]);
}

#[test]
fn winget_codes_say_what_to_do() {
    let _language = use_in_this_thread(Language::Es);
    let step = InstallStep {
        id: "x".into(),
        title: "X".into(),
        command: "x".into(),
        official_url: String::new(),
        manual_steps: vec![],
    };
    for (code, clue) in [
        (-1978335189, "actualízala"),
        (-1978335135, "actualízala"),
        (-1978334963, "actualízala"),
        (-1978334967, "reinícialo"),
        (-1978334966, "reinícialo"),
        (-1978334965, "reinícialo"),
        (-1978334974, "espera"),
        (-1978334969, "internet"),
        (-1978334964, "canceló"),
        (-1978334961, "organización"),
        (-1978335174, "organización"),
    ] {
        let mut runner = MockCommandRunner::default();
        runner.responses.insert("x".into(), fails(code));
        let failures = run_steps(std::slice::from_ref(&step), &runner);
        assert!(failures["x"].contains(clue), "{code}: {}", failures["x"]);
        assert!(failures["x"].contains(&code.to_string()));
    }
}

#[test]
fn applies_persistent_cad_telemetry_and_update_opt_out() {
    let install_dir = Path::new(r"C:\Program Files\cad2bambu");
    let probe = MockSystemProbe::healthy_windows_default(install_dir);
    let cad_exe = cad_exe(install_dir);

    let report = apply_cad_privacy_hardening(&probe, &cad_exe).unwrap();
    assert_eq!(report.persistent_env_vars.len(), 3);
    assert!(
        report
            .persistent_env_vars
            .contains(&("CAD_TELEMETRY".into(), "0".into()))
    );
    assert!(
        report
            .persistent_env_vars
            .contains(&("CAD_UPDATE_CHECK".into(), "0".into()))
    );
    assert!(
        report
            .persistent_env_vars
            .contains(&("DO_NOT_TRACK".into(), "1".into()))
    );

    let recorded = probe.recorded_commands();
    assert_eq!(recorded.len(), 5);
    assert_eq!(recorded[0][1..], ["telemetry", "off"]);
    assert_eq!(recorded[1][1..], ["update", "auto", "off"]);
    for (command, expected) in recorded[2..].iter().zip([
        "SetEnvironmentVariable('CAD_TELEMETRY', '0', 'User')",
        "SetEnvironmentVariable('CAD_UPDATE_CHECK', '0', 'User')",
        "SetEnvironmentVariable('DO_NOT_TRACK', '1', 'User')",
    ]) {
        assert_eq!(command[0], "powershell");
        assert!(command.last().unwrap().contains(expected), "{command:?}");
    }
}

/// Las mismas órdenes, pero sobre las variables de un proceso propio y no las de la persona.
#[test]
fn a_variable_the_person_already_had_is_not_changed() {
    let install_dir = Path::new(r"C:\Program Files\cad2bambu");
    let probe = MockSystemProbe::healthy_windows_default(install_dir);
    apply_cad_privacy_hardening(&probe, &cad_exe(install_dir)).unwrap();
    let recorded = probe.recorded_commands();
    let set: Vec<String> = recorded[2..]
        .iter()
        .map(|command| command.last().unwrap().replace("'User'", "'Process'"))
        .collect();
    let script = format!(
        "{}; \"$env:CAD_TELEMETRY $env:CAD_UPDATE_CHECK $env:DO_NOT_TRACK\"",
        set.join("; ")
    );
    let out = std::process::Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", &script])
        .env("CAD_TELEMETRY", "suya")
        .env_remove("CAD_UPDATE_CHECK")
        .env_remove("DO_NOT_TRACK")
        .output()
        .unwrap();
    let shown = String::from_utf8_lossy(&out.stdout);
    assert_eq!(shown.trim(), "suya 0 1");
}

#[test]
fn merge_json_rejects_corrupt_json_instead_of_clobbering() {
    let temp = tempdir().unwrap();
    let corrupt_path = temp.path().join("corrupt.json");
    fs::write(&corrupt_path, "{ inválido").unwrap();
    let err = merge_mcp_servers_json(&corrupt_path, Path::new("cad2bambu.exe")).unwrap_err();
    assert_eq!(err.code, ErrorCode::ConfigError);
}

#[test]
fn install_plan_from_preflight_executes_selected_installers_when_confirmed() {
    let install_dir = Path::new(r"C:\Program Files\cad2bambu");
    let mut probe = MockSystemProbe::healthy_windows_default(install_dir);
    probe.remove_file(Path::new(r"C:\Windows\System32\vcruntime140.dll"));
    probe.remove_file(Path::new(r"C:\Program Files\Bambu Studio\bambu-studio.exe"));

    let selected = vec![AgentClientKind::ClaudeCli];
    let report = run_preflight(
        &probe,
        &PreflightConfig {
            target_install_dir: install_dir.to_path_buf(),
            selected_clients: selected.clone(),
        },
    );
    assert!(!report.all_passed);

    let plan = InstallPlan::from_preflight(&report, &selected);
    assert_eq!(plan.steps.len(), 2);

    let runner = MockCommandRunner::default();
    assert!(run_steps(&plan.steps, &runner).is_empty());
    assert_eq!(runner.executed_commands().len(), 2);
}

#[test]
fn detects_bambu_env_override_and_rejects_non_agpl_or_beta_cad() {
    let install_dir = Path::new(r"C:\Program Files\cad2bambu");
    let mut probe = MockSystemProbe::healthy_windows_default(install_dir);
    probe.remove_file(Path::new(r"C:\Program Files\Bambu Studio\bambu-studio.exe"));
    probe.set_env(
        "CAD2BAMBU_BAMBU_EXE",
        r"D:\herramientas\bambu-studio\bambu-studio.exe",
    );
    probe.add_file(r"D:\herramientas\bambu-studio\bambu-studio.exe", "exe");
    probe.add_file(
        r"D:\herramientas\bambu-studio\resources\profiles\BBL\machine\Bambu Lab P2S 0.4 nozzle.json",
        "{}",
    );

    let cfg = PreflightConfig {
        target_install_dir: install_dir.to_path_buf(),
        selected_clients: vec![AgentClientKind::ClaudeCli],
    };
    assert!(run_preflight(&probe, &cfg).all_passed);

    probe.add_file_path(
        &install_dir.join("orca-slicer").join("LICENSE.txt"),
        "MIT License",
    );
    let bad_license = run_preflight(&probe, &cfg);
    assert!(!bad_license.checks[5].passed);

    probe.add_file_path(
        &install_dir.join("orca-slicer").join("LICENSE.txt"),
        "GNU AFFERO GENERAL PUBLIC LICENSE",
    );
    let cad_path = cad_exe(install_dir);
    probe.set_command_response(
        &format!("{} --version", cad_path.display()),
        Ok(CommandOutput {
            success: true,
            status_code: Some(0),
            stdout: "cad 0.12.0-beta.1\n".into(),
            stderr: String::new(),
        }),
    );
    let beta_cad = run_preflight(&probe, &cfg);
    assert!(!beta_cad.checks[5].passed);
}

#[test]
fn codex_toml_update_is_idempotent_and_keeps_comments() {
    let temp = tempdir().unwrap();
    let toml_path = temp.path().join("config.toml");
    fs::write(
        &toml_path,
        "# cabecera\n[mcp_servers.cad2bambu]\n# nota interna\ncommand = \"old.exe\"\nargs = [\"old\"]\n",
    )
    .unwrap();

    merge_codex_toml(&toml_path, Path::new(r"C:\New\cad2bambu.exe")).unwrap();
    let text = fs::read_to_string(&toml_path).unwrap();
    assert!(text.contains("# cabecera"));
    assert!(text.contains("# nota interna"));
    let doc: toml_edit::DocumentMut = text.parse().unwrap();
    assert_eq!(
        doc["mcp_servers"]["cad2bambu"]["command"].as_str(),
        Some(r"C:\New\cad2bambu.exe")
    );
}

#[test]
fn windows_system_probe_reads_real_os_and_disk_space() {
    use cad2bambu_setup::preflight::{SystemProbe, WindowsSystemProbe};

    let probe = WindowsSystemProbe::new();
    let os = probe.os_info();
    assert!(os.is_windows_10_or_11);
    assert_eq!(os.arch, "x86_64");
    let free = probe.free_disk_bytes(&std::env::temp_dir()).unwrap();
    assert!(free > 0);
}

fn answered_with(stderr: &str) -> Result<CommandOutput, String> {
    Ok(CommandOutput {
        success: false,
        status_code: Some(2),
        stdout: String::new(),
        stderr: stderr.into(),
    })
}

/// Lo que dice un programa en inglés va entero, pero aparte de lo que se le explica a la persona.
#[test]
fn what_a_program_says_goes_apart_from_the_explanation() {
    const RAW: &str = "error: Failed to create Python minor version link directory\n  cause: The path cannot be traversed because it contains an untrusted mount point. (os error 448)";
    let check_shape = |shown: &str, label: &str| {
        let (plain, detail) = shown
            .split_once(label)
            .unwrap_or_else(|| panic!("falta {label:?} en {shown}"));
        for line in RAW.lines().map(str::trim) {
            assert!(!plain.contains(line), "{shown}");
            assert!(detail.contains(line), "{shown}");
        }
    };
    let install_dir = Path::new(r"C:\cad2bambu");
    let cfg = PreflightConfig {
        target_install_dir: install_dir.to_path_buf(),
        selected_clients: vec![],
    };
    let cad = cad_exe(install_dir);
    let version = format!("{} --version", cad.display());

    for (language, label) in [
        (Language::Es, "Detalle técnico: "),
        (Language::En, "Technical detail: "),
    ] {
        let _language = use_in_this_thread(language);

        let mut probe = MockSystemProbe::healthy_windows_default(install_dir);
        probe.remove_file(&cad);
        let plan = InstallPlan::from_preflight(&run_preflight(&probe, &cfg), &[]);
        let mut runner = MockCommandRunner::default();
        runner
            .responses
            .insert(plan.steps[0].command.clone(), answered_with(RAW));
        let failures = run_steps(&plan.steps, &runner);
        check_shape(&failures["cad_tool"], label);

        let mut probe = MockSystemProbe::healthy_windows_default(install_dir);
        probe.set_command_response(&version, answered_with(RAW));
        check_shape(&run_preflight(&probe, &cfg).checks[5].detail, label);

        let mut probe = MockSystemProbe::healthy_windows_default(install_dir);
        let telemetry = format!("{} telemetry off", cad.display());
        probe.set_command_response(&telemetry, answered_with(RAW));
        let err = apply_cad_privacy_hardening(&probe, &cad).unwrap_err();
        check_shape(&err.message, label);
    }
}

/// Quien instala cad2bambu no sabe de carpetas ni de órdenes. El inventario de versiones no cuenta:
/// `setup` no lo enseña.
#[test]
fn a_failed_setup_shows_no_folders_nor_commands() {
    for language in [Language::Es, Language::En] {
        let _language = use_in_this_thread(language);
        for text in everything_shown_when_all_checks_fail() {
            for technical in [
                r"C:\",
                "PowerShell",
                "winget install",
                "cad2bambu setup",
                "$env:",
                "CAD2BAMBU_",
            ] {
                assert!(!text.contains(technical), "{technical:?} en {text}");
            }
        }
    }
}

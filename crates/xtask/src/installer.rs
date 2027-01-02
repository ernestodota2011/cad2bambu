use std::path::{Path, PathBuf};
use std::{fs, io};

pub const SCRIPT: &str = "installer/cad2bambu.iss";
pub const UV_EXE_VAR: &str = "CAD2BAMBU_UV_EXE";
pub const ISCC_VAR: &str = "CAD2BAMBU_ISCC";
pub const CAD_EXE_VAR: &str = "CAD2BAMBU_CAD_EXE";
pub const UV_VERSION: &str = "0.14.0";
pub const CAD_VERSION: &str = "0.11.30";

type Env<'a> = &'a dyn Fn(&str) -> Option<String>;

#[derive(Debug, PartialEq)]
pub struct Sources {
    pub uv_exe: PathBuf,
    pub cad_exe: PathBuf,
}

pub fn sources(env: Env) -> Result<Sources, String> {
    let mut missing = Vec::new();
    let mut program = |var: &str, what: &str| {
        let exe = source_path(env, var, what, &mut missing)?;
        if !exe.is_file() {
            missing.push(format!("{var}: no existe {}", exe.display()));
        }
        Some(exe)
    };
    let uv_exe = program(UV_EXE_VAR, "uv.exe 0.14.0, el oficial");
    let cad_exe = program(CAD_EXE_VAR, "cad.exe 0.11.30, el que instala setup");
    match (uv_exe, cad_exe) {
        (Some(uv_exe), Some(cad_exe)) if missing.is_empty() => Ok(Sources { uv_exe, cad_exe }),
        _ => Err(missing.join("\n")),
    }
}

fn source_path(env: Env, var: &str, what: &str, missing: &mut Vec<String>) -> Option<PathBuf> {
    let value = env(var).filter(|value| !value.trim().is_empty());
    let path = value.and_then(|value| std::path::absolute(value.trim()).ok());
    if path.is_none() {
        missing.push(format!("define {var} con la ruta de {what}"));
    }
    path
}

/// `reported` es lo que responde el programa a `--version`.
pub fn check_version(var: &str, expected: &str, reported: &str) -> Result<(), String> {
    if reported.split_whitespace().nth(1) == Some(expected) {
        Ok(())
    } else {
        Err(format!(
            "{var} debe ser la versión {expected} (detectado: {})",
            reported.trim()
        ))
    }
}

/// Quita el instalador de una compilación anterior y su firma: si esta falla, no queda uno viejo que
/// firmar o publicar por error.
pub fn discard_previous(folder: &Path, version: &str) -> Result<(), String> {
    for name in [
        setup_name(version),
        format!("{}.minisig", setup_name(version)),
    ] {
        let old = folder.join(name);
        match fs::remove_file(&old) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => {
                return Err(format!("{}: {e}", old.display()));
            }
            _ => {}
        }
    }
    Ok(())
}

pub fn setup_name(version: &str) -> String {
    format!("cad2bambu-setup-{version}-x64.exe")
}

/// Las pruebas marcadas con `#[ignore]` porque usan los programas de verdad. El aviso de Windows queda
/// fuera: solo comprueba algo si además se define su variable.
pub const REAL_TOOL_TESTS: &[&str] = &[
    "test",
    "--locked",
    "--package",
    "cad2bambu-core",
    "--lib",
    "--",
    "--ignored",
    "--test-threads=1",
    "--skip",
    "real_toast_is_recorded_by_windows",
];

/// Instalan, actualizan y desinstalan en carpetas temporales, con otra identidad, y cierran y vuelven
/// a abrir apps de mentira.
pub const INSTALLER_TESTS: &[&str] = &[
    "test",
    "--locked",
    "--package",
    "cad2bambu-setup",
    "--test",
    "windows_installer",
    "--test",
    "close_apps",
    "--",
    "--ignored",
];

/// `cargo test` también termina bien cuando no encuentra ninguna prueba.
pub fn check_installer_ran(report: &str) -> Result<(), String> {
    if report
        .lines()
        .any(|line| line.starts_with("test ") && line.ends_with("... ok"))
    {
        Ok(())
    } else {
        Err(format!(
            "no corrió ninguna prueba de instalación:\n{report}"
        ))
    }
}

/// Lo mismo, con cada programa de verdad.
pub fn check_real_tools_ran(report: &str) -> Result<(), String> {
    for (module, tools) in [("cad", "cad"), ("converter", "Bambu Studio")] {
        let prefix = format!("test {module}::");
        let passed = |line: &str| line.starts_with(&prefix) && line.ends_with("... ok");
        if !report.lines().any(passed) {
            return Err(format!(
                "no corrió ninguna prueba con {tools} de verdad:\n{report}"
            ));
        }
    }
    Ok(())
}

pub fn find_iscc(env: Env, exists: &dyn Fn(&Path) -> bool) -> Result<PathBuf, String> {
    if let Some(path) = env(ISCC_VAR).map(PathBuf::from) {
        return if exists(&path) {
            Ok(path)
        } else {
            Err(format!("{ISCC_VAR}: no existe {}", path.display()))
        };
    }
    let candidates: Vec<PathBuf> = [
        ("LOCALAPPDATA", r"Programs\Inno Setup 7\ISCC.exe"),
        ("ProgramFiles", r"Inno Setup 7\ISCC.exe"),
        ("ProgramFiles(x86)", r"Inno Setup 7\ISCC.exe"),
    ]
    .into_iter()
    .filter_map(|(var, tail)| Some(Path::new(&env(var)?).join(tail)))
    .collect();
    candidates
        .iter()
        .find(|path| exists(path))
        .cloned()
        .ok_or_else(|| {
            format!(
                "no se encontró Inno Setup 7 (ISCC.exe). Instálalo desde https://jrsoftware.org/isdl.php o define {ISCC_VAR}. Rutas revisadas:\n{}",
                candidates
                    .iter()
                    .map(|path| format!("  {}", path.display()))
                    .collect::<Vec<_>>()
                    .join("\n")
            )
        })
}

/// En un Windows limpio falta VCRUNTIME140.dll, y justo `cad2bambu setup` es quien la instala.
pub fn needs_vc_runtime(exe: &[u8]) -> bool {
    exe.windows(b"VCRUNTIME140.dll\0".len())
        .any(|window| window == b"VCRUNTIME140.dll\0")
}

#[cfg(test)]
mod tests {
    use super::*;

    const ISS: &str = include_str!("../../../installer/cad2bambu.iss");
    const VERSIONS: &str = include_str!("../../cad2bambu-setup/src/versions.rs");

    #[test]
    fn missing_sources_are_all_named_at_once() {
        let err = sources(&|_| None).unwrap_err();
        assert!(
            [UV_EXE_VAR, CAD_EXE_VAR]
                .iter()
                .all(|var| err.contains(&format!("define {var} "))),
            "{err}"
        );

        let empty = std::env::temp_dir().join("cad2bambu-programa-inexistente");
        let err = sources(&|_| Some(empty.to_string_lossy().into_owned())).unwrap_err();
        for var in [UV_EXE_VAR, CAD_EXE_VAR] {
            assert!(err.contains(&format!("{var}: no existe")), "{err}");
        }
    }

    #[test]
    fn only_the_pinned_versions_are_packaged_and_tested() {
        let uv = |reported| check_version(UV_EXE_VAR, UV_VERSION, reported);
        assert!(uv("uv 0.14.0 (5fa93ac02 2026-12-17)\n").is_ok());
        assert!(uv("uv 0.14.01\n").is_err());
        assert!(uv("").is_err());
        assert!(check_version(CAD_EXE_VAR, CAD_VERSION, "cad 0.11.30\n").is_ok());
        for (name, version) in [("uv", UV_VERSION), ("cad", CAD_VERSION)] {
            assert!(VERSIONS.replace("\r\n", "\n").contains(&format!(
                "name: \"{name}\".into(),\n                    version: \"{version}\""
            )));
        }
    }

    #[test]
    fn the_installer_needs_a_passed_test_with_each_real_tool() {
        let cad = "test cad::tests::the_cat ... ok";
        let slicers = "test converter::tests::the_real_slicers ... ok";
        let report = |lines: &[&str]| format!("running 2 tests\n{}\n\n", lines.join("\n"));
        assert!(check_real_tools_ran(&report(&[cad, slicers])).is_ok());
        for (lines, missing) in [
            (&[][..], "cad de verdad"),
            (&[slicers], "cad de verdad"),
            (&[cad], "Bambu Studio de verdad"),
            (
                &[cad, "test converter::tests::the_real_slicers ... ignored"],
                "Bambu Studio de verdad",
            ),
        ] {
            let err = check_real_tools_ran(&report(lines)).unwrap_err();
            assert!(err.contains(missing), "{err}");
        }
    }

    #[test]
    fn the_installer_needs_a_passed_installation_test() {
        assert!(check_installer_ran("running 1 test\ntest it_installs ... ok\n").is_ok());
        for report in ["running 0 tests\n", "test it_installs ... ignored\n"] {
            assert!(check_installer_ran(report).is_err(), "{report}");
        }
    }

    #[test]
    fn missing_iscc_explains_how_to_fix_it() {
        let env = |var: &str| (var == "LOCALAPPDATA").then(|| r"C:\L".to_string());
        let err = find_iscc(&env, &|_| false).unwrap_err();
        assert!(
            err.contains("jrsoftware.org") && err.contains(r"C:\L\Programs"),
            "{err}"
        );
        assert_eq!(
            find_iscc(&env, &|_| true).unwrap(),
            Path::new(r"C:\L\Programs\Inno Setup 7\ISCC.exe")
        );
    }

    #[test]
    fn detects_the_dynamic_vc_runtime() {
        assert!(needs_vc_runtime(b"..VCRUNTIME140.dll\0.."));
        assert!(!needs_vc_runtime(b"..vcruntime140.dll (x64).."));
    }

    #[test]
    fn script_texts_exist_in_both_languages_without_a_bom() {
        assert!(!ISS.contains('\u{feff}'));
        let keys = |prefix: &str| -> Vec<&str> {
            ISS.lines()
                .filter_map(|line| line.strip_prefix(prefix)?.split('=').next())
                .collect()
        };
        assert!(!keys("en.").is_empty());
        assert_eq!(keys("en."), keys("es."));
        for line in ISS
            .lines()
            .filter(|line| line.contains("GroupDescription:"))
        {
            assert!(line.contains("GroupDescription: \"{cm:"), "{line}");
        }
    }

    #[test]
    fn script_ships_the_generated_license_texts() {
        let entry = format!(r"..\dist\{}", crate::licenses::FILE);
        assert!(
            ISS.lines()
                .any(|line| line.starts_with("Source:") && line.contains(&entry))
        );
    }

    fn starts_in_own_program(text: &str, field: &str) -> bool {
        text.strip_prefix(field).is_some_and(|path| {
            (path.starts_with("{app}") || path.starts_with("{cmd}")) && !path.contains("..")
        })
    }

    fn writes_beyond_the_user(script: &str) -> Vec<&str> {
        let own_folders = [
            "{app}",
            "{autoprograms}",
            "{#DatosPanel}",
            "{code:StateDir}",
        ];
        let mut section = "";
        let mut beyond = Vec::new();
        for line in script.lines().map(str::trim) {
            if line.starts_with('[') {
                section = line;
            }
            let target = match section {
                "[Files]" => "DestDir: \"",
                "[INI]" => "Filename: \"",
                "[Dirs]" | "[Icons]" | "[InstallDelete]" | "[UninstallDelete]" => "Name: \"",
                _ => "",
            };
            let is_entry = !line.is_empty() && !line.starts_with([';', '[', '#']);
            let elsewhere = is_entry
                && !target.is_empty()
                && !line.split(target).nth(1).is_some_and(|path| {
                    own_folders.iter().any(|own| path.starts_with(own)) && !path.contains("..")
                });
            let for_everyone =
                (is_entry && section == "[Registry]" && !line.starts_with("Root: HKCU"))
                    || line
                        .split("HKEY_")
                        .skip(1)
                        .any(|key| !key.starts_with("CURRENT_USER"));
            let moved = line.starts_with("DefaultDirName=")
                && line != r"DefaultDirName={autopf}\{#MyAppName}";
            let foreign_program = is_entry
                && matches!(section, "[Run]" | "[UninstallRun]")
                && !starts_in_own_program(line, "Filename: \"");
            // En [Code] todas las carpetas salen de la de cad2bambu.
            let foreign_folder = section == "[Code]"
                && !line
                    .split("ExpandConstant('")
                    .skip(1)
                    .all(|path| starts_in_own_program(path, "") || path.starts_with("{param:"));
            let as_administrator = line.starts_with("PrivilegesRequiredOverridesAllowed")
                || line.contains("Verb: ")
                || line.contains("ShellExec")
                || (line.starts_with("PrivilegesRequired=") && line != "PrivilegesRequired=lowest");
            if elsewhere
                || for_everyone
                || moved
                || foreign_program
                || foreign_folder
                || as_administrator
            {
                beyond.push(line);
            }
        }
        beyond
    }

    #[test]
    fn script_without_redirection_guard_only_writes_in_the_users_own_folders() {
        assert!(ISS.lines().any(|line| line == "PrivilegesRequired=lowest"));
        assert_eq!(writes_beyond_the_user(ISS), Vec::<&str>::new());
        for (section, line) in [
            ("[Files]", r#"Source: "a"; DestDir: "{sys}""#),
            ("[Files]", r#"Source: "a"; DestDir: "{app}\..\otra""#),
            ("[Dirs]", r#"Name: "{commonappdata}\cad2bambu""#),
            ("[INI]", r#"Filename: "{win}\a.ini"; Section: "a""#),
            ("[InstallDelete]", r#"Type: files; Name: "{win}\a""#),
            ("[Registry]", r#"Root: HKLM; Subkey: "a""#),
            (
                "[Run]",
                r#"Filename: "{app}\a.exe"; Verb: runas; Flags: shellexec"#,
            ),
            ("[Run]", r#"Filename: "{sys}\a.exe""#),
            ("[UninstallRun]", r#"Filename: "{app}\..\a.exe""#),
            (
                "[Code]",
                r"DelTree(ExpandConstant('{win}\a'), True, True, True);",
            ),
            (
                "[Code]",
                r"RegWriteStringValue(HKEY_LOCAL_MACHINE, 'a', 'b', 'c');",
            ),
            ("[Code]", "ShellExec('runas', A, '', '', 0, ewNoWait, E);"),
            ("[Setup]", r"DefaultDirName={commonpf}\cad2bambu"),
            ("[Setup]", "PrivilegesRequired=admin"),
            ("[Setup]", "PrivilegesRequiredOverridesAllowed=dialog"),
        ] {
            let script = format!("{section}\n{line}\n");
            assert_eq!(writes_beyond_the_user(&script), [line]);
        }
    }

    #[test]
    fn a_failed_build_leaves_no_old_installer_to_sign() {
        let folder = std::env::temp_dir().join(format!("xtask-instalador-{}", std::process::id()));
        fs::create_dir_all(&folder).unwrap();
        let [old, signature, other] = ["1.2.3-x64.exe", "1.2.3-x64.exe.minisig", "1.2.2-x64.exe"]
            .map(|end| folder.join(format!("cad2bambu-setup-{end}")));
        for file in [&old, &signature, &other] {
            fs::write(file, "viejo").unwrap();
        }
        discard_previous(&folder, "1.2.3").unwrap();
        assert!(!old.exists() && !signature.exists() && other.exists());
        discard_previous(&folder, "1.2.3").unwrap();
        fs::create_dir(&old).unwrap();
        assert!(discard_previous(&folder, "1.2.3").is_err());
        fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn script_never_skips_a_component_silently() {
        assert!(!ISS.contains("skipifsourcedoesntexist"));
        for line in ISS.lines().filter(|line| line.starts_with("Filename:")) {
            assert!(line.starts_with("Filename: \"{"), "ruta relativa: {line}");
        }
    }
}

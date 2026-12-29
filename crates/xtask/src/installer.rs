use std::path::{Path, PathBuf};

pub const SCRIPT: &str = "installer/cad2bambu.iss";
pub const ORCA_DIR_VAR: &str = "CAD2BAMBU_ORCA_DIR";
pub const UV_EXE_VAR: &str = "CAD2BAMBU_UV_EXE";
pub const ISCC_VAR: &str = "CAD2BAMBU_ISCC";
pub const UV_VERSION: &str = "0.14.0";
const ORCA_FILES: &[&str] = &["orca-slicer.exe", "vcruntime140.dll", "LICENSE.txt"];

type Env<'a> = &'a dyn Fn(&str) -> Option<String>;

#[derive(Debug, PartialEq)]
pub struct Sources {
    pub orca_dir: PathBuf,
    pub uv_exe: PathBuf,
}

pub fn sources(env: Env) -> Result<Sources, String> {
    let mut missing = Vec::new();
    let orca_dir = source_path(
        env,
        ORCA_DIR_VAR,
        "la carpeta de OrcaSlicer 2.5.5 portable",
        &mut missing,
    );
    if let Some(dir) = &orca_dir {
        for file in ORCA_FILES {
            if !dir.join(file).is_file() {
                missing.push(format!(
                    "{ORCA_DIR_VAR}: falta {}",
                    dir.join(file).display()
                ));
            }
        }
    }
    let uv_exe = source_path(env, UV_EXE_VAR, "el uv.exe 0.14.0 oficial", &mut missing);
    if let Some(exe) = uv_exe.as_ref().filter(|exe| !exe.is_file()) {
        missing.push(format!("{UV_EXE_VAR}: no existe {}", exe.display()));
    }
    match (orca_dir, uv_exe) {
        (Some(orca_dir), Some(uv_exe)) if missing.is_empty() => Ok(Sources { orca_dir, uv_exe }),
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

pub fn check_uv_version(reported: &str) -> Result<(), String> {
    if reported.split_whitespace().nth(1) == Some(UV_VERSION) {
        Ok(())
    } else {
        Err(format!(
            "{UV_EXE_VAR} debe ser uv {UV_VERSION} (detectado: {})",
            reported.trim()
        ))
    }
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
            err.contains(ORCA_DIR_VAR) && err.contains(UV_EXE_VAR),
            "{err}"
        );

        let empty = std::env::temp_dir().join("cad2bambu-orca-inexistente");
        let err = sources(&|_| Some(empty.to_string_lossy().into_owned())).unwrap_err();
        for file in ORCA_FILES {
            assert!(err.contains(file), "{err}");
        }
    }

    #[test]
    fn only_the_pinned_uv_is_packaged() {
        assert!(check_uv_version("uv 0.14.0 (5fa93ac02 2026-12-17)\n").is_ok());
        assert!(check_uv_version("uv 0.14.01\n").is_err());
        assert!(check_uv_version("").is_err());
        assert!(VERSIONS.replace("\r\n", "\n").contains(&format!(
            "name: \"uv\".into(),\n                    version: \"{UV_VERSION}\""
        )));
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

    #[test]
    fn script_never_skips_a_component_silently() {
        assert!(!ISS.contains("skipifsourcedoesntexist"));
        for line in ISS.lines().filter(|line| line.starts_with("Filename:")) {
            assert!(line.starts_with("Filename: \"{"), "ruta relativa: {line}");
        }
    }
}

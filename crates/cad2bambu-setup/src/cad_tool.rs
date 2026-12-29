use cad2bambu_core::tr;
use std::path::{Path, PathBuf};

pub const CAD_VERSION: &str = "0.11.30";
pub const CAD_STEP_ID: &str = "cad_tool";

/// `cad` arma su núcleo geométrico sobre Python 3.14; con una línea más nueva descargaría otro
/// intérprete en el primer uso.
pub const CAD_PYTHON: &str = "3.14";

fn cad_root(base: &Path) -> PathBuf {
    base.join("tools").join("cad")
}

pub fn cad_exe(base: &Path) -> PathBuf {
    cad_root(base).join(".bin").join("cad.exe")
}

pub fn install_command(uv_exe: &Path, base: &Path) -> String {
    let root = cad_root(base);
    // Sin `UV_PYTHON_INSTALL_DIR`, uv dejaría el intérprete en la carpeta global del usuario.
    let dirs = [
        ("UV_TOOL_DIR", ".uv-tools"),
        ("UV_CACHE_DIR", ".uv-cache"),
        ("UV_TOOL_BIN_DIR", ".bin"),
        ("UV_PYTHON_INSTALL_DIR", ".uv-python"),
    ]
    .map(|(name, dir)| format!("$env:{name}={}; ", quote(&root.join(dir))))
    .concat();
    format!(
        "{dirs}& {} tool install 'cad=={CAD_VERSION}' --python {CAD_PYTHON} --managed-python --force --no-config --no-progress",
        quote(uv_exe)
    )
}

pub fn manual_steps(uv_exe: &Path, base: &Path) -> Vec<String> {
    vec![
        tr!(
            es: "Abre PowerShell (menú Inicio, escribe PowerShell) con conexión a internet.",
            en: "Open PowerShell (Start menu, type PowerShell) with an internet connection.",
        ),
        tr!(
            es: "Copia y pega esta línea completa: {}",
            en: "Copy and paste this whole line: {}",
            install_command(uv_exe, base),
        ),
        tr!(
            es: "Comprueba el resultado con: & {} --version (debe responder cad {CAD_VERSION}).",
            en: "Check the result with: & {} --version (it must answer cad {CAD_VERSION}).",
            quote(&cad_exe(base)),
        ),
        tr!(
            es: "Vuelve a ejecutar cad2bambu.exe setup para apagar la telemetría de cad y registrar el MCP.",
            en: "Run cad2bambu.exe setup again to turn off cad telemetry and register the MCP server.",
        ),
    ]
}

fn quote(path: &Path) -> String {
    format!("'{}'", path.to_string_lossy().replace('\'', "''"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::versions::StableManifest;

    #[test]
    fn pinned_versions_match_the_stable_manifest() {
        let manifest = StableManifest::verified_baseline();
        assert_eq!(manifest.find("cad").unwrap().version, CAD_VERSION);
        assert!(
            manifest
                .find("python")
                .unwrap()
                .version
                .starts_with(&format!("{CAD_PYTHON}."))
        );
    }

    #[test]
    fn install_command_isolates_every_uv_folder_and_quotes_paths() {
        let base = Path::new(r"C:\Users\Ana O'Neil\cad2bambu");
        let cmd = install_command(&base.join("bin").join("uv.exe"), base);
        for expected in [
            r"$env:UV_TOOL_DIR='C:\Users\Ana O''Neil\cad2bambu\tools\cad\.uv-tools'; ",
            r"$env:UV_CACHE_DIR='C:\Users\Ana O''Neil\cad2bambu\tools\cad\.uv-cache'; ",
            r"$env:UV_TOOL_BIN_DIR='C:\Users\Ana O''Neil\cad2bambu\tools\cad\.bin'; ",
            r"$env:UV_PYTHON_INSTALL_DIR='C:\Users\Ana O''Neil\cad2bambu\tools\cad\.uv-python'; ",
            r"& 'C:\Users\Ana O''Neil\cad2bambu\bin\uv.exe' tool install 'cad==0.11.30' --python 3.14 --managed-python",
        ] {
            assert!(cmd.contains(expected), "falta {expected} en {cmd}");
        }
    }
}

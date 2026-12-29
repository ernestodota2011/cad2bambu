use crate::{CoreError, ErrorCode, ToolchainPaths, tr};
use std::env::{self, consts::EXE_SUFFIX};
use std::ffi::OsString;
use std::path::{Path, PathBuf};

const P2S_MACHINE_PROFILE_FILE: &str = "Bambu Lab P2S 0.4 nozzle.json";

#[derive(Debug, Clone, Default)]
struct EnvOverrides {
    cad_exe: Option<PathBuf>,
    bambu_exe: Option<PathBuf>,
    bambu_profiles_dir: Option<PathBuf>,
    orca_exe: Option<PathBuf>,
    uv_install_dir: Option<PathBuf>,
    uv_python_dir: Option<PathBuf>,
    uv_tool_dir: Option<PathBuf>,
    uv_cache_dir: Option<PathBuf>,
    uv_tool_bin_dir: Option<PathBuf>,
    exe_dir: Option<PathBuf>,
    local_app_data: Option<PathBuf>,
    program_files: Option<PathBuf>,
    path_var: Option<OsString>,
}

impl EnvOverrides {
    fn from_process() -> Self {
        Self {
            cad_exe: env_path("CAD2BAMBU_CAD_EXE"),
            bambu_exe: env_path("CAD2BAMBU_BAMBU_EXE"),
            bambu_profiles_dir: env_path("CAD2BAMBU_BAMBU_PROFILES_DIR"),
            orca_exe: env_path("CAD2BAMBU_ORCA_EXE"),
            uv_install_dir: env_path("UV_INSTALL_DIR"),
            uv_python_dir: env_path("UV_PYTHON_INSTALL_DIR"),
            uv_tool_dir: env_path("UV_TOOL_DIR"),
            uv_cache_dir: env_path("UV_CACHE_DIR"),
            uv_tool_bin_dir: env_path("UV_TOOL_BIN_DIR"),
            exe_dir: env::current_exe()
                .ok()
                .and_then(|p| p.parent().map(Path::to_path_buf)),
            local_app_data: env_path("LOCALAPPDATA"),
            program_files: env_path("ProgramFiles"),
            path_var: env::var_os("PATH"),
        }
    }

    /// Carpetas donde puede estar instalado cad2bambu, en orden de preferencia.
    fn install_bases(&self) -> Vec<PathBuf> {
        [&self.exe_dir]
            .into_iter()
            .flatten()
            .cloned()
            .chain(
                [&self.local_app_data, &self.program_files]
                    .into_iter()
                    .flatten()
                    .map(|dir| dir.join("cad2bambu")),
            )
            .collect()
    }
}

fn env_path(name: &str) -> Option<PathBuf> {
    env::var(name)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
}

fn exe(name: &str) -> String {
    format!("{name}{EXE_SUFFIX}")
}

impl ToolchainPaths {
    pub fn discover() -> Result<Self, CoreError> {
        Self::discover_with_env(&EnvOverrides::from_process())
    }

    /// Solo `cad`; las rutas de los laminadores quedan vacías. Para apagar su servidor cuando
    /// Bambu Studio u OrcaSlicer ya no están.
    pub(crate) fn discover_cad() -> Result<Self, CoreError> {
        Self::discover_cad_with_env(&EnvOverrides::from_process())
    }

    fn discover_cad_with_env(env: &EnvOverrides) -> Result<Self, CoreError> {
        let bases = env.install_bases();
        let on_path = env
            .path_var
            .iter()
            .flat_map(|path| env::split_paths(path).collect::<Vec<_>>())
            .map(|dir| dir.join(exe("cad")));
        let cad_exe = resolve_tool(
            env.cad_exe.as_deref(),
            "CAD2BAMBU_CAD_EXE",
            bases
                .iter()
                .map(|base| base.join("tools").join("cad").join(".bin").join(exe("cad")))
                .chain(on_path),
            "text-to-cad (cad)",
            &tr!(
                es: "Instala text-to-cad con cad2bambu-setup o define CAD2BAMBU_CAD_EXE con la ruta completa.",
                en: "Install text-to-cad with cad2bambu-setup, or set CAD2BAMBU_CAD_EXE to its full path.",
            ),
        )?;
        let detected = detect_uv_dirs(&cad_exe);
        let uv_install_dir = env.uv_install_dir.clone().or_else(|| {
            bases
                .iter()
                .map(|base| base.join("bin"))
                .find(|bin| bin.join(exe("uv")).is_file())
        });
        Ok(Self {
            cad_exe,
            uv_install_dir,
            uv_python_dir: env.uv_python_dir.clone().or(detected.python_dir),
            uv_tool_dir: env.uv_tool_dir.clone().or(detected.tool_dir),
            uv_cache_dir: env.uv_cache_dir.clone().or(detected.cache_dir),
            uv_tool_bin_dir: env.uv_tool_bin_dir.clone().or(detected.bin_dir),
            bambu_studio_exe: PathBuf::new(),
            bambu_profiles_dir: PathBuf::new(),
            orca_slicer_exe: PathBuf::new(),
        })
    }

    fn discover_with_env(env: &EnvOverrides) -> Result<Self, CoreError> {
        let cad = Self::discover_cad_with_env(env)?;

        let bambu_studio_exe = resolve_tool(
            env.bambu_exe.as_deref(),
            "CAD2BAMBU_BAMBU_EXE",
            [
                env.program_files.clone(),
                env.local_app_data.as_ref().map(|dir| dir.join("Programs")),
            ]
            .into_iter()
            .flatten()
            .map(|dir| dir.join("Bambu Studio").join(exe("bambu-studio"))),
            "Bambu Studio",
            &tr!(
                es: "Instala Bambu Studio o define CAD2BAMBU_BAMBU_EXE con la ruta al ejecutable.",
                en: "Install Bambu Studio, or set CAD2BAMBU_BAMBU_EXE to the path of its executable.",
            ),
        )?;
        let bambu_profiles_dir = match env.bambu_profiles_dir {
            Some(ref dir) => dir.clone(),
            None => bambu_studio_exe
                .parent()
                .unwrap_or(Path::new(""))
                .join("resources")
                .join("profiles")
                .join("BBL"),
        };
        let p2s_machine_profile = bambu_profiles_dir
            .join("machine")
            .join(P2S_MACHINE_PROFILE_FILE);
        if !p2s_machine_profile.is_file() {
            return Err(CoreError::new(
                ErrorCode::ConfigError,
                tr!(
                    es: "Falta el perfil base de la Bambu Lab P2S en {}",
                    en: "The base profile for the Bambu Lab P2S is missing from {}",
                    p2s_machine_profile.display(),
                ),
                tr!(
                    es: "Actualiza Bambu Studio o, si sus perfiles están en otra carpeta, define CAD2BAMBU_BAMBU_PROFILES_DIR con la ruta de 'profiles/BBL'.",
                    en: "Update Bambu Studio or, if its profiles are in another folder, set CAD2BAMBU_BAMBU_PROFILES_DIR to the path of 'profiles/BBL'.",
                ),
            ));
        }

        let orca_slicer_exe = resolve_tool(
            env.orca_exe.as_deref(),
            "CAD2BAMBU_ORCA_EXE",
            env.install_bases()
                .iter()
                .map(|base| base.join("orca-slicer").join(exe("orca-slicer"))),
            "OrcaSlicer",
            &tr!(
                es: "Instala OrcaSlicer con cad2bambu-setup o define CAD2BAMBU_ORCA_EXE.",
                en: "Install OrcaSlicer with cad2bambu-setup, or set CAD2BAMBU_ORCA_EXE.",
            ),
        )?;

        Ok(Self {
            bambu_studio_exe,
            bambu_profiles_dir,
            orca_slicer_exe,
            ..cad
        })
    }
}

fn resolve_tool(
    explicit: Option<&Path>,
    variable: &str,
    candidates: impl IntoIterator<Item = PathBuf>,
    label: &str,
    remedy: &str,
) -> Result<PathBuf, CoreError> {
    if let Some(path) = explicit {
        return if path.is_file() {
            Ok(path.to_path_buf())
        } else {
            Err(CoreError::new(
                ErrorCode::ToolNotFound,
                tr!(
                    es: "{variable} apunta a una ruta inexistente: {}",
                    en: "{variable} points to a path that does not exist: {}",
                    path.display(),
                ),
                tr!(
                    es: "Corrige {variable} o elimina la variable para usar la detección automática.",
                    en: "Fix {variable}, or remove it to use automatic detection.",
                ),
            ))
        };
    }
    candidates
        .into_iter()
        .find(|path| path.is_file())
        .ok_or_else(|| {
            CoreError::new(
                ErrorCode::ToolNotFound,
                tr!(es: "No se encontró {label}.", en: "{label} was not found."),
                remedy,
            )
        })
}

#[derive(Debug, Default)]
struct UvDirs {
    tool_dir: Option<PathBuf>,
    cache_dir: Option<PathBuf>,
    bin_dir: Option<PathBuf>,
    python_dir: Option<PathBuf>,
}

fn detect_uv_dirs(cad_exe: &Path) -> UvDirs {
    let parent = cad_exe.parent();
    let grandparent = parent.and_then(|p| p.parent());
    for base in [parent, grandparent].into_iter().flatten() {
        let uv_tools = base.join(".uv-tools");
        let uv_cache = base.join(".uv-cache");
        let uv_python = base.join(".uv-python");
        if uv_tools.is_dir() || uv_cache.is_dir() {
            let bin_candidate = base.join(".bin");
            return UvDirs {
                tool_dir: uv_tools.is_dir().then_some(uv_tools),
                cache_dir: uv_cache.is_dir().then_some(uv_cache),
                python_dir: uv_python.is_dir().then_some(uv_python),
                bin_dir: if bin_candidate.is_dir() {
                    Some(bin_candidate)
                } else {
                    parent.map(Path::to_path_buf)
                },
            };
        }
    }
    UvDirs::default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::TempDir;

    fn touch(path: &Path) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(path, b"stub").unwrap();
    }

    fn touch_p2s_profile(profiles_dir: &Path) {
        touch(&profiles_dir.join("machine").join(P2S_MACHINE_PROFILE_FILE));
    }

    /// Bambu Studio y OrcaSlicer explícitos, con nombres sin extensión como en un worker Linux.
    fn explicit_slicers(root: &Path) -> EnvOverrides {
        let bambu = root.join("bambu").join("bambu-studio");
        touch(&bambu);
        touch_p2s_profile(&root.join("bambu").join("resources/profiles/BBL"));
        let orca = root.join("orca").join("orca-slicer");
        touch(&orca);
        EnvOverrides {
            bambu_exe: Some(bambu),
            orca_exe: Some(orca),
            ..EnvOverrides::default()
        }
    }

    #[test]
    fn finds_every_tool_in_the_installed_layout() {
        let tmp = TempDir::new().unwrap();
        let base = tmp.path().join("app");
        let cad_root = base.join("tools").join("cad");
        touch(&cad_root.join(".bin").join(exe("cad")));
        fs::create_dir_all(cad_root.join(".uv-tools")).unwrap();
        fs::create_dir_all(cad_root.join(".uv-cache")).unwrap();
        fs::create_dir_all(cad_root.join(".uv-python")).unwrap();
        touch(&base.join("bin").join(exe("uv")));
        touch(&base.join("orca-slicer").join(exe("orca-slicer")));
        let studio = tmp.path().join("pf").join("Bambu Studio");
        touch(&studio.join(exe("bambu-studio")));
        touch_p2s_profile(&studio.join("resources/profiles/BBL"));

        let paths = ToolchainPaths::discover_with_env(&EnvOverrides {
            exe_dir: Some(base.clone()),
            program_files: Some(tmp.path().join("pf")),
            ..EnvOverrides::default()
        })
        .unwrap();
        assert_eq!(paths.cad_exe, cad_root.join(".bin").join(exe("cad")));
        assert_eq!(paths.uv_install_dir, Some(base.join("bin")));
        assert_eq!(paths.uv_python_dir, Some(cad_root.join(".uv-python")));
        assert_eq!(paths.uv_tool_dir, Some(cad_root.join(".uv-tools")));
        assert_eq!(paths.uv_cache_dir, Some(cad_root.join(".uv-cache")));
        assert_eq!(paths.uv_tool_bin_dir, Some(cad_root.join(".bin")));
        assert_eq!(
            paths.orca_slicer_exe,
            base.join("orca-slicer").join(exe("orca-slicer"))
        );
        assert_eq!(paths.bambu_studio_exe, studio.join(exe("bambu-studio")));
    }

    #[test]
    fn explicit_tools_and_uv_dirs_from_the_environment_win() {
        let tmp = TempDir::new().unwrap();
        let cad_root = tmp.path().join("lab");
        touch(&cad_root.join(".bin").join("cad"));
        fs::create_dir_all(cad_root.join(".uv-tools")).unwrap();
        fs::create_dir_all(cad_root.join(".uv-cache")).unwrap();
        let mut env = explicit_slicers(tmp.path());
        env.cad_exe = Some(cad_root.join(".bin").join("cad"));
        env.uv_cache_dir = Some(tmp.path().join("mi-cache"));

        let paths = ToolchainPaths::discover_with_env(&env).unwrap();
        assert_eq!(Some(paths.cad_exe), env.cad_exe);
        assert_eq!(Some(paths.bambu_studio_exe), env.bambu_exe);
        assert_eq!(Some(paths.orca_slicer_exe), env.orca_exe);
        assert_eq!(paths.uv_cache_dir, Some(tmp.path().join("mi-cache")));
        assert_eq!(paths.uv_tool_dir, Some(cad_root.join(".uv-tools")));
    }

    #[test]
    fn finds_cad_on_path_and_profiles_in_their_own_folder() {
        let tmp = TempDir::new().unwrap();
        let path_bin = tmp.path().join("path-bin");
        touch(&path_bin.join(exe("cad")));
        let mut env = explicit_slicers(tmp.path());
        env.path_var = Some(env::join_paths([&path_bin]).unwrap());
        env.bambu_profiles_dir = Some(tmp.path().join("perfiles"));

        let err = ToolchainPaths::discover_with_env(&env).unwrap_err();
        assert_eq!(err.code, ErrorCode::ConfigError);

        touch_p2s_profile(&tmp.path().join("perfiles"));
        let paths = ToolchainPaths::discover_with_env(&env).unwrap();
        assert_eq!(paths.cad_exe, path_bin.join(exe("cad")));
        assert_eq!(paths.bambu_profiles_dir, tmp.path().join("perfiles"));
        assert!(paths.uv_tool_dir.is_none());
    }

    #[test]
    fn missing_tools_are_errors_even_on_a_development_machine() {
        let tmp = TempDir::new().unwrap();
        let mut env = explicit_slicers(tmp.path());
        let err = ToolchainPaths::discover_with_env(&env).unwrap_err();
        assert_eq!(err.code, ErrorCode::ToolNotFound);

        touch(&tmp.path().join("cad"));
        env.cad_exe = Some(tmp.path().join("cad"));
        env.orca_exe = None;
        let err = ToolchainPaths::discover_with_env(&env).unwrap_err();
        assert!(err.message.contains("OrcaSlicer"), "{err}");
    }
}

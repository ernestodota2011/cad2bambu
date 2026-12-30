use crate::{CoreError, ErrorCode, tr};
use std::env;
use std::ffi::OsString;
use std::path::PathBuf;

const STATE_ENV: &str = "XDG_STATE_HOME";

/// Carpeta donde los procesos cad2bambu de un usuario se ponen de acuerdo.
pub(crate) fn dir() -> Result<PathBuf, CoreError> {
    if cfg!(test) {
        // Las pruebas no tocan el estado de la persona.
        return Ok(env::temp_dir().join("cad2bambu-pruebas"));
    }
    dir_from(env::var_os(STATE_ENV), env::home_dir())
}

/// Fuera de `%LOCALAPPDATA%` a propósito: Windows lo virtualiza para las apps MSIX (Claude Desktop)
/// y un CLI en una terminal no vería los mismos candados.
fn dir_from(state_home: Option<OsString>, home: Option<PathBuf>) -> Result<PathBuf, CoreError> {
    state_home
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| home.map(|home| home.join(".local").join("state")))
        .map(|state| state.join("cad2bambu"))
        .ok_or_else(|| {
            CoreError::new(
                ErrorCode::ConfigError,
                tr!(
                    es: "Windows no indica cuál es la carpeta de tu usuario.",
                    en: "Windows does not say which folder is your user folder.",
                ),
                tr!(
                    es: "Define la variable {STATE_ENV} con una carpeta de tu usuario.",
                    en: "Set the {STATE_ENV} variable to a folder of your user.",
                ),
            )
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn the_locks_live_in_the_folder_of_the_user_or_nowhere() {
        let home = || Some(PathBuf::from("casa"));
        let in_home = Path::new("casa").join(".local/state/cad2bambu");
        assert_eq!(dir_from(None, home()).unwrap(), in_home);
        assert_eq!(dir_from(Some("".into()), home()).unwrap(), in_home);
        assert_eq!(
            dir_from(Some("estado".into()), home()).unwrap(),
            Path::new("estado").join("cad2bambu")
        );
        let err = dir_from(None, None).unwrap_err();
        assert_eq!(err.code, ErrorCode::ConfigError);
        assert!(err.remedy.contains(STATE_ENV), "{err}");
    }
}

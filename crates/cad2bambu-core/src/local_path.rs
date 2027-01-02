//! Las rutas que da una app de IA. Con solo mirar una ruta de red, Windows le manda al servidor una prueba
//! de la contraseña de la persona, así que se descartan por cómo están escritas, antes de tocar el disco.

use crate::{CoreError, ErrorCode, tr};
use std::path::PathBuf;

/// La ruta escrita en `text`, si es de esta PC. Una unidad de red con letra la conectó la persona y vale.
pub fn local_path(text: &str) -> Result<PathBuf, CoreError> {
    let path = text.trim();
    if !is_network(path) {
        return Ok(path.into());
    }
    Err(CoreError::new(
        ErrorCode::InvalidInput,
        tr!(
            es: "{path} es una ruta de red y cad2bambu solo usa archivos y carpetas de esta PC.",
            en: "{path} is a network path and cad2bambu only uses files and folders on this PC.",
        ),
        tr!(
            es: "Pide a la persona que copie el archivo a su PC, o elige una carpeta de su PC.",
            en: "Ask the person to copy the file to their PC, or choose a folder on their PC.",
        ),
    ))
}

/// Windows admite `/` por `\` y varias formas de nombrar lo mismo: en vez de buscar las de red, solo se
/// acepta la que lleva a una unidad con letra.
fn is_network(path: &str) -> bool {
    let path = path.replace('/', "\\");
    let Some(rest) = path
        .strip_prefix(r"\\")
        .or_else(|| path.strip_prefix(r"\??\").map(|_| ""))
    else {
        return false;
    };
    let drive = rest.strip_prefix(r"?\").unwrap_or_default().as_bytes();
    !matches!(drive, [letter, b':', b'\\', ..] if letter.is_ascii_alphabetic())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lang::{Language, use_in_this_thread};
    use std::path::Path;

    #[test]
    fn a_network_path_is_rejected_however_it_is_written() {
        for path in [
            r"\\servidor\piezas\logo.png",
            "//servidor/piezas/logo.png",
            r"\/servidor\piezas",
            r"  \\servidor\piezas  ",
            r"\\servidor",
            r"\\10.0.0.5@8080\DavWWWRoot\a.stl",
            r"\\?\UNC\servidor\piezas",
            "//?/UNC/servidor/piezas",
            r"\\.\UNC\servidor\piezas",
            r"\\?\GLOBALROOT\Device\Mup\servidor\piezas",
            r"\\?\C:",
            r"\\?\1:\piezas",
            r"\??\UNC\servidor\piezas",
        ] {
            let err = local_path(path).expect_err(path);
            assert_eq!(err.code, ErrorCode::InvalidInput, "{path}");
        }
        for (language, text) in [
            (Language::Es, "es una ruta de red"),
            (Language::En, "is a network path"),
        ] {
            let _language = use_in_this_thread(language);
            let err = local_path(r"\\servidor\piezas").unwrap_err();
            assert!(err.message.contains(text), "{err}");
        }
    }

    #[test]
    fn a_path_of_this_pc_is_used_as_it_is() {
        for path in [
            r"C:\Users\ana\logo.png",
            "C:/Users/ana/logo.png",
            r"Z:\piezas",
            r"\\?\C:\Users\ana\logo.png",
            r"\piezas",
            "piezas",
            "",
        ] {
            assert_eq!(local_path(path).unwrap(), Path::new(path), "{path}");
        }
        assert_eq!(
            local_path("  C:\\piezas ").unwrap(),
            Path::new(r"C:\piezas")
        );
    }
}

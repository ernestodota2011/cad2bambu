use crate::{CoreError, ErrorCode, tr};
use std::fs;
use std::path::{Path, PathBuf};

pub(crate) const EXTRA_VIEWS: [&str; 3] = ["front", "right", "top"];
const MAX_NAME_CHARS: usize = 80;
const FORBIDDEN_CHARS: [char; 9] = ['<', '>', ':', '"', '/', '\\', '|', '?', '*'];
const RESERVED_STEMS: [&str; 6] = ["CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$"];

pub fn validate_job_name(name: &str) -> Result<(), CoreError> {
    validate_file_component("job_name", name)
}

pub(crate) fn validate_file_component(field: &str, value: &str) -> Result<(), CoreError> {
    let Some(problem) = component_problem(value) else {
        return Ok(());
    };
    Err(CoreError::new(
        ErrorCode::InvalidInput,
        tr!(
            es: "{field} inválido ({value:?}): {problem}.",
            en: "Invalid {field} ({value:?}): {problem}.",
        ),
        tr!(
            es: "Usa un nombre simple, por ejemplo 'caja_tornillos': letras, números, espacios, guiones o puntos.",
            en: "Use a simple name, for example 'screw_box': letters, numbers, spaces, hyphens or periods.",
        ),
    ))
}

fn component_problem(value: &str) -> Option<String> {
    if value.trim().is_empty() {
        return Some(tr!(es: "no puede estar vacío", en: "it cannot be empty"));
    }
    if value.chars().count() > MAX_NAME_CHARS {
        return Some(tr!(
            es: "supera los {MAX_NAME_CHARS} caracteres",
            en: "it is longer than {MAX_NAME_CHARS} characters",
        ));
    }
    if value.contains("..") {
        return Some(tr!(es: "no puede contener '..'", en: "it cannot contain '..'"));
    }
    if let Some(bad) = value
        .chars()
        .find(|c| FORBIDDEN_CHARS.contains(c) || c.is_control())
    {
        return Some(tr!(
            es: "contiene el carácter no permitido {bad:?}",
            en: "it contains the character {bad:?}, which is not allowed",
        ));
    }
    if value != value.trim() || value.ends_with('.') {
        return Some(tr!(
            es: "no puede empezar ni terminar con espacio, ni terminar con punto",
            en: "it cannot start or end with a space, or end with a period",
        ));
    }
    if value.starts_with('-') {
        return Some(tr!(
            es: "no puede empezar con '-' porque los laminadores lo leerían como opción",
            en: "it cannot start with '-' because the slicers would read it as an option",
        ));
    }
    is_reserved_on_windows(value).then(
        || tr!(es: "es un nombre reservado de Windows", en: "it is a name reserved by Windows"),
    )
}

fn is_reserved_on_windows(value: &str) -> bool {
    let stem = value
        .split('.')
        .next()
        .unwrap_or(value)
        .trim_end()
        .to_uppercase();
    if RESERVED_STEMS.contains(&stem.as_str()) {
        return true;
    }
    ["COM", "LPT"].iter().any(|port| {
        stem.strip_prefix(port).is_some_and(|rest| {
            let mut chars = rest.chars();
            matches!(
                (chars.next(), chars.next()),
                (Some('0'..='9' | '¹' | '²' | '³'), None)
            )
        })
    })
}

#[derive(Debug, Clone)]
pub(crate) struct JobLayout {
    pub dir: PathBuf,
    pub job_name: String,
    pub cad_3mf: PathBuf,
    pub project_3mf: PathBuf,
    pub gcode_3mf: PathBuf,
    pub preview_png: PathBuf,
    pub manifest_json: PathBuf,
}

impl JobLayout {
    pub fn create(output_dir: &Path, job_name: &str) -> Result<Self, CoreError> {
        validate_job_name(job_name)?;
        let dir = absolute(output_dir)?.join(job_name);
        fs::create_dir_all(&dir).map_err(|e| {
            CoreError::new(
                ErrorCode::IoError,
                tr!(
                    es: "No se pudo crear la carpeta del trabajo {}: {e}",
                    en: "Could not create the job folder {}: {e}",
                    dir.display(),
                ),
                tr!(
                    es: "Verifica los permisos de escritura en output_dir.",
                    en: "Check that you can write to output_dir.",
                ),
            )
        })?;
        let file = |suffix: &str| dir.join(format!("{job_name}{suffix}"));
        Ok(Self {
            cad_3mf: file(".cad.3mf"),
            project_3mf: file(".3mf"),
            gcode_3mf: file(".gcode.3mf"),
            preview_png: file(".png"),
            manifest_json: dir.join("manifest.json"),
            job_name: job_name.to_string(),
            dir,
        })
    }

    pub fn view_png(&self, view: &str) -> PathBuf {
        self.dir.join(format!("{}.{view}.png", self.job_name))
    }

    pub fn extra_views(&self) -> Vec<PathBuf> {
        EXTRA_VIEWS.iter().map(|v| self.view_png(v)).collect()
    }
}

/// Los procesos hijos corren con otra carpeta de trabajo: una ruta relativa les apuntaría a otro sitio.
pub(crate) fn absolute(path: &Path) -> Result<PathBuf, CoreError> {
    std::path::absolute(path).map_err(|e| {
        CoreError::new(
            ErrorCode::InvalidInput,
            tr!(es: "Ruta inválida '{}': {e}", en: "Invalid path '{}': {e}", path.display()),
            tr!(
                es: "Indica una ruta completa y no vacía.",
                en: "Give a full path that is not empty.",
            ),
        )
    })
}

pub(crate) fn remove_if_present(path: &Path) -> Result<(), CoreError> {
    match fs::remove_file(path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(CoreError::new(
            ErrorCode::IoError,
            tr!(
                es: "No se pudo reemplazar {}: {e}",
                en: "Could not replace {}: {e}",
                path.display(),
            ),
            tr!(
                es: "Cierra el programa que tenga abierto el archivo y repite.",
                en: "Close the program that has the file open and try again.",
            ),
        )),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn accepts_plain_names_and_rejects_unsafe_ones() {
        for good in [
            "caja",
            "Caja tornillos_2",
            "pieza.v1",
            "piñón-3",
            "COM10",
            "console",
        ] {
            assert!(validate_job_name(good).is_ok(), "{good} debe aceptarse");
        }
        for bad in [
            "", "   ", "..", "a..b", "../x", "a/b", "a\\b", "C:x", "a*b", "a?", "a\"b", "a|b",
            "a<b", "a\nb", " a", "a ", "a.", "-a", "CON", "nul", "aux.txt", "COM1", "lpt9.3mf",
            "COM¹", "conin$",
        ] {
            let err = validate_job_name(bad).expect_err(bad);
            assert_eq!(err.code, ErrorCode::InvalidInput, "{bad}");
        }
        assert!(validate_job_name(&"a".repeat(MAX_NAME_CHARS + 1)).is_err());
    }

    #[test]
    fn layout_never_leaves_output_dir_and_keeps_source_apart_from_project() {
        let tmp = TempDir::new().unwrap();
        assert!(JobLayout::create(tmp.path(), "../fuera").is_err());
        assert_eq!(fs::read_dir(tmp.path()).unwrap().count(), 0);

        let layout = JobLayout::create(tmp.path(), "caja").unwrap();
        assert_eq!(layout.dir, tmp.path().join("caja"));
        assert!(layout.dir.is_dir());
        assert_ne!(layout.cad_3mf, layout.project_3mf);
        assert_eq!(layout.view_png("top"), layout.dir.join("caja.top.png"));
    }
}

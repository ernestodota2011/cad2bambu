//! `validation.json`: el veredicto que viaja junto a un modelo.

use crate::job::JobLayout;
use crate::manifest::relative_name;
use crate::pockets::Pocket;
use crate::threemf::{io_err, write_atomic};
use crate::{CoreError, ErrorCode, tr};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::Path;

const SCHEMA_VERSION: u32 = 1;
const VALIDATION_FILE: &str = "validation.json";

/// Los campos son los del archivo.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct ModelVerdict {
    schema_version: u32,
    pub passed: bool,
    pub findings: Vec<String>,
    /// La pieza tiene agujeros donde entra otra, con la medida pedida.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub has_fits: bool,
    /// Huecos cerrados donde va otra pieza, que se mete con la impresión detenida.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pockets: Vec<Pocket>,
    /// Archivo al que se refiere el veredicto, por su nombre y su huella.
    model: String,
    sha256: String,
    /// Huella del script que cad2bambu guardó en la misma carpeta, para saber si alguien lo cambió.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    script_sha256: Option<String>,
}

impl ModelVerdict {
    pub fn new(
        model: &Path,
        passed: bool,
        findings: &[String],
        script_sha256: Option<String>,
    ) -> Result<Self, CoreError> {
        Ok(Self {
            schema_version: SCHEMA_VERSION,
            passed,
            findings: findings.to_vec(),
            has_fits: false,
            pockets: Vec::new(),
            model: relative_name(model),
            sha256: sha256_of(model).map_err(io_err)?,
            script_sha256,
        })
    }

    pub fn with_fits(self, has_fits: bool, pockets: Vec<Pocket>) -> Self {
        Self {
            has_fits,
            pockets,
            ..self
        }
    }

    /// El mismo veredicto para una copia del modelo sin su script.
    pub fn for_copy(&self, model: &Path) -> Self {
        Self {
            model: relative_name(model),
            script_sha256: None,
            ..self.clone()
        }
    }

    pub fn save(&self, path: &Path) -> Result<(), CoreError> {
        let text = serde_json::to_string_pretty(self).map_err(|e| io_err(e.into()))?;
        write_atomic(path, |file| file.write_all(text.as_bytes()).map_err(io_err))
    }
}

/// Lo que se sabe de un modelo que se va a convertir.
#[derive(Debug, Default)]
pub(crate) struct KnownVerdict {
    pub verdict: Option<ModelVerdict>,
    pub warnings: Vec<String>,
}

fn not_reviewed() -> KnownVerdict {
    KnownVerdict {
        verdict: None,
        warnings: vec![tr!(
            es: "cad2bambu no revisó este modelo al construirlo. El laminador pudo girarlo o bajarlo a la cama: compara la placa con tu diseño en Bambu Studio.",
            en: "cad2bambu did not check this model when it was built. The slicer may have turned it or lowered it to the bed: compare the plate with your design in Bambu Studio.",
        )],
    }
}

/// Busca junto a `input` el veredicto de `model`, la copia que se convierte. Falla si el modelo no
/// pasó la validación. Un veredicto de otro archivo no cuenta.
pub(crate) fn verdict_beside(input: &Path, model: &Path) -> Result<KnownVerdict, CoreError> {
    let beside = input.with_file_name(VALIDATION_FILE);
    let text = match fs::read(&beside) {
        Ok(text) => text,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(not_reviewed()),
        Err(_) => Vec::new(),
    };
    let Ok(verdict) = serde_json::from_slice::<ModelVerdict>(&text) else {
        return Ok(KnownVerdict {
            verdict: None,
            warnings: vec![tr!(
                es: "{} está dañado y no se sabe si el modelo pasó la validación: vuelve a construirlo o revisa la pieza en Bambu Studio antes de imprimir.",
                en: "{} is damaged and it is not known whether the model passed validation: build it again, or check the part in Bambu Studio before printing.",
                beside.display(),
            )],
        });
    };
    if verdict.sha256 != sha256_of(model).map_err(io_err)? {
        return Ok(not_reviewed());
    }
    if !verdict.passed {
        return Err(CoreError::new(
            ErrorCode::ValidationFailed,
            tr!(
                es: "El modelo {} no pasó la validación, así que no se lamina: {}",
                en: "The model {} did not pass validation, so it is not sliced: {}",
                input.display(),
                verdict.findings.join(" "),
            ),
            tr!(
                es: "Corrige el script y vuelve a construir el modelo.",
                en: "Fix the script and build the model again.",
            ),
        ));
    }
    Ok(KnownVerdict {
        warnings: verdict.findings.clone(),
        verdict: Some(verdict),
    })
}

/// Si el script de la carpeta es, sin cambios, el que guardó cad2bambu.
pub(crate) fn owns_script(layout: &JobLayout) -> bool {
    let recorded = fs::read(&layout.validation_json)
        .ok()
        .and_then(|text| serde_json::from_slice::<ModelVerdict>(&text).ok())
        .and_then(|verdict| verdict.script_sha256);
    recorded.is_some_and(|sha256| sha256_of(&layout.script_py).is_ok_and(|now| now == sha256))
}

pub(crate) fn sha256_of(path: &Path) -> io::Result<String> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut chunk = vec![0; 64 * 1024];
    loop {
        match file.read(&mut chunk)? {
            0 => break,
            read => hasher.update(&chunk[..read]),
        }
    }
    let bytes = hasher.finalize();
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lang::{Language, use_in_this_thread};
    use tempfile::TempDir;

    #[test]
    fn the_fingerprint_is_sha256() {
        let dir = TempDir::new().unwrap();
        let file = dir.path().join("x");
        fs::write(&file, "hello world").unwrap();
        assert_eq!(
            sha256_of(&file).unwrap(),
            "b94d27b9934d3e08a52e52d7da7dabfac484efe37a5380ee9088f7ace2efcde9"
        );
    }

    #[test]
    fn only_the_verdict_of_the_same_file_counts() {
        let _language = use_in_this_thread(Language::Es);
        let dir = TempDir::new().unwrap();
        let model = dir.path().join("caja.cad.3mf");
        fs::write(&model, "modelo").unwrap();
        let beside = dir.path().join(VALIDATION_FILE);
        let findings = ["Voladizo de 0°".to_string()];
        let not_reviewed = |known: &KnownVerdict| {
            known.verdict.is_none() && known.warnings[0].contains("no revisó este modelo")
        };
        assert!(not_reviewed(&verdict_beside(&model, &model).unwrap()));

        let approved = ModelVerdict::new(&model, true, &findings, None).unwrap();
        approved.save(&beside).unwrap();
        let known = verdict_beside(&model, &model).unwrap();
        assert_eq!(known.warnings, findings);
        assert!(known.verdict.is_some());

        let rejected = ModelVerdict::new(&model, false, &findings, None).unwrap();
        rejected.save(&beside).unwrap();
        let err = verdict_beside(&model, &model).unwrap_err();
        assert_eq!(err.code, ErrorCode::ValidationFailed);
        assert!(err.message.contains(&findings[0]), "{err}");

        fs::write(&model, "otro modelo").unwrap();
        let known = verdict_beside(&model, &model).unwrap();
        assert!(not_reviewed(&known), "{known:?}");

        for damaged in ["", "{\"passed\": true}", "no es json"] {
            fs::write(&beside, damaged).unwrap();
            let known = verdict_beside(&model, &model).unwrap();
            assert!(known.warnings[0].contains("está dañado"), "{known:?}");
        }
    }
}

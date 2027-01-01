//! Los archivos que trae la persona: un logo, un dibujo o una pieza que ya existe.

use crate::{CoreError, ErrorCode, tr};
use serde::Deserialize;
use std::path::Path;

/// Por qué no sale nada de un archivo, según el módulo de Python que lo abre.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Unusable {
    LogoUnreadable,
    LogoEmpty,
    PartUnreadable,
    PartEmpty,
    /// Su malla tiene agujeros o lados sueltos, y no se sabe qué queda dentro.
    PartOpen,
    PartHeavy,
}

impl Unusable {
    pub fn to_error(self, path: &str) -> CoreError {
        let (message, remedy) = match self {
            Self::LogoUnreadable => (
                tr!(
                    es: "{path} no es una imagen ni un SVG que se pueda leer.",
                    en: "{path} is not an image or an SVG that can be read.",
                ),
                tr!(
                    es: "Pide el logo en PNG, JPG o SVG.",
                    en: "Ask for the logo as a PNG, JPG or SVG.",
                ),
            ),
            Self::LogoEmpty => (
                tr!(
                    es: "{path} no tiene nada que imprimir: está vacío, es de un solo color o es un SVG que solo lleva texto, imágenes o degradados.",
                    en: "{path} has nothing to print: it is empty, has a single color, or is an SVG with only text, pictures or gradients.",
                ),
                tr!(
                    es: "Pide el logo en PNG. Si todo el cuadro forma parte del logo, usa keep_background.",
                    en: "Ask for the logo as a PNG. If the whole rectangle is part of the logo, use keep_background.",
                ),
            ),
            Self::PartUnreadable => (
                tr!(
                    es: "{path} no es una pieza que se pueda leer.",
                    en: "{path} is not a part that can be read.",
                ),
                tr!(
                    es: "Pide la pieza en STL, 3MF o STEP. El STEP es el que mejor se modifica.",
                    en: "Ask for the part as an STL, 3MF or STEP. STEP is the best one to change.",
                ),
            ),
            Self::PartEmpty => (
                tr!(
                    es: "{path} no tiene ninguna pieza dentro. Un .gcode.3mf ya laminado puede no llevarla.",
                    en: "{path} has no part inside. A sliced .gcode.3mf may not carry it.",
                ),
                tr!(
                    es: "Pide el modelo original en STL, 3MF o STEP.",
                    en: "Ask for the original model as an STL, 3MF or STEP.",
                ),
            ),
            Self::PartOpen => (
                tr!(
                    es: "{path} tiene la malla rota: le faltan caras o se cruzan, y no se sabe qué es macizo.",
                    en: "{path} has a broken mesh: faces are missing or cross each other, so it is not known what is solid.",
                ),
                tr!(
                    es: "Pide a la persona que la abra en Bambu Studio, haga clic derecho en la pieza, pulse «Modelo fijo», que es como llama a repararla, la exporte como STL y te dé ese archivo.",
                    en: "Ask the person to open it in Bambu Studio, right-click the part, choose \"Fix model\", export it as an STL and give you that file.",
                ),
            ),
            Self::PartHeavy => (
                tr!(
                    es: "{path} tiene demasiados triángulos para modificarla aquí.",
                    en: "{path} has too many triangles to change it here.",
                ),
                tr!(
                    es: "Pide a la persona que la abra en Bambu Studio, haga clic derecho en la pieza, pulse «Simplificar el modelo», la exporte como STL y te dé ese archivo.",
                    en: "Ask the person to open it in Bambu Studio, right-click the part, choose \"Simplify Model\", export it as an STL and give you that file.",
                ),
            ),
        };
        CoreError::new(ErrorCode::InvalidInput, message, remedy)
    }
}

pub(crate) fn require_file(path: &Path) -> Result<(), CoreError> {
    if path.is_file() {
        return Ok(());
    }
    Err(CoreError::new(
        ErrorCode::InvalidInput,
        tr!(
            es: "No existe el archivo {}",
            en: "The file {} does not exist",
            path.display(),
        ),
        tr!(
            es: "Pide a la persona la ruta completa del archivo en su PC.",
            en: "Ask the person for the full path of the file on their PC.",
        ),
    ))
}

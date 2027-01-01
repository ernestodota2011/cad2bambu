use crate::{CoreError, ErrorCode, tr};
use serde::{Deserialize, Serialize};

/// Cuánto tiene que aguantar la pieza.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Strength {
    /// El perfil estándar de Bambu Studio: 2 paredes y 15 % de relleno.
    #[default]
    Normal,
    Strong,
}

/// Lo que su perfil «0.20mm Strength» cambia del estándar en las demás impresoras: la P2S no lo trae.
const STRONG: [(&str, &str); 4] = [
    ("wall_loops", "6"),
    ("sparse_infill_density", "25%"),
    ("skeleton_infill_density", "25%"),
    ("skin_infill_density", "25%"),
];

impl Strength {
    pub fn from_text(text: &str) -> Result<Self, CoreError> {
        match text.trim().to_lowercase().as_str() {
            "normal" => Ok(Self::Normal),
            "strong" => Ok(Self::Strong),
            _ => Err(CoreError::new(
                ErrorCode::InvalidInput,
                tr!(
                    es: "Resistencia desconocida: '{text}'.",
                    en: "Unknown strength: '{text}'.",
                ),
                tr!(
                    es: "Usa normal, o strong si la pieza aguanta peso, golpes o tornillos.",
                    en: "Use normal, or strong if the part takes weight, knocks or screws.",
                ),
            )),
        }
    }

    pub(crate) fn settings(self) -> &'static [(&'static str, &'static str)] {
        match self {
            Self::Normal => &[],
            Self::Strong => &STRONG,
        }
    }
}

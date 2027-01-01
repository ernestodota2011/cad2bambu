//! Los materiales que se pueden pedir y el perfil de Bambu Studio de cada uno.

use crate::{CoreError, ErrorCode, PrinterSpec, tr};

/// Con el nombre que les da Bambu Studio. `Generic` es para las demás marcas.
pub const MATERIALS: [&str; 16] = [
    "Bambu PLA Basic",
    "Bambu PLA Matte",
    "Bambu PLA Silk+",
    "Bambu PLA Tough+",
    "Bambu PETG Basic",
    "Bambu PETG HF",
    "Bambu ABS",
    "Bambu ASA",
    "Bambu TPU for AMS",
    "Bambu TPU 95A HF",
    "Generic PLA",
    "Generic PLA Silk",
    "Generic PETG",
    "Generic ABS",
    "Generic ASA",
    "Generic TPU",
];

/// Demasiado blandos para el AMS: van en el portabobinas de fuera, que es uno solo.
const NOT_FOR_AMS: [&str; 2] = ["Bambu TPU 95A HF", "Generic TPU"];

impl PrinterSpec {
    /// La P2S con el perfil de `material`, o el de siempre si no se pide ninguno.
    pub fn bambu_p2s(material: Option<&str>, colors: usize) -> Result<Self, CoreError> {
        let mut spec = Self::bambu_p2s_default();
        let Some(asked) = material.map(str::trim).filter(|asked| !asked.is_empty()) else {
            return Ok(spec);
        };
        let same = |name: &str| name.eq_ignore_ascii_case(asked);
        let Some(name) = MATERIALS
            .into_iter()
            .find(|name| same(name) || name.strip_prefix("Bambu ").is_some_and(same))
        else {
            return Err(CoreError::new(
                ErrorCode::InvalidInput,
                tr!(
                    es: "Material desconocido: '{asked}'.",
                    en: "Unknown material: '{asked}'.",
                ),
                tr!(
                    es: "Usa uno de estos: {}. Para otra marca, el que empieza por Generic.",
                    en: "Use one of these: {}. For another brand, the one that starts with Generic.",
                    MATERIALS.join(", "),
                ),
            ));
        };
        if colors > 1 && NOT_FOR_AMS.contains(&name) {
            return Err(CoreError::new(
                ErrorCode::InvalidInput,
                tr!(
                    es: "{name} no pasa por el AMS: solo se imprime en 1 color.",
                    en: "{name} does not go through the AMS: it only prints in 1 color.",
                ),
                tr!(
                    es: "Pide 1 color, o usa Bambu TPU for AMS para varios.",
                    en: "Ask for 1 color, or use Bambu TPU for AMS for several.",
                ),
            ));
        }
        spec.filament_profile_name = format!("{name} @BBL P2S");
        Ok(spec)
    }

    /// Lo que hay que preparar en la impresora para este material. El PLA no pide nada, y de la puerta
    /// abierta ya avisa Bambu Studio.
    pub(crate) fn tips(&self) -> Vec<String> {
        let material = self.material();
        let is = |kind: &str| material.contains(kind);
        let mut tips = Vec::new();
        if NOT_FOR_AMS.contains(&material) {
            tips.push(tr!(
                es: "{material} no pasa por el AMS: pon la bobina en el portabobinas exterior y elígela al enviar la impresión.",
                en: "{material} does not go through the AMS: put the spool on the external holder and choose it when you send the print.",
            ));
        }
        if is("ABS") || is("ASA") {
            tips.push(tr!(
                es: "Imprime con la puerta y la tapa cerradas: {material} necesita calor dentro de la impresora para que no se levante ni se abra entre capas.",
                en: "Print with the door and the lid closed: {material} needs heat inside the printer so it does not lift or split between layers.",
            ));
        }
        if is("PETG") || is("TPU") {
            tips.push(tr!(
                es: "{material} coge humedad del aire: si la bobina lleva tiempo abierta, sécala antes para que no salgan hilos ni burbujas.",
                en: "{material} takes in moisture from the air: if the spool has been open for a while, dry it first to avoid strings and bubbles.",
            ));
        }
        tips
    }

    pub(crate) fn material(&self) -> &str {
        let profile = self.filament_profile_name.as_str();
        profile.split_once(" @").map_or(profile, |(name, _)| name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lang::{Language, use_in_this_thread};

    #[test]
    fn a_material_is_asked_by_its_name_with_or_without_the_brand() {
        for (asked, expected) in [
            (None, "Bambu PLA Basic"),
            (Some(" "), "Bambu PLA Basic"),
            (Some("Bambu PETG HF"), "Bambu PETG HF"),
            (Some(" petg hf "), "Bambu PETG HF"),
            (Some("generic petg"), "Generic PETG"),
        ] {
            let spec = PrinterSpec::bambu_p2s(asked, 2).unwrap();
            assert_eq!(spec.material(), expected, "{asked:?}");
        }
    }

    #[test]
    fn a_material_that_cannot_be_used_says_which_ones_can() {
        let _language = use_in_this_thread(Language::Es);
        let err = PrinterSpec::bambu_p2s(Some("PETG"), 1).unwrap_err();
        assert_eq!(err.code, ErrorCode::InvalidInput);
        assert!(err.remedy.contains("Generic PETG"), "{err}");

        for name in NOT_FOR_AMS {
            assert!(PrinterSpec::bambu_p2s(Some(name), 1).is_ok(), "{name}");
            let err = PrinterSpec::bambu_p2s(Some(name), 2).unwrap_err();
            assert!(err.remedy.contains("Bambu TPU for AMS"), "{err}");
        }
    }

    #[test]
    fn each_material_says_only_what_it_needs() {
        let _language = use_in_this_thread(Language::En);
        for (name, needs) in [
            ("Bambu PLA Basic", &[][..]),
            ("Generic PETG", &["dry it first"]),
            ("Bambu ABS", &["door and the lid closed"]),
            ("Generic ASA", &["door and the lid closed"]),
            ("Bambu TPU for AMS", &["dry it first"]),
            ("Generic TPU", &["external holder", "dry it first"]),
        ] {
            let tips = PrinterSpec::bambu_p2s(Some(name), 1).unwrap().tips();
            assert_eq!(tips.len(), needs.len(), "{name}: {tips:?}");
            for (tip, need) in tips.iter().zip(needs) {
                assert!(tip.contains(need) && tip.contains(name), "{tip}");
            }
        }
    }
}

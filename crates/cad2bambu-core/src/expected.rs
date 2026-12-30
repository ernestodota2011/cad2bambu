use crate::profiles::format_dim;
use crate::{CoreError, ErrorCode, tr};

/// Medio milímetro es lo que se aparta una medida redondeada al milímetro. A eso se suma lo que recortan
/// las caras planas de la malla en una forma curva: `cad` lo limita al 0,25 % del lado medio de la pieza en
/// cada extremo.
const TOLERANCE_MM: f64 = 0.5;
const TOLERANCE_RATIO: f64 = 0.005;
/// En una placa grande esa suma pasa de 1 mm y daría por buena una de 1,5 mm pedida de 2,6. Lo más que `cad`
/// recortó en ejes finos fue 0,22 mm de 2 mm, un 11 %.
const MAX_TOLERANCE_SHARE: f64 = 0.2;
/// Nadie pide un lado así para una impresora de 256 mm: es un error de unidades o de cálculo.
const MAX_SIDE_MM: f64 = 1000.0;

/// Valida lo que la persona pidió antes de escribir archivos o abrir programas.
pub fn validate_expected_geometry(
    size_mm: Option<[f64; 3]>,
    bodies: Option<usize>,
) -> Result<(), CoreError> {
    if let Some(size) = size_mm
        && !size.iter().all(|side| *side > 0.0 && *side <= MAX_SIDE_MM)
    {
        return Err(CoreError::new(
            ErrorCode::InvalidInput,
            tr!(
                es: "expected_size_mm debe tener tres medidas en milímetros mayores que cero y de {MAX_SIDE_MM} como máximo: {size:?}.",
                en: "expected_size_mm must have three sizes in millimeters greater than zero and at most {MAX_SIDE_MM}: {size:?}.",
            ),
            tr!(
                es: "Indica el ancho (X), el fondo (Y) y el alto (Z) que pidió la persona.",
                en: "Give the width (X), depth (Y) and height (Z) that the person asked for.",
            ),
        ));
    }
    if bodies == Some(0) {
        return Err(CoreError::new(
            ErrorCode::InvalidInput,
            tr!(
                es: "expected_bodies debe ser 1 o más.",
                en: "expected_bodies must be 1 or more.",
            ),
            tr!(
                es: "Indica cuántos cuerpos separados debe tener la pieza; cada parte de color cuenta como uno.",
                en: "Give the number of separate bodies the part must have; each colored part counts as one.",
            ),
        ));
    }
    Ok(())
}

fn tolerance_mm(expected: [f64; 3]) -> [f64; 3] {
    let average = expected.iter().sum::<f64>() / 3.0;
    let whole_part = TOLERANCE_MM + average * TOLERANCE_RATIO;
    expected.map(|side| whole_part.min(side * MAX_TOLERANCE_SHARE))
}

/// Un hallazgo por cada diferencia entre lo pedido y la malla exportada.
pub(crate) fn expected_geometry_findings(
    size_mm: Option<[f64; 3]>,
    bodies: Option<usize>,
    found_size_mm: Option<[f64; 3]>,
    found_bodies: usize,
) -> Vec<String> {
    let mut findings = Vec::new();
    if let Some(expected) = size_mm {
        let found = found_size_mm.unwrap_or_default();
        let tolerance = tolerance_mm(expected);
        let matches = (0..3).all(|axis| (found[axis] - expected[axis]).abs() <= tolerance[axis]);
        if !matches {
            let expected = expected.map(format_dim).join(" x ");
            let two_decimals = |sides: [f64; 3]| sides.map(|side| format!("{side:.2}")).join(" x ");
            let (found, tolerance) = (two_decimals(found), two_decimals(tolerance));
            findings.push(tr!(
                es: "Tamaño distinto del pedido: se esperaban {expected} mm y la malla mide {found} mm (se admiten {tolerance} mm de diferencia). Puede faltar o sobrar geometría: corrige el script, no la medida esperada.",
                en: "Size other than requested: expected {expected} mm and the mesh measures {found} mm (a difference of {tolerance} mm is allowed). Geometry may be missing or left over: fix the script, not the expected size.",
            ));
        }
    }
    if let Some(expected) = bodies
        && expected != found_bodies
    {
        findings.push(if expected == 1 {
            tr!(
                es: "Cuerpos separados: se esperaba 1 y la malla tiene {found_bodies}. Puede faltar geometría o haber partes sin unir: corrige el script, no la cantidad esperada.",
                en: "Separate bodies: expected 1 and the mesh has {found_bodies}. Geometry may be missing, or some parts are not joined: fix the script, not the expected number.",
            )
        } else {
            tr!(
                es: "Cuerpos separados: se esperaban {expected} y la malla tiene {found_bodies}. Puede faltar geometría o haber partes sin unir: corrige el script, no la cantidad esperada.",
                en: "Separate bodies: expected {expected} and the mesh has {found_bodies}. Geometry may be missing, or some parts are not joined: fix the script, not the expected number.",
            )
        });
    }
    findings
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lang::{Language, use_in_this_thread};

    #[test]
    fn rejects_values_that_no_person_would_ask_for() {
        for size in [
            [0.0, 10.0, 10.0],
            [10.0, -1.0, 10.0],
            [10.0, 10.0, f64::NAN],
            [f64::INFINITY, 10.0, 10.0],
            [1e308; 3],
            [40.0, 31.0, 1000.1],
        ] {
            let err = validate_expected_geometry(Some(size), Some(1)).unwrap_err();
            assert_eq!(err.code, ErrorCode::InvalidInput);
            assert!(err.message.contains("expected_size_mm"), "{err}");
        }
        let err = validate_expected_geometry(Some([1.0; 3]), Some(0)).unwrap_err();
        assert_eq!(err.code, ErrorCode::InvalidInput);
        assert!(err.message.contains("expected_bodies"), "{err}");
        validate_expected_geometry(Some([0.4, 48.0, 256.0]), Some(1)).unwrap();
        validate_expected_geometry(None, None).unwrap();
    }

    #[test]
    fn accepts_rounding_and_faceting_but_not_missing_geometry() {
        let size =
            |found| expected_geometry_findings(Some([40.0, 31.0, 48.0]), None, Some(found), 1);
        assert!(
            size([40.2, 31.3, 48.0]).is_empty(),
            "medidas redondeadas al milímetro"
        );
        assert!(size([39.6, 30.5, 47.5]).is_empty(), "facetado hacia dentro");
        assert_eq!(size([40.0, 31.0, 47.2]).len(), 1);
        assert_eq!(size([40.0, 31.8, 48.0]).len(), 1, "también si sobra");

        let dome =
            |found| expected_geometry_findings(Some([200.0, 200.0, 10.0]), None, Some(found), 1);
        assert!(
            dome([200.0, 200.0, 9.3]).is_empty(),
            "casquete de 9,51 mm pedido como 10: el facetado se suma al redondeo y no depende del eje"
        );
        assert_eq!(dome([200.0, 200.0, 8.8]).len(), 1);
    }

    #[test]
    fn a_thin_side_has_its_own_tolerance() {
        let plate = |expected, found| {
            expected_geometry_findings(
                Some([200.0, 200.0, expected]),
                None,
                Some([200.0, 200.0, found]),
                1,
            )
        };
        for wrong in [0.4, 1.0, 2.0, 2.6] {
            assert_eq!(plate(wrong, 1.5).len(), 1, "placa de 1,5 pedida de {wrong}");
        }
        assert!(plate(1.5, 1.5).is_empty());
        assert!(
            plate(2.0, 1.779).is_empty(),
            "casquete de 200 x 200 x 2 medido con cad"
        );
    }

    #[test]
    fn a_size_that_overflows_never_approves_a_part() {
        assert_eq!(
            expected_geometry_findings(Some([1e308; 3]), None, Some([10.0; 3]), 1).len(),
            1
        );
    }

    #[test]
    fn says_what_was_expected_and_what_was_found() {
        // Medidas reales del gato que perdió la cabeza.
        for (language, size, bodies) in [
            (
                Language::Es,
                "Tamaño distinto del pedido: se esperaban 40 x 31 x 48 mm y la malla mide 35.70 x 22.20 x 21.50 mm (se admiten 0.70 x 0.70 x 0.70 mm de diferencia).",
                "Cuerpos separados: se esperaba 1 y la malla tiene 3",
            ),
            (
                Language::En,
                "Size other than requested: expected 40 x 31 x 48 mm and the mesh measures 35.70 x 22.20 x 21.50 mm (a difference of 0.70 x 0.70 x 0.70 mm is allowed).",
                "Separate bodies: expected 1 and the mesh has 3",
            ),
        ] {
            let _language = use_in_this_thread(language);
            let findings = expected_geometry_findings(
                Some([40.0, 31.0, 48.0]),
                Some(1),
                Some([35.7, 22.2, 21.5]),
                3,
            );
            assert_eq!(findings.len(), 2, "{findings:?}");
            assert!(findings[0].starts_with(size), "{}", findings[0]);
            assert!(findings[1].starts_with(bodies), "{}", findings[1]);
        }
        assert_eq!(
            expected_geometry_findings(Some([10.0; 3]), Some(1), None, 0).len(),
            2,
            "una malla vacía tampoco es lo pedido"
        );
        assert!(expected_geometry_findings(None, None, Some([1.0; 3]), 9).is_empty());
    }
}

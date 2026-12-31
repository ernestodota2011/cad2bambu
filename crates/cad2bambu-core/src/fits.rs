//! Encajes: los agujeros redondos donde entra otra pieza, medidos en la geometría exacta del modelo.

use crate::cad_cli::CadOutput;
use crate::dfm::report_json;
use crate::profiles::format_dim;
use crate::tr;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Entre un rodamiento apretado y uno suelto hay una o dos décimas. La geometría es exacta: solo se deja
/// lo que se aparta una medida redondeada a la centésima.
const TOLERANCE_MM: f64 = 0.02;
/// `cad` redondea a la milésima el centro y el eje de cada agujero.
const SAME_AXIS_MM: f64 = 0.05;
const NEAREST_SHOWN: usize = 5;

/// Agujero redondo donde entra otra pieza: un rodamiento, un imán, un eje o un tornillo.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ExpectedFit {
    pub diameter_mm: f64,
    /// Largo de su pared recta, sin chaflanes ni redondeos.
    pub depth_mm: f64,
}

impl ExpectedFit {
    fn text(&self) -> String {
        let [diameter, depth] = [self.diameter_mm, self.depth_mm].map(format_dim);
        format!("{diameter} x {depth} mm")
    }
}

#[derive(Debug, Clone, Copy)]
struct Hole {
    size: ExpectedFit,
    center: [f64; 3],
    axis: [f64; 3],
    /// Abierto por los dos lados en su cuerpo.
    through: bool,
}

/// Un hallazgo por cada encaje pedido que la pieza no tiene. `measured` es la respuesta de
/// `cad model dfm`; sin ella, o si no trae todos los agujeros, no se aprueba.
pub(crate) fn fit_findings(expected: &[ExpectedFit], measured: Option<&CadOutput>) -> Vec<String> {
    if expected.is_empty() {
        return Vec::new();
    }
    let Some(holes) = measured.and_then(read_holes) else {
        return vec![tr!(
            es: "No se pudieron medir los encajes pedidos, así que la pieza no se aprueba. Devuelve la pieza desde una función @model, sin guardar tu propio .3mf; si ya lo haces, repite la operación.",
            en: "The requested fits could not be measured, so the part is not approved. Return the part from a @model function, without saving your own .3mf; if you already do, try again.",
        )];
    };
    let mut left = join_stacked(holes);
    let missing: Vec<&ExpectedFit> = expected
        .iter()
        .filter(|fit| {
            let found = left.iter().position(|hole| {
                (hole.size.diameter_mm - fit.diameter_mm).abs() <= TOLERANCE_MM
                    && (hole.size.depth_mm - fit.depth_mm).abs() <= TOLERANCE_MM
            });
            found.map(|at| left.swap_remove(at)).is_none()
        })
        .collect();
    missing
        .into_iter()
        .map(|fit| {
            let requested = fit.text();
            let found = nearest(fit, &left);
            if found.is_empty() {
                tr!(
                    es: "Encaje distinto del pedido: falta el agujero de {requested} (diámetro x profundidad) y la pieza no tiene otro. Corrige el script, no la medida esperada.",
                    en: "Fit other than requested: the {requested} hole (diameter x depth) is missing and the part has no other. Fix the script, not the expected size.",
                )
            } else {
                tr!(
                    es: "Encaje distinto del pedido: falta el agujero de {requested} (diámetro x profundidad). Los más parecidos de la pieza miden {found}. Corrige el script, no la medida esperada.",
                    en: "Fit other than requested: the {requested} hole (diameter x depth) is missing. The closest ones in the part measure {found}. Fix the script, not the expected size.",
                )
            }
        })
        .collect()
}

fn nearest(fit: &ExpectedFit, holes: &[Hole]) -> String {
    let mut sizes: Vec<ExpectedFit> = holes.iter().map(|hole| hole.size).collect();
    let distance = |size: &ExpectedFit| {
        (size.diameter_mm - fit.diameter_mm).abs() + (size.depth_mm - fit.depth_mm).abs()
    };
    sizes.sort_by(|a, b| distance(a).total_cmp(&distance(b)));
    let mut texts: Vec<String> = sizes.iter().map(ExpectedFit::text).collect();
    texts.dedup();
    texts.truncate(NEAREST_SHOWN);
    texts.join(", ")
}

fn read_holes(output: &CadOutput) -> Option<Vec<Hole>> {
    let report = report_json(output)?;
    let holes = &report["measurements"]["holes"];
    let items = holes["items"].as_array()?;
    // `cad` lista como mucho 300 y deja fuera los más anchos.
    if holes["count"].as_u64()? != items.len() as u64 {
        return None;
    }
    items.iter().map(read_hole).collect()
}

fn read_hole(item: &Value) -> Option<Hole> {
    let point = |name: &str| -> Option<[f64; 3]> {
        let numbers: Option<Vec<f64>> = item[name].as_array()?.iter().map(Value::as_f64).collect();
        numbers?.try_into().ok()
    };
    Some(Hole {
        size: ExpectedFit {
            diameter_mm: item["diameter_mm"].as_f64()?,
            depth_mm: item["depth_mm"].as_f64()?,
        },
        center: point("xyz")?,
        axis: point("axis")?,
        through: item["through"].as_bool()?,
    })
}

/// `cad` mide cada cuerpo por separado: un alojamiento que atraviesa dos colores llega en dos tramos.
fn join_stacked(holes: Vec<Hole>) -> Vec<Hole> {
    let mut joined: Vec<Hole> = Vec::new();
    for mut hole in holes {
        while let Some(at) = joined.iter().position(|other| continues(&hole, other)) {
            hole = join(hole, joined.swap_remove(at));
        }
        joined.push(hole);
    }
    joined
}

/// Dos agujeros ciegos que se miran, como los de dos imanes, son dos encajes y no uno.
fn continues(a: &Hole, b: &Hole) -> bool {
    let offset = [0, 1, 2].map(|i| b.center[i] - a.center[i]);
    let along = dot(offset, a.axis);
    let aside = [0, 1, 2].map(|i| offset[i] - along * a.axis[i]);
    (a.through || b.through)
        && (a.size.diameter_mm - b.size.diameter_mm).abs() <= TOLERANCE_MM
        && dot(a.axis, b.axis).abs() > 0.999
        && dot(aside, aside).sqrt() <= SAME_AXIS_MM
        && (along.abs() - (a.size.depth_mm + b.size.depth_mm) / 2.0).abs() <= SAME_AXIS_MM
}

fn join(a: Hole, b: Hole) -> Hole {
    let depth_mm = a.size.depth_mm + b.size.depth_mm;
    Hole {
        size: ExpectedFit { depth_mm, ..a.size },
        center: [0, 1, 2]
            .map(|i| (a.center[i] * a.size.depth_mm + b.center[i] * b.size.depth_mm) / depth_mm),
        axis: a.axis,
        through: a.through && b.through,
    }
}

fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a.iter().zip(b).map(|(a, b)| a * b).sum()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::lang::{Language, use_in_this_thread};
    use serde_json::json;

    pub(crate) const BEARING_SEAT: ExpectedFit = ExpectedFit {
        diameter_mm: 22.2,
        depth_mm: 7.0,
    };

    /// Respuesta de `cad model dfm` 0.11.30 con los campos que se usan de cada agujero.
    pub(crate) fn exact_report(holes: &[Value]) -> String {
        json!({"ok": true, "findings": [], "measurements": {"holes": {"items": holes, "count": holes.len()}}})
            .to_string()
    }

    pub(crate) fn hole(diameter: f64, depth: f64, z: f64, through: bool) -> Value {
        json!({"diameter_mm": diameter, "depth_mm": depth, "xyz": [0.0, 0.0, z], "axis": [0.0, 0.0, 1.0], "through": through})
    }

    fn answer(stdout: String) -> CadOutput {
        CadOutput {
            code: Some(0),
            stdout,
            stderr: String::new(),
        }
    }

    fn findings(expected: &[ExpectedFit], holes: &[Value]) -> Vec<String> {
        fit_findings(expected, Some(&answer(exact_report(holes))))
    }

    #[test]
    fn only_a_hole_with_the_agreed_diameter_and_depth_is_accepted() {
        let fits = |holes: &[Value]| findings(&[BEARING_SEAT], holes).is_empty();
        assert!(fits(&[hole(22.2, 7.0, 0.0, true)]));
        assert!(fits(&[
            hole(5.0, 7.0, 0.0, true),
            hole(22.21, 6.99, 0.0, false)
        ]));
        for (diameter, depth) in [
            (21.0, 7.0),
            (22.15, 7.0),
            (22.25, 7.0),
            (22.2, 5.0),
            (22.2, 7.1),
        ] {
            assert!(
                !fits(&[hole(diameter, depth, 0.0, true)]),
                "{diameter} x {depth}"
            );
        }
        assert!(findings(&[], &[hole(21.0, 7.0, 0.0, true)]).is_empty());
    }

    #[test]
    fn each_requested_hole_needs_its_own() {
        let magnet = ExpectedFit {
            diameter_mm: 6.1,
            depth_mm: 2.0,
        };
        let magnets = [hole(6.1, 2.0, 0.0, false), hole(6.1, 2.0, 30.0, false)];
        assert!(findings(&[magnet; 2], &magnets).is_empty());
        assert_eq!(findings(&[magnet; 3], &magnets).len(), 1);
    }

    #[test]
    fn a_seat_that_crosses_several_colors_is_one_hole() {
        // Medidas reales de un alojamiento de 7 mm repartido en dos cuerpos.
        let two = [hole(22.2, 4.0, -1.5, true), hole(22.2, 3.0, 2.0, true)];
        assert!(findings(&[BEARING_SEAT], &two).is_empty());
        let three = [
            hole(22.2, 1.0, 6.5, true),
            hole(22.2, 4.0, 2.0, false),
            hole(22.2, 2.0, 5.0, true),
        ];
        assert!(findings(&[BEARING_SEAT], &three).is_empty());

        // Un ciego de 4 mm que otra capa vuelve más hondo ya no mide 4.
        let shallow = ExpectedFit {
            depth_mm: 4.0,
            ..BEARING_SEAT
        };
        assert_eq!(findings(&[shallow], &two).len(), 1);

        let apart = [hole(22.2, 4.0, -1.5, true), hole(22.2, 3.0, 2.5, true)];
        assert_eq!(findings(&[BEARING_SEAT], &apart).len(), 1, "hay un hueco");
        let mut aside = two.clone();
        aside[1]["xyz"] = json!([1.0, 0.0, 2.0]);
        assert_eq!(
            findings(&[BEARING_SEAT], &aside).len(),
            1,
            "no son concéntricos"
        );
        let facing = [hole(22.2, 4.0, -1.5, false), hole(22.2, 3.0, 2.0, false)];
        assert_eq!(
            findings(&[BEARING_SEAT], &facing).len(),
            1,
            "son dos ciegos"
        );
    }

    #[test]
    fn an_inclined_seat_is_joined_too() {
        let tilted = |depth: f64, along: f64| {
            let mut tilted = hole(22.2, depth, 0.0, true);
            tilted["axis"] = json!([0.5, 0.0, 0.866]);
            let round = |value: f64| (value * 1000.0).round() / 1000.0;
            tilted["xyz"] = json!([round(along * 0.5), 0.0, round(along * 0.866_025)]);
            tilted
        };
        let holes = [tilted(4.0, 2.0), tilted(3.0, 5.5)];
        assert!(findings(&[BEARING_SEAT], &holes).is_empty());
    }

    #[test]
    fn says_what_was_expected_and_what_the_part_has() {
        for (language, wrong, none) in [
            (
                Language::Es,
                "Encaje distinto del pedido: falta el agujero de 22.2 x 7 mm (diámetro x profundidad). Los más parecidos de la pieza miden 21 x 7 mm, 5 x 7 mm.",
                "la pieza no tiene otro",
            ),
            (
                Language::En,
                "Fit other than requested: the 22.2 x 7 mm hole (diameter x depth) is missing. The closest ones in the part measure 21 x 7 mm, 5 x 7 mm.",
                "the part has no other",
            ),
        ] {
            let _language = use_in_this_thread(language);
            let holes = [
                hole(5.0, 7.0, 0.0, true),
                hole(21.0, 7.0, 0.0, true),
                hole(21.0, 7.0, 40.0, true),
            ];
            let found = findings(&[BEARING_SEAT], &holes);
            assert!(found[0].starts_with(wrong), "{found:?}");
            assert!(findings(&[BEARING_SEAT], &[])[0].contains(none));
        }
    }

    #[test]
    fn what_could_not_be_measured_is_never_approved() {
        let _language = use_in_this_thread(Language::Es);
        let good = hole(22.2, 7.0, 0.0, true);
        let mut without_depth = good.clone();
        without_depth["depth_mm"] = Value::Null;
        let more_than_listed =
            exact_report(std::slice::from_ref(&good)).replace("\"count\":1", "\"count\":301");
        assert!(more_than_listed.contains("301"));
        for stdout in [
            String::new(),
            r#"{"ok": false, "error": "no engine"}"#.into(),
            r#"{"measurements": {"holes": {"error": "failed"}}}"#.into(),
            exact_report(&[good, without_depth]),
            more_than_listed,
        ] {
            let found = fit_findings(&[BEARING_SEAT], Some(&answer(stdout.clone())));
            assert_eq!(found.len(), 1, "{stdout}");
            assert!(found[0].starts_with("No se pudieron medir"), "{found:?}");
        }
        assert_eq!(fit_findings(&[BEARING_SEAT], None).len(), 1);
    }
}

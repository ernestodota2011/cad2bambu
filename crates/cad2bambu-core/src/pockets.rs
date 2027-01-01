//! Huecos cerrados por todos lados, como el de un imán que queda dentro de la pieza: lo que va en ellos
//! solo se puede meter con la impresión detenida.

use crate::fits::ExpectedFit;
use crate::measure::{Feature, cross};
use crate::tr;
use serde::{Deserialize, Serialize};

/// Un hueco con el techo algo inclinado no se puede tapar de una capa.
const UPRIGHT: f64 = 0.999;

/// Caja que ocupa el hueco en el diseño.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub(crate) struct Pocket {
    pub low: [f64; 3],
    pub high: [f64; 3],
}

impl Pocket {
    fn of(feature: &Feature) -> Self {
        let profile = &feature.profile;
        let [width, length] = [profile.width_mm, profile.length_mm];
        let half = |size: Option<f64>| size.unwrap_or_default() / 2.0;
        let [long, short] = match (profile.diameter_mm, length) {
            (Some(_), _) => [half(profile.diameter_mm); 2],
            (None, Some(_)) => [half(length), half(width)],
            // De cara a cara, un hexágono mide menos que de punta a punta.
            (None, None) => [half(width), half(width) * 2.0 / 3.0_f64.sqrt()],
        };
        let direction = feature.direction.unwrap_or([1.0, 0.0, 0.0]);
        let other = cross(feature.axis, direction);
        let reach = [0, 1, 2].map(|at| {
            let sideways = if profile.diameter_mm.is_some() {
                long * (1.0 - feature.axis[at].powi(2)).max(0.0).sqrt()
            } else {
                long * direction[at].abs() + short * other[at].abs()
            };
            sideways + profile.depth_mm / 2.0 * feature.axis[at].abs()
        });
        Self {
            low: [0, 1, 2].map(|at| feature.center[at] - reach[at]),
            high: [0, 1, 2].map(|at| feature.center[at] + reach[at]),
        }
    }
}

#[derive(Debug, Default)]
pub(crate) struct SealedPockets {
    /// Donde va otra pieza, con su techo plano hacia arriba.
    pub pockets: Vec<Pocket>,
    /// Impiden aprobar la pieza.
    pub impossible: Vec<String>,
}

pub(crate) fn sealed_pockets(expected: &[ExpectedFit], features: &[Feature]) -> SealedPockets {
    let mut sealed = SealedPockets::default();
    let is_sealed = |feature: &&Feature| {
        feature.open == [false; 2] && !feature.filled && expected.iter().any(|fit| fit.is(feature))
    };
    for feature in features.iter().filter(is_sealed) {
        if feature.axis[2].abs() > UPRIGHT {
            sealed.pockets.push(Pocket::of(feature));
        } else {
            let hole = feature.profile.text(false);
            sealed.impossible.push(tr!(
                es: "Encaje imposible de montar: {hole} queda tumbado y cerrado por todos lados, y lo que va dentro no entra ni con la impresión detenida. Ponlo de pie, con su contorno visto desde arriba, o déjalo abierto por un extremo.",
                en: "Fit that cannot be assembled: {hole} lies on its side, closed on every side, and what goes inside does not go in even with the print stopped. Stand it up, with its outline seen from above, or leave one end open.",
            ));
        }
    }
    sealed
}

/// Alturas de capa del laminado. La pieza empieza en la cama.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Layers {
    pub first: f64,
    pub height: f64,
}

impl Layers {
    /// Altura de la primera capa que tapa un hueco que termina en `top`: la pausa va justo antes. El
    /// laminador corta la pieza a media altura de cada capa.
    fn closing(self, top: f64) -> f64 {
        const ROUNDING: f64 = 1e-4;
        let Self { first, height } = self;
        if first / 2.0 > top + ROUNDING {
            return first;
        }
        let above = ((top + ROUNDING - first) / height + 0.5).ceil().max(1.0);
        first + above * height
    }

    /// Una por cada altura a la que se cierra algún hueco, de abajo arriba.
    pub fn pauses(self, pockets: &[Pocket], bottom: f64) -> Vec<f64> {
        let mut pauses: Vec<f64> = pockets
            .iter()
            .map(|pocket| self.closing(pocket.high[2] - bottom))
            .collect();
        pauses.sort_by(f64::total_cmp);
        pauses.dedup_by(|a, b| (*a - *b).abs() < self.height / 2.0);
        pauses
    }
}

pub(crate) const PAUSES_ENTRY: &str = "Metadata/custom_gcode_per_layer.xml";

/// Las pausas como las guarda Bambu Studio al ponerlas a mano en la barra de capas. `1` es una pausa.
pub(crate) fn pauses_xml(pauses: &[f64], filament_count: usize) -> String {
    let layers: String = pauses
        .iter()
        .map(|z| format!("<layer top_z=\"{z:.5}\" type=\"1\" extruder=\"1\" color=\"\" extra=\"\" gcode=\"M400 U1\"/>\n"))
        .collect();
    let mode = if filament_count > 1 {
        "MultiAsSingle"
    } else {
        "SingleExtruder"
    };
    format!(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<custom_gcodes_per_layer>\n<plate>\n<plate_info id=\"1\"/>\n{layers}<mode value=\"{mode}\"/>\n</plate>\n</custom_gcodes_per_layer>\n"
    )
}

/// Alturas de las capas antes de las que se detiene el G-code.
pub(crate) fn read_pauses(gcode: &str) -> Vec<f64> {
    let mut layer: Option<f64> = None;
    let mut pauses = Vec::new();
    for line in gcode.lines().map(str::trim) {
        if let Some(z) = line.strip_prefix("; Z_HEIGHT: ") {
            layer = z.parse().ok();
        } else if line == "; PAUSE_PRINTING" {
            pauses.extend(layer);
        }
    }
    pauses
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::measure::tests::hole;
    use crate::measure::{FitShape, Profile};

    fn sealed(center: [f64; 3]) -> Feature {
        Feature {
            open: [false; 2],
            ..hole(6.2, 2.2, center, false)
        }
    }

    const MAGNET: ExpectedFit = ExpectedFit::round_hole(6.2, 2.2);

    #[test]
    fn only_an_agreed_hole_closed_on_every_side_stops_the_print() {
        let at = [10.0, 5.0, 4.1];
        let found = sealed_pockets(&[MAGNET], &[sealed(at), hole(6.2, 2.2, at, false)]);
        assert_eq!(found.pockets.len(), 1);
        let Pocket { low, high } = found.pockets[0];
        for (found, expected) in low.into_iter().zip([6.9, 1.9, 3.0]) {
            assert!((found - expected).abs() < 1e-9, "{low:?}");
        }
        assert!((high[2] - 5.2).abs() < 1e-9, "{high:?}");
        assert!(found.impossible.is_empty());

        let other = sealed_pockets(&[], &[sealed(at)]);
        assert!(other.pockets.is_empty() && other.impossible.is_empty());

        let filled = Feature {
            filled: true,
            ..sealed(at)
        };
        assert!(sealed_pockets(&[MAGNET], &[filled]).pockets.is_empty());

        let lying = Feature {
            axis: [1.0, 0.0, 0.0],
            ..sealed(at)
        };
        let lying = sealed_pockets(&[MAGNET], &[lying]);
        assert!(lying.pockets.is_empty());
        assert_eq!(lying.impossible.len(), 1);
    }

    #[test]
    fn the_box_of_a_pocket_covers_its_outline_turned() {
        let turned = |shape, width_mm, length_mm, direction| {
            let profile = Profile {
                shape,
                diameter_mm: None,
                width_mm: Some(width_mm),
                length_mm,
                depth_mm: 2.0,
            };
            let Pocket { low, high } = Pocket::of(&Feature {
                profile,
                direction: Some(direction),
                ..sealed([0.0; 3])
            });
            [0, 1, 2].map(|at| high[at] - low[at])
        };
        let near = |a: [f64; 3], b: [f64; 3]| a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-6);
        let bar = turned(FitShape::Rectangle, 3.0, Some(10.0), [0.0, 1.0, 0.0]);
        assert!(near(bar, [3.0, 10.0, 2.0]), "{bar:?}");
        let nut = turned(FitShape::Hexagon, 5.5, None, [1.0, 0.0, 0.0]);
        assert!(near(nut, [5.5, 6.350_853, 2.0]), "{nut:?}");
    }

    #[test]
    fn the_pause_comes_right_before_the_layer_that_covers_the_pocket() {
        let layers = Layers {
            first: 0.2,
            height: 0.2,
        };
        // Comprobado con Bambu Studio: un hueco hasta 5.2 se tapa en la capa de 5.4.
        for (top, expected) in [
            (5.2, 5.4),
            (5.25, 5.4),
            (5.31, 5.6),
            (0.05, 0.2),
            (0.2, 0.4),
        ] {
            let found = layers.closing(top);
            assert!((found - expected).abs() < 1e-9, "{top}: {found}");
        }
        let fine = Layers {
            first: 0.2,
            height: 0.08,
        };
        assert!((fine.closing(1.0) - 1.08).abs() < 1e-9);

        let up_to = |top: f64| Pocket {
            low: [0.0; 3],
            high: [1.0, 1.0, top],
        };
        let pauses = layers.pauses(&[up_to(9.2), up_to(5.2), up_to(5.2)], 2.0);
        assert_eq!(pauses.len(), 2, "{pauses:?}");
        assert!((pauses[0] - 3.4).abs() < 1e-9 && (pauses[1] - 7.4).abs() < 1e-9);
    }

    #[test]
    fn the_pauses_are_read_back_from_the_gcode() {
        let gcode = "; PAUSE_PRINTING\n; Z_HEIGHT: 5.2\nG1 X1\n; Z_HEIGHT: 5.4\n; PAUSE_PRINTING\nM400 U1\n";
        assert_eq!(read_pauses(gcode), [5.4]);
        let xml = pauses_xml(&[5.4, 7.0], 2);
        assert_eq!(xml.matches("type=\"1\"").count(), 2);
        assert!(xml.contains("top_z=\"5.40000\"") && xml.contains("MultiAsSingle"));
    }
}

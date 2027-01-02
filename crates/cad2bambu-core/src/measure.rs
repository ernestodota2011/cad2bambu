//! Agujeros y espigas de la pieza, medidos en su geometría exacta con un script que corre en `cad`.

use crate::cad_cli::{CAD_TIMEOUT, CadOutput, cad_failed, run_cad};
use crate::profiles::format_dim;
use crate::threemf::io_err;
use crate::{CoreError, ErrorCode, ToolchainPaths, tr};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::Path;

const MEASURE_SCRIPT: &str = include_str!("cad_measure.py");
pub(crate) const MEASURE_FILE: &str = "cad_measure.py";
/// Entre un rodamiento apretado y uno suelto hay una o dos décimas. La geometría es exacta: solo se deja
/// lo que se aparta una medida redondeada a la centésima.
pub(crate) const TOLERANCE_MM: f64 = 0.02;
/// Lo que se apartan dos tramos del mismo agujero, o dos distancias iguales, por redondear sus centros.
pub(crate) const SAME_PLACE_MM: f64 = 0.05;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FitShape {
    #[default]
    Round,
    Hexagon,
    Slot,
    Rectangle,
    D,
}

impl FitShape {
    pub const ALL: [Self; 5] = [
        Self::Round,
        Self::Hexagon,
        Self::Slot,
        Self::Rectangle,
        Self::D,
    ];

    /// Como se escribe en los parámetros.
    pub fn name(self) -> &'static str {
        match self {
            Self::Round => "round",
            Self::Hexagon => "hexagon",
            Self::Slot => "slot",
            Self::Rectangle => "rectangle",
            Self::D => "d",
        }
    }
}

/// Contorno y profundidad de un agujero, o de la espiga que entra en él.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Profile {
    pub shape: FitShape,
    /// De un redondo, y del círculo de una D.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diameter_mm: Option<f64>,
    /// El lado corto; en un hexágono, entre caras; en una D, de la cara plana al lado opuesto.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width_mm: Option<f64>,
    /// El lado largo de una ranura, de punta a punta, o de un rectángulo.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub length_mm: Option<f64>,
    /// Largo de la pared recta, sin chaflanes ni redondeos.
    pub depth_mm: f64,
}

impl Profile {
    pub const fn round(diameter_mm: f64, depth_mm: f64) -> Self {
        Self {
            shape: FitShape::Round,
            diameter_mm: Some(diameter_mm),
            width_mm: None,
            length_mm: None,
            depth_mm,
        }
    }

    pub(crate) fn sizes(&self) -> [Option<f64>; 4] {
        [
            self.diameter_mm,
            self.width_mm,
            self.length_mm,
            Some(self.depth_mm),
        ]
    }

    pub(crate) fn matches(&self, other: &Self) -> bool {
        let same = |(a, b): (Option<f64>, Option<f64>)| match (a, b) {
            (Some(a), Some(b)) => (a - b).abs() <= TOLERANCE_MM,
            (None, None) => true,
            _ => false,
        };
        self.shape == other.shape && self.sizes().into_iter().zip(other.sizes()).all(same)
    }

    /// Como se escribe junto a su letra en una vista.
    pub(crate) fn short_text(&self) -> String {
        format!("{} x {}", self.outline_text(), format_dim(self.depth_mm))
    }

    pub(crate) fn outline_text(&self) -> String {
        let [diameter, width, length] = self.texts();
        match self.shape {
            FitShape::Round => format!("Ø{diameter}"),
            FitShape::Hexagon => format!("hex {width}"),
            FitShape::Slot | FitShape::Rectangle => format!("{length} x {width}"),
            FitShape::D => format!("D {diameter}/{width}"),
        }
    }

    fn texts(&self) -> [String; 3] {
        [self.diameter_mm, self.width_mm, self.length_mm]
            .map(|size| size.map(format_dim).unwrap_or_default())
    }

    pub(crate) fn text(&self, is_peg: bool) -> String {
        let depth = format_dim(self.depth_mm);
        let [diameter, width, length] = self.texts();
        if is_peg {
            return match self.shape {
                FitShape::Round => tr!(
                    es: "espiga redonda de {diameter} mm de diámetro y {depth} mm de largo",
                    en: "round peg, {diameter} mm in diameter and {depth} mm long",
                ),
                FitShape::Hexagon => tr!(
                    es: "espiga hexagonal de {width} mm entre caras y {depth} mm de largo",
                    en: "hexagonal peg, {width} mm across flats and {depth} mm long",
                ),
                FitShape::Slot => tr!(
                    es: "espiga de puntas redondas de {length} x {width} mm y {depth} mm de largo",
                    en: "round-ended peg, {length} x {width} mm and {depth} mm long",
                ),
                FitShape::Rectangle => tr!(
                    es: "espiga rectangular de {length} x {width} mm y {depth} mm de largo",
                    en: "rectangular peg, {length} x {width} mm and {depth} mm long",
                ),
                FitShape::D => tr!(
                    es: "eje en D de {diameter} mm de diámetro, {width} mm en la cara plana y {depth} mm de largo",
                    en: "D shaft, {diameter} mm in diameter, {width} mm across the flat and {depth} mm long",
                ),
            };
        }
        match self.shape {
            FitShape::Round => tr!(
                es: "agujero redondo de {diameter} mm de diámetro y {depth} mm de profundidad",
                en: "round hole, {diameter} mm in diameter and {depth} mm deep",
            ),
            FitShape::Hexagon => tr!(
                es: "agujero hexagonal de {width} mm entre caras y {depth} mm de profundidad",
                en: "hexagonal hole, {width} mm across flats and {depth} mm deep",
            ),
            FitShape::Slot => tr!(
                es: "ranura de {length} x {width} mm y {depth} mm de profundidad",
                en: "slot, {length} x {width} mm and {depth} mm deep",
            ),
            FitShape::Rectangle => tr!(
                es: "hueco rectangular de {length} x {width} mm y {depth} mm de profundidad",
                en: "rectangular hole, {length} x {width} mm and {depth} mm deep",
            ),
            FitShape::D => tr!(
                es: "agujero en D de {diameter} mm de diámetro, {width} mm en la cara plana y {depth} mm de profundidad",
                en: "D hole, {diameter} mm in diameter, {width} mm across the flat and {depth} mm deep",
            ),
        }
    }
}

/// Agujero o espiga tal como lo devuelve el script.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct Feature {
    #[serde(flatten)]
    pub profile: Profile,
    pub hole: bool,
    /// Apunta hacia arriba; los tumbados, hacia atrás o hacia la derecha.
    pub axis: [f64; 3],
    pub center: [f64; 3],
    /// Hacia dónde va su lado largo o, si no tiene, la cara plana.
    #[serde(default)]
    pub direction: Option<[f64; 3]>,
    /// Abierto por los dos extremos en su propio cuerpo.
    pub through: bool,
    /// Si nada de la pieza tapa el extremo del que sale el eje y el extremo al que apunta.
    pub open: [bool; 2],
    /// Agujero ocupado por otro cuerpo de la pieza, como el relleno de otro color.
    #[serde(default)]
    pub filled: bool,
}

#[derive(Deserialize)]
struct Measured {
    features: Vec<Feature>,
}

/// Mide el modelo que `cad` construyó, con sus archivos de paso en `dir`.
pub(crate) async fn measure_part(
    toolchain: &ToolchainPaths,
    model_id: &str,
    dir: &Path,
) -> Result<Vec<Feature>, CoreError> {
    let [script, model, target] =
        [MEASURE_FILE, "measure.xbf", "measure.json"].map(|name| dir.join(name));
    fs::write(&script, MEASURE_SCRIPT).map_err(io_err)?;
    let [script, model, answer] = [&script, &model, &target].map(|path| path.to_string_lossy());
    let failed = |step: &str, output: &CadOutput| {
        cad_failed(
            step,
            output,
            &tr!(es: "Repite la operación.", en: "Try again."),
        )
    };
    let export = ["model", "export", model_id, &model];
    let exported = run_cad(toolchain, &export, dir, CAD_TIMEOUT).await?;
    if !exported.success() {
        return Err(failed("cad model export", &exported));
    }
    let run = ["run", &script, &model, &answer];
    let measured = run_cad(toolchain, &run, dir, CAD_TIMEOUT).await?;
    if !measured.success() {
        return Err(failed(MEASURE_FILE, &measured));
    }
    let text = fs::read(&target).map_err(io_err)?;
    let measured: Measured = serde_json::from_slice(&text).map_err(|e| {
        CoreError::new(
            ErrorCode::ProcessFailed,
            format!("{MEASURE_FILE}: {e}"),
            tr!(es: "Repite la operación.", en: "Try again."),
        )
    })?;
    Ok(one_per_cavity(join_stacked(measured.features)))
}

/// Un hueco cerrado de caras planas se ve como un rectángulo desde cada uno de sus lados. Se queda el que
/// no es un rectángulo y, si todos lo son, el que está de pie.
fn one_per_cavity(features: Vec<Feature>) -> Vec<Feature> {
    let rank = |feature: &Feature| {
        let is_rectangle = feature.profile.shape == FitShape::Rectangle;
        (!is_rectangle, feature.axis[2].abs())
    };
    let is_closed = |feature: &Feature| feature.hole && feature.open == [false; 2];
    let is_same = |a: &Feature, b: &Feature| {
        let gap = [0, 1, 2].map(|i| b.center[i] - a.center[i]);
        is_closed(a) && is_closed(b) && dot(gap, gap).sqrt() <= SAME_PLACE_MM
    };
    let mut kept: Vec<Feature> = Vec::new();
    for feature in features {
        match kept.iter_mut().find(|other| is_same(other, &feature)) {
            Some(other) if rank(&feature) > rank(other) => *other = feature,
            Some(_) => {}
            None => kept.push(feature),
        }
    }
    kept
}

/// Cada cuerpo se mide por separado: un alojamiento que atraviesa dos colores llega en dos tramos.
fn join_stacked(features: Vec<Feature>) -> Vec<Feature> {
    let mut joined: Vec<Feature> = Vec::new();
    for mut feature in features {
        while let Some(at) = joined.iter().position(|other| continues(&feature, other)) {
            feature = join(feature, joined.remove(at));
        }
        joined.push(feature);
    }
    joined
}

/// Dos agujeros ciegos que se miran, como los de dos imanes, son dos encajes y no uno.
fn continues(a: &Feature, b: &Feature) -> bool {
    let flat = |feature: &Feature| Profile {
        depth_mm: 0.0,
        ..feature.profile
    };
    let is_same_turn = match (a.direction, b.direction) {
        (Some(a), Some(b)) => dot(a, b).abs() > 0.999,
        (None, None) => true,
        _ => false,
    };
    let (aside, along) = offset(a, b);
    (a.through || b.through)
        && a.hole == b.hole
        && flat(a).matches(&flat(b))
        && is_same_turn
        && dot(a.axis, b.axis).abs() > 0.999
        && aside <= SAME_PLACE_MM
        && (along.abs() - (a.profile.depth_mm + b.profile.depth_mm) / 2.0).abs() <= SAME_PLACE_MM
}

fn join(a: Feature, b: Feature) -> Feature {
    let [deep_a, deep_b] = [&a, &b].map(|feature| feature.profile.depth_mm);
    let (_, along) = offset(&a, &b);
    let (low, high) = if along > 0.0 { (&a, &b) } else { (&b, &a) };
    Feature {
        profile: Profile {
            depth_mm: deep_a + deep_b,
            ..a.profile
        },
        center: [0, 1, 2]
            .map(|i| (a.center[i] * deep_a + b.center[i] * deep_b) / (deep_a + deep_b)),
        through: a.through && b.through,
        open: [low.open[0], high.open[1]],
        filled: a.filled || b.filled,
        ..a
    }
}

/// Cuánto se aparta el centro de `b` del eje de `a`, y cuánto avanza a lo largo de él.
pub(crate) fn offset(a: &Feature, b: &Feature) -> (f64, f64) {
    let gap = [0, 1, 2].map(|i| b.center[i] - a.center[i]);
    let along = dot(gap, a.axis);
    let aside = [0, 1, 2].map(|i| gap[i] - along * a.axis[i]);
    (dot(aside, aside).sqrt(), along)
}

pub(crate) fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

pub(crate) fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a.iter().zip(b).map(|(a, b)| a * b).sum()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn hole(diameter: f64, depth: f64, center: [f64; 3], through: bool) -> Feature {
        Feature {
            profile: Profile::round(diameter, depth),
            hole: true,
            axis: [0.0, 0.0, 1.0],
            center,
            direction: None,
            through,
            open: [through, true],
            filled: false,
        }
    }

    pub(crate) fn answer(features: &[Feature]) -> String {
        serde_json::json!({ "features": features }).to_string()
    }

    fn at(depth: f64, z: f64, through: bool) -> Feature {
        hole(22.2, depth, [0.0, 0.0, z], through)
    }

    #[test]
    fn a_seat_that_crosses_several_colors_is_one_hole() {
        // Medidas reales de un alojamiento de 7 mm repartido en dos cuerpos.
        let two = vec![at(4.0, -1.5, true), at(3.0, 2.0, true)];
        let one = join_stacked(two.clone());
        assert_eq!(one.len(), 1);
        assert!(one[0].profile.matches(&Profile::round(22.2, 7.0)));
        assert!((one[0].center[2] - 0.0).abs() < 1e-9);

        let blind = [at(1.0, 6.5, true), at(4.0, 2.0, false), at(2.0, 5.0, true)];
        for order in [[0, 1, 2], [2, 0, 1], [1, 2, 0]] {
            let one = join_stacked(order.map(|i| blind[i].clone()).to_vec());
            assert_eq!(one.len(), 1, "{order:?}");
            assert_eq!(one[0].open, [false, true]);
            assert!(!one[0].through);
        }

        let apart = vec![at(4.0, -1.5, true), at(3.0, 2.5, true)];
        let mut aside = two.clone();
        aside[1].center[0] = 1.0;
        let facing = vec![at(4.0, -1.5, false), at(3.0, 2.0, false)];
        let mut peg = two.clone();
        peg[1].hole = false;
        let mut slot = two;
        slot[1].profile.shape = FitShape::Slot;
        for (two, why) in [
            (apart, "hay un hueco"),
            (aside, "no son concéntricos"),
            (facing, "son dos ciegos"),
            (peg, "uno es una espiga"),
            (slot, "tienen otra forma"),
        ] {
            assert_eq!(join_stacked(two).len(), 2, "{why}");
        }
    }

    #[test]
    fn a_closed_cavity_seen_from_several_sides_is_one_hole() {
        let side = |shape, axis, center: [f64; 3]| Feature {
            profile: Profile {
                shape,
                diameter_mm: None,
                width_mm: Some(5.0),
                length_mm: Some(5.0),
                depth_mm: 5.0,
            },
            axis,
            center,
            open: [false; 2],
            ..at(5.0, 0.0, false)
        };
        let [x, y, z] = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
        let here = [1.0, 2.0, 3.0];
        let box_sides = [x, y, z].map(|axis| side(FitShape::Rectangle, axis, here));
        for order in [[0, 1, 2], [2, 1, 0], [1, 2, 0]] {
            let one = one_per_cavity(order.map(|i| box_sides[i].clone()).to_vec());
            assert_eq!(one.len(), 1, "{order:?}");
            assert_eq!(one[0].axis, z);
        }
        let lying = vec![
            side(FitShape::Rectangle, z, here),
            side(FitShape::Hexagon, x, here),
        ];
        let one = one_per_cavity(lying);
        assert_eq!((one.len(), one[0].profile.shape), (1, FitShape::Hexagon));

        let apart = vec![
            side(FitShape::Rectangle, z, here),
            side(FitShape::Rectangle, z, [9.0, 2.0, 3.0]),
        ];
        assert_eq!(one_per_cavity(apart).len(), 2);
        let open = vec![at(5.0, 0.0, false), at(5.0, 0.0, false)];
        assert_eq!(one_per_cavity(open).len(), 2);
    }

    #[test]
    fn an_inclined_seat_is_joined_too() {
        let tilted = |depth: f64, along: f64| {
            let round = |value: f64| (value * 1000.0).round() / 1000.0;
            Feature {
                axis: [0.5, 0.0, 0.866],
                center: [round(along * 0.5), 0.0, round(along * 0.866_025)],
                ..at(depth, 0.0, true)
            }
        };
        assert_eq!(
            join_stacked(vec![tilted(4.0, 2.0), tilted(3.0, 5.5)]).len(),
            1
        );
    }

    #[test]
    fn two_hexagons_turned_differently_are_not_the_same_hole() {
        let hexagon = |z: f64, direction: [f64; 3]| Feature {
            profile: Profile {
                shape: FitShape::Hexagon,
                diameter_mm: None,
                width_mm: Some(5.5),
                length_mm: None,
                depth_mm: 4.0,
            },
            direction: Some(direction),
            ..at(4.0, z, true)
        };
        let straight = hexagon(0.0, [1.0, 0.0, 0.0]);
        let same = hexagon(4.0, [-1.0, 0.0, 0.0]);
        let turned = hexagon(4.0, [0.966, 0.259, 0.0]);
        assert_eq!(join_stacked(vec![straight.clone(), same]).len(), 1);
        assert_eq!(join_stacked(vec![straight, turned]).len(), 2);
    }
}

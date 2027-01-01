//! Letras y medidas que se dibujan en las vistas, para hablar de un agujero o una espiga sin describirlos.

use crate::measure::{Feature, Profile, SAME_PLACE_MM, cross, dot};
use crate::profiles::format_dim;
use crate::tr;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// Sin la I y la O, que se confunden con números. Más letras no caben en una vista que se pueda leer.
const LETTERS: [char; 12] = ['A', 'B', 'C', 'D', 'E', 'F', 'G', 'H', 'J', 'K', 'L', 'M'];
/// De una rejilla con más agujeros iguales solo se dibuja uno.
const MOST_DRAWN: usize = 12;
/// Más estrecho que esto, un relieve rectangular suele ser el trazo de una letra.
const MIN_TAB_MM: f64 = 3.0;
const SIZE_COLOR: &str = "#D03A2B";
const FEATURE_COLOR: &str = "#1F6FB2";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum View {
    Top,
    Front,
    Right,
}

impl View {
    /// Eje del espacio hacia el que mira: X, Y o Z.
    fn axis(self) -> usize {
        match self {
            Self::Right => 0,
            Self::Front => 1,
            Self::Top => 2,
        }
    }

    /// Lo que en la imagen va de izquierda a derecha.
    fn across(self) -> [f64; 3] {
        match self {
            Self::Right => [0.0, 1.0, 0.0],
            Self::Front | Self::Top => [1.0, 0.0, 0.0],
        }
    }

    pub(crate) fn camera(self) -> &'static str {
        match self {
            Self::Top => "top",
            Self::Front => "front",
            Self::Right => "right",
        }
    }
}

/// De qué lado de la pieza se ve.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Side {
    /// El que enseña la vista.
    Facing,
    /// El contrario: la vista lo marca a través de la pieza.
    Opposite,
    /// Ninguno: es un hueco cerrado.
    Inside,
}

/// Agujeros o espigas iguales, con la letra que llevan en la vista.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PartMeasure {
    pub letter: char,
    pub view: View,
    pub side: Side,
    pub peg: bool,
    #[serde(flatten)]
    pub profile: Profile,
    pub through: bool,
    pub count: usize,
    /// En el orden de sus números: A1, A2… Como mucho, doce.
    pub centers_mm: Vec<[f64; 3]>,
}

impl PartMeasure {
    fn label(&self, index: usize) -> String {
        match self.count {
            1 => self.letter.to_string(),
            count if count > MOST_DRAWN => format!("{} ({count})", self.letter),
            _ => format!("{}{}", self.letter, index + 1),
        }
    }

    pub fn text(&self) -> String {
        let name = match self.count {
            1 => self.letter.to_string(),
            count if count > MOST_DRAWN => {
                tr!(es: "{} (hay {count} iguales)", en: "{} ({count} equal ones)", self.letter)
            }
            count => tr!(es: "{0}1 a {0}{count}", en: "{0}1 to {0}{count}", self.letter),
        };
        let mut text = format!("{name}: {}", self.profile.text(self.peg));
        if self.through {
            text += &tr!(es: ", pasante", en: ", all the way through");
        }
        let place = self.place();
        if !place.is_empty() {
            text += ", ";
            text += &place;
        }
        let centers: Vec<String> = self
            .centers_mm
            .iter()
            .map(|center| format!("({})", center.map(short_dim).join(", ")))
            .collect();
        text + &tr!(es: ". Centro en {}", en: ". Center at {}", centers.join(" "))
    }

    fn place(&self) -> String {
        match (self.side, self.view) {
            (Side::Facing, _) => String::new(),
            (Side::Inside, _) => tr!(es: "cerrado por dentro", en: "closed inside"),
            (Side::Opposite, View::Top) => tr!(es: "por debajo", en: "on the underside"),
            (Side::Opposite, View::Front) => tr!(es: "por detrás", en: "at the back"),
            (Side::Opposite, View::Right) => {
                tr!(es: "por la izquierda", en: "on the left side")
            }
        }
    }
}

fn short_dim(value: f64) -> String {
    format_dim((value * 100.0).round() / 100.0 + 0.0)
}

/// Lo que se marca de la pieza: sus agujeros y las espigas que salen de ella.
#[derive(Debug, Default)]
pub(crate) struct Marked {
    pub measures: Vec<PartMeasure>,
    /// Los que se quedaron sin letra.
    pub unlettered: usize,
}

pub(crate) fn part_measures(features: &[Feature]) -> Marked {
    let mut marked: Vec<&Feature> = features
        .iter()
        .filter(|feature| feature.hole || is_tab(feature))
        .collect();
    // De arriba abajo y de izquierda a derecha, como se lee la vista superior.
    marked.sort_by(|a, b| {
        let key = |feature: &Feature| {
            let [x, y, z] = feature.center.map(|value| (value * 10.0).round());
            (!feature.hole, [-y, x, -z])
        };
        let ((peg_a, a), (peg_b, b)) = (key(a), key(b));
        peg_a.cmp(&peg_b).then(
            a.iter()
                .zip(&b)
                .map(|(a, b)| a.total_cmp(b))
                .find(|order| order.is_ne())
                .unwrap_or(std::cmp::Ordering::Equal),
        )
    });
    let mut groups: Vec<PartMeasure> = Vec::new();
    let mut unlettered = 0;
    for feature in marked {
        let (view, side) = seen_from(feature);
        let same = groups.iter_mut().find(|group| {
            group.peg != feature.hole
                && group.view == view
                && group.side == side
                && group.through == feature.through
                && group.profile.matches(&feature.profile)
        });
        match same {
            Some(group) => {
                group.count += 1;
                if group.count <= MOST_DRAWN {
                    group.centers_mm.push(feature.center);
                }
            }
            None => {
                let Some(letter) = LETTERS.get(groups.len()) else {
                    unlettered += 1;
                    continue;
                };
                groups.push(PartMeasure {
                    letter: *letter,
                    view,
                    side,
                    peg: !feature.hole,
                    profile: feature.profile,
                    through: feature.through,
                    count: 1,
                    centers_mm: vec![feature.center],
                });
            }
        }
    }
    Marked {
        measures: groups,
        unlettered,
    }
}

/// El contorno de un cuerpo entero también es una «espiga», abierta por los dos lados.
fn is_tab(feature: &Feature) -> bool {
    !feature.hole
        && !feature.through
        && [feature.profile.width_mm, feature.profile.length_mm]
            .iter()
            .flatten()
            .all(|side| *side >= MIN_TAB_MM)
}

fn seen_from(feature: &Feature) -> (View, Side) {
    let steepest = |view: &View| feature.axis[view.axis()].abs();
    let view = [View::Right, View::Front, View::Top]
        .into_iter()
        .max_by(|a, b| steepest(a).total_cmp(&steepest(b)))
        .unwrap_or(View::Top);
    let points_up = feature.axis[view.axis()] > 0.0;
    // La vista frontal mira desde -Y; las otras dos, desde el lado positivo.
    let facing = usize::from(points_up != (view == View::Front));
    let side = match (feature.open[facing], feature.open[1 - facing]) {
        (true, _) => Side::Facing,
        (false, true) => Side::Opposite,
        (false, false) => Side::Inside,
    };
    (view, side)
}

/// Las líneas de medida de una vista, como las lee `cad threemf snapshot --measurements`.
pub(crate) fn view_lines(
    view: View,
    low: [f64; 3],
    high: [f64; 3],
    measures: &[PartMeasure],
    features: &[Feature],
) -> Value {
    let size = |axis: usize| format_dim(((high[axis] - low[axis]) * 100.0).round() / 100.0);
    let line = |start: [f64; 3], end: [f64; 3], label: String| json!({"start": start, "end": end, "label": label, "color": SIZE_COLOR});
    let width = tr!(es: "Ancho {} mm", en: "Width {} mm", size(0));
    let depth = tr!(es: "Fondo {} mm", en: "Depth {} mm", size(1));
    let height = tr!(es: "Alto {} mm", en: "Height {} mm", size(2));
    let ([x0, y0, z0], [x1, y1, z1]) = (low, high);
    let mut lines = match view {
        View::Top => vec![
            line([x0, y0, z1], [x1, y0, z1], width),
            line([x1, y0, z1], [x1, y1, z1], depth),
        ],
        View::Front => vec![
            line([x0, y0, z0], [x1, y0, z0], width),
            line([x1, y0, z0], [x1, y0, z1], height),
        ],
        View::Right => vec![
            line([x1, y0, z0], [x1, y1, z0], depth),
            line([x1, y1, z0], [x1, y1, z1], height),
        ],
    };
    for measure in measures.iter().filter(|measure| measure.view == view) {
        let drawn = if measure.count > MOST_DRAWN {
            1
        } else {
            measure.count
        };
        for (index, center) in measure.centers_mm.iter().take(drawn).enumerate() {
            let Some(feature) = features.iter().find(|feature| feature.center == *center) else {
                continue;
            };
            let [start, end] = across(feature, view);
            let mut label = format!("{} {}", measure.label(index), measure.profile.short_text());
            let place = measure.place();
            if !place.is_empty() {
                label += &format!(" ({place})");
            }
            lines.push(json!({"start": start, "end": end, "label": label, "color": FEATURE_COLOR}));
        }
    }
    Value::Array(lines)
}

/// De pared a pared, por el lado que mejor dice su tamaño.
fn across(feature: &Feature, view: View) -> [[f64; 3]; 2] {
    let profile = &feature.profile;
    let flat = feature.direction;
    let (way, size) = match (flat, profile.length_mm, profile.diameter_mm) {
        (Some(long), Some(length), _) => (long, length),
        (Some(flat), _, Some(diameter)) => (cross(feature.axis, flat), diameter),
        (Some(flat), _, None) => (flat, profile.width_mm.unwrap_or_default()),
        (None, _, diameter) => {
            let across = view.across();
            let sunk = dot(across, feature.axis);
            let level = [0, 1, 2].map(|i| across[i] - sunk * feature.axis[i]);
            let length = dot(level, level).sqrt();
            (
                level.map(|value| value / length),
                diameter.unwrap_or_default(),
            )
        }
    };
    // `cad` dibuja la línea a un lado o al otro según su sentido.
    let way = if dot(way, view.across()) < -SAME_PLACE_MM {
        way.map(|value| -value)
    } else {
        way
    };
    [-0.5, 0.5].map(|half| [0, 1, 2].map(|i| feature.center[i] + way[i] * size * half))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lang::{Language, use_in_this_thread};
    use crate::measure::FitShape;
    use crate::measure::tests::hole;

    fn screw(x: f64, y: f64) -> Feature {
        hole(3.4, 5.0, [x, y, 2.5], true)
    }

    fn slot() -> Feature {
        Feature {
            profile: Profile {
                shape: FitShape::Slot,
                diameter_mm: None,
                width_mm: Some(4.0),
                length_mm: Some(12.0),
                depth_mm: 3.0,
            },
            direction: Some([-1.0, 0.0, 0.0]),
            ..hole(4.0, 3.0, [0.0, 0.0, 3.5], false)
        }
    }

    fn peg(through: bool) -> Feature {
        Feature {
            hole: false,
            through,
            ..hole(6.0, 4.0, [0.0, 0.0, 7.0], false)
        }
    }

    #[test]
    fn equal_holes_share_a_letter_and_are_numbered_as_the_top_view_is_read() {
        let _language = use_in_this_thread(Language::Es);
        let features = [
            peg(false),
            screw(10.0, -10.0),
            slot(),
            screw(-10.0, 10.0),
            screw(10.0, 10.0),
            peg(true),
        ];
        let measures = part_measures(&features).measures;
        let texts: Vec<String> = measures.iter().map(PartMeasure::text).collect();
        assert_eq!(
            texts,
            [
                "A1 a A3: agujero redondo de 3.4 mm de diámetro y 5 mm de profundidad, pasante. Centro en (-10, 10, 2.5) (10, 10, 2.5) (10, -10, 2.5)",
                "B: ranura de 12 x 4 mm y 3 mm de profundidad. Centro en (0, 0, 3.5)",
                "C: espiga redonda de 6 mm de diámetro y 4 mm de largo. Centro en (0, 0, 7)",
            ],
            "el contorno de la pieza no es una espiga"
        );

        let lines = view_lines(
            View::Top,
            [-20.0, -15.0, 0.0],
            [20.0, 15.0, 9.0],
            &measures,
            &features,
        );
        let labels: Vec<&str> = lines
            .as_array()
            .unwrap()
            .iter()
            .map(|line| line["label"].as_str().unwrap())
            .collect();
        assert_eq!(
            labels,
            [
                "Ancho 40 mm",
                "Fondo 30 mm",
                "A1 Ø3.4 x 5",
                "A2 Ø3.4 x 5",
                "A3 Ø3.4 x 5",
                "B 12 x 4 x 3",
                "C Ø6 x 4"
            ]
        );
        assert_eq!(lines[5]["start"], json!([-6.0, 0.0, 3.5]));
        assert_eq!(lines[5]["end"], json!([6.0, 0.0, 3.5]));
    }

    #[test]
    fn each_hole_goes_to_the_view_it_opens_to() {
        let _language = use_in_this_thread(Language::En);
        let open = |axis: [f64; 3], open: [bool; 2]| Feature {
            axis,
            open,
            ..hole(8.0, 3.0, [0.0; 3], false)
        };
        let (x, y, z) = ([1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]);
        for (feature, view, side, said) in [
            (
                open(z, [false, true]),
                View::Top,
                Side::Facing,
                "8 mm in diameter and 3 mm deep. ",
            ),
            (
                open(z, [true, false]),
                View::Top,
                Side::Opposite,
                "on the underside",
            ),
            (
                open(z, [false, false]),
                View::Top,
                Side::Inside,
                "closed inside",
            ),
            (open(y, [true, false]), View::Front, Side::Facing, "deep. "),
            (
                open(y, [false, true]),
                View::Front,
                Side::Opposite,
                "at the back",
            ),
            (open(x, [false, true]), View::Right, Side::Facing, "deep. "),
            (
                open(x, [true, false]),
                View::Right,
                Side::Opposite,
                "on the left side",
            ),
            // Un taladro que entra por delante y baja: su eje apunta hacia arriba y hacia delante.
            (
                open([0.0, -0.9, 0.436], [false, true]),
                View::Front,
                Side::Facing,
                "deep. ",
            ),
        ] {
            let measures = part_measures(&[feature]).measures;
            assert_eq!((measures[0].view, measures[0].side), (view, side));
            assert!(measures[0].text().contains(said), "{}", measures[0].text());
            let others = [View::Top, View::Front, View::Right].into_iter();
            for other in others.filter(|other| *other != view) {
                let lines = view_lines(other, [0.0; 3], [1.0; 3], &measures, &[]);
                assert_eq!(lines.as_array().unwrap().len(), 2);
            }
        }
    }

    #[test]
    fn a_grid_of_holes_does_not_cover_the_view() {
        let _language = use_in_this_thread(Language::Es);
        let grid: Vec<Feature> = (0..200)
            .map(|i| screw(f64::from(i % 20) * 10.0, f64::from(i / 20) * 10.0))
            .collect();
        let measures = part_measures(&grid).measures;
        assert_eq!(measures.len(), 1);
        assert_eq!(measures[0].count, 200);
        assert!(measures[0].text().starts_with("A (hay 200 iguales): "));
        let lines = view_lines(View::Top, [0.0; 3], [200.0, 100.0, 5.0], &measures, &grid);
        assert_eq!(lines.as_array().unwrap().len(), 3);
        assert_eq!(lines[2]["label"], "A (200) Ø3.4 x 5");

        let different: Vec<Feature> = (1..=30)
            .map(|i| hole(f64::from(i), 5.0, [0.0, f64::from(-i), 0.0], true))
            .collect();
        let marked = part_measures(&different);
        assert_eq!((marked.measures.len(), marked.unlettered), (12, 18));
    }

    #[test]
    fn a_line_crosses_the_hole_from_wall_to_wall() {
        let tilted = Feature {
            axis: [0.6, 0.0, 0.8],
            ..hole(10.0, 5.0, [1.0, 2.0, 3.0], true)
        };
        let d = Feature {
            profile: Profile {
                shape: FitShape::D,
                diameter_mm: Some(6.0),
                width_mm: Some(5.0),
                length_mm: None,
                depth_mm: 5.0,
            },
            direction: Some([1.0, 0.0, 0.0]),
            ..hole(6.0, 5.0, [0.0; 3], true)
        };
        for (feature, size) in [(tilted, 10.0), (d, 6.0), (slot(), 12.0)] {
            let [start, end] = across(&feature, View::Top);
            let way = [0, 1, 2].map(|i| end[i] - start[i]);
            assert!((dot(way, way).sqrt() - size).abs() < 1e-9);
            assert!(
                dot(way, feature.axis).abs() < 1e-9,
                "va por dentro del corte"
            );
        }
    }
}

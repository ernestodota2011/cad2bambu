//! Encajes: los agujeros y las espigas que unen la pieza con otra, comparados con lo que se pidió.

use crate::measure::{Feature, Profile, SAME_PLACE_MM, dot, offset};
use crate::profiles::format_dim;
use crate::tr;
use serde::{Deserialize, Serialize};

const NEAREST_SHOWN: usize = 5;
/// Con muchos agujeros iguales, repartirlos entre los pedidos puede no terminar nunca.
const MAX_ATTEMPTS: usize = 200_000;

/// Agujero donde entra otra pieza (un rodamiento, un imán, una tuerca) o espiga que entra en otra.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ExpectedFit {
    #[serde(flatten)]
    pub profile: Profile,
    #[serde(default)]
    pub peg: bool,
}

impl ExpectedFit {
    pub const fn round_hole(diameter_mm: f64, depth_mm: f64) -> Self {
        Self {
            profile: Profile::round(diameter_mm, depth_mm),
            peg: false,
        }
    }

    pub(crate) fn is(&self, feature: &Feature) -> bool {
        self.peg != feature.hole && self.profile.matches(&feature.profile)
    }

    fn text(&self) -> String {
        self.profile.text(self.peg)
    }
}

/// Distancia de centro a centro entre dos encajes, dichos por su lugar en la lista, desde 1.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ExpectedDistance {
    pub from: usize,
    pub to: usize,
    pub mm: f64,
}

impl ExpectedDistance {
    fn is_between(&self, a: &Feature, b: &Feature) -> bool {
        (distance(a, b) - self.mm).abs() <= SAME_PLACE_MM
    }
}

/// Un hallazgo por cada encaje o distancia que la pieza no tiene. Sin medidas no se aprueba.
pub(crate) fn fit_findings(
    expected: &[ExpectedFit],
    distances: &[ExpectedDistance],
    measured: Option<&[Feature]>,
) -> Vec<String> {
    if expected.is_empty() {
        return Vec::new();
    }
    let Some(features) = measured else {
        return vec![tr!(
            es: "No se pudieron medir los encajes pedidos, así que la pieza no se aprueba. Devuelve la pieza desde una función @model, sin guardar tu propio .3mf; si ya lo haces, repite la operación.",
            en: "The requested fits could not be measured, so the part is not approved. Return the part from a @model function, without saving your own .3mf; if you already do, try again.",
        )];
    };
    let (occupied, free): (Vec<Feature>, Vec<Feature>) = features
        .iter()
        .cloned()
        .partition(|feature| feature.hole && feature.filled);
    let mut left: Vec<&Feature> = free.iter().collect();
    let missing: Vec<&ExpectedFit> = expected
        .iter()
        .filter(|fit| {
            let found = left.iter().position(|feature| fit.is(feature));
            found.map(|at| left.swap_remove(at)).is_none()
        })
        .collect();
    if missing.is_empty() {
        return distance_findings(expected, distances, &free);
    }
    missing
        .into_iter()
        .map(|fit| {
            let requested = fit.text();
            let found = nearest(fit, &left);
            if occupied.iter().any(|feature| fit.is(feature)) {
                tr!(
                    es: "Encaje ocupado: {requested} existe, pero otro cuerpo de la pieza está dentro y no cabrá nada más. Corta ese cuerpo para dejarlo libre. Si va dentro a propósito, no es un encaje: quítalo de la lista.",
                    en: "Occupied fit: {requested} exists, but another body of the part is inside it and nothing else will go in. Cut that body to leave it free. If it is there on purpose, it is not a fit: take it off the list.",
                )
            } else if found.is_empty() {
                tr!(
                    es: "Encaje distinto del pedido. Falta: {requested}. La pieza no tiene otro. Corrige el script, no la medida esperada.",
                    en: "Fit other than requested. Missing: {requested}. The part has no other. Fix the script, not the expected size.",
                )
            } else {
                tr!(
                    es: "Encaje distinto del pedido. Falta: {requested}. Lo más parecido de la pieza: {found}. Corrige el script, no la medida esperada.",
                    en: "Fit other than requested. Missing: {requested}. The closest in the part: {found}. Fix the script, not the expected size.",
                )
            }
        })
        .collect()
}

fn nearest(fit: &ExpectedFit, features: &[&Feature]) -> String {
    let mut others: Vec<&&Feature> = features
        .iter()
        .filter(|feature| feature.hole != fit.peg)
        .collect();
    let difference = |feature: &Feature| {
        let sizes = fit.profile.sizes().into_iter().zip(feature.profile.sizes());
        let apart: f64 = sizes
            .map(|(a, b)| (a.unwrap_or_default() - b.unwrap_or_default()).abs())
            .sum();
        (feature.profile.shape != fit.profile.shape, apart)
    };
    others.sort_by(|a, b| {
        let (a, b) = (difference(a), difference(b));
        a.0.cmp(&b.0).then(a.1.total_cmp(&b.1))
    });
    let mut texts: Vec<String> = others
        .iter()
        .map(|feature| feature.profile.text(fit.peg))
        .collect();
    texts.dedup();
    texts.truncate(NEAREST_SHOWN);
    texts.join("; ")
}

/// Entre ejes paralelos cuenta lo que se apartan, aunque uno sea más hondo.
fn distance(a: &Feature, b: &Feature) -> f64 {
    let (aside, along) = offset(a, b);
    if dot(a.axis, b.axis).abs() > 0.999 {
        if aside > SAME_PLACE_MM {
            aside
        } else {
            along.abs()
        }
    } else {
        aside.hypot(along)
    }
}

fn distance_findings(
    expected: &[ExpectedFit],
    distances: &[ExpectedDistance],
    features: &[Feature],
) -> Vec<String> {
    let mut places: Vec<usize> = distances.iter().flat_map(|d| [d.from, d.to]).collect();
    places.sort_unstable();
    places.dedup();
    let mut search = Search {
        expected,
        distances,
        features,
        places: &places,
        chosen: Vec::new(),
        attempts: 0,
    };
    if search.complete() {
        return Vec::new();
    }
    if search.attempts > MAX_ATTEMPTS {
        return vec![tr!(
            es: "No se pudieron comprobar las distancias pedidas, así que la pieza no se aprueba: hay demasiados agujeros iguales. Pide menos distancias, entre agujeros que se distingan.",
            en: "The requested distances could not be checked, so the part is not approved: there are too many equal holes. Ask for fewer distances, between holes that can be told apart.",
        )];
    }
    let wrong: Vec<String> = distances
        .iter()
        .filter_map(|wanted| wrong_distance(wanted, expected, features))
        .collect();
    if !wrong.is_empty() {
        return wrong;
    }
    let list: Vec<String> = distances
        .iter()
        .map(|d| format!("{}-{}: {} mm", d.from, d.to, format_dim(d.mm)))
        .collect();
    let list = list.join(", ");
    vec![tr!(
        es: "Distancias distintas de las pedidas: la pieza tiene cada una por separado, pero ningún reparto de sus agujeros las cumple todas ({list}). Corrige el script, no la distancia esperada.",
        en: "Distances other than requested: the part has each one on its own, but no arrangement of its holes meets them all ({list}). Fix the script, not the expected distance.",
    )]
}

fn wrong_distance(
    wanted: &ExpectedDistance,
    expected: &[ExpectedFit],
    features: &[Feature],
) -> Option<String> {
    let [from, to] = [wanted.from, wanted.to].map(|place| &expected[place - 1]);
    let mut found: Vec<f64> = Vec::new();
    for (i, a) in features.iter().enumerate().filter(|(_, a)| from.is(a)) {
        for (_, b) in features
            .iter()
            .enumerate()
            .filter(|(j, b)| *j != i && to.is(b))
        {
            if wanted.is_between(a, b) {
                return None;
            }
            found.push(distance(a, b));
        }
    }
    found.sort_by(|a, b| (a - wanted.mm).abs().total_cmp(&(b - wanted.mm).abs()));
    found.dedup_by(|a, b| (*a - *b).abs() <= SAME_PLACE_MM);
    found.truncate(NEAREST_SHOWN);
    let found: Vec<String> = found.iter().map(|mm| format!("{mm:.2}")).collect();
    let (from, to, found) = (from.text(), to.text(), found.join(", "));
    let wanted = format_dim(wanted.mm);
    Some(tr!(
        es: "Distancia distinta de la pedida: entre {from} y {to} se esperaban {wanted} mm de centro a centro, y la pieza tiene {found} mm. Corrige el script, no la distancia esperada.",
        en: "Distance other than requested: {wanted} mm from center to center was expected between {from} and {to}, and the part has {found} mm. Fix the script, not the expected distance.",
    ))
}

/// Busca qué agujero de la pieza es cada uno de los pedidos: entre varios iguales, no se sabe de antemano.
struct Search<'a> {
    expected: &'a [ExpectedFit],
    distances: &'a [ExpectedDistance],
    features: &'a [Feature],
    places: &'a [usize],
    chosen: Vec<usize>,
    attempts: usize,
}

impl Search<'_> {
    fn complete(&mut self) -> bool {
        let Some(place) = self.places.get(self.chosen.len()) else {
            return true;
        };
        for at in 0..self.features.len() {
            self.attempts += 1;
            if self.attempts > MAX_ATTEMPTS {
                return false;
            }
            let is_free = !self.chosen.contains(&at);
            if is_free && self.expected[place - 1].is(&self.features[at]) && self.respects(at) {
                self.chosen.push(at);
                if self.complete() {
                    return true;
                }
                self.chosen.pop();
            }
        }
        false
    }

    /// Si `at` guarda las distancias pedidas con los que ya están repartidos.
    fn respects(&self, at: usize) -> bool {
        let place = self.places[self.chosen.len()];
        let chosen = |other: usize| {
            let at = self.places.iter().position(|place| *place == other)?;
            self.chosen.get(at)
        };
        self.distances.iter().all(|wanted| {
            let other = match *wanted {
                ExpectedDistance { from, to, .. } if from == place => to,
                ExpectedDistance { from, to, .. } if to == place => from,
                _ => return true,
            };
            chosen(other)
                .is_none_or(|&other| wanted.is_between(&self.features[at], &self.features[other]))
        })
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::lang::{Language, use_in_this_thread};
    use crate::measure::FitShape;
    use crate::measure::tests::hole;

    pub(crate) const BEARING_SEAT: ExpectedFit = ExpectedFit::round_hole(22.2, 7.0);

    fn findings(expected: &[ExpectedFit], features: &[Feature]) -> Vec<String> {
        fit_findings(expected, &[], Some(features))
    }

    fn at(diameter: f64, x: f64, y: f64) -> Feature {
        hole(diameter, 5.0, [x, y, 2.5], true)
    }

    fn shaped(shape: FitShape, sizes: [Option<f64>; 3]) -> Profile {
        let [diameter_mm, width_mm, length_mm] = sizes;
        Profile {
            shape,
            diameter_mm,
            width_mm,
            length_mm,
            depth_mm: 5.0,
        }
    }

    #[test]
    fn only_a_hole_with_the_agreed_diameter_and_depth_is_accepted() {
        let center = [0.0; 3];
        let fits = |holes: &[Feature]| findings(&[BEARING_SEAT], holes).is_empty();
        assert!(fits(&[hole(22.2, 7.0, center, true)]));
        assert!(fits(&[
            hole(5.0, 7.0, center, true),
            hole(22.21, 6.99, center, false)
        ]));
        for (diameter, depth) in [
            (21.0, 7.0),
            (22.15, 7.0),
            (22.25, 7.0),
            (22.2, 5.0),
            (22.2, 7.1),
        ] {
            assert!(
                !fits(&[hole(diameter, depth, center, true)]),
                "{diameter} x {depth}"
            );
        }
        assert!(findings(&[], &[hole(21.0, 7.0, center, true)]).is_empty());
    }

    #[test]
    fn each_shape_is_compared_by_its_own_sizes_and_a_peg_is_not_a_hole() {
        let shapes = [
            shaped(FitShape::Round, [Some(6.0), None, None]),
            shaped(FitShape::Hexagon, [None, Some(6.0), None]),
            shaped(FitShape::Slot, [None, Some(6.0), Some(12.0)]),
            shaped(FitShape::Rectangle, [None, Some(6.0), Some(12.0)]),
            shaped(FitShape::D, [Some(6.0), Some(5.0), None]),
        ];
        for (i, wanted) in shapes.iter().enumerate() {
            for (j, found) in shapes.iter().enumerate() {
                for (peg, is_hole) in [(false, true), (true, false), (false, false), (true, true)] {
                    let feature = Feature {
                        profile: *found,
                        hole: is_hole,
                        ..at(6.0, 0.0, 0.0)
                    };
                    let fit = ExpectedFit {
                        profile: *wanted,
                        peg,
                    };
                    let is_right = i == j && peg != is_hole;
                    assert_eq!(findings(&[fit], &[feature]).is_empty(), is_right);
                }
            }
        }
        let long = shaped(FitShape::Slot, [None, Some(6.0), Some(12.1)]);
        let long = Feature {
            profile: long,
            ..at(6.0, 0.0, 0.0)
        };
        let slot = ExpectedFit {
            profile: shapes[2],
            peg: false,
        };
        assert_eq!(findings(&[slot], &[long]).len(), 1);
    }

    #[test]
    fn each_requested_hole_needs_its_own() {
        let magnet = ExpectedFit::round_hole(6.1, 5.0);
        let magnets = [at(6.1, 0.0, 0.0), at(6.1, 30.0, 0.0)];
        assert!(findings(&[magnet; 2], &magnets).is_empty());
        assert_eq!(findings(&[magnet; 3], &magnets).len(), 1);
    }

    #[test]
    fn a_hole_with_another_body_inside_is_not_a_fit() {
        let _language = use_in_this_thread(Language::Es);
        let taken = Feature {
            filled: true,
            ..hole(22.2, 7.0, [30.0, 0.0, 0.0], true)
        };
        let free = hole(22.2, 7.0, [0.0; 3], true);
        let found = findings(&[BEARING_SEAT], std::slice::from_ref(&taken));
        assert!(
            matches!(found.as_slice(), [one] if one.starts_with("Encaje ocupado")),
            "{found:?}"
        );
        let both = [taken, free];
        assert!(findings(&[BEARING_SEAT], &both).is_empty());
        assert_eq!(findings(&[BEARING_SEAT; 2], &both).len(), 1);
        let apart = [ExpectedDistance {
            from: 1,
            to: 2,
            mm: 30.0,
        }];
        let third = [both.as_slice(), &[hole(22.2, 7.0, [0.0, 50.0, 0.0], true)]].concat();
        let wrong = fit_findings(&[BEARING_SEAT; 2], &apart, Some(&third));
        assert!(wrong[0].contains("la pieza tiene 50.00 mm"), "{wrong:?}");
    }

    #[test]
    fn the_distances_are_met_by_some_choice_of_equal_holes() {
        let _language = use_in_this_thread(Language::Es);
        // Un patrón de motor de 31 mm de lado, en desorden, con su agujero central.
        let pattern = [
            at(22.0, 0.0, 0.0),
            at(3.4, 15.5, 15.5),
            at(3.4, -15.5, -15.5),
            at(3.4, 15.5, -15.5),
            at(3.4, -15.5, 15.5),
        ];
        let screw = ExpectedFit::round_hole(3.4, 5.0);
        let wanted = [screw, screw, screw, ExpectedFit::round_hole(22.0, 5.0)];
        let between = |from, to, mm| ExpectedDistance { from, to, mm };
        let check =
            |distances: &[ExpectedDistance]| fit_findings(&wanted, distances, Some(&pattern));
        assert!(check(&[between(1, 2, 31.0), between(2, 3, 31.0)]).is_empty());
        assert!(check(&[between(4, 1, 21.92)]).is_empty());
        assert!(
            check(&[
                between(1, 2, 31.0),
                between(2, 3, 31.0),
                between(1, 3, 43.84)
            ])
            .is_empty()
        );

        let wrong = check(&[between(1, 2, 31.0), between(1, 4, 20.0)]);
        assert_eq!(wrong.len(), 1, "{wrong:?}");
        assert!(wrong[0].contains("se esperaban 20 mm"), "{wrong:?}");
        assert!(wrong[0].contains("la pieza tiene 21.92 mm"), "{wrong:?}");

        let triangle = [
            between(1, 2, 31.0),
            between(2, 3, 31.0),
            between(1, 3, 31.0),
        ];
        let impossible = check(&triangle);
        assert_eq!(impossible.len(), 1);
        assert!(impossible[0].contains("ningún reparto"), "{impossible:?}");
    }

    #[test]
    fn the_distance_is_between_axes_unless_they_are_the_same() {
        let shallow = hole(3.4, 2.0, [40.0, 0.0, 9.0], false);
        assert!((distance(&at(3.4, 0.0, 0.0), &shallow) - 40.0).abs() < 1e-9);
        let below = hole(22.2, 7.0, [0.0, 0.0, -30.0], false);
        assert!((distance(&at(22.2, 0.0, 0.0), &below) - 32.5).abs() < 1e-9);
        let side = Feature {
            axis: [1.0, 0.0, 0.0],
            ..hole(3.4, 5.0, [3.0, 4.0, 2.5], true)
        };
        assert!((distance(&at(3.4, 0.0, 0.0), &side) - 5.0).abs() < 1e-9);
    }

    #[test]
    fn too_many_equal_holes_are_not_approved_without_checking() {
        let _language = use_in_this_thread(Language::Es);
        let grid: Vec<Feature> = (0..400)
            .map(|i| at(3.0, f64::from(i % 20) * 10.0, f64::from(i / 20) * 10.0))
            .collect();
        let wanted = [ExpectedFit::round_hole(3.0, 5.0); 8];
        let mut distances: Vec<ExpectedDistance> = (1..7)
            .map(|from| ExpectedDistance {
                from,
                to: from + 1,
                mm: 10.0,
            })
            .collect();
        assert!(fit_findings(&wanted, &distances, Some(&grid)).is_empty());
        distances.push(ExpectedDistance {
            from: 7,
            to: 8,
            mm: 10.5,
        });
        let found = fit_findings(&wanted, &distances, Some(&grid));
        assert_eq!(found.len(), 1);
        assert!(found[0].contains("demasiados agujeros iguales"));
    }

    #[test]
    fn says_what_was_expected_and_what_the_part_has() {
        for (language, wrong, none) in [
            (
                Language::Es,
                "Encaje distinto del pedido. Falta: agujero redondo de 22.2 mm de diámetro y 7 mm de profundidad. Lo más parecido de la pieza: agujero redondo de 21 mm de diámetro y 7 mm de profundidad; agujero redondo de 5 mm de diámetro y 7 mm de profundidad.",
                "La pieza no tiene otro",
            ),
            (
                Language::En,
                "Fit other than requested. Missing: round hole, 22.2 mm in diameter and 7 mm deep. The closest in the part: round hole, 21 mm in diameter and 7 mm deep; round hole, 5 mm in diameter and 7 mm deep.",
                "The part has no other",
            ),
        ] {
            let _language = use_in_this_thread(language);
            let holes = [
                hole(5.0, 7.0, [0.0; 3], true),
                hole(21.0, 7.0, [0.0; 3], true),
                hole(21.0, 7.0, [40.0, 0.0, 0.0], true),
            ];
            let found = findings(&[BEARING_SEAT], &holes);
            assert!(found[0].starts_with(wrong), "{found:?}");
            assert!(findings(&[BEARING_SEAT], &[])[0].contains(none));
        }
    }

    #[test]
    fn what_could_not_be_measured_is_never_approved() {
        let _language = use_in_this_thread(Language::Es);
        let found = fit_findings(&[BEARING_SEAT], &[], None);
        assert_eq!(found.len(), 1);
        assert!(found[0].starts_with("No se pudieron medir"), "{found:?}");
        assert!(fit_findings(&[], &[], None).is_empty());
    }
}

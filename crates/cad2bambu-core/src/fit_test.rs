//! Placa con cinco huecos o espigas numerados, cada uno un poco más holgado que el anterior. La persona la
//! imprime, prueba su objeto y dice cuál entró; la holgura queda guardada para las piezas siguientes.

use crate::config::{take_turn, unreadable};
use crate::profiles::format_dim;
use crate::threemf::{io_err, write_atomic};
use crate::{
    CoreError, ErrorCode, ExpectedFit, FitShape, Profile, Strength, state, tr,
    validate_expected_geometry,
};
use serde::{Deserialize, Serialize};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::{fs, io};

const FITS_FILE: &str = "fits.json";
const FITS: usize = 5;
/// Lo que una impresora de 0,4 mm repite de una pieza a otra: con menos, dos huecos seguidos saldrían iguales.
const STEP_MM: f64 = 0.1;
const FIRST_MM: std::ops::RangeInclusive<f64> = -0.5..=1.0;
/// Más fondo solo gasta plástico: con esto ya se nota cómo entra.
const MAX_DEPTH_MM: f64 = 6.0;
const MIN_DEPTH_MM: f64 = 2.0;
const PEG_BASE_MM: f64 = 2.4;
/// La primera capa sale más ancha y cerraría el hueco por abajo.
const FLARE_MM: f64 = 0.4;
/// Más alto que ancho, para que no quede justo en los 45 grados que se imprimen sin soportes.
const FLARE_HEIGHT_MM: f64 = 0.5;
const GAP_MM: f64 = 3.0;
const DIGIT_DEPTH_MM: f64 = 0.6;
const DIGIT_SIZE_MM: [f64; 2] = [5.0, 8.0];
/// Trazos rectos en vez de una letra de Windows: las letras dejan filos y paredes que no se imprimen.
const DIGITS: &str = r#"# Strokes of the engraved numbers: x, y, width, height
STROKES = {
    "a": (0, 3.3, 5, 1.4),
    "b": (1.8, 1.65, 1.4, 4.7),
    "c": (1.8, -1.65, 1.4, 4.7),
    "d": (0, -3.3, 5, 1.4),
    "e": (-1.8, -1.65, 1.4, 4.7),
    "f": (-1.8, 1.65, 1.4, 4.7),
    "g": (0, 0, 5, 1.4),
    "h": (-1.25, 3.3, 2.5, 1.4),
    "i": (0, 0, 1.4, 8),
}
DIGITS = {"1": "hid", "2": "abged", "3": "abgcd", "4": "fgbc", "5": "afgcd"}
"#;
/// Con sitio en la cama para el borde de los materiales que se levantan.
const MAX_SIDE_MM: f64 = 240.0;
const MIN_PEG_MM: f64 = 1.0;
const MAX_TESTS: usize = 20;
const MAX_KNOWN: usize = 100;

/// Lo que hay que construir: un script y lo que la pieza tiene que medir.
#[derive(Debug, Clone, PartialEq)]
pub struct FitTestPlan {
    pub script: String,
    pub size_mm: [f64; 3],
    pub fits: Vec<ExpectedFit>,
    pub allowances_mm: Vec<f64>,
}

/// `object` es lo que la persona midió: el objeto que entra en el hueco o, con `peg`, el hueco donde entra
/// la espiga. Su fondo es el que tendrá en la pieza final.
pub fn plan_fit_test(
    object: &Profile,
    peg: bool,
    first_allowance_mm: f64,
) -> Result<FitTestPlan, CoreError> {
    let profile = *object;
    validate_expected_geometry(None, None, &[ExpectedFit { profile, peg }], &[])?;
    if !FIRST_MM.contains(&first_allowance_mm) {
        let (min, max) = (format_dim(*FIRST_MM.start()), format_dim(*FIRST_MM.end()));
        return Err(CoreError::new(
            ErrorCode::InvalidInput,
            tr!(
                es: "first_allowance_mm es {first_allowance_mm} y va de {min} a {max}.",
                en: "first_allowance_mm is {first_allowance_mm} and goes from {min} to {max}.",
            ),
            tr!(
                es: "Es la holgura total del número 1, en milímetros. Cada número siguiente suma {STEP_MM}.",
                en: "It is the total allowance of number 1, in millimeters. Each following number adds {STEP_MM}.",
            ),
        ));
    }
    let allowances_mm: Vec<f64> = (0..FITS)
        .map(|at| round(first_allowance_mm + STEP_MM * at as f64))
        .collect();
    let depth = object.depth_mm.clamp(MIN_DEPTH_MM, MAX_DEPTH_MM);
    let sized: Vec<Profile> = allowances_mm
        .iter()
        .map(|allowance| with_allowance(object, peg, *allowance))
        .collect();
    let smallest = sized
        .iter()
        .flat_map(|fit| [fit.diameter_mm, fit.width_mm])
        .flatten()
        .fold(f64::INFINITY, f64::min);
    if smallest < MIN_PEG_MM {
        return Err(CoreError::new(
            ErrorCode::InvalidInput,
            tr!(
                es: "El objeto es demasiado fino para una prueba de encaje: el encaje más pequeño tendría {smallest:.2} mm.",
                en: "The object is too thin for a fit test: the smallest fit would be {smallest:.2} mm.",
            ),
            tr!(
                es: "La prueba sirve desde {MIN_PEG_MM} mm. Revisa la medida con la persona.",
                en: "The test works from {MIN_PEG_MM} mm up. Check the size with the person.",
            ),
        ));
    }

    let [across, along] = sized.iter().map(room).fold([0.0; 2], |most, room| {
        [f64::max(most[0], room[0]), f64::max(most[1], room[1])]
    });
    let [digit_width, digit_height] = DIGIT_SIZE_MM;
    let cell = [
        across.max(digit_width) + GAP_MM,
        along + GAP_MM + digit_height + GAP_MM,
    ];
    let columns = (((MAX_SIDE_MM - GAP_MM) / cell[0]) as usize).min(FITS);
    let rows = FITS.div_ceil(columns.max(1));
    let size = [
        columns as f64 * cell[0] + GAP_MM,
        rows as f64 * cell[1] + GAP_MM,
    ];
    if columns == 0 || size[1] > MAX_SIDE_MM {
        return Err(CoreError::new(
            ErrorCode::InvalidInput,
            tr!(
                es: "El objeto es demasiado grande para una prueba de encaje: los cinco no caben en la placa.",
                en: "The object is too big for a fit test: the five do not fit on the plate.",
            ),
            tr!(
                es: "Los objetos de más de unos 75 mm no caben. Propón imprimir primero un anillo fino con esa medida.",
                en: "Objects of more than about 75 mm do not fit. Suggest printing a thin ring of that size first.",
            ),
        ));
    }

    let plate = if peg { PEG_BASE_MM } else { depth };
    let mut rows_text = String::new();
    for (at, fit) in sized.iter().enumerate() {
        let corner = [at % columns, at / columns].map(|place| place as f64);
        let x = GAP_MM + corner[0] * cell[0] + (cell[0] - GAP_MM) / 2.0;
        let y = GAP_MM + corner[1] * cell[1];
        let digit_y = y + digit_height / 2.0;
        let fit_y = y + digit_height + GAP_MM + along / 2.0;
        let numbers = [
            x,
            fit_y,
            digit_y,
            fit.diameter_mm.unwrap_or_default(),
            fit.width_mm.unwrap_or_default(),
            fit.length_mm.unwrap_or_default(),
        ]
        .map(format_dim)
        .join(", ");
        let _ = writeln!(rows_text, "    (\"{}\", {numbers}),", at + 1);
    }
    let outline = match object.shape {
        FitShape::Round => "bd.Circle(diameter / 2)",
        FitShape::Hexagon => "bd.RegularPolygon(width / 2, 6, major_radius=False)",
        FitShape::Slot => "bd.SlotOverall(length, width)",
        FitShape::Rectangle => "bd.Rectangle(length, width)",
        FitShape::D => {
            "bd.Circle(diameter / 2) - bd.Pos(0, width) * bd.Rectangle(2 * diameter, diameter)"
        }
    };
    let taper = (FLARE_MM / FLARE_HEIGHT_MM).atan().to_degrees();
    let cut = if peg {
        "        part += bd.Pos(x, y, PLATE) * bd.extrude(shape, DEPTH)\n".to_owned()
    } else {
        format!(
            "        part -= bd.Pos(x, y, 0) * bd.extrude(shape, PLATE)\n        \
             wider = bd.offset(shape, {FLARE_MM}, kind=bd.Kind.INTERSECTION)\n        \
             part -= bd.Pos(x, y, 0) * bd.extrude(wider, {FLARE_HEIGHT_MM}, taper={taper:.3})\n"
        )
    };
    let [size_x, size_y] = size.map(format_dim);
    let (plate_text, depth_text) = (format_dim(plate), format_dim(depth));
    let script = format!(
        "import build123d as bd\n\
         from cad import model\n\n\
         PLATE = {plate_text}\n\
         DEPTH = {depth_text}\n\
         # number, x, y, y of the number, diameter, width, length\n\
         FITS = [\n{rows_text}]\n{DIGITS}\n\n\
         def outline(diameter, width, length):\n    \
             return {outline}\n\n\n\
         @model\n\
         def fit_test():\n    \
             part = bd.Pos({size_x} / 2, {size_y} / 2, PLATE / 2) * bd.Box({size_x}, {size_y}, PLATE)\n    \
             for number, x, y, number_y, *sizes in FITS:\n        \
                 shape = outline(*sizes)\n\
         {cut}        \
                 for stroke in DIGITS[number]:\n            \
                 left, up, wide, tall = STROKES[stroke]\n            \
                 bar = bd.extrude(bd.Rectangle(wide, tall), {DIGIT_DEPTH_MM})\n            \
                 part -= bd.Pos(x + left, number_y + up, PLATE - {DIGIT_DEPTH_MM}) * bar\n    \
             return part\n\n\n\
         if __name__ == \"__main__\":\n    \
             fit_test()\n"
    );
    let depth_mm = if peg {
        depth
    } else {
        round(depth - FLARE_HEIGHT_MM)
    };
    Ok(FitTestPlan {
        script,
        size_mm: [size[0], size[1], if peg { plate + depth } else { plate }],
        fits: sized
            .into_iter()
            .map(|fit| ExpectedFit {
                profile: Profile { depth_mm, ..fit },
                peg,
            })
            .collect(),
        allowances_mm,
    })
}

fn round(mm: f64) -> f64 {
    (mm * 100.0).round() / 100.0
}

fn with_allowance(object: &Profile, peg: bool, allowance: f64) -> Profile {
    let change = if peg { -allowance } else { allowance };
    let sized = |size: Option<f64>| size.map(|size| round(size + change));
    Profile {
        diameter_mm: sized(object.diameter_mm),
        width_mm: sized(object.width_mm),
        length_mm: sized(object.length_mm),
        ..*object
    }
}

/// Ancho y fondo que ocupa el contorno en la placa.
fn room(fit: &Profile) -> [f64; 2] {
    let [diameter, width, length] =
        [fit.diameter_mm, fit.width_mm, fit.length_mm].map(Option::unwrap_or_default);
    match fit.shape {
        FitShape::Round | FitShape::D => [diameter; 2],
        FitShape::Hexagon => [width * 2.0 / 3_f64.sqrt(), width],
        FitShape::Slot | FitShape::Rectangle => [length, width],
    }
}

/// Cómo entró el objeto, dicho por la persona.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FitFeel {
    Press,
    Slide,
    Loose,
}

/// Lo que tiene que repetirse para que una holgura valga en otra pieza.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FitConditions {
    /// Con el fondo que tendrá en la pieza final.
    pub object: Profile,
    pub peg: bool,
    pub material: String,
    pub layer_height_mm: f64,
    pub strength: Strength,
}

impl FitConditions {
    /// El fondo no cuenta: cambia de una pieza a otra con el mismo objeto.
    fn same_fit(&self, other: &Self) -> bool {
        let flat = |object: &Profile| Profile {
            depth_mm: 0.0,
            ..*object
        };
        self.peg == other.peg
            && self.material == other.material
            && self.layer_height_mm == other.layer_height_mm
            && self.strength == other.strength
            && flat(&self.object).matches(&flat(&other.object))
    }

    fn text(&self) -> String {
        let (object, material) = (self.object.outline_text(), &self.material);
        let layer = format_dim(self.layer_height_mm);
        let strong = match self.strength {
            Strength::Normal => String::new(),
            Strength::Strong => tr!(es: ", resistente", en: ", strong"),
        };
        if self.peg {
            tr!(
                es: "espiga para un hueco de {object} mm, en {material}{strong}, capas de {layer} mm",
                en: "peg for a hole of {object} mm, in {material}{strong}, {layer} mm layers",
            )
        } else {
            tr!(
                es: "hueco para un objeto de {object} mm, en {material}{strong}, capas de {layer} mm",
                en: "hole for an object of {object} mm, in {material}{strong}, {layer} mm layers",
            )
        }
    }
}

/// Una placa entregada, para entender qué significa «el 3» cuando la persona vuelva con la respuesta.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FitTest {
    pub job_name: String,
    #[serde(flatten)]
    pub conditions: FitConditions,
    pub allowances_mm: Vec<f64>,
    #[serde(default)]
    pub answered: bool,
}

impl FitTest {
    pub fn text(&self) -> String {
        format!("{}: {}", self.job_name, self.conditions.text())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct KnownFit {
    #[serde(flatten)]
    pub conditions: FitConditions,
    /// Total, no por lado.
    pub allowance_mm: f64,
    pub feel: FitFeel,
}

impl KnownFit {
    pub fn text(&self) -> String {
        let (what, allowance) = (self.conditions.text(), format_dim(self.allowance_mm));
        match self.feel {
            FitFeel::Press => tr!(
                es: "{what}: con {allowance} mm de holgura entra a presión",
                en: "{what}: with {allowance} mm of allowance it goes in with force and stays",
            ),
            FitFeel::Slide => tr!(
                es: "{what}: con {allowance} mm de holgura entra a mano, sin juego",
                en: "{what}: with {allowance} mm of allowance it slides in by hand, without play",
            ),
            FitFeel::Loose => tr!(
                es: "{what}: con {allowance} mm de holgura queda suelto",
                en: "{what}: with {allowance} mm of allowance it is loose",
            ),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct FitRecord {
    pub known: Vec<KnownFit>,
    pub tests: Vec<FitTest>,
}

impl FitRecord {
    pub fn load() -> Result<Self, CoreError> {
        // Con turno, porque Windows no deja reemplazar un archivo mientras se está leyendo.
        let _turn = take_turn()?;
        Self::load_from(&fits_file()?)
    }

    fn load_from(path: &Path) -> Result<Self, CoreError> {
        match fs::read(path) {
            Ok(raw) => serde_json::from_slice(&raw).map_err(|e| unreadable(path, &e.to_string())),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(unreadable(path, &e.to_string())),
        }
    }

    fn add_test(&mut self, test: FitTest) {
        self.tests.retain(|old| old.job_name != test.job_name);
        self.tests.push(test);
        let extra = self.tests.len().saturating_sub(MAX_TESTS);
        self.tests.drain(..extra);
    }

    fn answer(
        &mut self,
        job_name: &str,
        number: usize,
        feel: FitFeel,
    ) -> Result<KnownFit, CoreError> {
        let names: Vec<&str> = self.tests.iter().map(|t| t.job_name.as_str()).collect();
        let names = names.join(", ");
        let Some(test) = self.tests.iter_mut().find(|t| t.job_name == job_name) else {
            return Err(CoreError::new(
                ErrorCode::InvalidInput,
                tr!(
                    es: "No hay ninguna prueba de encaje llamada '{job_name}'.",
                    en: "There is no fit test called '{job_name}'.",
                ),
                if names.is_empty() {
                    tr!(es: "Haz una con make_fit_test.", en: "Make one with make_fit_test.")
                } else {
                    tr!(es: "Las que hay: {names}.", en: "These exist: {names}.")
                },
            ));
        };
        let Some(&allowance_mm) = number
            .checked_sub(1)
            .and_then(|at| test.allowances_mm.get(at))
        else {
            return Err(CoreError::new(
                ErrorCode::InvalidInput,
                tr!(
                    es: "La prueba '{job_name}' no tiene el número {number}: van del 1 al {}.",
                    en: "The test '{job_name}' has no number {number}: they go from 1 to {}.",
                    test.allowances_mm.len(),
                ),
                tr!(
                    es: "Pregunta a la persona qué número grabado tiene el que entró.",
                    en: "Ask the person which number is engraved next to the one that went in.",
                ),
            ));
        };
        test.answered = true;
        let known = KnownFit {
            conditions: test.conditions.clone(),
            allowance_mm,
            feel,
        };
        self.known
            .retain(|old| old.feel != known.feel || !old.conditions.same_fit(&known.conditions));
        self.known.push(known.clone());
        let extra = self.known.len().saturating_sub(MAX_KNOWN);
        self.known.drain(..extra);
        Ok(known)
    }
}

/// Apunta una placa entregada.
pub fn record_fit_test(test: FitTest) -> Result<(), CoreError> {
    change(&fits_file()?, |record| {
        record.add_test(test);
        Ok(())
    })
}

/// Guarda qué número le sirvió a la persona y cómo entra.
pub fn save_fit_result(
    job_name: &str,
    number: usize,
    feel: FitFeel,
) -> Result<KnownFit, CoreError> {
    change(&fits_file()?, |record| {
        record.answer(job_name, number, feel)
    })
}

fn fits_file() -> Result<PathBuf, CoreError> {
    Ok(state::dir()?.join(FITS_FILE))
}

/// Si `edit` falla, no se guarda nada.
fn change<T>(
    path: &Path,
    edit: impl FnOnce(&mut FitRecord) -> Result<T, CoreError>,
) -> Result<T, CoreError> {
    let _turn = take_turn()?;
    let mut record = FitRecord::load_from(path)?;
    let done = edit(&mut record)?;
    write_atomic(path, |file| {
        serde_json::to_writer_pretty(file, &record).map_err(|e| io_err(e.into()))
    })
    .map_err(|e| {
        let why = &e.message;
        let not_saved = tr!(
            es: "No se pudo guardar la prueba de encaje en {}. {why}",
            en: "Could not save the fit test to {}. {why}",
            path.display(),
        );
        CoreError::new(e.code, not_saved, e.remedy)
    })?;
    Ok(done)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lang::{Language, use_in_this_thread};
    use crate::{ModelBuildRequest, PrinterSpec, ToolchainPaths, build_and_validate_script};
    use std::time::Duration;
    use std::{fs, thread};
    use tempfile::TempDir;

    const BEARING: Profile = Profile::round(22.0, 7.0);

    fn object(shape: FitShape, sizes: [f64; 3], depth_mm: f64) -> Profile {
        let [diameter_mm, width_mm, length_mm] = sizes.map(|size| (size > 0.0).then_some(size));
        Profile {
            shape,
            diameter_mm,
            width_mm,
            length_mm,
            depth_mm,
        }
    }

    fn test(job_name: &str, object: Profile, material: &str) -> FitTest {
        FitTest {
            job_name: job_name.into(),
            conditions: FitConditions {
                object,
                peg: false,
                material: material.into(),
                layer_height_mm: 0.2,
                strength: Strength::Normal,
            },
            allowances_mm: vec![0.0, 0.1, 0.2, 0.3, 0.4],
            answered: false,
        }
    }

    #[test]
    fn each_number_is_looser_than_the_one_before() {
        let diameters = |peg, first| -> Vec<f64> {
            let plan = plan_fit_test(&BEARING, peg, first).unwrap();
            assert!(plan.fits.iter().all(|fit| fit.peg == peg));
            plan.fits
                .iter()
                .map(|fit| fit.profile.diameter_mm.unwrap())
                .collect()
        };
        assert_eq!(diameters(false, 0.0), [22.0, 22.1, 22.2, 22.3, 22.4]);
        assert_eq!(diameters(false, -0.5), [21.5, 21.6, 21.7, 21.8, 21.9]);
        assert_eq!(diameters(true, 0.0), [22.0, 21.9, 21.8, 21.7, 21.6]);

        let plan = plan_fit_test(&BEARING, false, 0.5).unwrap();
        assert_eq!(plan.allowances_mm, [0.5, 0.6, 0.7, 0.8, 0.9]);
        // Los 6 mm de la placa menos el ensanche de abajo.
        assert!(plan.fits.iter().all(|fit| fit.profile.depth_mm == 5.5));
        assert_eq!(plan.size_mm[2], 6.0);
        for number in 1..=5 {
            assert!(plan.script.contains(&format!("(\"{number}\", ")));
        }
        let peg = plan_fit_test(&Profile::round(5.0, 1.0), true, 0.0).unwrap();
        assert_eq!(peg.size_mm[2], 4.4);
        assert!(peg.fits.iter().all(|fit| fit.profile.depth_mm == 2.0));
    }

    #[test]
    fn every_size_of_a_shape_changes_and_goes_with_its_number() {
        for (shape, sizes, hole, peg) in [
            (
                FitShape::Hexagon,
                [0.0, 5.5, 0.0],
                [0.0, 5.7, 0.0],
                [0.0, 5.3, 0.0],
            ),
            (
                FitShape::Slot,
                [0.0, 4.0, 12.0],
                [0.0, 4.2, 12.2],
                [0.0, 3.8, 11.8],
            ),
            (
                FitShape::Rectangle,
                [0.0, 10.0, 20.0],
                [0.0, 10.2, 20.2],
                [0.0, 9.8, 19.8],
            ),
            (
                FitShape::D,
                [5.0, 4.5, 0.0],
                [5.2, 4.7, 0.0],
                [4.8, 4.3, 0.0],
            ),
        ] {
            for (is_peg, third) in [(false, hole), (true, peg)] {
                let plan = plan_fit_test(&object(shape, sizes, 5.0), is_peg, 0.0).unwrap();
                let depth = plan.fits[2].profile.depth_mm;
                assert_eq!(plan.fits[2].profile, object(shape, third, depth));
                let row = plan.script.lines().find(|line| line.contains("(\"3\", "));
                let drawn = third.map(format_dim).join(", ");
                let row = row.unwrap();
                assert!(row.ends_with(&format!(", {drawn}),")), "{row}: {drawn}");
            }
        }
    }

    #[test]
    fn a_big_object_takes_several_rows_and_a_bigger_one_is_rejected() {
        for diameter in [3.0, 22.0, 45.0, 60.0, 75.0] {
            let plan = plan_fit_test(&Profile::round(diameter, 7.0), false, 0.0).unwrap();
            let [x, y, _] = plan.size_mm;
            assert!(
                x <= MAX_SIDE_MM && y <= MAX_SIDE_MM,
                "{diameter}: {x} x {y}"
            );
            assert!(x * y > 5.0 * diameter * diameter, "{diameter}: {x} x {y}");
        }
        for (wrong, peg, first) in [
            (Profile::round(90.0, 7.0), false, 0.0),
            (Profile::round(300.0, 7.0), false, 0.0),
            (Profile::round(1.2, 7.0), true, 0.0),
            (object(FitShape::Rectangle, [0.0, 4.0, 1.2], 7.0), true, 0.0),
            (Profile::round(f64::NAN, 7.0), false, 0.0),
            (Profile::round(22.0, 0.0), false, 0.0),
            (object(FitShape::Hexagon, [5.5, 0.0, 0.0], 3.0), false, 0.0),
            (BEARING, false, 1.1),
            (BEARING, false, -0.6),
            (BEARING, false, f64::NAN),
        ] {
            let err = plan_fit_test(&wrong, peg, first).unwrap_err();
            assert_eq!(err.code, ErrorCode::InvalidInput, "{err}");
        }
    }

    #[test]
    fn an_answer_is_kept_with_its_material_and_the_last_one_wins() {
        let _language = use_in_this_thread(Language::Es);
        let dir = TempDir::new().unwrap();
        let path = dir.path().join(FITS_FILE);
        let add = |test: FitTest| {
            change(&path, |record| {
                record.add_test(test);
                Ok(())
            })
            .unwrap();
        };
        let answer =
            |name: &str, number, feel| change(&path, |record| record.answer(name, number, feel));
        assert_eq!(FitRecord::load_from(&path).unwrap(), FitRecord::default());

        add(test("prueba", BEARING, "Bambu PETG HF"));
        add(test("otra", BEARING, "Bambu PLA Basic"));
        let known = answer("prueba", 3, FitFeel::Slide).unwrap();
        assert_eq!(known.allowance_mm, 0.2);
        assert_eq!(
            known.text(),
            "hueco para un objeto de Ø22 mm, en Bambu PETG HF, capas de 0.2 mm: con 0.2 mm de holgura entra a mano, sin juego"
        );
        answer("prueba", 2, FitFeel::Press).unwrap();
        answer("otra", 1, FitFeel::Slide).unwrap();

        // El mismo rodamiento en una pieza menos honda: cambia la respuesta de ese material, no la otra.
        add(test("segunda", Profile::round(22.0, 4.0), "Bambu PETG HF"));
        answer("segunda", 4, FitFeel::Slide).unwrap();
        let saved = FitRecord::load_from(&path).unwrap();
        let known: Vec<_> = saved
            .known
            .iter()
            .map(|known| {
                let material = known.conditions.material.as_str();
                (material, known.allowance_mm, known.feel)
            })
            .collect();
        assert_eq!(
            known,
            [
                ("Bambu PETG HF", 0.1, FitFeel::Press),
                ("Bambu PLA Basic", 0.0, FitFeel::Slide),
                ("Bambu PETG HF", 0.3, FitFeel::Slide),
            ]
        );
        assert!(saved.tests.iter().all(|test| test.answered));

        for (name, number) in [("ninguna", 1), ("prueba", 0), ("prueba", 6)] {
            let err = answer(name, number, FitFeel::Press).unwrap_err();
            assert_eq!(err.code, ErrorCode::InvalidInput);
        }
        assert_eq!(FitRecord::load_from(&path).unwrap(), saved);
    }

    #[test]
    fn a_hole_a_peg_and_a_stronger_part_are_remembered_apart() {
        let mut record = FitRecord::default();
        let mut peg = test("espiga", BEARING, "Bambu PLA Basic");
        peg.conditions.peg = true;
        record.add_test(test("hueco", BEARING, "Bambu PLA Basic"));
        record.add_test(peg);
        let mut strong = test("resistente", BEARING, "Bambu PLA Basic");
        strong.conditions.strength = Strength::Strong;
        record.add_test(strong);
        for name in ["hueco", "espiga", "resistente"] {
            record.answer(name, 2, FitFeel::Slide).unwrap();
        }
        assert_eq!(record.known.len(), 3);
    }

    #[test]
    fn what_one_app_saves_the_next_one_reads_and_none_erases_the_other() {
        let name = "de una app a otra";
        // La carpeta de las pruebas queda entre corridas, y lo que guardó otra daría esta por buena.
        match fs::remove_file(fits_file().unwrap()) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => panic!("{e}"),
            _ => {}
        }
        record_fit_test(test(name, BEARING, "Bambu ASA")).unwrap();
        save_fit_result(name, 3, FitFeel::Loose).unwrap();
        let saved = FitRecord::load().unwrap();
        let known = saved
            .known
            .iter()
            .find(|k| k.conditions.material == "Bambu ASA");
        assert_eq!(known.unwrap().allowance_mm, 0.2);

        let dir = TempDir::new().unwrap();
        let path = dir.path().join(FITS_FILE);
        let other_app = take_turn().unwrap();
        thread::scope(|scope| {
            let saving = scope.spawn(|| {
                change(&path, |record| {
                    record.add_test(test("mía", BEARING, "Bambu PLA Basic"));
                    Ok(())
                })
            });
            thread::sleep(Duration::from_millis(300));
            assert!(!saving.is_finished(), "no esperó su turno");
            let theirs = FitRecord {
                tests: vec![test("suya", BEARING, "Bambu PLA Basic")],
                ..FitRecord::default()
            };
            fs::write(&path, serde_json::to_vec(&theirs).unwrap()).unwrap();
            drop(other_app);
            saving.join().unwrap().unwrap();
        });
        let names: Vec<_> = FitRecord::load_from(&path)
            .unwrap()
            .tests
            .into_iter()
            .map(|test| test.job_name)
            .collect();
        assert_eq!(names, ["suya", "mía"]);
    }

    #[test]
    fn old_tests_make_room_and_a_damaged_record_is_not_overwritten() {
        let mut record = FitRecord::default();
        for at in 0..MAX_TESTS + 3 {
            record.add_test(test(&format!("p{at}"), BEARING, "Bambu PLA Basic"));
        }
        record.add_test(test("p5", BEARING, "Bambu ABS"));
        assert_eq!(record.tests.len(), MAX_TESTS);
        assert_eq!(record.tests[0].job_name, "p3");
        assert_eq!(record.tests.last().unwrap().job_name, "p5");

        let dir = TempDir::new().unwrap();
        let path = dir.path().join(FITS_FILE);
        let damaged = r#"{"known":[{"feel":"raro"}]}"#;
        fs::write(&path, damaged).unwrap();
        let err = FitRecord::load_from(&path).unwrap_err();
        assert_eq!(err.code, ErrorCode::ConfigError);
        let err = change(&path, |record| {
            record.add_test(test("nueva", BEARING, "Bambu PLA Basic"));
            Ok(())
        });
        assert_eq!(err.unwrap_err().code, ErrorCode::ConfigError);
        assert_eq!(fs::read_to_string(&path).unwrap(), damaged);
    }

    /// Uso: las variables `CAD2BAMBU_*_EXE` y `--ignored`.
    #[tokio::test]
    #[ignore = "ejecuta el cad real"]
    async fn a_real_plate_has_the_five_fits_and_nothing_else_to_measure() {
        let toolchain = ToolchainPaths::discover_cad().unwrap();
        let root = TempDir::new().unwrap();
        for (object, peg) in [
            (BEARING, false),
            (object(FitShape::Hexagon, [0.0, 5.5, 0.0], 2.4), false),
            (object(FitShape::D, [5.0, 4.5, 0.0], 10.0), false),
            (object(FitShape::Slot, [0.0, 4.0, 12.0], 5.0), true),
        ] {
            let plan = plan_fit_test(&object, peg, 0.0).unwrap();
            let script_path = root.path().join("prueba.py");
            fs::write(&script_path, &plan.script).unwrap();
            let report = build_and_validate_script(
                &toolchain,
                &ModelBuildRequest {
                    script_path,
                    output_dir: root.path().join("salida"),
                    job_name: "prueba".into(),
                    printer: PrinterSpec::bambu_p2s_default(),
                    expected_size_mm: Some(plan.size_mm),
                    expected_bodies: Some(1),
                    expected_fits: plan.fits,
                    expected_distances: Vec::new(),
                },
            )
            .await
            .unwrap();
            let shape = object.shape.name();
            assert!(report.passed, "{shape}: {:?}", report.findings);
            assert!(report.findings.is_empty(), "{shape}: {:?}", report.findings);
            assert_eq!(report.measures.len() + report.unlettered, 5, "{shape}");
        }
    }
}

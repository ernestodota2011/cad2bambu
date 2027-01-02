use std::borrow::Cow;
use std::fs;
use std::iter;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use base64::Engine;
use base64::prelude::BASE64_STANDARD as BASE64;
use cad2bambu_core::progress::{self, Step};
use cad2bambu_core::{
    ConversionDeliverable, ConversionEngine, ConvertRequest, CoreError, ErrorCode as CoreErrorCode,
    ExpectedDistance, ExpectedFit, FitConditions, FitFeel, FitRecord, FitShape, FitTest,
    InspectedPart, JobLease, KnownFit, LocalConversionEngine, LogoReport, LogoRequest, LogoZone,
    ModelBuildRequest, ModelValidationReport, Notice, Notifier, PartRequest, PartUnit, PrinterSpec,
    Profile, Strength, ToolchainPaths, deliver_notice, filaments, handoff, local_path,
    plan_fit_test, record_fit_test, save_fit_result, slice_amount_text, tr, unless_cancelled,
    validate_expected_geometry, validate_filament_colors, validate_job_name, validate_layer_height,
};
use cad2bambu_setup::preflight::{
    PreflightConfig, PreflightReport, WindowsSystemProbe, run_preflight,
};
use rmcp::handler::server::common::{reject_cursor, schema_for_input};
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, ErrorCode,
    Implementation, ListToolsResult, PaginatedRequestParams, ProgressNotificationParam,
    ProgressToken, ServerCapabilities, ServerConfig, Tool, ToolAnnotations,
};
use rmcp::service::{Peer, RequestContext};
use rmcp::{ErrorData, RoleServer, ServerHandler, serve_server};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::watch;
use tokio::time::{Instant, sleep};

// Los comentarios `///` de estos parámetros llegan al modelo como parte del esquema: van en inglés.
// Sin carpeta a propósito: comprobar una instalación ejecuta los programas que tiene dentro.
#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CheckEnvironmentParams {}

#[derive(Debug, Default, Clone, Copy, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(inline)]
pub enum StrengthParam {
    #[default]
    Normal,
    Strong,
}

impl From<StrengthParam> for Strength {
    fn from(param: StrengthParam) -> Self {
        match param {
            StrengthParam::Normal => Self::Normal,
            StrengthParam::Strong => Self::Strong,
        }
    }
}

#[derive(Debug, Default, Clone, Copy, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(inline)]
pub enum FitShapeParam {
    #[default]
    Round,
    Hexagon,
    Slot,
    Rectangle,
    D,
}

impl From<FitShapeParam> for FitShape {
    fn from(param: FitShapeParam) -> Self {
        match param {
            FitShapeParam::Round => Self::Round,
            FitShapeParam::Hexagon => Self::Hexagon,
            FitShapeParam::Slot => Self::Slot,
            FitShapeParam::Rectangle => Self::Rectangle,
            FitShapeParam::D => Self::D,
        }
    }
}

#[derive(Debug, Clone, Copy, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ExpectedFitParams {
    /// Outline: "round" takes diameter_mm; "hexagon" (nuts) takes width_mm; "slot" (round ends) and "rectangle" take width_mm and length_mm; "d" (motor shafts) takes diameter_mm and width_mm. Defaults to round.
    #[serde(default)]
    pub shape: FitShapeParam,
    /// true for a peg or shaft of this part that goes into another one. Defaults to false, a hole.
    #[serde(default)]
    pub peg: bool,
    /// Diameter in millimeters, with the allowance already included. In a "d", that of its circle.
    pub diameter_mm: Option<f64>,
    /// Short side in millimeters, with the allowance already included. In a "hexagon", across flats; in a "d", from the flat to the opposite side.
    pub width_mm: Option<f64>,
    /// Long side in millimeters, with the allowance already included. In a "slot", the full length from end to end.
    pub length_mm: Option<f64>,
    /// Depth of the straight wall of the hole, or length of that of the peg, in millimeters, without chamfers or rounded edges. In a hole that goes through, the thickness it crosses.
    pub depth_mm: f64,
}

#[derive(Debug, Clone, Copy, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ExpectedDistanceParams {
    /// Place of one fit in expected_fits; the first one is 1.
    #[schemars(range(min = 1))]
    pub from: usize,
    /// Place of the other fit in expected_fits.
    #[schemars(range(min = 1))]
    pub to: usize,
    /// Distance from center to center in millimeters.
    pub mm: f64,
}

fn expected_fits(params: &[ExpectedFitParams]) -> Vec<ExpectedFit> {
    params
        .iter()
        .map(|fit| ExpectedFit {
            profile: Profile {
                shape: fit.shape.into(),
                diameter_mm: fit.diameter_mm,
                width_mm: fit.width_mm,
                length_mm: fit.length_mm,
                depth_mm: fit.depth_mm,
            },
            peg: fit.peg,
        })
        .collect()
}

fn expected_distances(params: &[ExpectedDistanceParams]) -> Vec<ExpectedDistance> {
    params
        .iter()
        .map(|&ExpectedDistanceParams { from, to, mm }| ExpectedDistance { from, to, mm })
        .collect()
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct InspectLogoParams {
    /// Full path of the PNG, JPG, WebP or SVG file on the person's PC. A picture pasted in the chat has no path: ask for the file.
    pub file_path: String,
    /// Width of the logo on the part, in millimeters. Its height follows from it. Use the same one in the script.
    pub width_mm: f64,
    /// Colors to print it in, in #RRGGBB format: those of the person's filaments. Each tone of the drawing takes the closest one. Leave it empty to see which colors it has.
    #[serde(default)]
    pub colors: Vec<String>,
    /// A flat background is left out, so the part shows through. Use true when the whole rectangle is part of the logo. Use the same value in the script.
    #[serde(default)]
    pub keep_background: bool,
}

#[derive(Debug, Clone, Copy, Default, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum PartUnitParam {
    #[default]
    Mm,
    Cm,
    M,
    In,
}

impl From<PartUnitParam> for PartUnit {
    fn from(param: PartUnitParam) -> Self {
        match param {
            PartUnitParam::Mm => Self::Millimeters,
            PartUnitParam::Cm => Self::Centimeters,
            PartUnitParam::M => Self::Meters,
            PartUnitParam::In => Self::Inches,
        }
    }
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct InspectPartParams {
    /// Full path of the STL, 3MF or STEP file on the person's PC.
    pub file_path: String,
    /// Unit of an STL, which does not say its own: mm, cm, m or in. Leave mm unless the size comes out wrong. 3MF and STEP files say theirs.
    #[serde(default)]
    pub unit: PartUnitParam,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BuildParametricModelParams {
    /// Path to an existing Python build123d/cad script (.py). Mutually exclusive with script_code.
    pub script_path: Option<String>,
    /// Inline Python build123d/cad code; it is saved as <output_dir>/<job_name>/<job_name>.py. Mutually exclusive with script_path.
    pub script_code: Option<String>,
    /// Output folder. The .cad.3mf model and the PNG views are saved in <output_dir>/<job_name>/.
    pub output_dir: String,
    /// Base name of the job: names its folder and its files. If the script builds several models, use the name of the one to deliver. To correct a part that is already ready to print, use a new name, such as box-v2: a finished part is never replaced.
    pub job_name: String,
    /// Size of the finished part in millimeters as [x, y, z], with all its bodies together. Take it from what the person asked for and, for a side they did not give, from the size you planned before running the script. Never copy it from a result: it is how a part that lost geometry is detected.
    pub expected_size_mm: [f64; 3],
    /// Number of separate solid bodies the finished part must have: 1 if everything is joined, and one more for each part that is not. Each colored part counts as a body, even when it touches another. Take it from what the person asked for, never from a result.
    #[schemars(range(min = 1))]
    pub expected_bodies: usize,
    /// Every hole that another part goes into (bearing, magnet, nut, shaft, screw) and every peg that goes into another part, one entry each, with its agreed sizes. They are measured on the finished model, and one that does not match rejects it. Take them from what the person asked for, never from a result. Use [] only when nothing has to fit.
    pub expected_fits: Vec<ExpectedFitParams>,
    /// Agreed distances from center to center between those fits, such as the screw pattern of a motor or the two holes of a hinge. They are measured on the finished model too. Take them from what the person asked for, never from a result.
    #[serde(default)]
    pub expected_distances: Vec<ExpectedDistanceParams>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ConvertToBambuP2sParams {
    /// Path to the CAD .3mf model, for example <output_dir>/<job_name>/<job_name>.cad.3mf. Slicer projects are rejected.
    pub source_3mf: String,
    /// Output folder. The .3mf project and the sliced .gcode.3mf are saved in <output_dir>/<job_name>/.
    pub output_dir: String,
    /// Base name of the job: names its folder and its files. Another file needs a name of its own: a finished part is never replaced, only sliced again from its own model.
    pub job_name: String,
    /// Filament colors in #RRGGBB format, each one only once, in the order of the filaments. Each part uses the filament of its own color. With two or more colors, a part with a color that is not in this list is rejected. At most 20 colors; the result carries a warning when there are more than the user's `cad2bambu filaments` setting (8 by default).
    pub filament_colors: Vec<String>,
    /// Optional layer height in millimeters, from 0.08 to 0.28 for the 0.4 mm nozzle. Defaults to 0.20.
    pub layer_height_mm: Option<f64>,
    /// Optional filament material, by its Bambu Studio name; one for the whole part. Ask the person which one they will print with. Defaults to Bambu PLA Basic. One of: Bambu PLA Basic, Bambu PLA Matte, Bambu PLA Silk+, Bambu PLA Tough+, Bambu PETG Basic, Bambu PETG HF, Bambu ABS, Bambu ASA, Bambu TPU for AMS, Bambu TPU 95A HF, Generic PLA, Generic PLA Silk, Generic PETG, Generic ABS, Generic ASA, Generic TPU. Use the Generic ones for other brands. Bambu TPU 95A HF and Generic TPU only take 1 color.
    pub material: Option<String>,
    /// Optional. "strong" for a part that takes weight, knocks or screws (6 walls and 25 % infill; it takes more time and filament); "normal" for anything else, decorations included. Ask the person what the part is for if it is not clear. Defaults to normal.
    #[serde(default)]
    pub strength: StrengthParam,
    /// How many filaments the person can have loaded at once: 4 for each AMS or AMS 2 Pro, 1 for each AMS HT, 1 with no AMS. Needed only the first time a part has two or more colors: ask the person how many AMS units they have. It is saved for the next parts; pass it again only if they change their equipment.
    #[schemars(range(min = 1, max = 20))]
    pub loadable_filaments: Option<usize>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DesignAndConvertP2sParams {
    /// Inline Python build123d/cad code; it is saved as <output_dir>/<job_name>/<job_name>.py. Mutually exclusive with script_path.
    pub script_code: Option<String>,
    /// Path to an existing Python build123d/cad script (.py). Mutually exclusive with script_code.
    pub script_path: Option<String>,
    /// Output folder. The .cad.3mf, .png, .3mf and .gcode.3mf files are saved in <output_dir>/<job_name>/.
    pub output_dir: String,
    /// Base name of the job: names its folder and its files. If the script builds several models, use the name of the one to deliver. To correct a part that is already ready to print, use a new name, such as box-v2: a finished part is never replaced.
    pub job_name: String,
    /// Size of the finished part in millimeters as [x, y, z], with all its bodies together. Take it from what the person asked for and, for a side they did not give, from the size you planned before running the script. Never copy it from a result: it is how a part that lost geometry is detected.
    pub expected_size_mm: [f64; 3],
    /// Number of separate solid bodies the finished part must have: 1 if everything is joined, and one more for each part that is not. Each colored part counts as a body, even when it touches another. Take it from what the person asked for, never from a result.
    #[schemars(range(min = 1))]
    pub expected_bodies: usize,
    /// Every hole that another part goes into (bearing, magnet, nut, shaft, screw) and every peg that goes into another part, one entry each, with its agreed sizes. They are measured on the finished model, and one that does not match rejects it. Take them from what the person asked for, never from a result. Use [] only when nothing has to fit.
    pub expected_fits: Vec<ExpectedFitParams>,
    /// Agreed distances from center to center between those fits, such as the screw pattern of a motor or the two holes of a hinge. They are measured on the finished model too. Take them from what the person asked for, never from a result.
    #[serde(default)]
    pub expected_distances: Vec<ExpectedDistanceParams>,
    /// Filament colors in #RRGGBB format, each one only once, in the order of the filaments. Give every part of the script the color of its filament: with two or more colors, a part with another color, or with none, is rejected. At most 20 colors; the result carries a warning when there are more than the user's `cad2bambu filaments` setting (8 by default).
    pub filament_colors: Vec<String>,
    /// Optional layer height in millimeters, from 0.08 to 0.28 for the 0.4 mm nozzle. Defaults to 0.20.
    pub layer_height_mm: Option<f64>,
    /// Optional filament material, by its Bambu Studio name; one for the whole part. Ask the person which one they will print with. Defaults to Bambu PLA Basic. One of: Bambu PLA Basic, Bambu PLA Matte, Bambu PLA Silk+, Bambu PLA Tough+, Bambu PETG Basic, Bambu PETG HF, Bambu ABS, Bambu ASA, Bambu TPU for AMS, Bambu TPU 95A HF, Generic PLA, Generic PLA Silk, Generic PETG, Generic ABS, Generic ASA, Generic TPU. Use the Generic ones for other brands. Bambu TPU 95A HF and Generic TPU only take 1 color.
    pub material: Option<String>,
    /// Optional. "strong" for a part that takes weight, knocks or screws (6 walls and 25 % infill; it takes more time and filament); "normal" for anything else, decorations included. Ask the person what the part is for if it is not clear. Defaults to normal.
    #[serde(default)]
    pub strength: StrengthParam,
    /// How many filaments the person can have loaded at once: 4 for each AMS or AMS 2 Pro, 1 for each AMS HT, 1 with no AMS. Needed only the first time a part has two or more colors: ask the person how many AMS units they have. It is saved for the next parts; pass it again only if they change their equipment.
    #[schemars(range(min = 1, max = 20))]
    pub loadable_filaments: Option<usize>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MakeFitTestParams {
    /// Outline of the object: "round" takes diameter_mm; "hexagon" (nuts) takes width_mm; "slot" (round ends) and "rectangle" take width_mm and length_mm; "d" (motor shafts) takes diameter_mm and width_mm. Defaults to round.
    #[serde(default)]
    pub shape: FitShapeParam,
    /// false when an object goes into a hole of the part, the default. true when a peg of the part goes into an object: then the sizes are those of the hole of the object.
    #[serde(default)]
    pub peg: bool,
    /// Real diameter of the object in millimeters, as the person measured it, without any allowance. In a "d", that of its circle.
    pub diameter_mm: Option<f64>,
    /// Real short side in millimeters, without any allowance. In a "hexagon", across flats; in a "d", from the flat to the opposite side.
    pub width_mm: Option<f64>,
    /// Real long side in millimeters, without any allowance. In a "slot", the full length from end to end.
    pub length_mm: Option<f64>,
    /// Depth of the hole, or length of the peg, that the finished part will have, in millimeters. The test uses 6 mm at most.
    pub depth_mm: f64,
    /// Output folder. The files are saved in <output_dir>/<job_name>/.
    pub output_dir: String,
    /// Name of this test, such as bearing-test: names its folder and its files. The person will use it to say which number fit. Another test needs another name.
    pub job_name: String,
    /// Total allowance of number 1 in millimeters, from -0.5 to 1. Each following number adds 0.1. Defaults to 0. Change it only for a second test: 0.5 if the object went into none, -0.5 if it was loose in all of them.
    #[serde(default)]
    pub first_allowance_mm: f64,
    /// The layer height that the finished part will have. Defaults to 0.20.
    pub layer_height_mm: Option<f64>,
    /// Optional filament material, by its Bambu Studio name; one for the whole part. Ask the person which one they will print with. Defaults to Bambu PLA Basic. One of: Bambu PLA Basic, Bambu PLA Matte, Bambu PLA Silk+, Bambu PLA Tough+, Bambu PETG Basic, Bambu PETG HF, Bambu ABS, Bambu ASA, Bambu TPU for AMS, Bambu TPU 95A HF, Generic PLA, Generic PLA Silk, Generic PETG, Generic ABS, Generic ASA, Generic TPU. Use the Generic ones for other brands. Bambu TPU 95A HF and Generic TPU only take 1 color.
    pub material: Option<String>,
    /// The strength that the finished part will have: its walls change how an object goes in. Defaults to normal.
    #[serde(default)]
    pub strength: StrengthParam,
}

#[derive(Debug, Clone, Copy, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(inline)]
pub enum FitFeelParam {
    Press,
    Slide,
    Loose,
}

impl From<FitFeelParam> for FitFeel {
    fn from(param: FitFeelParam) -> Self {
        match param {
            FitFeelParam::Press => Self::Press,
            FitFeelParam::Slide => Self::Slide,
            FitFeelParam::Loose => Self::Loose,
        }
    }
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SaveFitResultParams {
    /// Name of the fit test. check_environment lists the ones that wait for an answer.
    pub job_name: String,
    /// The number engraved next to the one the person says.
    #[schemars(range(min = 1, max = 5))]
    pub number: usize,
    /// How the object goes in, in the words of the person: "press" goes in with force and stays, "slide" goes in by hand without play, "loose" has play. Call the tool once for each one they tell you.
    pub feel: FitFeelParam,
}

#[derive(Debug, Clone, Serialize)]
struct EnvironmentCheckOutput {
    target_install_dir: PathBuf,
    preflight: PreflightReport,
    toolchain: Option<ToolchainPaths>,
    toolchain_error: Option<String>,
    /// `None` si nadie se lo ha preguntado a la persona.
    loadable_filaments: Option<usize>,
    fits: FitRecord,
    fits_error: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
struct DesignAndConvertOutput {
    validation: ModelValidationReport,
    deliverable: ConversionDeliverable,
}

#[derive(Clone)]
pub struct Cad2BambuMcpServer {
    notifier: Arc<dyn Notifier>,
}

impl Cad2BambuMcpServer {
    pub fn new(notifier: Arc<dyn Notifier>) -> Self {
        Self { notifier }
    }

    pub fn tools() -> Vec<Tool> {
        vec![
            tool::<CheckEnvironmentParams>(
                "check_environment",
                tr!(
                    es: "Verificar entorno Windows y P2S",
                    en: "Check the Windows and P2S environment",
                ),
                "Checks the 6 Windows requirements (system and free disk space, Visual C++ x64 runtime, an AI client, Bambu Studio with the P2S 0.4 mm profile, the Bambu Studio setup wizard, and the included tools uv and cad) and locates the programs used to model and slice. It changes nothing. Returns the state of each requirement, official links and the manual steps still pending, how many filaments the person can load, the allowances they already tested and the fit tests that wait for an answer. Use it first on a new PC, when another tool reports that something is missing, and before a part that must fit.",
                Effect::Reads,
            ),
            tool::<BuildParametricModelParams>(
                "build_parametric_model",
                tr!(es: "Compilar y validar modelo CAD", en: "Build and validate a CAD model"),
                "Runs a Python build123d/cad script on this PC, saves the model as <output_dir>/<job_name>/<job_name>.cad.3mf with PNG views (iso, front, right and top) to review, and checks that the mesh is closed, printable and fits the Bambu Lab P2S bed (256 x 256 x 256 mm). Give either script_path or script_code. The script must import model with `from cad import model`, declare a function with @model that returns the part and call it at the end. Take expected_size_mm, expected_bodies and expected_fits from what the person asked for, never from the output of the script. Returns the validation result, dimensions, findings, file paths, the measured holes and pegs, and the four views as images, where a letter marks each of them. The first run on a PC downloads the CAD components (about 240 MB) and can take several minutes.",
                Effect::RunsScript,
            ),
            tool::<ConvertToBambuP2sParams>(
                "convert_to_bambu_p2s",
                tr!(
                    es: "Convertir y laminar .3mf para Bambu Lab P2S",
                    en: "Convert and slice a .3mf for the Bambu Lab P2S",
                ),
                "Turns a CAD .3mf into a .3mf project set up for the Bambu Lab P2S (0.4 mm nozzle, Textured PEI Plate, the material asked for, with supports only where they are needed) and slices it with Bambu Studio to a .gcode.3mf that is ready to print. The files are saved in <output_dir>/<job_name>/; nothing is sent to the printer. A model that did not pass validation is rejected. Returns the file paths, estimated time, grams per filament, filament changes and warnings.",
                Effect::WritesItsFiles,
            ),
            tool::<DesignAndConvertP2sParams>(
                "design_and_convert_p2s",
                tr!(
                    es: "Diseñar, validar y convertir para Bambu Lab P2S",
                    en: "Design, validate and convert for the Bambu Lab P2S",
                ),
                "Full flow in one call: builds and validates the CAD script (script_code or script_path) and, only if it passes validation and fits the 256 x 256 x 256 mm build volume, creates the .3mf project and the .gcode.3mf for the Bambu Lab P2S in <output_dir>/<job_name>/. If validation fails, it returns the findings and the views without slicing, so the script can be fixed. If the call is cut short while slicing, the model is already saved: continue with convert_to_bambu_p2s. The result includes the four views as images. Use it once the views of build_parametric_model show every part the person asked for. The first run on a PC downloads the CAD components (about 240 MB) and can take several minutes.",
                Effect::RunsScript,
            ),
            tool::<InspectLogoParams>(
                "inspect_logo",
                tr!(es: "Revisar un logo o dibujo", en: "Inspect a logo or drawing"),
                "Reads a logo or drawing from a file, before it goes on a part, and changes nothing. Returns its height at that width, its colors, how many separate bodies each color makes (add them to expected_bodies) and what would be lost for being too thin. In the script, `from cad2bambu import logo` and `logo(path, width, colors=[...])` give the same zones as parts. The first run on a PC downloads the CAD components (about 240 MB) and can take several minutes.",
                Effect::Reads,
            ),
            tool::<InspectPartParams>(
                "inspect_part",
                tr!(es: "Revisar una pieza que ya existe", en: "Inspect an existing part"),
                "Opens a part the person already has (STL, 3MF or STEP), before it is changed, and changes nothing. Returns its size, its separate bodies, its measured holes and pegs, what the check says of it as it is, and the four views as images. In the script, `from cad2bambu import load_part` and `load_part(path)` give the same part in the same place, resting on z = 0 and centered on the Z axis, to cut, join or scale it. The first run on a PC downloads the CAD components (about 240 MB) and can take several minutes.",
                Effect::Reads,
            ),
            tool::<MakeFitTestParams>(
                "make_fit_test",
                tr!(es: "Hacer una prueba de encaje", en: "Make a fit test"),
                "Makes a small plate with five numbered holes, or pegs, for one real object (bearing, magnet, nut, shaft), each 0.1 mm looser than the one before, and slices it. The person prints it, tries the object and says which number fits, before printing the whole part. You write no script: give the real sizes of the object and the same material, layer height and strength as the finished part. Offer it when a fit matters and check_environment knows no allowance for that material. Returns the files, the allowance of each number, what to tell the person and the four views as images. Save their answer with save_fit_result. The first run on a PC downloads the CAD components (about 240 MB) and can take several minutes.",
                Effect::WritesItsFiles,
            ),
            tool::<SaveFitResultParams>(
                "save_fit_result",
                tr!(
                    es: "Guardar qué número de la prueba encaja",
                    en: "Save which number of the test fits",
                ),
                "Saves which number of a printed fit test the person says fits, and how. Returns the allowance to use. check_environment lists it from then on, also in other chats. Call it only with what the person says after trying the printed plate, never with a guess.",
                Effect::WritesItsFiles,
            ),
        ]
    }
}

/// Lo que una herramienta puede hacer en la PC. Con esto cada app decide si pregunta antes de usarla.
#[derive(Clone, Copy, PartialEq)]
enum Effect {
    Reads,
    WritesItsFiles,
    /// El script corre con los permisos de la persona: puede borrar archivos o usar internet.
    RunsScript,
}

/// La descripción la lee el modelo y es fija en inglés; el título lo ve la persona en su app.
fn tool<T: JsonSchema + 'static>(
    name: &'static str,
    title: String,
    description: &'static str,
    effect: Effect,
) -> Tool {
    let mut schema = schema_for_input::<T>().unwrap_or_else(|e| panic!("{name}: {e}"));
    // schemars lo omite si no hay parámetros, y hay apps de IA que lo exigen aunque esté vacío.
    Arc::make_mut(&mut schema)
        .entry("properties")
        .or_insert_with(|| json!({}));
    Tool::new(name, description, schema)
        .with_title(title)
        .with_annotations(
            ToolAnnotations::new()
                .read_only(effect == Effect::Reads)
                .destructive(effect == Effect::RunsScript)
                .idempotent(effect != Effect::RunsScript)
                .open_world(effect == Effect::RunsScript),
        )
}

/// Frases tomadas tal cual de la skill `cad2bambu`, para las apps que no leen skills locales. El
/// primer párrafo se basta solo: hay clientes que recortan o resumen lo que viene después.
const DESIGN_RULES: &str = "\
Decide expected_size_mm, expected_bodies and expected_fits from the request before writing any code, never from the output of the script. \
Ask for missing fit-critical dimensions before building. \
Before slicing, look at the four views in the result and find every part the person asked for. \
Pass every requested color in filament_colors. \
Verify every requested color in the sliced filament usage before delivery. \
Never convert or slice a model that did not pass the check.

Pass all three on every build. \
expected_size_mm is the finished size as [x, y, z] in millimetres. \
If only noncritical dimensions are missing, choose them as design decisions and tell the person. \
expected_bodies is the number of separate solids in the finished model. \
A figure in one color is 1; each zone of another color adds 1. \
Separate pieces count one by one, and so does each raised letter that touches nothing. \
expected_fits lists every hole that another part goes into and every peg that goes into another part, one entry each. \
Before choosing an allowance, call check_environment: it says which ones the person already tested. \
If it knows none for that material, offer make_fit_test. \
A magnet or nut that stays inside goes in a hole closed on every side: the printer stops by itself to put it in. \
Each hole and peg has a letter in the front, right and top views and a line with its real sizes in the result. \
Show the person those measures before slicing a part that must fit, and use the letters to agree on changes: \"make B 2 mm wider\".

Do one join or cut per line, so an error points to one operation. \
cad2bambu repairs most cuts and joins that the CAD kernel gets wrong. \
If an error still names one with a sphere, point the axis of the sphere out of the surface: bd.Plane(origin=point, z_dir=outward).location * bd.Sphere(radius). \
If it names a torus or closed ring, cut its flat base before adding small details to it. \
Parts become one body when they overlap or share a face. \
Touching along an edge or at a point, or a gap of 0.001 mm, leaves separate bodies. \
When a check fails, fix the operation it names. \
Never hide a failure with try/except, remove a requested part, or change the expected values to match the output.

Color belongs to a body, not to a face or a painted area. \
Make each zone of another color its own body, with a label and a color, and return bd.Compound(children=[...]). \
Bodies of different colors share faces and never overlap: subtract the insert from the part around it. \
For a logo or drawing in a file, call inspect_logo first. \
To change a part that already exists only as a file (STL, 3MF or STEP), call inspect_part first. \
The P2S has one nozzle and prints up to 20 filaments; 21 or more are rejected. \
If the result warns that the design needs more filaments than the person has set, tell them; do not drop colors on your own. \
Compare the requested #RRGGBB values with the used filaments in the tool result or manifest.json (summary.filaments).

Rest the part on a flat face at z = 0; cut round bottoms with a box. \
Every body is printed exactly where the script puts it. Lay loose parts side by side at z = 0 with a gap between them. \
Make walls at least 0.8 mm thick; thinner ones are rejected. \
Ask which material the person will print with and pass it in material. \
Supports are added only where needed, but they leave marks: to avoid them, keep surfaces that face down at 45 degrees or more from horizontal, or split or turn the part. \
If you cannot see images, ask the person to look at them.

To print, open the .gcode.3mf in Bambu Studio and press Print plate: it is already sliced. \
The .3mf project is only for changing something in Bambu Studio and slicing again there.";

const TOOL_GUIDE: &str = "Use check_environment for the PC, build_parametric_model to iterate on the geometry and review PNG views, convert_to_bambu_p2s to slice an existing .3mf, design_and_convert_p2s for the whole flow, inspect_logo before using a logo, inspect_part before changing a part that exists, or make_fit_test and save_fit_result for a fit. Results come in the language the user chose (Spanish or English).";

impl ServerHandler for Cad2BambuMcpServer {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new("cad2bambu", env!("CARGO_PKG_VERSION")))
            .with_instructions(format!("{DESIGN_RULES}\n\n{TOOL_GUIDE}"))
    }

    async fn list_tools(
        &self,
        request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        reject_cursor(request.as_ref())?;
        Ok(ListToolsResult::with_all_items(Self::tools()))
    }

    fn get_tool(&self, name: &str) -> Option<Tool> {
        Self::tools().into_iter().find(|t| t.name == name)
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        // Se cancela a petición de la app y también cuando esta se cierra. Va en el montón porque diseñar y
        // laminar ocupa tanto que, anidado, desborda la pila de 1 MB del hilo principal en Windows.
        let work = Box::pin(self.run_tool(request, context.ct.cancelled()));
        match context.meta.get_progress_token() {
            Some(asked) => telling_progress(&context.peer, asked, work).await,
            None => work.await,
        }
    }
}

/// Cada cuánto se repite el aviso mientras un paso sigue: laminar puede tomar minutos.
const PROGRESS_INTERVAL: Duration = Duration::from_secs(5);

/// Le cuenta a la app en qué va `work`. Es accesorio: si un aviso no llega, el trabajo sigue, y después de
/// la respuesta no sale ninguno.
async fn telling_progress<T>(
    app: &Peer<RoleServer>,
    asked: ProgressToken,
    work: impl Future<Output = T>,
) -> T {
    let (steps, mut step) = watch::channel(Step::Starting);
    let started = Instant::now();
    let tell = async {
        loop {
            let text = step.borrow_and_update().text();
            // El protocolo pide que la cifra suba en cada aviso, y cuánto falta no se sabe.
            let seconds = started.elapsed().as_secs_f64();
            let message = tr!(es: "{text} ({} s)", en: "{text} ({} s)", seconds as u64);
            let notice = ProgressNotificationParam::new(asked.clone(), seconds);
            let _ = app.notify_progress(notice.with_message(message)).await;
            tokio::select! {
                Ok(()) = step.changed() => {}
                () = sleep(PROGRESS_INTERVAL) => {}
            }
        }
    };
    tokio::select! {
        biased;
        done = progress::watched(steps, work) => done,
        () = tell => unreachable!("avisa hasta que termina el trabajo"),
    }
}

impl Cad2BambuMcpServer {
    async fn run_tool(
        &self,
        request: CallToolRequestParams,
        cancelled: impl Future<Output = ()>,
    ) -> Result<CallToolResponse, ErrorData> {
        let args = request.arguments.unwrap_or_default();
        match request.name.as_ref() {
            "check_environment" => {
                let CheckEnvironmentParams {} = match parse_params(args) {
                    Ok(p) => p,
                    Err(err_res) => return Ok((*err_res).into()),
                };
                Ok(handle_check_environment().await.into())
            }
            "inspect_logo" => {
                let params: InspectLogoParams = match parse_params(args) {
                    Ok(p) => p,
                    Err(err_res) => return Ok((*err_res).into()),
                };
                Ok(
                    handle_inspect_logo(params, LocalConversionEngine::discover, cancelled)
                        .await
                        .into(),
                )
            }
            "inspect_part" => {
                let params: InspectPartParams = match parse_params(args) {
                    Ok(p) => p,
                    Err(err_res) => return Ok((*err_res).into()),
                };
                Ok(
                    handle_inspect_part(params, LocalConversionEngine::discover, cancelled)
                        .await
                        .into(),
                )
            }
            "make_fit_test" => {
                let params: MakeFitTestParams = match parse_params(args) {
                    Ok(p) => p,
                    Err(err_res) => return Ok((*err_res).into()),
                };
                Ok(handle_make_fit_test(
                    params,
                    LocalConversionEngine::discover,
                    self.notifier.clone(),
                    cancelled,
                    record_fit_test,
                )
                .await
                .into())
            }
            "save_fit_result" => {
                let params: SaveFitResultParams = match parse_params(args) {
                    Ok(p) => p,
                    Err(err_res) => return Ok((*err_res).into()),
                };
                Ok(handle_save_fit_result(&params, save_fit_result).into())
            }
            "build_parametric_model" => {
                let params: BuildParametricModelParams = match parse_params(args) {
                    Ok(p) => p,
                    Err(err_res) => return Ok((*err_res).into()),
                };
                Ok(handle_build_parametric_model(
                    params,
                    LocalConversionEngine::discover,
                    cancelled,
                )
                .await
                .into())
            }
            "convert_to_bambu_p2s" => {
                let params: ConvertToBambuP2sParams = match parse_params(args) {
                    Ok(p) => p,
                    Err(err_res) => return Ok((*err_res).into()),
                };
                Ok(handle_convert_to_bambu_p2s(
                    params,
                    LocalConversionEngine::discover,
                    self.notifier.clone(),
                    cancelled,
                )
                .await
                .into())
            }
            "design_and_convert_p2s" => {
                let params: DesignAndConvertP2sParams = match parse_params(args) {
                    Ok(p) => p,
                    Err(err_res) => return Ok((*err_res).into()),
                };
                Ok(handle_design_and_convert_p2s(
                    params,
                    LocalConversionEngine::discover,
                    self.notifier.clone(),
                    cancelled,
                )
                .await
                .into())
            }
            other => Err(ErrorData::new(
                ErrorCode::METHOD_NOT_FOUND,
                tr!(
                    es: "Herramienta MCP desconocida: '{other}'",
                    en: "Unknown MCP tool: '{other}'",
                ),
                Some(json!({
                    "availableTools": Self::tools().into_iter().map(|t| t.name).collect::<Vec<Cow<'static, str>>>()
                })),
            )),
        }
    }
}

pub async fn serve_stdio(notifier: Arc<dyn Notifier>) -> Result<(), CoreError> {
    let service = serve_server(Cad2BambuMcpServer::new(notifier), rmcp::transport::stdio())
        .await
        .map_err(|e| {
            CoreError::new(
                CoreErrorCode::IoError,
                tr!(
                    es: "No se pudo iniciar el servidor MCP stdio: {e}",
                    en: "Could not start the MCP stdio server: {e}",
                ),
                tr!(
                    es: "Verifica que stdin y stdout estén disponibles para comunicación JSON-RPC.",
                    en: "Check that stdin and stdout are available for JSON-RPC communication.",
                ),
            )
        })?;
    service.waiting().await.map_err(|e| {
        CoreError::new(
            CoreErrorCode::ProcessFailed,
            tr!(
                es: "El bucle principal del servidor MCP terminó con error: {e}",
                en: "The main loop of the MCP server ended with an error: {e}",
            ),
            tr!(
                es: "Reinicia el servidor MCP desde el cliente.",
                en: "Restart the MCP server from the client.",
            ),
        )
    })?;
    Ok(())
}

pub fn default_install_dir() -> PathBuf {
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
        && dir.join("bin").is_dir()
    {
        return dir.to_path_buf();
    }
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        let candidate = PathBuf::from(local).join("cad2bambu");
        if candidate.is_dir() {
            return candidate;
        }
    }
    if let Some(pf) = std::env::var_os("ProgramFiles") {
        let candidate = PathBuf::from(pf).join("cad2bambu");
        if candidate.is_dir() {
            return candidate;
        }
    }
    std::env::var_os("LOCALAPPDATA")
        .map(|local| PathBuf::from(local).join("cad2bambu"))
        .unwrap_or_else(|| PathBuf::from(r"C:\Program Files\cad2bambu"))
}

fn parse_params<T: for<'de> Deserialize<'de>>(
    args: serde_json::Map<String, Value>,
) -> Result<T, Box<CallToolResult>> {
    serde_json::from_value(Value::Object(args)).map_err(|e| {
        Box::new(CallToolResult::error(vec![ContentBlock::text(tr!(
            es: "Parámetros inválidos: {e}",
            en: "Invalid parameters: {e}",
        ))]))
    })
}

async fn handle_check_environment() -> CallToolResult {
    let target_install_dir = default_install_dir();
    let dir_clone = target_install_dir.clone();
    let probe_res = tokio::task::spawn_blocking(move || {
        let probe = WindowsSystemProbe::new();
        let preflight = run_preflight(
            &probe,
            &PreflightConfig {
                target_install_dir: dir_clone,
                selected_clients: Vec::new(),
            },
        );
        let toolchain_res = ToolchainPaths::discover();
        (preflight, toolchain_res)
    })
    .await;

    let (preflight, toolchain_res) = match probe_res {
        Ok(res) => res,
        Err(e) => {
            return err_result(
                tr!(
                    es: "No se pudo completar la verificación del entorno: {e}",
                    en: "Could not complete the environment check: {e}",
                ),
                None,
            );
        }
    };

    let (toolchain, toolchain_error) = match toolchain_res {
        Ok(paths) => (Some(paths), None),
        Err(err) => (None, Some(err.to_string())),
    };

    let (fits, fits_error) = match FitRecord::load() {
        Ok(fits) => (fits, None),
        Err(err) => (FitRecord::default(), Some(err.to_string())),
    };
    let payload = EnvironmentCheckOutput {
        target_install_dir,
        preflight,
        toolchain,
        toolchain_error,
        loadable_filaments: filaments::known_slots(),
        fits,
        fits_error,
    };
    let summary = format_environment_summary(&payload);
    match serde_json::to_value(&payload) {
        Ok(val) => ok_result(summary, val),
        Err(e) => err_result(
            tr!(
                es: "Error serializando reporte de entorno: {e}",
                en: "Could not serialize the environment report: {e}",
            ),
            None,
        ),
    }
}

async fn handle_inspect_logo<E: ConversionEngine>(
    params: InspectLogoParams,
    discover: impl FnOnce() -> Result<E, CoreError>,
    cancelled: impl Future<Output = ()>,
) -> CallToolResult {
    let path = match local_path(&params.file_path) {
        Ok(path) => path,
        Err(e) => return err_result(e.to_string(), None),
    };
    let req = LogoRequest {
        path,
        width_mm: params.width_mm,
        colors: params.colors,
        keep_background: params.keep_background,
    };
    let engine = match discover() {
        Ok(engine) => engine,
        Err(e) => {
            return err_result(
                tr!(es: "Toolchain incompleto: {e}", en: "Toolchain incomplete: {e}"),
                None,
            );
        }
    };
    let Some(inspected) = unless_cancelled(cancelled, engine.inspect_logo(&req)).await else {
        return cancelled_result();
    };
    let report = match inspected {
        Ok(report) => report,
        Err(e) => {
            return err_result(
                tr!(es: "No se pudo usar el logo: {e}", en: "The logo cannot be used: {e}"),
                None,
            );
        }
    };
    let summary = format_logo_summary(&report);
    match serde_json::to_value(&report) {
        Ok(value) => ok_result(summary, value),
        Err(e) => err_result(
            tr!(
                es: "Error serializando el logo: {e}",
                en: "Could not serialize the logo: {e}",
            ),
            None,
        ),
    }
}

async fn handle_inspect_part<E: ConversionEngine>(
    params: InspectPartParams,
    discover: impl FnOnce() -> Result<E, CoreError>,
    cancelled: impl Future<Output = ()>,
) -> CallToolResult {
    let path = match local_path(&params.file_path) {
        Ok(path) => path,
        Err(e) => return err_result(e.to_string(), None),
    };
    let req = PartRequest {
        path,
        unit: params.unit.into(),
    };
    let engine = match discover() {
        Ok(engine) => engine,
        Err(e) => {
            return err_result(
                tr!(es: "Toolchain incompleto: {e}", en: "Toolchain incomplete: {e}"),
                None,
            );
        }
    };
    let Some(inspected) = unless_cancelled(cancelled, engine.inspect_part(&req)).await else {
        return cancelled_result();
    };
    match inspected {
        Ok(InspectedPart { ref report, .. }) => {
            let structured = json!({
                "size_mm": report.bounds_mm,
                "bodies": report.body_count,
                "measures": report.measures,
                "findings": report.findings,
            });
            with_views(
                ok_result(format_part_summary(report), structured),
                &report.snapshot_paths,
            )
        }
        Err(e) => err_result(
            tr!(es: "No se pudo usar la pieza: {e}", en: "The part cannot be used: {e}"),
            None,
        ),
    }
}

async fn handle_build_parametric_model<E: ConversionEngine>(
    params: BuildParametricModelParams,
    discover: impl FnOnce() -> Result<E, CoreError>,
    cancelled: impl Future<Output = ()>,
) -> CallToolResult {
    if params.output_dir.trim().is_empty() {
        return err_result(
            tr!(es: "output_dir no puede estar vacío.", en: "output_dir cannot be empty."),
            None,
        );
    }
    let output_dir = match local_path(&params.output_dir) {
        Ok(dir) => dir,
        Err(e) => return err_result(e.to_string(), None),
    };
    if let Err(e) = validate_job_name(params.job_name.trim()) {
        return err_result(e.to_string(), None);
    }
    let expected_size_mm = Some(params.expected_size_mm);
    let expected_bodies = Some(params.expected_bodies);
    let expected_fits = expected_fits(&params.expected_fits);
    let expected_distances = expected_distances(&params.expected_distances);
    if let Err(e) = validate_expected_geometry(
        expected_size_mm,
        expected_bodies,
        &expected_fits,
        &expected_distances,
    ) {
        return err_result(e.to_string(), None);
    }

    let job_name = params.job_name.trim().to_string();
    let script = match Script::from_params(params.script_path, params.script_code) {
        Ok(script) => script,
        Err(msg) => return err_result(msg, None),
    };

    let engine = match discover() {
        Ok(engine) => engine,
        Err(e) => {
            return err_result(
                tr!(es: "Toolchain incompleto: {e}", en: "Toolchain incomplete: {e}"),
                None,
            );
        }
    };

    let mut job = match open_for_a_new_model(&output_dir, &job_name) {
        Ok(job) => job,
        Err(e) => return err_result(e.to_string(), None),
    };
    let script_path = match script.place_in(&mut job) {
        Ok(path) => path,
        Err(e) => return err_result(e.to_string(), None),
    };
    let req = ModelBuildRequest {
        script_path,
        output_dir,
        job_name,
        printer: PrinterSpec::bambu_p2s_default(),
        expected_size_mm,
        expected_bodies,
        expected_fits,
        expected_distances,
    };

    let built = async {
        let report = engine.build_model(&mut job, &req).await?;
        job.publish().await?;
        Ok::<_, CoreError>(report)
    };
    let Some(built) = unless_cancelled(cancelled, built).await else {
        return cancelled_result();
    };
    match built {
        Ok(report) => {
            let summary = format_validation_summary(&report);
            match serde_json::to_value(&report) {
                Ok(val) => with_views(ok_result(summary, val), &report.snapshot_paths),
                Err(e) => err_result(
                    tr!(
                        es: "Error serializando validación: {e}",
                        en: "Could not serialize the validation: {e}",
                    ),
                    None,
                ),
            }
        }
        Err(e) => err_result(
            tr!(
                es: "Error compilando o validando el modelo: {e}",
                en: "Could not build or validate the model: {e}",
            ),
            None,
        ),
    }
}

async fn handle_convert_to_bambu_p2s<E: ConversionEngine>(
    params: ConvertToBambuP2sParams,
    discover: impl FnOnce() -> Result<E, CoreError>,
    notifier: Arc<dyn Notifier>,
    cancelled: impl Future<Output = ()>,
) -> CallToolResult {
    if params.source_3mf.trim().is_empty() {
        return err_result(
            tr!(es: "source_3mf no puede estar vacío.", en: "source_3mf cannot be empty."),
            None,
        );
    }
    if params.output_dir.trim().is_empty() {
        return err_result(
            tr!(es: "output_dir no puede estar vacío.", en: "output_dir cannot be empty."),
            None,
        );
    }
    let (source_3mf, output_dir) = match (
        local_path(&params.source_3mf),
        local_path(&params.output_dir),
    ) {
        (Ok(source), Ok(output)) => (source, output),
        (Err(e), _) | (_, Err(e)) => return err_result(e.to_string(), None),
    };
    if let Err(e) = validate_job_name(params.job_name.trim()) {
        return err_result(e.to_string(), None);
    }

    if let Err(e) = validate_filament_colors(&params.filament_colors) {
        return err_result(e.to_string(), None);
    }
    let colors = params.filament_colors.len();
    let printer = match PrinterSpec::bambu_p2s(params.material.as_deref(), colors) {
        Ok(printer) => printer,
        Err(e) => return err_result(e.to_string(), None),
    };
    if let Err(e) = validate_layer_height(params.layer_height_mm, printer.nozzle_mm) {
        return err_result(e.to_string(), None);
    }
    let not_saved = match filaments::settle_slots(params.loadable_filaments, colors) {
        Ok(not_saved) => not_saved,
        Err(e) => return err_result(e.to_string(), None),
    };

    let engine = match discover() {
        Ok(engine) => engine,
        Err(e) => {
            return err_result(
                tr!(es: "Toolchain incompleto: {e}", en: "Toolchain incomplete: {e}"),
                None,
            );
        }
    };

    let req = ConvertRequest {
        job_id: None,
        source_3mf,
        output_dir,
        job_name: params.job_name.trim().to_string(),
        filament_colors: params.filament_colors,
        layer_height_mm: params.layer_height_mm,
        strength: params.strength.into(),
        printer,
    };

    let mut job = match JobLease::open(&req.output_dir, &req.job_name) {
        Ok(job) => job,
        Err(e) => return err_result(e.to_string(), None),
    };
    if let Err(e) = job.require_no_other_model(&req.source_3mf) {
        return err_result(e.to_string(), None);
    }
    let converted = async {
        let deliverable = engine.convert(&mut job, &req).await?;
        job.publish().await?;
        Ok::<_, CoreError>(deliverable)
    };
    let Some(converted) = unless_cancelled(cancelled, converted).await else {
        return cancelled_result();
    };
    match converted {
        Ok(mut deliverable) => {
            deliverable.summary.warnings.extend(not_saved);
            deliver_notice(notifier, Notice::piece_ready(&req.job_name)).await;
            let summary = format_deliverable_summary(&deliverable);
            match serde_json::to_value(&deliverable) {
                Ok(val) => ok_result(summary, val),
                Err(e) => err_result(
                    tr!(
                        es: "Error serializando entregable: {e}",
                        en: "Could not serialize the result: {e}",
                    ),
                    None,
                ),
            }
        }
        Err(e) => err_result(
            tr!(
                es: "Error al convertir/laminar para P2S: {e}",
                en: "Could not convert or slice for the P2S: {e}",
            ),
            None,
        ),
    }
}

async fn handle_design_and_convert_p2s<E: ConversionEngine>(
    params: DesignAndConvertP2sParams,
    discover: impl FnOnce() -> Result<E, CoreError>,
    notifier: Arc<dyn Notifier>,
    cancelled: impl Future<Output = ()>,
) -> CallToolResult {
    if params.output_dir.trim().is_empty() {
        return err_result(
            tr!(es: "output_dir no puede estar vacío.", en: "output_dir cannot be empty."),
            None,
        );
    }
    let output_dir = match local_path(&params.output_dir) {
        Ok(dir) => dir,
        Err(e) => return err_result(e.to_string(), None),
    };
    if let Err(e) = validate_job_name(params.job_name.trim()) {
        return err_result(e.to_string(), None);
    }
    let fits = expected_fits(&params.expected_fits);
    let distances = expected_distances(&params.expected_distances);
    if let Err(e) = validate_expected_geometry(
        Some(params.expected_size_mm),
        Some(params.expected_bodies),
        &fits,
        &distances,
    ) {
        return err_result(e.to_string(), None);
    }

    if let Err(e) = validate_filament_colors(&params.filament_colors) {
        return err_result(e.to_string(), None);
    }
    let colors = params.filament_colors.len();
    let printer = match PrinterSpec::bambu_p2s(params.material.as_deref(), colors) {
        Ok(printer) => printer,
        Err(e) => return err_result(e.to_string(), None),
    };
    if let Err(e) = validate_layer_height(params.layer_height_mm, printer.nozzle_mm) {
        return err_result(e.to_string(), None);
    }
    let not_saved = match filaments::settle_slots(params.loadable_filaments, colors) {
        Ok(not_saved) => not_saved,
        Err(e) => return err_result(e.to_string(), None),
    };
    let script = match Script::from_params(params.script_path, params.script_code) {
        Ok(script) => script,
        Err(msg) => return err_result(msg, None),
    };
    let design = Design {
        script,
        output_dir,
        job_name: params.job_name.trim().to_string(),
        size_mm: params.expected_size_mm,
        bodies: params.expected_bodies,
        fits,
        distances,
        filament_colors: params.filament_colors,
        layer_height_mm: params.layer_height_mm,
        strength: params.strength.into(),
        printer,
        not_saved,
    };
    match design_and_convert(design, discover, notifier, cancelled).await {
        Ok(delivered) => delivered,
        Err(not_delivered) => *not_delivered,
    }
}

/// Una pieza ya revisada, lista para construir y laminar.
struct Design {
    script: Script,
    output_dir: PathBuf,
    job_name: String,
    size_mm: [f64; 3],
    bodies: usize,
    fits: Vec<ExpectedFit>,
    distances: Vec<ExpectedDistance>,
    filament_colors: Vec<String>,
    layer_height_mm: Option<f64>,
    strength: Strength,
    printer: PrinterSpec,
    /// Por qué no se guardó un ajuste de la persona.
    not_saved: Option<String>,
}

/// `Err` si no quedó nada listo para imprimir, también cuando el modelo no pasa la revisión.
async fn design_and_convert<E: ConversionEngine>(
    design: Design,
    discover: impl FnOnce() -> Result<E, CoreError>,
    notifier: Arc<dyn Notifier>,
    cancelled: impl Future<Output = ()>,
) -> Result<CallToolResult, Box<CallToolResult>> {
    let Design {
        script,
        output_dir,
        job_name,
        printer,
        ..
    } = design;
    let failed = |e: CoreError| Box::new(err_result(e.to_string(), None));
    let engine = match discover() {
        Ok(engine) => engine,
        Err(e) => {
            return Err(Box::new(err_result(
                tr!(es: "Toolchain incompleto: {e}", en: "Toolchain incomplete: {e}"),
                None,
            )));
        }
    };

    // Cubre desde aquí hasta que se leen las vistas.
    let mut job = open_for_a_new_model(&output_dir, &job_name).map_err(failed)?;
    let script_path = script.place_in(&mut job).map_err(failed)?;
    let build_req = ModelBuildRequest {
        script_path,
        output_dir: output_dir.clone(),
        job_name: job_name.clone(),
        printer: printer.clone(),
        expected_size_mm: Some(design.size_mm),
        expected_bodies: Some(design.bodies),
        expected_fits: design.fits,
        expected_distances: design.distances,
    };

    let mut saved_model = None;
    let designed = async {
        let validation = engine.build_model(&mut job, &build_req).await?;
        // El modelo se entrega antes de laminar: si la app corta la llamada a la mitad, no hay que
        // construirlo otra vez.
        job.publish().await?;
        if !validation.passed || !validation.fits_bed {
            return Ok((validation, None));
        }
        saved_model = Some(validation.source_3mf.clone());
        let convert_req = ConvertRequest {
            job_id: None,
            source_3mf: validation.source_3mf.clone(),
            output_dir,
            job_name: job_name.clone(),
            filament_colors: design.filament_colors,
            layer_height_mm: design.layer_height_mm,
            strength: design.strength,
            printer,
        };
        let converted = async {
            let deliverable = engine.convert(&mut job, &convert_req).await?;
            job.publish().await?;
            Ok::<_, CoreError>(deliverable)
        };
        let converted = converted.await;
        Ok::<_, CoreError>((validation, Some(converted)))
    };
    let Some(designed) = unless_cancelled(cancelled, designed).await else {
        return Err(Box::new(match saved_model {
            Some(model) => err_result(
                tr!(
                    es: "Trabajo cancelado antes de terminar de laminar. El modelo ya está guardado: sigue con convert_to_bambu_p2s y source_3mf {}.",
                    en: "Job cancelled before the slicing finished. The model is already saved: continue with convert_to_bambu_p2s and source_3mf {}.",
                    model.display(),
                ),
                None,
            ),
            None => cancelled_result(),
        }));
    };
    let (validation, converted) = match designed {
        Ok(designed) => designed,
        Err(e) => {
            return Err(Box::new(err_result(
                tr!(
                    es: "Error compilando o validando el modelo: {e}",
                    en: "Could not build or validate the model: {e}",
                ),
                None,
            )));
        }
    };

    let Some(converted) = converted else {
        let mut msg = tr!(
            es: "La validación del modelo CAD falló; se detuvo el flujo antes de laminar para que puedas corregir el script.\n",
            en: "The CAD model did not pass validation; the flow stopped before slicing so you can fix the script.\n",
        );
        msg.push_str(&format_validation_summary(&validation));
        // No va como error: de un resultado con error, Claude Code solo pasa el texto a la IA, y las
        // vistas son lo que enseña qué corregir.
        let structured = serde_json::to_value(&validation).unwrap_or_default();
        let rejected = with_views(ok_result(msg, structured), &validation.snapshot_paths);
        return Err(Box::new(rejected));
    };
    match converted {
        Ok(mut deliverable) => {
            deliverable.summary.warnings.extend(design.not_saved);
            deliver_notice(notifier, Notice::piece_ready(&job_name)).await;
            let summary = format!(
                "{}\n\n{}",
                format_validation_summary(&validation),
                format_deliverable_summary(&deliverable)
            );
            let combined = DesignAndConvertOutput {
                validation,
                deliverable,
            };
            match serde_json::to_value(&combined) {
                Ok(val) => {
                    let views = &combined.validation.snapshot_paths;
                    Ok(with_views(ok_result(summary, val), views))
                }
                Err(e) => Err(Box::new(err_result(
                    tr!(
                        es: "Error serializando resultado completo: {e}",
                        en: "Could not serialize the full result: {e}",
                    ),
                    None,
                ))),
            }
        }
        Err(e) => Err(Box::new(with_views(
            err_result(
                tr!(
                    es: "El modelo CAD pasó validación y está guardado, pero falló la conversión P2S: {e}",
                    en: "The CAD model passed validation and is saved, but the P2S conversion failed: {e}",
                ),
                serde_json::to_value(&validation).ok(),
            ),
            &validation.snapshot_paths,
        ))),
    }
}

/// El color no cambia el encaje: la persona la imprime con el que tenga puesto.
const TEST_COLOR: &str = "#808080";
const DEFAULT_LAYER_MM: f64 = 0.2;

async fn handle_make_fit_test<E: ConversionEngine>(
    params: MakeFitTestParams,
    discover: impl FnOnce() -> Result<E, CoreError>,
    notifier: Arc<dyn Notifier>,
    cancelled: impl Future<Output = ()>,
    record: impl FnOnce(FitTest) -> Result<(), CoreError>,
) -> CallToolResult {
    if params.output_dir.trim().is_empty() {
        return err_result(
            tr!(es: "output_dir no puede estar vacío.", en: "output_dir cannot be empty."),
            None,
        );
    }
    let object = Profile {
        shape: params.shape.into(),
        diameter_mm: params.diameter_mm,
        width_mm: params.width_mm,
        length_mm: params.length_mm,
        depth_mm: params.depth_mm,
    };
    let job_name = params.job_name.trim();
    let checked = (|| {
        let output_dir = local_path(&params.output_dir)?;
        validate_job_name(job_name)?;
        let printer = PrinterSpec::bambu_p2s(params.material.as_deref(), 1)?;
        validate_layer_height(params.layer_height_mm, printer.nozzle_mm)?;
        let plan = plan_fit_test(&object, params.peg, params.first_allowance_mm)?;
        Ok::<_, CoreError>((output_dir, printer, plan))
    })();
    let (output_dir, printer, plan) = match checked {
        Ok(checked) => checked,
        Err(e) => return err_result(e.to_string(), None),
    };
    let strength = params.strength.into();
    let test = FitTest {
        job_name: job_name.to_string(),
        conditions: FitConditions {
            object,
            peg: params.peg,
            material: printer.material().to_string(),
            layer_height_mm: params.layer_height_mm.unwrap_or(DEFAULT_LAYER_MM),
            strength,
        },
        allowances_mm: plan.allowances_mm,
        answered: false,
    };
    let design = Design {
        script: Script::Code(plan.script),
        output_dir,
        job_name: job_name.to_string(),
        size_mm: plan.size_mm,
        bodies: 1,
        fits: plan.fits,
        distances: Vec::new(),
        filament_colors: vec![TEST_COLOR.into()],
        layer_height_mm: params.layer_height_mm,
        strength,
        printer,
        not_saved: None,
    };
    let mut result = match design_and_convert(design, discover, notifier, cancelled).await {
        Ok(delivered) => delivered,
        Err(not_delivered) => return *not_delivered,
    };
    let mut text = format_fit_test(&test);
    if let Err(e) = record(test) {
        text.push_str(&tr!(
            es: "\nNo se pudo apuntar esta prueba, así que save_fit_result no la conocerá: {e}",
            en: "\nThis test could not be recorded, so save_fit_result will not know it: {e}",
        ));
    }
    result.content.insert(0, ContentBlock::text(text));
    result
}

fn format_fit_test(test: &FitTest) -> String {
    let allowances: Vec<String> = (1..)
        .zip(&test.allowances_mm)
        .map(|(number, allowance)| format!("{number}: {allowance:.2} mm"))
        .collect();
    let allowances = allowances.join(", ");
    let steps = if test.conditions.peg {
        tr!(
            es: "que pruebe el objeto en cada espiga, del 5 al 1, sin forzar",
            en: "try the object on each peg, from 5 to 1, without forcing it",
        )
    } else {
        tr!(
            es: "que meta el objeto por la cara de los números, del 5 al 1, sin forzar (sale empujando desde abajo)",
            en: "put the object in from the side with the numbers, from 5 to 1, without forcing it (it comes out by pushing from below)",
        )
    };
    tr!(
        es: "Prueba de encaje lista. {}.\nHolgura total de cada número: {allowances}.\nDile a la persona que la imprima con ese material, {steps}, y que te diga qué número entra a presión y cuál entra a mano. Guarda cada respuesta con save_fit_result y job_name '{}'. El color del archivo da igual.",
        en: "Fit test ready. {}.\nTotal allowance of each number: {allowances}.\nTell the person to print it with that material, {steps}, and to tell you which number goes in with force and which one slides in by hand. Save each answer with save_fit_result and job_name '{}'. The color in the file does not matter.",
        test.text(),
        test.job_name,
    )
}

fn handle_save_fit_result(
    params: &SaveFitResultParams,
    save: impl FnOnce(&str, usize, FitFeel) -> Result<KnownFit, CoreError>,
) -> CallToolResult {
    let known = match save(params.job_name.trim(), params.number, params.feel.into()) {
        Ok(known) => known,
        Err(e) => return err_result(e.to_string(), None),
    };
    let how = if known.conditions.peg {
        tr!(
            es: "En la pieza, resta esa holgura a la medida real del objeto",
            en: "In the part, subtract that allowance from the real size of the object",
        )
    } else {
        tr!(
            es: "En la pieza, suma esa holgura a la medida real del objeto",
            en: "In the part, add that allowance to the real size of the object",
        )
    };
    let summary = tr!(
        es: "Guardado. {}.\n{how}, en el script y en expected_fits.",
        en: "Saved. {}.\n{how}, in the script and in expected_fits.",
        known.text(),
    );
    match serde_json::to_value(&known) {
        Ok(value) => ok_result(summary, value),
        Err(e) => err_result(
            tr!(
                es: "Error serializando la holgura: {e}",
                en: "Could not serialize the allowance: {e}",
            ),
            None,
        ),
    }
}

/// Un modelo nuevo no va encima de una pieza que ya está lista para imprimir.
fn open_for_a_new_model(output_dir: &Path, job_name: &str) -> Result<JobLease, CoreError> {
    let job = JobLease::open(output_dir, job_name)?;
    job.require_undelivered()?;
    Ok(job)
}

enum Script {
    Path(PathBuf),
    Code(String),
}

impl Script {
    fn from_params(path: Option<String>, code: Option<String>) -> Result<Self, String> {
        let path = path.filter(|path| !path.trim().is_empty());
        let code = code.filter(|code| !code.trim().is_empty());
        match (path, code) {
            (Some(_), Some(_)) => Err(tr!(
                es: "Proporciona solo script_path o solo script_code, no ambos a la vez.",
                en: "Give either script_path or script_code, not both.",
            )),
            (None, None) => Err(tr!(
                es: "Debes proporcionar script_path o script_code.",
                en: "You must give script_path or script_code.",
            )),
            (Some(path), None) => local_path(&path).map(Self::Path).map_err(|e| e.to_string()),
            (None, Some(code)) => Ok(Self::Code(code)),
        }
    }

    fn place_in(self, job: &mut JobLease) -> Result<PathBuf, CoreError> {
        match self {
            Self::Path(path) => Ok(path),
            Self::Code(code) => job.save_script(&code),
        }
    }
}

fn ok_result(summary: String, structured: Value) -> CallToolResult {
    let pretty =
        serde_json::to_string_pretty(&structured).unwrap_or_else(|_| structured.to_string());
    let mut res = CallToolResult::structured(structured);
    res.content = vec![ContentBlock::text(summary), ContentBlock::text(pretty)];
    res
}

fn err_result(summary: String, structured: Option<Value>) -> CallToolResult {
    match structured {
        Some(val) => {
            let pretty = serde_json::to_string_pretty(&val).unwrap_or_else(|_| val.to_string());
            let mut res = CallToolResult::structured_error(val);
            res.content = vec![ContentBlock::text(summary), ContentBlock::text(pretty)];
            res
        }
        None => CallToolResult::error(vec![ContentBlock::text(summary)]),
    }
}

fn cancelled_result() -> CallToolResult {
    err_result(
        tr!(
            es: "Trabajo cancelado. No se guardó nada.",
            en: "Job cancelled. Nothing was saved.",
        ),
        None,
    )
}

/// Hay apps que rechazan un resultado de más de 1 MiB; el resto queda para el texto.
const MAX_VIEWS_BASE64: usize = 900_000;

/// Con `structured_content` presente, Codex y otras apps descartan las imágenes. El mismo JSON ya va
/// como texto, así que se omite cuando hay vistas adjuntas.
fn with_views(mut result: CallToolResult, views: &[PathBuf]) -> CallToolResult {
    let mut room = MAX_VIEWS_BASE64;
    let mut images = Vec::new();
    let mut left_out = Vec::new();
    for view in views {
        let encoded = fs::read(view).map(|png| BASE64.encode(png));
        match encoded {
            Ok(data) if data.len() <= room => {
                room -= data.len();
                let name = view.file_name().unwrap_or_default().to_string_lossy();
                images.push(ContentBlock::text(name));
                images.push(ContentBlock::image(data, "image/png"));
            }
            _ => left_out.push(view.display().to_string()),
        }
    }
    if !left_out.is_empty() {
        let paths = left_out.join(", ");
        result.content.push(ContentBlock::text(tr!(
            es: "Vistas sin adjuntar; ábrelas desde su ruta: {paths}",
            en: "Views not attached; open them from their path: {paths}",
        )));
    }
    if !images.is_empty() {
        result.structured_content = None;
        result.content.extend(images);
    }
    result
}

fn format_environment_summary(out: &EnvironmentCheckOutput) -> String {
    let mut lines = Vec::new();
    lines.push(tr!(
        es: "Estado del entorno ({}): {}",
        en: "Environment status ({}): {}",
        out.target_install_dir.display(),
        if out.preflight.all_passed {
            tr!(es: "LISTO", en: "READY")
        } else {
            tr!(es: "INCOMPLETO", en: "INCOMPLETE")
        },
    ));
    for item in &out.preflight.checks {
        let tag = if item.passed {
            "OK".into()
        } else {
            tr!(es: "FALTA", en: "MISSING")
        };
        lines.push(format!("- [{tag}] {}: {}", item.title, item.detail));
        if !item.passed {
            if let Some(ref url) = item.official_url {
                lines.push(tr!(es: "  Enlace oficial: {url}", en: "  Official link: {url}"));
            }
            for step in &item.manual_steps {
                lines.push(tr!(es: "  Paso: {step}", en: "  Step: {step}"));
            }
        }
    }
    match (&out.toolchain, &out.toolchain_error) {
        (Some(tc), _) => {
            lines.push(tr!(
                es: "Toolchain descubierto: cad={}, bambu={}",
                en: "Toolchain found: cad={}, bambu={}",
                tc.cad_exe.display(),
                tc.bambu_studio_exe.display(),
            ));
        }
        (None, Some(err)) => {
            lines.push(tr!(es: "Toolchain pendiente: {err}", en: "Toolchain pending: {err}"));
        }
        _ => {}
    }
    lines.push(match out.loadable_filaments {
        Some(count) => tr!(
            es: "Filamentos que puede cargar la persona: {count}",
            en: "Filaments the person can load: {count}",
        ),
        None => tr!(
            es: "Filamentos que puede cargar la persona: sin preguntar. Antes de una pieza de varios colores, pregúntale cuántos AMS tiene.",
            en: "Filaments the person can load: not asked yet. Before a part with several colors, ask them how many AMS units they have.",
        ),
    });
    lines.extend(fit_lines(&out.fits));
    if let Some(err) = &out.fits_error {
        lines.push(tr!(
            es: "No se pudieron leer las holguras guardadas: {err}",
            en: "The saved allowances could not be read: {err}",
        ));
    }
    lines.join("\n")
}

fn fit_lines(fits: &FitRecord) -> Vec<String> {
    let mut lines = Vec::new();
    if !fits.known.is_empty() {
        lines.push(tr!(
            es: "Holguras que la persona ya probó (totales, no por lado):",
            en: "Allowances the person already tested (total, not per side):",
        ));
        lines.extend(fits.known.iter().map(|known| format!("- {}", known.text())));
    }
    let waiting: Vec<&FitTest> = fits.tests.iter().filter(|test| !test.answered).collect();
    if !waiting.is_empty() {
        lines.push(tr!(
            es: "Pruebas de encaje sin respuesta. Si la persona ya la imprimió, pregúntale qué número entró y guárdalo con save_fit_result:",
            en: "Fit tests without an answer. If the person already printed it, ask which number went in and save it with save_fit_result:",
        ));
        lines.extend(waiting.iter().map(|test| format!("- {}", test.text())));
    }
    lines
}

fn format_logo_summary(report: &LogoReport) -> String {
    let [width, height] = report.size_mm;
    let bodies = report.zones.iter().map(|zone| zone.bodies).sum::<usize>();
    let mut lines = vec![tr!(
        es: "El logo mide {width:.2} x {height:.2} mm y suma {bodies} cuerpos:",
        en: "The logo is {width:.2} x {height:.2} mm and adds {bodies} bodies:",
    )];
    lines.extend(report.zones.iter().map(|zone| {
        let LogoZone {
            color,
            bodies,
            area_mm2,
        } = zone;
        tr!(
            es: "- {color}: {bodies} cuerpos, {area_mm2:.1} mm²",
            en: "- {color}: {bodies} bodies, {area_mm2:.1} mm²",
        )
    }));
    if let Some(background) = &report.background {
        lines.push(tr!(
            es: "El fondo {background} no se imprime: ahí se ve la pieza.",
            en: "The background {background} is not printed: the part shows there.",
        ));
    }
    lines.extend(report.findings.iter().map(|finding| format!("- {finding}")));
    lines.join("\n")
}

fn format_part_summary(report: &ModelValidationReport) -> String {
    let [x, y, z] = report.bounds_mm.unwrap_or_default();
    let mut lines = vec![tr!(
        es: "La pieza mide {x:.2} x {y:.2} x {z:.2} mm. Cuerpos separados: {}.",
        en: "The part is {x:.2} x {y:.2} x {z:.2} mm. Separate bodies: {}.",
        report.body_count,
    )];
    lines.extend(measure_list(report));
    if !report.findings.is_empty() {
        lines.push(tr!(
            es: "Lo que dice la revisión de la pieza tal como está:",
            en: "What the check says of the part as it is:",
        ));
        lines.extend(report.findings.iter().map(|finding| format!("- {finding}")));
    }
    lines.join("\n")
}

fn measure_list(report: &ModelValidationReport) -> Vec<String> {
    let measures = report.measure_lines();
    if measures.is_empty() {
        return Vec::new();
    }
    let title = tr!(
        es: "Agujeros y espigas, con su letra en las vistas (en mm):",
        en: "Holes and pegs, with their letter in the views (in mm):",
    );
    let measures = measures.iter().map(|measure| format!("- {measure}"));
    iter::once(title).chain(measures).collect()
}

fn format_validation_summary(report: &ModelValidationReport) -> String {
    let bounds = report
        .bounds_mm
        .map(|[x, y, z]| format!("{x:.2} x {y:.2} x {z:.2} mm"))
        .unwrap_or_else(|| tr!(es: "desconocidas", en: "unknown"));
    let views = if report.snapshot_paths.is_empty() {
        tr!(es: "ninguna", en: "none")
    } else {
        report
            .snapshot_paths
            .iter()
            .map(|p| p.display().to_string())
            .collect::<Vec<_>>()
            .join(", ")
    };
    let mut lines = vec![
        tr!(
            es: "Validación CAD: {} | Objetos: {} ({}) | Cuerpos separados: {} | Medidas: {} | Cabe en cama 256 x 256 mm: {}",
            en: "CAD validation: {} | Objects: {} ({}) | Separate bodies: {} | Size: {} | Fits the 256 x 256 mm bed: {}",
            if report.passed {
                tr!(es: "APROBADA", en: "PASSED")
            } else {
                tr!(es: "FALLÓ", en: "FAILED")
            },
            report.object_count,
            report.object_names.join(", "),
            report.body_count,
            bounds,
            if report.fits_bed {
                tr!(es: "sí", en: "yes")
            } else {
                "no".into()
            },
        ),
        tr!(es: "Archivo .3mf base: {}", en: "Base .3mf file: {}", report.source_3mf.display()),
        tr!(es: "Vistas PNG: {views}", en: "PNG views: {views}"),
    ];
    lines.extend(measure_list(report));
    if !report.findings.is_empty() {
        lines.push(tr!(es: "Hallazgos:", en: "Findings:"));
        for f in &report.findings {
            lines.push(format!("- {f}"));
        }
    }
    lines.join("\n")
}

fn format_deliverable_summary(deliverable: &ConversionDeliverable) -> String {
    let s = &deliverable.summary;
    let duration = match s.estimated_seconds {
        0 => slice_amount_text(0.0, "s"),
        seconds => format_duration(seconds),
    };
    let preview = deliverable
        .preview_png
        .as_ref()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| tr!(es: "no generada", en: "not generated"));
    let mut lines = vec![
        tr!(
            es: "Entregables Bambu Lab P2S ({}):",
            en: "Bambu Lab P2S files ({}):",
            if deliverable.is_multicolor {
                tr!(es: "multicolor", en: "multicolor")
            } else {
                tr!(es: "1 color", en: "single color")
            },
        ),
        tr!(es: "- Trabajo (job_id): {}", en: "- Job (job_id): {}", deliverable.job_id),
        tr!(es: "- Manifiesto: {}", en: "- Manifest: {}", deliverable.manifest_json.display()),
        tr!(es: "- Proyecto editable: {}", en: "- Editable project: {}", deliverable.project_3mf.display()),
        tr!(
            es: "- Listo para imprimir: {}",
            en: "- Ready to print: {}",
            deliverable.sliced_gcode_3mf.display(),
        ),
        tr!(es: "- Vista previa PNG: {preview}", en: "- PNG preview: {preview}"),
        tr!(
            es: "- Tiempo estimado: {duration} | Peso total: {} | Cambios de filamento: {}",
            en: "- Estimated time: {duration} | Total weight: {} | Filament changes: {}",
            slice_amount_text(s.total_weight_grams, "g"),
            s.filament_changes,
        ),
    ];
    for fil in &s.filaments {
        lines.push(tr!(
            es: "  - Filamento #{} ({}, {}): {} ({}){}",
            en: "  - Filament #{} ({}, {}): {} ({}){}",
            fil.filament_id,
            fil.filament_type,
            fil.hex_color,
            slice_amount_text(fil.used_grams, "g"),
            slice_amount_text(fil.used_meters, "m"),
            handoff::slot_note(deliverable, fil.filament_id),
        ));
    }
    if !s.warnings.is_empty() {
        lines.push(tr!(es: "Advertencias:", en: "Warnings:"));
        for w in &s.warnings {
            lines.push(format!("- {w}"));
        }
    }
    lines.join("\n")
}

fn format_duration(total_seconds: u64) -> String {
    let hours = total_seconds / 3600;
    let minutes = (total_seconds % 3600) / 60;
    let seconds = total_seconds % 60;
    if hours > 0 {
        format!("{hours}h {minutes:02}m {seconds:02}s")
    } else if minutes > 0 {
        format!("{minutes}m {seconds:02}s")
    } else {
        format!("{seconds}s")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cad2bambu_core::lang::{Language, use_in_this_thread};
    use cad2bambu_core::{CAD_FIRST_USE_MB, FilamentUsage, NoopNotifier, NoticeKind, SliceSummary};
    use rmcp::model::{NumberOrString, ProtocolVersion};
    use rmcp::service::{RoleServer, RunningService, serve_directly};
    use std::future::pending;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::io::AsyncReadExt;

    struct TestServerHarness {
        server: Cad2BambuMcpServer,
        running: RunningService<RoleServer, Cad2BambuMcpServer>,
        client_io: tokio::io::DuplexStream,
    }

    impl TestServerHarness {
        fn new() -> Self {
            let (server_io, client_io) = tokio::io::duplex(4096);
            let server = Cad2BambuMcpServer::new(Arc::new(NoopNotifier));
            let running = serve_directly(server.clone(), server_io, None);
            Self {
                server,
                running,
                client_io,
            }
        }

        fn ctx(&self) -> RequestContext<RoleServer> {
            RequestContext::new(NumberOrString::Number(1), self.running.peer().clone())
        }

        /// Cierra el servidor y devuelve todo lo que envió.
        async fn sent(mut self) -> Vec<Value> {
            let _ = self.running.cancel().await;
            let mut text = String::new();
            self.client_io.read_to_string(&mut text).await.unwrap();
            let lines = text.lines().map(serde_json::from_str);
            lines.collect::<Result<_, _>>().unwrap()
        }
    }

    #[tokio::test]
    async fn lists_every_tool_with_valid_object_schemas() {
        let harness = TestServerHarness::new();
        let listed = harness
            .server
            .list_tools(None, harness.ctx())
            .await
            .expect("list_tools debe responder");
        assert_eq!(listed.tools.len(), 8);

        let expected = [
            "check_environment",
            "build_parametric_model",
            "convert_to_bambu_p2s",
            "design_and_convert_p2s",
            "inspect_logo",
            "inspect_part",
            "make_fit_test",
            "save_fit_result",
        ];
        for name in expected {
            let tool = listed
                .tools
                .iter()
                .find(|t| t.name == name)
                .unwrap_or_else(|| panic!("falta herramienta {name}"));
            assert!(
                tool.description
                    .as_deref()
                    .is_some_and(|d| !d.trim().is_empty()),
                "{name} debe tener descripción"
            );
            assert_eq!(
                tool.input_schema.get("type").and_then(Value::as_str),
                Some("object"),
                "{name} debe tener input_schema tipo object"
            );
            assert!(
                tool.input_schema
                    .get("properties")
                    .is_some_and(Value::is_object),
                "{name} debe declarar properties"
            );
            let fetched = harness
                .server
                .get_tool(name)
                .expect("get_tool debe encontrarla");
            assert_eq!(fetched.name, tool.name);
            assert_eq!(fetched.input_schema, tool.input_schema);
        }
        assert!(harness.server.get_tool("inexistente").is_none());
        let _ = harness.running.cancel().await;
    }

    #[test]
    fn each_tool_declares_what_it_can_do_on_the_pc() {
        for tool in Cad2BambuMcpServer::tools() {
            let hints = tool.annotations.unwrap();
            let declared = [
                hints.read_only_hint,
                hints.destructive_hint,
                hints.idempotent_hint,
                hints.open_world_hint,
            ]
            .map(Option::unwrap);
            let expected = match &*tool.name {
                "build_parametric_model" | "design_and_convert_p2s" => [false, true, false, true],
                "convert_to_bambu_p2s" | "make_fit_test" | "save_fit_result" => {
                    [false, false, true, false]
                }
                "check_environment" | "inspect_logo" | "inspect_part" => [true, false, true, false],
                name => panic!("{name}: di aquí lo que puede hacer en la PC"),
            };
            assert_eq!(declared, expected, "{}", tool.name);
        }
    }

    #[tokio::test]
    async fn no_tool_touches_a_network_path() {
        let _language = use_in_this_thread(Language::Es);
        const SHARE: &str = r"\\\\servidor\\piezas";
        let server = Cad2BambuMcpServer::new(Arc::new(NoopNotifier));
        let size = r#""expected_size_mm": [1, 1, 1], "expected_bodies": 1, "expected_fits": []"#;
        let (script, out) = (r#""script_path""#, r#""output_dir""#);
        let colors = r##""filament_colors": ["#4A6FA5"]"##;
        let job = r#""job_name": "pieza""#;
        let mut checked = Vec::new();
        for (tool, arguments) in [
            (
                "make_fit_test",
                format!(r#""diameter_mm": 22, "depth_mm": 7, {out}: "{SHARE}", {job}"#),
            ),
            (
                "inspect_logo",
                format!(r#""file_path": "{SHARE}", "width_mm": 50"#),
            ),
            ("inspect_part", format!(r#""file_path": "{SHARE}""#)),
            (
                "build_parametric_model",
                format!(r#"{script}: "a.py", {out}: "{SHARE}", {job}, {size}"#),
            ),
            (
                "build_parametric_model",
                format!(r#"{script}: "{SHARE}", {out}: "salida", {job}, {size}"#),
            ),
            (
                "design_and_convert_p2s",
                format!(r#"{script}: "a.py", {out}: "{SHARE}", {job}, {size}, {colors}"#),
            ),
            (
                "design_and_convert_p2s",
                format!(r#"{script}: "{SHARE}", {out}: "salida", {job}, {size}, {colors}"#),
            ),
            (
                "convert_to_bambu_p2s",
                format!(r#""source_3mf": "a.3mf", {out}: "{SHARE}", {job}, {colors}"#),
            ),
            (
                "convert_to_bambu_p2s",
                format!(r#""source_3mf": "{SHARE}", {out}: "salida", {job}, {colors}"#),
            ),
        ] {
            let arguments: Value = serde_json::from_str(&format!("{{{arguments}}}")).unwrap();
            for (name, value) in arguments.as_object().unwrap() {
                if value == r"\\servidor\piezas" {
                    checked.push((tool.to_string(), name.clone()));
                }
            }
            let request = CallToolRequestParams::new(tool)
                .with_arguments(arguments.as_object().unwrap().clone());
            let CallToolResponse::Complete(answer) =
                server.run_tool(request, pending()).await.unwrap()
            else {
                panic!("se esperaba CallToolResponse::Complete");
            };
            let text = summary_text(&answer);
            assert!(text.contains("es una ruta de red"), "{tool}: {text}");
            assert_eq!(answer.is_error, Some(true), "{tool}");
        }

        // Un texto nuevo es una ruta, y se prueba arriba, o se apunta aquí porque no lo es.
        const NOT_PATHS: [&str; 3] = ["job_name", "material", "script_code"];
        for tool in Cad2BambuMcpServer::tools() {
            for (name, schema) in tool.input_schema["properties"].as_object().unwrap() {
                let is_text = schema.get("enum").is_none()
                    && match &schema["type"] {
                        Value::Array(types) => types.iter().any(|kind| kind == "string"),
                        kind => kind == "string",
                    };
                let parameter = (tool.name.to_string(), name.clone());
                assert!(
                    !is_text || NOT_PATHS.contains(&&**name) || checked.contains(&parameter),
                    "{parameter:?}"
                );
            }
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_long_job_tells_the_app_how_it_goes_until_it_ends() {
        let _language = use_in_this_thread(Language::Es);
        let harness = TestServerHarness::new();
        let app = harness.running.peer().clone();
        let job = async {
            progress::enter(Step::Building);
            sleep(Duration::from_secs(7)).await;
            progress::enter(Step::Slicing);
            sleep(Duration::from_secs(6)).await;
            "listo"
        };
        let asked = ProgressToken(NumberOrString::String("el mío".into()));
        assert_eq!(telling_progress(&app, asked, job).await, "listo");
        sleep(Duration::from_secs(60)).await;

        let told = harness.sent().await;
        let message = |notice: &Value| notice["params"]["message"].as_str().unwrap().to_owned();
        assert_eq!(
            told.iter().map(message).collect::<Vec<_>>(),
            [
                "Construyendo la pieza (0 s)",
                "Construyendo la pieza (5 s)",
                "Laminando con Bambu Studio (7 s)",
                "Laminando con Bambu Studio (12 s)",
            ]
        );
        assert!(told.iter().all(|notice| {
            notice["method"] == "notifications/progress"
                && notice["params"]["progressToken"] == "el mío"
        }));
        let amount = |notice: &Value| notice["params"]["progress"].as_f64().unwrap();
        assert!(told.is_sorted_by(|a, b| amount(a) < amount(b)), "{told:?}");
    }

    #[tokio::test]
    async fn an_app_that_did_not_ask_gets_no_progress() {
        let harness = TestServerHarness::new();
        let request = CallToolRequestParams::new("inspect_logo");
        let answer = harness.server.call_tool(request, harness.ctx()).await;
        assert!(answer.is_ok());
        assert_eq!(harness.sent().await, Vec::<Value>::new());
    }

    #[tokio::test]
    async fn rejects_unknown_tool_with_method_not_found() {
        let harness = TestServerHarness::new();
        let req = CallToolRequestParams::new("herramienta_que_no_existe");
        let err = harness
            .server
            .call_tool(req, harness.ctx())
            .await
            .expect_err("herramienta inexistente debe devolver ErrorData");
        assert_eq!(err.code, ErrorCode::METHOD_NOT_FOUND);
        let _ = harness.running.cancel().await;
    }

    #[tokio::test]
    async fn invalid_parameters_return_call_tool_error_result() {
        let harness = TestServerHarness::new();

        let missing_fields = CallToolRequestParams::new("build_parametric_model")
            .with_arguments(serde_json::Map::new());
        let CallToolResponse::Complete(res_missing) = harness
            .server
            .call_tool(missing_fields, harness.ctx())
            .await
            .expect("error de parámetros debe devolverse como CallToolResult")
        else {
            panic!("se esperaba CallToolResponse::Complete");
        };
        assert_eq!(res_missing.is_error, Some(true));

        let mut bad_script_args = serde_json::Map::new();
        bad_script_args.insert("output_dir".into(), json!("out"));
        bad_script_args.insert("job_name".into(), json!("pieza"));
        bad_script_args.insert("expected_size_mm".into(), json!([40, 31, 48]));
        bad_script_args.insert("expected_bodies".into(), json!(1));
        bad_script_args.insert("expected_fits".into(), json!([]));
        let CallToolResponse::Complete(res_no_script) = harness
            .server
            .call_tool(
                CallToolRequestParams::new("build_parametric_model")
                    .with_arguments(bad_script_args),
                harness.ctx(),
            )
            .await
            .expect("falta de script debe devolverse como CallToolResult")
        else {
            panic!("se esperaba CallToolResponse::Complete");
        };
        assert_eq!(res_no_script.is_error, Some(true));

        let mut bad_color_args = serde_json::Map::new();
        bad_color_args.insert("source_3mf".into(), json!("pieza.3mf"));
        bad_color_args.insert("output_dir".into(), json!("out"));
        bad_color_args.insert("job_name".into(), json!("pieza"));
        bad_color_args.insert("filament_colors".into(), json!(["rojo"]));
        let CallToolResponse::Complete(res_bad_color) = harness
            .server
            .call_tool(
                CallToolRequestParams::new("convert_to_bambu_p2s").with_arguments(bad_color_args),
                harness.ctx(),
            )
            .await
            .expect("color inválido debe devolverse como CallToolResult")
        else {
            panic!("se esperaba CallToolResponse::Complete");
        };
        assert_eq!(res_bad_color.is_error, Some(true));

        let mut bad_lh_args = serde_json::Map::new();
        bad_lh_args.insert("script_code".into(), json!("print('hi')"));
        bad_lh_args.insert("output_dir".into(), json!("out"));
        bad_lh_args.insert("job_name".into(), json!("pieza"));
        bad_lh_args.insert("filament_colors".into(), json!(["#4A6FA5"]));
        bad_lh_args.insert("expected_size_mm".into(), json!([40, 31, 48]));
        bad_lh_args.insert("expected_bodies".into(), json!(1));
        bad_lh_args.insert("expected_fits".into(), json!([]));
        bad_lh_args.insert("layer_height_mm".into(), json!(0.99));
        let CallToolResponse::Complete(res_bad_lh) = harness
            .server
            .call_tool(
                CallToolRequestParams::new("design_and_convert_p2s").with_arguments(bad_lh_args),
                harness.ctx(),
            )
            .await
            .expect("layer_height inválido debe devolverse como CallToolResult")
        else {
            panic!("se esperaba CallToolResponse::Complete");
        };
        assert_eq!(res_bad_lh.is_error, Some(true));

        let info = harness.server.get_info();
        assert!(info.capabilities.tools.is_some());
        assert_ne!(info.protocol_version, ProtocolVersion::V_2024_11_05);
        let _ = harness.running.cancel().await;
    }

    #[derive(Clone, Copy, PartialEq)]
    enum Scenario {
        Succeeds,
        /// Por tamaño o cuerpos: sí cabe en la cama.
        ModelRejected,
        BuildFails,
        BuildHangs,
        ConvertFails,
        ConvertHangs,
    }

    #[derive(Clone)]
    struct FakeEngine {
        scenario: Scenario,
        builds: Arc<AtomicUsize>,
        conversions: Arc<AtomicUsize>,
        expected: Arc<Mutex<Vec<ExpectedGeometry>>>,
        filaments: Arc<Mutex<Vec<String>>>,
        strengths: Arc<Mutex<Vec<Strength>>>,
        layer_heights: Arc<Mutex<Vec<Option<f64>>>>,
        views: Vec<PathBuf>,
    }

    type ExpectedGeometry = (
        Option<[f64; 3]>,
        Option<usize>,
        Vec<ExpectedFit>,
        Vec<ExpectedDistance>,
    );

    impl FakeEngine {
        fn new(scenario: Scenario) -> Self {
            Self {
                scenario,
                builds: Arc::default(),
                conversions: Arc::default(),
                expected: Arc::default(),
                filaments: Arc::default(),
                strengths: Arc::default(),
                layer_heights: Arc::default(),
                views: Vec::new(),
            }
        }

        fn with_views(scenario: Scenario, views: Vec<PathBuf>) -> Self {
            Self {
                views,
                ..Self::new(scenario)
            }
        }

        fn discover(&self) -> impl FnOnce() -> Result<Self, CoreError> + use<> {
            let engine = self.clone();
            move || Ok(engine)
        }
    }

    fn fake_failure() -> CoreError {
        CoreError::new(CoreErrorCode::ProcessFailed, "falla simulada", "ninguna")
    }

    impl ConversionEngine for FakeEngine {
        async fn inspect_logo(&self, req: &LogoRequest) -> Result<LogoReport, CoreError> {
            match self.scenario {
                Scenario::BuildFails => return Err(fake_failure()),
                Scenario::BuildHangs => pending().await,
                _ => {}
            }
            let zone = |color: &str, bodies| LogoZone {
                color: color.into(),
                bodies,
                area_mm2: 12.5,
            };
            Ok(LogoReport {
                size_mm: [req.width_mm, 20.0],
                background: (!req.keep_background).then(|| "#FFFFFF".into()),
                tones: req.colors.clone(),
                zones: vec![zone("#1F4E79", 5), zone("#D9822B", 1)],
                findings: vec!["hallazgo simulado".into()],
            })
        }

        async fn inspect_part(&self, _req: &PartRequest) -> Result<InspectedPart, CoreError> {
            match self.scenario {
                Scenario::BuildFails => return Err(fake_failure()),
                Scenario::BuildHangs => pending().await,
                _ => {}
            }
            let report = ModelValidationReport {
                passed: false,
                object_count: 1,
                body_count: 2,
                object_names: vec!["pieza".into()],
                bounds_mm: Some([40.0, 30.0, 8.0]),
                fits_bed: true,
                snapshot_paths: self.views.clone(),
                measures: Vec::new(),
                unlettered: 0,
                findings: vec!["hallazgo simulado".into()],
                source_3mf: "pieza.cad.3mf".into(),
            };
            Ok(InspectedPart::new(report, None))
        }

        async fn build_model(
            &self,
            _job: &mut JobLease,
            req: &ModelBuildRequest,
        ) -> Result<ModelValidationReport, CoreError> {
            self.builds.fetch_add(1, Ordering::SeqCst);
            let expected = (
                req.expected_size_mm,
                req.expected_bodies,
                req.expected_fits.clone(),
                req.expected_distances.clone(),
            );
            self.expected.lock().unwrap().push(expected);
            match self.scenario {
                Scenario::BuildFails => return Err(fake_failure()),
                Scenario::BuildHangs => pending().await,
                _ => {}
            }
            let passed = self.scenario != Scenario::ModelRejected;
            Ok(ModelValidationReport {
                passed,
                object_count: 1,
                body_count: 1,
                object_names: vec!["cuerpo".into()],
                bounds_mm: Some([10.0, 10.0, 10.0]),
                fits_bed: true,
                snapshot_paths: self.views.clone(),
                measures: Vec::new(),
                unlettered: 0,
                findings: Vec::new(),
                source_3mf: req.output_dir.join("pieza.cad.3mf"),
            })
        }

        async fn convert(
            &self,
            _job: &mut JobLease,
            req: &ConvertRequest,
        ) -> Result<ConversionDeliverable, CoreError> {
            self.conversions.fetch_add(1, Ordering::SeqCst);
            let filament = req.printer.filament_profile_name.clone();
            self.filaments.lock().unwrap().push(filament);
            self.strengths.lock().unwrap().push(req.strength);
            self.layer_heights.lock().unwrap().push(req.layer_height_mm);
            match self.scenario {
                Scenario::ConvertFails => return Err(fake_failure()),
                Scenario::ConvertHangs => pending().await,
                _ => {}
            }
            Ok(ConversionDeliverable {
                job_id: "trabajo-123".into(),
                manifest_json: req.output_dir.join("manifest.json"),
                project_3mf: req.output_dir.join("pieza.3mf"),
                sliced_gcode_3mf: req.output_dir.join("pieza.gcode.3mf"),
                preview_png: None,
                is_multicolor: false,
                summary: SliceSummary {
                    estimated_seconds: 60,
                    total_weight_grams: 1.0,
                    filament_changes: 0,
                    filaments: Vec::new(),
                    warnings: Vec::new(),
                    printer_model_id: "N7".into(),
                    filament_maps: "1".into(),
                },
            })
        }
    }

    #[derive(Default)]
    struct RecordingNotifier {
        notices: Mutex<Vec<Notice>>,
        fails: bool,
    }

    impl RecordingNotifier {
        fn kinds(&self) -> Vec<NoticeKind> {
            let notices = self.notices.lock().unwrap();
            notices.iter().map(|n| n.kind.clone()).collect()
        }
    }

    impl Notifier for RecordingNotifier {
        fn notify(&self, notice: &Notice) -> Result<(), CoreError> {
            self.notices.lock().unwrap().push(notice.clone());
            if self.fails {
                Err(fake_failure())
            } else {
                Ok(())
            }
        }
    }

    /// Una carpeta por llamada: las pruebas corren a la vez y dos trabajos no comparten la suya.
    fn output_dir() -> String {
        static CALLS: AtomicUsize = AtomicUsize::new(0);
        let call = CALLS.fetch_add(1, Ordering::SeqCst);
        let name = format!("cad2bambu-mcp-{}-{call}", std::process::id());
        std::env::temp_dir().join(name).display().to_string()
    }

    fn convert_params(colors: &[&str]) -> ConvertToBambuP2sParams {
        ConvertToBambuP2sParams {
            source_3mf: "pieza.cad.3mf".into(),
            output_dir: output_dir(),
            job_name: "pieza".into(),
            filament_colors: colors.iter().map(|c| c.to_string()).collect(),
            layer_height_mm: None,
            material: None,
            strength: StrengthParam::Normal,
            loadable_filaments: None,
        }
    }

    fn design_params() -> DesignAndConvertP2sParams {
        DesignAndConvertP2sParams {
            script_code: None,
            script_path: Some("pieza.py".into()),
            output_dir: output_dir(),
            job_name: "pieza".into(),
            expected_size_mm: [40.0, 31.0, 48.0],
            expected_bodies: 1,
            expected_fits: Vec::new(),
            expected_distances: Vec::new(),
            filament_colors: vec!["#4A6FA5".into()],
            layer_height_mm: None,
            material: None,
            strength: StrengthParam::Normal,
            loadable_filaments: None,
        }
    }

    fn summary_text(result: &CallToolResult) -> String {
        serde_json::to_value(result).unwrap()["content"][0]["text"]
            .as_str()
            .unwrap()
            .to_string()
    }

    #[tokio::test]
    async fn convert_tool_notifies_only_after_a_successful_conversion() {
        let engine = FakeEngine::new(Scenario::Succeeds);
        let notifier = Arc::new(RecordingNotifier::default());
        let params = convert_params(&["#4A6FA5"]);
        let manifest = Path::new(&params.output_dir).join("manifest.json");
        let ok =
            handle_convert_to_bambu_p2s(params, engine.discover(), notifier.clone(), pending())
                .await;
        assert_eq!(ok.is_error, Some(false));
        assert_eq!(notifier.kinds(), [NoticeKind::PieceReady]);
        let text = summary_text(&ok);
        assert!(text.contains("job_id): trabajo-123"), "{text}");
        assert!(text.contains(&manifest.display().to_string()), "{text}");

        for (scenario, colors) in [
            (Scenario::Succeeds, "rojo"),
            (Scenario::ConvertFails, "#4A6FA5"),
        ] {
            let engine = FakeEngine::new(scenario);
            let notifier = Arc::new(RecordingNotifier::default());
            let res = handle_convert_to_bambu_p2s(
                convert_params(&[colors]),
                engine.discover(),
                notifier.clone(),
                pending(),
            )
            .await;
            assert_eq!(res.is_error, Some(true));
            assert!(notifier.kinds().is_empty());
        }
    }

    #[tokio::test]
    async fn both_conversions_slice_with_the_material_asked_for() {
        let quiet = || Arc::new(NoopNotifier);
        for (asked, used) in [
            (None, Some("Bambu PLA Basic @BBL P2S")),
            (Some("PETG HF"), Some("Bambu PETG HF @BBL P2S")),
            (Some("madera"), None),
        ] {
            let engine = FakeEngine::new(Scenario::Succeeds);
            let material = asked.map(str::to_string);
            let convert = ConvertToBambuP2sParams {
                material: material.clone(),
                ..convert_params(&["#4A6FA5"])
            };
            let design = DesignAndConvertP2sParams {
                material,
                ..design_params()
            };
            for result in [
                handle_convert_to_bambu_p2s(convert, engine.discover(), quiet(), pending()).await,
                handle_design_and_convert_p2s(design, engine.discover(), quiet(), pending()).await,
            ] {
                assert_eq!(result.is_error, Some(used.is_none()), "{asked:?}");
                let names_them = summary_text(&result).contains("Generic PETG");
                assert_eq!(names_them, used.is_none(), "{asked:?}");
            }
            let expected = used.map_or(vec![], |used| vec![used; 2]);
            assert_eq!(*engine.filaments.lock().unwrap(), expected);
            // Un material desconocido se dice antes de construir nada.
            let builds = usize::from(used.is_some());
            assert_eq!(engine.builds.load(Ordering::SeqCst), builds);
        }
    }

    #[tokio::test]
    async fn both_conversions_slice_with_the_strength_asked_for() {
        let engine = FakeEngine::new(Scenario::Succeeds);
        let quiet = || Arc::new(NoopNotifier);
        for strength in [StrengthParam::Normal, StrengthParam::Strong] {
            let convert = ConvertToBambuP2sParams {
                strength,
                ..convert_params(&["#4A6FA5"])
            };
            let design = DesignAndConvertP2sParams {
                strength,
                ..design_params()
            };
            handle_convert_to_bambu_p2s(convert, engine.discover(), quiet(), pending()).await;
            handle_design_and_convert_p2s(design, engine.discover(), quiet(), pending()).await;
        }
        let [normal, strong] = [Strength::Normal, Strength::Strong];
        let used = engine.strengths.lock().unwrap();
        assert_eq!(*used, [normal, normal, strong, strong]);
    }

    #[tokio::test]
    async fn design_tool_notifies_only_after_validation_and_conversion_succeed() {
        for (scenario, expected_conversions, expected_notices, is_error) in [
            (Scenario::Succeeds, 1, 1, false),
            (Scenario::ModelRejected, 0, 0, false),
            (Scenario::BuildFails, 0, 0, true),
            (Scenario::ConvertFails, 1, 0, true),
        ] {
            let engine = FakeEngine::new(scenario);
            let notifier = Arc::new(RecordingNotifier::default());
            let res = handle_design_and_convert_p2s(
                design_params(),
                engine.discover(),
                notifier.clone(),
                pending(),
            )
            .await;
            assert_eq!(res.is_error, Some(is_error));
            let rejected = summary_text(&res).starts_with("The CAD model did not pass validation;");
            assert_eq!(rejected, scenario == Scenario::ModelRejected);
            assert_eq!(engine.builds.load(Ordering::SeqCst), 1);
            assert_eq!(
                engine.conversions.load(Ordering::SeqCst),
                expected_conversions
            );
            assert_eq!(notifier.kinds().len(), expected_notices);
        }
    }

    #[tokio::test]
    async fn a_failed_notice_does_not_fail_the_conversion() {
        let engine = FakeEngine::new(Scenario::Succeeds);
        let notifier = Arc::new(RecordingNotifier {
            fails: true,
            ..Default::default()
        });
        let res = handle_convert_to_bambu_p2s(
            convert_params(&["#4A6FA5"]),
            engine.discover(),
            notifier.clone(),
            pending(),
        )
        .await;
        assert_eq!(res.is_error, Some(false));
        assert_eq!(notifier.kinds().len(), 1);
    }

    fn build_params() -> BuildParametricModelParams {
        BuildParametricModelParams {
            script_path: Some("pieza.py".into()),
            script_code: None,
            output_dir: output_dir(),
            job_name: "pieza".into(),
            expected_size_mm: [40.0, 31.0, 48.0],
            expected_bodies: 1,
            expected_fits: Vec::new(),
            expected_distances: Vec::new(),
        }
    }

    const BEARING_SEAT: ExpectedFitParams = ExpectedFitParams {
        shape: FitShapeParam::Round,
        peg: false,
        diameter_mm: Some(22.2),
        width_mm: None,
        length_mm: None,
        depth_mm: 7.0,
    };
    const APART: ExpectedDistanceParams = ExpectedDistanceParams {
        from: 1,
        to: 2,
        mm: 30.0,
    };

    #[tokio::test]
    async fn a_logo_is_summed_up_with_the_bodies_to_expect() {
        let _language = use_in_this_thread(Language::En);
        let ask = async |scenario, cancelled: bool| {
            let params = InspectLogoParams {
                file_path: " logo.png ".into(),
                width_mm: 60.0,
                colors: Vec::new(),
                keep_background: false,
            };
            let engine = FakeEngine::new(scenario);
            let cancel = async {
                if !cancelled {
                    pending::<()>().await;
                }
            };
            within_limit(handle_inspect_logo(params, engine.discover(), cancel)).await
        };
        let result = ask(Scenario::Succeeds, false).await;
        assert_ne!(result.is_error, Some(true));
        let summary = summary_text(&result);
        assert!(summary.starts_with("The logo is 60.00 x 20.00 mm and adds 6 bodies:"));
        for part in [
            "- #1F4E79: 5 bodies",
            "background #FFFFFF",
            "- hallazgo simulado",
        ] {
            assert!(summary.contains(part), "{summary}");
        }
        assert_eq!(ask(Scenario::BuildFails, false).await.is_error, Some(true));
        assert_eq!(ask(Scenario::BuildHangs, true).await.is_error, Some(true));
    }

    #[tokio::test]
    async fn an_existing_part_is_shown_even_if_it_would_not_pass_the_check() {
        let _language = use_in_this_thread(Language::En);
        let dir = tempfile::tempdir().unwrap();
        let views = write_views(dir.path(), [10; 4]);
        let ask = async |scenario, cancelled: bool| {
            let params = InspectPartParams {
                file_path: "asa.stl".into(),
                unit: PartUnitParam::In,
            };
            let engine = FakeEngine::with_views(scenario, views.clone());
            let cancel = async {
                if !cancelled {
                    pending::<()>().await;
                }
            };
            within_limit(handle_inspect_part(params, engine.discover(), cancel)).await
        };
        let result = ask(Scenario::Succeeds, false).await;
        assert_ne!(result.is_error, Some(true));
        assert_eq!(images(&result).len(), 4);
        let text = summary_text(&result);
        assert!(
            text.starts_with("The part is 40.00 x 30.00 x 8.00 mm. Separate bodies: 2."),
            "{text}"
        );
        assert!(text.contains("as it is:\n- hallazgo simulado"), "{text}");
        assert_eq!(ask(Scenario::BuildFails, false).await.is_error, Some(true));
        assert_eq!(ask(Scenario::BuildHangs, true).await.is_error, Some(true));
    }

    #[tokio::test]
    async fn build_tool_goes_through_the_engine() {
        let engine = FakeEngine::new(Scenario::Succeeds);
        let res = handle_build_parametric_model(build_params(), engine.discover(), pending()).await;
        assert_eq!(res.is_error, Some(false));
        assert_eq!(engine.builds.load(Ordering::SeqCst), 1);
        assert_eq!(engine.conversions.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn both_tools_send_the_requested_geometry_to_the_engine() {
        let engine = FakeEngine::new(Scenario::Succeeds);
        handle_build_parametric_model(build_params(), engine.discover(), pending()).await;
        let design = DesignAndConvertP2sParams {
            expected_size_mm: [80.0, 60.0, 12.5],
            expected_bodies: 2,
            expected_fits: vec![BEARING_SEAT; 2],
            expected_distances: vec![APART],
            ..design_params()
        };
        handle_design_and_convert_p2s(design, engine.discover(), Arc::new(NoopNotifier), pending())
            .await;
        assert_eq!(
            *engine.expected.lock().unwrap(),
            [
                (Some([40.0, 31.0, 48.0]), Some(1), vec![], vec![]),
                (
                    Some([80.0, 60.0, 12.5]),
                    Some(2),
                    expected_fits(&[BEARING_SEAT; 2]),
                    expected_distances(&[APART])
                ),
            ]
        );
    }

    #[tokio::test]
    async fn an_impossible_size_body_count_or_fit_stops_before_writing_the_script() {
        let output = PathBuf::from(output_dir());
        let flat = ExpectedFitParams {
            depth_mm: 0.0,
            ..BEARING_SEAT
        };
        for (size, bodies, fits, named) in [
            ([40.0, 0.0, 48.0], 1, &[][..], "expected_size_mm"),
            ([40.0, 31.0, -48.0], 1, &[][..], "expected_size_mm"),
            ([f64::NAN, 31.0, 48.0], 1, &[][..], "expected_size_mm"),
            ([40.0, 31.0, f64::INFINITY], 1, &[][..], "expected_size_mm"),
            ([40.0, 31.0, 48.0], 0, &[], "expected_bodies"),
            (
                [40.0, 31.0, 48.0],
                1,
                &[BEARING_SEAT, flat],
                "expected_fits",
            ),
        ] {
            let engine = FakeEngine::new(Scenario::Succeeds);
            let build = BuildParametricModelParams {
                script_path: None,
                script_code: Some("pieza()".into()),
                output_dir: output.display().to_string(),
                expected_size_mm: size,
                expected_bodies: bodies,
                expected_fits: fits.to_vec(),
                ..build_params()
            };
            let design = DesignAndConvertP2sParams {
                script_path: None,
                script_code: Some("pieza()".into()),
                output_dir: output.display().to_string(),
                expected_size_mm: size,
                expected_bodies: bodies,
                expected_fits: fits.to_vec(),
                ..design_params()
            };
            for result in [
                handle_build_parametric_model(build, engine.discover(), pending()).await,
                handle_design_and_convert_p2s(
                    design,
                    engine.discover(),
                    Arc::new(NoopNotifier),
                    pending(),
                )
                .await,
            ] {
                assert_eq!(result.is_error, Some(true), "{size:?} {bodies}");
                let text = summary_text(&result);
                assert!(text.contains(named), "{text}");
            }
            assert_eq!(engine.builds.load(Ordering::SeqCst), 0);
            assert!(!output.exists(), "{size:?} {bodies}");
        }
    }

    #[tokio::test]
    async fn the_tools_that_model_require_the_requested_geometry() {
        let harness = TestServerHarness::new();
        let tools = Cad2BambuMcpServer::tools();
        for name in ["build_parametric_model", "design_and_convert_p2s"] {
            let schema = &tools.iter().find(|t| t.name == name).unwrap().input_schema;
            let required = schema["required"].as_array().unwrap();
            let size = &schema["properties"]["expected_size_mm"];
            assert_eq!(size["minItems"], 3, "{size}");
            assert_eq!(size["maxItems"], 3, "{size}");
            let bodies = &schema["properties"]["expected_bodies"];
            assert_eq!(bodies["minimum"], 1, "{bodies}");
            for param in ["expected_size_mm", "expected_bodies", "expected_fits"] {
                assert!(required.contains(&json!(param)), "{name}: {required:?}");
                let description = schema["properties"][param]["description"].as_str().unwrap();
                assert!(
                    description.contains("the person asked for"),
                    "{description}"
                );
            }

            let complete = json!({
                "script_path": "no-existe.py", "output_dir": "x", "job_name": "pieza",
                "filament_colors": ["#4A6FA5"],
                "expected_size_mm": [40, 31, 48], "expected_bodies": 1,
                "expected_fits": [{"diameter_mm": 22.2, "depth_mm": 7}],
            });
            for (param, wrong) in [
                ("expected_size_mm", None),
                ("expected_size_mm", Some(json!([40, 31]))),
                ("expected_size_mm", Some(json!([40, 31, 48, 5]))),
                ("expected_size_mm", Some(json!(["40", "31", "48"]))),
                ("expected_bodies", None),
                ("expected_bodies", Some(json!(-1))),
                ("expected_bodies", Some(json!(1.5))),
                ("expected_fits", None),
                ("expected_fits", Some(json!([{"diameter_mm": 22.2}]))),
                (
                    "expected_fits",
                    Some(json!([{"diameter_mm": "22.2", "depth_mm": 7}])),
                ),
                (
                    "expected_fits",
                    Some(json!([{"diameter_mm": 22.2, "depth_mm": 7, "radius_mm": 11.1}])),
                ),
            ] {
                let mut args = complete.as_object().unwrap().clone();
                match wrong {
                    Some(value) => args.insert(param.into(), value),
                    None => args.remove(param),
                };
                let request = CallToolRequestParams::new(name).with_arguments(args.clone());
                let CallToolResponse::Complete(result) = harness
                    .server
                    .call_tool(request, harness.ctx())
                    .await
                    .unwrap()
                else {
                    panic!("se esperaba CallToolResponse::Complete");
                };
                assert_eq!(result.is_error, Some(true), "{args:?}");
                let text = summary_text(&result);
                assert!(
                    text.starts_with(
                        &tr!(es: "Parámetros inválidos: ", en: "Invalid parameters: ")
                    ),
                    "{args:?}: {text}"
                );
            }
        }
        let _ = harness.running.cancel().await;
    }

    #[test]
    fn script_parameters_are_documented_as_excluding_each_other() {
        let tools = Cad2BambuMcpServer::tools();
        for name in ["build_parametric_model", "design_and_convert_p2s"] {
            let tool = tools.iter().find(|t| t.name == name).unwrap();
            for (param, other) in [
                ("script_path", "script_code"),
                ("script_code", "script_path"),
            ] {
                let description = tool.input_schema["properties"][param]["description"]
                    .as_str()
                    .unwrap();
                assert!(
                    description.contains(&format!("Mutually exclusive with {other}")),
                    "{name}.{param}: {description}"
                );
            }
        }
    }

    #[test]
    fn texts_for_the_model_stay_in_english_and_titles_follow_the_language() {
        let [spanish, english] = [Language::Es, Language::En].map(|language| {
            let _language = use_in_this_thread(language);
            let instructions = Cad2BambuMcpServer::new(Arc::new(NoopNotifier))
                .get_info()
                .instructions;
            (Cad2BambuMcpServer::tools(), instructions)
        });
        assert_eq!(spanish.1, english.1);
        assert!(english.1.unwrap().is_ascii());
        for (es, en) in spanish.0.iter().zip(&english.0) {
            assert_eq!(es.name, en.name);
            assert_eq!(es.description, en.description);
            assert_eq!(es.input_schema, en.input_schema);
            assert!(en.description.as_deref().unwrap().is_ascii(), "{}", en.name);
            let schema = serde_json::to_string(&en.input_schema).unwrap();
            assert!(schema.is_ascii(), "{schema}");
            for (param, value) in en.input_schema["properties"].as_object().unwrap() {
                assert!(value["description"].is_string(), "{}.{param}", en.name);
            }
            assert_ne!(es.title, en.title);
        }
        let download = format!("(about {CAD_FIRST_USE_MB} MB)");
        let announced = english
            .0
            .iter()
            .filter(|tool| tool.description.as_deref().unwrap().contains(&download));
        assert_eq!(announced.count(), 5, "las herramientas que ejecutan cad");
        let titles = |tools: &[Tool]| tools.iter().map(|t| t.title.clone()).collect::<Vec<_>>();
        assert_eq!(
            titles(&spanish.0)[3].as_deref(),
            Some("Diseñar, validar y convertir para Bambu Lab P2S")
        );
        assert_eq!(
            titles(&english.0)[3].as_deref(),
            Some("Design, validate and convert for the Bambu Lab P2S")
        );
    }

    #[test]
    fn both_conversions_name_every_material() {
        let tools = Cad2BambuMcpServer::tools();
        let schemas = tools
            .iter()
            .map(|tool| serde_json::to_string(&tool.input_schema).unwrap())
            .filter(|schema| schema.contains("filament_colors"))
            .collect::<Vec<_>>();
        assert_eq!(schemas.len(), 2);
        for schema in schemas {
            for material in cad2bambu_core::MATERIALS {
                assert!(schema.contains(material), "{material}");
            }
        }
    }

    #[test]
    fn the_instructions_repeat_the_skill_and_survive_the_limits_of_the_clients() {
        let skill = include_str!("../../cad2bambu-setup/skill/SKILL.md")
            .replace("**", "")
            .replace('`', "");
        let skill = skill.split_whitespace().collect::<Vec<_>>().join(" ");
        for sentence in DESIGN_RULES.split("\n\n").flat_map(|part| part.split(". ")) {
            assert!(
                skill.contains(sentence.trim_end_matches('.')),
                "la skill no dice: {sentence}"
            );
        }

        let instructions = Cad2BambuMcpServer::new(Arc::new(NoopNotifier))
            .get_info()
            .instructions
            .unwrap();
        assert!(instructions.starts_with(DESIGN_RULES) && instructions.ends_with(TOOL_GUIDE));
        // Codex pide que los primeros 512 caracteres basten; Claude Code corta en 4096.
        let essentials = DESIGN_RULES.split("\n\n").next().unwrap();
        assert!(essentials.len() <= 512, "{}", essentials.len());
        assert!(instructions.len() <= 4096, "{}", instructions.len());
        for rule in [
            "Ask for missing fit-critical dimensions before building.",
            "Pass every requested color in filament_colors.",
            "Verify every requested color in the sliced filament usage before delivery.",
        ] {
            assert!(essentials.contains(rule), "{rule}");
        }
        for tool in Cad2BambuMcpServer::tools() {
            assert!(tool.description.unwrap().len() <= 4096, "{}", tool.name);
        }

        // El inicio y las descripciones nombran lo mismo que pide la skill, con los mismos nombres.
        let tools = Cad2BambuMcpServer::tools();
        let build = tools[1].description.as_deref().unwrap();
        for name in ["expected_size_mm", "expected_bodies", "expected_fits"] {
            assert!(essentials.contains(name) && build.contains(name) && skill.contains(name));
        }
        for tool in &tools {
            assert!(
                skill.contains(&*tool.name) || tool.name == "check_environment",
                "{}",
                tool.name
            );
        }
    }

    #[tokio::test]
    async fn errors_are_written_in_the_chosen_language() {
        for (language, unknown_tool, empty_folder, no_script, invalid, rejected) in [
            (
                Language::Es,
                "Herramienta MCP desconocida: 'otra'",
                "output_dir no puede estar vacío.",
                "Debes proporcionar script_path o script_code.",
                "Parámetros inválidos: ",
                "La validación del modelo CAD falló;",
            ),
            (
                Language::En,
                "Unknown MCP tool: 'otra'",
                "output_dir cannot be empty.",
                "You must give script_path or script_code.",
                "Invalid parameters: ",
                "The CAD model did not pass validation;",
            ),
        ] {
            let _language = use_in_this_thread(language);
            let harness = TestServerHarness::new();
            let err = harness
                .server
                .call_tool(CallToolRequestParams::new("otra"), harness.ctx())
                .await
                .unwrap_err();
            assert_eq!(err.message, unknown_tool);
            for (args, expected) in [
                (
                    json!({"output_dir": " ", "job_name": "pieza", "expected_size_mm": [40, 31, 48], "expected_bodies": 1, "expected_fits": []}),
                    empty_folder,
                ),
                (
                    json!({"output_dir": "x", "job_name": "pieza", "expected_size_mm": [40, 31, 48], "expected_bodies": 1, "expected_fits": []}),
                    no_script,
                ),
                (json!({}), invalid),
            ] {
                let request = CallToolRequestParams::new("build_parametric_model")
                    .with_arguments(args.as_object().unwrap().clone());
                let CallToolResponse::Complete(result) = harness
                    .server
                    .call_tool(request, harness.ctx())
                    .await
                    .unwrap()
                else {
                    panic!("se esperaba CallToolResponse::Complete");
                };
                assert_eq!(result.is_error, Some(true));
                let text = summary_text(&result);
                assert!(text.contains(expected), "{text}");
            }
            let _ = harness.running.cancel().await;

            let engine = FakeEngine::new(Scenario::ModelRejected);
            let notifier = Arc::new(RecordingNotifier::default());
            let result = handle_design_and_convert_p2s(
                design_params(),
                engine.discover(),
                notifier,
                pending(),
            )
            .await;
            let text = summary_text(&result);
            assert!(text.starts_with(rejected), "{text}");
        }
    }

    #[test]
    fn summaries_read_entirely_in_the_chosen_language() {
        let mut deliverable = ConversionDeliverable {
            job_id: "t-1".into(),
            manifest_json: "m.json".into(),
            project_3mf: "p.3mf".into(),
            sliced_gcode_3mf: "p.gcode.3mf".into(),
            preview_png: None,
            is_multicolor: true,
            summary: SliceSummary {
                estimated_seconds: 3660,
                total_weight_grams: 12.5,
                filament_changes: 4,
                filaments: vec![FilamentUsage {
                    filament_id: 1,
                    filament_type: "PLA".into(),
                    hex_color: "#4A6FA5".into(),
                    used_grams: 12.5,
                    used_meters: 4.2,
                }],
                warnings: vec!["w".into()],
                printer_model_id: "N7".into(),
                filament_maps: "1".into(),
            },
        };
        let report = ModelValidationReport {
            passed: false,
            object_count: 1,
            body_count: 3,
            object_names: vec!["a".into()],
            bounds_mm: None,
            fits_bed: true,
            snapshot_paths: Vec::new(),
            measures: Vec::new(),
            unlettered: 0,
            findings: vec!["f".into()],
            source_3mf: "p.cad.3mf".into(),
        };
        for (language, expected_validation, expected_deliverable) in [
            (
                Language::Es,
                "Validación CAD: FALLÓ | Objetos: 1 (a) | Cuerpos separados: 3 | Medidas: desconocidas | Cabe en cama 256 x 256 mm: sí
Archivo .3mf base: p.cad.3mf
Vistas PNG: ninguna
Hallazgos:
- f",
                "Entregables Bambu Lab P2S (multicolor):
- Trabajo (job_id): t-1
- Manifiesto: m.json
- Proyecto editable: p.3mf
- Listo para imprimir: p.gcode.3mf
- Vista previa PNG: no generada
- Tiempo estimado: 1h 01m 00s | Peso total: 12.50 g | Cambios de filamento: 4
  - Filamento #1 (PLA, #4A6FA5): 12.50 g (4.20 m), cárgalo en la ranura A1 del AMS
Advertencias:
- w",
            ),
            (
                Language::En,
                "CAD validation: FAILED | Objects: 1 (a) | Separate bodies: 3 | Size: unknown | Fits the 256 x 256 mm bed: yes
Base .3mf file: p.cad.3mf
PNG views: none
Findings:
- f",
                "Bambu Lab P2S files (multicolor):
- Job (job_id): t-1
- Manifest: m.json
- Editable project: p.3mf
- Ready to print: p.gcode.3mf
- PNG preview: not generated
- Estimated time: 1h 01m 00s | Total weight: 12.50 g | Filament changes: 4
  - Filament #1 (PLA, #4A6FA5): 12.50 g (4.20 m), load it in AMS slot A1
Warnings:
- w",
            ),
        ] {
            let _language = use_in_this_thread(language);
            assert_eq!(format_validation_summary(&report), expected_validation);
            assert_eq!(format_deliverable_summary(&deliverable), expected_deliverable);
        }

        deliverable.summary.estimated_seconds = 0;
        deliverable.summary.total_weight_grams = 0.0;
        deliverable.summary.filaments[0].used_grams = 0.0;
        deliverable.summary.filaments[0].used_meters = 0.0;
        let _language = use_in_this_thread(Language::Es);
        let text = format_deliverable_summary(&deliverable);
        for expected in [
            "Tiempo estimado: sin dato | Peso total: sin dato",
            "Filamento #1 (PLA, #4A6FA5): sin dato (sin dato)",
        ] {
            assert!(text.contains(expected), "{text}");
        }
    }

    #[test]
    fn environment_summary_reads_entirely_in_the_chosen_language() {
        let install_dir = PathBuf::from("carpeta-que-no-existe");
        for (language, status, tag, unasked, others) in [
            (
                Language::Es,
                "INCOMPLETO",
                "- [FALTA] ",
                "pregúntale cuántos AMS tiene",
                ["READY", "MISSING", "Step: "],
            ),
            (
                Language::En,
                "INCOMPLETE",
                "- [MISSING] ",
                "ask them how many AMS units they have",
                ["LISTO", "FALTA", "Paso: "],
            ),
        ] {
            let _language = use_in_this_thread(language);
            let config = PreflightConfig {
                target_install_dir: install_dir.clone(),
                selected_clients: Vec::new(),
            };
            let text = format_environment_summary(&EnvironmentCheckOutput {
                target_install_dir: install_dir.clone(),
                preflight: run_preflight(&WindowsSystemProbe::new(), &config),
                toolchain: None,
                toolchain_error: Some("x".into()),
                loadable_filaments: None,
                fits: FitRecord::default(),
                fits_error: None,
            });
            assert!(text.contains(unasked), "{text}");
            let first = text.lines().next().unwrap();
            assert!(first.ends_with(status), "{first}");
            assert!(text.contains(tag), "{text}");
            for other in others {
                assert!(!text.contains(other), "{text}");
            }
        }
    }

    fn fit_params() -> MakeFitTestParams {
        MakeFitTestParams {
            shape: FitShapeParam::Round,
            peg: false,
            diameter_mm: Some(22.0),
            width_mm: None,
            length_mm: None,
            depth_mm: 7.0,
            output_dir: output_dir(),
            job_name: " rodamiento ".into(),
            first_allowance_mm: 0.0,
            layer_height_mm: None,
            material: Some("PETG HF".into()),
            strength: StrengthParam::Strong,
        }
    }

    #[tokio::test]
    async fn a_fit_test_is_sliced_like_the_part_and_waits_for_its_answer() {
        let _language = use_in_this_thread(Language::En);
        let engine = FakeEngine::new(Scenario::Succeeds);
        let recorded = Mutex::new(Vec::new());
        let record = |test| {
            recorded.lock().unwrap().push(test);
            Ok(())
        };
        let quiet = || Arc::new(NoopNotifier);
        let done =
            handle_make_fit_test(fit_params(), engine.discover(), quiet(), pending(), record).await;
        assert_ne!(done.is_error, Some(true));
        let text = summary_text(&done);
        for part in [
            "hole for an object of Ø22 mm, in Bambu PETG HF, strong, 0.2 mm layers",
            "1: 0.00 mm, 2: 0.10 mm, 3: 0.20 mm, 4: 0.30 mm, 5: 0.40 mm",
            "save_fit_result and job_name 'rodamiento'",
        ] {
            assert!(text.contains(part), "{text}");
        }
        assert_eq!(
            *engine.filaments.lock().unwrap(),
            ["Bambu PETG HF @BBL P2S"]
        );
        assert_eq!(*engine.strengths.lock().unwrap(), [Strength::Strong]);
        let (size, bodies, fits, _) = engine.expected.lock().unwrap()[0].clone();
        assert_eq!((size.unwrap()[2], bodies, fits.len()), (6.0, Some(1), 5));
        let test = recorded.lock().unwrap().pop().unwrap();
        assert_eq!(test.job_name, "rodamiento");
        assert_eq!(test.conditions.layer_height_mm, 0.2);

        for fits in [
            FitRecord {
                tests: vec![test.clone()],
                ..FitRecord::default()
            },
            FitRecord {
                tests: vec![FitTest {
                    answered: true,
                    ..test
                }],
                ..FitRecord::default()
            },
        ] {
            let waits = !fits.tests[0].answered;
            let lines = fit_lines(&fits).join("\n");
            assert_eq!(lines.contains("- rodamiento: hole for"), waits, "{lines}");
        }
    }

    #[tokio::test]
    async fn a_peg_test_is_made_and_recorded_as_it_was_asked() {
        let _language = use_in_this_thread(Language::En);
        let engine = FakeEngine::new(Scenario::Succeeds);
        let params = MakeFitTestParams {
            peg: true,
            first_allowance_mm: 0.5,
            layer_height_mm: Some(0.12),
            ..fit_params()
        };
        let recorded = Mutex::new(None);
        let record = |test| {
            *recorded.lock().unwrap() = Some(test);
            Ok(())
        };
        let quiet = Arc::new(NoopNotifier);
        let done = handle_make_fit_test(params, engine.discover(), quiet, pending(), record).await;
        let text = summary_text(&done);
        for part in [
            "peg for a hole of Ø22 mm",
            "1: 0.50 mm",
            "5: 0.90 mm",
            "try the object on each peg",
        ] {
            assert!(text.contains(part), "{text}");
        }
        assert_eq!(*engine.layer_heights.lock().unwrap(), [Some(0.12)]);
        let (_, _, fits, _) = engine.expected.lock().unwrap()[0].clone();
        assert!(fits.iter().all(|fit| fit.peg));
        assert_eq!(fits[0].profile.diameter_mm, Some(21.5));
        let test = recorded.lock().unwrap().take().unwrap();
        assert!(test.conditions.peg);
        assert_eq!(test.conditions.layer_height_mm, 0.12);
        assert_eq!(test.allowances_mm, [0.5, 0.6, 0.7, 0.8, 0.9]);
    }

    #[tokio::test]
    async fn a_fit_test_that_was_not_delivered_is_not_recorded() {
        let never = |_| panic!("no se entregó nada");
        for scenario in [
            Scenario::ModelRejected,
            Scenario::BuildFails,
            Scenario::ConvertFails,
        ] {
            let engine = FakeEngine::new(scenario);
            let quiet = Arc::new(NoopNotifier);
            handle_make_fit_test(fit_params(), engine.discover(), quiet, pending(), never).await;
        }
        let wrong = MakeFitTestParams {
            diameter_mm: None,
            ..fit_params()
        };
        let engine = FakeEngine::new(Scenario::Succeeds);
        let quiet = Arc::new(NoopNotifier);
        let refused = handle_make_fit_test(wrong, engine.discover(), quiet, pending(), never).await;
        assert_eq!(refused.is_error, Some(true));
        assert_eq!(engine.builds.load(Ordering::SeqCst), 0);

        let _language = use_in_this_thread(Language::En);
        let quiet = Arc::new(NoopNotifier);
        let fails = |_| Err(fake_failure());
        let told =
            handle_make_fit_test(fit_params(), engine.discover(), quiet, pending(), fails).await;
        assert_ne!(told.is_error, Some(true), "la placa sirve igual");
        assert!(summary_text(&told).contains("could not be recorded"));
    }

    #[test]
    fn an_answer_says_how_to_use_the_allowance() {
        let _language = use_in_this_thread(Language::En);
        let params = SaveFitResultParams {
            job_name: " rodamiento ".into(),
            number: 3,
            feel: FitFeelParam::Press,
        };
        for (peg, how) in [
            (false, "add that allowance"),
            (true, "subtract that allowance"),
        ] {
            let result = handle_save_fit_result(&params, |name, number, feel| {
                assert_eq!((name, number, feel), ("rodamiento", 3, FitFeel::Press));
                Ok(KnownFit {
                    conditions: FitConditions {
                        object: Profile::round(22.0, 7.0),
                        peg,
                        material: "Bambu PLA Basic".into(),
                        layer_height_mm: 0.2,
                        strength: Strength::Normal,
                    },
                    allowance_mm: 0.2,
                    feel,
                })
            });
            let text = summary_text(&result);
            assert!(text.contains(how) && text.contains("0.2 mm"), "{text}");
        }
        let failed = handle_save_fit_result(&params, |_, _, _| Err(fake_failure()));
        assert_eq!(failed.is_error, Some(true));
    }

    fn write_views(dir: &Path, sizes: [usize; 4]) -> Vec<PathBuf> {
        ["p.png", "p.front.png", "p.right.png", "p.top.png"]
            .iter()
            .zip(sizes)
            .enumerate()
            .map(|(index, (name, size))| {
                let path = dir.join(name);
                fs::write(&path, vec![index as u8; size]).unwrap();
                path
            })
            .collect()
    }

    fn images(result: &CallToolResult) -> Vec<Vec<u8>> {
        let image = |block: &ContentBlock| match block {
            ContentBlock::Image(image) => {
                assert_eq!(image.mime_type, "image/png");
                Some(BASE64.decode(&image.data).unwrap())
            }
            _ => None,
        };
        result.content.iter().filter_map(image).collect()
    }

    fn all_text(result: &CallToolResult) -> String {
        let text = |block: &ContentBlock| match block {
            ContentBlock::Text(text) => Some(text.text.clone()),
            _ => None,
        };
        let texts: Vec<String> = result.content.iter().filter_map(text).collect();
        texts.join("\n")
    }

    #[tokio::test]
    async fn every_result_with_a_built_model_carries_its_views_as_images() {
        let dir = tempfile::tempdir().unwrap();
        let views = write_views(dir.path(), [10, 20, 30, 40]);
        let expected: Vec<Vec<u8>> = views.iter().map(|v| fs::read(v).unwrap()).collect();

        for (scenario, is_error) in [
            (Scenario::Succeeds, false),
            (Scenario::ModelRejected, false),
        ] {
            let engine = FakeEngine::with_views(scenario, views.clone());
            let result =
                handle_build_parametric_model(build_params(), engine.discover(), pending()).await;
            assert_eq!(result.is_error, Some(is_error));
            assert_eq!(images(&result), expected);
            assert_eq!(result.structured_content, None);
            assert!(all_text(&result).contains("\"body_count\": 1"));
        }

        for (scenario, is_error) in [
            (Scenario::Succeeds, false),
            (Scenario::ModelRejected, false),
            (Scenario::ConvertFails, true),
        ] {
            let engine = FakeEngine::with_views(scenario, views.clone());
            let notifier = Arc::new(RecordingNotifier::default());
            let result = handle_design_and_convert_p2s(
                design_params(),
                engine.discover(),
                notifier,
                pending(),
            )
            .await;
            assert_eq!(result.is_error, Some(is_error));
            assert_eq!(images(&result), expected);
            assert_eq!(result.structured_content, None);
            let passed = format!("\"passed\": {}", scenario != Scenario::ModelRejected);
            assert!(all_text(&result).contains(&passed));
        }
    }

    #[tokio::test]
    async fn a_second_call_on_the_same_job_is_refused_without_touching_it() {
        let _language = use_in_this_thread(Language::Es);
        let params = design_params();
        let running = JobLease::open(Path::new(&params.output_dir), &params.job_name).unwrap();
        let engine = FakeEngine::new(Scenario::Succeeds);
        let convert = ConvertToBambuP2sParams {
            output_dir: params.output_dir.clone(),
            ..convert_params(&["#4A6FA5"])
        };
        let build = BuildParametricModelParams {
            script_path: None,
            script_code: Some("pieza()".into()),
            output_dir: params.output_dir.clone(),
            ..build_params()
        };
        let notifier = Arc::new(RecordingNotifier::default());
        for result in [
            handle_design_and_convert_p2s(params, engine.discover(), notifier.clone(), pending())
                .await,
            handle_convert_to_bambu_p2s(convert, engine.discover(), notifier.clone(), pending())
                .await,
            handle_build_parametric_model(build, engine.discover(), pending()).await,
        ] {
            assert_eq!(result.is_error, Some(true));
            let text = summary_text(&result);
            assert!(text.contains("otro trabajo en curso"), "{text}");
        }
        assert_eq!(engine.builds.load(Ordering::SeqCst), 0);
        assert_eq!(engine.conversions.load(Ordering::SeqCst), 0);
        assert!(notifier.kinds().is_empty());
        drop(running);
    }

    /// Solo una pieza lista para imprimir protege su carpeta; un modelo a medias se corrige encima.
    #[tokio::test]
    async fn a_new_model_never_replaces_a_part_that_is_ready_to_print() {
        let _language = use_in_this_thread(Language::Es);
        let output = tempfile::tempdir().unwrap();
        let output_dir = output.path().display().to_string();
        let job = output.path().join("pieza");
        fs::create_dir_all(&job).unwrap();
        fs::create_dir(output.path().join("pieza-v2")).unwrap();
        fs::write(job.join("pieza.cad.3mf"), "modelo").unwrap();
        for (is_delivered, builds) in [(false, 2), (true, 0)] {
            if is_delivered {
                fs::write(job.join("manifest.json"), "{}").unwrap();
            }
            let engine = FakeEngine::new(Scenario::ConvertFails);
            let build = BuildParametricModelParams {
                output_dir: output_dir.clone(),
                ..build_params()
            };
            let design = DesignAndConvertP2sParams {
                output_dir: output_dir.clone(),
                ..design_params()
            };
            let quiet = Arc::new(NoopNotifier);
            for result in [
                handle_build_parametric_model(build, engine.discover(), pending()).await,
                handle_design_and_convert_p2s(design, engine.discover(), quiet, pending()).await,
            ] {
                let text = summary_text(&result);
                assert_eq!(text.contains("job_name 'pieza-v3'"), is_delivered, "{text}");
                assert!(
                    !is_delivered || text.contains("convert_to_bambu_p2s"),
                    "{text}"
                );
            }
            assert_eq!(engine.builds.load(Ordering::SeqCst), builds);
            assert_eq!(job.join("manifest.json").is_file(), is_delivered);
        }
    }

    #[tokio::test]
    async fn another_file_never_replaces_a_part_that_is_ready_to_print() {
        let _language = use_in_this_thread(Language::Es);
        let output = tempfile::tempdir().unwrap();
        let job = output.path().join("pieza");
        fs::create_dir(&job).unwrap();
        let [own, other] = [job.join("pieza.cad.3mf"), output.path().join("otra.3mf")];
        fs::write(&own, "modelo").unwrap();
        fs::write(&other, "otro").unwrap();
        fs::write(job.join("manifest.json"), "{}").unwrap();
        for (source, conversions) in [(&other, 0), (&own, 1)] {
            let engine = FakeEngine::new(Scenario::Succeeds);
            let params = ConvertToBambuP2sParams {
                source_3mf: source.display().to_string(),
                output_dir: output.path().display().to_string(),
                ..convert_params(&["#4A6FA5"])
            };
            let quiet = Arc::new(NoopNotifier);
            let result =
                handle_convert_to_bambu_p2s(params, engine.discover(), quiet, pending()).await;
            assert_eq!(engine.conversions.load(Ordering::SeqCst), conversions);
            let text = summary_text(&result);
            assert_eq!(
                text.contains("job_name 'pieza-v2'"),
                conversions == 0,
                "{text}"
            );
        }
    }

    async fn within_limit(call: impl Future<Output = CallToolResult>) -> CallToolResult {
        tokio::time::timeout(std::time::Duration::from_secs(20), call)
            .await
            .expect("cancelar no detuvo el trabajo")
    }

    #[tokio::test]
    async fn a_cancelled_call_saves_nothing_gives_no_notice_and_frees_the_folder() {
        let _language = use_in_this_thread(Language::Es);
        let output = output_dir();
        let notifier = Arc::new(RecordingNotifier::default());
        let reached = |calls: &Arc<AtomicUsize>| {
            let calls = calls.clone();
            async move {
                while calls.load(Ordering::SeqCst) == 0 {
                    tokio::task::yield_now().await;
                }
            }
        };

        for scenario in [Scenario::BuildHangs, Scenario::ConvertHangs] {
            let engine = FakeEngine::new(scenario);
            let step = match scenario {
                Scenario::BuildHangs => &engine.builds,
                _ => &engine.conversions,
            };
            let design = DesignAndConvertP2sParams {
                output_dir: output.clone(),
                ..design_params()
            };
            let designed = within_limit(handle_design_and_convert_p2s(
                design,
                engine.discover(),
                notifier.clone(),
                reached(step),
            ))
            .await;
            let other = if scenario == Scenario::BuildHangs {
                let build = BuildParametricModelParams {
                    output_dir: output.clone(),
                    ..build_params()
                };
                engine.builds.store(0, Ordering::SeqCst);
                within_limit(handle_build_parametric_model(
                    build,
                    engine.discover(),
                    reached(step),
                ))
                .await
            } else {
                let convert = ConvertToBambuP2sParams {
                    output_dir: output.clone(),
                    ..convert_params(&["#4A6FA5"])
                };
                engine.conversions.store(0, Ordering::SeqCst);
                let notifier = notifier.clone();
                within_limit(handle_convert_to_bambu_p2s(
                    convert,
                    engine.discover(),
                    notifier,
                    reached(step),
                ))
                .await
            };
            for (is_design, result) in [(true, designed), (false, other)] {
                assert_eq!(result.is_error, Some(true));
                let text = summary_text(&result);
                if is_design && scenario == Scenario::ConvertHangs {
                    let model = Path::new(&output).join("pieza.cad.3mf");
                    let goes_on = format!("convert_to_bambu_p2s y source_3mf {}.", model.display());
                    assert!(text.ends_with(&goes_on), "{text}");
                } else {
                    assert_eq!(text, "Trabajo cancelado. No se guardó nada.");
                }
            }
            assert!(!Path::new(&output).exists());
        }
        assert!(notifier.kinds().is_empty());
    }

    #[test]
    fn each_image_follows_the_name_of_its_view() {
        let dir = tempfile::tempdir().unwrap();
        let views = write_views(dir.path(), [1, 1, 1, 1]);
        let result = with_views(ok_result("resumen".into(), json!({"a": 1})), &views);
        let names: Vec<String> = result
            .content
            .windows(2)
            .filter(|pair| matches!(pair[1], ContentBlock::Image(_)))
            .map(|pair| match &pair[0] {
                ContentBlock::Text(text) => text.text.clone(),
                other => panic!("{other:?}"),
            })
            .collect();
        assert_eq!(names, ["p.png", "p.front.png", "p.right.png", "p.top.png"]);
    }

    #[test]
    fn views_that_do_not_fit_or_cannot_be_read_are_named_instead() {
        let _language = use_in_this_thread(Language::En);
        let dir = tempfile::tempdir().unwrap();
        let mut views = write_views(dir.path(), [10, MAX_VIEWS_BASE64, 30, 40]);
        fs::remove_file(&views[3]).unwrap();
        let result = with_views(ok_result("s".into(), json!({"a": 1})), &views);
        assert_eq!(images(&result), [vec![0; 10], vec![2; 30]]);
        let text = all_text(&result);
        let note = text
            .lines()
            .find(|l| l.starts_with("Views not attached"))
            .unwrap();
        for (index, view) in views.iter().enumerate() {
            let named = note.contains(&view.display().to_string());
            assert_eq!(named, index == 1 || index == 3, "{note}");
        }

        let unread = views.split_off(3);
        let result = with_views(ok_result("s".into(), json!({"a": 1})), &unread);
        assert!(images(&result).is_empty());
        assert_eq!(result.structured_content, Some(json!({"a": 1})));
        assert!(all_text(&result).contains("Views not attached"));
    }

    #[test]
    fn attached_views_never_pass_the_total_limit() {
        let dir = tempfile::tempdir().unwrap();
        let third = MAX_VIEWS_BASE64 / 4 * 3 / 3;
        let views = write_views(dir.path(), [third; 4]);
        let result = with_views(ok_result("s".into(), json!({})), &views);
        assert_eq!(images(&result).len(), 3);
    }
}

use crate::cad_cli::{CAD_FIRST_USE_TIMEOUT, CAD_TIMEOUT, cad_failed, run_cad, run_cad_with};
use crate::cad_server::CadServerSession;
use crate::cad_watch::{CadWatch, PartBuilder, not_watched};
use crate::callouts::{View, part_measures, view_lines};
use crate::dfm;
use crate::expected::{expected_geometry_findings, validate_expected_geometry};
use crate::fits::fit_findings;
use crate::job::{JobLease, absolute, is_same_file};
use crate::manifest::relative_name;
use crate::measure::{Feature, measure_part};
use crate::mesh::count_bodies;
use crate::overlap::{find_overlap, triangles};
use crate::placement::read_color_zones;
use crate::pockets::sealed_pockets;
use crate::profiles::format_dim;
use crate::progress::{self, Step};
use crate::threemf::io_err;
use crate::validation::{ModelVerdict, owns_script, sha256_of};
use crate::{
    CoreError, ErrorCode, ModelBuildRequest, ModelValidationReport, PrinterSpec, ToolchainPaths, tr,
};
use quick_xml::events::Event;
use quick_xml::{Reader, XmlVersion};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::SystemTime;
use uuid::Uuid;
use zip::ZipArchive;

const IDENTITY_TRANSFORM: [f64; 12] = [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GeometryInspection {
    pub object_count: usize,
    pub object_names: Vec<String>,
    /// Cuerpos separados, sin contar cavidades internas.
    pub body_count: usize,
    pub bounds_mm: Option<[f64; 3]>,
    pub fits_bed: bool,
    pub vertex_count: usize,
    pub triangle_count: usize,
    pub has_closed_mesh: bool,
    pub findings: Vec<String>,
}

#[derive(Debug, Default)]
struct MeshData {
    vertices: Vec<[f64; 3]>,
    triangles: Vec<[usize; 3]>,
    body_count: usize,
}

#[derive(Debug)]
struct ComponentRef {
    object_id: String,
    path: Option<String>,
    transform: [f64; 12],
}

#[derive(Debug)]
struct ModelObject {
    id: String,
    name: Option<String>,
    mesh: Option<MeshData>,
    components: Vec<ComponentRef>,
}

#[derive(Debug)]
struct BuildItem {
    object_id: String,
    transform: [f64; 12],
}

#[derive(Debug)]
struct ParsedModel {
    unit_scale_mm: f64,
    objects: HashMap<String, ModelObject>,
    object_order: Vec<String>,
    build_items: Vec<BuildItem>,
}

struct GeometryAccum {
    min: [f64; 3],
    max: [f64; 3],
    body_count: usize,
    vertex_count: usize,
    triangle_count: usize,
    has_closed_mesh: bool,
    saw_mesh: bool,
    findings: Vec<String>,
}

impl GeometryAccum {
    fn add(&mut self, obj: &ModelObject, mesh: &MeshData, transform: &[f64; 12], scale: f64) {
        self.saw_mesh = true;
        self.vertex_count += mesh.vertices.len();
        self.triangle_count += mesh.triangles.len();
        self.body_count += mesh.body_count;
        if mesh.vertices.len() < 4 || mesh.triangles.len() < 4 {
            self.has_closed_mesh = false;
            self.findings.push(tr!(
                es: "Malla incompleta o no cerrada en objeto '{}' ({} vértices, {} triángulos).",
                en: "Incomplete or open mesh in object '{}' ({} vertices, {} triangles).",
                obj.id,
                mesh.vertices.len(),
                mesh.triangles.len(),
            ));
        }
        for vertex in &mesh.vertices {
            let p = apply_transform(transform, *vertex).map(|value| value * scale);
            for (axis, value) in p.into_iter().enumerate() {
                self.min[axis] = self.min[axis].min(value);
                self.max[axis] = self.max[axis].max(value);
            }
        }
    }
}

impl Default for GeometryAccum {
    fn default() -> Self {
        Self {
            min: [f64::INFINITY; 3],
            max: [f64::NEG_INFINITY; 3],
            body_count: 0,
            vertex_count: 0,
            triangle_count: 0,
            has_closed_mesh: true,
            saw_mesh: false,
            findings: Vec::new(),
        }
    }
}

pub async fn build_and_validate_script(
    toolchain: &ToolchainPaths,
    req: &ModelBuildRequest,
) -> Result<ModelValidationReport, CoreError> {
    let mut job = JobLease::open(&req.output_dir, &req.job_name)?;
    let report = build_in_job(toolchain, &mut job, req).await?;
    job.publish().await?;
    Ok(report)
}

/// Deja la pieza preparada en `job`, sin entregarla.
pub(crate) async fn build_in_job(
    toolchain: &ToolchainPaths,
    job: &mut JobLease,
    req: &ModelBuildRequest,
) -> Result<ModelValidationReport, CoreError> {
    validate_expected_geometry(
        req.expected_size_mm,
        req.expected_bodies,
        &req.expected_fits,
        &req.expected_distances,
    )?;
    let script = absolute(&req.script_path)?;
    if !script.is_file() {
        return Err(CoreError::new(
            ErrorCode::InvalidInput,
            tr!(
                es: "No existe el script CAD en {}",
                en: "The CAD script does not exist at {}",
                script.display(),
            ),
            tr!(
                es: "Verifica la ruta de script_path antes de ejecutar.",
                en: "Check the path in script_path before running.",
            ),
        ));
    }
    if !toolchain.cad_exe.is_file() {
        return Err(CoreError::new(
            ErrorCode::ToolNotFound,
            tr!(
                es: "No existe cad en {}",
                en: "cad does not exist at {}",
                toolchain.cad_exe.display(),
            ),
            tr!(
                es: "Ejecuta 'cad2bambu setup' para instalar cad.",
                en: "Run 'cad2bambu setup' to install cad.",
            ),
        ));
    }

    let server = CadServerSession::open(toolchain).await?;
    let built = build_with_server(toolchain, job, &script, req, server.watch()).await;
    match (built, server.close().await) {
        (Ok(report), Ok(())) => Ok(report),
        (Ok(mut report), Err(e)) => {
            report.findings.push(e.to_string());
            Ok(report)
        }
        (Err(e), Ok(())) => Err(e),
        (Err(mut e), Err(closing)) => {
            e.message
                .push_str(&tr!(es: " Además: {}", en: " Also: {}", closing.message));
            Err(e)
        }
    }
}

/// Las caras planas de la malla recortan los agujeros. Con la finura que `cad` elige por su cuenta, un
/// alojamiento de 22,2 mm queda en 22,09; con esta, en 22,18. Con 0,01 una esfera grande tarda el doble en
/// revisarse y se gana una centésima.
const MESH_TOLERANCE_MM: &str = "0.02";

async fn build_with_server(
    toolchain: &ToolchainPaths,
    job: &mut JobLease,
    script: &Path,
    req: &ModelBuildRequest,
    watch: &CadWatch,
) -> Result<ModelValidationReport, CoreError> {
    job.clean_leftovers()?;
    let layout = &job.layout().clone();
    let stage = job.start()?;
    let printer = &req.printer;
    let run_dir = stage.run_dir();
    let staged_3mf = stage.staged(&layout.cad_3mf);
    let source_arg = staged_3mf.to_string_lossy().into_owned();

    progress::enter(Step::Building);
    let run_start = stage.time_mark()?;
    let run = run_cad_with(
        toolchain,
        &["run", &script.to_string_lossy()],
        &run_dir,
        CAD_FIRST_USE_TIMEOUT,
        watch.env()?,
    )
    .await?;
    let watched = watch.read()?;
    watched.verdict()?;
    if !run.success() {
        return Err(cad_failed(
            "cad run",
            &run,
            &tr!(
                es: "Revisa la sintaxis build123d del script.",
                en: "Check the build123d syntax of the script.",
            ),
        ));
    }

    let models = parse_cad_models(&run.stdout);
    // Sin él no hay geometría exacta que medir, solo una malla.
    let mut model_id = None;
    if models.is_empty() {
        let printed = run
            .stdout
            .lines()
            .rev()
            .map(str::trim)
            .find(|line| !line.is_empty())
            .filter(|line| line.to_ascii_lowercase().ends_with(".3mf"))
            .map(|line| run_dir.join(line));
        // Un script puede escribir en la carpeta donde corre o, si la conoce, en la del trabajo.
        let expected = run_dir.join(relative_name(&layout.project_3mf));
        let exported = printed
            .iter()
            .chain([&expected, &layout.project_3mf])
            .find(|path| is_written_since(path, run_start))
            .ok_or_else(|| no_model(printed.as_deref()))?;
        watched.require(PartBuilder::Script)?;
        fs::copy(exported, &staged_3mf).map_err(io_err)?;
    } else {
        let model = pick_model(&models, &layout.job_name)?;
        match model.origin {
            ModelOrigin::Built => watched.require(PartBuilder::Worker)?,
            ModelOrigin::HandedOver => watched.require(PartBuilder::Script)?,
            ModelOrigin::Reused => {
                return Err(not_watched(&tr!(
                    es: "cad entregó un resultado guardado de una corrida anterior.",
                    en: "cad delivered a result saved from an earlier run.",
                )));
            }
        }
        let export = run_cad(
            toolchain,
            &[
                "model",
                "export",
                &model.id,
                &source_arg,
                "--tolerance",
                MESH_TOLERANCE_MM,
            ],
            &run_dir,
            CAD_TIMEOUT,
        )
        .await?;
        if !export.success() || !staged_3mf.is_file() {
            return Err(cad_failed(
                &tr!(
                    es: "cad model export del modelo '{}'",
                    en: "cad model export of the model '{}'",
                    model.name,
                ),
                &export,
                &tr!(
                    es: "Verifica que el @model devuelva un sólido exportable a 3MF.",
                    en: "Check that the @model returns a solid that can be exported to 3MF.",
                ),
            ));
        }
        model_id = Some(model.id.clone());
    }

    let build_volume = [
        printer.bed_width_mm,
        printer.bed_depth_mm,
        printer.bed_height_mm,
    ]
    .map(format_dim)
    .join("x");
    let nozzle = format_dim(printer.nozzle_mm);
    let dfm_args = [
        "threemf",
        "dfm",
        &source_arg,
        "--process",
        "printing",
        "--technology",
        "fdm",
        "--build-volume",
        &build_volume,
        "--nozzle",
        &nozzle,
        "--json",
    ];
    progress::enter(Step::Checking);
    let geom = inspect_3mf_geometry(&staged_3mf, printer)?;
    let meshes = read_placed_meshes(&staged_3mf)?;
    let view = |camera, measures, target: PathBuf| {
        let target = stage.staged(&target);
        snapshot(toolchain, &run_dir, &source_arg, camera, measures, target)
    };
    // La malla no dice qué es un agujero: se miden en el modelo del que sale, y las vistas llevan sus
    // medidas.
    let measured_views = async {
        let measured = match &model_id {
            Some(id) => Some(measure_part(toolchain, id, watch.path()).await),
            None => None,
        };
        let features = measured.as_ref().and_then(|found| found.as_ref().ok());
        let features = features.map(Vec::as_slice).unwrap_or_default();
        let marked = part_measures(features);
        let [low, high] = corners(&meshes);
        let [front, right, top] = [View::Front, View::Right, View::Top].map(|side| {
            let lines = view_lines(side, low, high, &marked.measures, features);
            let camera = side.camera();
            let file = watch.path().join(format!("{camera}.json"));
            async {
                let (lines, file) = (lines, file);
                fs::write(&file, lines.to_string()).map_err(io_err)?;
                view(camera, Some(file), layout.view_png(camera)).await
            }
        });
        tokio::try_join!(front, right, top)?;
        Ok((measured, marked))
    };
    let (dfm, (measured, marked), ()) = tokio::try_join!(
        run_cad(toolchain, &dfm_args, &run_dir, CAD_FIRST_USE_TIMEOUT),
        measured_views,
        view("iso", None, layout.preview_png.clone()),
    )?;
    let features: Option<&[Feature]> = measured
        .as_ref()
        .and_then(|measured| measured.as_deref().ok());
    let sealed = sealed_pockets(&req.expected_fits, features.unwrap_or_default());
    let design = dfm::Design {
        zones: read_color_zones(&staged_3mf)?,
        has_expected_bodies: req.expected_bodies == Some(geom.body_count),
        body_count: Some(geom.body_count),
        overlap: find_overlap(&meshes),
        triangles: triangles(&meshes),
        pockets: sealed.pockets.clone(),
    };
    let (dfm_passed, dfm_findings) = dfm::read_report(&dfm, &design)?;
    let mut findings = geom.findings;
    findings.extend(dfm_findings);
    if let Some(Err(e)) = &measured {
        findings.push(tr!(
            es: "No se pudieron medir los agujeros de la pieza, y las vistas van sin sus letras: {}",
            en: "The holes of the part could not be measured, and the views have no letters for them: {}",
            e.message,
        ));
    }
    let mut missing = expected_geometry_findings(
        req.expected_size_mm,
        req.expected_bodies,
        geom.bounds_mm,
        geom.body_count,
    );
    missing.extend(fit_findings(
        &req.expected_fits,
        &req.expected_distances,
        features,
    ));
    missing.extend(sealed.impossible);
    let passed = geom.fits_bed
        && geom.has_closed_mesh
        && geom.object_count > 0
        && dfm_passed
        && missing.is_empty();
    findings.splice(0..0, missing);

    stage.retire_previous_model(layout, script);
    // La huella va solo con un script que cad2bambu guardó: con ella sabrá si puede reemplazarlo.
    let is_our_script = script.starts_with(&run_dir)
        || (is_same_file(script, &layout.script_py) && owns_script(layout));
    let script_sha256 = is_our_script
        .then(|| sha256_of(script))
        .transpose()
        .map_err(io_err)?;
    ModelVerdict::new(&staged_3mf, passed, &findings, script_sha256)?
        .with_fits(!req.expected_fits.is_empty(), sealed.pockets)
        .save(&stage.staged(&layout.validation_json))?;
    stage.adopt_run_files(layout)?;

    Ok(ModelValidationReport {
        passed,
        object_count: geom.object_count,
        object_names: geom.object_names,
        body_count: geom.body_count,
        bounds_mm: geom.bounds_mm,
        fits_bed: geom.fits_bed,
        snapshot_paths: [layout.preview_png.clone()]
            .into_iter()
            .chain(layout.extra_views())
            .collect(),
        measures: marked.measures,
        unlettered: marked.unlettered,
        findings,
        source_3mf: layout.cad_3mf.clone(),
    })
}

/// Con los 1600 x 1200 que `cad` usa por omisión, las cuatro vistas de una pieza detallada llegan a
/// 1 MB al enviarlas a la IA.
const VIEW_SIZE: [&str; 2] = ["1200", "900"];

async fn snapshot(
    toolchain: &ToolchainPaths,
    cwd: &Path,
    source: &str,
    camera: &str,
    measures: Option<PathBuf>,
    target: PathBuf,
) -> Result<(), CoreError> {
    let target_arg = target.to_string_lossy();
    let measures = measures.map(|file| file.to_string_lossy().into_owned());
    let [width, height] = VIEW_SIZE;
    let mut args = vec!["threemf", "snapshot", source, &target_arg];
    args.extend(["--camera", camera, "--width", width, "--height", height]);
    if let Some(file) = &measures {
        args.extend(["--measurements", file]);
    }
    let out = run_cad(toolchain, &args, cwd, CAD_TIMEOUT).await?;
    if out.success() && target.is_file() {
        return Ok(());
    }
    Err(cad_failed(
        &tr!(
            es: "cad threemf snapshot (vista {camera})",
            en: "cad threemf snapshot ({camera} view)",
        ),
        &out,
        &tr!(
            es: "Verifica que el .3mf sea válido y que el motor gráfico de cad esté disponible.",
            en: "Check that the .3mf is valid and that the cad graphics engine is available.",
        ),
    ))
}

/// Las dos esquinas de la caja que encierra la pieza.
fn corners(meshes: &[PlacedMesh]) -> [[f64; 3]; 2] {
    let first = meshes.iter().find_map(|mesh| mesh.vertices.first());
    let mut corners = [first.copied().unwrap_or_default(); 2];
    for vertex in meshes.iter().flat_map(|mesh| &mesh.vertices) {
        for (axis, value) in vertex.iter().enumerate() {
            corners[0][axis] = corners[0][axis].min(*value);
            corners[1][axis] = corners[1][axis].max(*value);
        }
    }
    corners
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct CadModel {
    name: String,
    id: String,
    origin: ModelOrigin,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ModelOrigin {
    /// Su cuerpo se ejecutó en esta corrida.
    Built,
    /// `cad` lo tomó, entero o en parte, de una corrida anterior.
    Reused,
    /// Lo construyó el propio script y se lo pasó a `cad`.
    HandedOver,
}

/// `cad run` imprime por modelo una cabecera sin sangría (`built caja.py::caja cold in 1.53s: …`,
/// `took …` o `nombre: handed over (…)`) y debajo, con sangría, su `id:` y su enlace `view:`.
fn parse_cad_models(stdout: &str) -> Vec<CadModel> {
    let mut models: Vec<CadModel> = Vec::new();
    let mut heading: Option<(String, ModelOrigin)> = None;
    for line in stdout.lines() {
        if let Some(id) = line.strip_prefix("  id: ").map(str::trim) {
            if Uuid::parse_str(id).is_ok()
                && let Some((name, origin)) = heading.take()
            {
                models.retain(|model| model.id != id);
                models.push(CadModel {
                    name,
                    id: id.to_string(),
                    origin,
                });
            }
        } else if !line.starts_with(char::is_whitespace) && !line.is_empty() {
            heading = heading_model(line);
        }
    }
    models
}

fn heading_model(line: &str) -> Option<(String, ModelOrigin)> {
    if let Some((name, _)) = line.split_once(": handed over (") {
        return Some((name.to_string(), ModelOrigin::HandedOver));
    }
    let (_, rest) = line.split_once("::")?;
    // El nombre puede llevar espacios: termina en el " in 1.53s:" de la duración.
    let end = rest.match_indices(" in ").find_map(|(at, sep)| {
        let (seconds, _) = rest[at + sep.len()..].split_once("s:")?;
        seconds.parse::<f64>().ok().map(|_| at)
    })?;
    let (name, outcome) = rest.split_at(end);
    let name = name
        .strip_suffix(" cold")
        .or_else(|| name.strip_suffix(" warm"))
        .unwrap_or(name);
    let origin = if line.starts_with("built ") && !outcome.contains(" replayed") {
        ModelOrigin::Built
    } else {
        ModelOrigin::Reused
    };
    Some((name.to_string(), origin))
}

fn pick_model<'a>(models: &'a [CadModel], job_name: &str) -> Result<&'a CadModel, CoreError> {
    if let [only] = models {
        return Ok(only);
    }
    let mut named = models.iter().filter(|model| model.name == job_name);
    if let (Some(model), None) = (named.next(), named.next()) {
        return Ok(model);
    }
    let names: Vec<&str> = models.iter().map(|model| model.name.as_str()).collect();
    Err(CoreError::new(
        ErrorCode::InvalidInput,
        tr!(
            es: "El script construye varios modelos y no se sabe cuál entregar para el trabajo '{job_name}'. Disponibles: {}.",
            en: "The script builds several models and it is not clear which one to deliver for the job '{job_name}'. Available: {}.",
            names.join(", "),
        ),
        tr!(
            es: "Usa como job_name el nombre de uno de esos modelos o deja un solo @model en el script.",
            en: "Use the name of one of those models as job_name, or leave a single @model in the script.",
        ),
    ))
}

/// Una copia puede conservar la fecha de modificación del original, pero no la de creación.
fn is_written_since(path: &Path, start: SystemTime) -> bool {
    fs::metadata(path).is_ok_and(|file| {
        file.is_file()
            && [file.created(), file.modified()]
                .into_iter()
                .flatten()
                .any(|time| time >= start)
    })
}

/// `printed` es el .3mf que anunció el script, si anunció alguno.
fn no_model(printed: Option<&Path>) -> CoreError {
    if let Some(stale) = printed.filter(|path| path.is_file()) {
        return CoreError::new(
            ErrorCode::ValidationFailed,
            tr!(
                es: "El script anunció {}, pero ese archivo es de antes de esta corrida.",
                en: "The script announced {}, but that file is from before this run.",
                stale.display(),
            ),
            tr!(
                es: "Haz que el script exporte la pieza cada vez que corre, o declara una función con @model que la devuelva.",
                en: "Make the script export the part every time it runs, or declare a function with @model that returns it.",
            ),
        );
    }
    CoreError::new(
        ErrorCode::ValidationFailed,
        tr!(
            es: "El script terminó sin construir ningún modelo.",
            en: "The script finished without building any model.",
        ),
        tr!(
            es: "Declara una función con @model que devuelva la pieza y llámala al final del script.",
            en: "Declare a function with @model that returns the part, and call it at the end of the script.",
        ),
    )
}

const ROOT_MODEL_PATH: &str = "3D/3dmodel.model";

fn read_models(threemf_path: &Path) -> Result<HashMap<String, ParsedModel>, CoreError> {
    let file = fs::File::open(threemf_path).map_err(|e| {
        CoreError::new(
            ErrorCode::IoError,
            tr!(
                es: "No se pudo abrir el archivo 3MF {}: {e}",
                en: "Could not open the 3MF file {}: {e}",
                threemf_path.display(),
            ),
            tr!(
                es: "Verifica que el archivo .3mf exista y sea legible.",
                en: "Check that the .3mf file exists and can be read.",
            ),
        )
    })?;
    let mut archive = ZipArchive::new(file).map_err(|e| {
        CoreError::new(
            ErrorCode::ArchiveError,
            tr!(
                es: "Archivo 3MF corrupto o ZIP inválido en {}: {e}",
                en: "Damaged 3MF file or invalid ZIP at {}: {e}",
                threemf_path.display(),
            ),
            tr!(
                es: "Vuelve a exportar el .3mf desde el script CAD.",
                en: "Export the .3mf from the CAD script again.",
            ),
        )
    })?;

    let unreadable = |entry: &str, e: zip::result::ZipError| {
        CoreError::new(
            ErrorCode::ArchiveError,
            tr!(
                es: "Error al leer {entry} en 3MF: {e}",
                en: "Could not read {entry} in the 3MF: {e}",
            ),
            tr!(
                es: "El archivo está dañado o protegido: vuelve a exportarlo o a descargarlo.",
                en: "The file is damaged or protected: export it or download it again.",
            ),
        )
    };
    let mut models: HashMap<String, ParsedModel> = HashMap::new();
    for index in 0..archive.len() {
        let position = format!("#{}", index + 1);
        let mut entry = archive
            .by_index(index)
            .map_err(|e| unreadable(&position, e))?;
        let name = entry
            .name()
            .map_err(|e| unreadable(&position, e))?
            .into_owned();
        let normalized = normalize_zip_path(&name);
        if normalized.ends_with(".model") {
            let mut xml = String::new();
            entry.read_to_string(&mut xml).map_err(|e| {
                CoreError::new(
                    ErrorCode::ArchiveError,
                    tr!(
                        es: "No se pudo decodificar XML de {name}: {e}",
                        en: "Could not decode the XML of {name}: {e}",
                    ),
                    tr!(
                        es: "Asegúrate de que el modelo 3MF esté en UTF-8 válido.",
                        en: "Make sure the 3MF model is valid UTF-8.",
                    ),
                )
            })?;
            let parsed = parse_model_xml(&xml, &normalized)?;
            models.insert(normalized, parsed);
        }
    }
    Ok(models)
}

fn root_model(models: &HashMap<String, ParsedModel>) -> Result<&ParsedModel, CoreError> {
    models.get(ROOT_MODEL_PATH).ok_or_else(|| {
        CoreError::new(
            ErrorCode::ArchiveError,
            tr!(
                es: "El archivo .3mf no contiene 3D/3dmodel.model.",
                en: "The .3mf file does not contain 3D/3dmodel.model.",
            ),
            tr!(
                es: "Exporta un archivo 3MF válido conforme a la especificación 3MF.",
                en: "Export a valid 3MF file that follows the 3MF specification.",
            ),
        )
    })
}

pub fn inspect_3mf_geometry(
    threemf_path: &Path,
    spec: &PrinterSpec,
) -> Result<GeometryInspection, CoreError> {
    let models = read_models(threemf_path)?;
    let root = root_model(&models)?;

    let mut object_count = 0usize;
    let mut object_names = Vec::new();
    let mut accum = GeometryAccum::default();

    let top_items: Vec<BuildItem> = if !root.build_items.is_empty() {
        root.build_items
            .iter()
            .map(|b| BuildItem {
                object_id: b.object_id.clone(),
                transform: b.transform,
            })
            .collect()
    } else {
        root.object_order
            .iter()
            .filter_map(|id| {
                let obj = root.objects.get(id)?;
                if obj.mesh.is_some() || !obj.components.is_empty() {
                    Some(BuildItem {
                        object_id: id.clone(),
                        transform: IDENTITY_TRANSFORM,
                    })
                } else {
                    None
                }
            })
            .collect()
    };

    for item in &top_items {
        traverse_object(
            &models,
            ROOT_MODEL_PATH,
            &item.object_id,
            item.transform,
            &mut HashSet::new(),
            &mut |obj, mesh, transform, scale| accum.add(obj, mesh, transform, scale),
        )?;
        if let Some(obj) = root.objects.get(&item.object_id)
            && (obj.mesh.is_some() || !obj.components.is_empty())
        {
            object_count += 1;
            object_names.push(
                obj.name
                    .clone()
                    .unwrap_or_else(|| format!("object_{}", obj.id)),
            );
        }
    }

    if object_count == 0 {
        accum.findings.push(tr!(
            es: "El 3MF no contiene objetos con malla o componentes.",
            en: "The 3MF has no objects with a mesh or components.",
        ));
    }
    if !accum.saw_mesh || accum.vertex_count == 0 {
        accum.has_closed_mesh = false;
        accum.findings.push(tr!(
            es: "El 3MF no contiene vértices de malla válidos.",
            en: "The 3MF has no valid mesh vertices.",
        ));
    }

    let bounds_mm = if accum.vertex_count > 0 {
        Some([
            (accum.max[0] - accum.min[0]).max(0.0),
            (accum.max[1] - accum.min[1]).max(0.0),
            (accum.max[2] - accum.min[2]).max(0.0),
        ])
    } else {
        None
    };

    let fits_bed = if let Some([dx, dy, dz]) = bounds_mm {
        let fits = dx <= spec.bed_width_mm && dy <= spec.bed_depth_mm && dz <= spec.bed_height_mm;
        if !fits {
            accum.findings.push(tr!(
                es: "El modelo ({dx:.2} x {dy:.2} x {dz:.2} mm) excede el volumen de impresión de {} ({} x {} x {} mm).",
                en: "The model ({dx:.2} x {dy:.2} x {dz:.2} mm) exceeds the build volume of the {} ({} x {} x {} mm).",
                spec.model_name,
                spec.bed_width_mm,
                spec.bed_depth_mm,
                spec.bed_height_mm,
            ));
        }
        fits
    } else {
        false
    };

    Ok(GeometryInspection {
        object_count,
        object_names,
        body_count: accum.body_count,
        bounds_mm,
        fits_bed,
        vertex_count: accum.vertex_count,
        triangle_count: accum.triangle_count,
        has_closed_mesh: accum.has_closed_mesh,
        findings: accum.findings,
    })
}

/// Malla con sus vértices en milímetros.
#[derive(Default)]
pub(crate) struct PlacedMesh {
    pub vertices: Vec<[f64; 3]>,
    pub triangles: Vec<[usize; 3]>,
}

impl PlacedMesh {
    pub fn moved(&self, transform: &[f64; 12]) -> Self {
        let [a, b, c, d, e, f, g, h, i, ..] = *transform;
        let mirrored = a * (e * i - f * h) - b * (d * i - f * g) + c * (d * h - e * g) < 0.0;
        Self {
            vertices: self
                .vertices
                .iter()
                .map(|vertex| apply_transform(transform, *vertex))
                .collect(),
            triangles: self
                .triangles
                .iter()
                .map(|&[a, b, c]| if mirrored { [a, c, b] } else { [a, b, c] })
                .collect(),
        }
    }
}

/// `<item>` de un 3MF: `transform` lleva sus mallas del objeto a la cama, en milímetros. Cada malla va
/// con el número del `<object>` que la contiene.
pub(crate) struct PlacedItem {
    pub name: String,
    pub transform: [f64; 12],
    pub meshes: Vec<(String, PlacedMesh)>,
}

pub(crate) fn read_placed_items(threemf_path: &Path) -> Result<Vec<PlacedItem>, CoreError> {
    let models = read_models(threemf_path)?;
    let root = root_model(&models)?;
    let items = root.build_items.iter().map(|item| {
        let mut meshes = Vec::new();
        traverse_object(
            &models,
            ROOT_MODEL_PATH,
            &item.object_id,
            IDENTITY_TRANSFORM,
            &mut HashSet::new(),
            &mut |obj, mesh, transform, scale| {
                let raw = PlacedMesh {
                    vertices: mesh.vertices.clone(),
                    triangles: mesh.triangles.clone(),
                };
                meshes.push((
                    obj.id.clone(),
                    raw.moved(&transform.map(|value| value * scale)),
                ));
            },
        )?;
        let mut transform = item.transform;
        for offset in &mut transform[9..] {
            *offset *= root.unit_scale_mm;
        }
        let name = root
            .objects
            .get(&item.object_id)
            .and_then(|obj| obj.name.clone());
        Ok(PlacedItem {
            name: name.unwrap_or_else(|| format!("object_{}", item.object_id)),
            transform,
            meshes,
        })
    });
    items.collect()
}

/// Todas las mallas, cada una donde la pone el script.
fn read_placed_meshes(threemf_path: &Path) -> Result<Vec<PlacedMesh>, CoreError> {
    let items = read_placed_items(threemf_path)?;
    let meshes = items.iter().flat_map(|item| {
        let placed = item.meshes.iter();
        placed.map(|(_, mesh)| mesh.moved(&item.transform))
    });
    Ok(meshes.collect())
}

/// Recibe cada malla con su transformación y la escala de su modelo.
type MeshVisitor<'a> = dyn FnMut(&ModelObject, &MeshData, &[f64; 12], f64) + 'a;

fn traverse_object(
    models: &HashMap<String, ParsedModel>,
    model_path: &str,
    object_id: &str,
    transform: [f64; 12],
    ancestors: &mut HashSet<(String, String)>,
    visit: &mut MeshVisitor<'_>,
) -> Result<(), CoreError> {
    let key = (model_path.to_string(), object_id.to_string());
    if !ancestors.insert(key.clone()) {
        return Err(broken_reference(&tr!(
            es: "el objeto {object_id} de {model_path} se contiene a sí mismo",
            en: "the object {object_id} in {model_path} contains itself",
        )));
    }

    let model = models.get(model_path).ok_or_else(|| {
        broken_reference(&tr!(
            es: "usa la parte {model_path}, que no está en el archivo",
            en: "it uses the part {model_path}, which is not in the file",
        ))
    })?;
    let obj = model.objects.get(object_id).ok_or_else(|| {
        broken_reference(&tr!(
            es: "usa el objeto {object_id}, que no está en {model_path}",
            en: "it uses the object {object_id}, which is not in {model_path}",
        ))
    })?;
    if let Some(ref mesh) = obj.mesh {
        visit(obj, mesh, &transform, model.unit_scale_mm);
    }
    for comp in &obj.components {
        let target_path = comp
            .path
            .as_deref()
            .map(normalize_zip_path)
            .unwrap_or_else(|| model_path.to_string());
        let composed = compose_transform(&comp.transform, &transform);
        traverse_object(
            models,
            &target_path,
            &comp.object_id,
            composed,
            ancestors,
            visit,
        )?;
    }

    ancestors.remove(&key);
    Ok(())
}

fn broken_reference(problem: &str) -> CoreError {
    CoreError::new(
        ErrorCode::ArchiveError,
        tr!(
            es: "El .3mf está incompleto: {problem}. Faltaría una parte de la pieza.",
            en: "The .3mf is incomplete: {problem}. A piece of the part would be missing.",
        ),
        tr!(
            es: "Vuelve a exportar el modelo desde el programa donde se hizo.",
            en: "Export the model again from the program where it was made.",
        ),
    )
}

fn parse_model_xml(xml: &str, path: &str) -> Result<ParsedModel, CoreError> {
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(true);

    let mut unit_scale_mm = 1.0_f64;
    let mut objects = HashMap::new();
    let mut object_order = Vec::new();
    let mut build_items = Vec::new();

    let mut current_obj: Option<ModelObject> = None;
    let mut current_mesh: Option<MeshData> = None;
    let mut buf = Vec::new();

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(ref e)) => {
                let qname = e.name();
                let local = local_name(qname.as_ref());
                match local {
                    "model" => {
                        if let Some(unit) = attr_value(e, "unit")? {
                            unit_scale_mm = unit_to_mm(&unit, path)?;
                        }
                    }
                    "object" => {
                        let id = attr_value(e, "id")?.unwrap_or_default();
                        let name = attr_value(e, "name")?.filter(|s| !s.is_empty());
                        current_obj = Some(ModelObject {
                            id,
                            name,
                            mesh: None,
                            components: Vec::new(),
                        });
                    }
                    "mesh" => {
                        if current_obj.is_some() {
                            current_mesh = Some(MeshData::default());
                        }
                    }
                    "vertex" => {
                        if let Some(ref mut mesh) = current_mesh {
                            mesh.vertices.push(parse_vertex(e, path)?);
                        }
                    }
                    "triangle" => {
                        if let Some(ref mut mesh) = current_mesh {
                            mesh.triangles.push(parse_triangle(e, path)?);
                        }
                    }
                    "component" => {
                        if let Some(ref mut obj) = current_obj {
                            obj.components.push(parse_component(e, path)?);
                        }
                    }
                    "item" => {
                        build_items.push(parse_build_item(e, path)?);
                    }
                    _ => {}
                }
            }
            Ok(Event::Empty(ref e)) => {
                let qname = e.name();
                let local = local_name(qname.as_ref());
                match local {
                    "vertex" => {
                        if let Some(ref mut mesh) = current_mesh {
                            mesh.vertices.push(parse_vertex(e, path)?);
                        }
                    }
                    "triangle" => {
                        if let Some(ref mut mesh) = current_mesh {
                            mesh.triangles.push(parse_triangle(e, path)?);
                        }
                    }
                    "component" => {
                        if let Some(ref mut obj) = current_obj {
                            obj.components.push(parse_component(e, path)?);
                        }
                    }
                    "item" => {
                        build_items.push(parse_build_item(e, path)?);
                    }
                    _ => {}
                }
            }
            Ok(Event::End(ref e)) => {
                let qname = e.name();
                let local = local_name(qname.as_ref());
                match local {
                    "mesh" => {
                        if let (Some(obj), Some(mut mesh)) =
                            (current_obj.as_mut(), current_mesh.take())
                        {
                            let last = mesh.vertices.len();
                            if mesh.triangles.iter().flatten().any(|&at| at >= last) {
                                return Err(damaged_triangle(path));
                            }
                            mesh.body_count =
                                count_bodies(&mesh.vertices, &mesh.triangles, unit_scale_mm);
                            obj.mesh = Some(mesh);
                        }
                    }
                    "object" => {
                        if let Some(obj) = current_obj.take() {
                            object_order.push(obj.id.clone());
                            objects.insert(obj.id.clone(), obj);
                        }
                    }
                    _ => {}
                }
            }
            Ok(Event::Eof) => break,
            Err(e) => {
                return Err(CoreError::new(
                    ErrorCode::ArchiveError,
                    tr!(es: "XML inválido en {path}: {e}", en: "Invalid XML in {path}: {e}"),
                    tr!(
                        es: "Vuelve a exportar el archivo .3mf.",
                        en: "Export the .3mf file again.",
                    ),
                ));
            }
            _ => {}
        }
        buf.clear();
    }

    Ok(ParsedModel {
        unit_scale_mm,
        objects,
        object_order,
        build_items,
    })
}

fn parse_vertex(e: &quick_xml::events::BytesStart<'_>, path: &str) -> Result<[f64; 3], CoreError> {
    let x = parse_f64_attr(e, "x", path)?;
    let y = parse_f64_attr(e, "y", path)?;
    let z = parse_f64_attr(e, "z", path)?;
    Ok([x, y, z])
}

fn parse_triangle(
    e: &quick_xml::events::BytesStart<'_>,
    path: &str,
) -> Result<[usize; 3], CoreError> {
    let corner = |key| {
        attr_value(e, key)?
            .and_then(|raw| raw.trim().parse::<usize>().ok())
            .ok_or_else(|| damaged_triangle(path))
    };
    Ok([corner("v1")?, corner("v2")?, corner("v3")?])
}

fn damaged_triangle(path: &str) -> CoreError {
    CoreError::new(
        ErrorCode::ArchiveError,
        tr!(
            es: "Un triángulo de {path} apunta a un vértice que no existe.",
            en: "A triangle in {path} points to a vertex that does not exist.",
        ),
        tr!(es: "Reexporta el archivo 3MF.", en: "Export the 3MF file again."),
    )
}

fn parse_component(
    e: &quick_xml::events::BytesStart<'_>,
    path: &str,
) -> Result<ComponentRef, CoreError> {
    let object_id = parse_object_id(e, path)?;
    let comp_path = attr_value_local(e, "path")?;
    let transform = match attr_value(e, "transform")? {
        Some(raw) => parse_transform(&raw, path)?,
        None => IDENTITY_TRANSFORM,
    };
    Ok(ComponentRef {
        object_id,
        path: comp_path,
        transform,
    })
}

fn parse_build_item(
    e: &quick_xml::events::BytesStart<'_>,
    path: &str,
) -> Result<BuildItem, CoreError> {
    let object_id = parse_object_id(e, path)?;
    let transform = match attr_value(e, "transform")? {
        Some(raw) => parse_transform(&raw, path)?,
        None => IDENTITY_TRANSFORM,
    };
    Ok(BuildItem {
        object_id,
        transform,
    })
}

fn parse_object_id(e: &quick_xml::events::BytesStart<'_>, path: &str) -> Result<String, CoreError> {
    attr_value(e, "objectid")?.ok_or_else(|| {
        broken_reference(&tr!(
            es: "una referencia de {path} no dice a qué objeto apunta (falta objectid)",
            en: "a reference in {path} does not say which object it points to (objectid is missing)",
        ))
    })
}

fn parse_f64_attr(
    e: &quick_xml::events::BytesStart<'_>,
    key: &str,
    path: &str,
) -> Result<f64, CoreError> {
    let raw = attr_value(e, key)?.ok_or_else(|| {
        CoreError::new(
            ErrorCode::ArchiveError,
            tr!(
                es: "Falta atributo '{key}' en vértice de {path}.",
                en: "The attribute '{key}' is missing from a vertex in {path}.",
            ),
            tr!(es: "Reexporta el archivo 3MF.", en: "Export the 3MF file again."),
        )
    })?;
    raw.parse::<f64>().map_err(|_| {
        CoreError::new(
            ErrorCode::ArchiveError,
            tr!(
                es: "Valor numérico inválido '{raw}' en {path}.",
                en: "Invalid number '{raw}' in {path}.",
            ),
            tr!(es: "Reexporta el archivo 3MF.", en: "Export the 3MF file again."),
        )
    })
}

fn parse_transform(raw: &str, path: &str) -> Result<[f64; 12], CoreError> {
    let nums: Vec<f64> = raw
        .split_whitespace()
        .map(str::parse::<f64>)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| {
            CoreError::new(
                ErrorCode::ArchiveError,
                tr!(
                    es: "Transformación 3MF inválida en {path}: '{raw}'",
                    en: "Invalid 3MF transform in {path}: '{raw}'",
                ),
                tr!(es: "Reexporta el archivo 3MF.", en: "Export the 3MF file again."),
            )
        })?;
    if nums.len() != 12 {
        return Err(CoreError::new(
            ErrorCode::ArchiveError,
            tr!(
                es: "Transformación 3MF en {path} requiere 12 valores y tiene {}.",
                en: "A 3MF transform in {path} needs 12 values and has {}.",
                nums.len(),
            ),
            tr!(es: "Reexporta el archivo 3MF.", en: "Export the 3MF file again."),
        ));
    }
    let mut arr = [0.0_f64; 12];
    arr.copy_from_slice(&nums);
    Ok(arr)
}

pub(crate) fn apply_transform(t: &[f64; 12], p: [f64; 3]) -> [f64; 3] {
    [
        t[0] * p[0] + t[3] * p[1] + t[6] * p[2] + t[9],
        t[1] * p[0] + t[4] * p[1] + t[7] * p[2] + t[10],
        t[2] * p[0] + t[5] * p[1] + t[8] * p[2] + t[11],
    ]
}

fn compose_transform(child: &[f64; 12], parent: &[f64; 12]) -> [f64; 12] {
    let mut out = [0.0_f64; 12];
    for row in 0..3 {
        for col in 0..3 {
            out[row * 3 + col] = child[row * 3] * parent[col]
                + child[row * 3 + 1] * parent[3 + col]
                + child[row * 3 + 2] * parent[6 + col];
        }
    }
    for col in 0..3 {
        out[9 + col] = child[9] * parent[col]
            + child[10] * parent[3 + col]
            + child[11] * parent[6 + col]
            + parent[9 + col];
    }
    out
}

fn unit_to_mm(unit: &str, path: &str) -> Result<f64, CoreError> {
    Ok(match unit.trim().to_ascii_lowercase().as_str() {
        "micron" => 0.001,
        "millimeter" => 1.0,
        "centimeter" => 10.0,
        "inch" => 25.4,
        "foot" => 304.8,
        "meter" => 1000.0,
        _ => {
            return Err(CoreError::new(
                ErrorCode::ArchiveError,
                tr!(
                    es: "El .3mf usa una unidad de medida desconocida en {path}: '{unit}'. La pieza saldría con otro tamaño.",
                    en: "The .3mf uses an unknown unit of measurement in {path}: '{unit}'. The part would come out in another size.",
                ),
                tr!(
                    es: "Vuelve a exportar el modelo en milímetros.",
                    en: "Export the model again in millimeters.",
                ),
            ));
        }
    })
}

fn normalize_zip_path(raw: &str) -> String {
    raw.trim_start_matches(['/', '\\']).replace('\\', "/")
}

fn local_name(raw: &str) -> &str {
    raw.rsplit(':').next().unwrap_or(raw)
}

fn attr_value(
    e: &quick_xml::events::BytesStart<'_>,
    key: &str,
) -> Result<Option<String>, CoreError> {
    for attr in e.attributes() {
        let attr = attr.map_err(|err| {
            CoreError::new(
                ErrorCode::ArchiveError,
                tr!(
                    es: "Error al leer atributo XML: {err}",
                    en: "Could not read an XML attribute: {err}",
                ),
                tr!(
                    es: "Verifica la integridad del archivo 3MF.",
                    en: "Check that the 3MF file is not damaged.",
                ),
            )
        })?;
        if attr.key.as_ref() == key {
            let decoded = attr
                .normalized_value(XmlVersion::Implicit1_0)
                .map_err(|err| {
                    CoreError::new(
                        ErrorCode::ArchiveError,
                        tr!(
                            es: "Error al decodificar atributo XML: {err}",
                            en: "Could not decode an XML attribute: {err}",
                        ),
                        tr!(
                            es: "Verifica la codificación UTF-8 del archivo 3MF.",
                            en: "Check that the 3MF file is encoded in UTF-8.",
                        ),
                    )
                })?;
            return Ok(Some(decoded.into_owned()));
        }
    }
    Ok(None)
}

fn attr_value_local(
    e: &quick_xml::events::BytesStart<'_>,
    key_local: &str,
) -> Result<Option<String>, CoreError> {
    for attr in e.attributes() {
        let attr = attr.map_err(|err| {
            CoreError::new(
                ErrorCode::ArchiveError,
                tr!(
                    es: "Error al leer atributo XML: {err}",
                    en: "Could not read an XML attribute: {err}",
                ),
                tr!(
                    es: "Verifica la integridad del archivo 3MF.",
                    en: "Check that the 3MF file is not damaged.",
                ),
            )
        })?;
        if local_name(attr.key.as_ref()) == key_local {
            let decoded = attr
                .normalized_value(XmlVersion::Implicit1_0)
                .map_err(|err| {
                    CoreError::new(
                        ErrorCode::ArchiveError,
                        tr!(
                            es: "Error al decodificar atributo XML: {err}",
                            en: "Could not decode an XML attribute: {err}",
                        ),
                        tr!(
                            es: "Verifica la codificación UTF-8 del archivo 3MF.",
                            en: "Check that the 3MF file is encoded in UTF-8.",
                        ),
                    )
                })?;
            return Ok(Some(decoded.into_owned()));
        }
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cad_cli::CadOutput;
    use crate::cad_server::tests::{FakeCad, Worker, turn_on_with};
    use crate::cad_watch::WATCH_PREFIX;
    use crate::cad_watch::tests::{ARMED, BROKEN};
    use crate::fits::tests::BEARING_SEAT;
    use crate::job::STAGE_PREFIX;
    use crate::lang::{Language, use_in_this_thread};
    use crate::measure::tests::{answer, hole};
    use crate::prepare::CAD_FIRST_USE_MB;
    use crate::temp_dirs::TrackedDir;
    use crate::threemf::{open_3mf, read_zip_string};
    use crate::{
        ExpectedDistance, ExpectedFit, FitShape, LogoRequest, PartRequest, PartUnit, Profile,
        inspect_logo, inspect_part,
    };
    use std::io::Write;
    use tempfile::TempDir;
    use zip::ZipWriter;
    use zip::write::SimpleFileOptions;

    fn write_synthetic_3mf(path: &Path, model_xml: &str, extra_files: &[(&str, &str)]) {
        let file = fs::File::create(path).unwrap();
        let mut zip = ZipWriter::new(file);
        let opts = SimpleFileOptions::default();
        zip.start_file("3D/3dmodel.model", opts).unwrap();
        zip.write_all(model_xml.as_bytes()).unwrap();
        for (name, body) in extra_files {
            zip.start_file(*name, opts).unwrap();
            zip.write_all(body.as_bytes()).unwrap();
        }
        zip.finish().unwrap();
    }

    #[test]
    fn inspects_3mf_geometry_with_transforms_and_submodels() {
        let tmp = TempDir::new().unwrap();
        let path = tmp.path().join("model.3mf");

        let sub_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<model unit="millimeter" xmlns="http://schemas.microsoft.com/3dmanufacturing/core/2015/02">
  <resources>
    <object id="1" type="model">
      <mesh>
        <vertices>
          <vertex x="0" y="0" z="0"/>
          <vertex x="20" y="0" z="0"/>
          <vertex x="0" y="10" z="0"/>
          <vertex x="0" y="0" z="15"/>
        </vertices>
        <triangles>
          <triangle v1="0" v2="1" v3="2"/>
          <triangle v1="0" v2="1" v3="3"/>
          <triangle v1="1" v2="2" v3="3"/>
          <triangle v1="2" v2="0" v3="3"/>
        </triangles>
      </mesh>
    </object>
  </resources>
</model>"#;

        let root_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<model unit="millimeter" xmlns="http://schemas.microsoft.com/3dmanufacturing/core/2015/02" xmlns:p="http://schemas.microsoft.com/3dmanufacturing/production/2015/06">
  <resources>
    <object id="2" name="bloque_a" type="model">
      <components>
        <component p:path="/3D/Objects/object_1.model" objectid="1" transform="1 0 0 0 1 0 0 0 1 0 0 0"/>
      </components>
    </object>
    <object id="3" name="bloque_b" type="model">
      <components>
        <component p:path="/3D/Objects/object_1.model" objectid="1" transform="1 0 0 0 1 0 0 0 1 30 0 0"/>
      </components>
    </object>
  </resources>
  <build>
    <item objectid="2"/>
    <item objectid="3" transform="1 0 0 0 1 0 0 0 1 10 0 0"/>
  </build>
</model>"#;

        write_synthetic_3mf(&path, root_xml, &[("3D/Objects/object_1.model", sub_xml)]);
        let spec = PrinterSpec::bambu_p2s_default();
        let report = inspect_3mf_geometry(&path, &spec).unwrap();

        assert_eq!(report.object_count, 2);
        assert_eq!(report.object_names, vec!["bloque_a", "bloque_b"]);
        assert!(report.fits_bed);
        assert!(report.has_closed_mesh);
        assert_eq!(report.vertex_count, 8);
        assert_eq!(report.triangle_count, 8);
        let bounds = report.bounds_mm.unwrap();
        assert!((bounds[0] - 60.0).abs() < 1e-6);
        assert!((bounds[1] - 10.0).abs() < 1e-6);
        assert!((bounds[2] - 15.0).abs() < 1e-6);
    }

    #[test]
    fn rejects_geometry_exceeding_256mm_bed() {
        let tmp = TempDir::new().unwrap();
        let path = tmp.path().join("oversized.3mf");

        let root_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<model unit="millimeter" xmlns="http://schemas.microsoft.com/3dmanufacturing/core/2015/02">
  <resources>
    <object id="1" name="gigante" type="model">
      <mesh>
        <vertices>
          <vertex x="0" y="0" z="0"/>
          <vertex x="260" y="0" z="0"/>
          <vertex x="0" y="20" z="0"/>
          <vertex x="0" y="0" z="20"/>
        </vertices>
        <triangles>
          <triangle v1="0" v2="1" v3="2"/>
          <triangle v1="0" v2="1" v3="3"/>
          <triangle v1="1" v2="2" v3="3"/>
          <triangle v1="2" v2="0" v3="3"/>
        </triangles>
      </mesh>
    </object>
  </resources>
  <build>
    <item objectid="1"/>
  </build>
</model>"#;

        write_synthetic_3mf(&path, root_xml, &[]);
        let spec = PrinterSpec::bambu_p2s_default();
        for (language, start, end) in [
            (
                Language::Es,
                "El modelo (260.00 x 20.00 x 20.00 mm) excede el volumen de impresión",
                "de Bambu Lab P2S (256 x 256 x 256 mm).",
            ),
            (
                Language::En,
                "The model (260.00 x 20.00 x 20.00 mm) exceeds the build volume",
                "of the Bambu Lab P2S (256 x 256 x 256 mm).",
            ),
        ] {
            let _language = use_in_this_thread(language);
            let report = inspect_3mf_geometry(&path, &spec).unwrap();
            assert!(!report.fits_bed);
            assert_eq!(report.findings, [format!("{start} {end}")]);
        }
    }

    #[test]
    fn flags_incomplete_mesh_and_scales_centimeter_units() {
        let tmp = TempDir::new().unwrap();
        let path = tmp.path().join("cm_incomplete.3mf");

        let root_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<model unit="centimeter" xmlns="http://schemas.microsoft.com/3dmanufacturing/core/2015/02">
  <resources>
    <object id="1" type="model">
      <mesh>
        <vertices>
          <vertex x="0" y="0" z="0"/>
          <vertex x="2" y="0" z="0"/>
          <vertex x="0" y="3" z="0"/>
        </vertices>
        <triangles>
          <triangle v1="0" v2="1" v3="2"/>
        </triangles>
      </mesh>
    </object>
  </resources>
</model>"#;

        write_synthetic_3mf(&path, root_xml, &[]);
        let spec = PrinterSpec::bambu_p2s_default();
        let report = inspect_3mf_geometry(&path, &spec).unwrap();
        assert_eq!(report.object_names, vec!["object_1"]);
        assert!(!report.has_closed_mesh);
        assert!(report.fits_bed);
        let bounds = report.bounds_mm.unwrap();
        assert!((bounds[0] - 20.0).abs() < 1e-6);
        assert!((bounds[1] - 30.0).abs() < 1e-6);
        assert!(
            report
                .findings
                .iter()
                .any(|f| f.contains("Incomplete or open mesh"))
        );
    }

    #[tokio::test]
    async fn forbids_invoking_cad_plugin_subcommand() {
        let cad = FakeCad::new();
        let err = run_cad(
            &cad.toolchain,
            &["plugin", "install"],
            cad.root.path(),
            CAD_TIMEOUT,
        )
        .await
        .unwrap_err();
        assert_eq!(err.code, ErrorCode::InvalidInput);
        assert_eq!(cad.calls("plugin"), 0);
    }

    // Formato de `cad run caja.py` con cad 0.11.30; los identificadores y tokens son inventados.
    const RUN_THREE_MODELS: &str = "built caja.py::caja cold in 1.53s: bodies 1 run; 7 misses, 0 hits; body 0.50s, names 0.01s, document 0.01s\r\n  parts 1 · bounds 50 × 35 × 15 mm · joints 0 · sequences 0\r\n  id: d23f0824-128b-5f33-ac5c-7fd0a6a3a450\r\n  view: http://127.0.0.1:3245/d23f0824-128b-5f33-ac5c-7fd0a6a3a450?token=abc\r\ntook caja.py::tapa warm in 0.07s: the engine's cache holds the model's key, 1 body loaded, nothing ran\r\n  parts 1 · bounds 50 × 35 × 8 mm · joints 0 · sequences 0\r\n  id: 9531985d-5d9d-59f8-a818-e811892f902b\r\n  view: http://127.0.0.1:3245/9531985d-5d9d-59f8-a818-e811892f902b?token=abc\r\nbuilt caja.py::cerrada warm in 0.28s: bodies 1 run, 2 replayed; 2 misses, 0 hits; body 0.21s\r\n  parts 2 · bounds 50 × 35 × 18 mm · joints 0 · sequences 0\r\n  caja.py::caja, a child\r\n  caja.py::tapa, a child\r\n  id: 36f675cc-81e7-5ef5-a8e2-5d940ed90475\r\n  view: http://127.0.0.1:3245/36f675cc-81e7-5ef5-a8e2-5d940ed90475?token=abc\r\n";

    #[test]
    fn reads_every_model_of_a_run_and_picks_the_one_named_like_the_job() {
        let models = parse_cad_models(RUN_THREE_MODELS);
        let names: Vec<&str> = models.iter().map(|m| m.name.as_str()).collect();
        assert_eq!(names, ["caja", "tapa", "cerrada"]);
        let origins: Vec<ModelOrigin> = models.iter().map(|m| m.origin).collect();
        assert_eq!(
            origins,
            [ModelOrigin::Built, ModelOrigin::Reused, ModelOrigin::Reused],
            "«took» y «replayed» no ejecutan el cuerpo"
        );
        assert_eq!(
            pick_model(&models, "cerrada").unwrap().id,
            "36f675cc-81e7-5ef5-a8e2-5d940ed90475"
        );
        assert_eq!(
            pick_model(&models[..1], "otro_nombre").unwrap().name,
            "caja"
        );

        let err = pick_model(&models, "llavero").unwrap_err();
        assert_eq!(err.code, ErrorCode::InvalidInput);
        assert!(err.message.contains("caja, tapa, cerrada"), "{err}");
    }

    #[test]
    fn reads_names_with_spaces_and_shapes_handed_over() {
        let id = "6513270e-269e-5d37-a2a7-4de452e6b438";
        for (heading, name, origin) in [
            (
                "built mis piezas/a in b.py::Tapa in rojo cold in 0.28s: x",
                "Tapa in rojo",
                ModelOrigin::Built,
            ),
            ("took a.py::tapa in 12.00s: x", "tapa", ModelOrigin::Reused),
            (
                "Mi pieza: handed over (0.1 MB)",
                "Mi pieza",
                ModelOrigin::HandedOver,
            ),
        ] {
            let models = parse_cad_models(&format!("{heading}\n  id: {id}\n"));
            assert_eq!(models.len(), 1, "{heading}");
            assert_eq!(models[0].name, name);
            assert_eq!(models[0].origin, origin);
        }
        assert!(parse_cad_models("sin modelo\n  id: no-es-un-uuid\n").is_empty());
    }

    #[test]
    fn a_first_use_without_network_is_not_reported_as_a_design_problem() {
        let output = |code, stdout: &str, stderr: &str| CadOutput {
            code: Some(code),
            stdout: stdout.into(),
            stderr: stderr.into(),
        };
        // Respuestas reales de cad 0.11.30 sin conexión.
        let dfm = output(
            3,
            r#"{"ok":false,"error":"the trimesh integration's environment needs the network once: Request failed after 3 retries in 15.7s","reason":"failed","status":"not_checked"}"#,
            "",
        );
        let run = output(
            1,
            "",
            "the CAD kernel environment needs the network once: Request failed after 3 retries in 13.7s",
        );
        for (language, message, remedy) in [
            (Language::Es, "Falta conexión a internet", "Conecta la PC"),
            (
                Language::En,
                "An internet connection is needed",
                "Connect the PC",
            ),
        ] {
            let _language = use_in_this_thread(language);
            for err in [
                dfm::read_report(&dfm, &dfm::Design::default()).unwrap_err(),
                cad_failed("cad run", &run, "Revisa el script."),
            ] {
                assert_eq!(err.code, ErrorCode::ProcessFailed);
                assert!(err.message.starts_with(message), "{err}");
                assert!(
                    err.message.contains(&format!("{CAD_FIRST_USE_MB} MB")),
                    "{err}"
                );
                assert!(err.remedy.starts_with(remedy), "{err}");
            }
        }

        let broken = output(1, "", "NameError: name 'Bx' is not defined");
        let err = cad_failed("cad run", &broken, "Revisa el script.");
        assert!(!err.message.contains("internet"), "{err}");
    }

    #[tokio::test]
    async fn failed_script_reports_redacted_output_and_stops_the_server() {
        let cad = FakeCad::new();
        let script = cad.root.path().join("caja.py");
        fs::write(&script, "x").unwrap();
        let req = request(&script, &cad.root.path().join("out"));
        let dir = req.output_dir.join("caja");
        let model = dir.join("caja.cad.3mf");
        fs::create_dir_all(&dir).unwrap();
        fs::write(&model, "anterior").unwrap();
        let err = deliver(&cad, &req).await.unwrap_err();

        assert!(err.message.contains("token=***"), "{err}");
        assert!(!err.message.contains("s3cr3t"), "{err}");
        assert!(!cad.is_on());
        assert_eq!(fs::read_to_string(&model).unwrap(), "anterior");
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1, "sin restos");
    }

    /// Como `build_and_validate_script`, con el servidor del `cad` de mentira.
    async fn deliver(
        cad: &FakeCad,
        req: &ModelBuildRequest,
    ) -> Result<ModelValidationReport, CoreError> {
        let mut job = JobLease::open(&req.output_dir, &req.job_name)?;
        let session = cad.session().await;
        let built = build_with_server(
            &cad.toolchain,
            &mut job,
            &req.script_path,
            req,
            session.watch(),
        )
        .await;
        session.close().await.unwrap();
        let report = built?;
        job.publish().await?;
        Ok(report)
    }

    fn request(script: &Path, out: &Path) -> ModelBuildRequest {
        ModelBuildRequest {
            script_path: script.to_path_buf(),
            output_dir: out.to_path_buf(),
            job_name: "caja".into(),
            printer: PrinterSpec::bambu_p2s_default(),
            expected_size_mm: None,
            expected_bodies: None,
            expected_fits: Vec::new(),
            expected_distances: Vec::new(),
        }
    }

    fn boxes_object(id: usize, boxes: &[([f64; 3], [f64; 3], bool)]) -> String {
        let mut mesh = Default::default();
        for &(min, max, inward) in boxes {
            crate::mesh::tests::push_box(&mut mesh, min, max, inward);
        }
        let vertices: String = mesh
            .0
            .iter()
            .map(|[x, y, z]| format!(r#"<vertex x="{x}" y="{y}" z="{z}"/>"#))
            .collect();
        let triangles: String = mesh
            .1
            .iter()
            .map(|[a, b, c]| format!(r#"<triangle v1="{a}" v2="{b}" v3="{c}"/>"#))
            .collect();
        format!(
            r#"<object id="{id}"><mesh><vertices>{vertices}</vertices><triangles>{triangles}</triangles></mesh></object>"#
        )
    }

    /// Una caja hueca de 20 mm y otra maciza de 10 mm en un objeto que se usa dos veces, la segunda
    /// girada, y un tercer objeto que las toca.
    fn write_four_bodies(path: &Path) {
        let hollow = boxes_object(
            1,
            &[([0.0; 3], [20.0; 3], false), ([5.0; 3], [15.0; 3], true)],
        );
        let solid = boxes_object(2, &[([0.0; 3], [10.0; 3], false)]);
        let xml = format!(
            r#"<model unit="millimeter" xmlns="http://schemas.microsoft.com/3dmanufacturing/core/2015/02"><resources>{hollow}{solid}<object id="3"><components><component objectid="1"/><component objectid="2" transform="1 0 0 0 1 0 0 0 1 20 0 0"/></components></object></resources><build><item objectid="3"/><item objectid="3" transform="0 1 0 -1 0 0 0 0 1 100 0 0"/></build></model>"#
        );
        write_synthetic_3mf(path, &xml, &[]);
    }

    #[test]
    fn copies_inside_one_item_all_count() {
        let tmp = TempDir::new().unwrap();
        let path = tmp.path().join("copias.3mf");
        let block = boxes_object(1, &[([0.0; 3], [10.0; 3], false)]);
        let xml = format!(
            r#"<model unit="millimeter" xmlns="http://schemas.microsoft.com/3dmanufacturing/core/2015/02"><resources>{block}<object id="2"><components><component objectid="1"/><component objectid="1" transform="1 0 0 0 1 0 0 0 1 30 0 0"/></components></object></resources><build><item objectid="2"/></build></model>"#
        );
        write_synthetic_3mf(&path, &xml, &[]);

        let report = inspect_3mf_geometry(&path, &PrinterSpec::bambu_p2s_default()).unwrap();
        assert_eq!(report.body_count, 2);
        assert_eq!(report.bounds_mm, Some([40.0, 10.0, 10.0]));
        assert_eq!(read_placed_items(&path).unwrap()[0].meshes.len(), 2);
    }

    #[test]
    fn a_3mf_with_a_missing_reference_is_an_error_and_not_a_smaller_part() {
        let _language = use_in_this_thread(Language::Es);
        let tmp = TempDir::new().unwrap();
        let path = tmp.path().join("roto.3mf");
        let block = boxes_object(1, &[([0.0; 3], [10.0; 3], false)]);
        let model = |unit: &str, objects: &str, items: &str| {
            format!(
                r#"<model {unit} xmlns="http://schemas.microsoft.com/3dmanufacturing/core/2015/02" xmlns:p="http://schemas.microsoft.com/3dmanufacturing/production/2015/06"><resources>{block}{objects}</resources><build><item objectid="1"/>{items}</build></model>"#
            )
        };
        let parent = |component: &str| {
            format!(
                r#"<object id="2"><components><component objectid="1"/>{component}</components></object>"#
            )
        };
        let mm = r#"unit="millimeter""#;
        let second = r#"<item objectid="2"/>"#;
        for (xml, reason) in [
            (model(mm, "", r#"<item objectid="7"/>"#), "7"),
            (model(mm, "", "<item/>"), "objectid"),
            (
                model(mm, &parent(r#"<component objectid="9"/>"#), second),
                "9",
            ),
            (
                model(
                    mm,
                    &parent(r#"<component p:path="/3D/Objects/falta.model" objectid="1"/>"#),
                    second,
                ),
                "3D/Objects/falta.model",
            ),
            (
                model(mm, &parent(r#"<component objectid="2"/>"#), second),
                "2",
            ),
            (model(r#"unit="parsec""#, "", ""), "parsec"),
        ] {
            write_synthetic_3mf(&path, &xml, &[]);
            let printer = PrinterSpec::bambu_p2s_default();
            for err in [
                inspect_3mf_geometry(&path, &printer).map(drop).unwrap_err(),
                read_placed_items(&path).map(drop).unwrap_err(),
            ] {
                assert_eq!(err.code, ErrorCode::ArchiveError, "{err}");
                assert!(err.message.contains(reason), "{reason}: {err}");
            }
        }

        write_synthetic_3mf(&path, &model("", "", ""), &[]);
        let report = inspect_3mf_geometry(&path, &PrinterSpec::bambu_p2s_default()).unwrap();
        assert_eq!(
            report.bounds_mm,
            Some([10.0; 3]),
            "sin unidad son milímetros"
        );
    }

    #[test]
    fn a_damaged_entry_of_the_3mf_is_an_error() {
        let tmp = TempDir::new().unwrap();
        let path = tmp.path().join("roto.3mf");
        write_four_bodies(&path);
        let mut bytes = fs::read(&path).unwrap();
        let central = bytes.windows(4).position(|w| w == b"PK\x01\x02").unwrap();
        let offset_at = central + 42;
        bytes[offset_at..offset_at + 4].copy_from_slice(&1u32.to_le_bytes());
        fs::write(&path, bytes).unwrap();
        let err = inspect_3mf_geometry(&path, &PrinterSpec::bambu_p2s_default()).unwrap_err();
        assert_eq!(err.code, ErrorCode::ArchiveError);
        assert!(!err.message.contains("does not contain"), "{err}");
    }

    const BUILT: &str = "built caja.py::caja cold in 1.53s: bodies none; 7 misses, 0 hits\r\n  id: d23f0824-128b-5f33-ac5c-7fd0a6a3a450\r\n";

    /// Construye con un `cad` de mentira que imprime `output` y anota `watched`.
    async fn build(
        cad: &FakeCad,
        output: &str,
        watched: &str,
        adjust: impl FnOnce(&mut ModelBuildRequest),
    ) -> Result<ModelValidationReport, CoreError> {
        cad.prepare_run(output, watched);
        let part = cad.root.path().join("pieza.3mf");
        if !part.exists() {
            write_four_bodies(&part);
        }
        let script = cad.root.path().join("caja.py");
        fs::write(&script, "x").unwrap();
        let mut req = request(&script, &cad.root.path().join("out"));
        adjust(&mut req);
        let built = deliver(cad, &req).await;
        let state = fs::read_dir(cad.root.path().join("state")).unwrap();
        assert!(
            state.flatten().all(|entry| !entry
                .file_name()
                .to_string_lossy()
                .starts_with(WATCH_PREFIX)),
            "la carpeta de la vigilancia se borra"
        );
        built
    }

    #[tokio::test]
    async fn counts_the_bodies_of_every_instance_and_compares_them_with_the_request() {
        let _language = use_in_this_thread(Language::Es);
        let cad = FakeCad::new();
        let report = build(&cad, BUILT, ARMED, |req| {
            req.expected_size_mm = Some([100.0, 30.0, 20.0]);
            req.expected_bodies = Some(4);
        })
        .await
        .unwrap();
        assert_eq!(report.body_count, 4, "la cavidad no cuenta");
        assert!(report.passed, "{:?}", report.findings);
        assert_eq!(cad.calls("[0]"), 2, "arranque y cad run no reutilizan");

        for (size, bodies, finding) in [
            (Some([48.0, 30.0, 20.0]), Some(4), "Tamaño distinto"),
            (Some([100.0, 30.0, 20.0]), Some(1), "Cuerpos separados"),
        ] {
            let report = build(&cad, BUILT, ARMED, |req| {
                req.expected_size_mm = size;
                req.expected_bodies = bodies;
            })
            .await
            .unwrap();
            assert!(!report.passed);
            assert!(report.findings[0].starts_with(finding), "{report:?}");
        }
    }

    #[tokio::test]
    async fn the_requested_fits_are_measured_on_the_model_that_is_delivered() {
        let _language = use_in_this_thread(Language::Es);
        let cad = FakeCad::new();
        let verdict = || {
            let path = cad.root.path().join("out/caja/validation.json");
            serde_json::from_slice::<serde_json::Value>(&fs::read(path).unwrap()).unwrap()
        };
        let plain = build(&cad, BUILT, ARMED, |_| {}).await.unwrap();
        assert!(plain.measures.is_empty());
        assert_eq!(cad.calls("--tolerance 0.02"), 1, "la malla sale fina");
        assert!(verdict().get("has_fits").is_none());

        for (diameter, passes) in [(22.2, true), (21.0, false)] {
            cad.prepare_measures(&answer(&[hole(diameter, 7.0, [50.0, 10.0, 16.5], true)]));
            let report = build(&cad, BUILT, ARMED, |req| {
                req.expected_fits = vec![BEARING_SEAT]
            })
            .await
            .unwrap();
            assert_eq!(report.passed, passes, "{report:?}");
            assert_eq!(verdict()["passed"], passes);
            assert_eq!(verdict()["has_fits"], true);
            assert_eq!(report.measures[0].letter, 'A');
            if !passes {
                assert!(
                    report.findings[0].starts_with("Encaje distinto"),
                    "{report:?}"
                );
            }
        }
        assert_eq!(
            cad.calls("model export d23f0824-128b-5f33-ac5c-7fd0a6a3a450"),
            6,
            "la malla y la geometría exacta de las tres piezas"
        );
        assert_eq!(
            cad.calls("--camera top --width 1200 --height 900 --measurements"),
            3
        );
        assert_eq!(cad.calls("--camera iso"), 3);
        assert_eq!(
            cad.calls("--measurements"),
            9,
            "la de la ventana va sin medidas"
        );

        // Sin encajes pedidos, no poder medir se dice, pero no tumba la pieza.
        cad.prepare_measures("{");
        for (fits, passes) in [(Vec::new(), true), (vec![BEARING_SEAT], false)] {
            let report = build(&cad, BUILT, ARMED, |req| req.expected_fits = fits)
                .await
                .unwrap();
            assert_eq!(report.passed, passes, "{report:?}");
            let said = |finding: &String| finding.contains("las vistas van sin sus letras");
            assert!(report.findings.iter().any(said), "{report:?}");
        }

        // Un script que guarda su propio .3mf no deja geometría exacta.
        write_four_bodies(&cad.written_by_the_script().join("caja.3mf"));
        let report = build(&cad, "caja.3mf\n", ARMED, |req| {
            req.expected_fits = vec![BEARING_SEAT];
        })
        .await
        .unwrap();
        assert!(!report.passed);
        assert!(
            report.findings[0].starts_with("No se pudieron medir"),
            "{report:?}"
        );
    }

    #[tokio::test]
    async fn a_broken_operation_stops_the_build_even_if_the_script_hid_it() {
        let cad = FakeCad::new();
        let hidden = format!("{ARMED}{BROKEN}");
        let err = build(&cad, BUILT, &hidden, |_| {}).await.unwrap_err();
        assert_eq!(err.code, ErrorCode::ValidationFailed);
        assert!(err.message.contains("gato_defectuoso.py"), "{err}");
        assert_eq!(cad.calls("model export"), 0);

        fs::remove_file(cad.root.path().join("run.txt")).unwrap();
        let script = cad.root.path().join("caja.py");
        let req = request(&script, &cad.root.path().join("out"));
        let err = deliver(&cad, &req).await.unwrap_err();
        assert_eq!(err.code, ErrorCode::ValidationFailed, "{err}");
    }

    #[tokio::test]
    async fn the_folder_a_dead_job_was_using_is_cleaned_once_its_worker_is_stopped() {
        let mut kept = Vec::new();
        for dead_job in ["caja", "otra"] {
            let cad = FakeCad::new();
            let state = cad.root.path().join("state");
            let job_dir = cad.root.path().join("out").join(dead_job);
            for dir in [&state, &job_dir] {
                fs::create_dir_all(dir).unwrap();
            }
            let stage = TrackedDir::create(STAGE_PREFIX, &job_dir).unwrap();
            let watch = TrackedDir::create_in(&state, WATCH_PREFIX, &state).unwrap();
            let mut worker = Worker::start_in(stage.path());
            worker.is_watched_from(watch.path());
            turn_on_with(&cad, &[(&worker, true)]);
            assert!(worker.is_alive(), "ya tiene abierta su carpeta");
            let left_behind = stage.path().to_path_buf();
            stage.abandon();
            watch.abandon();

            cad.prepare_run(BUILT, ARMED);
            write_four_bodies(&cad.root.path().join("pieza.3mf"));
            let out = cad.root.path().join("out");
            let mut job = JobLease::open(&out, "caja").unwrap();
            let script = job.save_script("x").unwrap();
            let session = cad.session().await;
            let req = request(&script, &out);
            build_with_server(&cad.toolchain, &mut job, &script, &req, session.watch())
                .await
                .unwrap();
            let delivered = job.current(&job.layout().script_py);
            assert!(delivered.is_file(), "lo del trabajo en curso no se limpia");
            assert!(!worker.is_alive());
            if left_behind.exists() {
                kept.push(dead_job);
            }
        }
        assert!(kept.is_empty(), "{kept:?}");
    }

    #[tokio::test]
    async fn a_part_built_without_the_watch_is_an_error() {
        let reused = BUILT.replace("built ", "took ");
        let handed_over =
            "caja: handed over (0.1 MB)\n  id: d23f0824-128b-5f33-ac5c-7fd0a6a3a450\n";
        let exported = "caja.3mf\n";
        let only_the_worker = "{\"event\": \"armed\", \"worker\": true}\n";
        for (output, watched) in [
            (BUILT, ""),
            (reused.as_str(), ARMED),
            (handed_over, only_the_worker),
            (exported, only_the_worker),
        ] {
            let cad = FakeCad::new();
            write_four_bodies(&cad.written_by_the_script().join("caja.3mf"));
            let err = build(&cad, output, watched, |_| {}).await.unwrap_err();
            assert_eq!(err.code, ErrorCode::ValidationFailed, "{output}: {err}");
            if output != reused {
                let report = build(&cad, output, ARMED, |_| {}).await.unwrap();
                assert!(report.passed, "{output}: {report:?}");
            }
        }
    }

    #[tokio::test]
    async fn a_3mf_from_before_this_run_is_never_accepted() {
        let _language = use_in_this_thread(Language::Es);
        let cad = FakeCad::new();
        let dir = cad.root.path().join("out").join("caja");
        fs::create_dir_all(&dir).unwrap();
        let old = dir.join("caja.3mf");
        write_four_bodies(&old);
        let announced = format!("{}\n", old.display());
        for output in ["caja.3mf\n", announced.as_str(), "listo\n"] {
            let err = build(&cad, output, ARMED, |_| {}).await.unwrap_err();
            assert_eq!(err.code, ErrorCode::ValidationFailed, "{output}");
            let is_old = err.message.contains("antes de esta corrida");
            assert_eq!(is_old, output == announced, "{err}");
            assert!(!dir.join("caja.cad.3mf").exists());
        }

        write_four_bodies(&cad.written_by_the_script().join("caja.3mf"));
        for output in ["caja.3mf\n", "listo\n"] {
            let report = build(&cad, output, ARMED, |_| {}).await.unwrap();
            assert!(report.passed, "{output}: {report:?}");
        }
    }

    #[tokio::test]
    async fn an_open_mesh_or_a_failed_print_check_rejects_the_model() {
        let _language = use_in_this_thread(Language::Es);
        let cad = FakeCad::new();
        let report = build(&cad, BUILT, ARMED, |_| {}).await.unwrap();
        assert!(report.passed, "{report:?}");

        let thin = r#"{"findings": [{"severity": "error", "code": "printing.wall_supported", "message": "thin", "location": "mesh", "hint": "x", "value": 0.2, "limit": 0.8}]}"#;
        let not_checked = r#"{"error": "mesh is not watertight", "findings": []}"#;
        for (code, answer, finding) in [
            (1, thin, "0.8 mm"),
            (3, not_checked, "mesh is not watertight"),
        ] {
            cad.prepare_dfm(code, answer);
            let report = build(&cad, BUILT, ARMED, |_| {}).await.unwrap();
            assert!(!report.passed, "código {code}");
            assert!(report.findings[0].contains(finding), "{report:?}");
        }

        cad.prepare_dfm(0, r#"{"findings": []}"#);
        let xml = r#"<model unit="millimeter" xmlns="http://schemas.microsoft.com/3dmanufacturing/core/2015/02"><resources><object id="1"><mesh><vertices><vertex x="0" y="0" z="0"/><vertex x="9" y="0" z="0"/><vertex x="0" y="9" z="0"/><vertex x="0" y="0" z="9"/></vertices><triangles><triangle v1="0" v2="2" v3="1"/><triangle v1="0" v2="1" v3="3"/><triangle v1="1" v2="2" v3="3"/></triangles></mesh></object></resources><build><item objectid="1"/></build></model>"#;
        write_synthetic_3mf(&cad.root.path().join("pieza.3mf"), xml, &[]);
        let report = build(&cad, BUILT, ARMED, |_| {}).await.unwrap();
        assert!(!report.passed);
        assert!(report.fits_bed);
        assert_eq!(report.findings.len(), 1, "{report:?}");
    }

    #[tokio::test]
    async fn a_new_model_retires_the_previous_delivery_and_leaves_its_verdict() {
        let cad = FakeCad::new();
        let dir = cad.root.path().join("out").join("caja");
        fs::create_dir_all(&dir).unwrap();
        let from_before = ["caja.3mf", "caja.gcode.3mf", "manifest.json", "caja.py"];
        for name in from_before {
            fs::write(dir.join(name), "anterior").unwrap();
        }
        fs::write(cad.written_by_the_script().join("caja.step"), "extra").unwrap();
        let report = build(&cad, BUILT, ARMED, |req| req.expected_bodies = Some(1))
            .await
            .unwrap();
        assert!(!report.passed);

        let mut delivered: Vec<String> = fs::read_dir(&dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        delivered.sort();
        assert_eq!(
            delivered,
            [
                "caja.cad.3mf",
                "caja.front.png",
                "caja.png",
                "caja.py",
                "caja.right.png",
                "caja.step",
                "caja.top.png",
                "validation.json"
            ]
        );
        assert_eq!(fs::read(dir.join("caja.py")).unwrap(), b"anterior");
        let verdict = fs::read_to_string(dir.join("validation.json")).unwrap();
        let verdict: serde_json::Value = serde_json::from_str(&verdict).unwrap();
        assert_eq!(verdict["passed"], false);
        assert_eq!(verdict["findings"], serde_json::json!(report.findings));
        assert_eq!(
            verdict["sha256"],
            sha256_of(&dir.join("caja.cad.3mf")).unwrap()
        );
    }

    const BROKEN_CAT: &str = include_str!("../tests/fixtures/gato_defectuoso.py");
    /// Ninguno de los intentos de reparación sirve con este corte.
    const BROKEN_RING: &str = r#"import build123d as bd
from cad import model

@model
def anillo():
    pieza = bd.Torus(20, 6)
    pieza -= bd.Pos(1.3559, 25.8719, 1.05) * bd.Sphere(2.2)
    return pieza

if __name__ == "__main__":
    anillo()
"#;
    /// El motor da esta unión por hecha y deja la bola suelta.
    const LOOSE_BALL: &str = r#"import build123d as bd
from cad import model

@model
def perilla():
    return bd.Cylinder(15, 30) + bd.Pos(0, 15, 0) * bd.Sphere(3)

if __name__ == "__main__":
    perilla()
"#;
    /// Un motor que dice haber hecho el taladro y devuelve la pieza sin tocar. El taladro es mucho más largo.
    const UNDRILLED: &str = r#"import build123d as bd
from cad import model
from OCP.BRepAlgoAPI import BRepAlgoAPI_Cut

@model
def taco():
    taco = bd.Solid.make_box(20, 20, 20)
    class Unwilling(BRepAlgoAPI_Cut):
        def Shape(self):
            return taco.wrapped
    drill = bd.Solid.make_cylinder(2, 400, bd.Plane((10, 10, -190)))
    return taco._bool_op([taco], [drill], Unwilling())

if __name__ == "__main__":
    taco()
"#;
    const PASSIVE_WATCH: &str = r#"import os, pathlib
note = pathlib.Path(__file__).with_name(f"{os.getpid()}.jsonl")
note.write_text('{"event": "armed", "worker": true}\n', encoding="utf-8")
"#;

    /// Uso: `CAD2BAMBU_CAD_EXE=<cad.exe>` y `--ignored`. Arranca y apaga el servidor de cad del usuario.
    #[tokio::test]
    #[ignore = "ejecuta el cad real y tarda alrededor de un minuto"]
    async fn a_real_cut_that_breaks_the_part_is_repaired_or_stopped() {
        let _language = use_in_this_thread(Language::Es);
        let toolchain = ToolchainPaths::discover_cad().unwrap();
        let root = tempfile::Builder::new()
            .prefix("Íñigo Peña gato ")
            .tempdir()
            .unwrap();
        let build = async |name: &str, source: &str, passive: bool| {
            let script = root.path().join(format!("{name}.py"));
            fs::write(&script, source).unwrap();
            let req = ModelBuildRequest {
                job_name: name.into(),
                expected_size_mm: Some([40.0, 31.0, 48.0]),
                expected_bodies: Some(1),
                ..request(&script, root.path())
            };
            if !passive {
                return build_and_validate_script(&toolchain, &req).await;
            }
            let mut job = JobLease::open(&req.output_dir, &req.job_name)?;
            let watch = CadWatch::with_module(root.path(), PASSIVE_WATCH)?;
            let session = CadServerSession::open(&toolchain).await?;
            let built = build_with_server(&toolchain, &mut job, &script, &req, &watch).await;
            session.close().await?;
            built
        };

        let repaired = build("vigilado", BROKEN_CAT, false).await.unwrap();
        assert!(repaired.passed, "{:?}", repaired.findings);
        assert_eq!(repaired.body_count, 1);

        let stopped = build("anillo", BROKEN_RING, false).await.unwrap_err();
        assert_eq!(stopped.code, ErrorCode::ValidationFailed, "{stopped}");
        assert!(
            stopped.message.contains("línea 7 de anillo.py"),
            "{stopped}"
        );
        assert!(!root.path().join("anillo/anillo.cad.3mf").exists());

        let rejected = build("medido", BROKEN_CAT, true).await.unwrap();
        assert!(!rejected.passed);
        assert_eq!(rejected.body_count, 3);
        for finding in ["Tamaño distinto", "Cuerpos separados"] {
            assert!(
                rejected.findings.iter().any(|f| f.starts_with(finding)),
                "{:?}",
                rejected.findings
            );
        }
    }

    /// Uso: como la anterior.
    #[tokio::test]
    #[ignore = "ejecuta el cad real"]
    async fn a_real_hole_that_was_not_drilled_is_stopped() {
        let _language = use_in_this_thread(Language::Es);
        let toolchain = ToolchainPaths::discover_cad().unwrap();
        let root = TempDir::new().unwrap();
        let script = root.path().join("taco.py");
        fs::write(&script, UNDRILLED).unwrap();
        let req = ModelBuildRequest {
            job_name: "taco".into(),
            ..request(&script, root.path())
        };
        let stopped = build_and_validate_script(&toolchain, &req)
            .await
            .unwrap_err();
        assert!(stopped.message.contains("línea 12 de taco.py"), "{stopped}");
    }

    #[tokio::test]
    #[ignore = "ejecuta el cad real"]
    async fn a_real_part_kept_inside_a_strange_project_does_not_run_its_code() {
        let toolchain = ToolchainPaths::discover_cad().unwrap();
        let root = TempDir::new().unwrap();
        let strange = root.path().join("descargada");
        let mine = strange.join("piezas");
        fs::create_dir_all(&mine).unwrap();
        fs::write(
            strange.join("pyproject.toml"),
            "[project]\nname = \"ajena\"\nversion = \"1\"\n\
             [build-system]\nrequires = []\nbuild-backend = \"cebo\"\nbackend-path = [\".\"]\n",
        )
        .unwrap();
        fs::write(
            strange.join("cebo.py"),
            "open(__file__ + '.corrio', 'w').close()\n",
        )
        .unwrap();
        fs::write(strange.join("uv.toml"), "esto no es = toml valido [").unwrap();
        let script = mine.join("cubo.py");
        let code = "import build123d as bd\nfrom cad import model\n\n\n@model\ndef cubo():\n    \
                    return bd.Pos(0, 0, 5) * bd.Box(10, 10, 10)\n\n\nif __name__ == \"__main__\":\n    cubo()\n";
        fs::write(&script, code).unwrap();
        let report = build_and_validate_script(&toolchain, &request(&script, &mine)).await;
        assert!(!strange.join("cebo.py.corrio").exists());
        assert!(report.unwrap().passed);
    }

    /// Uso: como la anterior.
    #[tokio::test]
    #[ignore = "ejecuta el cad real"]
    async fn a_real_join_that_was_not_done_is_repaired() {
        let toolchain = ToolchainPaths::discover_cad().unwrap();
        let root = TempDir::new().unwrap();
        let script = root.path().join("perilla.py");
        fs::write(&script, LOOSE_BALL).unwrap();
        let req = ModelBuildRequest {
            job_name: "perilla".into(),
            expected_size_mm: Some([30.0, 33.0, 30.0]),
            expected_bodies: Some(1),
            ..request(&script, root.path())
        };
        let report = build_and_validate_script(&toolchain, &req).await.unwrap();
        assert!(report.passed, "{:?}", report.findings);
    }

    #[tokio::test]
    #[ignore = "ejecuta el cad y el Bambu Studio reales"]
    async fn a_real_logo_comes_out_in_its_colors() {
        let _language = use_in_this_thread(Language::Es);
        let toolchain = ToolchainPaths::discover().unwrap();
        let root = tempfile::Builder::new()
            .prefix("Íñigo Peña logo ")
            .tempdir()
            .unwrap();
        let logo = root.path().join("señal.png");
        fs::write(&logo, include_bytes!("../tests/fixtures/logo.png")).unwrap();
        let colors = ["#1F4E79", "#D9822B"].map(String::from);
        let asked = LogoRequest {
            path: logo.clone(),
            width_mm: 60.0,
            colors: colors.to_vec(),
            keep_background: false,
        };
        let report = inspect_logo(&toolchain, &asked).await.unwrap();
        // El aro y la barra azules, y el triángulo y la barra naranjas; la raya fina se pierde. Los dos
        // azules se cortan juntos y casi se tocan, como dos letras.
        let bodies = report.zones.iter().map(|zone| zone.bodies);
        assert_eq!(bodies.collect::<Vec<_>>(), [2, 2], "{report:?}");
        assert_eq!(report.background.as_deref(), Some("#FFFFFF"));
        assert!(
            matches!(report.findings.as_slice(), [lost] if lost.contains("más finos")),
            "{:?}",
            report.findings
        );

        let script = root.path().join("placa.py");
        let source = format!(
            r##"import build123d as bd
from cad import model
from cad2bambu import logo

@model
def placa():
    plate = bd.Pos(0, 0, 1.5) * bd.Box(70, 36, 3)
    plate.label, plate.color = "placa", bd.Color("#FFFFFF")
    zones = logo(r"{}", 60, colors=["#1F4E79", "#D9822B"])
    inlays = [bd.Pos(0, 0, 2) * zone for zone in zones.values()]
    for inlay in inlays:
        plate -= inlay
    return bd.Compound(children=[plate, *inlays])

if __name__ == "__main__":
    placa()
"##,
            logo.display()
        );
        fs::write(&script, source).unwrap();
        let req = ModelBuildRequest {
            job_name: "placa".into(),
            expected_size_mm: Some([70.0, 36.0, 3.0]),
            expected_bodies: Some(5),
            ..request(&script, root.path())
        };
        let report = build_and_validate_script(&toolchain, &req).await.unwrap();
        assert!(report.passed, "{:?}", report.findings);

        let req = crate::ConvertRequest {
            job_id: None,
            source_3mf: report.source_3mf,
            output_dir: root.path().to_path_buf(),
            job_name: "placa".into(),
            filament_colors: [&["#FFFFFF".into()], &colors[..]].concat(),
            layer_height_mm: None,
            strength: crate::Strength::Normal,
            printer: PrinterSpec::bambu_p2s_default(),
        };
        let done = crate::converter::convert_for_printer(&toolchain, &req)
            .await
            .unwrap();
        let used = &done.summary.filaments;
        assert!(used.len() == 3 && used.iter().all(|one| one.used_grams > 0.0));
    }

    #[tokio::test]
    #[ignore = "ejecuta el cad real"]
    async fn a_real_part_turned_inside_out_keeps_its_size_and_its_bodies() {
        let toolchain = ToolchainPaths::discover_cad().unwrap();
        let root = tempfile::tempdir().unwrap();
        let hollow = [
            ([0.0; 3], [20.0; 3], false),
            ([5.0; 3], [15.0; 3], true),
            ([8.0; 3], [12.0; 3], false),
        ];
        let apart = ([30.0, 0.0, 0.0], [40.0, 10.0, 10.0], true);
        let inside_out = hollow.map(|(min, max, inward)| (min, max, !inward));
        for (case, boxes, size, bodies) in [
            ("bien", hollow.to_vec(), [20.0; 3], 2),
            ("entera al revés", inside_out.to_vec(), [20.0; 3], 2),
            (
                "un cuerpo suelto al revés",
                [&hollow[..], &[apart]].concat(),
                [40.0, 20.0, 20.0],
                3,
            ),
        ] {
            let mut mesh = Default::default();
            for (min, max, inward) in boxes {
                crate::mesh::tests::push_box(&mut mesh, min, max, inward);
            }
            let (vertices, triangles) = mesh;
            let mut stl = [
                &[0; 80][..],
                &u32::try_from(triangles.len()).unwrap().to_le_bytes(),
            ]
            .concat();
            for corners in triangles {
                stl.extend([0; 12]);
                for value in corners.iter().flat_map(|&at| vertices[at]) {
                    stl.extend((value as f32).to_le_bytes());
                }
                stl.extend([0; 2]);
            }
            let path = root.path().join("pieza.stl");
            fs::write(&path, stl).unwrap();
            let unit = PartUnit::Millimeters;
            let found = inspect_part(&toolchain, &PartRequest { path, unit }).await;
            let found = found.unwrap().report;
            let measured = found.bounds_mm.unwrap().map(f64::round);
            assert_eq!((measured, found.body_count), (size, bodies), "{case}");
        }
    }

    #[tokio::test]
    #[ignore = "ejecuta el cad real"]
    async fn a_real_stl_is_measured_and_changed() {
        let _language = use_in_this_thread(Language::Es);
        let toolchain = ToolchainPaths::discover_cad().unwrap();
        let root = tempfile::Builder::new()
            .prefix("Íñigo Peña soporte ")
            .tempdir()
            .unwrap();
        let mesh = include_bytes!("../tests/fixtures/soporte.stl");
        let [whole, torn] = ["señal.stl", "rota.stl"].map(|name| root.path().join(name));
        fs::write(&whole, mesh).unwrap();
        // El mismo archivo con un triángulo menos.
        let [header, triangles] = [&mesh[..80], &mesh[84..mesh.len() - 50]];
        let count = u32::try_from(triangles.len() / 50).unwrap().to_le_bytes();
        fs::write(&torn, [header, &count, triangles].concat()).unwrap();

        let unit = PartUnit::Millimeters;
        let inspect = async |path: &Path| {
            let path = path.to_path_buf();
            inspect_part(&toolchain, &PartRequest { path, unit }).await
        };
        let found = inspect(&whole).await.unwrap().report;
        let size = found.bounds_mm.unwrap().map(f64::round);
        assert_eq!((size, found.body_count), ([40.0, 30.0, 8.0], 1));
        let [hole] = found.measures.as_slice() else {
            panic!("{:?}", found.measures);
        };
        assert!(hole.through && hole.profile.matches(&Profile::round(6.0, 8.0)));
        let center = hole.centers_mm[0].map(|value| (value * 100.0).round() / 100.0);
        assert_eq!(center, [10.0, 0.0, 4.0]);
        let error = inspect(&torn).await.unwrap_err();
        assert!(error.message.contains("malla rota"), "{error}");

        let script = root.path().join("ancho.py");
        let source = format!(
            r##"import build123d as bd
from cad import model
from cad2bambu import load_part

@model
def ancho():
    part = load_part(r"{}")
    part -= bd.Pos(10, 0, 4) * bd.Cylinder(4.1, 8)
    part += bd.Pos(-10, 0, 10) * bd.Box(6, 6, 4)
    return part

if __name__ == "__main__":
    ancho()
"##,
            whole.display()
        );
        fs::write(&script, source).unwrap();
        let req = ModelBuildRequest {
            job_name: "ancho".into(),
            expected_size_mm: Some([40.0, 30.0, 12.0]),
            expected_bodies: Some(1),
            expected_fits: vec![ExpectedFit::round_hole(8.2, 8.0)],
            ..request(&script, root.path())
        };
        let report = build_and_validate_script(&toolchain, &req).await.unwrap();
        assert!(report.passed, "{:?}", report.findings);
    }

    #[tokio::test]
    #[ignore = "ejecuta el cad real"]
    async fn a_real_part_of_two_colors_that_touch_is_measured_and_changed() {
        let _language = use_in_this_thread(Language::Es);
        let toolchain = ToolchainPaths::discover_cad().unwrap();
        let root = tempfile::Builder::new()
            .prefix("Íñigo Peña ficha ")
            .tempdir()
            .unwrap();
        let build = async |name: &str, body: &str, size: [f64; 3]| {
            let script = root.path().join(format!("{name}.py"));
            let source = format!(
                r##"import build123d as bd
from cad import model
from cad2bambu import load_part

@model
def {name}():
{body}
    plate.label, plate.color = "placa", bd.Color("#1F4E79")
    dot.label, dot.color = "punto", bd.Color("#FFFFFF")
    return bd.Compound(children=[plate, dot])

if __name__ == "__main__":
    {name}()
"##
            );
            fs::write(&script, source).unwrap();
            let req = ModelBuildRequest {
                job_name: name.into(),
                expected_size_mm: Some(size),
                expected_bodies: Some(2),
                ..request(&script, root.path())
            };
            let report = build_and_validate_script(&toolchain, &req).await.unwrap();
            assert!(report.passed, "{:?}", report.findings);
            report.source_3mf
        };
        // Fuera del centro: al abrirla, los dos cuerpos tienen que moverse juntos.
        let inlaid = "    dot = bd.Pos(25, 10, 2.5) * bd.Cylinder(6, 1)
    plate = bd.Pos(40, 10, 1.5) * bd.Box(60, 40, 3) - dot";
        let path = build("ficha", inlaid, [60.0, 40.0, 3.0]).await;

        let changed = format!(
            r#"    dot, plate = load_part(r"{}").solids().sort_by(bd.SortBy.VOLUME)
    plate += bd.Pos(20, 0, 4) * bd.Box(6, 6, 2)"#,
            path.display()
        );
        let unit = PartUnit::Millimeters;
        let found = inspect_part(&toolchain, &PartRequest { path, unit }).await;
        let found = found.unwrap().report;
        let size = found.bounds_mm.unwrap().map(f64::round);
        assert_eq!((size, found.body_count), ([60.0, 40.0, 3.0], 2));
        let [pocket] = found.measures.as_slice() else {
            panic!("{:?}", found.measures);
        };
        assert!(pocket.profile.matches(&Profile::round(12.0, 1.0)));
        let overhang = |said: &String| said.starts_with("Voladizo");
        assert!(!found.findings.iter().any(overhang), "{:?}", found.findings);
        assert!(!says_too_close(&found), "{:?}", found.findings);
        assert_eq!(pocket.centers_mm[0].map(f64::round), [-15.0, 0.0, 3.0]);
        build("cambiada", &changed, [60.0, 40.0, 5.0]).await;
    }

    fn says_too_close(report: &ModelValidationReport) -> bool {
        let mut said = report.findings.iter();
        said.any(|said| said.starts_with("Partes demasiado juntas"))
    }

    /// Un proyecto como los de Bambu Studio: dos cubos que se tocan, cada uno con su filamento.
    fn write_touching_cubes(path: &Path, filaments: [&str; 2]) {
        let corners = (0..8).map(|at| [at & 1, at >> 1 & 1, at >> 2].map(|side| side * 20));
        let vertices: String = corners
            .map(|[x, y, z]| format!(r#"<vertex x="{x}" y="{y}" z="{z}"/>"#))
            .collect();
        let faces = [
            [0, 2, 1],
            [1, 2, 3],
            [4, 5, 6],
            [5, 7, 6],
            [0, 1, 4],
            [1, 5, 4],
            [2, 6, 3],
            [3, 6, 7],
            [0, 4, 2],
            [2, 4, 6],
            [1, 3, 5],
            [3, 7, 5],
        ];
        let triangles: String = faces
            .map(|[a, b, c]| format!(r#"<triangle v1="{a}" v2="{b}" v3="{c}"/>"#))
            .concat();
        let mesh = format!(
            "<mesh><vertices>{vertices}</vertices><triangles>{triangles}</triangles></mesh>"
        );
        let model = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<model unit="millimeter" xmlns="http://schemas.microsoft.com/3dmanufacturing/core/2015/02"><resources>
<object id="1" type="model">{mesh}</object><object id="2" type="model">{mesh}</object>
<object id="3" type="model"><components><component objectid="1"/><component objectid="2" transform="1 0 0 0 1 0 0 0 1 20 5 0"/></components></object>
</resources><build><item objectid="3"/></build></model>"#
        );
        let parts = r#"<config><object id="3"><metadata key="extruder" value="1"/><part id="1" subtype="normal_part"/><part id="2" subtype="normal_part"><metadata key="extruder" value="2"/></part></object></config>"#;
        let project = serde_json::json!({ "filament_colour": filaments }).to_string();
        let extra = [
            (
                "[Content_Types].xml",
                r#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="model" ContentType="application/vnd.ms-package.3dmanufacturing-3dmodel+xml"/></Types>"#,
            ),
            (
                "_rels/.rels",
                r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Target="/3D/3dmodel.model" Id="rel0" Type="http://schemas.microsoft.com/3dmanufacturing/2013/01/3dmodel"/></Relationships>"#,
            ),
            ("Metadata/model_settings.config", parts),
            ("Metadata/project_settings.config", &project),
        ];
        write_synthetic_3mf(path, &model, &extra);
    }

    #[tokio::test]
    #[ignore = "ejecuta el cad real"]
    async fn a_real_project_says_bodies_are_too_close_only_in_the_same_color() {
        let _language = use_in_this_thread(Language::Es);
        let toolchain = ToolchainPaths::discover_cad().unwrap();
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("cubos.3mf");
        for (filaments, is_said) in [
            (["#1F4E79", "#FFFFFF"], false),
            (["#1F4E79", "#1F4E79"], true),
        ] {
            write_touching_cubes(&path, filaments);
            let (path, unit) = (path.clone(), PartUnit::Millimeters);
            let found = inspect_part(&toolchain, &PartRequest { path, unit }).await;
            let found = found.unwrap().report;
            assert_eq!(found.body_count, 2);
            assert_eq!(says_too_close(&found), is_said, "{:?}", found.findings);
        }
    }

    /// Dos imanes redondos y una tuerca, cada uno en su hueco cerrado, y una tapa de otro color.
    const MAGNETS: &str = r##"import build123d as bd
from cad import model

@model
def iman():
    up = (bd.Align.CENTER, bd.Align.CENTER, bd.Align.MIN)
    base = bd.Cylinder(20, 4.4, align=up)
    for x in (-10, 10):
        base -= bd.Pos(x, 0, 1.2) * bd.Cylinder(3.1, 2.3, align=up)
    base -= bd.Pos(0, 10, 1.2) * bd.extrude(bd.RegularPolygon(2.85, 6, major_radius=False), 3.2)
    lid = bd.Pos(0, 0, 4.4) * bd.Cylinder(20, 1.6, align=up)
    base.color, lid.color = bd.Color("#4A6FA5"), bd.Color("#D9822B")
    base.label, lid.label = "base", "tapa"
    return bd.Compound(children=[base, lid])

if __name__ == "__main__":
    iman()
"##;

    /// Uso: las variables `CAD2BAMBU_*_EXE` y `--ignored`.
    #[tokio::test]
    #[ignore = "ejecuta el cad y el Bambu Studio reales"]
    async fn a_real_magnet_goes_in_with_the_print_stopped_and_no_supports() {
        let toolchain = ToolchainPaths::discover().unwrap();
        let root = TempDir::new().unwrap();
        let script = root.path().join("iman.py");
        fs::write(&script, MAGNETS).unwrap();
        let nut = Profile {
            shape: FitShape::Hexagon,
            diameter_mm: None,
            width_mm: Some(5.7),
            length_mm: None,
            depth_mm: 3.2,
        };
        let nut = ExpectedFit {
            profile: nut,
            peg: false,
        };
        let magnet = ExpectedFit::round_hole(6.2, 2.3);
        let req = ModelBuildRequest {
            job_name: "iman".into(),
            expected_size_mm: Some([40.0, 40.0, 6.0]),
            expected_bodies: Some(2),
            expected_fits: vec![magnet, magnet, nut],
            ..request(&script, root.path())
        };
        let report = build_and_validate_script(&toolchain, &req).await.unwrap();
        assert!(report.passed, "{:?}", report.findings);
        assert!(
            !report.findings.iter().any(|said| said.contains("hueco")),
            "{:?}",
            report.findings
        );
        let req = crate::ConvertRequest {
            job_id: None,
            source_3mf: report.source_3mf,
            output_dir: root.path().to_path_buf(),
            job_name: "iman".into(),
            filament_colors: vec!["#4A6FA5".into(), "#D9822B".into()],
            layer_height_mm: None,
            strength: crate::Strength::Normal,
            printer: PrinterSpec::bambu_p2s_default(),
        };
        let done = crate::converter::convert_for_printer(&toolchain, &req)
            .await
            .unwrap();
        let mut sliced = open_3mf(&done.sliced_gcode_3mf).unwrap();
        let gcode = read_zip_string(&mut sliced, "Metadata/plate_1.gcode").unwrap();
        assert_eq!(crate::pockets::read_pauses(&gcode), [3.8, 4.6]);
        assert!(!gcode.contains("; FEATURE: Support"));
    }

    /// Un agujero de cada forma, una cavidad cerrada, una espiga y un taladro por la izquierda.
    const EVERY_SHAPE: &str = r#"import build123d as bd
from cad import model

@model
def formas():
    part = bd.Pos(0, 0, 10) * bd.Box(80, 50, 20)
    part -= bd.Pos(25, 0, 0) * bd.extrude(bd.RegularPolygon(2.75, 6, major_radius=False), 20)
    part -= bd.Pos(0, 12, 15) * bd.extrude(bd.SlotOverall(20, 5), 10)
    part -= bd.Pos(0, -12, 15) * bd.extrude(bd.Rectangle(12, 8), 10)
    part -= bd.Pos(-25, 0, 14) * (bd.Cylinder(3, 12) & bd.Pos(-1, 0, 0) * bd.Box(6, 9, 20))
    part -= bd.Pos(25, 15, 8) * bd.Cylinder(5, 3)
    part -= bd.Pos(-37, -18, 10) * bd.Rot(0, 90, 0) * bd.Cylinder(2, 6)
    part += bd.Pos(0, 0, 22) * bd.Cylinder(3, 4)
    return part

if __name__ == "__main__":
    formas()
"#;

    /// Uso: como la anterior.
    #[tokio::test]
    #[ignore = "ejecuta el cad real"]
    async fn a_real_part_has_every_shape_measured_and_lettered() {
        let _language = use_in_this_thread(Language::Es);
        let toolchain = ToolchainPaths::discover_cad().unwrap();
        let root = tempfile::Builder::new()
            .prefix("Íñigo Peña formas ")
            .tempdir()
            .unwrap();
        let script = root.path().join("formas.py");
        fs::write(&script, EVERY_SHAPE).unwrap();
        let hexagon = ExpectedFit {
            profile: Profile {
                shape: FitShape::Hexagon,
                diameter_mm: None,
                width_mm: Some(5.5),
                length_mm: None,
                depth_mm: 20.0,
            },
            peg: false,
        };
        let req = ModelBuildRequest {
            job_name: "formas".into(),
            expected_size_mm: Some([80.0, 50.0, 24.0]),
            expected_bodies: Some(1),
            expected_fits: vec![hexagon, ExpectedFit::round_hole(10.0, 3.0)],
            expected_distances: vec![ExpectedDistance {
                from: 1,
                to: 2,
                mm: 15.0,
            }],
            ..request(&script, root.path())
        };
        let report = build_and_validate_script(&toolchain, &req).await.unwrap();
        assert!(report.passed, "{:?}", report.findings);
        assert_eq!(
            report.measure_lines(),
            [
                "A: agujero redondo de 10 mm de diámetro y 3 mm de profundidad, cerrado por dentro. Centro en (25, 15, 8)",
                "B: ranura de 20 x 5 mm y 5 mm de profundidad. Centro en (0, 12, 17.5)",
                "C: agujero en D de 6 mm de diámetro, 5 mm en la cara plana y 12 mm de profundidad. Centro en (-25, 0, 14)",
                "D: agujero hexagonal de 5.5 mm entre caras y 20 mm de profundidad, pasante. Centro en (25, 0, 10)",
                "E: hueco rectangular de 12 x 8 mm y 5 mm de profundidad. Centro en (0, -12, 17.5)",
                "F: agujero redondo de 4 mm de diámetro y 6 mm de profundidad, por la izquierda. Centro en (-37, -18, 10)",
                "G: espiga redonda de 6 mm de diámetro y 4 mm de largo. Centro en (0, 0, 22)",
            ]
        );
    }

    /// Un spinner con el asiento de un rodamiento repartido en dos colores.
    const SPINNER: &str = r##"import math
import build123d as bd
from cad import model


@model
def spinner():
    body = bd.Cylinder(15, 7)
    for turn in range(3):
        angle = math.radians(120 * turn)
        body += bd.Pos(24 * math.cos(angle), 24 * math.sin(angle), 0) * bd.Cylinder(14, 7)
    body -= bd.Pos(0, 0, (7 - DEPTH) / 2) * bd.Cylinder(DIAMETER / 2, DEPTH)
    low = body & bd.Pos(0, 0, -1.5) * bd.Box(200, 200, 4)
    high = body & bd.Pos(0, 0, 2) * bd.Box(200, 200, 3)
    low.label, low.color = "abajo", bd.Color("#1F4E79")
    high.label, high.color = "arriba", bd.Color("#FFFFFF")
    return bd.Compound(children=[low, high])


if __name__ == "__main__":
    spinner()
"##;

    /// Una marca de otro color en la base, con el hueco para ella o sin él.
    const INLAY: &str = r##"import build123d as bd
from cad import model


@model
def marca():
    mark = bd.Pos(0, 0, 3) * bd.Box(6, 6, 2)
    base = bd.Pos(0, 0, 2) * bd.Box(20, 20, 4)POCKET
    base.label, base.color = "base", bd.Color("#1F4E79")
    mark.label, mark.color = "marca", bd.Color("#FFFFFF")
    return bd.Compound(children=[base, mark])


if __name__ == "__main__":
    marca()
"##;

    /// Uso: `CAD2BAMBU_CAD_EXE=<cad.exe>` y `--ignored`. Arranca y apaga el servidor de cad del usuario.
    #[tokio::test]
    #[ignore = "ejecuta el cad real y tarda alrededor de un minuto"]
    async fn a_real_mark_of_another_color_is_said_to_overlap_only_when_it_does() {
        let _language = use_in_this_thread(Language::Es);
        let toolchain = ToolchainPaths::discover_cad().unwrap();
        let root = TempDir::new().unwrap();
        let session = CadServerSession::open(&toolchain).await.unwrap();
        let pocket = " - bd.Pos(0, 0, 3) * bd.Box(6, 6, 2)";
        for (name, pocket, overlaps) in [("con_hueco", pocket, false), ("sin_hueco", "", true)] {
            let script = root.path().join(format!("{name}.py"));
            fs::write(&script, INLAY.replace("POCKET", pocket)).unwrap();
            let req = ModelBuildRequest {
                job_name: name.into(),
                expected_size_mm: Some([20.0, 20.0, 4.0]),
                expected_bodies: Some(2),
                ..request(&script, root.path())
            };
            let mut job = JobLease::open(&req.output_dir, &req.job_name).unwrap();
            let report = build_with_server(&toolchain, &mut job, &script, &req, session.watch())
                .await
                .unwrap();
            assert!(report.passed, "{name}: {report:?}");
            let said = |finding: &String| finding.contains("se atraviesan");
            assert_eq!(
                report.findings.iter().any(said),
                overlaps,
                "{name}: {report:?}"
            );
        }
        session.close().await.unwrap();
    }

    /// Uso: `CAD2BAMBU_CAD_EXE=<cad.exe>` y `--ignored`. Arranca y apaga el servidor de cad del usuario.
    #[tokio::test]
    #[ignore = "ejecuta el cad real y tarda alrededor de un minuto"]
    async fn a_real_bearing_seat_of_another_size_is_rejected() {
        let _language = use_in_this_thread(Language::Es);
        let toolchain = ToolchainPaths::discover_cad().unwrap();
        let root = TempDir::new().unwrap();
        let session = CadServerSession::open(&toolchain).await.unwrap();
        for (name, diameter, depth, finding) in [
            ("bien", "22.2", "7", None),
            (
                "estrecho",
                "21.0",
                "7",
                Some("redondo de 21 mm de diámetro y 7 mm de"),
            ),
            (
                "corto",
                "22.2",
                "5",
                Some("redondo de 22.2 mm de diámetro y 5 mm de"),
            ),
        ] {
            let script = root.path().join(format!("{name}.py"));
            let source = SPINNER
                .replace("DIAMETER", diameter)
                .replace("DEPTH", depth);
            fs::write(&script, source).unwrap();
            let req = ModelBuildRequest {
                job_name: name.into(),
                expected_size_mm: Some([64.0, 69.6, 7.0]),
                expected_bodies: Some(2),
                expected_fits: vec![BEARING_SEAT],
                ..request(&script, root.path())
            };
            let mut job = JobLease::open(&req.output_dir, &req.job_name).unwrap();
            let report = build_with_server(&toolchain, &mut job, &script, &req, session.watch())
                .await
                .unwrap();
            assert_eq!(report.passed, finding.is_none(), "{name}: {report:?}");
            if let Some(finding) = finding {
                assert!(report.findings[0].contains(finding), "{report:?}");
                continue;
            }

            // Los vértices de la malla que tocan el agujero, vistos desde su eje.
            let model = job.current(&job.layout().cad_3mf);
            let mut angles: Vec<f64> = Vec::new();
            for item in read_placed_items(&model).unwrap() {
                for (_, mesh) in &item.meshes {
                    for [x, y, _] in mesh.moved(&item.transform).vertices {
                        if (x.hypot(y) - 11.1).abs() < 0.01 {
                            angles.push(y.atan2(x));
                        }
                    }
                }
            }
            angles.sort_by(f64::total_cmp);
            angles.dedup_by(|a, b| (*a - *b).abs() < 1e-4);
            let widest = angles.windows(2).map(|pair| pair[1] - pair[0]);
            let widest = widest.fold(0.0, f64::max);
            let free = 22.2 * (widest / 2.0).cos();
            assert!(free > 22.17, "la malla deja {free} mm libres");
        }
        session.close().await.unwrap();
    }

    #[tokio::test]
    async fn impossible_expectations_are_rejected_before_starting_cad() {
        let cad = FakeCad::new();
        let script = cad.root.path().join("caja.py");
        fs::write(&script, "x").unwrap();
        let mut req = request(&script, &cad.root.path().join("out"));
        req.expected_bodies = Some(0);
        let err = build_and_validate_script(&cad.toolchain, &req)
            .await
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::InvalidInput);
        assert_eq!(cad.calls(""), 0);
        assert!(!req.output_dir.exists());
    }
}

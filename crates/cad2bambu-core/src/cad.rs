use crate::cad_cli::{CAD_FIRST_USE_TIMEOUT, CAD_TIMEOUT, CadOutput, run_cad, run_cad_with};
use crate::cad_server::CadServerSession;
use crate::cad_watch::{CadWatch, PartBuilder, not_watched};
use crate::expected::{expected_geometry_findings, validate_expected_geometry};
use crate::job::{EXTRA_VIEWS, JobLayout, absolute, remove_if_present, validate_job_name};
use crate::mesh::count_bodies;
use crate::prepare::CAD_FIRST_USE_MB;
use crate::profiles::format_dim;
use crate::{
    CoreError, ErrorCode, ModelBuildRequest, ModelValidationReport, PrinterSpec, ToolchainPaths, tr,
};
use quick_xml::events::Event;
use quick_xml::{Reader, XmlVersion};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::SystemTime;
use tempfile::Builder;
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
    validate_job_name(&req.job_name)?;
    validate_expected_geometry(req.expected_size_mm, req.expected_bodies)?;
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
                es: "Ejecuta ToolchainPaths::discover o instala text-to-cad.",
                en: "Run ToolchainPaths::discover or install text-to-cad.",
            ),
        ));
    }
    let layout = JobLayout::create(&req.output_dir, &req.job_name)?;

    let server = CadServerSession::open(toolchain).await?;
    let built = build_with_server(toolchain, &layout, &script, req, server.watch()).await;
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

async fn build_with_server(
    toolchain: &ToolchainPaths,
    layout: &JobLayout,
    script: &Path,
    req: &ModelBuildRequest,
    watch: &CadWatch,
) -> Result<ModelValidationReport, CoreError> {
    let printer = &req.printer;
    // Se prepara aparte, dentro de la carpeta del trabajo, y se publica completo al final.
    let stage = Builder::new()
        .prefix(".cad2bambu-")
        .tempdir_in(&layout.dir)
        .map_err(crate::threemf::io_err)?;
    let staged = |path: &Path| stage.path().join(path.file_name().unwrap_or_default());
    let staged_3mf = staged(&layout.cad_3mf);
    let source_arg = staged_3mf.to_string_lossy().into_owned();

    let script_target = &layout.project_3mf;
    let before = modified(script_target);
    let run = run_cad_with(
        toolchain,
        &["run", &script.to_string_lossy()],
        &layout.dir,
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
    if models.is_empty() {
        let printed = run
            .stdout
            .lines()
            .rev()
            .map(str::trim)
            .find(|line| !line.is_empty())
            .filter(|line| line.to_ascii_lowercase().ends_with(".3mf"))
            .map(|line| layout.dir.join(line))
            .filter(|path| path.is_file());
        let written = is_updated(before, modified(script_target)).then(|| script_target.clone());
        let exported = printed.or(written).ok_or_else(|| {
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
        })?;
        watched.require(PartBuilder::Script)?;
        fs::copy(&exported, &staged_3mf).map_err(crate::threemf::io_err)?;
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
            &["model", "export", &model.id, &source_arg],
            &layout.dir,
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
    let mut views = vec![("iso", layout.preview_png.clone())];
    views.extend(
        EXTRA_VIEWS
            .iter()
            .map(|view| (*view, layout.view_png(view))),
    );
    let [iso, front, right, top] = [0, 1, 2, 3].map(|index| {
        let (camera, target) = &views[index];
        snapshot(toolchain, layout, &source_arg, camera, staged(target))
    });
    let (dfm, ..) = tokio::try_join!(
        run_cad(toolchain, &dfm_args, &layout.dir, CAD_FIRST_USE_TIMEOUT),
        iso,
        front,
        right,
        top
    )?;

    let (dfm_passed, dfm_findings) = interpret_dfm_output(&dfm)?;
    let geom = inspect_3mf_geometry(&staged_3mf, printer)?;
    let mut findings = geom.findings;
    findings.extend(dfm_findings);
    let missing = expected_geometry_findings(
        req.expected_size_mm,
        req.expected_bodies,
        geom.bounds_mm,
        geom.body_count,
    );
    let passed = geom.fits_bed
        && geom.has_closed_mesh
        && geom.object_count > 0
        && dfm_passed
        && missing.is_empty();
    findings.splice(0..0, missing);

    // El manifiesto describe una conversión anterior a este modelo.
    remove_if_present(&layout.manifest_json)?;
    let snapshot_paths: Vec<PathBuf> = views.into_iter().map(|(_, path)| path).collect();
    for target in snapshot_paths.iter().chain([&layout.cad_3mf]) {
        fs::rename(staged(target), target).map_err(|e| {
            CoreError::new(
                ErrorCode::IoError,
                tr!(
                    es: "No se pudo guardar {}: {e}",
                    en: "Could not save {}: {e}",
                    target.display(),
                ),
                tr!(
                    es: "Cierra cualquier aplicación que tenga abierto el archivo.",
                    en: "Close any application that has the file open.",
                ),
            )
        })?;
    }

    Ok(ModelValidationReport {
        passed,
        object_count: geom.object_count,
        object_names: geom.object_names,
        body_count: geom.body_count,
        bounds_mm: geom.bounds_mm,
        fits_bed: geom.fits_bed,
        snapshot_paths,
        findings,
        source_3mf: layout.cad_3mf.clone(),
    })
}

/// Con los 1600 x 1200 que `cad` usa por omisión, las cuatro vistas de una pieza detallada llegan a
/// 1 MB al enviarlas a la IA.
const VIEW_SIZE: [&str; 2] = ["1200", "900"];

async fn snapshot(
    toolchain: &ToolchainPaths,
    layout: &JobLayout,
    source: &str,
    camera: &str,
    target: PathBuf,
) -> Result<(), CoreError> {
    let out = run_cad(
        toolchain,
        &[
            "threemf",
            "snapshot",
            source,
            &target.to_string_lossy(),
            "--camera",
            camera,
            "--width",
            VIEW_SIZE[0],
            "--height",
            VIEW_SIZE[1],
        ],
        &layout.dir,
        CAD_TIMEOUT,
    )
    .await?;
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

fn cad_failed(what: &str, out: &CadOutput, remedy: &str) -> CoreError {
    if out.needs_network() {
        return CoreError::new(
            ErrorCode::ProcessFailed,
            tr!(
                es: "Falta conexión a internet: en el primer uso, cad descarga una sola vez sus componentes (unos {CAD_FIRST_USE_MB} MB). {what} respondió: {}",
                en: "An internet connection is needed: on first use, cad downloads its components once (about {CAD_FIRST_USE_MB} MB). {what} answered: {}",
                out.combined(),
            ),
            tr!(
                es: "Conecta la PC a internet, revisa el proxy o el cortafuegos y repite.",
                en: "Connect the PC to the internet, check the proxy or the firewall, and try again.",
            ),
        );
    }
    CoreError::new(
        ErrorCode::ProcessFailed,
        tr!(
            es: "{what} falló (código {:?}): {}",
            en: "{what} failed (code {:?}): {}",
            out.code,
            out.combined(),
        ),
        remedy,
    )
}

fn modified(path: &Path) -> Option<SystemTime> {
    fs::metadata(path).and_then(|m| m.modified()).ok()
}

fn is_updated(before: Option<SystemTime>, after: Option<SystemTime>) -> bool {
    match (before, after) {
        (None, Some(_)) => true,
        (Some(b), Some(a)) => a > b,
        _ => false,
    }
}

fn interpret_dfm_output(output: &CadOutput) -> Result<(bool, Vec<String>), CoreError> {
    if !output.success() && output.needs_network() {
        return Err(cad_failed("cad threemf dfm", output, ""));
    }
    let mut findings = Vec::new();
    for line in output
        .stdout
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
    {
        if let Ok(val) = serde_json::from_str::<Value>(line) {
            extract_dfm_json_findings(&val, &mut findings);
        } else {
            findings.push(line.to_string());
        }
    }

    if findings.is_empty() && !output.stderr.trim().is_empty() {
        findings.push(output.stderr.trim().to_string());
    }

    match output.code {
        Some(0) => Ok((true, findings)),
        Some(1) => {
            if findings.is_empty() {
                findings.push(tr!(
                    es: "cad threemf dfm reportó un fallo de imprimibilidad.",
                    en: "cad threemf dfm reported a printability failure.",
                ));
            }
            Ok((false, findings))
        }
        Some(3) => {
            if findings.is_empty() {
                findings.push(tr!(
                    es: "cad threemf dfm devolvió estado not_checked (código 3).",
                    en: "cad threemf dfm returned the not_checked status (code 3).",
                ));
            }
            Ok((false, findings))
        }
        _ => Err(cad_failed(
            "cad threemf dfm",
            output,
            &tr!(
                es: "Verifica los argumentos de DFM y que cad esté funcionando.",
                en: "Check the DFM arguments and that cad is working.",
            ),
        )),
    }
}

fn extract_dfm_json_findings(val: &Value, findings: &mut Vec<String>) {
    if let Some(arr) = val.get("findings").and_then(Value::as_array) {
        for item in arr {
            if let Some(msg) = item.as_str() {
                findings.push(msg.to_string());
            } else if let Some(msg) = item.get("message").and_then(Value::as_str) {
                findings.push(msg.to_string());
            } else {
                findings.push(item.to_string());
            }
        }
    }
    if let Some(err) = val.get("error").and_then(Value::as_str)
        && !err.is_empty()
    {
        findings.push(err.to_string());
    }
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

    let mut models: HashMap<String, ParsedModel> = HashMap::new();
    let entry_names: Vec<String> = (0..archive.len())
        .filter_map(|i| {
            archive
                .by_index(i)
                .ok()
                .and_then(|e| e.name().ok().map(|s| s.into_owned()))
        })
        .collect();

    for name in entry_names {
        let normalized = normalize_zip_path(&name);
        if normalized == ROOT_MODEL_PATH
            || (normalized.starts_with("3D/Objects/") && normalized.ends_with(".model"))
        {
            let mut entry = archive.by_name(&name).map_err(|e| {
                CoreError::new(
                    ErrorCode::ArchiveError,
                    tr!(
                        es: "Error al leer {name} en 3MF: {e}",
                        en: "Could not read {name} in the 3MF: {e}",
                    ),
                    tr!(
                        es: "Revisa la integridad del paquete 3MF.",
                        en: "Check that the 3MF package is not damaged.",
                    ),
                )
            })?;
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
        if let Some(obj) = root.objects.get(&item.object_id) {
            if obj.mesh.is_some() || !obj.components.is_empty() {
                object_count += 1;
                object_names.push(
                    obj.name
                        .clone()
                        .unwrap_or_else(|| format!("object_{}", obj.id)),
                );
            }
            traverse_object(
                &models,
                ROOT_MODEL_PATH,
                &item.object_id,
                item.transform,
                &mut HashSet::new(),
                &mut |obj, mesh, transform, scale| accum.add(obj, mesh, transform, scale),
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
        );
        let mut transform = item.transform;
        for offset in &mut transform[9..] {
            *offset *= root.unit_scale_mm;
        }
        let name = root
            .objects
            .get(&item.object_id)
            .and_then(|obj| obj.name.clone());
        PlacedItem {
            name: name.unwrap_or_else(|| format!("object_{}", item.object_id)),
            transform,
            meshes,
        }
    });
    Ok(items.collect())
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
) {
    let key = (model_path.to_string(), object_id.to_string());
    if !ancestors.insert(key.clone()) {
        return;
    }

    if let Some(model) = models.get(model_path)
        && let Some(obj) = model.objects.get(object_id)
    {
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
            );
        }
    }

    ancestors.remove(&key);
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
                            unit_scale_mm = unit_to_mm(&unit);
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
    let object_id = attr_value(e, "objectid")?.unwrap_or_default();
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
    let object_id = attr_value(e, "objectid")?.unwrap_or_default();
    let transform = match attr_value(e, "transform")? {
        Some(raw) => parse_transform(&raw, path)?,
        None => IDENTITY_TRANSFORM,
    };
    Ok(BuildItem {
        object_id,
        transform,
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

fn unit_to_mm(unit: &str) -> f64 {
    match unit.trim().to_ascii_lowercase().as_str() {
        "micron" => 0.001,
        "millimeter" => 1.0,
        "centimeter" => 10.0,
        "inch" => 25.4,
        "foot" => 304.8,
        "meter" => 1000.0,
        _ => 1.0,
    }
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
    use crate::cad_server::tests::FakeCad;
    use crate::cad_watch::tests::{ARMED, BROKEN};
    use crate::lang::{Language, use_in_this_thread};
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
                interpret_dfm_output(&dfm).unwrap_err(),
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
        let out = cad.root.path().join("out");
        let layout = JobLayout::create(&out, "caja").unwrap();
        fs::write(&layout.cad_3mf, "anterior").unwrap();
        let session = cad.session().await;
        let err = build_with_server(
            &cad.toolchain,
            &layout,
            &script,
            &request(&script, &out),
            session.watch(),
        )
        .await
        .unwrap_err();
        session.close().await.unwrap();

        assert!(err.message.contains("token=***"), "{err}");
        assert!(!err.message.contains("s3cr3t"), "{err}");
        assert!(!cad.is_on());
        assert_eq!(fs::read_to_string(&layout.cad_3mf).unwrap(), "anterior");
        assert_eq!(fs::read_dir(&layout.dir).unwrap().count(), 1, "sin restos");
    }

    fn request(script: &Path, out: &Path) -> ModelBuildRequest {
        ModelBuildRequest {
            script_path: script.to_path_buf(),
            output_dir: out.to_path_buf(),
            job_name: "caja".into(),
            printer: PrinterSpec::bambu_p2s_default(),
            expected_size_mm: None,
            expected_bodies: None,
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
    fn copies_inside_one_item_all_count_and_a_cycle_ends() {
        let tmp = TempDir::new().unwrap();
        let path = tmp.path().join("copias.3mf");
        let block = boxes_object(1, &[([0.0; 3], [10.0; 3], false)]);
        let xml = format!(
            r#"<model unit="millimeter" xmlns="http://schemas.microsoft.com/3dmanufacturing/core/2015/02"><resources>{block}<object id="2"><components><component objectid="1"/><component objectid="1" transform="1 0 0 0 1 0 0 0 1 30 0 0"/><component objectid="2"/></components></object></resources><build><item objectid="2"/></build></model>"#
        );
        write_synthetic_3mf(&path, &xml, &[]);

        let report = inspect_3mf_geometry(&path, &PrinterSpec::bambu_p2s_default()).unwrap();
        assert_eq!(report.body_count, 2);
        assert_eq!(report.bounds_mm, Some([40.0, 10.0, 10.0]));
        assert_eq!(read_placed_items(&path).unwrap()[0].meshes.len(), 2);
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
        write_four_bodies(&cad.root.path().join("pieza.3mf"));
        let script = cad.root.path().join("caja.py");
        fs::write(&script, "x").unwrap();
        let mut req = request(&script, &cad.root.path().join("out"));
        adjust(&mut req);
        let layout = JobLayout::create(&req.output_dir, &req.job_name).unwrap();
        let session = cad.session().await;
        let built =
            build_with_server(&cad.toolchain, &layout, &script, &req, session.watch()).await;
        session.close().await.unwrap();
        let state = fs::read_dir(cad.root.path().join("state")).unwrap();
        assert!(
            state.flatten().all(|entry| entry.path().is_file()),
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
        let layout = JobLayout::create(&req.output_dir, &req.job_name).unwrap();
        let session = cad.session().await;
        let err = build_with_server(&cad.toolchain, &layout, &script, &req, session.watch())
            .await
            .unwrap_err();
        session.close().await.unwrap();
        assert_eq!(err.code, ErrorCode::ValidationFailed, "{err}");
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
            fs::create_dir_all(cad.root.path().join("out").join("caja")).unwrap();
            write_four_bodies(&cad.root.path().join("out").join("caja").join("caja.3mf"));
            let err = build(&cad, output, watched, |_| {}).await.unwrap_err();
            assert_eq!(err.code, ErrorCode::ValidationFailed, "{output}: {err}");
            if output != reused {
                let report = build(&cad, output, ARMED, |_| {}).await.unwrap();
                assert!(report.passed, "{output}: {report:?}");
            }
        }
    }

    const BROKEN_CAT: &str = include_str!("../tests/fixtures/gato_defectuoso.py");
    const PASSIVE_WATCH: &str = r#"import os, pathlib
note = pathlib.Path(__file__).with_name(f"{os.getpid()}.jsonl")
note.write_text('{"event": "armed", "worker": true}\n', encoding="utf-8")
"#;

    /// Uso: `CAD2BAMBU_CAD_EXE=<cad.exe>` y `--ignored`. Arranca y apaga el servidor de cad del usuario.
    #[tokio::test]
    #[ignore = "ejecuta el cad real y tarda alrededor de un minuto"]
    async fn the_cat_that_lost_its_body_is_stopped_by_each_defense_alone() {
        let _language = use_in_this_thread(Language::Es);
        let toolchain = ToolchainPaths::discover_cad().unwrap();
        let root = Builder::new().prefix("Íñigo Peña gato ").tempdir().unwrap();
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
            let layout = JobLayout::create(&req.output_dir, &req.job_name).unwrap();
            let watch = CadWatch::with_module(root.path(), PASSIVE_WATCH).unwrap();
            let session = CadServerSession::open(&toolchain).await.unwrap();
            let built = build_with_server(&toolchain, &layout, &script, &req, &watch).await;
            session.close().await.unwrap();
            built
        };

        let stopped = build("vigilado", BROKEN_CAT, false).await.unwrap_err();
        assert_eq!(stopped.code, ErrorCode::ValidationFailed, "{stopped}");
        assert!(stopped.message.contains("línea 10"), "{stopped}");
        assert!(!root.path().join("vigilado/vigilado.cad.3mf").exists());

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

        let mut advised = BROKEN_CAT.to_string();
        for x in ["-5", "5"] {
            advised = advised.replace(
                &format!("bd.Pos({x}, -14, 32) *"),
                &format!("bd.Plane(origin=({x}, -14, 32), z_dir=({x}, -12, 1)).location *"),
            );
        }
        assert_eq!(advised.matches("z_dir").count(), 2);
        let healthy = build("corregido", &advised, false).await.unwrap();
        assert!(healthy.passed, "{:?}", healthy.findings);
        assert_eq!(healthy.body_count, 1);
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

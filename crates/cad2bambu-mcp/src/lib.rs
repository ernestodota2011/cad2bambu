use std::borrow::Cow;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use base64::Engine;
use base64::prelude::BASE64_STANDARD as BASE64;
use cad2bambu_core::{
    ConversionDeliverable, ConversionEngine, ConvertRequest, CoreError, ErrorCode as CoreErrorCode,
    LocalConversionEngine, ModelBuildRequest, ModelValidationReport, Notice, Notifier, PrinterSpec,
    ToolchainPaths, deliver_notice, tr, validate_expected_geometry, validate_filament_colors,
    validate_job_name, validate_layer_height,
};
use cad2bambu_setup::preflight::{
    PreflightConfig, PreflightReport, WindowsSystemProbe, run_preflight,
};
use rmcp::handler::server::common::{reject_cursor, schema_for_input};
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, ErrorCode,
    Implementation, ListToolsResult, PaginatedRequestParams, ServerCapabilities, ServerConfig,
    Tool, ToolAnnotations,
};
use rmcp::service::RequestContext;
use rmcp::{ErrorData, RoleServer, ServerHandler, serve_server};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

// Los comentarios `///` de estos parámetros llegan al modelo como parte del esquema: van en inglés.
#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct CheckEnvironmentParams {
    /// Optional cad2bambu installation folder where OrcaSlicer, uv and cad are checked. Omit it to use the detected installation.
    pub target_install_dir: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct BuildParametricModelParams {
    /// Path to an existing Python build123d/cad script (.py). Mutually exclusive with script_code.
    pub script_path: Option<String>,
    /// Inline Python build123d/cad code; it is saved as <output_dir>/<job_name>.py. Mutually exclusive with script_path.
    pub script_code: Option<String>,
    /// Output folder. The .cad.3mf model and the PNG views are saved in <output_dir>/<job_name>/.
    pub output_dir: String,
    /// Base name of the job: names its folder and its files. If the script builds several models, use the name of the one to deliver.
    pub job_name: String,
    /// Size of the finished part in millimeters as [x, y, z], with all its bodies together. Take it from what the person asked for and, for a side they did not give, from the size you planned before running the script. Never copy it from a result: it is how a part that lost geometry is detected.
    pub expected_size_mm: [f64; 3],
    /// Number of separate solid bodies the finished part must have: 1 if everything is joined, and one more for each part that is not. Each colored part counts as a body, even when it touches another. Take it from what the person asked for, never from a result.
    #[schemars(range(min = 1))]
    pub expected_bodies: usize,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ConvertToBambuP2sParams {
    /// Path to the CAD .3mf model, for example <output_dir>/<job_name>/<job_name>.cad.3mf. Slicer projects are rejected.
    pub source_3mf: String,
    /// Output folder. The .3mf project and the sliced .gcode.3mf are saved in <output_dir>/<job_name>/.
    pub output_dir: String,
    /// Base name of the job: names its folder and its files.
    pub job_name: String,
    /// Filament colors in #RRGGBB format. One color is sliced with Bambu Studio and 2 or more with OrcaSlicer. Each part uses the filament of its own color; parts without a matching color get one by order. At most 20 colors; the result carries a warning when there are more than the user's `cad2bambu filaments` setting (8 by default).
    pub filament_colors: Vec<String>,
    /// Optional layer height in millimeters, from 0.08 to 0.30 for the 0.4 mm nozzle. Defaults to 0.20.
    pub layer_height_mm: Option<f64>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct DesignAndConvertP2sParams {
    /// Inline Python build123d/cad code; it is saved as <output_dir>/<job_name>.py. Mutually exclusive with script_path.
    pub script_code: Option<String>,
    /// Path to an existing Python build123d/cad script (.py). Mutually exclusive with script_code.
    pub script_path: Option<String>,
    /// Output folder. The .cad.3mf, .png, .3mf and .gcode.3mf files are saved in <output_dir>/<job_name>/.
    pub output_dir: String,
    /// Base name of the job: names its folder and its files. If the script builds several models, use the name of the one to deliver.
    pub job_name: String,
    /// Size of the finished part in millimeters as [x, y, z], with all its bodies together. Take it from what the person asked for and, for a side they did not give, from the size you planned before running the script. Never copy it from a result: it is how a part that lost geometry is detected.
    pub expected_size_mm: [f64; 3],
    /// Number of separate solid bodies the finished part must have: 1 if everything is joined, and one more for each part that is not. Each colored part counts as a body, even when it touches another. Take it from what the person asked for, never from a result.
    #[schemars(range(min = 1))]
    pub expected_bodies: usize,
    /// Filament colors in #RRGGBB format. One color is sliced with Bambu Studio and 2 or more with OrcaSlicer. Give each part of the script the color of its filament; parts without a matching color get one by order. At most 20 colors; the result carries a warning when there are more than the user's `cad2bambu filaments` setting (8 by default).
    pub filament_colors: Vec<String>,
    /// Optional layer height in millimeters, from 0.08 to 0.30 for the 0.4 mm nozzle. Defaults to 0.20.
    pub layer_height_mm: Option<f64>,
}

#[derive(Debug, Clone, Serialize)]
struct EnvironmentCheckOutput {
    target_install_dir: PathBuf,
    preflight: PreflightReport,
    toolchain: Option<ToolchainPaths>,
    toolchain_error: Option<String>,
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
                "Checks the 6 Windows requirements (system and free disk space, Visual C++ x64 runtime, an AI client, Bambu Studio with the P2S 0.4 mm profile, the Bambu Studio setup wizard, and the included tools OrcaSlicer, uv and cad) and locates the programs used to model and slice. It changes nothing. Returns the state of each requirement, official links and the manual steps still pending. Use it first on a new PC or when another tool reports that something is missing.",
                true,
            ),
            tool::<BuildParametricModelParams>(
                "build_parametric_model",
                tr!(es: "Compilar y validar modelo CAD", en: "Build and validate a CAD model"),
                "Runs a Python build123d/cad script with the local text-to-cad, saves the model as <output_dir>/<job_name>/<job_name>.cad.3mf with PNG views (iso, front, right and top) to review, and checks that the mesh is closed, printable and fits the Bambu Lab P2S bed (256 x 256 x 256 mm). Give either script_path or script_code. The script must import model with `from cad import model`, declare a function with @model that returns the part and call it at the end. Take expected_size_mm and expected_bodies from what the person asked for, never from the output of the script. Returns the validation result, dimensions, findings, file paths and the four views as images. The first run on a PC downloads the CAD components (about 240 MB) and can take several minutes.",
                false,
            ),
            tool::<ConvertToBambuP2sParams>(
                "convert_to_bambu_p2s",
                tr!(
                    es: "Convertir y laminar .3mf para Bambu Lab P2S",
                    en: "Convert and slice a .3mf for the Bambu Lab P2S",
                ),
                "Turns a CAD .3mf into a .3mf project set up for the Bambu Lab P2S (0.4 mm nozzle, Textured PEI Plate, PLA Basic) and slices it to .gcode.3mf, with Bambu Studio for 1 color or OrcaSlicer for 2 or more. The files are saved in <output_dir>/<job_name>/; nothing is sent to the printer. Returns the file paths, estimated time, grams per filament, filament changes and warnings.",
                false,
            ),
            tool::<DesignAndConvertP2sParams>(
                "design_and_convert_p2s",
                tr!(
                    es: "Diseñar, validar y convertir para Bambu Lab P2S",
                    en: "Design, validate and convert for the Bambu Lab P2S",
                ),
                "Full flow in one call: builds and validates the CAD script (script_code or script_path) and, only if it passes validation and fits the 256 x 256 x 256 mm build volume, creates the .3mf project and the .gcode.3mf for the Bambu Lab P2S in <output_dir>/<job_name>/. If validation fails, it returns the findings and the views without slicing, so the script can be fixed. The result includes the four views as images. Use it once the views of build_parametric_model show every part the person asked for. The first run on a PC downloads the CAD components (about 240 MB) and can take several minutes.",
                false,
            ),
        ]
    }
}

/// La descripción la lee el modelo y es fija en inglés; el título lo ve la persona en su app.
fn tool<T: JsonSchema + 'static>(
    name: &'static str,
    title: String,
    description: &'static str,
    read_only: bool,
) -> Tool {
    let schema = schema_for_input::<T>().unwrap_or_else(|e| panic!("{name}: {e}"));
    Tool::new(name, description, schema)
        .with_title(title)
        .with_annotations(
            ToolAnnotations::new()
                .read_only(read_only)
                .destructive(false)
                .idempotent(true)
                .open_world(false),
        )
}

/// Frases tomadas tal cual de la skill `cad2bambu`, para las apps que no leen skills locales. El
/// primer párrafo se basta solo: hay clientes que recortan o resumen lo que viene después.
const DESIGN_RULES: &str = "\
Decide expected_size_mm and expected_bodies from the request before writing any code, never from the output of the script. \
Pass them on every build. \
Point the axis of every sphere out of the surface it joins or cuts. \
When a check fails, fix the operation it names. \
Never hide a failure with try/except, remove a requested part, or change the expected values to match the output. \
Before slicing, look at the four views in the result and find every part the person asked for.

Never convert or slice a model that did not pass the check. \
expected_size_mm is the finished size as [x, y, z] in millimetres. \
If the person gave only some dimensions (\"48 mm tall\"), choose the others now as a design decision and tell them. \
expected_bodies is the number of separate solids in the finished model. \
A figure in one color is 1; each zone of another color adds 1.

Do one join or cut per line, so an error points to one operation. \
A bd.Sphere has its poles on its own Z axis. \
With that axis lying along the surface, the CAD kernel can lose most of the model without raising an error. \
Within 45 degrees of the true outward direction is enough. \
On a round host, outward is the point minus the center of the host. \
Write it as bd.Plane(origin=point, z_dir=outward).location * bd.Sphere(radius). \
Cut the flat base of a torus or closed ring before adding small details to it. \
Parts become one body when they overlap or share a face. \
Touching along an edge or at a point, or a gap of 0.001 mm, leaves separate bodies.

Color belongs to a body, not to a face or a painted area. \
Make each zone of another color its own body, with a label and a color, and return bd.Compound(children=[...]). \
Bodies of different colors share faces and never overlap: subtract the insert from the part around it. \
The P2S has one nozzle and prints up to 20 filaments; 21 or more are rejected. \
If the result warns that the design needs more filaments than the person has set, tell them; do not drop colors on your own.

Rest the part on a flat face at z = 0; cut round bottoms with a box. \
Every body is printed exactly where the script puts it. Lay loose parts side by side at z = 0 with a gap between them. \
Make walls at least 0.8 mm thick; thinner ones are rejected. \
The profile prints without supports. \
Keep surfaces that face down at 45 degrees or more from horizontal, or split or turn the part. \
If a view did not arrive as an image, open its PNG file. \
If you cannot see images, ask the person to look at them.";

const TOOL_GUIDE: &str = "Use check_environment to check the Windows/P2S environment, build_parametric_model to iterate on the geometry and review PNG views, convert_to_bambu_p2s to package and slice an existing .3mf, or design_and_convert_p2s to run the whole flow. Summaries, findings and errors come in the language the user chose for cad2bambu (Spanish or English).";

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
        _context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        let args = request.arguments.unwrap_or_default();
        match request.name.as_ref() {
            "check_environment" => {
                let params: CheckEnvironmentParams = match parse_params(args) {
                    Ok(p) => p,
                    Err(err_res) => return Ok(err_res.into()),
                };
                Ok(handle_check_environment(params).await.into())
            }
            "build_parametric_model" => {
                let params: BuildParametricModelParams = match parse_params(args) {
                    Ok(p) => p,
                    Err(err_res) => return Ok(err_res.into()),
                };
                Ok(
                    handle_build_parametric_model(params, LocalConversionEngine::discover)
                        .await
                        .into(),
                )
            }
            "convert_to_bambu_p2s" => {
                let params: ConvertToBambuP2sParams = match parse_params(args) {
                    Ok(p) => p,
                    Err(err_res) => return Ok(err_res.into()),
                };
                Ok(handle_convert_to_bambu_p2s(
                    params,
                    LocalConversionEngine::discover,
                    self.notifier.clone(),
                )
                .await
                .into())
            }
            "design_and_convert_p2s" => {
                let params: DesignAndConvertP2sParams = match parse_params(args) {
                    Ok(p) => p,
                    Err(err_res) => return Ok(err_res.into()),
                };
                Ok(handle_design_and_convert_p2s(
                    params,
                    LocalConversionEngine::discover,
                    self.notifier.clone(),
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
        && (dir.join("orca-slicer").is_dir() || dir.join("bin").is_dir())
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
) -> Result<T, CallToolResult> {
    serde_json::from_value(Value::Object(args)).map_err(|e| {
        CallToolResult::error(vec![ContentBlock::text(tr!(
            es: "Parámetros inválidos: {e}",
            en: "Invalid parameters: {e}",
        ))])
    })
}

async fn handle_check_environment(params: CheckEnvironmentParams) -> CallToolResult {
    let target_install_dir = params
        .target_install_dir
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(default_install_dir);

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

    let payload = EnvironmentCheckOutput {
        target_install_dir,
        preflight,
        toolchain,
        toolchain_error,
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

async fn handle_build_parametric_model<E: ConversionEngine>(
    params: BuildParametricModelParams,
    discover: impl FnOnce() -> Result<E, CoreError>,
) -> CallToolResult {
    let output_dir = PathBuf::from(params.output_dir.trim());
    if params.output_dir.trim().is_empty() {
        return err_result(
            tr!(es: "output_dir no puede estar vacío.", en: "output_dir cannot be empty."),
            None,
        );
    }
    if let Err(e) = validate_job_name(params.job_name.trim()) {
        return err_result(e.to_string(), None);
    }
    let expected_size_mm = Some(params.expected_size_mm);
    let expected_bodies = Some(params.expected_bodies);
    if let Err(e) = validate_expected_geometry(expected_size_mm, expected_bodies) {
        return err_result(e.to_string(), None);
    }

    let script_path = match resolve_script_path(
        params.script_path.as_deref(),
        params.script_code.as_deref(),
        &output_dir,
        params.job_name.trim(),
    ) {
        Ok(path) => path,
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

    let req = ModelBuildRequest {
        script_path,
        output_dir,
        job_name: params.job_name.trim().to_string(),
        printer: PrinterSpec::bambu_p2s_default(),
        expected_size_mm,
        expected_bodies,
    };

    match engine.build_model(&req).await {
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
    if let Err(e) = validate_job_name(params.job_name.trim()) {
        return err_result(e.to_string(), None);
    }

    let printer = PrinterSpec::bambu_p2s_default();
    if let Err(e) = validate_filament_colors(&params.filament_colors) {
        return err_result(e.to_string(), None);
    }
    if let Err(e) = validate_layer_height(params.layer_height_mm, printer.nozzle_mm) {
        return err_result(e.to_string(), None);
    }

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
        source_3mf: PathBuf::from(params.source_3mf.trim()),
        output_dir: PathBuf::from(params.output_dir.trim()),
        job_name: params.job_name.trim().to_string(),
        filament_colors: params.filament_colors,
        layer_height_mm: params.layer_height_mm,
        printer,
    };

    match engine.convert(&req).await {
        Ok(deliverable) => {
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
) -> CallToolResult {
    if params.output_dir.trim().is_empty() {
        return err_result(
            tr!(es: "output_dir no puede estar vacío.", en: "output_dir cannot be empty."),
            None,
        );
    }
    if let Err(e) = validate_job_name(params.job_name.trim()) {
        return err_result(e.to_string(), None);
    }
    let expected_size_mm = Some(params.expected_size_mm);
    let expected_bodies = Some(params.expected_bodies);
    if let Err(e) = validate_expected_geometry(expected_size_mm, expected_bodies) {
        return err_result(e.to_string(), None);
    }

    let printer = PrinterSpec::bambu_p2s_default();
    if let Err(e) = validate_filament_colors(&params.filament_colors) {
        return err_result(e.to_string(), None);
    }
    if let Err(e) = validate_layer_height(params.layer_height_mm, printer.nozzle_mm) {
        return err_result(e.to_string(), None);
    }

    let output_dir = PathBuf::from(params.output_dir.trim());
    let job_name = params.job_name.trim().to_string();

    let script_path = match resolve_script_path(
        params.script_path.as_deref(),
        params.script_code.as_deref(),
        &output_dir,
        &job_name,
    ) {
        Ok(path) => path,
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

    let build_req = ModelBuildRequest {
        script_path,
        output_dir: output_dir.clone(),
        job_name: job_name.clone(),
        printer: printer.clone(),
        expected_size_mm,
        expected_bodies,
    };

    let validation = match engine.build_model(&build_req).await {
        Ok(report) => report,
        Err(e) => {
            return err_result(
                tr!(
                    es: "Error compilando o validando el modelo: {e}",
                    en: "Could not build or validate the model: {e}",
                ),
                None,
            );
        }
    };

    if !validation.passed || !validation.fits_bed {
        let mut msg = tr!(
            es: "La validación del modelo CAD falló; se detuvo el flujo antes de laminar para que puedas corregir el script.\n",
            en: "The CAD model did not pass validation; the flow stopped before slicing so you can fix the script.\n",
        );
        msg.push_str(&format_validation_summary(&validation));
        let structured = serde_json::to_value(&validation).ok();
        return with_views(err_result(msg, structured), &validation.snapshot_paths);
    }

    let convert_req = ConvertRequest {
        job_id: None,
        source_3mf: validation.source_3mf.clone(),
        output_dir,
        job_name,
        filament_colors: params.filament_colors,
        layer_height_mm: params.layer_height_mm,
        printer,
    };

    match engine.convert(&convert_req).await {
        Ok(deliverable) => {
            deliver_notice(notifier, Notice::piece_ready(&convert_req.job_name)).await;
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
                Ok(val) => with_views(ok_result(summary, val), &combined.validation.snapshot_paths),
                Err(e) => err_result(
                    tr!(
                        es: "Error serializando resultado completo: {e}",
                        en: "Could not serialize the full result: {e}",
                    ),
                    None,
                ),
            }
        }
        Err(e) => with_views(
            err_result(
                tr!(
                    es: "El modelo CAD pasó validación, pero falló la conversión P2S: {e}",
                    en: "The CAD model passed validation, but the P2S conversion failed: {e}",
                ),
                serde_json::to_value(&validation).ok(),
            ),
            &validation.snapshot_paths,
        ),
    }
}

fn resolve_script_path(
    script_path: Option<&str>,
    script_code: Option<&str>,
    output_dir: &Path,
    job_name: &str,
) -> Result<PathBuf, String> {
    let clean_path = script_path.map(str::trim).filter(|s| !s.is_empty());
    let clean_code = script_code.filter(|s| !s.trim().is_empty());

    match (clean_path, clean_code) {
        (Some(_), Some(_)) => Err(tr!(
            es: "Proporciona solo script_path o solo script_code, no ambos a la vez.",
            en: "Give either script_path or script_code, not both.",
        )),
        (None, None) => Err(tr!(
            es: "Debes proporcionar script_path o script_code.",
            en: "You must give script_path or script_code.",
        )),
        (Some(path), None) => Ok(PathBuf::from(path)),
        (None, Some(code)) => {
            fs::create_dir_all(output_dir).map_err(|e| {
                tr!(
                    es: "No se pudo crear la carpeta de salida {}: {e}",
                    en: "Could not create the output folder {}: {e}",
                    output_dir.display(),
                )
            })?;
            let target = output_dir.join(format!("{job_name}.py"));
            fs::write(&target, code).map_err(|e| {
                tr!(
                    es: "No se pudo guardar el script en {}: {e}",
                    en: "Could not save the script to {}: {e}",
                    target.display(),
                )
            })?;
            Ok(target)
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
                es: "Toolchain descubierto: cad={}, bambu={}, orca={}",
                en: "Toolchain found: cad={}, bambu={}, orca={}",
                tc.cad_exe.display(),
                tc.bambu_studio_exe.display(),
                tc.orca_slicer_exe.display(),
            ));
        }
        (None, Some(err)) => {
            lines.push(tr!(es: "Toolchain pendiente: {err}", en: "Toolchain pending: {err}"));
        }
        _ => {}
    }
    lines.join("\n")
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
    let duration = format_duration(s.estimated_seconds);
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
                tr!(es: "multicolor OrcaSlicer", en: "multicolor, OrcaSlicer")
            } else {
                tr!(es: "1 color Bambu Studio", en: "single color, Bambu Studio")
            },
        ),
        tr!(es: "- Trabajo (job_id): {}", en: "- Job (job_id): {}", deliverable.job_id),
        tr!(es: "- Manifiesto: {}", en: "- Manifest: {}", deliverable.manifest_json.display()),
        tr!(es: "- Proyecto .3mf: {}", en: "- .3mf project: {}", deliverable.project_3mf.display()),
        tr!(
            es: "- Laminado .gcode.3mf: {}",
            en: "- Sliced .gcode.3mf: {}",
            deliverable.sliced_gcode_3mf.display(),
        ),
        tr!(es: "- Vista previa PNG: {preview}", en: "- PNG preview: {preview}"),
        tr!(
            es: "- Tiempo estimado: {duration} | Peso total: {:.2} g | Cambios de filamento: {}",
            en: "- Estimated time: {duration} | Total weight: {:.2} g | Filament changes: {}",
            s.total_weight_grams,
            s.filament_changes,
        ),
    ];
    for fil in &s.filaments {
        lines.push(tr!(
            es: "  - Filamento #{} ({}, {}): {:.2} g ({:.2} m)",
            en: "  - Filament #{} ({}, {}): {:.2} g ({:.2} m)",
            fil.filament_id,
            fil.filament_type,
            fil.hex_color,
            fil.used_grams,
            fil.used_meters,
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
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct TestServerHarness {
        server: Cad2BambuMcpServer,
        running: RunningService<RoleServer, Cad2BambuMcpServer>,
        _client_io: tokio::io::DuplexStream,
    }

    impl TestServerHarness {
        fn new() -> Self {
            let (server_io, client_io) = tokio::io::duplex(4096);
            let server = Cad2BambuMcpServer::new(Arc::new(NoopNotifier));
            let running = serve_directly(server.clone(), server_io, None);
            Self {
                server,
                running,
                _client_io: client_io,
            }
        }

        fn ctx(&self) -> RequestContext<RoleServer> {
            RequestContext::new(NumberOrString::Number(1), self.running.peer().clone())
        }
    }

    #[tokio::test]
    async fn lists_four_tools_with_valid_object_schemas() {
        let harness = TestServerHarness::new();
        let listed = harness
            .server
            .list_tools(None, harness.ctx())
            .await
            .expect("list_tools debe responder");
        assert_eq!(listed.tools.len(), 4);

        let expected = [
            "check_environment",
            "build_parametric_model",
            "convert_to_bambu_p2s",
            "design_and_convert_p2s",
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
        ModelRejected,
        BuildFails,
        ConvertFails,
    }

    #[derive(Clone)]
    struct FakeEngine {
        scenario: Scenario,
        builds: Arc<AtomicUsize>,
        conversions: Arc<AtomicUsize>,
        expected: Arc<Mutex<Vec<ExpectedGeometry>>>,
        views: Vec<PathBuf>,
    }

    type ExpectedGeometry = (Option<[f64; 3]>, Option<usize>);

    impl FakeEngine {
        fn new(scenario: Scenario) -> Self {
            Self {
                scenario,
                builds: Arc::default(),
                conversions: Arc::default(),
                expected: Arc::default(),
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
        async fn build_model(
            &self,
            req: &ModelBuildRequest,
        ) -> Result<ModelValidationReport, CoreError> {
            self.builds.fetch_add(1, Ordering::SeqCst);
            let expected = (req.expected_size_mm, req.expected_bodies);
            self.expected.lock().unwrap().push(expected);
            if self.scenario == Scenario::BuildFails {
                return Err(fake_failure());
            }
            let passed = self.scenario != Scenario::ModelRejected;
            Ok(ModelValidationReport {
                passed,
                object_count: 1,
                body_count: 1,
                object_names: vec!["cuerpo".into()],
                bounds_mm: Some([10.0, 10.0, 10.0]),
                fits_bed: passed,
                snapshot_paths: self.views.clone(),
                findings: Vec::new(),
                source_3mf: req.output_dir.join("pieza.cad.3mf"),
            })
        }

        async fn convert(&self, req: &ConvertRequest) -> Result<ConversionDeliverable, CoreError> {
            self.conversions.fetch_add(1, Ordering::SeqCst);
            if self.scenario == Scenario::ConvertFails {
                return Err(fake_failure());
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

    fn convert_params(colors: &[&str]) -> ConvertToBambuP2sParams {
        ConvertToBambuP2sParams {
            source_3mf: "pieza.cad.3mf".into(),
            output_dir: "salida".into(),
            job_name: "pieza".into(),
            filament_colors: colors.iter().map(|c| c.to_string()).collect(),
            layer_height_mm: None,
        }
    }

    fn design_params() -> DesignAndConvertP2sParams {
        DesignAndConvertP2sParams {
            script_code: None,
            script_path: Some("pieza.py".into()),
            output_dir: "salida".into(),
            job_name: "pieza".into(),
            expected_size_mm: [40.0, 31.0, 48.0],
            expected_bodies: 1,
            filament_colors: vec!["#4A6FA5".into()],
            layer_height_mm: None,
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
        let ok = handle_convert_to_bambu_p2s(
            convert_params(&["#4A6FA5"]),
            engine.discover(),
            notifier.clone(),
        )
        .await;
        assert_eq!(ok.is_error, Some(false));
        assert_eq!(notifier.kinds(), [NoticeKind::PieceReady]);
        let text = summary_text(&ok);
        let manifest = Path::new("salida").join("manifest.json");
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
            )
            .await;
            assert_eq!(res.is_error, Some(true));
            assert!(notifier.kinds().is_empty());
        }
    }

    #[tokio::test]
    async fn design_tool_notifies_only_after_validation_and_conversion_succeed() {
        for (scenario, expected_conversions, expected_notices) in [
            (Scenario::Succeeds, 1, 1),
            (Scenario::ModelRejected, 0, 0),
            (Scenario::BuildFails, 0, 0),
            (Scenario::ConvertFails, 1, 0),
        ] {
            let engine = FakeEngine::new(scenario);
            let notifier = Arc::new(RecordingNotifier::default());
            let res =
                handle_design_and_convert_p2s(design_params(), engine.discover(), notifier.clone())
                    .await;
            assert_eq!(res.is_error, Some(expected_notices == 0));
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
        )
        .await;
        assert_eq!(res.is_error, Some(false));
        assert_eq!(notifier.kinds().len(), 1);
    }

    fn build_params() -> BuildParametricModelParams {
        BuildParametricModelParams {
            script_path: Some("pieza.py".into()),
            script_code: None,
            output_dir: "salida".into(),
            job_name: "pieza".into(),
            expected_size_mm: [40.0, 31.0, 48.0],
            expected_bodies: 1,
        }
    }

    #[tokio::test]
    async fn build_tool_goes_through_the_engine() {
        let engine = FakeEngine::new(Scenario::Succeeds);
        let res = handle_build_parametric_model(build_params(), engine.discover()).await;
        assert_eq!(res.is_error, Some(false));
        assert_eq!(engine.builds.load(Ordering::SeqCst), 1);
        assert_eq!(engine.conversions.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn both_tools_send_the_requested_size_and_bodies_to_the_engine() {
        let engine = FakeEngine::new(Scenario::Succeeds);
        handle_build_parametric_model(build_params(), engine.discover()).await;
        let design = DesignAndConvertP2sParams {
            expected_size_mm: [80.0, 60.0, 12.5],
            expected_bodies: 2,
            ..design_params()
        };
        handle_design_and_convert_p2s(design, engine.discover(), Arc::new(NoopNotifier)).await;
        assert_eq!(
            *engine.expected.lock().unwrap(),
            [
                (Some([40.0, 31.0, 48.0]), Some(1)),
                (Some([80.0, 60.0, 12.5]), Some(2)),
            ]
        );
    }

    #[tokio::test]
    async fn an_impossible_size_or_body_count_stops_before_writing_the_script() {
        let output = std::env::temp_dir().join(format!("cad2bambu-mcp-{}", std::process::id()));
        for (size, bodies, named) in [
            ([40.0, 0.0, 48.0], 1, "expected_size_mm"),
            ([40.0, 31.0, -48.0], 1, "expected_size_mm"),
            ([f64::NAN, 31.0, 48.0], 1, "expected_size_mm"),
            ([40.0, 31.0, f64::INFINITY], 1, "expected_size_mm"),
            ([40.0, 31.0, 48.0], 0, "expected_bodies"),
        ] {
            let engine = FakeEngine::new(Scenario::Succeeds);
            let build = BuildParametricModelParams {
                script_path: None,
                script_code: Some("pieza()".into()),
                output_dir: output.display().to_string(),
                expected_size_mm: size,
                expected_bodies: bodies,
                ..build_params()
            };
            let design = DesignAndConvertP2sParams {
                script_path: None,
                script_code: Some("pieza()".into()),
                output_dir: output.display().to_string(),
                expected_size_mm: size,
                expected_bodies: bodies,
                ..design_params()
            };
            for result in [
                handle_build_parametric_model(build, engine.discover()).await,
                handle_design_and_convert_p2s(design, engine.discover(), Arc::new(NoopNotifier))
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
    async fn the_tools_that_model_require_the_requested_size_and_bodies() {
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
            for param in ["expected_size_mm", "expected_bodies"] {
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
            });
            for (param, wrong) in [
                ("expected_size_mm", None),
                ("expected_size_mm", Some(json!([40, 31]))),
                ("expected_size_mm", Some(json!([40, 31, 48, 5]))),
                ("expected_size_mm", Some(json!(["40", "31", "48"]))),
                ("expected_bodies", None),
                ("expected_bodies", Some(json!(-1))),
                ("expected_bodies", Some(json!(1.5))),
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
        assert_eq!(
            announced.count(),
            2,
            "las dos herramientas que ejecutan cad"
        );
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
        for tool in Cad2BambuMcpServer::tools() {
            assert!(tool.description.unwrap().len() <= 4096, "{}", tool.name);
        }

        // El inicio y las descripciones nombran lo mismo que pide la skill, con los mismos nombres.
        let tools = Cad2BambuMcpServer::tools();
        let build = tools[1].description.as_deref().unwrap();
        for name in ["expected_size_mm", "expected_bodies"] {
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
                    json!({"output_dir": " ", "job_name": "pieza", "expected_size_mm": [40, 31, 48], "expected_bodies": 1}),
                    empty_folder,
                ),
                (
                    json!({"output_dir": "x", "job_name": "pieza", "expected_size_mm": [40, 31, 48], "expected_bodies": 1}),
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
            let result =
                handle_design_and_convert_p2s(design_params(), engine.discover(), notifier).await;
            let text = summary_text(&result);
            assert!(text.starts_with(rejected), "{text}");
        }
    }

    #[test]
    fn summaries_read_entirely_in_the_chosen_language() {
        let deliverable = ConversionDeliverable {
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
                "Entregables Bambu Lab P2S (multicolor OrcaSlicer):
- Trabajo (job_id): t-1
- Manifiesto: m.json
- Proyecto .3mf: p.3mf
- Laminado .gcode.3mf: p.gcode.3mf
- Vista previa PNG: no generada
- Tiempo estimado: 1h 01m 00s | Peso total: 12.50 g | Cambios de filamento: 4
  - Filamento #1 (PLA, #4A6FA5): 12.50 g (4.20 m)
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
                "Bambu Lab P2S files (multicolor, OrcaSlicer):
- Job (job_id): t-1
- Manifest: m.json
- .3mf project: p.3mf
- Sliced .gcode.3mf: p.gcode.3mf
- PNG preview: not generated
- Estimated time: 1h 01m 00s | Total weight: 12.50 g | Filament changes: 4
  - Filament #1 (PLA, #4A6FA5): 12.50 g (4.20 m)
Warnings:
- w",
            ),
        ] {
            let _language = use_in_this_thread(language);
            assert_eq!(format_validation_summary(&report), expected_validation);
            assert_eq!(format_deliverable_summary(&deliverable), expected_deliverable);
        }
    }

    #[test]
    fn environment_summary_reads_entirely_in_the_chosen_language() {
        let install_dir = PathBuf::from("carpeta-que-no-existe");
        for (language, status, tag, others) in [
            (
                Language::Es,
                "INCOMPLETO",
                "- [FALTA] ",
                ["READY", "MISSING", "Step: "],
            ),
            (
                Language::En,
                "INCOMPLETE",
                "- [MISSING] ",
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
            });
            let first = text.lines().next().unwrap();
            assert!(first.ends_with(status), "{first}");
            assert!(text.contains(tag), "{text}");
            for other in others {
                assert!(!text.contains(other), "{text}");
            }
        }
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
            let result = handle_build_parametric_model(build_params(), engine.discover()).await;
            assert_eq!(result.is_error, Some(is_error));
            assert_eq!(images(&result), expected);
            assert_eq!(result.structured_content, None);
            assert!(all_text(&result).contains("\"body_count\": 1"));
        }

        for (scenario, is_error) in [
            (Scenario::Succeeds, false),
            (Scenario::ModelRejected, true),
            (Scenario::ConvertFails, true),
        ] {
            let engine = FakeEngine::with_views(scenario, views.clone());
            let notifier = Arc::new(RecordingNotifier::default());
            let result =
                handle_design_and_convert_p2s(design_params(), engine.discover(), notifier).await;
            assert_eq!(result.is_error, Some(is_error));
            assert_eq!(images(&result), expected);
            assert_eq!(result.structured_content, None);
        }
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

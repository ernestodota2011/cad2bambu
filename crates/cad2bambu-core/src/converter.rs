use crate::brim::{Brim, brim_for};
use crate::extruders::{plan_item_extruders, require_filaments_used};
use crate::filaments::conversion_warnings;
use crate::job::{JobLayout, JobLease, is_same_file};
use crate::manifest::{
    JobManifest, MANIFEST_SCHEMA_VERSION, ManifestFiles, relative_name, write_manifest,
};
use crate::placement::{
    DesignBody, lowest_point, outside_bed, read_design, require_design_kept,
    require_every_body_printed, require_no_airborne_body, write_assembly,
};
use crate::pockets::{Layers, PAUSES_ENTRY, pauses_xml, read_pauses};
use crate::profiles::{
    BambuIds, FlattenedBambuProfiles, flatten_bambu_profiles, format_dim, read_bambu_ids,
    read_json_map, validate_filament_colors, write_json_map,
};
use crate::progress::{self, Step};
use crate::slicer::{self, SlicerError};
use crate::threemf::{
    MODEL_SETTINGS_ENTRY, PROJECT_SETTINGS_ENTRY, ROOT_MODEL_ENTRY, atomic_copy, invalid_xml,
    io_err, open_3mf, read_zip_string, read_zip_string_opt, rewrite_3mf, write_atomic, xml_attr,
};
use crate::validation::verdict_beside;
use crate::{
    ConversionDeliverable, ConvertRequest, CoreError, ErrorCode, FilamentUsage, PrinterSpec,
    SliceSummary, Strength, ToolchainPaths, inspect_3mf_geometry, tr,
};
use quick_xml::events::{BytesStart, Event};
use quick_xml::{Reader, Writer};
use serde_json::{Map, Value};
use std::collections::HashMap;
use std::fs;
use std::io::{Cursor, Read, Write};
use std::path::{Path, PathBuf};
use uuid::Uuid;
use zip::ZipArchive;

const SLICE_INFO_ENTRY: &str = "Metadata/slice_info.config";
pub(crate) const PLATE_GCODE_ENTRY: &str = "Metadata/plate_1.gcode";
const PLATE_PREVIEW_ENTRY: &str = "Metadata/plate_1.png";
pub(crate) const PACKAGE_RELS_ENTRY: &str = "_rels/.rels";
pub(crate) const MODEL_ONLY_RELS: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
 <Relationship Target="/3D/3dmodel.model" Id="rel-1" Type="http://schemas.microsoft.com/3dmanufacturing/2013/01/3dmodel"/>
</Relationships>
"#;

pub fn validate_layer_height(
    layer_height_mm: Option<f64>,
    nozzle_mm: f64,
) -> Result<(), CoreError> {
    let Some(lh) = layer_height_mm else {
        return Ok(());
    };
    if !lh.is_finite() || !nozzle_mm.is_finite() || nozzle_mm <= 0.0 {
        return Err(CoreError::new(
            ErrorCode::InvalidInput,
            tr!(
                es: "Altura de capa o diámetro de boquilla inválido.",
                en: "Invalid layer height or nozzle diameter.",
            ),
            tr!(
                es: "Usa valores numéricos positivos y finitos.",
                en: "Use positive, finite numbers.",
            ),
        ));
    }
    // min_layer_height y max_layer_height de los perfiles de la P2S con sus cuatro boquillas.
    let min_lh = nozzle_mm * 0.20;
    let max_lh = nozzle_mm * 0.70;
    if lh < min_lh - 1e-6 || lh > max_lh + 1e-6 {
        return Err(CoreError::new(
            ErrorCode::InvalidInput,
            tr!(
                es: "Altura de capa {lh:.2} mm fuera de rango para boquilla {nozzle_mm:.2} mm (permitido: de {min_lh:.2} a {max_lh:.2} mm).",
                en: "A layer height of {lh:.2} mm is out of range for a {nozzle_mm:.2} mm nozzle (allowed: {min_lh:.2} to {max_lh:.2} mm).",
            ),
            tr!(
                es: "Pide una altura de capa entre {min_lh:.2} y {max_lh:.2} mm, lo que admite la impresora con esa boquilla.",
                en: "Ask for a layer height between {min_lh:.2} and {max_lh:.2} mm, which is what the printer takes with that nozzle.",
            ),
        ));
    }
    Ok(())
}

pub async fn convert_for_printer(
    toolchain: &ToolchainPaths,
    req: &ConvertRequest,
) -> Result<ConversionDeliverable, CoreError> {
    convert_with_config(toolchain, req, crate::config::config_path().as_deref()).await
}

/// `config` es el `config.json` del que sale cuántos filamentos puede cargar la persona.
async fn convert_with_config(
    toolchain: &ToolchainPaths,
    req: &ConvertRequest,
    config: Option<&Path>,
) -> Result<ConversionDeliverable, CoreError> {
    let mut job = JobLease::open(&req.output_dir, &req.job_name)?;
    let deliverable = convert_in_job(toolchain, &mut job, req, config).await?;
    job.publish().await?;
    Ok(deliverable)
}

/// Deja la conversión preparada en `job`, sin entregarla. La entrada puede ser la pieza que ese mismo
/// trabajo tiene preparada.
pub(crate) async fn convert_in_job(
    toolchain: &ToolchainPaths,
    job: &mut JobLease,
    req: &ConvertRequest,
    config: Option<&Path>,
) -> Result<ConversionDeliverable, CoreError> {
    validate_filament_colors(&req.filament_colors)?;
    validate_layer_height(req.layer_height_mm, req.printer.nozzle_mm)?;
    let layout = job.layout().clone();
    let source_is_job_model =
        req.source_3mf == layout.cad_3mf || is_same_file(&req.source_3mf, &layout.cad_3mf);
    let input = if source_is_job_model {
        job.current(&layout.cad_3mf)
    } else {
        req.source_3mf.clone()
    };
    if !input.is_file() {
        return Err(CoreError::new(
            ErrorCode::InvalidInput,
            tr!(
                es: "No existe el .3mf de entrada en {}",
                en: "The input .3mf does not exist at {}",
                req.source_3mf.display(),
            ),
            tr!(
                es: "Genera o verifica el archivo .3mf antes de convertir.",
                en: "Generate the .3mf file, or check its path, before converting.",
            ),
        ));
    }
    reject_slicer_project(&input)?;

    let stage = job.start()?;
    let tmp_dir = slicer::work_dir()?;

    // Todo se lee de esta copia: la entrada puede ser uno de los archivos que se publican al final.
    let source = tmp_dir.path().join(relative_name(&layout.cad_3mf));
    fs::copy(&input, &source).map_err(io_err)?;
    let known = verdict_beside(&input, &source)?;

    let geometry = inspect_3mf_geometry(&source, &req.printer)?;
    let extruders = plan_item_extruders(&source, &req.filament_colors)?;
    let is_multicolor = req.filament_colors.len() >= 2;
    let design = read_design(&source, &extruders)?;
    let names: Vec<&str> = design.iter().map(|body| body.name.as_str()).collect();
    extruders.require_agreed_colors(&names)?;
    let assembly = tmp_dir.path().join("assembly.3mf");
    let pockets = known
        .verdict
        .as_ref()
        .map_or(&[][..], |model| &model.pockets);
    write_assembly(&design, &source, &assembly, &req.job_name, pockets)?;

    let flattened_bambu = flatten_bambu_profiles(
        &toolchain.bambu_profiles_dir,
        &req.printer,
        &req.filament_colors,
        &tmp_dir.path().join("bambu_profiles"),
    )?;
    let mut process = read_json_map(&flattened_bambu.process_json)?;
    let mut changed = Vec::new();
    if let Some(lh) = req.layer_height_mm {
        process.insert("layer_height".into(), Value::String(format_dim(lh)));
        changed.push("layer_height");
    }
    let has_fits = known.verdict.as_ref().is_some_and(|model| model.has_fits);
    if has_fits {
        process.insert(CIRCLE_COMPENSATION.into(), Value::String("1".into()));
        changed.push(CIRCLE_COMPENSATION);
    }
    for (key, value) in req.strength.settings() {
        process.insert((*key).into(), Value::String((*value).into()));
        changed.push(key);
    }
    let height = |key: &str| process.get(key)?.as_str()?.parse::<f64>().ok();
    let layer_height = height("layer_height").unwrap_or(req.printer.nozzle_mm / 2.0);
    require_no_airborne_body(&design, layer_height)?;
    let layers = Layers {
        first: height("initial_layer_print_height").unwrap_or(layer_height),
        height: layer_height,
    };
    let pauses = layers.pauses(pockets, lowest_point(&design));

    let attempt = Attempt {
        toolchain,
        req,
        layout: &layout,
        design: &design,
        assembly: &assembly,
        profiles: &flattened_bambu,
        pauses: &pauses,
    };
    let brim = brim_for(&design, &req.printer);
    let mut with_brim = process.clone();
    let mut changed_with_brim = changed.clone();
    if let Brim::Width(width) = brim {
        for (key, value) in [
            ("brim_type", "outer_only".to_string()),
            ("brim_width", format_dim(width)),
        ] {
            with_brim.insert(key.into(), Value::String(value));
            changed_with_brim.push(key);
        }
    }
    write_json_map(&flattened_bambu.process_json, &with_brim)?;
    let sliced = attempt.run(tmp_dir.path(), &changed_with_brim).await;
    let (project, sliced) = match sliced {
        // El borde también ocupa sitio, y no es motivo para quedarse sin la pieza.
        Err(e)
            if matches!(brim, Brim::Width(_))
                && matches!(
                    e.code,
                    ErrorCode::ValidationFailed | ErrorCode::ProcessFailed
                ) =>
        {
            write_json_map(&flattened_bambu.process_json, &process)?;
            let apart = tmp_dir.path().join("sin_borde");
            attempt.run(&apart, &changed).await?
        }
        sliced => sliced?,
    };
    let slice = read_slice(&sliced)?;
    let printable = tmp_dir.path().join("printable.3mf");
    keep_only_the_slice(&sliced, &printable)?;
    if is_multicolor {
        require_filaments_used(&req.filament_colors, &slice.used_filaments)?;
    }
    let mut summary = slice.summary;
    summary.warnings.splice(0..0, pause_note(&pauses));
    summary.warnings.extend(known.warnings);
    if known.verdict.is_none() {
        summary.warnings.extend(open_mesh_warning(&design));
    }
    summary
        .warnings
        .extend(conversion_warnings(req.filament_colors.len(), config));
    summary.warnings.extend(extruders.warnings());
    summary
        .warnings
        .push(profile_warning(&req.printer, req.strength));
    summary.warnings.extend(req.printer.tips());
    if slice.has_supports {
        summary.warnings.push(tr!(
            es: "La pieza lleva soportes: quítalos con cuidado cuando termine la impresión.",
            en: "The part has supports: remove them carefully when the print is done.",
        ));
    }
    if slice.has_brim {
        summary.warnings.push(tr!(
            es: "La pieza lleva alrededor un borde de una capa que la sujeta a la placa: arráncalo a mano cuando se enfríe.",
            en: "The part has a one-layer brim around it that holds it to the plate: peel it off by hand once it cools down.",
        ));
    } else if brim != Brim::NotNeeded {
        summary.warnings.push(tr!(
            es: "La pieza es larga y va sin el borde que la sujeta a la placa, porque no se le pudo poner: al enfriarse pueden levantarse las esquinas. Limpia bien la placa y usa pegamento de barra, o acorta la pieza.",
            en: "The part is long and goes without the brim that holds it to the plate, because it could not be added: its corners may lift as it cools. Clean the plate well and use a glue stick, or make the part shorter.",
        ));
    }

    if !source_is_job_model {
        stage.retire_previous_model(&layout, &req.source_3mf);
        let model = stage.staged(&layout.cad_3mf);
        atomic_copy(&source, &model)?;
        if let Some(verdict) = known.verdict {
            verdict
                .for_copy(&model)
                .save(&stage.staged(&layout.validation_json))?;
        }
    }
    atomic_copy(&project, &stage.staged(&layout.project_3mf))?;
    atomic_copy(&printable, &stage.staged(&layout.gcode_3mf))?;
    if stage.current(&layout.preview_png).is_none() {
        extract_plate_preview(&project, &stage.staged(&layout.preview_png))?;
    }
    let preview_png = stage
        .current(&layout.preview_png)
        .map(|_| layout.preview_png.clone());

    let job_id = req
        .job_id
        .clone()
        .filter(|id| !id.trim().is_empty())
        .unwrap_or_else(|| Uuid::new_v4().to_string());
    write_manifest(
        &stage.staged(&layout.manifest_json),
        &JobManifest {
            schema_version: MANIFEST_SCHEMA_VERSION,
            job_id: job_id.clone(),
            job_name: req.job_name.clone(),
            printer: (&req.printer).into(),
            filament_colors: req.filament_colors.clone(),
            is_multicolor,
            object_names: geometry.object_names,
            bounds_mm: geometry.bounds_mm,
            summary: summary.clone(),
            files: ManifestFiles {
                source_3mf: relative_name(&layout.cad_3mf),
                project_3mf: relative_name(&layout.project_3mf),
                sliced_gcode_3mf: relative_name(&layout.gcode_3mf),
                preview_png: preview_png.as_deref().map(relative_name),
                extra_views: layout
                    .extra_views()
                    .iter()
                    .filter(|view| stage.current(view).is_some())
                    .map(|view| relative_name(view))
                    .collect(),
            },
        },
    )?;

    Ok(ConversionDeliverable {
        job_id,
        manifest_json: layout.manifest_json,
        project_3mf: layout.project_3mf,
        sliced_gcode_3mf: layout.gcode_3mf,
        preview_png,
        is_multicolor,
        summary,
    })
}

/// Bambu Studio cierra a su manera una malla abierta y no lo dice al laminar.
fn open_mesh_warning(design: &[DesignBody]) -> Option<String> {
    let open: Vec<&str> = design
        .iter()
        .filter(|body| body.has_open_mesh())
        .map(|body| body.name.as_str())
        .collect();
    (!open.is_empty()).then(|| {
        tr!(
            es: "La malla de {} está abierta o rota, y Bambu Studio la cerró a su manera: puede faltar o sobrar material. Vuelve a exportarla cerrada desde el programa donde se hizo o, si no puedes, revisa sus capas una a una en Bambu Studio antes de imprimir.",
            en: "The mesh of {} is open or broken, and Bambu Studio closed it in its own way: material may be missing or added. Export it again as a closed mesh from the program it was made in or, if you cannot, check its layers one by one in Bambu Studio before printing.",
            open.join(", "),
        )
    })
}

/// Lo que hace falta para colocar y laminar un diseño, que se puede repetir con otros ajustes.
struct Attempt<'a> {
    toolchain: &'a ToolchainPaths,
    req: &'a ConvertRequest,
    layout: &'a JobLayout,
    design: &'a [DesignBody],
    assembly: &'a Path,
    profiles: &'a FlattenedBambuProfiles,
    /// Capas antes de las que se detiene la impresión.
    pauses: &'a [f64],
}

impl Attempt<'_> {
    /// Devuelve el proyecto y el laminado, ya comprobados, dentro de `dir`. `changed` son los ajustes
    /// que no llevan el valor del perfil.
    async fn run(&self, dir: &Path, changed: &[&str]) -> Result<(PathBuf, PathBuf), CoreError> {
        fs::create_dir_all(dir).map_err(io_err)?;
        let is_multicolor = self.req.filament_colors.len() >= 2;
        let project_name = relative_name(&self.layout.project_3mf);
        progress::enter(Step::Placing);
        let raw_project = run_slicer(
            &self.toolchain.bambu_studio_exe,
            &[
                "--arrange".into(),
                "1".into(),
                "--load-settings".into(),
                format!(
                    "{};{}",
                    self.profiles.machine_json.display(),
                    self.profiles.process_json.display()
                ),
                "--load-filaments".into(),
                join_paths(&self.profiles.filament_jsons),
            ],
            self.assembly,
            &dir.join("bambu_project"),
            &project_name,
            &tr!(es: "Bambu Studio (proyecto 3MF)", en: "Bambu Studio (3MF project)"),
        )
        .await?;

        let gcode_name = relative_name(&self.layout.gcode_3mf);
        let colored = dir.join(&project_name);
        let project = if is_multicolor {
            normalize_bambu_multicolor_3mf(
                &raw_project,
                &colored,
                &self.req.filament_colors,
                &self.req.printer,
                self.design,
            )?;
            // Bambu Studio solo reserva sitio para la torre de purga si el proyecto ya tiene sus
            // filamentos, así que el conjunto se coloca otra vez.
            run_slicer(
                &self.toolchain.bambu_studio_exe,
                &["--arrange".into(), "1".into()],
                &colored,
                &dir.join("bambu_layout"),
                &project_name,
                &tr!(
                    es: "Bambu Studio (colocación con torre de purga)",
                    en: "Bambu Studio (layout with prime tower)",
                ),
            )
            .await?
        } else {
            assign_project_extruders(&raw_project, &colored, self.design)?;
            colored
        };
        let placed = project;
        let project = dir.join("with_supports").join(&project_name);
        let pauses = (!self.pauses.is_empty())
            .then(|| pauses_xml(self.pauses, self.req.filament_colors.len()));
        let extra: Vec<_> = pauses.iter().map(|xml| (PAUSES_ENTRY, &**xml)).collect();
        allow_supports(&placed, &project, changed.to_vec(), &extra)?;
        require_single_plate(&project)?;
        require_design_on_bed(self.design, &project, &project_name, &self.req.printer)?;
        progress::enter(Step::Slicing);
        let sliced = run_slicer(
            &self.toolchain.bambu_studio_exe,
            &["--slice".into(), "0".into()],
            &project,
            &dir.join("slice"),
            &gcode_name,
            &tr!(es: "Bambu Studio (laminado)", en: "Bambu Studio (slicing)"),
        )
        .await
        .map_err(|failure| explain_slicing_failure(failure, self.design))?;

        let sliced = identify_printer_and_filaments(
            &sliced,
            &dir.join(&gcode_name),
            &read_bambu_ids(
                &self.toolchain.bambu_profiles_dir,
                &self.req.printer,
                self.profiles,
            )?,
            self.req.filament_colors.len(),
        )?;

        require_every_piece_sliced(&project, &sliced)?;
        let to_bed = require_design_on_bed(self.design, &sliced, &gcode_name, &self.req.printer)?;
        require_every_body_printed(self.design, &to_bed, &sliced)?;
        require_pauses(&sliced, self.pauses)?;
        Ok((project, sliced))
    }
}

/// Ajuste de Bambu Studio que corrige el diámetro de los agujeros redondos verticales, que al imprimirse
/// quedan más estrechos.
const CIRCLE_COMPENSATION: &str = "enable_circle_compensation";

/// Texto para personas del fallo de un laminador, que solo da un código. Bambu Studio deja además su
/// explicación en el `result.json` de `out_dir`.
pub(crate) fn explain_exit_code(failure: SlicerError, label: &str, out_dir: &Path) -> SlicerError {
    const SLICING_FAILED: i32 = -100;
    let Some(code) = failure.exit_code else {
        return failure;
    };
    let error = if code == SLICING_FAILED {
        CoreError::new(
            ErrorCode::ProcessFailed,
            tr!(
                es: "{label} no pudo laminar el diseño (código {code}).",
                en: "{label} could not slice the design (code {code}).",
            ),
            tr!(
                es: "Revisa que no haya paredes ni relieves más finos que la línea de la boquilla (0.4 mm) ni partes sueltas en el aire, y convierte otra vez.",
                en: "Check that there are no walls or raised details thinner than the line of the nozzle (0.4 mm) and no loose parts in the air, and convert again.",
            ),
        )
    } else {
        let reason = read_json_map(&out_dir.join("result.json"))
            .ok()
            .and_then(|result| Some(result.get("error_string")?.as_str()?.trim().to_string()))
            .filter(|reason| !reason.is_empty());
        CoreError::new(
            ErrorCode::ProcessFailed,
            match reason {
                Some(reason) => tr!(
                    es: "{label} falló (código {code}): {reason}",
                    en: "{label} failed (code {code}): {reason}",
                ),
                None => tr!(
                    es: "{label} falló (código {code}).",
                    en: "{label} failed (code {code}).",
                ),
            },
            tr!(
                es: "Convierte otra vez. Si se repite, ejecuta 'cad2bambu doctor' para comprobar Bambu Studio.",
                en: "Convert again. If it happens again, run 'cad2bambu doctor' to check Bambu Studio.",
            ),
        )
    };
    SlicerError {
        exit_code: Some(code),
        error,
    }
}

/// Dice el motivo de los fallos que dependen del sitio de las piezas.
fn explain_slicing_failure(failure: SlicerError, design: &[DesignBody]) -> CoreError {
    const TOWER_OVER_THE_SET: i32 = -101;
    match failure.exit_code {
        Some(TOWER_OVER_THE_SET) => {
            let names = design.iter().map(|body| body.name.clone()).collect();
            require_no_piece_left_out(names)
                .err()
                .unwrap_or(failure.error)
        }
        _ => failure.error,
    }
}

/// El diseño llega entero y con sus piezas en su sitio, dentro de la cama. Bambu Studio puede dejar
/// fuera un conjunto que no cabe y presentarlo como el de la primera placa.
fn require_design_on_bed(
    design: &[DesignBody],
    delivered: &Path,
    file_name: &str,
    printer: &PrinterSpec,
) -> Result<[f64; 12], CoreError> {
    let to_bed = require_design_kept(design, delivered, file_name)?;
    require_no_piece_left_out(outside_bed(design, &to_bed, printer))?;
    Ok(to_bed)
}

/// Bambu Studio abre otra placa cuando las piezas no caben juntas, y el entregable es de una sola.
fn require_single_plate(project_3mf: &Path) -> Result<(), CoreError> {
    let model_settings = read_zip_string(&mut open_3mf(project_3mf)?, MODEL_SETTINGS_ENTRY)?;
    let placed = first_plate_object_ids(&model_settings)?;
    require_no_piece_left_out(
        read_project_objects(&model_settings)?
            .into_iter()
            .filter(|object| !placed.contains(&object.id))
            .flat_map(ProjectObject::piece_names)
            .collect(),
    )
}

/// Al laminar solo se lee la primera placa, y el laminador termina con éxito aunque haya piezas en otra.
fn require_every_piece_sliced(project_3mf: &Path, sliced_3mf: &Path) -> Result<(), CoreError> {
    let model_settings = read_zip_string(&mut open_3mf(project_3mf)?, MODEL_SETTINGS_ENTRY)?;
    let mut left_out = read_project_objects(&model_settings)?;
    let slice_info = read_zip_string(&mut open_3mf(sliced_3mf)?, SLICE_INFO_ENTRY)?;
    for name in first_plate_pieces(&slice_info)? {
        if let Some(at) = left_out.iter().position(|object| object.name == name) {
            left_out.swap_remove(at);
        }
    }
    require_no_piece_left_out(
        left_out
            .into_iter()
            .flat_map(ProjectObject::piece_names)
            .collect(),
    )
}

fn require_no_piece_left_out(mut left_out: Vec<String>) -> Result<(), CoreError> {
    if left_out.is_empty() {
        return Ok(());
    }
    left_out.sort();
    Err(CoreError::new(
        ErrorCode::ValidationFailed,
        tr!(
            es: "Las piezas no caben juntas en una placa y quedarían sin laminar: {}.",
            en: "The parts do not fit together on one plate and these would not be sliced: {}.",
            left_out.join(", "),
        ),
        tr!(
            es: "Se imprimen en el sitio que les da el diseño: acércalas, repártelas en varios trabajos o reduce su tamaño; con 2 o más colores la torre de purga también ocupa sitio.",
            en: "They are printed where the design puts them: move them closer, split them into several jobs or make them smaller; with 2 or more colors the prime tower takes up space too.",
        ),
    ))
}

fn first_plate_object_ids(model_settings: &str) -> Result<Vec<String>, CoreError> {
    let mut reader = Reader::from_str(model_settings);
    let mut buf = Vec::new();
    let mut ids = Vec::new();
    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(ref e) | Event::Empty(ref e))
                if e.name().as_ref() == "metadata"
                    && xml_attr(e, "key")?.as_deref() == Some("object_id") =>
            {
                ids.extend(xml_attr(e, "value")?);
            }
            Ok(Event::End(ref e)) if e.name().as_ref() == "plate" => return Ok(ids),
            Ok(Event::Eof) => return Ok(ids),
            Err(e) => return Err(invalid_xml(MODEL_SETTINGS_ENTRY, &e)),
            _ => {}
        }
        buf.clear();
    }
}

fn first_plate_pieces(slice_info: &str) -> Result<Vec<String>, CoreError> {
    let mut reader = Reader::from_str(slice_info);
    let mut buf = Vec::new();
    let mut pieces = Vec::new();
    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(ref e) | Event::Empty(ref e)) if e.name().as_ref() == "object" => {
                pieces.push(xml_attr(e, "name")?.unwrap_or_default());
            }
            Ok(Event::End(ref e)) if e.name().as_ref() == "plate" => return Ok(pieces),
            Ok(Event::Eof) => return Ok(pieces),
            Err(e) => return Err(invalid_xml(SLICE_INFO_ENTRY, &e)),
            _ => {}
        }
        buf.clear();
    }
}

/// Un proyecto ya trae sus filamentos y perfiles, y Bambu Studio les da prioridad sobre los pedidos.
fn reject_slicer_project(source: &Path) -> Result<(), CoreError> {
    if open_3mf(source)?.by_name(PROJECT_SETTINGS_ENTRY).is_err() {
        return Ok(());
    }
    Err(CoreError::new(
        ErrorCode::InvalidInput,
        tr!(
            es: "{} ya es un proyecto de laminador, con sus propios colores y perfiles.",
            en: "{} is already a slicer project, with its own colors and profiles.",
            source.display(),
        ),
        tr!(
            es: "Usa como entrada el 3MF original del modelo: el archivo '<job_name>.cad.3mf' de la carpeta del trabajo.",
            en: "Use the original 3MF of the model as input: the file '<job_name>.cad.3mf' in the job folder.",
        ),
    ))
}

fn read_project_settings(zin: &mut ZipArchive<fs::File>) -> Result<Map<String, Value>, CoreError> {
    let settings = read_zip_string(zin, PROJECT_SETTINGS_ENTRY)?;
    serde_json::from_str(&settings).map_err(|e| {
        CoreError::new(
            ErrorCode::ConfigError,
            tr!(
                es: "{PROJECT_SETTINGS_ENTRY} no es JSON válido: {e}",
                en: "{PROJECT_SETTINGS_ENTRY} is not valid JSON: {e}",
            ),
            tr!(
                es: "Vuelve a exportar el proyecto .3mf desde Bambu Studio.",
                en: "Export the .3mf project from Bambu Studio again.",
            ),
        )
    })
}

fn write_project_settings(settings: &Map<String, Value>) -> Result<String, CoreError> {
    serde_json::to_string_pretty(settings).map_err(|e| {
        CoreError::new(
            ErrorCode::ConfigError,
            tr!(
                es: "No se pudo serializar {PROJECT_SETTINGS_ENTRY}: {e}",
                en: "Could not serialize {PROJECT_SETTINGS_ENTRY}: {e}",
            ),
            tr!(
                es: "Revisa los valores de configuración multicolor.",
                en: "Check the multicolor settings.",
            ),
        )
    })
}

const CHANGED_SETTINGS: &str = "different_settings_to_system";

/// `auto` solo los pone debajo de lo que no se sostiene. Se permiten con las piezas ya colocadas: si lo
/// están antes, Bambu Studio reserva margen para ellos y rechaza diseños largos que no los llevan.
fn allow_supports(
    src_3mf: &Path,
    dst_3mf: &Path,
    mut changed: Vec<&str>,
    extra: &[(&str, &str)],
) -> Result<(), CoreError> {
    let mut settings = read_project_settings(&mut open_3mf(src_3mf)?)?;
    for (key, value) in [("enable_support", "1"), ("support_type", "tree(auto)")] {
        settings.insert(key.into(), Value::String(value.into()));
        changed.push(key);
    }
    // Al abrir el proyecto, la ventana de Bambu Studio devuelve a su valor de fábrica lo que cambia del
    // perfil y no está en el primer texto de esta lista.
    let mut lists = match settings.remove(CHANGED_SETTINGS) {
        Some(Value::Array(lists)) if !lists.is_empty() => lists,
        _ => vec![Value::Null],
    };
    lists[0] = Value::String(changed.join(";"));
    settings.insert(CHANGED_SETTINGS.into(), Value::Array(lists));
    let settings = write_project_settings(&settings)?;
    rewrite_3mf(src_3mf, dst_3mf, extra, |name, bytes| {
        Ok(Some(if name == PROJECT_SETTINGS_ENTRY {
            settings.clone().into_bytes()
        } else {
            bytes
        }))
    })
}

/// Sin su pausa, la impresora taparía el hueco vacío.
fn require_pauses(sliced: &Path, expected: &[f64]) -> Result<(), CoreError> {
    if expected.is_empty() {
        return Ok(());
    }
    let found = read_pauses(&read_zip_string(&mut open_3mf(sliced)?, PLATE_GCODE_ENTRY)?);
    let is_same = |(a, b): (&f64, &f64)| (a - b).abs() < 0.01;
    if found.len() == expected.len() && found.iter().zip(expected).all(is_same) {
        return Ok(());
    }
    Err(CoreError::new(
        ErrorCode::ValidationFailed,
        tr!(
            es: "El laminado no se detiene donde hay que meter lo que va en los huecos cerrados: debía parar antes de las capas de {} mm y se detiene antes de las de {} mm.",
            en: "The sliced file does not stop where the parts go into the closed holes: it should stop before the layers at {} mm and it stops before those at {} mm.",
            list_heights(expected),
            list_heights(&found),
        ),
        tr!(
            es: "No se entregó ningún archivo. Convierte otra vez; si se repite, comprueba la versión de Bambu Studio.",
            en: "No file was delivered. Convert again; if it happens again, check the version of Bambu Studio.",
        ),
    ))
}

fn list_heights(heights: &[f64]) -> String {
    let heights: Vec<String> = heights.iter().map(|height| format_dim(*height)).collect();
    if heights.is_empty() {
        "—".to_string()
    } else {
        heights.join(", ")
    }
}

/// Lo que tiene que hacer quien imprime. La boquilla pasa a una capa de lo que sobresalga.
fn pause_note(pauses: &[f64]) -> Option<String> {
    let heights = list_heights(pauses);
    (!pauses.is_empty()).then(|| tr!(
        es: "La impresora se detiene sola para que metas lo que va dentro, a esta altura, justo antes de tapar el hueco: {heights} mm. Colócalo sin que sobresalga, mira el lado de cada imán, fíjalo con una gota de pegamento si puede moverse o saltar a la boquilla, y pulsa Continuar en la pantalla.",
        en: "The printer stops by itself for you to put in what goes inside, at this height, right before the hole is covered: {heights} mm. Place it so that nothing sticks out, check which way each magnet faces, hold it with a drop of glue if it could move or jump to the nozzle, and press Resume on the screen.",
    ))
}

fn normalize_bambu_multicolor_3mf(
    src_3mf: &Path,
    dst_3mf: &Path,
    colors: &[String],
    spec: &PrinterSpec,
    design: &[DesignBody],
) -> Result<(), CoreError> {
    validate_filament_colors(colors)?;
    let mut zin = open_3mf(src_3mf)?;
    let mut settings = read_project_settings(&mut zin)?;
    normalize_project_settings_map(&mut settings, colors, spec);
    let settings = write_project_settings(&settings)?;
    let model_settings = assign_extruders_in_model_settings(
        &read_zip_string(&mut zin, MODEL_SETTINGS_ENTRY)?,
        design,
    )?;

    rewrite_3mf(src_3mf, dst_3mf, &[], |name, bytes| {
        Ok(Some(match name {
            PROJECT_SETTINGS_ENTRY => settings.clone().into_bytes(),
            MODEL_SETTINGS_ENTRY => model_settings.clone().into_bytes(),
            _ => bytes,
        }))
    })
}

fn assign_project_extruders(
    src_3mf: &Path,
    dst_3mf: &Path,
    design: &[DesignBody],
) -> Result<(), CoreError> {
    let model_settings = assign_extruders_in_model_settings(
        &read_zip_string(&mut open_3mf(src_3mf)?, MODEL_SETTINGS_ENTRY)?,
        design,
    )?;
    rewrite_3mf(src_3mf, dst_3mf, &[], |name, bytes| {
        Ok(Some(if name == MODEL_SETTINGS_ENTRY {
            model_settings.clone().into_bytes()
        } else {
            bytes
        }))
    })
}

fn normalize_project_settings_map(
    settings: &mut Map<String, Value>,
    colors: &[String],
    spec: &PrinterSpec,
) {
    let n = colors.len();

    settings.insert(
        "filament_colour".into(),
        Value::Array(colors.iter().cloned().map(Value::String).collect()),
    );

    // El parser C++ de Bambu Studio falla si filament_map/filament_map_2 contienen enteros JSON.
    let one_based_strings: Vec<Value> = (1..=n).map(|i| Value::String(i.to_string())).collect();
    settings.insert(
        "filament_map".into(),
        Value::Array(one_based_strings.clone()),
    );
    settings.insert("filament_map_2".into(), Value::Array(one_based_strings));

    let fallback_profile = settings
        .get("filament_settings_id")
        .and_then(first_as_string)
        .unwrap_or_else(|| spec.filament_profile_name.clone());

    let per_filament_keys: [(&str, &str); 14] = [
        ("filament_nozzle_map", "1"),
        ("filament_volume_map", "0"),
        ("default_filament_profile", fallback_profile.as_str()),
        ("default_filament_colour", ""),
        ("filament_is_mixed", "0"),
        ("filament_mixed_gradient", "0"),
        ("filament_mixed_components", ""),
        ("filament_mixed_gradient_curve", ""),
        ("filament_mixed_gradient_per_part", "0"),
        ("filament_mixed_gradient_range", ""),
        ("filament_mixed_sublayer_ratios", ""),
        ("filament_retract_length_toolchange", "nil"),
        ("filament_retract_restart_extra_toolchange", "nil"),
        ("filament_settings_id", fallback_profile.as_str()),
    ];
    // Dicen qué material es: sin el dato no se inventa.
    let material_keys = ["filament_ids", "filament_type", "filament_vendor"]
        .into_iter()
        .filter(|key| settings.contains_key(*key))
        .map(|key| (key, ""))
        .collect::<Vec<_>>();

    for (key, fallback) in per_filament_keys.into_iter().chain(material_keys) {
        let normalized = normalize_string_list(settings.get(key), n, fallback);
        settings.insert(
            key.into(),
            Value::Array(normalized.into_iter().map(Value::String).collect()),
        );
    }
}

fn normalize_string_list(existing: Option<&Value>, n: usize, fallback: &str) -> Vec<String> {
    let mut items: Vec<String> = match existing {
        Some(Value::Array(arr)) => arr.iter().filter_map(value_to_string).collect(),
        Some(v) => value_to_string(v).into_iter().collect(),
        None => Vec::new(),
    };
    let fill = items
        .first()
        .cloned()
        .unwrap_or_else(|| fallback.to_string());
    items.truncate(n);
    while items.len() < n {
        items.push(fill.clone());
    }
    items
}

fn first_as_string(value: &Value) -> Option<String> {
    match value {
        Value::Array(arr) => arr.first().and_then(value_to_string),
        other => value_to_string(other),
    }
}

fn value_to_string(value: &Value) -> Option<String> {
    match value {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

#[derive(Debug, Default)]
struct ProjectObject {
    id: String,
    name: String,
    extruder: Option<usize>,
    parts: Vec<ProjectPart>,
}

#[derive(Debug, Default)]
struct ProjectPart {
    id: String,
    name: String,
    extruder: Option<usize>,
}

impl ProjectObject {
    fn piece_names(self) -> Vec<String> {
        if self.parts.is_empty() {
            return vec![self.name];
        }
        self.parts.into_iter().map(|part| part.name).collect()
    }
}

fn read_project_objects(xml: &str) -> Result<Vec<ProjectObject>, CoreError> {
    let mut reader = Reader::from_str(xml);
    let mut buf = Vec::new();
    let mut objects: Vec<ProjectObject> = Vec::new();
    let mut depth = 0usize;
    let mut in_object = false;

    loop {
        let event = reader
            .read_event_into(&mut buf)
            .map_err(|e| invalid_xml(MODEL_SETTINGS_ENTRY, &e))?;
        if let Event::Start(ref e) | Event::Empty(ref e) = event {
            let tag = e.name();
            if depth == 1 && tag.as_ref() == "object" {
                in_object = matches!(event, Event::Start(_));
                objects.push(ProjectObject {
                    id: xml_attr(e, "id")?.unwrap_or_default(),
                    ..ProjectObject::default()
                });
            } else if in_object && let Some(object) = objects.last_mut() {
                if depth == 2 && tag.as_ref() == "part" {
                    object.parts.push(ProjectPart {
                        id: xml_attr(e, "id")?.unwrap_or_default(),
                        ..ProjectPart::default()
                    });
                } else if tag.as_ref() == "metadata"
                    && let (Some(key), Some(value)) = (xml_attr(e, "key")?, xml_attr(e, "value")?)
                {
                    let (name, extruder) = match object.parts.last_mut() {
                        Some(part) if depth == 3 => (&mut part.name, &mut part.extruder),
                        _ => (&mut object.name, &mut object.extruder),
                    };
                    match key.as_str() {
                        "name" => *name = value,
                        "extruder" => *extruder = value.parse().ok(),
                        _ => {}
                    }
                }
            }
        }
        match event {
            Event::Start(_) => depth += 1,
            Event::End(_) => {
                depth = depth.saturating_sub(1);
                in_object &= depth > 1;
            }
            Event::Eof => return Ok(objects),
            _ => {}
        }
        buf.clear();
    }
}

/// Extrusor (desde 1) de cada parte de un proyecto o de un laminado, por su número.
pub(crate) fn read_part_extruders(archive: &Path) -> Result<HashMap<String, usize>, CoreError> {
    let model_settings = read_zip_string(&mut open_3mf(archive)?, MODEL_SETTINGS_ENTRY)?;
    Ok(read_project_objects(&model_settings)?
        .into_iter()
        .flat_map(|object| {
            let inherited = object.extruder;
            object
                .parts
                .into_iter()
                .filter_map(move |part| Some((part.id, part.extruder.or(inherited)?)))
        })
        .collect())
}

/// Da a cada parte el nombre y el filamento de su cuerpo. Bambu Studio numera los extrusores por su
/// cuenta y llama a las partes como el conjunto.
fn assign_extruders_in_model_settings(
    xml: &str,
    design: &[DesignBody],
) -> Result<String, CoreError> {
    let mut reader = Reader::from_str(xml);
    let mut writer = Writer::new(Cursor::new(Vec::new()));
    let mut buf = Vec::new();
    let mut depth = 0usize;
    let mut in_object = false;
    let mut skipping = false;
    // Las partes salen en el orden de los componentes del conjunto, que es el de los cuerpos.
    let mut bodies = design.iter();

    loop {
        let event = reader
            .read_event_into(&mut buf)
            .map_err(|e| invalid_xml(MODEL_SETTINGS_ENTRY, &e))?;
        match event {
            Event::Start(ref e) | Event::Empty(ref e)
                if in_object && is_reassigned_metadata(e, depth)? =>
            {
                skipping = matches!(event, Event::Start(_));
            }
            Event::End(_) if skipping => skipping = false,
            _ if skipping => {}
            Event::Start(ref e) => {
                writer
                    .write_event(Event::Start(e.borrow()))
                    .map_err(xml_err)?;
                if depth == 1 && e.name().as_ref() == "object" {
                    in_object = true;
                    let extruder = bodies.as_slice().first().map_or(1, |body| body.extruder);
                    write_metadata(&mut writer, "extruder", &extruder.to_string())?;
                } else if in_object
                    && depth == 2
                    && e.name().as_ref() == "part"
                    && let Some(body) = bodies.next()
                {
                    write_metadata(&mut writer, "name", &body.name)?;
                    write_metadata(&mut writer, "extruder", &body.extruder.to_string())?;
                }
                depth += 1;
            }
            Event::End(_) => {
                depth = depth.saturating_sub(1);
                in_object &= depth > 1;
                writer.write_event(event).map_err(xml_err)?;
            }
            Event::Eof => return into_utf8(writer, MODEL_SETTINGS_ENTRY),
            event => writer.write_event(event).map_err(xml_err)?,
        }
        buf.clear();
    }
}

/// Metadatos que escribe [`assign_extruders_in_model_settings`]: el extrusor del objeto y el nombre y
/// el extrusor de cada parte.
fn is_reassigned_metadata(e: &BytesStart<'_>, depth: usize) -> Result<bool, CoreError> {
    if e.name().as_ref() != "metadata" {
        return Ok(false);
    }
    Ok(match xml_attr(e, "key")?.as_deref() {
        Some("extruder") => depth == 2 || depth == 3,
        Some("name") => depth == 3,
        _ => false,
    })
}

fn write_metadata(
    writer: &mut Writer<Cursor<Vec<u8>>>,
    key: &str,
    value: &str,
) -> Result<(), CoreError> {
    let mut elem = BytesStart::new("metadata");
    elem.push_attribute(("key", key));
    elem.push_attribute(("value", value));
    writer.write_event(Event::Empty(elem)).map_err(xml_err)
}

fn into_utf8(writer: Writer<Cursor<Vec<u8>>>, entry: &str) -> Result<String, CoreError> {
    String::from_utf8(writer.into_inner().into_inner()).map_err(|e| {
        CoreError::new(
            ErrorCode::ArchiveError,
            tr!(
                es: "UTF-8 inválido al escribir {entry}: {e}",
                en: "Invalid UTF-8 while writing {entry}: {e}",
            ),
            tr!(
                es: "Verifica los nombres de objetos en el modelo.",
                en: "Check the object names in the model.",
            ),
        )
    })
}

/// Escribe en el laminado para qué impresora y qué filamentos es. Por línea de comandos Bambu Studio lo
/// deja vacío o a medias, y su ventana lo exige para enviar el archivo a la impresora.
fn identify_printer_and_filaments(
    sliced: &Path,
    dst: &Path,
    ids: &BambuIds,
    filament_count: usize,
) -> Result<PathBuf, CoreError> {
    let slice_info = read_zip_string(&mut open_3mf(sliced)?, SLICE_INFO_ENTRY)?;
    let slice_info = fill_slice_info(&slice_info, ids, filament_count)?;
    rewrite_3mf(sliced, dst, &[], |name, bytes| {
        Ok(Some(if name == SLICE_INFO_ENTRY {
            slice_info.clone().into_bytes()
        } else {
            bytes
        }))
    })?;
    Ok(dst.to_path_buf())
}

/// Quita del laminado el modelo editable. Si lo lleva, la ventana de Bambu Studio lo abre como un proyecto
/// y pide laminarlo otra vez; sin él, muestra lo laminado y deja imprimir. Es lo mismo que guarda Bambu
/// Studio al exportar solo la placa laminada, hecho aquí sobre el archivo que ya pasó las comprobaciones.
fn keep_only_the_slice(sliced: &Path, dst: &Path) -> Result<(), CoreError> {
    rewrite_3mf(sliced, dst, &[], |name, bytes| match name {
        ROOT_MODEL_ENTRY => without_elements(&bytes, name, &["object", "item"]).map(Some),
        MODEL_SETTINGS_ENTRY => {
            without_elements(&bytes, name, &["object", "model_instance", "assemble"]).map(Some)
        }
        _ if name.starts_with("3D/") => Ok(None),
        _ => Ok(Some(bytes)),
    })
}

fn without_elements(xml: &[u8], entry: &str, names: &[&str]) -> Result<Vec<u8>, CoreError> {
    let text = std::str::from_utf8(xml).map_err(|e| {
        CoreError::new(
            ErrorCode::ArchiveError,
            tr!(es: "{entry} no está en UTF-8: {e}", en: "{entry} is not UTF-8: {e}"),
            tr!(es: "Vuelve a generar el archivo 3MF.", en: "Generate the 3MF file again."),
        )
    })?;
    let mut reader = Reader::from_str(text);
    let mut writer = Writer::new(Cursor::new(Vec::new()));
    let mut buf = Vec::new();
    let mut inside = 0usize;
    loop {
        let event = reader
            .read_event_into(&mut buf)
            .map_err(|e| invalid_xml(entry, &e))?;
        match event {
            Event::Eof => return into_utf8(writer, entry).map(String::into_bytes),
            Event::Start(ref e) if inside > 0 || names.contains(&e.name().as_ref()) => inside += 1,
            Event::End(_) if inside > 0 => inside -= 1,
            Event::Empty(ref e) if names.contains(&e.name().as_ref()) => {}
            _ if inside > 0 => {}
            event => writer.write_event(event).map_err(xml_err)?,
        }
        buf.clear();
    }
}

fn fill_slice_info(xml: &str, ids: &BambuIds, filament_count: usize) -> Result<String, CoreError> {
    // La P2S tiene una sola boquilla: todos los filamentos pedidos van a la 1.
    let nozzle_of_each = vec!["1"; filament_count].join(" ");
    let mut reader = Reader::from_str(xml);
    let mut writer = Writer::new(Cursor::new(Vec::new()));
    let mut buf = Vec::new();
    loop {
        let event = reader
            .read_event_into(&mut buf)
            .map_err(|e| invalid_xml(SLICE_INFO_ENTRY, &e))?;
        let filled = match &event {
            Event::Start(e) | Event::Empty(e) => match e.name().as_ref() {
                "metadata" => match xml_attr(e, "key")?.as_deref() {
                    Some("printer_model_id") => Some(("value", ids.printer_model.as_deref())),
                    Some("filament_maps") => Some(("value", Some(nozzle_of_each.as_str()))),
                    // Por línea de comandos Bambu Studio no lo calcula: escribe 0 o el número que hubiera
                    // en memoria.
                    Some("first_layer_time") => Some(("value", Some("0"))),
                    _ => None,
                },
                "filament" => Some(("tray_info_idx", ids.filament.as_deref())),
                _ => None,
            },
            Event::Eof => return into_utf8(writer, SLICE_INFO_ENTRY),
            _ => None,
        };
        let event = match (event, filled) {
            (Event::Start(e), Some((key, Some(value)))) => Event::Start(with_attr(&e, key, value)?),
            (Event::Empty(e), Some((key, Some(value)))) => Event::Empty(with_attr(&e, key, value)?),
            (event, _) => event,
        };
        writer.write_event(event).map_err(xml_err)?;
        buf.clear();
    }
}

fn with_attr(e: &BytesStart<'_>, key: &str, value: &str) -> Result<BytesStart<'static>, CoreError> {
    let mut attributes = Vec::new();
    for attribute in e.attributes() {
        attributes.push(attribute.map_err(|err| invalid_xml(SLICE_INFO_ENTRY, &err.into()))?);
    }
    let mut filled = e.to_owned();
    filled.clear_attributes();
    let mut is_missing = true;
    for attribute in attributes {
        if attribute.key.as_ref() == key {
            filled.push_attribute((key, value));
            is_missing = false;
        } else {
            filled.push_attribute(attribute);
        }
    }
    if is_missing {
        filled.push_attribute((key, value));
    }
    Ok(filled)
}

pub fn parse_slice_summary(gcode_3mf_path: &Path) -> Result<SliceSummary, CoreError> {
    Ok(read_slice(gcode_3mf_path)?.summary)
}

/// Bambu Studio avisa con una clave interna, no con un texto.
fn explain_slicer_warning(key: &str) -> String {
    match key {
        "bed_temperature_too_high_than_filament" => tr!(
            es: "La cama caliente puede ablandar el filamento y atascar la boquilla: mantén la impresora ventilada, por ejemplo con la puerta abierta.",
            en: "The hot bed can soften the filament and clog the nozzle: keep the printer ventilated, for example with the front door open.",
        ),
        _ => tr!(
            es: "El laminador avisa: «{key}». Abre el proyecto .3mf en Bambu Studio para revisarlo antes de imprimir.",
            en: "The slicer warns: \"{key}\". Open the .3mf project in Bambu Studio to check it before printing.",
        ),
    }
}

/// Lo que todo laminado da por supuesto y la persona no ve en el archivo.
fn profile_warning(printer: &PrinterSpec, strength: Strength) -> String {
    let material = printer.material();
    if strength == Strength::Strong {
        return tr!(
            es: "Laminado resistente para {material}: 6 paredes y 25 % de relleno. Para imprimir con otro material, pide que se lamine con ese.",
            en: "Sliced strong for {material}: 6 walls and 25 % infill. To print with another material, ask for it to be sliced with that one.",
        );
    }
    tr!(
        es: "Laminado para {material}. Para imprimir con otro material, pide que se lamine con ese.",
        en: "Sliced for {material}. To print with another material, ask for it to be sliced with that one.",
    )
}

fn read_slice(gcode_3mf_path: &Path) -> Result<SliceReading, CoreError> {
    let mut zin = open_3mf(gcode_3mf_path)?;
    let slice_info_xml = read_zip_string(&mut zin, SLICE_INFO_ENTRY)?;
    let mut slice = parse_slice_info_xml(&slice_info_xml)?;
    let summary = &mut slice.summary;

    if !slice.unreadable.is_empty() {
        summary.warnings.push(tr!(
            es: "No se pudo leer del laminado: {}. Si aparece un 0, no es el valor real: compruébalo en Bambu Studio antes de imprimir.",
            en: "Could not read from the sliced file: {}. If it shows as 0, that is not the real value: check it in Bambu Studio before printing.",
            slice.unreadable.join(", "),
        ));
    }
    let mut purged = None;
    if let Some(gcode_text) = read_zip_string_opt(&mut zin, PLATE_GCODE_ENTRY)? {
        purged = purged_grams(&gcode_text, &summary.filaments);
        summary.filament_changes = count_filament_changes(&gcode_text);
        slice.has_brim = gcode_text.contains("\n; FEATURE: Brim");
    }

    if slice.unidentified {
        summary.warnings.push(tr!(
            es: "El archivo laminado no dice para qué impresora o filamento es. Si Bambu Studio no deja enviarlo, abre el proyecto .3mf, elige la Bambu Lab P2S y lamina otra vez.",
            en: "The sliced file does not say which printer or filament it is for. If Bambu Studio does not let you send it, open the .3mf project, choose the Bambu Lab P2S and slice again.",
        ));
    }
    if summary.filaments.len() >= 2 {
        let mut note = tr!(
            es: "{} colores y {} cambios de filamento: al enviar la impresión, comprueba que cada color salga de la ranura del AMS donde lo cargaste.",
            en: "{} colors and {} filament changes: when you send the print, check that each color comes from the AMS slot where you loaded it.",
            summary.filaments.len(),
            summary.filament_changes,
        );
        if let Some(purged) = purge_note(purged, summary) {
            note = format!("{note} {purged}");
        }
        summary.warnings.push(note);
    }

    Ok(slice)
}

/// Gramos que se gastan al cambiar de color: todo lo que no queda en la pieza ni en sus soportes. La
/// impresora purga por su cuenta y esas líneas no están en el G-code. Bambu Studio escribe cada `E` como lo
/// que avanza en su línea, no como un total.
fn purged_grams(gcode: &str, filaments: &[FilamentUsage]) -> Option<f64> {
    let grams: f64 = filaments.iter().map(|used| used.used_grams).sum();
    let meters: f64 = filaments.iter().map(|used| used.used_meters).sum();
    let mut on_piece = false;
    let mut kept_mm = 0.0;
    for line in gcode.lines().map(str::trim) {
        if let Some(feature) = line.strip_prefix("; FEATURE: ") {
            on_piece = !matches!(feature, "Custom" | "Prime tower");
        } else if on_piece && ["G1 ", "G2 ", "G3 "].iter().any(|g| line.starts_with(g)) {
            let words = line.split(';').next().unwrap_or_default();
            let mut words = words.split_whitespace().skip(1);
            let is_moving = words.clone().any(|word| word.starts_with(['X', 'Y']));
            let extruded = words.find_map(|word| word.strip_prefix('E')?.parse::<f64>().ok());
            kept_mm += extruded
                .filter(|mm| is_moving && *mm > 0.0)
                .unwrap_or_default();
        }
    }
    let kept = kept_mm / 1000.0 * grams / meters;
    (kept > 0.0 && kept <= grams).then_some(grams - kept)
}

/// Con qué gasto de más conviene avisar de cómo bajarlo.
const WORTH_SAVING_GRAMS: f64 = 5.0;

fn purge_note(purged: Option<f64>, summary: &SliceSummary) -> Option<String> {
    let purged = purged?;
    let total = summary.total_weight_grams;
    let spent = tr!(
        es: "De los {total:.1} g, {purged:.1} g se gastan en cambiar de color.",
        en: "Of the {total:.1} g, {purged:.1} g are spent on changing colors.",
    );
    if purged < WORTH_SAVING_GRAMS || purged < total / 3.0 {
        return Some(spent);
    }
    Some(tr!(
        es: "{spent} Cada capa con dos colores es un cambio: si un color llega más hondo de lo que se ve, déjalo en 1 mm de fondo y gastarás menos plástico y tiempo.",
        en: "{spent} Each layer with two colors is one change: if a color goes deeper than what can be seen, make it 1 mm deep and you will use less plastic and time.",
    ))
}

/// Lo leído de un laminado. Un dato ilegible queda a 0 en `summary`, como exige el contrato del
/// manifiesto, y se nombra en `unreadable`.
struct SliceReading {
    summary: SliceSummary,
    unreadable: Vec<String>,
    /// Números de los filamentos de los que no consta que se gasten 0 g.
    used_filaments: Vec<usize>,
    /// Falta el código de la impresora o el de algún filamento.
    unidentified: bool,
    has_supports: bool,
    has_brim: bool,
}

fn parse_amount(text: Option<String>) -> Option<f64> {
    let amount: f64 = text?.trim().parse().ok()?;
    (amount.is_finite() && amount >= 0.0).then_some(amount)
}

fn parse_slice_info_xml(xml: &str) -> Result<SliceReading, CoreError> {
    let mut reader = Reader::from_str(xml);
    let mut buf = Vec::new();
    let mut estimated_seconds = None;
    let mut total_weight_grams = None;
    let mut unreadable = Vec::new();
    let mut used_filaments = Vec::new();
    let mut unidentified = false;
    let mut has_supports = false;
    let mut printer_model_id = String::new();
    let mut filament_maps = String::new();
    let mut filaments = Vec::new();
    let mut weighed = Some(0.0);
    let mut warnings = Vec::new();

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(ref e)) | Ok(Event::Empty(ref e)) => match e.name().as_ref() {
                "metadata" => {
                    let key = xml_attr(e, "key")?;
                    let value = xml_attr(e, "value")?;
                    match key.as_deref() {
                        Some("prediction") => estimated_seconds = parse_amount(value),
                        Some("weight") => total_weight_grams = parse_amount(value),
                        Some("printer_model_id") => printer_model_id = value.unwrap_or_default(),
                        Some("filament_maps") => filament_maps = value.unwrap_or_default(),
                        _ => {}
                    }
                }
                "filament" => {
                    let id_str = xml_attr(e, "id")?.unwrap_or_default();
                    let filament_id = id_str.parse::<u32>().unwrap_or(0);
                    let filament_type = xml_attr(e, "type")?.unwrap_or_default();
                    let hex_color = xml_attr(e, "color")?.unwrap_or_default();
                    let code = xml_attr(e, "tray_info_idx")?.unwrap_or_default();
                    unidentified |= code.trim().is_empty();
                    // `support_used` solo dice que estaban permitidos.
                    has_supports |= xml_attr(e, "used_for_support")?.as_deref() == Some("true");
                    let used_grams = parse_amount(xml_attr(e, "used_g")?);
                    let used_meters = parse_amount(xml_attr(e, "used_m")?);
                    if used_grams.is_none() || used_meters.is_none() {
                        unreadable.push(tr!(
                            es: "consumo del filamento {filament_id}",
                            en: "usage of filament {filament_id}",
                        ));
                    }
                    // El consumo llega con dos decimales: un detalle diminuto gasta 0.00 g y algún metro.
                    if used_grams != Some(0.0) || used_meters.is_some_and(|meters| meters > 0.0) {
                        used_filaments.push(filament_id as usize);
                    }
                    weighed = used_grams.and_then(|grams| Some(weighed? + grams));
                    filaments.push(FilamentUsage {
                        filament_id,
                        filament_type,
                        hex_color,
                        used_grams: used_grams.unwrap_or_default(),
                        used_meters: used_meters.unwrap_or_default(),
                    });
                }
                "warning" => {
                    let msg = xml_attr(e, "msg")?.unwrap_or_default();
                    if !msg.is_empty() {
                        warnings.push(explain_slicer_warning(&msg));
                    }
                }
                _ => {}
            },
            Ok(Event::Eof) => break,
            Err(e) => {
                return Err(CoreError::new(
                    ErrorCode::ArchiveError,
                    tr!(
                        es: "XML inválido en {SLICE_INFO_ENTRY}: {e}",
                        en: "Invalid XML in {SLICE_INFO_ENTRY}: {e}",
                    ),
                    tr!(es: "Vuelve a laminar el archivo.", en: "Slice the file again."),
                ));
            }
            _ => {}
        }
        buf.clear();
    }

    if filaments.is_empty() {
        weighed = None;
        unreadable.push(tr!(es: "consumo de cada filamento", en: "usage of each filament"));
    }
    // Ninguna impresión dura 0 s; una pieza diminuta sí puede pesar 0.00 g.
    let estimated_seconds = estimated_seconds.map(|seconds| seconds.round() as u64);
    let estimated_seconds = estimated_seconds.filter(|&seconds| seconds > 0);
    if estimated_seconds.is_none() {
        unreadable.insert(0, tr!(es: "tiempo estimado", en: "estimated time"));
    }
    let total_weight_grams = total_weight_grams.filter(|&grams| grams > 0.0).or(weighed);
    if total_weight_grams.is_none() {
        unreadable.push(tr!(es: "peso total", en: "total weight"));
    }

    Ok(SliceReading {
        unidentified: unidentified || printer_model_id.trim().is_empty(),
        summary: SliceSummary {
            estimated_seconds: estimated_seconds.unwrap_or_default(),
            total_weight_grams: total_weight_grams.unwrap_or_default(),
            filament_changes: 0,
            filaments,
            warnings,
            printer_model_id,
            filament_maps,
        },
        unreadable,
        used_filaments,
        has_supports,
        has_brim: false,
    })
}

fn count_filament_changes(gcode: &str) -> u32 {
    let toolchange_markers = gcode
        .lines()
        .filter(|line| line.trim_start().starts_with("; toolchange #"))
        .count() as u32;
    if toolchange_markers > 0 {
        return toolchange_markers;
    }

    for line in gcode.lines() {
        let trimmed = line.trim_start();
        if let Some(rest) = trimmed.strip_prefix("; filament_change_times")
            && let Some((_, val)) = rest.split_once('=')
        {
            let trimmed_val = val.trim();
            if let Ok(count) = trimmed_val.parse::<u32>() {
                return count;
            }
            let items = trimmed_val
                .split(',')
                .filter(|s| !s.trim().is_empty())
                .count();
            if items > 0 {
                return items as u32;
            }
        }
    }
    0
}

fn extract_plate_preview(project_3mf: &Path, preview_png: &Path) -> Result<(), CoreError> {
    let mut zin = open_3mf(project_3mf)?;
    let Ok(mut entry) = zin.by_name(PLATE_PREVIEW_ENTRY) else {
        return Ok(());
    };
    let mut bytes = Vec::new();
    entry.read_to_end(&mut bytes).map_err(io_err)?;
    write_atomic(preview_png, |out| out.write_all(&bytes).map_err(io_err))
}

/// Bambu Studio exporta `export_name` dentro de `out_dir`.
async fn run_slicer(
    exe: &Path,
    options: &[String],
    input: &Path,
    out_dir: &Path,
    export_name: &str,
    label: &str,
) -> Result<PathBuf, SlicerError> {
    fs::create_dir_all(out_dir).map_err(io_err)?;
    let mut args = options.to_vec();
    args.push(format!("--outputdir={}", out_dir.display()));
    args.push(format!("--export-3mf={export_name}"));
    args.push(input.display().to_string());
    slicer::run(exe, &args, out_dir, label)
        .await
        .map_err(|failure| explain_exit_code(failure, label, out_dir))?;

    let exported = out_dir.join(export_name);
    if !exported.is_file() {
        return Err(CoreError::new(
            ErrorCode::ProcessFailed,
            tr!(
                es: "{label} terminó sin error pero no produjo {export_name}.",
                en: "{label} finished without errors but did not produce {export_name}.",
            ),
            tr!(
                es: "Revisa la geometría del modelo y los perfiles P2S.",
                en: "Check the geometry of the model and the P2S profiles.",
            ),
        )
        .into());
    }
    Ok(exported)
}

fn join_paths(paths: &[PathBuf]) -> String {
    paths
        .iter()
        .map(|p| p.to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join(";")
}

pub(crate) fn escape_xml_attr(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(ch),
        }
    }
    out
}

fn xml_err(err: std::io::Error) -> CoreError {
    CoreError::new(
        ErrorCode::ArchiveError,
        tr!(es: "Error escribiendo XML: {err}", en: "Could not write the XML: {err}"),
        tr!(es: "Verifica el formato del archivo 3MF.", en: "Check the format of the 3MF file."),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cad::read_placed_items;
    use crate::lang::{Language, use_in_this_thread};
    use crate::placement::tests::{
        box_xml, delivered_model, delivered_settings, named_parts, printed_gcode,
    };
    use crate::pockets::Pocket;
    use crate::threemf::write_zip;
    use crate::validation::ModelVerdict;
    use serde_json::json;
    use std::collections::BTreeSet;
    use tempfile::TempDir;

    const COLORS: [&str; 2] = ["#4A6FA5", "#D9822B"];

    fn colors() -> Vec<String> {
        COLORS.map(String::from).to_vec()
    }

    /// 3MF como el de `cad`: tres piezas, naranja, naranja y azul; la del medio, girada, en alto y
    /// apoyada de lado en la primera.
    fn write_source(path: &Path) {
        let mesh = r#"<mesh><vertices><vertex x="0" y="0" z="0"/><vertex x="10" y="0" z="0"/><vertex x="0" y="10" z="0"/><vertex x="0" y="0" z="10"/></vertices><triangles><triangle v1="0" v2="2" v3="1"/><triangle v1="0" v2="1" v3="3"/><triangle v1="1" v2="2" v3="3"/><triangle v1="0" v2="3" v3="2"/></triangles></mesh>"#;
        let model = format!(
            r##"<?xml version="1.0" encoding="UTF-8"?>
<model unit="millimeter" xmlns="http://schemas.microsoft.com/3dmanufacturing/core/2015/02">
 <metadata name="Title">conjunto</metadata>
 <resources>
  <basematerials id="1"><base name="n" displaycolor="#D9822BFF"/><base name="a" displaycolor="#4A6FA5FF"/></basematerials>
  <object id="3" type="model" name="tapón ñ" pid="1" pindex="0">{mesh}</object>
  <object id="4" type="model" name="cajón &amp; 日本" pid="1" pindex="0">{mesh}</object>
  <object id="5" type="model" name="base" pid="1" pindex="1">{mesh}</object>
 </resources>
 <build><item objectid="3"/><item objectid="4" transform="0 1 0 -1 0 0 0 0 1 9 10 4"/><item objectid="5" transform="1 0 0 0 1 0 0 0 1 20 0 0"/></build>
</model>"##
        );
        write_zip(path, &[(ROOT_MODEL_ENTRY, model.as_bytes())]);
    }

    fn design_of(source: &Path, colors: &[String]) -> Result<Vec<DesignBody>, CoreError> {
        read_design(source, &plan_item_extruders(source, colors)?)
    }

    /// Bambu Studio llama a las partes como el conjunto y no sabe de filamentos.
    fn bambu_model_settings(design: &[DesignBody], job_name: &str) -> String {
        let names: Vec<String> = (1..=design.len())
            .map(|n| format!("{job_name}_{n}"))
            .collect();
        let parts: Vec<(&str, usize)> = names.iter().map(|name| (name.as_str(), 1)).collect();
        delivered_settings(job_name, &parts)
    }

    fn write_bambu_project(path: &Path, design: &[DesignBody], job_name: &str) {
        let model = delivered_model(design, job_name);
        write_project_with(path, &model, &bambu_model_settings(design, job_name));
    }

    fn write_project_with(path: &Path, model: &str, model_settings: &str) {
        let settings = json!({
            "filament_colour": ["#FFFFFF"],
            "filament_map": [1, 2],
            "filament_map_2": "1",
            "filament_settings_id": ["Bambu PLA Basic @BBL P2S"],
            "layer_height": "0.20",
            "wipe_tower_x": ["164.864"],
            "wipe_tower_y": ["217.697"],
            "flush_multiplier": ["1"]
        })
        .to_string();
        let model = model.replace(
            "<resources>",
            r#"<metadata name="Application">BambuStudio</metadata><metadata name="BambuStudio:3mfVersion">1</metadata><resources>"#,
        );
        write_zip(
            path,
            &[
                (
                    PACKAGE_RELS_ENTRY,
                    b"<Relationships>/Metadata/plate_1.png</Relationships>",
                ),
                (ROOT_MODEL_ENTRY, model.as_bytes()),
                (PROJECT_SETTINGS_ENTRY, settings.as_bytes()),
                (MODEL_SETTINGS_ENTRY, model_settings.as_bytes()),
                (PLATE_PREVIEW_ENTRY, b"png de la placa"),
            ],
        );
    }

    fn write_sliced(
        path: &Path,
        design: &[DesignBody],
        model: &str,
        object: &str,
        body_gcode: &str,
        second_filament_grams: &str,
    ) {
        let more_filaments: String = (3..=design.iter().map(|body| body.extruder).max().unwrap_or(0))
            .map(|id| {
                format!(r##"<filament id="{id}" tray_info_idx="" type="PLA" color="#000000" used_m="1.00" used_g="3.00"/>"##)
            })
            .collect();
        let second_filament_meters = match second_filament_grams {
            "0" => "0",
            _ => "3.44",
        };
        let slice_info = format!(
            r##"<?xml version="1.0" encoding="UTF-8"?>
<config>
  <plate>
    <object identify_id="8" name="{object}" skipped="false" />
    <metadata key="printer_model_id" value=""/>
    <metadata key="prediction" value="5098"/>
    <metadata key="weight" value="23.24"/>
    <metadata key="filament_maps" value="1"/>
    <filament id="1" tray_info_idx="" type="PLA" color="#4A6FA5" used_m="4.23" used_g="12.82"/>
    <filament id="2" tray_info_idx="" type="PLA" color="#D9822B" used_m="{second_filament_meters}" used_g="{second_filament_grams}"/>{more_filaments}
    <warning msg="bed_temperature_too_high_than_filament" level="3" error_code="1000C001"/>
  </plate>
  <plate><object identify_id="9" name="en otra placa"/></plate>
</config>"##
        );
        let gcode =
            format!("G28\n; toolchange #1\nM620 S1A\n; toolchange #2\nM620 S0A\n{body_gcode}");
        write_zip(
            path,
            &[
                (ROOT_MODEL_ENTRY, model.as_bytes()),
                (
                    MODEL_SETTINGS_ENTRY,
                    delivered_settings(object, &named_parts(design)).as_bytes(),
                ),
                (SLICE_INFO_ENTRY, slice_info.as_bytes()),
                (PLATE_GCODE_ENTRY, gcode.as_bytes()),
            ],
        );
    }

    fn extruder_by_part(archive: &Path) -> Vec<(String, Option<usize>)> {
        let xml = read_zip_string(&mut open_3mf(archive).unwrap(), MODEL_SETTINGS_ENTRY).unwrap();
        read_project_objects(&xml)
            .unwrap()
            .into_iter()
            .flat_map(|object| object.parts)
            .map(|part| (part.name, part.extruder))
            .collect()
    }

    #[test]
    fn the_ids_are_written_even_where_the_slicer_left_no_place_for_them() {
        let ids = BambuIds {
            printer_model: Some("N7".into()),
            filament: Some("GFA00".into()),
        };
        let xml = r#"<config><metadata key="printer_model_id"/><filament id="1"/><filament id="2" tray_info_idx=""/></config>"#;
        assert_eq!(
            fill_slice_info(xml, &ids, 2).unwrap(),
            r#"<config><metadata key="printer_model_id" value="N7"/><filament id="1" tray_info_idx="GFA00"/><filament id="2" tray_info_idx="GFA00"/></config>"#
        );
    }

    /// Lo que escribe Bambu Studio cuando no lo calcula.
    #[test]
    fn a_first_layer_time_read_from_garbage_is_not_delivered() {
        let ids = BambuIds {
            printer_model: None,
            filament: None,
        };
        let xml = r#"<config><metadata key="first_layer_time" value="17406484905611381119647744.000000"/><metadata key="prediction" value="4917"/></config>"#;
        assert_eq!(
            fill_slice_info(xml, &ids, 1).unwrap(),
            r#"<config><metadata key="first_layer_time" value="0"/><metadata key="prediction" value="4917"/></config>"#
        );
    }

    /// La forma es la de `bambu-studio --min-save`, que su ventana abre lista para imprimir.
    #[test]
    fn the_delivered_slice_carries_no_editable_model() {
        let tmp = TempDir::new().unwrap();
        let [full, slim] = ["full.3mf", "slim.3mf"].map(|name| tmp.path().join(name));
        let model = r#"<model><metadata name="Title">a &amp; ñ</metadata><resources><object id="3"><components><component objectid="1"/></components></object><object id="4"/></resources><build p:UUID="2c"><item objectid="3"/></build></model>"#;
        let settings = r#"<config><object id="3"><metadata key="name" value="a"/><part id="1"><metadata key="extruder" value="1"/></part></object><plate><metadata key="gcode_file" value="Metadata/plate_1.gcode"/><model_instance><metadata key="object_id" value="3"/></model_instance></plate><assemble></assemble></config>"#;
        write_zip(
            &full,
            &[
                (ROOT_MODEL_ENTRY, model.as_bytes()),
                ("3D/_rels/3dmodel.model.rels", b"<Relationships/>"),
                ("3D/Objects/object_1.model", b"<model/>"),
                (MODEL_SETTINGS_ENTRY, settings.as_bytes()),
                (PLATE_GCODE_ENTRY, b"G28"),
            ],
        );
        keep_only_the_slice(&full, &slim).unwrap();
        let expected = [
            (
                ROOT_MODEL_ENTRY,
                r#"<model><metadata name="Title">a &amp; ñ</metadata><resources></resources><build p:UUID="2c"></build></model>"#,
            ),
            (
                MODEL_SETTINGS_ENTRY,
                r#"<config><plate><metadata key="gcode_file" value="Metadata/plate_1.gcode"/></plate></config>"#,
            ),
            (PLATE_GCODE_ENTRY, "G28"),
        ]
        .map(|(name, text)| (name.to_string(), text.as_bytes().to_vec()));
        assert_eq!(entries(&slim), expected);
    }

    #[test]
    fn validates_layer_height_bounds() {
        assert!(validate_layer_height(None, 0.4).is_ok());
        for good in [0.08, 0.20, 0.28] {
            assert!(validate_layer_height(Some(good), 0.4).is_ok(), "{good}");
        }
        for bad in [0.07, 0.29, 0.30, f64::NAN] {
            assert!(validate_layer_height(Some(bad), 0.4).is_err(), "{bad}");
        }
        for (language, allowed) in [
            (Language::Es, "(permitido: de 0.08 a 0.28 mm)"),
            (Language::En, "(allowed: 0.08 to 0.28 mm)"),
        ] {
            let _language = use_in_this_thread(language);
            let err = validate_layer_height(Some(0.9), 0.4).unwrap_err();
            assert!(err.message.contains(allowed), "{err}");
            assert!(!err.to_string().contains("..="), "{err}");
        }
    }

    #[test]
    fn the_project_gives_each_piece_the_filament_of_its_color() {
        let tmp = TempDir::new().unwrap();
        let [source, raw, project] =
            ["m.3mf", "raw.3mf", "p.3mf"].map(|name| tmp.path().join(name));
        write_source(&source);
        let design = design_of(&source, &colors()).unwrap();
        write_bambu_project(&raw, &design, "conjunto");

        let spec = PrinterSpec::bambu_p2s_default();
        normalize_bambu_multicolor_3mf(&raw, &project, &colors(), &spec, &design).unwrap();

        let expected = [("tapón ñ", 2), ("cajón & 日本", 2), ("base", 1)]
            .map(|(name, extruder)| (name.to_string(), Some(extruder)));
        assert_eq!(extruder_by_part(&project), expected);
    }

    #[test]
    fn normalizes_filament_settings_as_strings_with_one_value_per_color() {
        let tmp = TempDir::new().unwrap();
        let [source, raw, project] =
            ["m.3mf", "raw.3mf", "p.3mf"].map(|name| tmp.path().join(name));
        write_source(&source);
        let design = design_of(&source, &colors()).unwrap();
        write_bambu_project(&raw, &design, "conjunto");
        let spec = PrinterSpec::bambu_p2s_default();
        normalize_bambu_multicolor_3mf(&raw, &project, &colors(), &spec, &design).unwrap();

        let text =
            read_zip_string(&mut open_3mf(&project).unwrap(), PROJECT_SETTINGS_ENTRY).unwrap();
        let settings: Map<String, Value> = serde_json::from_str(&text).unwrap();
        assert_eq!(settings["filament_map"], json!(["1", "2"]));
        assert_eq!(settings["filament_map_2"], json!(["1", "2"]));
        assert_eq!(settings["filament_colour"], json!(COLORS));
        for key in [
            "filament_nozzle_map",
            "filament_volume_map",
            "default_filament_profile",
            "default_filament_colour",
            "filament_is_mixed",
            "filament_mixed_gradient",
            "filament_mixed_components",
            "filament_mixed_gradient_curve",
            "filament_mixed_gradient_per_part",
            "filament_mixed_gradient_range",
            "filament_mixed_sublayer_ratios",
            "filament_retract_length_toolchange",
            "filament_retract_restart_extra_toolchange",
            "filament_settings_id",
        ] {
            let values = settings[key].as_array().unwrap();
            assert_eq!(values.len(), 2, "{key}");
            assert!(values.iter().all(Value::is_string), "{key}");
        }
        // Lo que el proyecto no dice del material no se inventa.
        for key in ["filament_ids", "filament_type", "filament_vendor"] {
            assert!(!settings.contains_key(key), "{key}");
        }
    }

    #[test]
    fn the_plastic_of_the_color_changes_is_what_does_not_stay_in_the_piece() {
        let _language = use_in_this_thread(Language::Es);
        let used = |used_grams, used_meters| FilamentUsage {
            filament_id: 1,
            filament_type: "PLA".into(),
            hex_color: "#FFFFFF".into(),
            used_grams,
            used_meters,
        };
        // 4 m de 10 m quedan en la pieza: ni la torre, ni lo que se retrae y se repone.
        let gcode = "; FEATURE: Outer wall\nG1 X1 Y1 E2000\nG1 E-.8 F1800\nG1 X2 E-.5\nG1 E.8\n\
            ; FEATURE: Prime tower\nG1 X9 E3000\n; FEATURE: Support\nG3 X1 Y1 I2 E2000 ; E9\n; FEATURE: Custom\nG1 X3 E50\n";
        let purged = purged_grams(gcode, &[used(20.0, 6.0), used(10.0, 4.0)]).unwrap();
        assert!((purged - 18.0).abs() < 1e-9, "{purged}");
        assert_eq!(purged_grams("", &[used(20.0, 6.0)]), None);
        assert_eq!(purged_grams(gcode, &[used(1.0, 0.5)]), None);
        assert_eq!(purged_grams(gcode, &[used(0.0, 0.0)]), None);

        let note = |purged, total| {
            let mut summary = parse_slice_info_xml("<config/>").unwrap().summary;
            summary.total_weight_grams = total;
            purge_note(Some(purged), &summary).unwrap()
        };
        assert_eq!(
            note(4.0, 9.0),
            "De los 9.0 g, 4.0 g se gastan en cambiar de color."
        );
        assert!(!note(6.0, 30.0).contains("1 mm de fondo"));
        assert!(note(18.0, 30.0).contains("1 mm de fondo"));
    }

    #[test]
    fn parses_slice_summary() {
        let tmp = TempDir::new().unwrap();
        let sliced = tmp.path().join("out.gcode.3mf");
        write_sliced(&sliced, &[], "", "tapón ñ", "", "10.42");
        let summary = parse_slice_summary(&sliced).unwrap();
        assert_eq!(summary.estimated_seconds, 5098);
        assert!((summary.total_weight_grams - 23.24).abs() < 1e-6);
        assert_eq!(summary.filament_changes, 2);
        assert_eq!(summary.filaments.len(), 2);
        assert_eq!(summary.filaments[0].hex_color, "#4A6FA5");
        assert!((summary.filaments[1].used_meters - 3.44).abs() < 1e-6);
        assert_eq!(summary.filament_maps, "1");
    }

    #[test]
    fn what_cannot_be_read_from_the_slice_is_told_instead_of_passing_as_zero() {
        let tmp = TempDir::new().unwrap();
        let sliced = tmp.path().join("out.gcode.3mf");
        write_sliced(&sliced, &[], "", "tapón ñ", "", "10.42");
        let edited = tmp.path().join("editado.gcode.3mf");
        let unread = |changes: &[(&str, &str)]| {
            rewrite_3mf(&sliced, &edited, &[], |name, bytes| {
                if name != SLICE_INFO_ENTRY {
                    return Ok(Some(bytes));
                }
                let mut xml = String::from_utf8(bytes).unwrap();
                for (from, to) in changes {
                    assert!(xml.contains(from), "{from}");
                    xml = xml.replace(from, to);
                }
                Ok(Some(xml.into_bytes()))
            })
            .unwrap();
            let summary = parse_slice_summary(&edited).unwrap();
            let start = [
                "No se pudo leer del laminado: ",
                "Could not read from the sliced file: ",
            ];
            let told = summary.warnings.iter().find_map(|warning| {
                let told = start.iter().find_map(|start| warning.strip_prefix(start))?;
                Some(told.split_once('.').unwrap().0.to_string())
            });
            (told, summary.total_weight_grams)
        };

        let time = r#""prediction" value="5098""#;
        let weight = r#""weight" value="23.24""#;
        let [first, second] = [r#"used_g="12.82""#, r#"used_g="10.42""#];
        let nothing = r#""weight" value="0.00""#;
        let _language = use_in_this_thread(Language::Es);
        assert_eq!(unread(&[]), (None, 23.24));
        for bad in ["", "abc", "nan", "inf", "-5", "0"] {
            let changed = format!(r#""prediction" value="{bad}""#);
            let told = unread(&[(time, &changed)]).0;
            assert_eq!(told.as_deref(), Some("tiempo estimado"), "{bad:?}");
        }
        for (changes, told, grams) in [
            (
                vec![(time, r#""otra" value="1""#)],
                Some("tiempo estimado"),
                23.24,
            ),
            (vec![(weight, r#""weight" value="?""#)], None, 23.24),
            (vec![(second, "")], Some("consumo del filamento 2"), 23.24),
            (
                vec![(weight, nothing), (first, r#"used_g="-1""#)],
                Some("consumo del filamento 1, peso total"),
                0.0,
            ),
            (
                vec![("<filament ", "<otra ")],
                Some("consumo de cada filamento"),
                23.24,
            ),
            // Una pieza diminuta sí pesa 0.00 g.
            (
                vec![
                    (weight, nothing),
                    (first, r#"used_g="0.00""#),
                    (second, r#"used_g="0.00""#),
                ],
                None,
                0.0,
            ),
        ] {
            let (found, weight) = unread(&changes);
            assert_eq!(found.as_deref(), told, "{changes:?}");
            assert!((weight - grams).abs() < 1e-6, "{changes:?}: {weight}");
        }
        let _language = use_in_this_thread(Language::En);
        let all = [
            (time, r#""otra""#),
            (weight, nothing),
            (first, ""),
            (second, r#"used_g="NaN""#),
        ];
        assert_eq!(
            unread(&all).0.unwrap(),
            "estimated time, usage of filament 1, usage of filament 2, total weight"
        );
    }

    #[tokio::test]
    async fn the_warnings_are_few_and_say_what_to_do() {
        let of = |language| -> [&str; 4] {
            match language {
                Language::Es => [
                    "La cama caliente puede ablandar el filamento y atascar la boquilla: mantén la impresora ventilada, por ejemplo con la puerta abierta.",
                    "2 colores y 2 cambios de filamento: al enviar la impresión, comprueba que cada color salga de la ranura del AMS donde lo cargaste. De los 23.2 g, 23.2 g se gastan en cambiar de color. Cada capa con dos colores es un cambio: si un color llega más hondo de lo que se ve, déjalo en 1 mm de fondo y gastarás menos plástico y tiempo.",
                    "cad2bambu no revisó este modelo al construirlo. El laminador pudo girarlo o bajarlo a la cama: compara la placa con tu diseño en Bambu Studio.",
                    "Laminado para Bambu PLA Basic. Para imprimir con otro material, pide que se lamine con ese.",
                ],
                Language::En => [
                    "The hot bed can soften the filament and clog the nozzle: keep the printer ventilated, for example with the front door open.",
                    "2 colors and 2 filament changes: when you send the print, check that each color comes from the AMS slot where you loaded it. Of the 23.2 g, 23.2 g are spent on changing colors. Each layer with two colors is one change: if a color goes deeper than what can be seen, make it 1 mm deep and you will use less plastic and time.",
                    "cad2bambu did not check this model when it was built. The slicer may have turned it or lowered it to the bed: compare the plate with your design in Bambu Studio.",
                    "Sliced for Bambu PLA Basic. To print with another material, ask for it to be sliced with that one.",
                ],
            }
        };
        for language in [Language::Es, Language::En] {
            let _language = use_in_this_thread(language);
            let mut studio = FakeStudio::new();
            studio.filament_colors = colors();
            let source = studio.root.path().join("origen.3mf");
            write_source(&source);
            let done = studio.convert(&source, "pieza").await.unwrap();
            assert_eq!(done.summary.warnings, of(language));
            let manifest = fs::read_to_string(&done.manifest_json).unwrap();
            let manifest: JobManifest = serde_json::from_str(&manifest).unwrap();
            assert_eq!(manifest.summary.warnings, of(language));
        }
    }

    #[test]
    fn an_unknown_slicer_warning_is_shown_as_its_own_words() {
        for (language, expected) in [
            (
                Language::Es,
                "El laminador avisa: «algo_raro». Abre el proyecto .3mf en Bambu Studio para revisarlo antes de imprimir.",
            ),
            (
                Language::En,
                "The slicer warns: \"algo_raro\". Open the .3mf project in Bambu Studio to check it before printing.",
            ),
        ] {
            let _language = use_in_this_thread(language);
            assert_eq!(explain_slicer_warning("algo_raro"), expected);
        }
    }

    #[tokio::test]
    async fn a_slice_without_printer_or_filament_id_says_what_to_do() {
        let spec = PrinterSpec::bambu_p2s_default();
        for (kind, name) in [
            ("machine", spec.model_name),
            ("filament", spec.filament_profile_name),
        ] {
            let studio = FakeStudio::new();
            let profile = studio.root.path().join("BBL").join(kind);
            fs::write(profile.join(format!("{name}.json")), "{}").unwrap();
            let source = studio.root.path().join("origen.3mf");
            write_source(&source);
            for (language, start) in [
                (Language::Es, "El archivo laminado no dice para qué"),
                (Language::En, "The sliced file does not say which"),
            ] {
                let _language = use_in_this_thread(language);
                let done = studio.convert(&source, "pieza").await.unwrap();
                let warnings = done.summary.warnings;
                let told = warnings.iter().filter(|text| text.starts_with(start));
                assert_eq!(told.count(), 1, "{kind}: {warnings:?}");
            }
        }
    }

    #[tokio::test]
    async fn an_unreadable_usage_does_not_count_as_a_filament_without_use() {
        let mut studio = FakeStudio::new();
        studio.filament_colors = colors();
        studio.second_filament_grams = "?";
        let source = studio.root.path().join("origen.3mf");
        write_source(&source);
        let _language = use_in_this_thread(Language::En);
        let done = studio.convert(&source, "pieza").await.unwrap();
        let warnings = done.summary.warnings;
        let told = warnings.iter().filter(|w| w.contains("filament 2"));
        assert_eq!(told.count(), 1, "{warnings:?}");
    }

    #[test]
    fn a_tiny_detail_that_weighs_nothing_still_uses_its_filament() {
        let used = |meters: &str, grams: &str| {
            let xml = format!(r#"<filament id="3" used_m="{meters}" used_g="{grams}"/>"#);
            parse_slice_info_xml(&xml).unwrap().used_filaments
        };
        assert_eq!(used("0.01", "0.00"), [3]);
        assert_eq!(used("0.00", "0.02"), [3]);
        assert!(used("0.00", "0.00").is_empty());
    }

    #[tokio::test]
    async fn supports_are_told_only_when_the_slice_has_them() {
        for (attribute, told) in [("true", true), ("false", false)] {
            let _language = use_in_this_thread(Language::Es);
            let mut studio = FakeStudio::new();
            studio.filament_colors = colors();
            studio.second_filament_grams = if told {
                r#"10.42" used_for_support="true"#
            } else {
                r#"10.42" used_for_support="false"#
            };
            let source = studio.root.path().join("origen.3mf");
            write_source(&source);
            let done = studio.convert(&source, "pieza").await.unwrap();
            let warnings = done.summary.warnings;
            let count = warnings.iter().filter(|w| w.contains("lleva soportes"));
            assert_eq!(
                count.count(),
                usize::from(told),
                "{attribute}: {warnings:?}"
            );
        }
        // Permitirlos no es ponerlos.
        let allowed = r#"<metadata key="support_used" value="true"/>"#;
        assert!(!parse_slice_info_xml(allowed).unwrap().has_supports);
    }

    /// Lo que puede salir mal en un laminador que termina con éxito.
    #[derive(Debug, Clone, Copy, PartialEq)]
    enum Defect {
        /// La segunda pieza sube 2 mm.
        MovedInProject,
        MovedInSliced,
        OffTheBed,
        OnAnotherPlate,
        /// Solo el proyecto: el laminado dice que está en la primera.
        OnAnotherPlateInProject,
        LastPieceNotPrinted,
    }

    /// Bambu Studio de mentira: guarda la primera entrada en `received.3mf` y entrega los archivos que se
    /// dejen en su carpeta `out`, salvo el que ya le den hecho. Como el real, sale con -3 si la entrada no
    /// existe vista desde su carpeta de trabajo. Al laminar ejecuta `slice_fails.cmd`, si está.
    struct FakeStudio {
        root: TempDir,
        toolchain: ToolchainPaths,
        defect: Option<Defect>,
        second_filament_grams: &'static str,
        filament_colors: Vec<String>,
        strength: Strength,
        /// Lo que precede al G-code de las piezas.
        gcode_start: &'static str,
    }

    impl FakeStudio {
        fn new() -> Self {
            let root = TempDir::new().unwrap();
            let exe = root.path().join(if cfg!(windows) {
                "studio.cmd"
            } else {
                "studio"
            });
            fs::create_dir(root.path().join("out")).unwrap();
            #[cfg(windows)]
            fs::write(
                &exe,
                "@echo off\r\n\
                 echo %*>>\"%~dp0log\"\r\n\
                 for %%A in (%*) do set \"last=%%~A\"\r\n\
                 for %%A in (%*) do (for /f \"delims==\" %%B in (\"%%~A\") do if \"%%B\"==\"--slice\" set slicing=1)\r\n\
                 if defined slicing if exist \"%~dp0slice_fails.cmd\" \"%~dp0slice_fails.cmd\"\r\n\
                 if exist ..\\bambu_profiles copy /y ..\\bambu_profiles\\process.json \"%~dp0bambu_process.json\" >nul\r\n\
                 if not exist \"%last%\" exit /b -3\r\n\
                 if not exist \"%~dp0received.3mf\" copy /y \"%last%\" \"%~dp0received.3mf\" >nul\r\n\
                 copy /y \"%~dp0out\\*\" . >nul\r\n\
                 for %%A in (\"%last%\") do if exist \"%%~nxA\" copy /y \"%last%\" . >nul\r\n\
                 exit /b 0\r\n",
            )
            .unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let script = "#!/bin/sh\nhere=$(dirname \"$0\")\necho \"$@\" >> \"$here/log\"\nfor last; do :; done\n[ -f \"$last\" ] || exit 253\ncp ../bambu_profiles/process.json \"$here/bambu_process.json\"\n[ -f \"$here/received.3mf\" ] || cp \"$last\" \"$here/received.3mf\"\ncp \"$here\"/out/* .\nif [ -f \"$(basename \"$last\")\" ]; then cp \"$last\" . || :; fi\n";
                fs::write(&exe, script).unwrap();
                fs::set_permissions(&exe, fs::Permissions::from_mode(0o755)).unwrap();
            }
            let spec = PrinterSpec::bambu_p2s_default();
            for (kind, name, profile) in [
                ("machine", &spec.model_name, json!({"model_id": "N7"})),
                ("machine", &spec.machine_profile_name, json!({})),
                ("process", &spec.process_profile_name, json!({})),
                (
                    "filament",
                    &spec.filament_profile_name,
                    json!({"filament_id": "GFA00"}),
                ),
            ] {
                let dir = root.path().join("BBL").join(kind);
                fs::create_dir_all(&dir).unwrap();
                fs::write(dir.join(format!("{name}.json")), profile.to_string()).unwrap();
            }
            let toolchain = ToolchainPaths {
                cad_exe: root.path().join("cad"),
                uv_install_dir: None,
                uv_python_dir: None,
                uv_tool_dir: None,
                uv_cache_dir: None,
                uv_tool_bin_dir: None,
                bambu_studio_exe: exe,
                bambu_profiles_dir: root.path().join("BBL"),
            };
            Self {
                root,
                toolchain,
                defect: None,
                second_filament_grams: "10.42",
                filament_colors: vec![COLORS[0].into()],
                strength: Strength::Normal,
                gcode_start: "",
            }
        }

        async fn convert(
            &self,
            source: &Path,
            job_name: &str,
        ) -> Result<ConversionDeliverable, CoreError> {
            let output_dir = self.root.path().join("Diseños de prueba");
            self.convert_to(source, &output_dir, job_name).await
        }

        async fn convert_to(
            &self,
            source: &Path,
            output_dir: &Path,
            job_name: &str,
        ) -> Result<ConversionDeliverable, CoreError> {
            let out = self.root.path().join("out");
            if let Ok(design) = design_of(source, &self.filament_colors) {
                let model = |moved: Defect| {
                    let model = delivered_model(&design, job_name);
                    match self.defect {
                        Some(Defect::OffTheBed) => model.replace(" 128 120 3\"", " 5 120 3\""),
                        defect if defect == Some(moved) => {
                            model.replace("-3\" objectid=\"2\"", "-1\" objectid=\"2\"")
                        }
                        _ => model,
                    }
                };
                let mut settings = bambu_model_settings(&design, job_name);
                if self.defect == Some(Defect::OnAnotherPlateInProject) {
                    settings =
                        settings.replace("<model_instance>", "</plate><plate><model_instance>");
                }
                write_project_with(
                    &out.join(format!("{job_name}.3mf")),
                    &model(Defect::MovedInProject),
                    &settings,
                );
                let printed = match self.defect {
                    Some(Defect::LastPieceNotPrinted) => &design[..design.len() - 1],
                    _ => &design[..],
                };
                write_sliced(
                    &out.join(format!("{job_name}.gcode.3mf")),
                    &design,
                    &model(Defect::MovedInSliced),
                    match self.defect {
                        Some(Defect::OnAnotherPlate) => "otra cosa",
                        _ => job_name,
                    },
                    &format!("{}{}", self.gcode_start, printed_gcode(printed)),
                    self.second_filament_grams,
                );
            }
            let req = ConvertRequest {
                job_id: Some("trabajo-1".into()),
                source_3mf: source.to_path_buf(),
                output_dir: output_dir.to_path_buf(),
                job_name: job_name.into(),
                filament_colors: self.filament_colors.clone(),
                layer_height_mm: None,
                strength: self.strength,
                printer: PrinterSpec::bambu_p2s_default(),
            };
            convert_with_config(&self.toolchain, &req, Some(&self.config())).await
        }

        fn config(&self) -> PathBuf {
            self.root.path().join("config.json")
        }
    }

    const JOB: &str = "Cajón pequeño ñ";

    #[tokio::test]
    async fn only_a_finished_conversion_joins_the_recent_pieces() {
        let mut studio = FakeStudio::new();
        let source = studio.root.path().join("pieza.cad.3mf");
        write_source(&source);
        let out = studio.root.path().join("Diseños de prueba");
        let recorded = || {
            let pieces = crate::history::recent_pieces(50).unwrap();
            let mine = pieces.into_iter().filter(|p| p.folder.starts_with(&out));
            mine.map(|p| p.manifest.job_name).collect::<Vec<_>>()
        };
        studio.defect = Some(Defect::OffTheBed);
        studio.convert(&source, "fallida").await.unwrap_err();
        assert!(recorded().is_empty());
        studio.defect = None;
        studio.convert(&source, JOB).await.unwrap();
        assert_eq!(recorded(), [JOB]);
    }

    #[tokio::test]
    async fn converting_onto_its_own_input_keeps_the_original_model() {
        let studio = FakeStudio::new();
        let dir = studio.root.path().join("Diseños de prueba").join(JOB);
        fs::create_dir_all(&dir).unwrap();
        let destination = dir.join(format!("{JOB}.3mf"));
        write_source(&destination);
        let original = fs::read(&destination).unwrap();

        let done = studio.convert(&destination, JOB).await.unwrap();
        assert_eq!(done.project_3mf, destination);
        let model = dir.join(format!("{JOB}.cad.3mf"));
        assert_eq!(fs::read(&model).unwrap(), original);
        assert_ne!(fs::read(&destination).unwrap(), original);

        studio.convert(&model, JOB).await.unwrap();
        assert_eq!(fs::read(&model).unwrap(), original);

        let before = fs::read(&done.manifest_json).unwrap();
        let err = studio.convert(&destination, JOB).await.unwrap_err();
        assert_eq!(err.code, ErrorCode::InvalidInput);
        assert!(err.remedy.contains(".cad.3mf"), "{err}");
        assert_eq!(fs::read(&done.manifest_json).unwrap(), before);
    }

    #[tokio::test]
    async fn the_views_of_another_model_do_not_stay_in_the_job() {
        let studio = FakeStudio::new();
        let source = studio.root.path().join("origen.3mf");
        write_source(&source);
        let dir = studio.root.path().join("Diseños de prueba").join(JOB);
        fs::create_dir_all(&dir).unwrap();
        let preview = dir.join(format!("{JOB}.png"));
        let extra = ["front", "right", "top"].map(|view| dir.join(format!("{JOB}.{view}.png")));
        let seed_views = || {
            for view in extra.iter().chain([&preview]) {
                fs::write(view, "vista de cad").unwrap();
            }
        };
        let listed = |manifest_json: &Path| {
            let manifest = fs::read_to_string(manifest_json).unwrap();
            let manifest: JobManifest = serde_json::from_str(&manifest).unwrap();
            manifest.files.extra_views.len()
        };

        seed_views();
        let done = studio.convert(&source, JOB).await.unwrap();
        assert_eq!(fs::read(&preview).unwrap(), b"png de la placa");
        assert!(extra.iter().all(|view| !view.exists()));
        assert_eq!(listed(&done.manifest_json), 0);

        // Las del propio modelo del trabajo siguen siendo suyas.
        seed_views();
        let own_model = dir.join(format!("{JOB}.cad.3mf"));
        let done = studio.convert(&own_model, JOB).await.unwrap();
        for view in extra.iter().chain([&preview]) {
            assert_eq!(fs::read(view).unwrap(), b"vista de cad");
        }
        assert_eq!(listed(&done.manifest_json), 3);
    }

    #[tokio::test]
    async fn a_part_without_a_color_is_told_once() {
        let mut studio = FakeStudio::new();
        studio.filament_colors = colors();
        let source = studio.root.path().join("origen.3mf");
        write_source(&source);
        let bare = studio.root.path().join("sin color.3mf");
        rewrite_3mf(&source, &bare, &[], |_, model| {
            let model = String::from_utf8(model).unwrap();
            let base = r#"name="base" pid="1" pindex="1""#;
            assert!(model.contains(base));
            Ok(Some(model.replace(base, r#"name="base""#).into_bytes()))
        })
        .unwrap();
        for (source, expected) in [(&source, 0), (&bare, 1)] {
            for (language, start) in [
                (Language::Es, "1 pieza(s) no tienen color en el diseño"),
                (Language::En, "1 part(s) have no color in the design"),
            ] {
                let _language = use_in_this_thread(language);
                let warnings = studio.convert(source, "pieza").await.unwrap().summary;
                let warnings = warnings.warnings;
                let told = warnings.iter().filter(|text| text.starts_with(start));
                assert_eq!(told.count(), expected, "{warnings:?}");
                assert_eq!(warnings.len(), 4 + expected, "{warnings:?}");
            }
        }
    }

    #[test]
    fn a_project_with_the_set_on_a_second_plate_is_rejected() {
        let tmp = TempDir::new().unwrap();
        let [source, project] = ["m.3mf", "p.3mf"].map(|name| tmp.path().join(name));
        write_source(&source);
        let design = design_of(&source, &colors()).unwrap();
        let model = delivered_model(&design, "conjunto");
        let settings = delivered_settings("conjunto", &named_parts(&design));
        write_project_with(&project, &model, &settings);
        require_single_plate(&project).unwrap();

        let second_plate = settings.replace("<model_instance>", "</plate><plate><model_instance>");
        write_project_with(&project, &model, &second_plate);
        for (language, end) in [
            (
                Language::Es,
                "quedarían sin laminar: base, cajón & 日本, tapón ñ.",
            ),
            (
                Language::En,
                "would not be sliced: base, cajón & 日本, tapón ñ.",
            ),
        ] {
            let _language = use_in_this_thread(language);
            let err = require_single_plate(&project).unwrap_err();
            assert_eq!(err.code, ErrorCode::ValidationFailed);
            assert!(err.message.ends_with(end), "{err}");
        }
    }

    #[tokio::test]
    async fn the_slicer_receives_the_design_already_assembled() {
        let studio = FakeStudio::new();
        let source = studio.root.path().join("origen.3mf");
        write_source(&source);
        studio.convert(&source, JOB).await.unwrap();

        let received = read_placed_items(&studio.root.path().join("received.3mf")).unwrap();
        assert_eq!(received.len(), 1, "un objeto que se mueve entero");
        assert_eq!(received[0].name, JOB);
        let expected = read_placed_items(&source).unwrap();
        assert_eq!(received[0].meshes.len(), expected.len());
        for ((_, part), item) in received[0].meshes.iter().zip(&expected) {
            let vertices = item.meshes[0].1.moved(&item.transform).vertices;
            assert_eq!(part.moved(&received[0].transform).vertices, vertices);
        }
    }

    #[tokio::test]
    async fn a_delivery_that_is_not_the_design_is_an_error_and_publishes_nothing() {
        for filament_colors in [vec![COLORS[0].to_string()], colors()] {
            for (defect, start, end) in [
                (
                    Defect::MovedInProject,
                    "Could not verify",
                    " pieza.3mf: cajón & 日本.",
                ),
                (
                    Defect::MovedInSliced,
                    "Could not verify",
                    " pieza.gcode.3mf: cajón & 日本.",
                ),
                (Defect::OffTheBed, "The parts do not fit", ": cajón & 日本."),
                (
                    Defect::OnAnotherPlate,
                    "The parts do not fit",
                    ": base, cajón & 日本, tapón ñ.",
                ),
                (
                    Defect::OnAnotherPlateInProject,
                    "The parts do not fit",
                    ": base, cajón & 日本, tapón ñ.",
                ),
                (
                    Defect::LastPieceNotPrinted,
                    "The sliced file does not print",
                    ": base.",
                ),
            ] {
                let mut studio = FakeStudio::new();
                studio.filament_colors = filament_colors.clone();
                studio.defect = Some(defect);
                let source = studio.root.path().join("origen.3mf");
                write_source(&source);

                let err = studio.convert(&source, "pieza").await.unwrap_err();
                assert_eq!(err.code, ErrorCode::ValidationFailed, "{defect:?}");
                assert!(err.message.starts_with(start), "{defect:?}: {err}");
                assert!(err.message.ends_with(end), "{defect:?}: {err}");
                let dir = studio.root.path().join("Diseños de prueba/pieza");
                assert!(!dir.exists(), "{defect:?}");
            }
        }
    }

    #[tokio::test]
    async fn a_requested_color_that_is_not_sliced_is_never_delivered() {
        let mut studio = FakeStudio::new();
        studio.filament_colors = colors();
        studio.second_filament_grams = "0";
        let source = studio.root.path().join("modelo.3mf");
        write_source(&source);
        let err = studio.convert(&source, JOB).await.unwrap_err();
        assert_eq!(err.code, ErrorCode::ValidationFailed);
        assert!(err.message.ends_with(" #D9822B."), "{err}");
        let job_dir = studio.root.path().join("Diseños de prueba").join(JOB);
        assert!(!job_dir.exists(), "nada publicado");
    }

    #[tokio::test]
    async fn a_color_that_no_part_has_is_rejected_before_slicing() {
        let mut studio = FakeStudio::new();
        studio.filament_colors = [&colors()[..], &["#FF0000".into()]].concat();
        let source = studio.root.path().join("modelo.3mf");
        write_source(&source);
        let err = studio.convert(&source, JOB).await.unwrap_err();
        assert_eq!(err.code, ErrorCode::ValidationFailed);
        assert!(err.message.ends_with(" #FF0000."), "{err}");
        assert!(!studio.root.path().join("log").exists(), "sin laminar");
    }

    fn entries(archive: &Path) -> Vec<(String, Vec<u8>)> {
        let mut zip = open_3mf(archive).unwrap();
        (0..zip.len())
            .map(|index| {
                let mut entry = zip.by_index(index).unwrap();
                let mut bytes = Vec::new();
                entry.read_to_end(&mut bytes).unwrap();
                (entry.name().unwrap().into_owned(), bytes)
            })
            .collect()
    }

    #[tokio::test]
    async fn the_sliced_file_says_its_printer_and_filaments_and_changes_nothing_else() {
        for (filament_colors, maps) in [(vec![COLORS[0].to_string()], "1"), (colors(), "1 1")] {
            let mut studio = FakeStudio::new();
            studio.filament_colors = filament_colors;
            let source = studio.root.path().join("origen.3mf");
            write_source(&source);
            let done = studio.convert(&source, "pieza").await.unwrap();

            let from_slicer = studio.root.path().join("out").join("pieza.gcode.3mf");
            let (before, after) = (entries(&from_slicer), entries(&done.sliced_gcode_3mf));
            assert_eq!(before.len(), after.len());
            for ((name, before), (same, after)) in before.iter().zip(after) {
                assert_eq!(*name, same);
                if [ROOT_MODEL_ENTRY, MODEL_SETTINGS_ENTRY].contains(&name.as_str()) {
                    let after = String::from_utf8(after).unwrap();
                    assert!(!after.contains("<object"), "{name}: {after}");
                    continue;
                }
                if name != SLICE_INFO_ENTRY {
                    assert_eq!(*before, after, "{name}");
                    continue;
                }
                let expected = String::from_utf8(before.clone())
                    .unwrap()
                    .replace(
                        r#"printer_model_id" value="""#,
                        r#"printer_model_id" value="N7""#,
                    )
                    .replace(
                        r#"filament_maps" value="1""#,
                        &format!(r#"filament_maps" value="{maps}""#),
                    )
                    .replace(r#"tray_info_idx="""#, r#"tray_info_idx="GFA00""#);
                assert_eq!(String::from_utf8(after).unwrap(), expected);
            }
            assert_eq!(done.summary.printer_model_id, "N7");
            assert_eq!(done.summary.filament_maps, maps);
        }
    }

    #[tokio::test]
    async fn multicolor_pieces_are_arranged_once_the_project_has_its_filaments() {
        let mut studio = FakeStudio::new();
        studio.filament_colors = colors();
        let source = studio.root.path().join("origen.3mf");
        write_source(&source);
        studio.convert(&source, "pieza").await.unwrap();

        let log = fs::read_to_string(studio.root.path().join("log")).unwrap();
        let arranged: Vec<bool> = log
            .lines()
            .filter(|line| line.contains("--arrange"))
            .map(|line| line.contains("--load-settings"))
            .collect();
        assert_eq!(arranged, [true, false], "{log}");
    }

    #[tokio::test]
    async fn a_part_in_the_air_is_an_error_that_names_it_before_slicing() {
        for filament_colors in [vec![COLORS[0].to_string()], colors()] {
            let mut studio = FakeStudio::new();
            studio.filament_colors = filament_colors;
            let source = studio.root.path().join("origen.3mf");
            let low = studio.root.path().join("bajo.3mf");
            write_source(&low);
            rewrite_3mf(&low, &source, &[], |_, model| {
                let model = String::from_utf8(model).unwrap();
                assert!(model.contains("9 10 4"));
                Ok(Some(model.replace("9 10 4", "9 10 40").into_bytes()))
            })
            .unwrap();
            for (language, start, remedy) in [
                (
                    Language::Es,
                    "Estas piezas quedan en el aire",
                    "Pon cada pieza suelta en z = 0",
                ),
                (
                    Language::En,
                    "These parts are in the air",
                    "Put each loose part at z = 0",
                ),
            ] {
                let _language = use_in_this_thread(language);
                let err = studio.convert(&source, "pieza").await.unwrap_err();
                assert_eq!(err.code, ErrorCode::ValidationFailed);
                assert!(err.message.starts_with(start), "{err}");
                assert!(err.message.ends_with(": cajón & 日本."), "{err}");
                assert!(err.remedy.starts_with(remedy), "{err}");
            }
            assert!(!studio.root.path().join("log").exists(), "no se laminó");
            let dir = studio.root.path().join("Diseños de prueba/pieza");
            let delivered = fs::read_dir(dir).map_or(0, |files| files.count());
            assert_eq!(delivered, 0);
        }
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn a_slicing_failure_says_what_happened_and_what_to_do() {
        let why = r#"echo {"error_string": "Bad preset."}>result.json"#;
        let (es, en) = ("Bambu Studio (laminado)", "Bambu Studio (slicing)");
        for filament_colors in [vec![COLORS[0].to_string()], colors()] {
            let mut studio = FakeStudio::new();
            studio.filament_colors = filament_colors;
            let source = studio.root.path().join("origen.3mf");
            write_source(&source);
            for (exit_code, before, language, message, remedy) in [
                (
                    -100,
                    "",
                    Language::Es,
                    format!("{es} no pudo laminar el diseño (código -100)."),
                    "Revisa que no haya paredes",
                ),
                (
                    -100,
                    "",
                    Language::En,
                    format!("{en} could not slice the design (code -100)."),
                    "Check that there are no walls",
                ),
                (
                    -5,
                    "",
                    Language::Es,
                    format!("{es} falló (código -5)."),
                    "Convierte otra vez",
                ),
                (
                    -5,
                    why,
                    Language::En,
                    format!("{en} failed (code -5): Bad preset."),
                    "Convert again",
                ),
                (
                    -101,
                    "",
                    Language::En,
                    "The parts do not fit together on one plate and these would not be sliced: base, cajón & 日本, tapón ñ.".into(),
                    "They are printed where the design puts them",
                ),
            ] {
                let script = format!("@echo off\r\n{before}\r\nexit /b {exit_code}\r\n");
                fs::write(studio.root.path().join("slice_fails.cmd"), script).unwrap();
                let _language = use_in_this_thread(language);
                let err = studio.convert(&source, "pieza").await.unwrap_err();
                assert_eq!(err.message, message);
                assert!(err.remedy.starts_with(remedy), "{err}");
            }
        }
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn a_slicer_that_fails_before_slicing_is_explained_too() {
        let mut studio = FakeStudio::new();
        studio.filament_colors = colors();
        let source = studio.root.path().join("origen.3mf");
        write_source(&source);
        let broken = studio.root.path().join("roto.cmd");
        fs::write(&broken, "@exit /b -5\r\n").unwrap();
        let _language = use_in_this_thread(Language::En);

        studio.toolchain.bambu_studio_exe = broken;
        let err = studio.convert(&source, "pieza").await.unwrap_err();
        assert_eq!(err.message, "Bambu Studio (3MF project) failed (code -5).");
    }

    #[tokio::test]
    async fn relative_paths_mean_the_folder_of_the_caller() {
        let studio = FakeStudio::new();
        let cwd = std::env::current_dir().unwrap();
        let here = TempDir::new_in(&cwd).unwrap();
        let relative = PathBuf::from(here.path().file_name().unwrap());
        write_source(&here.path().join("origen.3mf"));

        let done = studio
            .convert_to(&relative.join("origen.3mf"), &relative, "pieza")
            .await
            .unwrap();
        assert_eq!(
            done.project_3mf,
            here.path().join("pieza").join("pieza.3mf")
        );
        assert!(done.project_3mf.is_file());
    }

    #[tokio::test]
    async fn one_color_puts_every_piece_in_the_only_filament() {
        let studio = FakeStudio::new();
        let source = studio.root.path().join("origen.3mf");
        write_source(&source);
        let done = studio.convert(&source, JOB).await.unwrap();
        let extruders = extruder_by_part(&done.project_3mf);
        assert_eq!(extruders.len(), 3);
        assert!(
            extruders.iter().all(|(_, e)| *e == Some(1)),
            "{extruders:?}"
        );
    }

    /// Piezas sin color, que reciben los filamentos por orden.
    fn write_one_part_per_color(path: &Path, count: usize) {
        let objects: String = (1..=count)
            .map(|id| {
                format!(
                    r#"<object id="{id}" type="model">{}</object>"#,
                    box_xml([5.0; 3])
                )
            })
            .collect();
        let items: String = (1..=count)
            .map(|id| {
                let x = 6 * id;
                format!(r#"<item objectid="{id}" transform="1 0 0 0 1 0 0 0 1 {x} 0 0"/>"#)
            })
            .collect();
        let model = format!(
            r#"<model unit="millimeter" xmlns="http://schemas.microsoft.com/3dmanufacturing/core/2015/02"><resources>{objects}</resources><build>{items}</build></model>"#
        );
        write_package(path, &model);
    }

    fn distinct_colors(count: usize) -> Vec<String> {
        (1..=count)
            .map(|i| format!("#{:06X}", i * 0x0A_0B_0C))
            .collect()
    }

    #[tokio::test]
    async fn more_colors_than_the_loadable_filaments_are_delivered_with_a_warning() {
        let mut studio = FakeStudio::new();
        let source = studio.root.path().join("origen.3mf");
        // El mismo proceso lee el ajuste en cada conversión: cambia entre una y otra.
        for (saved, colors, loadable, over, ignored) in [
            (None, 8, 8, false, false),
            (None, 9, 8, true, false),
            (None, 20, 8, true, false),
            (Some("12"), 9, 12, false, false),
            (Some("12"), 13, 12, true, false),
            (Some("20"), 20, 20, false, false),
            (Some("4"), 5, 4, true, false),
            (Some("0"), 8, 8, false, true),
            (Some("\"muchos\""), 9, 8, true, true),
        ] {
            if let Some(value) = saved {
                fs::write(studio.config(), format!("{{\"filament_slots\":{value}}}")).unwrap();
            }
            studio.filament_colors = distinct_colors(colors);
            write_one_part_per_color(&source, colors);
            for (language, asked, ignoring) in [
                (
                    Language::Es,
                    format!("Pediste {colors} colores"),
                    "Se ignora",
                ),
                (
                    Language::En,
                    format!("You asked for {colors} colors"),
                    "Ignoring",
                ),
            ] {
                let _language = use_in_this_thread(language);
                let done = studio.convert(&source, "pieza").await.unwrap();
                assert!(done.sliced_gcode_3mf.is_file());
                let warnings = &done.summary.warnings;
                let case = format!("{saved:?} {colors}: {warnings:?}");
                let over_limit: Vec<&String> =
                    warnings.iter().filter(|w| w.starts_with(&asked)).collect();
                assert_eq!(over_limit.len(), usize::from(over), "{case}");
                for warning in over_limit {
                    assert!(warning.contains(&format!(" {loadable} ")), "{warning}");
                    assert!(warning.contains("cad2bambu filaments"), "{warning}");
                }
                assert_eq!(
                    warnings.iter().any(|w| w.starts_with(ignoring)),
                    ignored,
                    "{case}"
                );
                let manifest = fs::read_to_string(&done.manifest_json).unwrap();
                let manifest: JobManifest = serde_json::from_str(&manifest).unwrap();
                assert_eq!(&manifest.summary.warnings, warnings);
            }
        }
    }

    #[tokio::test]
    async fn twenty_one_colors_are_rejected_before_slicing() {
        let mut studio = FakeStudio::new();
        fs::write(studio.config(), "{\"filament_slots\":20}").unwrap();
        studio.filament_colors = distinct_colors(21);
        let source = studio.root.path().join("origen.3mf");
        write_source(&source);

        let err = studio.convert(&source, "pieza").await.unwrap_err();
        assert_eq!(err.code, ErrorCode::InvalidInput);
        assert!(!studio.root.path().join("log").exists(), "no se laminó");
        assert!(!studio.root.path().join("Diseños de prueba").exists());
    }

    #[tokio::test]
    async fn manifest_is_portable_and_keeps_accents_readable() {
        let studio = FakeStudio::new();
        let source = studio.root.path().join("origen.3mf");
        write_source(&source);
        let done = studio.convert(&source, JOB).await.unwrap();

        let bytes = fs::read(&done.manifest_json).unwrap();
        assert_eq!(bytes[0], b'{', "sin BOM");
        let text = String::from_utf8(bytes).unwrap();
        for name in ["Cajón pequeño ñ", "tapón ñ", "cajón & 日本"] {
            assert!(text.contains(name), "{name} debe leerse en {text}");
        }
        let root = studio.root.path().file_name().unwrap().to_str().unwrap();
        assert!(!text.contains(root), "sin rutas absolutas: {text}");

        let manifest: JobManifest = serde_json::from_str(&text).unwrap();
        assert_eq!(manifest.schema_version, MANIFEST_SCHEMA_VERSION);
        assert_eq!(manifest.job_id, "trabajo-1");
        assert_eq!(manifest.object_names, ["tapón ñ", "cajón & 日本", "base"]);
        assert_eq!(manifest.files.extra_views, Vec::<String>::new());

        let dir = done.manifest_json.parent().unwrap();
        let present: BTreeSet<String> = fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        let files = manifest.files;
        let listed = BTreeSet::from([
            "manifest.json".to_string(),
            files.source_3mf,
            files.project_3mf,
            files.sliced_gcode_3mf,
            files.preview_png.unwrap(),
        ]);
        assert_eq!(present, listed);
    }

    #[tokio::test]
    async fn the_verdict_beside_the_model_decides_and_its_findings_reach_the_manifest() {
        let _language = use_in_this_thread(Language::Es);
        let studio = FakeStudio::new();
        let source = studio.root.path().join("origen.3mf");
        write_source(&source);
        let beside = studio.root.path().join("validation.json");
        let job_dir = studio.root.path().join("Diseños de prueba/pieza");
        let overhang = "Voladizo de 0°: puede necesitar soportes.".to_string();
        let findings = std::slice::from_ref(&overhang);

        ModelVerdict::new(&source, false, findings, None)
            .unwrap()
            .save(&beside)
            .unwrap();
        let err = studio.convert(&source, "pieza").await.unwrap_err();
        assert_eq!(err.code, ErrorCode::ValidationFailed);
        assert!(err.message.contains(&overhang), "{err}");
        assert!(!studio.root.path().join("log").exists(), "no se laminó");
        assert!(!job_dir.exists());

        ModelVerdict::new(&source, true, findings, None)
            .unwrap()
            .save(&beside)
            .unwrap();
        // Desde otra carpeta y, después, desde la copia que quedó en la del trabajo.
        for from in [source.clone(), job_dir.join("pieza.cad.3mf")] {
            let done = studio.convert(&from, "pieza").await.unwrap();
            let manifest = fs::read_to_string(&done.manifest_json).unwrap();
            let manifest: JobManifest = serde_json::from_str(&manifest).unwrap();
            for warnings in [&done.summary.warnings, &manifest.summary.warnings] {
                let count = warnings.iter().filter(|w| **w == overhang).count();
                assert_eq!(count, 1, "{}: {warnings:?}", from.display());
            }
        }

        fs::write(&beside, "{").unwrap();
        let done = studio.convert(&source, "pieza").await.unwrap();
        let warnings = &done.summary.warnings;
        assert!(
            warnings.iter().any(|w| w.contains("está dañado")),
            "{warnings:?}"
        );
        assert!(!job_dir.join("validation.json").exists());

        ModelVerdict::new(&done.project_3mf, false, findings, None)
            .unwrap()
            .save(&beside)
            .unwrap();
        let done = studio.convert(&source, "pieza").await.unwrap();
        let warnings = &done.summary.warnings;
        assert!(
            !warnings
                .iter()
                .any(|w| *w == overhang || w.contains("dañado")),
            "el veredicto es de otro archivo: {warnings:?}"
        );
    }

    fn save_verdict(model: &Path, has_fits: bool) {
        ModelVerdict::new(model, true, &[], None)
            .unwrap()
            .with_fits(has_fits, Vec::new())
            .save(&model.with_file_name("validation.json"))
            .unwrap();
    }

    #[tokio::test]
    async fn round_holes_are_compensated_only_in_a_part_with_fits() {
        for (has_fits, filament_colors) in [
            (false, colors()),
            (true, colors()),
            (true, vec![COLORS[0].to_string()]),
        ] {
            let mut studio = FakeStudio::new();
            studio.filament_colors = filament_colors;
            let source = studio.root.path().join("origen.3mf");
            write_source(&source);
            save_verdict(&source, has_fits);
            let done = studio.convert(&source, "pieza").await.unwrap();

            let process = read_json_map(&studio.root.path().join("bambu_process.json")).unwrap();
            let compensation = process.get(CIRCLE_COMPENSATION).and_then(Value::as_str);
            assert_eq!(compensation, has_fits.then_some("1"));
            let project = read_project_settings(&mut open_3mf(&done.project_3mf).unwrap()).unwrap();
            let kept = if has_fits {
                "enable_circle_compensation;enable_support;support_type"
            } else {
                "enable_support;support_type"
            };
            assert_eq!(project[CHANGED_SETTINGS][0], kept);
            // El modelo entregado conserva el dato para la próxima conversión.
            let beside = done.project_3mf.with_file_name("validation.json");
            let kept: ModelVerdict = serde_json::from_slice(&fs::read(beside).unwrap()).unwrap();
            assert_eq!(kept.has_fits, has_fits);
        }
    }

    #[tokio::test]
    async fn a_closed_pocket_stops_the_print_or_nothing_is_delivered() {
        let _language = use_in_this_thread(Language::Es);
        let mut studio = FakeStudio::new();
        let source = studio.root.path().join("origen.3mf");
        write_source(&source);
        let pocket = Pocket {
            low: [0.0, 0.0, 1.0],
            high: [2.0, 2.0, 2.0],
        };
        ModelVerdict::new(&source, true, &[], None)
            .unwrap()
            .with_fits(true, vec![pocket])
            .save(&source.with_file_name("validation.json"))
            .unwrap();

        for gcode in ["", "; Z_HEIGHT: 2.4\n; PAUSE_PRINTING\n"] {
            studio.gcode_start = gcode;
            let failure = studio.convert(&source, "pieza").await.unwrap_err();
            assert_eq!(failure.code, ErrorCode::ValidationFailed);
            assert!(failure.message.contains("2.2 mm"), "{failure}");
        }
        studio.gcode_start = "; Z_HEIGHT: 2.2\n; PAUSE_PRINTING\n";
        let done = studio.convert(&source, "pieza").await.unwrap();
        let first = &done.summary.warnings[0];
        assert!(
            first.contains("se detiene sola") && first.contains("2.2 mm"),
            "{first}"
        );
        let mut project = open_3mf(&done.project_3mf).unwrap();
        let pauses = read_zip_string(&mut project, PAUSES_ENTRY).unwrap();
        assert!(pauses.contains("top_z=\"2.20000\""), "{pauses}");
        drop(project);

        // La copia entregada se puede volver a convertir con sus pausas.
        let copy = done.project_3mf.with_file_name("pieza.cad.3mf");
        studio.convert(&copy, "pieza").await.unwrap();
    }

    #[tokio::test]
    async fn another_model_leaves_no_views_of_the_previous_one() {
        let studio = FakeStudio::new();
        let source = studio.root.path().join("origen.3mf");
        write_source(&source);
        let dir = studio.root.path().join("Diseños de prueba/pieza");
        fs::create_dir_all(&dir).unwrap();
        let views = ["pieza.png", "pieza.front.png", "pieza.top.png"].map(|name| dir.join(name));
        for view in &views {
            fs::write(view, "anterior").unwrap();
        }

        let done = studio.convert(&source, "pieza").await.unwrap();
        let [iso, front, top] = &views;
        assert_ne!(fs::read(iso).unwrap(), b"anterior", "sale del laminado");
        assert!(!front.exists() && !top.exists());
        let manifest = fs::read_to_string(&done.manifest_json).unwrap();
        let manifest: JobManifest = serde_json::from_str(&manifest).unwrap();
        assert!(manifest.files.extra_views.is_empty());

        // La pieza del propio trabajo conserva las suyas.
        for view in &views {
            fs::write(view, "propia").unwrap();
        }
        let model = dir.join("pieza.cad.3mf");
        let done = studio.convert(&model, "pieza").await.unwrap();
        for view in &views {
            assert_eq!(fs::read(view).unwrap(), b"propia");
        }
        let manifest = fs::read_to_string(&done.manifest_json).unwrap();
        let manifest: JobManifest = serde_json::from_str(&manifest).unwrap();
        assert_eq!(
            manifest.files.extra_views,
            ["pieza.front.png", "pieza.top.png"]
        );
    }

    #[tokio::test]
    async fn of_two_conversions_to_the_same_folder_only_one_runs() {
        let studio = FakeStudio::new();
        let source = studio.root.path().join("origen.3mf");
        write_source(&source);
        let (first, second) = tokio::join!(
            studio.convert(&source, "pieza"),
            studio.convert(&source, "pieza")
        );
        let done = first.unwrap();
        assert!(done.sliced_gcode_3mf.is_file());
        assert_eq!(second.unwrap_err().code, ErrorCode::Busy);

        let (first, second) = tokio::join!(
            studio.convert(&source, "pieza"),
            studio.convert(&source, "otra")
        );
        first.unwrap();
        second.unwrap();
    }

    /// Vértices de las paredes exteriores con su herramienta (desde 0), leídos del G-code.
    fn outer_walls(sliced: &Path) -> Vec<(usize, [f64; 3])> {
        let gcode = read_zip_string(&mut open_3mf(sliced).unwrap(), PLATE_GCODE_ENTRY).unwrap();
        let (mut tool, mut on_wall, mut at) = (0, false, [0.0_f64; 3]);
        let mut walls = Vec::new();
        for line in gcode.lines().map(str::trim) {
            if let Some(feature) = line.strip_prefix("; FEATURE: ") {
                on_wall = feature == "Outer wall";
            } else if let Some(Ok(number)) = line.strip_prefix('T').map(str::parse::<usize>) {
                tool = if number < 255 { number } else { tool };
            } else if ["G1 ", "G2 ", "G3 "]
                .iter()
                .any(|code| line.starts_with(code))
            {
                let words = || line.split(';').next().unwrap().split(' ').skip(1);
                let value = |axis| words().find_map(|word| word.strip_prefix(axis)?.parse().ok());
                for (coordinate, axis) in at.iter_mut().zip(['X', 'Y', 'Z']) {
                    *coordinate = value(axis).unwrap_or(*coordinate);
                }
                if on_wall && value('E').is_some_and(|extruded: f64| extruded > 0.0) {
                    walls.push((tool, at));
                }
            }
        }
        walls
    }

    /// 3MF que acepta Bambu Studio real.
    fn write_package(path: &Path, model: &str) {
        let types = r#"<?xml version="1.0" encoding="UTF-8"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="model" ContentType="application/vnd.ms-package.3dmanufacturing-3dmodel+xml"/></Types>"#;
        write_zip(
            path,
            &[
                ("[Content_Types].xml", types.as_bytes()),
                (PACKAGE_RELS_ENTRY, MODEL_ONLY_RELS.as_bytes()),
                (ROOT_MODEL_ENTRY, model.as_bytes()),
            ],
        );
    }

    fn real_request(source: &Path, filament_colors: Vec<String>) -> ConvertRequest {
        let colors = filament_colors.len();
        ConvertRequest {
            job_id: None,
            source_3mf: source.to_path_buf(),
            output_dir: source.with_file_name(format!("{colors} colores")),
            job_name: "Señal".into(),
            filament_colors,
            layer_height_mm: None,
            strength: Strength::Normal,
            printer: PrinterSpec::bambu_p2s_default(),
        }
    }

    /// Uso: las variables `CAD2BAMBU_*_EXE` y `--ignored`.
    #[tokio::test]
    #[ignore = "lamina con Bambu Studio real"]
    async fn the_real_slicers_print_every_part_where_the_design_puts_it() {
        let toolchain = ToolchainPaths::discover().unwrap();
        let tmp = TempDir::new().unwrap();
        let source = tmp.path().join("placa.cad.3mf");
        // Dos copias de un punto, una girada, que empiezan dentro de una placa de 4 mm y asoman 1 mm.
        let model = format!(
            r##"<model unit="millimeter" xmlns="http://schemas.microsoft.com/3dmanufacturing/core/2015/02"><resources>
<basematerials id="1"><base name="a" displaycolor="#4A6FA5FF"/><base name="n" displaycolor="#D9822BFF"/></basematerials>
<object id="2" type="model" name="punto ñ" pid="1" pindex="1">{}</object>
<object id="3" type="model" name="placa" pid="1" pindex="0">{}</object>
</resources><build><item objectid="2" transform="1 0 0 0 1 0 0 0 1 25 4 3"/><item objectid="3"/><item objectid="2" transform="0 1 0 -1 0 0 0 0 1 10 8 3"/></build></model>"##,
            box_xml([8.0, 6.0, 2.0]),
            box_xml([40.0, 20.0, 4.0]),
        );
        write_package(&source, &model);

        for filament_colors in [colors(), vec![COLORS[0].to_string()]] {
            let dot_tool = filament_colors.len() - 1;
            let req = real_request(&source, filament_colors);
            let config = tmp.path().join("config.json");
            let done = convert_with_config(&toolchain, &req, Some(&config))
                .await
                .unwrap();

            let walls = outer_walls(&done.sliced_gcode_3mf);
            let box_of = |low: f64, high: f64, tool: usize| {
                let mut found = [[f64::INFINITY; 3], [f64::NEG_INFINITY; 3]];
                for (used, point) in walls.iter().filter(|(_, p)| p[2] > low && p[2] < high) {
                    assert_eq!(*used, tool, "filamento a z = {}", point[2]);
                    for axis in 0..3 {
                        found[0][axis] = found[0][axis].min(point[axis]);
                        found[1][axis] = found[1][axis].max(point[axis]);
                    }
                }
                found
            };
            let plate = box_of(0.0, 2.9, 0);
            let dots = box_of(4.1, 100.0, dot_tool);
            let size = |found: [[f64; 3]; 2], axis: usize| found[1][axis] - found[0][axis];
            let middle =
                |found: [[f64; 3]; 2], axis: usize| (found[0][axis] + found[1][axis]) / 2.0;
            // El conjunto puede ir girado un cuarto de vuelta en la cama.
            let along = usize::from(size(plate, 1) > size(plate, 0));
            for (found, expected) in [
                (size(plate, along), 40.0),
                (size(plate, 1 - along), 20.0),
                (size(dots, along), 29.0),
                (size(dots, 1 - along), 12.0),
            ] {
                // La línea va por dentro de la cara, a medio ancho.
                assert!(
                    (found + 0.42 - expected).abs() < 0.1,
                    "{found} por {expected}"
                );
            }
            let apart = [along, 1 - along].map(|axis| middle(dots, axis) - middle(plate, axis));
            assert!((apart[0].abs() - 1.5).abs() < 0.05, "{apart:?}");
            assert!(apart[1].abs() < 0.05, "{apart:?}");
            assert!((dots[1][2] - 5.0).abs() < 1e-6, "{dots:?}");
        }
    }

    /// Uso: las variables `CAD2BAMBU_*_EXE` y `--ignored`.
    #[tokio::test]
    #[ignore = "lamina con Bambu Studio real"]
    async fn the_real_slicers_add_supports_only_where_they_are_needed() {
        let _language = use_in_this_thread(Language::Es);
        let toolchain = ToolchainPaths::discover().unwrap();
        let tmp = TempDir::new().unwrap();
        // Un techo de 40 mm sobre una columna de 10 mm, o sobre una base de su mismo tamaño.
        for (name, base, at, needed) in [
            ("mesa", [10.0, 10.0, 15.0], "15 5 0", true),
            ("bloque", [40.0, 20.0, 15.0], "0 0 0", false),
        ] {
            let source = tmp.path().join(format!("{name}.cad.3mf"));
            let model = format!(
                r##"<model unit="millimeter" xmlns="http://schemas.microsoft.com/3dmanufacturing/core/2015/02"><resources>
<basematerials id="1"><base name="a" displaycolor="#4A6FA5FF"/><base name="n" displaycolor="#D9822BFF"/></basematerials>
<object id="2" type="model" name="base" pid="1" pindex="0">{}</object>
<object id="3" type="model" name="techo" pid="1" pindex="1">{}</object>
</resources><build><item objectid="2" transform="1 0 0 0 1 0 0 0 1 {at}"/><item objectid="3" transform="1 0 0 0 1 0 0 0 1 0 0 15"/></build></model>"##,
                box_xml(base),
                box_xml([40.0, 20.0, 3.0]),
            );
            write_package(&source, &model);
            for filament_colors in [colors(), vec![COLORS[0].to_string()]] {
                let mut req = real_request(&source, filament_colors);
                req.output_dir = tmp
                    .path()
                    .join(name)
                    .join(req.filament_colors.len().to_string());
                let config = tmp.path().join("config.json");
                let done = convert_with_config(&toolchain, &req, Some(&config))
                    .await
                    .unwrap();
                let mut zin = open_3mf(&done.sliced_gcode_3mf).unwrap();
                let gcode = read_zip_string(&mut zin, PLATE_GCODE_ENTRY).unwrap();
                assert_eq!(gcode.contains("; FEATURE: Support"), needed, "{name}");
                let project = read_project_settings(&mut open_3mf(&done.project_3mf).unwrap());
                let changed = project.unwrap()[CHANGED_SETTINGS][0].clone();
                assert_eq!(changed, "enable_support;support_type");
                let warnings = &done.summary.warnings;
                let told = warnings.iter().any(|w| w.contains("lleva soportes"));
                assert_eq!(told, needed, "{name}: {warnings:?}");
            }
        }
    }

    fn one_box(size: [f64; 3]) -> String {
        format!(
            r#"<model unit="millimeter" xmlns="http://schemas.microsoft.com/3dmanufacturing/core/2015/02"><resources><object id="1" type="model">{}</object></resources><build><item objectid="1"/></build></model>"#,
            box_xml(size)
        )
    }

    /// Dos placas iguales, una sobre otra, de uno o dos colores.
    fn write_plate(path: &Path, [x, y]: [f64; 2], colors: usize) {
        let top = colors - 1;
        let corner = format!("1 0 0 0 1 0 0 0 1 {} {}", -x / 2.0, -y / 2.0);
        let model = format!(
            r##"<model unit="millimeter" xmlns="http://schemas.microsoft.com/3dmanufacturing/core/2015/02"><resources>
<basematerials id="1"><base name="a" displaycolor="#4A6FA5FF"/><base name="n" displaycolor="#D9822BFF"/></basematerials>
<object id="2" type="model" name="abajo" pid="1" pindex="0">{}</object>
<object id="3" type="model" name="arriba" pid="1" pindex="{top}">{}</object>
</resources><build><item objectid="2" transform="{corner} 0"/><item objectid="3" transform="{corner} 1"/></build></model>"##,
            box_xml([x, y, 1.0]),
            box_xml([x, y, 1.0]),
        );
        write_package(path, &model);
    }

    #[tokio::test]
    async fn an_open_mesh_that_was_not_reviewed_is_told() {
        let _language = use_in_this_thread(Language::Es);
        for is_open in [false, true] {
            let studio = FakeStudio::new();
            let source = studio.root.path().join("origen.3mf");
            write_source(&source);
            let model = studio.root.path().join("modelo.3mf");
            rewrite_3mf(&source, &model, &[], |_, xml| {
                let xml = String::from_utf8(xml).unwrap();
                let face = r#"<triangle v1="0" v2="3" v3="2"/>"#;
                let (start, end) = xml.rsplit_once(face).unwrap();
                let kept = if is_open { "" } else { face };
                Ok(Some([start, kept, end].concat().into_bytes()))
            })
            .unwrap();
            let warnings = studio
                .convert(&model, "pieza")
                .await
                .unwrap()
                .summary
                .warnings;
            let told: Vec<_> = warnings
                .iter()
                .filter(|text| text.contains("abierta o rota"))
                .collect();
            assert_eq!(told.len(), usize::from(is_open), "{warnings:?}");
            assert!(
                told.iter()
                    .all(|text| text.starts_with("La malla de base está")),
                "{told:?}"
            );
        }
    }

    #[test]
    fn the_brim_depends_on_the_material_the_contact_and_the_room_left() {
        let tmp = TempDir::new().unwrap();
        let source = tmp.path().join("placa.3mf");
        for (material, size, brim) in [
            ("Bambu ABS", [70.0, 70.0], Brim::NotNeeded),
            ("Bambu ABS", [75.0, 75.0], Brim::Width(8.0)),
            ("Generic ASA", [200.0, 200.0], Brim::Width(8.0)),
            ("Bambu PLA Basic", [140.0, 140.0], Brim::NotNeeded),
            ("Generic PETG", [200.0, 200.0], Brim::Width(5.0)),
            ("Bambu TPU for AMS", [200.0, 200.0], Brim::NotNeeded),
            ("Bambu ABS", [245.0, 100.0], Brim::Width(4.0)),
            ("Bambu ABS", [250.0, 100.0], Brim::NoRoom),
        ] {
            write_plate(&source, size, 2);
            let design = design_of(&source, &colors()).unwrap();
            let printer = PrinterSpec::bambu_p2s(Some(material), 1).unwrap();
            assert_eq!(brim_for(&design, &printer), brim, "{material} {size:?}");
        }
    }

    #[tokio::test]
    async fn a_strong_part_changes_the_walls_and_the_infill_and_says_so() {
        let _language = use_in_this_thread(Language::Es);
        for strength in [Strength::Normal, Strength::Strong] {
            let is_strong = strength == Strength::Strong;
            let mut studio = FakeStudio::new();
            studio.strength = strength;
            let source = studio.root.path().join("origen.3mf");
            write_source(&source);
            let done = studio.convert(&source, "pieza").await.unwrap();
            let process = read_json_map(&studio.root.path().join("bambu_process.json")).unwrap();
            let project = read_project_settings(&mut open_3mf(&done.project_3mf).unwrap()).unwrap();
            let changed = project[CHANGED_SETTINGS][0].as_str().unwrap();
            for (key, value) in [
                ("wall_loops", "6"),
                ("sparse_infill_density", "25%"),
                ("skeleton_infill_density", "25%"),
                ("skin_infill_density", "25%"),
            ] {
                let sent = process.get(key).and_then(Value::as_str);
                assert_eq!(sent, is_strong.then_some(value));
                assert_eq!(changed.split(';').any(|name| name == key), is_strong);
            }
            let said = done.summary.warnings.iter();
            let said = said.filter(|text| text.contains("6 paredes")).count();
            assert_eq!(said, usize::from(is_strong), "{:?}", done.summary.warnings);
        }
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn a_part_whose_brim_cannot_be_sliced_is_delivered_without_it() {
        let _language = use_in_this_thread(Language::Es);
        let studio = FakeStudio::new();
        let source = studio.root.path().join("origen.3mf");
        write_plate(&source, [150.0; 2], 1);
        let fails = studio.root.path().join("slice_fails.cmd");
        let brim_of = |done: &ConversionDeliverable| {
            let project = read_project_settings(&mut open_3mf(&done.project_3mf).unwrap()).unwrap();
            let changed = project[CHANGED_SETTINGS][0].as_str().unwrap();
            changed.split(';').any(|name| name == "brim_width")
        };
        assert!(brim_of(&studio.convert(&source, "pieza").await.unwrap()));

        fs::write(&fails, "@del \"%~f0\" & exit /b -100\r\n").unwrap();
        let done = studio.convert(&source, "pieza").await.unwrap();
        assert!(!brim_of(&done));
        let warnings = &done.summary.warnings;
        let told = warnings
            .iter()
            .filter(|text| text.contains("va sin el borde"));
        assert_eq!(told.count(), 1, "{warnings:?}");
        assert!(!fails.exists());

        fs::write(&fails, "@exit /b -100\r\n").unwrap();
        let err = studio.convert(&source, "pieza").await.unwrap_err();
        assert_eq!(err.code, ErrorCode::ProcessFailed);
    }

    /// Uso: las variables `CAD2BAMBU_*_EXE` y `--ignored`.
    #[tokio::test]
    #[ignore = "lamina con Bambu Studio real"]
    async fn the_real_slices_hold_long_parts_and_never_lose_one_to_its_brim() {
        let _language = use_in_this_thread(Language::Es);
        let toolchain = ToolchainPaths::discover().unwrap();
        let tmp = TempDir::new().unwrap();
        let config = tmp.path().join("config.json");
        let slice = async |material: &str, size: [f64; 2], count: usize, brim: Option<f64>| {
            let case = format!("{material} {size:?} en {count}");
            let source = tmp.path().join(format!("{case}.cad.3mf"));
            write_plate(&source, size, count);
            let mut req = real_request(&source, colors()[..count].to_vec());
            req.output_dir = tmp.path().join(&case);
            req.printer = PrinterSpec::bambu_p2s(Some(material), count).unwrap();
            let done = convert_with_config(&toolchain, &req, Some(&config)).await;
            let done = done.unwrap_or_else(|err| panic!("{case}: {err}"));

            let mut sliced = open_3mf(&done.sliced_gcode_3mf).unwrap();
            let gcode = read_zip_string(&mut sliced, PLATE_GCODE_ENTRY).unwrap();
            let has_brim = gcode.contains("; FEATURE: Brim");
            assert_eq!(has_brim, brim.is_some(), "{case}");
            let told = |text: &String| text.contains("arráncalo a mano");
            assert_eq!(done.summary.warnings.iter().any(told), has_brim, "{case}");
            let lacks_it = |text: &String| text.contains("va sin el borde");
            let is_too_wide = size[0] >= 250.0;
            assert_eq!(
                done.summary.warnings.iter().any(lacks_it),
                is_too_wide,
                "{case}"
            );
            let project = read_project_settings(&mut open_3mf(&done.project_3mf).unwrap()).unwrap();
            let changed = project[CHANGED_SETTINGS][0].as_str().unwrap();
            assert_eq!(changed.contains("brim_type"), has_brim, "{case}: {changed}");
            if let Some(width) = brim {
                assert_eq!(project["brim_width"], json!(format_dim(width)), "{case}");
            }
        };
        tokio::join!(
            slice("Bambu ABS", [200.0, 200.0], 1, Some(8.0)),
            slice("Bambu PLA Basic", [200.0, 200.0], 1, Some(5.0)),
            slice("Bambu PLA Basic", [120.0, 120.0], 1, None),
        );
        tokio::join!(
            slice("Bambu ABS", [250.0, 100.0], 1, None),
            slice("Bambu ABS", [150.0, 150.0], 2, Some(8.0)),
            // Lo más ancho que deja sitio a la torre de purga.
            slice("Bambu ABS", [207.0, 207.0], 2, Some(8.0)),
        );
    }

    /// Uso: las variables `CAD2BAMBU_*_EXE` y `--ignored`.
    #[tokio::test]
    #[ignore = "lamina con Bambu Studio real"]
    async fn the_real_slices_print_the_strength_asked_for() {
        let toolchain = ToolchainPaths::discover().unwrap();
        let tmp = TempDir::new().unwrap();
        let config = tmp.path().join("config.json");
        let source = tmp.path().join("bloque.cad.3mf");
        write_package(&source, &one_box([40.0, 40.0, 20.0]));
        let slice = async |strength: Strength, walls: &str, infill: &str| {
            let mut req = real_request(&source, colors()[..1].to_vec());
            req.output_dir = tmp.path().join(walls);
            req.strength = strength;
            let done = convert_with_config(&toolchain, &req, Some(&config)).await;
            let done = done.unwrap();
            let project = read_project_settings(&mut open_3mf(&done.project_3mf).unwrap()).unwrap();
            let mut sliced = open_3mf(&done.sliced_gcode_3mf).unwrap();
            let gcode = read_zip_string(&mut sliced, PLATE_GCODE_ENTRY).unwrap();
            for (key, value) in [("wall_loops", walls), ("sparse_infill_density", infill)] {
                assert_eq!(project[key], json!(value));
                assert!(gcode.contains(&format!("; {key} = {value}\n")), "{key}");
            }
            done.summary.total_weight_grams
        };
        let (normal, strong) = tokio::join!(
            slice(Strength::Normal, "2", "15%"),
            slice(Strength::Strong, "6", "25%"),
        );
        assert!(strong > normal * 1.2, "{normal} g y {strong} g");
    }

    /// Uso: las variables `CAD2BAMBU_*_EXE` y `--ignored`.
    #[tokio::test]
    #[ignore = "lamina con Bambu Studio real"]
    async fn the_real_slices_use_the_profile_of_each_material() {
        let toolchain = ToolchainPaths::discover().unwrap();
        let tmp = TempDir::new().unwrap();
        let source = tmp.path().join("dos.cad.3mf");
        let config = tmp.path().join("config.json");
        write_one_part_per_color(&source, 2);
        let slice = async |material: &str, count: usize| {
            let printer = match PrinterSpec::bambu_p2s(Some(material), count) {
                Ok(printer) => printer,
                Err(err) => {
                    assert!(material.contains("TPU") && count > 1, "{err}");
                    return;
                }
            };
            let mut req = real_request(&source, distinct_colors(2)[..count].to_vec());
            req.output_dir = tmp.path().join(format!("{material} {count}"));
            req.printer = printer;
            let done = convert_with_config(&toolchain, &req, Some(&config)).await;
            let done = done.unwrap_or_else(|err| panic!("{material} en {count}: {err}"));

            let out = tmp.path().join(format!("perfil de {material} {count}"));
            let profiles = &toolchain.bambu_profiles_dir;
            let profile =
                flatten_bambu_profiles(profiles, &req.printer, &req.filament_colors, &out);
            let profile = read_json_map(&profile.unwrap().filament_jsons[0]).unwrap();
            let first = |key: &str| crate::profiles::first_text(&profile[key]).unwrap();
            let mut sliced = open_3mf(&done.sliced_gcode_3mf).unwrap();
            let slice_info = read_zip_string(&mut sliced, SLICE_INFO_ENTRY).unwrap();
            let gcode = read_zip_string(&mut sliced, PLATE_GCODE_ENTRY).unwrap();
            for (key, value) in [
                ("tray_info_idx", first("filament_id")),
                ("type", first("filament_type")),
            ] {
                let said = slice_info.matches(&format!(r#" {key}="{value}""#)).count();
                assert_eq!(said, count, "{material}: {slice_info}");
            }
            let hot = format!("; nozzle_temperature = {}", first("nozzle_temperature"));
            assert!(gcode.contains(&hot), "{material}: {hot}");
            let project = read_project_settings(&mut open_3mf(&done.project_3mf).unwrap()).unwrap();
            for key in ["filament_type", "filament_vendor"] {
                let expected = vec![first(key); count];
                assert_eq!(project[key], json!(expected), "{material}");
            }
        };
        // De cuatro en cuatro, para no ocupar toda la PC.
        for group in crate::MATERIALS.chunks(2) {
            let [a, b] = group else { unreachable!() };
            tokio::join!(slice(a, 1), slice(a, 2), slice(b, 1), slice(b, 2));
        }
    }

    /// Uso: las variables `CAD2BAMBU_*_EXE` y `--ignored`.
    #[tokio::test]
    #[ignore = "lamina con Bambu Studio real"]
    async fn the_real_slices_purge_and_identify_themselves_as_bambu_studio_does() {
        let toolchain = ToolchainPaths::discover().unwrap();
        let tmp = TempDir::new().unwrap();
        let source = tmp.path().join("tres.cad.3mf");
        let config = tmp.path().join("config.json");
        let three = ["#4A6FA5", "#D9822B", "#FFFFFF"].map(String::from).to_vec();
        for (filament_colors, maps) in [
            (vec![three[0].clone()], "1"),
            (three[..2].to_vec(), "1 1"),
            (three, "1 1 1"),
        ] {
            let count = filament_colors.len();
            let model = format!(
                r##"<model unit="millimeter" xmlns="http://schemas.microsoft.com/3dmanufacturing/core/2015/02"><resources>
<basematerials id="1"><base name="a" displaycolor="#4A6FA5FF"/><base name="n" displaycolor="#D9822BFF"/><base name="b" displaycolor="#FFFFFFFF"/></basematerials>
<object id="2" type="model" name="azul" pid="1" pindex="0">{0}</object>
<object id="3" type="model" name="naranja" pid="1" pindex="1">{0}</object>
<object id="4" type="model" name="último" pid="1" pindex="{1}">{0}</object>
</resources><build><item objectid="2"/><item objectid="3" transform="1 0 0 0 1 0 0 0 1 20 0 0"/><item objectid="4" transform="1 0 0 0 1 0 0 0 1 40 0 0"/></build></model>"##,
                box_xml([12.0, 12.0, 1.0]),
                count - 1,
            );
            write_package(&source, &model);
            let req = real_request(&source, filament_colors);
            let done = convert_with_config(&toolchain, &req, Some(&config))
                .await
                .unwrap();
            let mut sliced = open_3mf(&done.sliced_gcode_3mf).unwrap();

            let slice_info = read_zip_string(&mut sliced, SLICE_INFO_ENTRY).unwrap();
            assert_eq!(done.summary.printer_model_id, "N7");
            assert_eq!(done.summary.filament_maps, maps);
            let identified = slice_info.matches(r#"tray_info_idx="GFA00""#).count();
            assert_eq!(identified, count, "{slice_info}");

            let gcode = read_zip_string(&mut sliced, PLATE_GCODE_ENTRY).unwrap();
            let setting = |key: &str| {
                let start = format!("; {key} = ");
                let found = gcode.lines().find_map(|line| line.strip_prefix(&start));
                found.unwrap_or_else(|| panic!("falta {key}")).to_string()
            };
            let project = read_project_settings(&mut open_3mf(&done.project_3mf).unwrap()).unwrap();
            let volumes = project["flush_volumes_matrix"].as_array().unwrap();
            let volumes: Vec<&str> = volumes.iter().map(|v| v.as_str().unwrap()).collect();
            assert_eq!(volumes.len(), count * count);
            assert_eq!(setting("flush_multiplier"), "1");
            assert_eq!(setting("flush_volumes_matrix"), volumes.join(","));

            let highest = project["max_layer_height"][0].as_str().unwrap();
            let highest: f64 = highest.parse().unwrap();
            validate_layer_height(Some(highest), req.printer.nozzle_mm).unwrap();
            validate_layer_height(Some(highest + 0.01), req.printer.nozzle_mm).unwrap_err();

            // Milímetros de filamento de 1,75 que purga la impresora en cada cambio.
            let purged: BTreeSet<i64> = gcode
                .lines()
                .filter(|line| line.starts_with("M620.10 A1 "))
                .filter_map(|line| line.split(" L").nth(1)?.split(' ').next()?.parse().ok())
                .map(|length: f64| (length * 1.75_f64.powi(2) * std::f64::consts::PI / 4.0).round())
                .map(|volume| volume as i64)
                .collect();
            let expected: BTreeSet<i64> = volumes.iter().map(|v| v.parse().unwrap()).collect();
            assert_eq!(purged.is_empty(), count == 1);
            assert!(purged.is_subset(&expected), "{purged:?} de {expected:?}");
        }
    }

    /// Anillo con un agujero vertical de 22,2 mm.
    fn ring_xml() -> String {
        const SIDES: usize = 90;
        let mut vertices = String::new();
        for (radius, z) in [(11.1, 0), (20.0, 0), (11.1, 3), (20.0, 3)] {
            for side in 0..SIDES {
                let (sin, cos) = (side as f64 * std::f64::consts::TAU / SIDES as f64).sin_cos();
                let [x, y] = [cos, sin].map(|at| 20.0 + radius * at);
                vertices.push_str(&format!(r#"<vertex x="{x}" y="{y}" z="{z}"/>"#));
            }
        }
        let mut triangles = String::new();
        // Fondo, tapa, pared de fuera y pared del agujero, con las caras hacia fuera.
        for [a, b] in [[1, 0], [2, 3], [3, 1], [0, 2]] {
            for side in 0..SIDES {
                let next = (side + 1) % SIDES;
                let [a0, a1, b0, b1] = [(a, side), (a, next), (b, side), (b, next)]
                    .map(|(ring, at)| ring * SIDES + at);
                for [v1, v2, v3] in [[a0, b0, b1], [a0, b1, a1]] {
                    triangles.push_str(&format!(r#"<triangle v1="{v1}" v2="{v2}" v3="{v3}"/>"#));
                }
            }
        }
        format!("<mesh><vertices>{vertices}</vertices><triangles>{triangles}</triangles></mesh>")
    }

    /// Uso: las variables `CAD2BAMBU_*_EXE` y `--ignored`.
    #[tokio::test]
    #[ignore = "lamina con Bambu Studio real"]
    async fn the_real_bambu_studio_prints_the_holes_of_a_part_with_fits_wider() {
        let toolchain = ToolchainPaths::discover().unwrap();
        let tmp = TempDir::new().unwrap();
        let source = tmp.path().join("anillo.cad.3mf");
        let model = format!(
            r##"<model unit="millimeter" xmlns="http://schemas.microsoft.com/3dmanufacturing/core/2015/02"><resources><basematerials id="1"><base name="a" displaycolor="#4A6FA5FF"/><base name="n" displaycolor="#D9822BFF"/></basematerials><object id="2" type="model" name="anillo" pid="1" pindex="0">{}</object><object id="3" type="model" name="tapa" pid="1" pindex="1">{}</object></resources><build><item objectid="2"/><item objectid="3" transform="1 0 0 0 1 0 0 0 1 0 0 3"/></build></model>"##,
            ring_xml(),
            ring_xml()
        );
        write_package(&source, &model);
        for filament_colors in [colors(), vec![COLORS[0].to_string()]] {
            let mut diameters = Vec::new();
            for has_fits in [false, true] {
                save_verdict(&source, has_fits);
                let req = real_request(&source, filament_colors.clone());
                let config = tmp.path().join("config.json");
                let done = convert_with_config(&toolchain, &req, Some(&config))
                    .await
                    .unwrap();
                let project =
                    read_project_settings(&mut open_3mf(&done.project_3mf).unwrap()).unwrap();
                let expected = if has_fits { "1" } else { "0" };
                assert_eq!(project[CIRCLE_COMPENSATION], expected);

                let walls = outer_walls(&done.sliced_gcode_3mf);
                let points = || walls.iter().map(|(_, at)| at).filter(|at| at[2] > 1.0);
                let middle = [0, 1].map(|axis| {
                    let low = points().map(|at| at[axis]).fold(f64::INFINITY, f64::min);
                    let high = points()
                        .map(|at| at[axis])
                        .fold(f64::NEG_INFINITY, f64::max);
                    (low + high) / 2.0
                });
                let radii: Vec<f64> = points()
                    .map(|at| (at[0] - middle[0]).hypot(at[1] - middle[1]))
                    .filter(|radius| *radius < 15.0)
                    .collect();
                let radius = radii.iter().sum::<f64>() / radii.len() as f64;
                diameters.push(2.0 * radius);
            }
            println!("centro de la pared del agujero: {diameters:?}");
            let wider = diameters[1] - diameters[0];
            assert!((0.02..0.5).contains(&wider), "{diameters:?}");
        }
    }

    /// Uso: las variables `CAD2BAMBU_*_EXE` y `--ignored`.
    #[tokio::test]
    #[ignore = "lamina con Bambu Studio real"]
    async fn the_real_slicers_take_a_long_design_and_a_lid_with_clearance() {
        let toolchain = ToolchainPaths::discover().unwrap();
        let tmp = TempDir::new().unwrap();
        let source = tmp.path().join("largo.cad.3mf");
        let config = tmp.path().join("config.json");
        let convert = async |place: &str, layer_height_mm: Option<f64>, colors: Vec<String>| {
            let model = format!(
                r##"<model unit="millimeter" xmlns="http://schemas.microsoft.com/3dmanufacturing/core/2015/02"><resources>
<basematerials id="1"><base name="a" displaycolor="#4A6FA5FF"/><base name="n" displaycolor="#D9822BFF"/></basematerials>
<object id="2" type="model" name="base" pid="1" pindex="0">{}</object>
<object id="3" type="model" name="punta" pid="1" pindex="1">{}</object>
</resources><build><item objectid="2"/><item objectid="3" transform="1 0 0 0 1 0 0 0 1 {place}"/></build></model>"##,
                box_xml([40.0, 40.0, 2.0]),
                box_xml([20.0, 20.0, 2.0]),
            );
            write_package(&source, &model);
            let mut req = real_request(&source, colors);
            req.layer_height_mm = layer_height_mm;
            convert_with_config(&toolchain, &req, Some(&config)).await
        };

        // Solo cabe en diagonal, con la torre de purga a un lado.
        let done = convert("300 0 0", None, colors()).await.unwrap();
        assert!(done.sliced_gcode_3mf.is_file());
        for filament_colors in [colors(), vec![COLORS[0].to_string()]] {
            // Hasta 0,2 mm se imprime apoyada, también con capas finas.
            for layer in [None, Some(0.08)] {
                convert("10 10 2.2", layer, filament_colors.clone())
                    .await
                    .unwrap();
            }
            let err = convert("10 10 2.5", Some(0.08), filament_colors)
                .await
                .unwrap_err();
            assert_eq!(err.code, ErrorCode::ValidationFailed);
            assert!(err.message.ends_with(": punta."), "{err}");
        }
    }
}

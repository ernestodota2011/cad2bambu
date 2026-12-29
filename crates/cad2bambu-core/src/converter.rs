use crate::extruders::plan_item_extruders;
use crate::filaments::conversion_warnings;
use crate::job::{JobLayout, remove_if_present};
use crate::manifest::{
    JobManifest, MANIFEST_SCHEMA_VERSION, ManifestFiles, relative_name, write_manifest,
};
use crate::placement::{
    DesignBody, above_empty_layers, airborne_bodies, outside_bed, read_design, require_design_kept,
    require_every_body_printed, write_assembly,
};
use crate::profiles::{
    build_orca_profiles, flatten_bambu_profiles, format_dim, read_json_map,
    validate_filament_colors, write_json_map,
};
use crate::slicer::{self, SlicerError};
use crate::threemf::{
    MODEL_SETTINGS_ENTRY, PROJECT_SETTINGS_ENTRY, ROOT_MODEL_ENTRY, atomic_copy, invalid_xml,
    io_err, open_3mf, read_zip_string, read_zip_string_opt, rewrite_3mf, write_atomic, xml_attr,
};
use crate::{
    ConversionDeliverable, ConvertRequest, CoreError, ErrorCode, FilamentUsage, PrinterSpec,
    SliceSummary, ToolchainPaths, inspect_3mf_geometry, tr,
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
    let min_lh = nozzle_mm * 0.20;
    let max_lh = nozzle_mm * 0.75;
    if lh < min_lh - 1e-6 || lh > max_lh + 1e-6 {
        return Err(CoreError::new(
            ErrorCode::InvalidInput,
            tr!(
                es: "Altura de capa {lh:.2} mm fuera de rango para boquilla {nozzle_mm:.2} mm (permitido: de {min_lh:.2} a {max_lh:.2} mm).",
                en: "A layer height of {lh:.2} mm is out of range for a {nozzle_mm:.2} mm nozzle (allowed: {min_lh:.2} to {max_lh:.2} mm).",
            ),
            tr!(
                es: "Ajusta layer_height_mm entre {min_lh:.2} y {max_lh:.2} mm (del 20 al 75 % de la boquilla).",
                en: "Set layer_height_mm between {min_lh:.2} and {max_lh:.2} mm (20% to 75% of the nozzle).",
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
    crate::job::validate_job_name(&req.job_name)?;
    validate_filament_colors(&req.filament_colors)?;
    validate_layer_height(req.layer_height_mm, req.printer.nozzle_mm)?;
    if !req.source_3mf.is_file() {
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
    reject_slicer_project(&req.source_3mf)?;

    let layout = JobLayout::create(&req.output_dir, &req.job_name)?;
    let tmp_dir = slicer::work_dir()?;

    // Todo se lee de esta copia: la entrada puede ser uno de los archivos que se publican al final.
    let source = tmp_dir.path().join(relative_name(&layout.cad_3mf));
    fs::copy(&req.source_3mf, &source).map_err(io_err)?;
    let source_is_job_model = is_same_file(&req.source_3mf, &layout.cad_3mf);

    let geometry = inspect_3mf_geometry(&source, &req.printer)?;
    let extruders = plan_item_extruders(&source, &req.filament_colors)?;
    let is_multicolor = req.filament_colors.len() >= 2;
    let design = read_design(&source, &extruders)?;
    let assembly = tmp_dir.path().join("assembly.3mf");
    write_assembly(&design, &source, &assembly, &req.job_name)?;
    let project_name = relative_name(&layout.project_3mf);

    let flattened_bambu = flatten_bambu_profiles(
        &toolchain.bambu_profiles_dir,
        &req.printer,
        &req.filament_colors,
        &tmp_dir.path().join("bambu_profiles"),
    )?;
    let mut process = read_json_map(&flattened_bambu.process_json)?;
    if let Some(lh) = req.layer_height_mm {
        process.insert("layer_height".into(), Value::String(format_dim(lh)));
        write_json_map(&flattened_bambu.process_json, &process)?;
    }
    let layer_height = process.get("layer_height").and_then(Value::as_str);
    let layer_height = layer_height.and_then(|height| height.parse().ok());

    let raw_project = run_slicer(
        &toolchain.bambu_studio_exe,
        &[
            "--arrange".into(),
            "1".into(),
            "--load-settings".into(),
            format!(
                "{};{}",
                flattened_bambu.machine_json.display(),
                flattened_bambu.process_json.display()
            ),
            "--load-filaments".into(),
            join_paths(&flattened_bambu.filament_jsons),
        ],
        &assembly,
        &tmp_dir.path().join("bambu_project"),
        &project_name,
        &tr!(es: "Bambu Studio (proyecto 3MF)", en: "Bambu Studio (3MF project)"),
    )
    .await?;

    let gcode_name = relative_name(&layout.gcode_3mf);
    let slice_dir = tmp_dir.path().join("slice");
    let colored = tmp_dir.path().join(&project_name);
    let (project, sliced) = if is_multicolor {
        normalize_bambu_multicolor_3mf(
            &raw_project,
            &colored,
            &req.filament_colors,
            &req.printer,
            &design,
        )?;
        // Bambu Studio solo reserva sitio para la torre de purga si el proyecto ya tiene sus
        // filamentos, así que el conjunto se coloca otra vez.
        let project = run_slicer(
            &toolchain.bambu_studio_exe,
            &["--arrange".into(), "1".into()],
            &colored,
            &tmp_dir.path().join("bambu_layout"),
            &project_name,
            &tr!(
                es: "Bambu Studio (colocación con torre de purga)",
                en: "Bambu Studio (layout with prime tower)",
            ),
        )
        .await?;
        require_single_plate(&project)?;
        require_design_on_bed(&design, &project, &project_name, &req.printer)?;
        let orca_profiles = build_orca_profiles(
            &toolchain.orca_slicer_exe,
            &flattened_bambu,
            &req.printer,
            &req.filament_colors,
            &tmp_dir.path().join("orca_profiles"),
        )
        .await?;
        keep_prime_tower_place(&project, &orca_profiles.process_json)?;
        let orca_input = tmp_dir.path().join("orca_input.3mf");
        prepare_orca_input_3mf(&project, &orca_input)?;
        let sliced = run_slicer(
            &toolchain.orca_slicer_exe,
            &[
                "--slice=1".into(),
                format!(
                    "--load-settings={};{}",
                    orca_profiles.machine_json.display(),
                    orca_profiles.process_json.display()
                ),
                format!(
                    "--load-filaments={}",
                    join_paths(&orca_profiles.filament_jsons)
                ),
            ],
            &orca_input,
            &slice_dir,
            &gcode_name,
            &tr!(es: "OrcaSlicer (laminado multicolor)", en: "OrcaSlicer (multicolor slicing)"),
        )
        .await
        .map_err(|failure| explain_slicing_failure(failure, &design))?;
        (project, sliced)
    } else {
        assign_project_extruders(&raw_project, &colored, &design)?;
        require_single_plate(&colored)?;
        require_design_on_bed(&design, &colored, &project_name, &req.printer)?;
        let sliced = run_slicer(
            &toolchain.bambu_studio_exe,
            &["--slice".into(), "0".into()],
            &colored,
            &slice_dir,
            &gcode_name,
            &tr!(es: "Bambu Studio (laminado 1 color)", en: "Bambu Studio (single-color slicing)"),
        )
        .await
        .map_err(|failure| explain_slicing_failure(failure, &design))?;
        (colored, sliced)
    };

    require_every_piece_sliced(&project, &sliced)?;
    let to_bed = require_design_on_bed(&design, &sliced, &gcode_name, &req.printer)?;
    require_every_body_printed(&design, &to_bed, &sliced)?;
    let mut summary = parse_slice_summary(&sliced)?;
    summary
        .warnings
        .extend(conversion_warnings(req.filament_colors.len(), config));
    let airborne = airborne_bodies(&design, layer_height.unwrap_or(req.printer.nozzle_mm / 2.0));
    if !airborne.is_empty() {
        summary.warnings.push(tr!(
            es: "Piezas en el aire, que se imprimirían sin apoyo: {}. No llegan a la cama ni tocan otra pieza que llegue: pon cada pieza suelta en z = 0 en el diseño.",
            en: "Parts in the air, which would be printed without support: {}. They do not reach the bed or touch another part that does: put each loose part at z = 0 in the design.",
            airborne.join(", "),
        ));
    }
    if is_multicolor {
        require_several_filaments(&summary)?;
    }
    if is_multicolor && extruders.assigned_by_order > 0 {
        summary.warnings.push(tr!(
            es: "{} pieza(s) sin color, o con un color que no está en filament_colors, recibieron filamento por orden: revisa los colores en Bambu Studio antes de imprimir.",
            en: "{} part(s) with no color, or with a color that is not in filament_colors, were given a filament by order: check the colors in Bambu Studio before printing.",
            extruders.assigned_by_order,
        ));
    }

    // El manifiesto sale primero y vuelve al final: mientras falta, la carpeta está incompleta.
    remove_if_present(&layout.manifest_json)?;
    if !source_is_job_model {
        atomic_copy(&source, &layout.cad_3mf)?;
        remove_if_present(&layout.preview_png)?;
        for view in layout.extra_views() {
            remove_if_present(&view)?;
        }
    }
    atomic_copy(&project, &layout.project_3mf)?;
    atomic_copy(&sliced, &layout.gcode_3mf)?;
    if !layout.preview_png.is_file() {
        extract_plate_preview(&project, &layout.preview_png)?;
    }
    let preview_png = layout
        .preview_png
        .is_file()
        .then(|| layout.preview_png.clone());

    let job_id = req
        .job_id
        .clone()
        .filter(|id| !id.trim().is_empty())
        .unwrap_or_else(|| Uuid::new_v4().to_string());
    write_manifest(
        &layout.manifest_json,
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
                sliced_gcode_3mf: gcode_name,
                preview_png: preview_png.as_deref().map(relative_name),
                extra_views: layout
                    .extra_views()
                    .iter()
                    .filter(|view| view.is_file())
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

/// Pasa a OrcaSlicer el sitio de la torre de purga del proyecto. Bambu Studio coloca el conjunto lejos de
/// él; con el suyo por defecto, OrcaSlicer puede poner la torre encima de las piezas.
fn keep_prime_tower_place(project_3mf: &Path, orca_process: &Path) -> Result<(), CoreError> {
    let settings = read_project_settings(&mut open_3mf(project_3mf)?)?;
    let mut process = read_json_map(orca_process)?;
    for key in ["wipe_tower_x", "wipe_tower_y"] {
        if let Some(value) = settings.get(key) {
            process.insert(key.into(), value.clone());
        }
    }
    write_json_map(orca_process, &process)
}

/// Dice el motivo de los fallos que dependen del sitio de las piezas; el laminador solo da un código.
fn explain_slicing_failure(failure: SlicerError, design: &[DesignBody]) -> CoreError {
    const EMPTY_LAYERS: i32 = -100;
    const TOWER_OVER_THE_SET: i32 = -101;
    let above = above_empty_layers(design);
    match failure.exit_code {
        Some(TOWER_OVER_THE_SET) => {
            let names = design.iter().map(|body| body.name.clone()).collect();
            require_no_piece_left_out(names)
                .err()
                .unwrap_or(failure.error)
        }
        Some(EMPTY_LAYERS) if !above.is_empty() => CoreError::new(
            ErrorCode::ValidationFailed,
            tr!(
                es: "El diseño deja capas vacías debajo de estas piezas y el laminador no lo acepta (código {EMPTY_LAYERS}): {}.",
                en: "The design leaves empty layers below these parts and the slicer does not accept it (code {EMPTY_LAYERS}): {}.",
                above.join(", "),
            ),
            tr!(
                es: "Pon cada pieza suelta en z = 0 en el diseño, o únela a otra que llegue a la cama.",
                en: "Put each loose part at z = 0 in the design, or join it to another one that reaches the bed.",
            ),
        ),
        _ => failure.error,
    }
}

/// El diseño llega entero y con sus piezas en su sitio, dentro de la cama. Bambu Studio y OrcaSlicer
/// pueden dejar fuera un conjunto que no cabe y presentarlo como el de la primera placa.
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

/// OrcaSlicer también puede pasar piezas a otra placa: lamina solo la primera y termina con éxito.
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

fn require_several_filaments(summary: &SliceSummary) -> Result<(), CoreError> {
    let used: Vec<&str> = summary
        .filaments
        .iter()
        .filter(|filament| filament.used_grams > 0.0)
        .map(|filament| filament.hex_color.as_str())
        .collect();
    if used.len() >= 2 {
        return Ok(());
    }
    Err(CoreError::new(
        ErrorCode::ValidationFailed,
        tr!(
            es: "Pediste varios colores, pero el laminado usa un solo filamento ({}).",
            en: "You asked for several colors, but the sliced file uses a single filament ({}).",
            used.join(", "),
        ),
        tr!(
            es: "Da a cada pieza del script el color de su filamento (por ejemplo pieza.color = \"#D9822B\") o pide un solo color.",
            en: "Give each part of the script the color of its filament (for example part.color = \"#D9822B\") or ask for a single color.",
        ),
    ))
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

fn is_same_file(a: &Path, b: &Path) -> bool {
    matches!((a.canonicalize(), b.canonicalize()), (Ok(a), Ok(b)) if a == b)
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
    let settings = serde_json::to_string_pretty(&settings).map_err(|e| {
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
    })?;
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

    let per_filament_keys: [(&str, &str); 17] = [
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
        ("filament_ids", "GFA00"),
        ("filament_type", "PLA"),
        ("filament_vendor", "Bambu Lab"),
    ];

    for (key, fallback) in per_filament_keys {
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

/// Entrada de OrcaSlicer a partir del proyecto de Bambu Studio ya coloreado y colocado. Se quitan los
/// metadatos de Bambu porque Orca rechaza con -24 los proyectos de una versión más nueva.
pub fn prepare_orca_input_3mf(project_3mf: &Path, dst_3mf: &Path) -> Result<(), CoreError> {
    let model_settings = read_zip_string(&mut open_3mf(project_3mf)?, MODEL_SETTINGS_ENTRY)?;
    let objects = read_project_objects(&model_settings)?;
    if objects.is_empty() {
        return Err(CoreError::new(
            ErrorCode::ValidationFailed,
            tr!(
                es: "El proyecto de Bambu Studio no contiene piezas para laminar.",
                en: "The Bambu Studio project has no parts to slice.",
            ),
            tr!(
                es: "Exporta un .3mf con al menos un objeto sólido.",
                en: "Export a .3mf with at least one solid object.",
            ),
        ));
    }
    let orca_settings = orca_model_settings(&objects);
    rewrite_3mf(
        project_3mf,
        dst_3mf,
        &[(MODEL_SETTINGS_ENTRY, &orca_settings)],
        |name, bytes| match name {
            PACKAGE_RELS_ENTRY => Ok(Some(MODEL_ONLY_RELS.into())),
            ROOT_MODEL_ENTRY => strip_model_metadata(&bytes).map(Some),
            _ if name.starts_with("Metadata/") => Ok(None),
            _ => Ok(Some(bytes)),
        },
    )
}

fn orca_model_settings(objects: &[ProjectObject]) -> String {
    let mut xml = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<config>\n");
    for object in objects {
        xml.push_str(&format!(
            "  <object id=\"{}\" auto_drop=\"1\">\n    <metadata key=\"name\" value=\"{}\"/>\n    <metadata key=\"extruder\" value=\"{}\"/>\n",
            escape_xml_attr(&object.id),
            escape_xml_attr(&object.name),
            object.extruder.unwrap_or(1)
        ));
        for part in &object.parts {
            xml.push_str(&format!(
                "    <part id=\"{}\" subtype=\"normal_part\">\n      <metadata key=\"name\" value=\"{}\"/>\n      <metadata key=\"extruder\" value=\"{}\"/>\n    </part>\n",
                escape_xml_attr(&part.id),
                escape_xml_attr(&part.name),
                part.extruder.or(object.extruder).unwrap_or(1)
            ));
        }
        xml.push_str("  </object>\n");
    }
    xml.push_str("  <plate>\n    <metadata key=\"plater_id\" value=\"1\"/>\n");
    for (index, object) in objects.iter().enumerate() {
        xml.push_str(&format!(
            "    <model_instance>\n      <metadata key=\"object_id\" value=\"{}\"/>\n      <metadata key=\"instance_id\" value=\"0\"/>\n      <metadata key=\"identify_id\" value=\"{}\"/>\n    </model_instance>\n",
            escape_xml_attr(&object.id),
            101 + index
        ));
    }
    xml.push_str("  </plate>\n</config>\n");
    xml
}

fn strip_model_metadata(model: &[u8]) -> Result<Vec<u8>, CoreError> {
    let text = std::str::from_utf8(model).map_err(|e| {
        CoreError::new(
            ErrorCode::ArchiveError,
            tr!(
                es: "{ROOT_MODEL_ENTRY} no está en UTF-8: {e}",
                en: "{ROOT_MODEL_ENTRY} is not UTF-8: {e}",
            ),
            tr!(es: "Vuelve a generar el archivo 3MF.", en: "Generate the 3MF file again."),
        )
    })?;
    let mut reader = Reader::from_str(text);
    let mut writer = Writer::new(Cursor::new(Vec::new()));
    let mut buf = Vec::new();
    let mut skipping = false;
    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(ref e)) if e.name().as_ref() == "metadata" => skipping = true,
            Ok(Event::End(ref e)) if e.name().as_ref() == "metadata" => skipping = false,
            Ok(Event::Empty(ref e)) if e.name().as_ref() == "metadata" => {}
            Ok(Event::Eof) => return into_utf8(writer, ROOT_MODEL_ENTRY).map(String::into_bytes),
            Ok(event) if !skipping => writer.write_event(event).map_err(xml_err)?,
            Ok(_) => {}
            Err(e) => return Err(invalid_xml(ROOT_MODEL_ENTRY, &e)),
        }
        buf.clear();
    }
}

pub fn parse_slice_summary(gcode_3mf_path: &Path) -> Result<SliceSummary, CoreError> {
    let mut zin = open_3mf(gcode_3mf_path)?;
    let slice_info_xml = read_zip_string(&mut zin, SLICE_INFO_ENTRY)?;
    let mut summary = parse_slice_info_xml(&slice_info_xml)?;

    if let Some(gcode_text) = read_zip_string_opt(&mut zin, PLATE_GCODE_ENTRY)? {
        summary.filament_changes = count_filament_changes(&gcode_text);
    }

    if summary.printer_model_id.trim().is_empty() {
        summary.warnings.push(
            tr!(
                es: "printer_model_id está vacío en slice_info.config: Bambu Studio y OrcaSlicer no lo rellenan por línea de comandos. Verifica que la impresora elegida sea la Bambu Lab P2S.",
                en: "printer_model_id is empty in slice_info.config: Bambu Studio and OrcaSlicer do not fill it in from the command line. Check that the selected printer is the Bambu Lab P2S.",
            ),
        );
    }
    if summary.filaments.len() >= 2 || summary.filament_changes > 0 {
        summary.warnings.push(
            tr!(
                es: "Impresión multicolor: recuerda verificar volúmenes de purga en la torre de cebado y calibración AMS antes de imprimir.",
                en: "Multicolor print: remember to check the purge volumes of the prime tower and the AMS calibration before printing.",
            ),
        );
    }

    Ok(summary)
}

fn parse_slice_info_xml(xml: &str) -> Result<SliceSummary, CoreError> {
    let mut reader = Reader::from_str(xml);
    let mut buf = Vec::new();
    let mut estimated_seconds = 0_u64;
    let mut total_weight_grams = 0.0_f64;
    let mut printer_model_id = String::new();
    let mut filament_maps = String::new();
    let mut filaments = Vec::new();
    let mut warnings = Vec::new();

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(ref e)) | Ok(Event::Empty(ref e)) => match e.name().as_ref() {
                "metadata" => {
                    let key = xml_attr(e, "key")?;
                    let value = xml_attr(e, "value")?.unwrap_or_default();
                    match key.as_deref() {
                        Some("prediction") => {
                            if let Ok(sec) = value.parse::<u64>() {
                                estimated_seconds = sec;
                            } else if let Ok(sec_f) = value.parse::<f64>() {
                                estimated_seconds = sec_f.round().max(0.0) as u64;
                            }
                        }
                        Some("weight") => {
                            if let Ok(w) = value.parse::<f64>() {
                                total_weight_grams = w;
                            }
                        }
                        Some("printer_model_id") => printer_model_id = value,
                        Some("filament_maps") => filament_maps = value,
                        _ => {}
                    }
                }
                "filament" => {
                    let id_str = xml_attr(e, "id")?.unwrap_or_default();
                    let filament_id = id_str.parse::<u32>().unwrap_or(0);
                    let filament_type = xml_attr(e, "type")?.unwrap_or_default();
                    let hex_color = xml_attr(e, "color")?.unwrap_or_default();
                    let used_grams = xml_attr(e, "used_g")?
                        .and_then(|s| s.parse::<f64>().ok())
                        .unwrap_or(0.0);
                    let used_meters = xml_attr(e, "used_m")?
                        .and_then(|s| s.parse::<f64>().ok())
                        .unwrap_or(0.0);
                    filaments.push(FilamentUsage {
                        filament_id,
                        filament_type,
                        hex_color,
                        used_grams,
                        used_meters,
                    });
                }
                "warning" => {
                    let msg = xml_attr(e, "msg")?.unwrap_or_default();
                    let error_code = xml_attr(e, "error_code")?.unwrap_or_default();
                    if !msg.is_empty() {
                        if error_code.is_empty() {
                            warnings.push(msg);
                        } else {
                            warnings.push(format!("[{error_code}] {msg}"));
                        }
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

    if total_weight_grams <= 0.0 && !filaments.is_empty() {
        total_weight_grams = filaments.iter().map(|f| f.used_grams).sum();
    }

    Ok(SliceSummary {
        estimated_seconds,
        total_weight_grams,
        filament_changes: 0,
        filaments,
        warnings,
        printer_model_id,
        filament_maps,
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

/// Los dos laminadores comparten contrato: exportan `export_name` dentro de `out_dir`.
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
    slicer::run(exe, &args, out_dir, label).await?;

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
    use crate::threemf::write_zip;
    use serde_json::json;
    use std::collections::BTreeSet;
    use tempfile::TempDir;

    const COLORS: [&str; 2] = ["#4A6FA5", "#D9822B"];

    fn colors() -> Vec<String> {
        COLORS.map(String::from).to_vec()
    }

    /// 3MF como el de `cad`: tres piezas, naranja, naranja y azul; la del medio, girada y en alto.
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
 <build><item objectid="3"/><item objectid="4" transform="0 1 0 -1 0 0 0 0 1 9 12 4"/><item objectid="5" transform="1 0 0 0 1 0 0 0 1 20 0 0"/></build>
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
            "wipe_tower_y": ["217.697"]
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
        let slice_info = format!(
            r##"<?xml version="1.0" encoding="UTF-8"?>
<config>
  <plate>
    <object identify_id="8" name="{object}" skipped="false" />
    <metadata key="printer_model_id" value=""/>
    <metadata key="prediction" value="5098"/>
    <metadata key="weight" value="23.24"/>
    <metadata key="filament_maps" value="1"/>
    <filament id="1" type="PLA" color="#4A6FA5" used_m="4.23" used_g="12.82"/>
    <filament id="2" type="PLA" color="#D9822B" used_m="3.44" used_g="{second_filament_grams}"/>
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
    fn validates_layer_height_bounds() {
        assert!(validate_layer_height(None, 0.4).is_ok());
        for good in [0.08, 0.20, 0.30] {
            assert!(validate_layer_height(Some(good), 0.4).is_ok(), "{good}");
        }
        for bad in [0.07, 0.31, f64::NAN] {
            assert!(validate_layer_height(Some(bad), 0.4).is_err(), "{bad}");
        }
        for (language, allowed) in [
            (Language::Es, "(permitido: de 0.08 a 0.30 mm)"),
            (Language::En, "(allowed: 0.08 to 0.30 mm)"),
        ] {
            let _language = use_in_this_thread(language);
            let err = validate_layer_height(Some(0.9), 0.4).unwrap_err();
            assert!(err.message.contains(allowed), "{err}");
            assert!(!err.to_string().contains("..="), "{err}");
        }
    }

    #[test]
    fn project_and_orca_input_give_each_piece_the_filament_of_its_color() {
        let tmp = TempDir::new().unwrap();
        let [source, raw, project, orca] =
            ["m.3mf", "raw.3mf", "p.3mf", "o.3mf"].map(|name| tmp.path().join(name));
        write_source(&source);
        let design = design_of(&source, &colors()).unwrap();
        write_bambu_project(&raw, &design, "conjunto");

        let spec = PrinterSpec::bambu_p2s_default();
        normalize_bambu_multicolor_3mf(&raw, &project, &colors(), &spec, &design).unwrap();
        prepare_orca_input_3mf(&project, &orca).unwrap();

        let expected = [("tapón ñ", 2), ("cajón & 日本", 2), ("base", 1)]
            .map(|(name, extruder)| (name.to_string(), Some(extruder)));
        assert_eq!(extruder_by_part(&project), expected);
        assert_eq!(extruder_by_part(&orca), expected);
    }

    #[test]
    fn orca_input_carries_nothing_of_the_bambu_project() {
        let tmp = TempDir::new().unwrap();
        let [source, project, orca] = ["m.3mf", "p.3mf", "o.3mf"].map(|name| tmp.path().join(name));
        write_source(&source);
        let design = design_of(&source, &colors()).unwrap();
        write_bambu_project(&project, &design, "conjunto");
        prepare_orca_input_3mf(&project, &orca).unwrap();

        let mut zip = open_3mf(&orca).unwrap();
        let names: Vec<String> = (0..zip.len())
            .map(|i| zip.by_index(i).unwrap().name().unwrap().into_owned())
            .collect();
        assert_eq!(
            names,
            [PACKAGE_RELS_ENTRY, ROOT_MODEL_ENTRY, MODEL_SETTINGS_ENTRY]
        );
        let model = read_zip_string(&mut zip, ROOT_MODEL_ENTRY).unwrap();
        assert!(!model.contains("Bambu"), "{model}");
        assert!(model.contains("<components>"), "{model}");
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
            "filament_ids",
            "filament_type",
            "filament_vendor",
        ] {
            let values = settings[key].as_array().unwrap();
            assert_eq!(values.len(), 2, "{key}");
            assert!(values.iter().all(Value::is_string), "{key}");
        }
    }

    #[test]
    fn parses_slice_summary() {
        let tmp = TempDir::new().unwrap();
        let sliced = tmp.path().join("out.gcode.3mf");
        write_sliced(&sliced, &[], "", "tapón ñ", "", "10.42");
        for (language, warnings) in [
            (Language::Es, ["está vacío", "Impresión multicolor"]),
            (Language::En, ["is empty", "Multicolor print"]),
        ] {
            let _language = use_in_this_thread(language);
            let summary = parse_slice_summary(&sliced).unwrap();
            for text in warnings {
                assert!(summary.warnings.iter().any(|w| w.contains(text)), "{text}");
            }
        }
        let summary = parse_slice_summary(&sliced).unwrap();
        assert_eq!(summary.estimated_seconds, 5098);
        assert!((summary.total_weight_grams - 23.24).abs() < 1e-6);
        assert_eq!(summary.filament_changes, 2);
        assert_eq!(summary.filaments.len(), 2);
        assert_eq!(summary.filaments[0].hex_color, "#4A6FA5");
        assert!((summary.filaments[1].used_meters - 3.44).abs() < 1e-6);
        assert_eq!(summary.filament_maps, "1");
        for text in ["1000C001", "printer_model_id"] {
            assert!(summary.warnings.iter().any(|w| w.contains(text)), "{text}");
        }
    }

    /// Lo que puede salir mal en un laminador que termina con éxito.
    #[derive(Debug, Clone, Copy, PartialEq)]
    enum Defect {
        /// La segunda pieza sube 2 mm.
        MovedInProject,
        MovedInSliced,
        OffTheBed,
        OnAnotherPlate,
        LastPieceNotPrinted,
    }

    /// Bambu Studio de mentira: guarda la primera entrada en `received.3mf` y entrega los archivos que se
    /// dejen en su carpeta `out`, salvo el que ya le den hecho. Como el real, sale con -3 si la entrada no
    /// existe vista desde su carpeta de trabajo. Al laminar guarda el proceso que recibe OrcaSlicer y
    /// ejecuta `slice_fails.cmd`, si está.
    struct FakeStudio {
        root: TempDir,
        toolchain: ToolchainPaths,
        defect: Option<Defect>,
        second_filament_grams: &'static str,
        filament_colors: Vec<String>,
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
                 if defined slicing if exist ..\\orca_profiles copy /y ..\\orca_profiles\\process.json \"%~dp0process.json\" >nul\r\n\
                 if defined slicing if exist \"%~dp0slice_fails.cmd\" \"%~dp0slice_fails.cmd\"\r\n\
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
                let script = "#!/bin/sh\nhere=$(dirname \"$0\")\necho \"$@\" >> \"$here/log\"\nfor last; do :; done\n[ -f \"$last\" ] || exit 253\nif [ -d ../orca_profiles ]; then cp ../orca_profiles/process.json \"$here/\"; fi\n[ -f \"$here/received.3mf\" ] || cp \"$last\" \"$here/received.3mf\"\ncp \"$here\"/out/* .\nif [ -f \"$(basename \"$last\")\" ]; then cp \"$last\" . || :; fi\n";
                fs::write(&exe, script).unwrap();
                fs::set_permissions(&exe, fs::Permissions::from_mode(0o755)).unwrap();
            }
            let spec = PrinterSpec::bambu_p2s_default();
            for (kind, name) in [
                ("machine", &spec.machine_profile_name),
                ("process", &spec.process_profile_name),
                ("filament", &spec.filament_profile_name),
            ] {
                let dir = root.path().join("BBL").join(kind);
                fs::create_dir_all(&dir).unwrap();
                fs::write(
                    dir.join(format!("{name}.json")),
                    json!({"name": name}).to_string(),
                )
                .unwrap();
            }
            let toolchain = ToolchainPaths {
                cad_exe: root.path().join("cad"),
                uv_install_dir: None,
                uv_python_dir: None,
                uv_tool_dir: None,
                uv_cache_dir: None,
                uv_tool_bin_dir: None,
                bambu_studio_exe: exe.clone(),
                bambu_profiles_dir: root.path().join("BBL"),
                orca_slicer_exe: exe,
            };
            fs::write(root.path().join("out").join("tpl.json"), "{}").unwrap();
            Self {
                root,
                toolchain,
                defect: None,
                second_filament_grams: "10.42",
                filament_colors: vec![COLORS[0].into()],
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
                write_project_with(
                    &out.join(format!("{job_name}.3mf")),
                    &model(Defect::MovedInProject),
                    &bambu_model_settings(&design, job_name),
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
                    &printed_gcode(printed),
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
                assert_eq!(fs::read_dir(dir).unwrap().count(), 0, "{defect:?}");
            }
        }
    }

    #[tokio::test]
    async fn a_single_filament_is_never_delivered_as_multicolor() {
        let mut studio = FakeStudio::new();
        studio.filament_colors = colors();
        studio.second_filament_grams = "0";
        let source = studio.root.path().join("modelo.3mf");
        write_source(&source);
        let err = studio.convert(&source, JOB).await.unwrap_err();
        assert_eq!(err.code, ErrorCode::ValidationFailed);
        assert!(err.message.contains("(#4A6FA5)"), "{err}");
        let job_dir = studio.root.path().join("Diseños de prueba").join(JOB);
        assert_eq!(fs::read_dir(job_dir).unwrap().count(), 0, "nada publicado");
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
    async fn orca_puts_the_prime_tower_where_the_project_has_it() {
        let mut studio = FakeStudio::new();
        studio.filament_colors = colors();
        let source = studio.root.path().join("origen.3mf");
        write_source(&source);
        studio.convert(&source, "pieza").await.unwrap();

        let process = read_json_map(&studio.root.path().join("process.json")).unwrap();
        assert_eq!(process["wipe_tower_x"], json!(["164.864"]));
        assert_eq!(process["wipe_tower_y"], json!(["217.697"]));
    }

    #[tokio::test]
    async fn a_part_in_the_air_is_delivered_with_a_warning_that_names_it() {
        let studio = FakeStudio::new();
        let source = studio.root.path().join("origen.3mf");
        write_source(&source);
        for (language, start) in [
            (
                Language::Es,
                "Piezas en el aire, que se imprimirían sin apoyo: cajón & 日本.",
            ),
            (
                Language::En,
                "Parts in the air, which would be printed without support: cajón & 日本.",
            ),
        ] {
            let _language = use_in_this_thread(language);
            let done = studio.convert(&source, "pieza").await.unwrap();
            let warnings = &done.summary.warnings;
            let named = warnings
                .iter()
                .filter(|text| text.starts_with(start))
                .count();
            assert_eq!(named, 1, "{warnings:?}");
            assert!(
                warnings.iter().any(|text| text.contains("z = 0")),
                "{warnings:?}"
            );
        }
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn a_slicing_failure_caused_by_the_design_says_why() {
        for filament_colors in [vec![COLORS[0].to_string()], colors()] {
            for (exit_code, height, code, start) in [
                (
                    -100,
                    40,
                    ErrorCode::ValidationFailed,
                    "The design leaves empty layers below",
                ),
                (-100, 4, ErrorCode::ProcessFailed, ""),
                (
                    -101,
                    4,
                    ErrorCode::ValidationFailed,
                    "The parts do not fit together",
                ),
                (-5, 40, ErrorCode::ProcessFailed, ""),
            ] {
                let mut studio = FakeStudio::new();
                studio.filament_colors = filament_colors.clone();
                let script = format!("@exit /b {exit_code}\r\n");
                fs::write(studio.root.path().join("slice_fails.cmd"), script).unwrap();
                let [low, source] =
                    ["bajo.3mf", "origen.3mf"].map(|name| studio.root.path().join(name));
                write_source(&low);
                rewrite_3mf(&low, &source, &[], |_, model| {
                    let model = String::from_utf8(model).unwrap();
                    assert!(model.contains("9 12 4"));
                    let raised = model.replace("9 12 4", &format!("9 12 {height}"));
                    Ok(Some(raised.into_bytes()))
                })
                .unwrap();

                let err = studio.convert(&source, "pieza").await.unwrap_err();
                assert_eq!(err.code, code, "{exit_code} a {height} mm: {err}");
                assert!(err.message.starts_with(start), "{err}");
                assert!(err.message.contains(&exit_code.to_string()) || exit_code == -101);
                if exit_code == -100 && height == 40 {
                    assert!(err.message.ends_with(": cajón & 日本."), "{err}");
                }
            }
        }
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

    fn distinct_colors(count: usize) -> Vec<String> {
        (1..=count)
            .map(|i| format!("#{:06X}", i * 0x0A_0B_0C))
            .collect()
    }

    #[tokio::test]
    async fn more_colors_than_the_loadable_filaments_are_delivered_with_a_warning() {
        let mut studio = FakeStudio::new();
        let source = studio.root.path().join("origen.3mf");
        write_source(&source);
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
            } else if line.starts_with("G1 ") {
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

    /// 3MF que aceptan los laminadores reales.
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
            printer: PrinterSpec::bambu_p2s_default(),
        }
    }

    /// Uso: las variables `CAD2BAMBU_*_EXE` y `--ignored`.
    #[tokio::test]
    #[ignore = "lamina con Bambu Studio y OrcaSlicer reales"]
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
    #[ignore = "lamina con Bambu Studio y OrcaSlicer reales"]
    async fn the_real_slicers_take_a_long_design_and_explain_empty_layers() {
        let toolchain = ToolchainPaths::discover().unwrap();
        let tmp = TempDir::new().unwrap();
        let source = tmp.path().join("largo.cad.3mf");
        let config = tmp.path().join("config.json");
        let convert = async |place: &str, colors: Vec<String>| {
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
            let req = real_request(&source, colors);
            convert_with_config(&toolchain, &req, Some(&config)).await
        };

        // Solo cabe en diagonal, y la torre de purga por defecto de OrcaSlicer queda en su camino.
        let done = convert("300 0 0", colors()).await.unwrap();
        assert!(done.sliced_gcode_3mf.is_file());
        for filament_colors in [colors(), vec![COLORS[0].to_string()]] {
            let err = convert("10 10 20", filament_colors).await.unwrap_err();
            assert_eq!(err.code, ErrorCode::ValidationFailed);
            assert!(err.message.contains("-100"), "{err}");
            assert!(err.message.ends_with(": punta."), "{err}");
        }
    }
}

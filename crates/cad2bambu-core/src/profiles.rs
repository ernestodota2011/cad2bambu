use crate::converter::explain_exit_code;
use crate::filaments::MAX_FILAMENTS;
use crate::job::validate_file_component;
use crate::threemf::io_err;
use crate::{CoreError, ErrorCode, PrinterSpec, slicer, tr};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

const OWN_KEYS: [&str; 4] = ["name", "from", "inherits", "include"];
const EXCLUDED_ORCA_KEYS: [&str; 6] = [
    "name",
    "from",
    "type",
    "inherits",
    "compatible_printers",
    "filament_id",
];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FlattenedBambuProfiles {
    pub machine_json: PathBuf,
    pub process_json: PathBuf,
    pub filament_jsons: Vec<PathBuf>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OrcaProfiles {
    pub machine_json: PathBuf,
    pub process_json: PathBuf,
    pub filament_jsons: Vec<PathBuf>,
}

pub fn validate_filament_colors(colors: &[String]) -> Result<(), CoreError> {
    if colors.is_empty() {
        return Err(CoreError::new(
            ErrorCode::InvalidInput,
            tr!(
                es: "Se requiere al menos un color de filamento en formato #RRGGBB.",
                en: "At least one filament color in #RRGGBB format is required.",
            ),
            tr!(
                es: "Pasa al menos un color válido, por ejemplo [\"#4A6FA5\"].",
                en: "Pass at least one valid color, for example [\"#4A6FA5\"].",
            ),
        ));
    }
    if colors.len() > MAX_FILAMENTS {
        return Err(CoreError::new(
            ErrorCode::InvalidInput,
            tr!(
                es: "Pediste {} colores y la Bambu Lab P2S admite como máximo {MAX_FILAMENTS} filamentos.",
                en: "You asked for {} colors and the Bambu Lab P2S takes at most {MAX_FILAMENTS} filaments.",
                colors.len(),
            ),
            tr!(
                es: "Usa {MAX_FILAMENTS} colores o menos.",
                en: "Use {MAX_FILAMENTS} colors or fewer.",
            ),
        ));
    }
    for color in colors {
        if !is_valid_hex_color(color) {
            return Err(CoreError::new(
                ErrorCode::InvalidInput,
                tr!(
                    es: "Color de filamento inválido: '{color}'.",
                    en: "Invalid filament color: '{color}'.",
                ),
                tr!(
                    es: "Usa exactamente el formato hexadecimal #RRGGBB (por ejemplo #4A6FA5).",
                    en: "Use the hexadecimal format #RRGGBB exactly (for example #4A6FA5).",
                ),
            ));
        }
    }
    let repeated = colors.iter().enumerate().find_map(|(at, color)| {
        let mut before = colors[..at].iter();
        before.find(|first| first.eq_ignore_ascii_case(color))
    });
    if let Some(color) = repeated {
        return Err(CoreError::new(
            ErrorCode::InvalidInput,
            tr!(
                es: "El color {color} está repetido.",
                en: "The color {color} is repeated.",
            ),
            tr!(
                es: "Pide cada color una sola vez: todas las piezas de un color usan el mismo filamento.",
                en: "Ask for each color only once: all the parts of a color use the same filament.",
            ),
        ));
    }
    Ok(())
}

pub fn is_valid_hex_color(color: &str) -> bool {
    let Some(hex) = color.strip_prefix('#') else {
        return false;
    };
    hex.len() == 6 && hex.bytes().all(|b| b.is_ascii_hexdigit())
}

pub fn flatten_bambu_profiles(
    bambu_profiles_dir: &Path,
    spec: &PrinterSpec,
    colors: &[String],
    out_dir: &Path,
) -> Result<FlattenedBambuProfiles, CoreError> {
    validate_filament_colors(colors)?;
    for (field, name) in [
        ("machine_profile_name", &spec.machine_profile_name),
        ("process_profile_name", &spec.process_profile_name),
        ("filament_profile_name", &spec.filament_profile_name),
    ] {
        validate_file_component(field, name)?;
    }
    fs::create_dir_all(out_dir).map_err(|e| {
        CoreError::new(
            ErrorCode::IoError,
            tr!(
                es: "No se pudo crear la carpeta de perfiles {}: {e}",
                en: "Could not create the profiles folder {}: {e}",
                out_dir.display(),
            ),
            tr!(
                es: "Verifica los permisos de escritura en la carpeta de salida.",
                en: "Check that you can write to the output folder.",
            ),
        )
    })?;

    let mut trail = Vec::new();
    let machine = flatten_profile(
        &bambu_profiles_dir.join("machine"),
        &spec.machine_profile_name,
        &mut trail,
    )?;
    let mut process = flatten_profile(
        &bambu_profiles_dir.join("process"),
        &spec.process_profile_name,
        &mut trail,
    )?;
    // Sin placa explícita ambos laminadores usan Cool Plate (35 °C en PLA) en vez de la del P2S.
    process.insert(
        "curr_bed_type".into(),
        Value::String(spec.plate_name.clone()),
    );
    let base_filament = flatten_profile(
        &bambu_profiles_dir.join("filament"),
        &spec.filament_profile_name,
        &mut trail,
    )?;

    let machine_json = out_dir.join("machine.json");
    let process_json = out_dir.join("process.json");
    write_json_map(&machine_json, &machine)?;
    write_json_map(&process_json, &process)?;

    let mut filament_jsons = Vec::with_capacity(colors.len());
    for (idx, color) in colors.iter().enumerate() {
        let mut fil = base_filament.clone();
        fil.insert(
            "filament_colour".into(),
            Value::Array(vec![Value::String(color.clone())]),
        );
        let fil_path = out_dir.join(format!("filament_{}.json", idx + 1));
        write_json_map(&fil_path, &fil)?;
        filament_jsons.push(fil_path);
    }

    Ok(FlattenedBambuProfiles {
        machine_json,
        process_json,
        filament_jsons,
    })
}

/// Códigos con los que Bambu Studio y la impresora reconocen el modelo («N7») y el filamento («GFA00»).
/// `None` si los perfiles instalados no los traen.
#[derive(Debug)]
pub(crate) struct BambuIds {
    pub printer_model: Option<String>,
    pub filament: Option<String>,
}

pub(crate) fn read_bambu_ids(
    bambu_profiles_dir: &Path,
    spec: &PrinterSpec,
    flattened: &FlattenedBambuProfiles,
) -> Result<BambuIds, CoreError> {
    validate_file_component("model_name", &spec.model_name)?;
    let model = bambu_profiles_dir
        .join("machine")
        .join(format!("{}.json", spec.model_name));
    let read = |path: &Path, key: &str| -> Result<Option<String>, CoreError> {
        let id = read_json_map(path)?.get(key).and_then(first_text);
        Ok(id.filter(|id| !id.trim().is_empty()))
    };
    Ok(BambuIds {
        printer_model: if model.is_file() {
            read(&model, "model_id")?
        } else {
            None
        },
        filament: match flattened.filament_jsons.first() {
            Some(filament) => read(filament, "filament_id")?,
            None => None,
        },
    })
}

/// Los perfiles guardan unas claves como texto y otras como lista con un valor por boquilla.
pub(crate) fn first_text(value: &Value) -> Option<String> {
    match value {
        Value::Array(items) => items.first()?.as_str(),
        value => value.as_str(),
    }
    .map(str::to_string)
}

fn flatten_profile(
    folder: &Path,
    name: &str,
    trail: &mut Vec<String>,
) -> Result<Map<String, Value>, CoreError> {
    if trail.iter().any(|item| item == name) {
        let mut cycle = trail.clone();
        cycle.push(name.to_string());
        return Err(CoreError::new(
            ErrorCode::ConfigError,
            tr!(
                es: "Herencia circular de perfiles: {}",
                en: "The profiles inherit from each other in a loop: {}",
                cycle.join(" -> "),
            ),
            tr!(
                es: "Corrige las claves inherits/include del perfil para eliminar el ciclo.",
                en: "Fix the inherits/include keys of the profile to remove the loop.",
            ),
        ));
    }

    let path = folder.join(format!("{name}.json"));
    let data = read_json_map(&path)?;

    trail.push(name.to_string());
    let result = (|| {
        let mut merged = Map::new();

        if let Some(parent) = data.get("inherits").and_then(Value::as_str)
            && !parent.trim().is_empty()
        {
            merged.extend(flatten_profile(folder, parent, trail)?);
        }

        if let Some(includes) = data.get("include").and_then(Value::as_array) {
            for inc in includes {
                if let Some(inc_name) = inc.as_str()
                    && !inc_name.trim().is_empty()
                {
                    merged.extend(flatten_profile(folder, inc_name, trail)?);
                }
            }
        }

        for (k, v) in &data {
            merged.insert(k.clone(), v.clone());
        }

        for key in OWN_KEYS {
            if let Some(val) = data.get(key) {
                merged.insert(key.to_string(), val.clone());
            } else {
                merged.remove(key);
            }
        }

        Ok(merged)
    })();
    trail.pop();
    result
}

pub async fn build_orca_profiles(
    orca_exe: &Path,
    flattened_bambu: &FlattenedBambuProfiles,
    spec: &PrinterSpec,
    colors: &[String],
    out_dir: &Path,
) -> Result<OrcaProfiles, CoreError> {
    validate_filament_colors(colors)?;
    let tmp_dir = slicer::work_dir()?;
    let cube_stl = tmp_dir.path().join("cube.stl");
    let tpl_json = tmp_dir.path().join("tpl.json");
    fs::write(&cube_stl, minimal_ascii_cube_stl()).map_err(io_err)?;
    let label = tr!(es: "OrcaSlicer (plantilla de claves)", en: "OrcaSlicer (key template)");
    slicer::run(
        orca_exe,
        &[
            format!("--export-settings={}", tpl_json.display()),
            format!(
                "--export-3mf={}",
                tmp_dir.path().join("dummy.3mf").display()
            ),
            cube_stl.display().to_string(),
        ],
        tmp_dir.path(),
        &label,
    )
    .await
    .map_err(|failure| explain_exit_code(failure, &label, tmp_dir.path()))?;
    if !tpl_json.is_file() {
        return Err(CoreError::new(
            ErrorCode::ProcessFailed,
            tr!(
                es: "OrcaSlicer terminó sin error pero no exportó su plantilla de claves.",
                en: "OrcaSlicer finished without errors but did not export its key template.",
            ),
            tr!(
                es: "Verifica la instalación de OrcaSlicer 2.5.5.",
                en: "Check the OrcaSlicer 2.5.5 installation.",
            ),
        ));
    }

    let tpl_map = read_json_map(&tpl_json)?;
    build_orca_profiles_from_template(&tpl_map, flattened_bambu, spec, colors, out_dir)
}

pub fn build_orca_profiles_from_template(
    tpl_map: &Map<String, Value>,
    flattened_bambu: &FlattenedBambuProfiles,
    spec: &PrinterSpec,
    colors: &[String],
    out_dir: &Path,
) -> Result<OrcaProfiles, CoreError> {
    validate_filament_colors(colors)?;
    let first_filament = flattened_bambu.filament_jsons.first().ok_or_else(|| {
        CoreError::new(
            ErrorCode::ConfigError,
            tr!(
                es: "FlattenedBambuProfiles no contiene perfiles de filamento.",
                en: "FlattenedBambuProfiles has no filament profiles.",
            ),
            tr!(
                es: "Ejecuta flatten_bambu_profiles antes de construir los perfiles de OrcaSlicer.",
                en: "Run flatten_bambu_profiles before building the OrcaSlicer profiles.",
            ),
        )
    })?;

    fs::create_dir_all(out_dir).map_err(|e| {
        CoreError::new(
            ErrorCode::IoError,
            tr!(
                es: "No se pudo crear la carpeta de perfiles Orca {}: {e}",
                en: "Could not create the Orca profiles folder {}: {e}",
                out_dir.display(),
            ),
            tr!(
                es: "Verifica los permisos de escritura en la carpeta de salida.",
                en: "Check that you can write to the output folder.",
            ),
        )
    })?;

    let tpl_keys: HashSet<String> = tpl_map.keys().cloned().collect();
    let raw_machine = read_json_map(&flattened_bambu.machine_json)?;
    let raw_process = read_json_map(&flattened_bambu.process_json)?;
    let raw_filament = read_json_map(first_filament)?;

    // Se lee antes de filtrar porque tpl.json puede no incluir machine_layer_change_gcode.
    let layer_change_raw = raw_machine
        .get("machine_layer_change_gcode")
        .and_then(Value::as_str)
        .or_else(|| {
            raw_machine
                .get("layer_change_gcode")
                .and_then(Value::as_str)
        })
        .or_else(|| tpl_map.get("layer_change_gcode").and_then(Value::as_str))
        .unwrap_or("")
        .to_string();

    let mut machine = filter_orca_keys(&raw_machine, &tpl_keys);
    machine.remove("machine_layer_change_gcode");
    let layer_change_gcode = if layer_change_raw.trim_start().starts_with("G92 E0") {
        layer_change_raw
    } else if layer_change_raw.is_empty() {
        "G92 E0\n".to_string()
    } else {
        format!("G92 E0\n{layer_change_raw}")
    };
    machine.insert(
        "layer_change_gcode".into(),
        Value::String(layer_change_gcode),
    );
    machine.insert(
        "printer_model".into(),
        Value::String(spec.model_name.clone()),
    );
    machine.insert(
        "nozzle_diameter".into(),
        Value::Array(vec![Value::String(format_dim(spec.nozzle_mm))]),
    );
    let w = format_dim(spec.bed_width_mm);
    let d = format_dim(spec.bed_depth_mm);
    let h = format_dim(spec.bed_height_mm);
    machine.insert(
        "printable_area".into(),
        Value::Array(vec![
            Value::String("0x0".into()),
            Value::String(format!("{w}x0")),
            Value::String(format!("{w}x{d}")),
            Value::String(format!("0x{d}")),
        ]),
    );
    machine.insert("printable_height".into(), Value::String(h));
    machine.insert("from".into(), Value::String("system".into()));
    machine.insert("type".into(), Value::String("machine".into()));
    machine.insert(
        "name".into(),
        Value::String(spec.machine_profile_name.clone()),
    );
    machine.insert("inherits".into(), Value::String(String::new()));

    let mut process = filter_orca_keys(&raw_process, &tpl_keys);
    process.insert("enable_prime_tower".into(), Value::String("1".into()));
    process.insert("from".into(), Value::String("system".into()));
    process.insert("type".into(), Value::String("process".into()));
    process.insert(
        "name".into(),
        Value::String(spec.process_profile_name.clone()),
    );
    process.insert("inherits".into(), Value::String(String::new()));

    let base_filament = filter_orca_keys(&raw_filament, &tpl_keys);

    let machine_json = out_dir.join("machine.json");
    let process_json = out_dir.join("process.json");
    write_json_map(&machine_json, &machine)?;
    write_json_map(&process_json, &process)?;

    let mut filament_jsons = Vec::with_capacity(colors.len());
    for (idx, color) in colors.iter().enumerate() {
        let mut fil = base_filament.clone();
        // En OrcaSlicer 2.5.5, mantener filament_id provoca fallo silencioso -5 al laminar.
        fil.remove("filament_id");
        fil.insert("from".into(), Value::String("system".into()));
        fil.insert("type".into(), Value::String("filament".into()));
        fil.insert(
            "name".into(),
            Value::String(format!("PLA Basic color {}", idx + 1)),
        );
        fil.insert("inherits".into(), Value::String(String::new()));
        fil.insert(
            "filament_type".into(),
            Value::Array(vec![Value::String("PLA".into())]),
        );
        fil.insert(
            "filament_colour".into(),
            Value::Array(vec![Value::String(color.clone())]),
        );
        let fil_path = out_dir.join(format!("filament_{}.json", idx + 1));
        write_json_map(&fil_path, &fil)?;
        filament_jsons.push(fil_path);
    }

    Ok(OrcaProfiles {
        machine_json,
        process_json,
        filament_jsons,
    })
}

fn filter_orca_keys(source: &Map<String, Value>, tpl_keys: &HashSet<String>) -> Map<String, Value> {
    let mut out = Map::new();
    for (key, value) in source {
        if !tpl_keys.contains(key) || EXCLUDED_ORCA_KEYS.contains(&key.as_str()) {
            continue;
        }
        if is_nil_value(value) {
            continue;
        }
        out.insert(key.clone(), value.clone());
    }
    out
}

fn is_nil_value(value: &Value) -> bool {
    match value {
        Value::String(s) => s == "nil",
        Value::Array(arr) => arr.iter().any(|item| item.as_str() == Some("nil")),
        _ => false,
    }
}

pub fn format_dim(val: f64) -> String {
    if (val - val.round()).abs() < 1e-6 {
        format!("{}", val.round() as i64)
    } else {
        let formatted = format!("{val:.3}");
        formatted
            .trim_end_matches('0')
            .trim_end_matches('.')
            .to_string()
    }
}

pub(crate) fn read_json_map(path: &Path) -> Result<Map<String, Value>, CoreError> {
    let raw = fs::read_to_string(path).map_err(|e| {
        CoreError::new(
            ErrorCode::ConfigError,
            tr!(
                es: "No se pudo leer el perfil {}: {e}",
                en: "Could not read the profile {}: {e}",
                path.display(),
            ),
            tr!(
                es: "Verifica que el archivo de perfil exista y sea legible.",
                en: "Check that the profile file exists and can be read.",
            ),
        )
    })?;
    serde_json::from_str::<Map<String, Value>>(&raw).map_err(|e| {
        CoreError::new(
            ErrorCode::ConfigError,
            tr!(
                es: "JSON de perfil inválido en {}: {e}",
                en: "Invalid profile JSON in {}: {e}",
                path.display(),
            ),
            tr!(
                es: "Revisa la sintaxis JSON del perfil.",
                en: "Check the JSON syntax of the profile.",
            ),
        )
    })
}

pub(crate) fn write_json_map(path: &Path, map: &Map<String, Value>) -> Result<(), CoreError> {
    let serialized = serde_json::to_string_pretty(map).map_err(|e| {
        CoreError::new(
            ErrorCode::ConfigError,
            tr!(
                es: "No se pudo serializar perfil {}: {e}",
                en: "Could not serialize the profile {}: {e}",
                path.display(),
            ),
            tr!(
                es: "Verifica que los valores del perfil sean JSON válido.",
                en: "Check that the values in the profile are valid JSON.",
            ),
        )
    })?;
    fs::write(path, serialized).map_err(|e| {
        CoreError::new(
            ErrorCode::IoError,
            tr!(
                es: "No se pudo escribir perfil {}: {e}",
                en: "Could not write the profile {}: {e}",
                path.display(),
            ),
            tr!(
                es: "Verifica los permisos de escritura en la carpeta destino.",
                en: "Check that you can write to the destination folder.",
            ),
        )
    })
}

fn minimal_ascii_cube_stl() -> &'static str {
    "solid cube
  facet normal 0 0 -1
    outer loop
      vertex 0 0 0
      vertex 10 10 0
      vertex 10 0 0
    endloop
  endfacet
  facet normal 0 0 -1
    outer loop
      vertex 0 0 0
      vertex 0 10 0
      vertex 10 10 0
    endloop
  endfacet
  facet normal 0 0 1
    outer loop
      vertex 0 0 10
      vertex 10 0 10
      vertex 10 10 10
    endloop
  endfacet
  facet normal 0 0 1
    outer loop
      vertex 0 0 10
      vertex 10 10 10
      vertex 0 10 10
    endloop
  endfacet
  facet normal 0 -1 0
    outer loop
      vertex 0 0 0
      vertex 10 0 0
      vertex 10 0 10
    endloop
  endfacet
  facet normal 0 -1 0
    outer loop
      vertex 0 0 0
      vertex 10 0 10
      vertex 0 0 10
    endloop
  endfacet
  facet normal 0 1 0
    outer loop
      vertex 0 10 0
      vertex 10 10 10
      vertex 10 10 0
    endloop
  endfacet
  facet normal 0 1 0
    outer loop
      vertex 0 10 0
      vertex 0 10 10
      vertex 10 10 10
    endloop
  endfacet
  facet normal -1 0 0
    outer loop
      vertex 0 0 0
      vertex 0 0 10
      vertex 0 10 10
    endloop
  endfacet
  facet normal -1 0 0
    outer loop
      vertex 0 0 0
      vertex 0 10 10
      vertex 0 10 0
    endloop
  endfacet
  facet normal 1 0 0
    outer loop
      vertex 10 0 0
      vertex 10 10 10
      vertex 10 0 10
    endloop
  endfacet
  facet normal 1 0 0
    outer loop
      vertex 10 0 0
      vertex 10 10 0
      vertex 10 10 10
    endloop
  endfacet
endsolid cube
"
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lang::{Language, use_in_this_thread};
    use serde_json::json;
    use tempfile::TempDir;

    fn write_json(dir: &Path, name: &str, value: Value) {
        fs::create_dir_all(dir).unwrap();
        fs::write(
            dir.join(format!("{name}.json")),
            serde_json::to_string_pretty(&value).unwrap(),
        )
        .unwrap();
    }

    #[test]
    fn the_p2s_takes_twenty_colors_at_most() {
        let colors = |count: usize| -> Vec<String> {
            (0..count)
                .map(|index| format!("#4A6F{index:02X}"))
                .collect()
        };
        validate_filament_colors(&colors(20)).unwrap();
        for (language, start, remedy) in [
            (Language::Es, "Pediste 21 colores", "20 colores o menos"),
            (
                Language::En,
                "You asked for 21 colors",
                "20 colors or fewer",
            ),
        ] {
            let _language = use_in_this_thread(language);
            let err = validate_filament_colors(&colors(21)).unwrap_err();
            assert_eq!(err.code, ErrorCode::InvalidInput);
            assert!(err.message.starts_with(start), "{err}");
            assert!(err.message.contains("20"), "{err}");
            assert!(err.remedy.contains(remedy), "{err}");
        }
    }

    #[test]
    fn a_repeated_color_is_rejected_whatever_its_case() {
        let colors = ["#4A6FA5", "#D9822B", "#4a6fa5"].map(String::from);
        for (language, message) in [
            (Language::Es, "El color #4A6FA5 está repetido."),
            (Language::En, "The color #4A6FA5 is repeated."),
        ] {
            let _language = use_in_this_thread(language);
            let err = validate_filament_colors(&colors).unwrap_err();
            assert_eq!(err.code, ErrorCode::InvalidInput);
            assert_eq!(err.message, message);
        }
        validate_filament_colors(&colors[..2]).unwrap();
    }

    #[test]
    fn flattens_inherits_and_includes_preserving_child_precedence() {
        let tmp = TempDir::new().unwrap();
        let profiles = tmp.path().join("BBL");
        write_json(
            &profiles.join("machine"),
            "base_machine",
            json!({
                "name": "base_machine",
                "from": "system",
                "bed_size": "200",
                "machine_start_gcode": "G28\n",
                "override_me": "from_base"
            }),
        );
        write_json(
            &profiles.join("machine"),
            "tpl_end",
            json!({
                "machine_end_gcode": "M84\n",
                "override_me": "from_include"
            }),
        );
        write_json(
            &profiles.join("machine"),
            "Bambu Lab P2S 0.4 nozzle",
            json!({
                "name": "Bambu Lab P2S 0.4 nozzle",
                "inherits": "base_machine",
                "include": ["tpl_end"],
                "override_me": "from_child"
            }),
        );
        write_json(
            &profiles.join("process"),
            "0.20mm Standard @BBL P2S",
            json!({ "name": "0.20mm Standard @BBL P2S", "layer_height": "0.20" }),
        );
        write_json(
            &profiles.join("filament"),
            "Bambu PLA Basic @BBL P2S",
            json!({ "name": "Bambu PLA Basic @BBL P2S", "nozzle_temperature": ["220"] }),
        );

        let out = tmp.path().join("out");
        let spec = PrinterSpec::bambu_p2s_default();
        let colors = vec!["#4A6FA5".into(), "#D9822B".into()];
        let flattened = flatten_bambu_profiles(&profiles, &spec, &colors, &out).unwrap();

        let machine = read_json_map(&flattened.machine_json).unwrap();
        assert_eq!(machine.get("bed_size").unwrap(), "200");
        assert_eq!(machine.get("machine_start_gcode").unwrap(), "G28\n");
        assert_eq!(machine.get("machine_end_gcode").unwrap(), "M84\n");
        assert_eq!(machine.get("override_me").unwrap(), "from_child");
        assert!(machine.get("from").is_none());

        let process = read_json_map(&flattened.process_json).unwrap();
        assert_eq!(process["curr_bed_type"], "Textured PEI Plate");

        assert_eq!(flattened.filament_jsons.len(), 2);
        let fil2 = read_json_map(&flattened.filament_jsons[1]).unwrap();
        assert_eq!(fil2.get("filament_colour").unwrap(), &json!(["#D9822B"]));

        let outside = PrinterSpec {
            process_profile_name: "../../secreto".into(),
            ..spec
        };
        let err = flatten_bambu_profiles(&profiles, &outside, &colors, &out).unwrap_err();
        assert_eq!(err.code, ErrorCode::InvalidInput);
    }

    #[test]
    fn detects_circular_profile_inheritance() {
        let tmp = TempDir::new().unwrap();
        let profiles = tmp.path().join("BBL");
        write_json(
            &profiles.join("machine"),
            "A",
            json!({ "name": "A", "inherits": "B" }),
        );
        write_json(
            &profiles.join("machine"),
            "B",
            json!({ "name": "B", "inherits": "A" }),
        );
        write_json(
            &profiles.join("process"),
            "0.20mm Standard @BBL P2S",
            json!({ "name": "0.20mm Standard @BBL P2S" }),
        );
        write_json(
            &profiles.join("filament"),
            "Bambu PLA Basic @BBL P2S",
            json!({ "name": "Bambu PLA Basic @BBL P2S" }),
        );

        let mut spec = PrinterSpec::bambu_p2s_default();
        spec.machine_profile_name = "A".into();
        for (language, start) in [
            (Language::Es, "Herencia circular"),
            (
                Language::En,
                "The profiles inherit from each other in a loop",
            ),
        ] {
            let _language = use_in_this_thread(language);
            let err = flatten_bambu_profiles(
                &profiles,
                &spec,
                &["#112233".into()],
                &tmp.path().join("out"),
            )
            .unwrap_err();
            assert_eq!(err.code, ErrorCode::ConfigError);
            assert!(err.message.starts_with(start), "{err}");
        }
    }

    #[test]
    fn cleans_orca_profiles_removes_nil_and_filament_id_and_prepends_g92() {
        let tmp = TempDir::new().unwrap();
        let bambu_dir = tmp.path().join("bambu");
        fs::create_dir_all(&bambu_dir).unwrap();

        let m_path = bambu_dir.join("machine.json");
        let p_path = bambu_dir.join("process.json");
        let f_path = bambu_dir.join("filament_1.json");

        fs::write(
            &m_path,
            serde_json::to_string(&json!({
                "machine_layer_change_gcode": "; layer change\nM106 S255",
                "printer_model": "Other",
                "nil_str": "nil",
                "nil_list": ["1", "nil"],
                "unknown_key": "drop_me",
                "compatible_printers": ["Foo"]
            }))
            .unwrap(),
        )
        .unwrap();
        fs::write(
            &p_path,
            serde_json::to_string(&json!({
                "layer_height": "0.20",
                "compatible_printers": ["Bambu Lab P2S 0.4 nozzle"]
            }))
            .unwrap(),
        )
        .unwrap();
        fs::write(
            &f_path,
            serde_json::to_string(&json!({
                "filament_id": ["GFA00"],
                "nozzle_temperature": ["220"],
                "bad_nil": "nil",
                "compatible_printers": ["Bambu Lab P2S 0.4 nozzle"]
            }))
            .unwrap(),
        )
        .unwrap();

        let flattened = FlattenedBambuProfiles {
            machine_json: m_path,
            process_json: p_path,
            filament_jsons: vec![f_path],
        };

        let tpl: Map<String, Value> = serde_json::from_value(json!({
            "layer_change_gcode": "",
            "printer_model": "",
            "nozzle_diameter": ["0.4"],
            "printable_area": [],
            "printable_height": "256",
            "nil_str": "1",
            "nil_list": ["1"],
            "compatible_printers": [],
            "layer_height": "0.20",
            "enable_prime_tower": "0",
            "filament_id": ["GFA00"],
            "nozzle_temperature": ["220"],
            "bad_nil": "0",
            "filament_type": ["PLA"],
            "filament_colour": ["#FFFFFF"]
        }))
        .unwrap();

        let orca_dir = tmp.path().join("orca");
        let spec = PrinterSpec::bambu_p2s_default();
        let colors = vec!["#4A6FA5".into(), "#D9822B".into()];
        let orca =
            build_orca_profiles_from_template(&tpl, &flattened, &spec, &colors, &orca_dir).unwrap();

        let machine = read_json_map(&orca.machine_json).unwrap();
        assert!(
            machine
                .get("layer_change_gcode")
                .unwrap()
                .as_str()
                .unwrap()
                .starts_with("G92 E0\n; layer change")
        );
        assert!(machine.get("machine_layer_change_gcode").is_none());
        assert!(machine.get("nil_str").is_none());
        assert!(machine.get("nil_list").is_none());
        assert!(machine.get("unknown_key").is_none());
        assert!(machine.get("compatible_printers").is_none());
        assert_eq!(machine.get("printer_model").unwrap(), "Bambu Lab P2S");
        assert_eq!(machine.get("nozzle_diameter").unwrap(), &json!(["0.4"]));
        assert_eq!(
            machine.get("printable_area").unwrap(),
            &json!(["0x0", "256x0", "256x256", "0x256"])
        );
        assert_eq!(machine.get("printable_height").unwrap(), "256");
        assert_eq!(machine.get("from").unwrap(), "system");
        assert_eq!(machine.get("type").unwrap(), "machine");
        assert_eq!(machine.get("inherits").unwrap(), "");

        let process = read_json_map(&orca.process_json).unwrap();
        assert_eq!(process.get("enable_prime_tower").unwrap(), "1");
        assert_eq!(process.get("from").unwrap(), "system");
        assert_eq!(process.get("type").unwrap(), "process");
        assert_eq!(process.get("inherits").unwrap(), "");
        assert!(process.get("compatible_printers").is_none());

        assert_eq!(orca.filament_jsons.len(), 2);
        let fil2 = read_json_map(&orca.filament_jsons[1]).unwrap();
        assert!(fil2.get("filament_id").is_none());
        assert!(fil2.get("bad_nil").is_none());
        assert_eq!(fil2.get("name").unwrap(), "PLA Basic color 2");
        assert_eq!(fil2.get("from").unwrap(), "system");
        assert_eq!(fil2.get("type").unwrap(), "filament");
        assert_eq!(fil2.get("inherits").unwrap(), "");
        assert_eq!(fil2.get("filament_type").unwrap(), &json!(["PLA"]));
        assert_eq!(fil2.get("filament_colour").unwrap(), &json!(["#D9822B"]));
    }
}

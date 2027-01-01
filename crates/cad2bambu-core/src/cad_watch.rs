use crate::person_files::Unusable;
use crate::temp_dirs::TrackedDir;
use crate::threemf::io_err;
use crate::{CoreError, ErrorCode, tr};
use serde::Deserialize;
use std::env;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::iter;
use std::path::Path;

const WATCH_MODULE: &str = include_str!("cad_watch.py");
pub(crate) const WATCH_PREFIX: &str = "cad-watch-";
/// Nombre con el que Python carga un módulo por su cuenta al arrancar.
const WATCH_FILE: &str = "sitecustomize.py";
const FILES_MODULE: &str = include_str!("cad_files.py");
/// Un script lo importa como `cad2bambu`.
pub(crate) const FILES_FILE: &str = "cad2bambu.py";
/// Módulo con el que `cad run` ejecuta el script; los `@model` los construye otro proceso, su trabajador.
const SCRIPT_PROCESS: &str = "cad._internal.program";

/// Vigilancia de uniones y cortes de un trabajo: los módulos que carga Python y lo que dejaron anotado.
pub(crate) struct CadWatch {
    dir: TrackedDir,
}

/// Proceso que construyó la pieza.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PartBuilder {
    Worker,
    Script,
}

impl CadWatch {
    pub fn create_in(parent: &Path) -> Result<Self, CoreError> {
        Self::with_module(parent, WATCH_MODULE)
    }

    pub(crate) fn with_module(parent: &Path, module: &str) -> Result<Self, CoreError> {
        let dir = TrackedDir::create_in(parent, WATCH_PREFIX, parent)?;
        fs::write(dir.path().join(WATCH_FILE), module).map_err(io_err)?;
        fs::write(dir.path().join(FILES_FILE), FILES_MODULE).map_err(io_err)?;
        Ok(Self { dir })
    }

    pub fn path(&self) -> &Path {
        self.dir.path()
    }

    pub fn record(&self) -> Option<&Path> {
        self.dir.record()
    }

    pub fn env(&self) -> Result<Vec<(&'static str, OsString)>, CoreError> {
        let inherited = env::var_os("PYTHONPATH").unwrap_or_default();
        Ok(vec![
            ("PYTHONPATH", python_path(self.dir.path(), &inherited)?),
            // `cad` entrega sin ejecutar nada el resultado guardado de una corrida anterior, aunque
            // aquella no se vigilara.
            ("CAD_ENGINE_BODIES", "0".into()),
        ])
    }

    /// Lo que anotó la vigilancia, termine como termine el script.
    pub fn read(&self) -> Result<WatchLog, CoreError> {
        let mut events = Vec::new();
        for entry in fs::read_dir(self.dir.path()).map_err(io_err)? {
            let path = entry.map_err(io_err)?.path();
            if path.extension() != Some(OsStr::new("jsonl")) {
                continue;
            }
            for line in fs::read_to_string(&path).map_err(io_err)?.lines() {
                events.push(serde_json::from_str(line).map_err(|e| not_watched(&e.to_string()))?);
            }
        }
        Ok(WatchLog { events })
    }
}

/// Los trabajadores del servidor de `cad` que cargaron la vigilancia de `watch`. Son solo de ese
/// trabajo: `cad` no comparte un trabajador entre entornos distintos.
pub(crate) fn workers_of(watch: &Path) -> Vec<u64> {
    let logs = fs::read_dir(watch).into_iter().flatten().flatten();
    logs.map(|entry| entry.path())
        .filter(|log| log.extension() == Some(OsStr::new("jsonl")))
        .filter(|log| fs::read_to_string(log).is_ok_and(|text| text.contains("\"worker\": true")))
        .filter_map(|log| log.file_stem()?.to_str()?.parse().ok())
        .collect()
}

fn python_path(watch: &Path, inherited: &OsStr) -> Result<OsString, CoreError> {
    // Una entrada vacía significa «carpeta actual» para Python.
    let inherited = env::split_paths(inherited).filter(|path| !path.as_os_str().is_empty());
    env::join_paths(iter::once(watch.to_path_buf()).chain(inherited))
        .map_err(|e| not_watched(&e.to_string()))
}

#[derive(Debug, Deserialize)]
#[serde(tag = "event", rename_all = "lowercase")]
enum WatchEvent {
    Started {
        module: Option<String>,
    },
    Armed {
        worker: bool,
    },
    Failed {
        reason: String,
    },
    Broken(BrokenOperation),
    /// Un archivo de la persona del que no sale ninguna pieza.
    Unusable {
        reason: Unusable,
        file: String,
    },
}

#[derive(Debug, Deserialize)]
struct BrokenOperation {
    operation: Operation,
    reason: Breakage,
    file: Option<String>,
    line: Option<u32>,
    base: f64,
    tools: f64,
    result: f64,
    low: f64,
    high: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Operation {
    Fuse,
    Cut,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Breakage {
    Volume,
    Invalid,
    Error,
    /// El motor la dio por hecha y no la hizo.
    Undone,
}

pub(crate) struct WatchLog {
    events: Vec<WatchEvent>,
}

impl WatchLog {
    /// Falla si alguna unión o corte rompió la pieza, si un archivo de la persona no sirve o si la vigilancia no pudo trabajar.
    pub fn verdict(&self) -> Result<(), CoreError> {
        for event in &self.events {
            match event {
                WatchEvent::Broken(broken) => return Err(broken.to_error()),
                WatchEvent::Unusable { reason, file } => return Err(reason.to_error(file)),
                _ => {}
            }
        }
        for event in &self.events {
            if let WatchEvent::Failed { reason } = event {
                return Err(not_watched(reason));
            }
        }
        Ok(())
    }

    /// Exige constancia de que el proceso que construyó la pieza estaba vigilado.
    pub fn require(&self, builder: PartBuilder) -> Result<(), CoreError> {
        let watched = self.events.iter().any(|event| match (builder, event) {
            (PartBuilder::Worker, WatchEvent::Armed { worker }) => *worker,
            // El script puede no usar build123d; si lo carga, la vigilancia se arma o anota su fallo.
            (PartBuilder::Script, WatchEvent::Started { module }) => {
                module.as_deref() == Some(SCRIPT_PROCESS)
            }
            _ => false,
        });
        if watched {
            return Ok(());
        }
        Err(not_watched(&tr!(
            es: "no se cargó en el proceso que construyó la pieza.",
            en: "it was not loaded in the process that built the part.",
        )))
    }
}

impl BrokenOperation {
    fn to_error(&self) -> CoreError {
        let place = match (&self.file, self.line) {
            (Some(file), Some(line)) => Some((file, line)),
            _ => None,
        };
        let operation = match (self.operation, place) {
            (Operation::Cut, Some((file, line))) => tr!(
                es: "El corte de la línea {line} de {file}",
                en: "The cut on line {line} of {file}",
            ),
            (Operation::Fuse, Some((file, line))) => tr!(
                es: "La unión de la línea {line} de {file}",
                en: "The union on line {line} of {file}",
            ),
            (Operation::Cut, None) => tr!(es: "Un corte del script", en: "A cut in the script"),
            (Operation::Fuse, None) => tr!(es: "Una unión del script", en: "A union in the script"),
        };
        let Self {
            base,
            tools,
            result,
            low,
            high,
            ..
        } = self;
        let volumes = match self.operation {
            Operation::Cut => tr!(
                es: "a {base:.2} mm³ se le quitaron {tools:.2} mm³ y quedaron {result:.2} mm³",
                en: "{tools:.2} mm³ were removed from {base:.2} mm³ and {result:.2} mm³ were left",
            ),
            Operation::Fuse => tr!(
                es: "a {base:.2} mm³ se le sumaron {tools:.2} mm³ y quedaron {result:.2} mm³",
                en: "{tools:.2} mm³ were added to {base:.2} mm³ and {result:.2} mm³ were left",
            ),
        };
        let why = match self.reason {
            Breakage::Volume => tr!(
                es: "fuera de lo posible (de {low:.2} a {high:.2} mm³)",
                en: "outside what is possible ({low:.2} to {high:.2} mm³)",
            ),
            Breakage::Invalid => tr!(
                es: "con la superficie rota",
                en: "with a broken surface",
            ),
            Breakage::Error => tr!(
                es: "porque el motor no devolvió ningún sólido",
                en: "because the engine returned no solid",
            ),
            Breakage::Undone => tr!(
                es: "porque el motor la dio por hecha sin hacerla",
                en: "because the engine reported it as done without doing it",
            ),
        };
        let remedy = tr!(
            es: "Si interviene una esfera, apunta su eje hacia afuera de la superficie: bd.Plane(origin=punto, z_dir=afuera).location * bd.Sphere(r). Si interviene un toro o un anillo cerrado, corta antes su base plana. En otro caso, construye ese detalle con otra forma. No envuelvas la operación en un try ni cambies las medidas esperadas: la pieza seguiría incompleta.",
            en: "If a sphere is involved, point its axis away from the surface: bd.Plane(origin=point, z_dir=outward).location * bd.Sphere(r). If a torus or a closed ring is involved, cut its flat base first. Otherwise, build that detail with another shape. Do not wrap the operation in a try or change the expected sizes: the part would still be incomplete.",
        );
        CoreError::new(
            ErrorCode::ValidationFailed,
            tr!(
                es: "{operation} rompió la pieza: {volumes}, {why}.",
                en: "{operation} broke the part: {volumes}, {why}.",
            ),
            remedy,
        )
    }
}

pub(crate) fn not_watched(reason: &str) -> CoreError {
    CoreError::new(
        ErrorCode::ValidationFailed,
        tr!(
            es: "No se pudieron vigilar las uniones y los cortes de la pieza, así que podría faltar geometría sin aviso: {reason}",
            en: "The unions and cuts of the part could not be watched, so geometry could be missing without notice: {reason}",
        ),
        tr!(
            es: "Vuelve a construir la pieza. Si se repite, reinstala cad2bambu con su instalador: su motor CAD no es el que espera.",
            en: "Build the part again. If it happens again, reinstall cad2bambu with its installer: its CAD engine is not the one it expects.",
        ),
    )
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::lang::{Language, use_in_this_thread};
    use std::path::PathBuf;
    use tempfile::TempDir;

    pub(crate) const ARMED: &str = r#"{"event": "started", "worker": false, "module": null}
{"event": "started", "worker": false, "module": "cad._internal.program"}
{"event": "started", "worker": true, "module": "cad.engine.worker"}
{"event": "armed", "worker": true}
"#;
    /// Lo que anota el módulo con el gato defectuoso.
    pub(crate) const BROKEN: &str = r#"{"event": "broken", "worker": true, "reason": "volume", "operation": "cut", "file": "gato_defectuoso.py", "line": 10, "base": 22190.831922099147, "tools": 33.51032163829113, "result": 22134.36626469769, "low": 22157.321600460855, "high": 22190.831922099147}
"#;

    fn log(text: &str) -> Result<WatchLog, CoreError> {
        let parent = TempDir::new().unwrap();
        let watch = CadWatch::create_in(parent.path()).unwrap();
        fs::write(watch.dir.path().join("77.jsonl"), text).unwrap();
        watch.read()
    }

    #[test]
    fn a_broken_operation_names_the_line_the_volumes_and_the_way_out() {
        for (language, message, remedy) in [
            (
                Language::Es,
                "El corte de la línea 10 de gato_defectuoso.py rompió la pieza: a 22190.83 mm³ se le quitaron 33.51 mm³ y quedaron 22134.37 mm³, fuera de lo posible (de 22157.32 a 22190.83 mm³).",
                "Si interviene una esfera, apunta su eje hacia afuera de la superficie: bd.Plane(origin=punto, z_dir=afuera).location * bd.Sphere(r). Si interviene un toro o un anillo cerrado, corta antes su base plana. En otro caso, construye ese detalle con otra forma. No envuelvas la operación en un try ni cambies las medidas esperadas: la pieza seguiría incompleta.",
            ),
            (
                Language::En,
                "The cut on line 10 of gato_defectuoso.py broke the part: 33.51 mm³ were removed from 22190.83 mm³ and 22134.37 mm³ were left, outside what is possible (22157.32 to 22190.83 mm³).",
                "If a sphere is involved, point its axis away from the surface: bd.Plane(origin=point, z_dir=outward).location * bd.Sphere(r). If a torus or a closed ring is involved, cut its flat base first. Otherwise, build that detail with another shape. Do not wrap the operation in a try or change the expected sizes: the part would still be incomplete.",
            ),
        ] {
            let _language = use_in_this_thread(language);
            let err = log(&format!("{ARMED}{BROKEN}"))
                .unwrap()
                .verdict()
                .unwrap_err();
            assert_eq!(err.code, ErrorCode::ValidationFailed);
            assert_eq!(err.message, message);
            assert_eq!(err.remedy, remedy);
        }
    }

    #[test]
    fn a_file_that_cannot_be_used_says_why_and_not_as_a_python_error() {
        let _language = use_in_this_thread(Language::Es);
        let unusable = r#"{"event": "unusable", "worker": true, "reason": "part_open", "file": "C:\\piezas\\asa.stl"}"#;
        let error = log(&format!("{ARMED}{unusable}\n")).unwrap().verdict();
        let error = error.unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidInput);
        assert!(error.message.starts_with(r"C:\piezas\asa.stl"), "{error}");
    }

    #[test]
    fn every_kind_of_breakage_is_explained() {
        let _language = use_in_this_thread(Language::Es);
        let broken = |from: &str, to: &str| {
            log(&BROKEN.replace(from, to))
                .unwrap()
                .verdict()
                .unwrap_err()
                .message
        };
        let invalid = broken("\"volume\"", "\"invalid\"");
        assert!(invalid.contains("superficie rota"), "{invalid}");
        let error = broken("\"volume\"", "\"error\"");
        assert!(error.contains("no devolvió ningún sólido"), "{error}");
        let undone = broken("\"volume\"", "\"undone\"");
        assert!(undone.contains("sin hacerla"), "{undone}");
        let fuse = broken("\"cut\"", "\"fuse\"");
        assert!(fuse.starts_with("La unión de la línea 10"), "{fuse}");
        let unknown = broken(
            "\"gato_defectuoso.py\", \"line\": 10",
            "null, \"line\": null",
        );
        assert!(unknown.starts_with("Un corte del script"), "{unknown}");
    }

    #[test]
    fn a_part_nobody_watched_is_never_accepted() {
        let watched = log(ARMED).unwrap();
        watched.verdict().unwrap();
        watched.require(PartBuilder::Worker).unwrap();
        watched.require(PartBuilder::Script).unwrap();

        let silent = log("").unwrap();
        silent.verdict().unwrap();
        for builder in [PartBuilder::Worker, PartBuilder::Script] {
            let err = silent.require(builder).unwrap_err();
            assert_eq!(err.code, ErrorCode::ValidationFailed);
        }

        let only_the_script = log("{\"event\": \"armed\", \"worker\": false}\n").unwrap();
        assert!(only_the_script.require(PartBuilder::Worker).is_err());

        let failed =
            "{\"event\": \"failed\", \"worker\": true, \"reason\": \"AttributeError: _bool_op\"}\n";
        let err = log(&format!("{ARMED}{failed}"))
            .unwrap()
            .verdict()
            .unwrap_err();
        assert!(err.message.contains("AttributeError: _bool_op"), "{err}");
        assert!(log("{\"event\": \"otra\"}\n").is_err(), "registro ilegible");
        assert!(log("{\"event\": \"arm").is_err(), "registro a medias");
    }

    #[test]
    fn goes_before_the_inherited_python_path() {
        let watch = Path::new("vigilancia ñ");
        let joined = |paths: &[&str]| env::join_paths(paths.iter().map(PathBuf::from)).unwrap();
        assert_eq!(python_path(watch, OsStr::new("")).unwrap(), "vigilancia ñ");
        assert_eq!(
            python_path(watch, &joined(&["una", "", "otra"])).unwrap(),
            joined(&["vigilancia ñ", "una", "otra"])
        );
    }
}

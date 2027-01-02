use crate::manifest::relative_name;
use crate::temp_dirs::{TrackedDir, for_each_abandoned, removed};
use crate::threemf::io_err;
use crate::validation::{owns_script, sha256_of};
use crate::{CoreError, ErrorCode, history, state, tr};
use std::collections::BTreeSet;
use std::fs::{self, File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};
use std::thread::sleep;
use std::time::{Duration, Instant, SystemTime};

pub(crate) const EXTRA_VIEWS: [&str; 3] = ["front", "right", "top"];
const LOCK_FILE: &str = ".cad2bambu.lock";
pub(crate) const MANIFEST_FILE: &str = "manifest.json";
const VALIDATION_FILE: &str = "validation.json";
const GCODE_SUFFIX: &str = ".gcode.3mf";
const ERROR_SHARING_VIOLATION: i32 = 32;
const LOCK_PATIENCE: Duration = Duration::from_millis(500);
/// Prefijo de la carpeta donde se prepara un trabajo antes de publicarlo.
pub(crate) const STAGE_PREFIX: &str = ".cad2bambu-";
/// Prefijo de las carpetas de trabajo fuera de la del trabajo.
pub(crate) const WORK_PREFIX: &str = "cad2bambu-";
/// Lo más largo que admiten los programas de Windows que leen y escriben los archivos del trabajo.
const MAX_PATH_CHARS: usize = 259;
/// Lo que añade la carpeta de preparación: `\\.cad2bambu-XXXXXX\\new\\`.
const STAGE_CHARS: usize = 23;
const MAX_NAME_CHARS: usize = 80;
const FORBIDDEN_CHARS: [char; 9] = ['<', '>', ':', '"', '/', '\\', '|', '?', '*'];
const RESERVED_STEMS: [&str; 6] = ["CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$"];

pub fn validate_job_name(name: &str) -> Result<(), CoreError> {
    validate_file_component("job_name", name)
}

pub(crate) fn validate_file_component(field: &str, value: &str) -> Result<(), CoreError> {
    let Some(problem) = component_problem(value) else {
        return Ok(());
    };
    Err(CoreError::new(
        ErrorCode::InvalidInput,
        tr!(
            es: "{field} inválido ({value:?}): {problem}.",
            en: "Invalid {field} ({value:?}): {problem}.",
        ),
        tr!(
            es: "Usa un nombre simple, por ejemplo 'caja_tornillos': letras, números, espacios, guiones o puntos.",
            en: "Use a simple name, for example 'screw_box': letters, numbers, spaces, hyphens or periods.",
        ),
    ))
}

fn component_problem(value: &str) -> Option<String> {
    if value.trim().is_empty() {
        return Some(tr!(es: "no puede estar vacío", en: "it cannot be empty"));
    }
    if value.chars().count() > MAX_NAME_CHARS {
        return Some(tr!(
            es: "supera los {MAX_NAME_CHARS} caracteres",
            en: "it is longer than {MAX_NAME_CHARS} characters",
        ));
    }
    if value.contains("..") {
        return Some(tr!(es: "no puede contener '..'", en: "it cannot contain '..'"));
    }
    if let Some(bad) = value
        .chars()
        .find(|c| FORBIDDEN_CHARS.contains(c) || c.is_control())
    {
        return Some(tr!(
            es: "contiene el carácter no permitido {bad:?}",
            en: "it contains the character {bad:?}, which is not allowed",
        ));
    }
    if value != value.trim() || value.ends_with('.') {
        return Some(tr!(
            es: "no puede empezar ni terminar con espacio, ni terminar con punto",
            en: "it cannot start or end with a space, or end with a period",
        ));
    }
    if value.starts_with('-') {
        return Some(tr!(
            es: "no puede empezar con '-' porque Bambu Studio lo leería como opción",
            en: "it cannot start with '-' because Bambu Studio would read it as an option",
        ));
    }
    is_reserved_on_windows(value).then(
        || tr!(es: "es un nombre reservado de Windows", en: "it is a name reserved by Windows"),
    )
}

fn is_reserved_on_windows(value: &str) -> bool {
    let stem = value
        .split('.')
        .next()
        .unwrap_or(value)
        .trim_end()
        .to_uppercase();
    if RESERVED_STEMS.contains(&stem.as_str()) {
        return true;
    }
    ["COM", "LPT"].iter().any(|port| {
        stem.strip_prefix(port).is_some_and(|rest| {
            let mut chars = rest.chars();
            matches!(
                (chars.next(), chars.next()),
                (Some('0'..='9' | '¹' | '²' | '³'), None)
            )
        })
    })
}

#[derive(Debug, Clone)]
pub(crate) struct JobLayout {
    pub dir: PathBuf,
    pub job_name: String,
    pub cad_3mf: PathBuf,
    pub project_3mf: PathBuf,
    pub gcode_3mf: PathBuf,
    pub preview_png: PathBuf,
    pub manifest_json: PathBuf,
    pub validation_json: PathBuf,
    pub script_py: PathBuf,
}

impl JobLayout {
    pub fn new(output_dir: &Path, job_name: &str) -> Result<Self, CoreError> {
        validate_job_name(job_name)?;
        let dir = absolute(output_dir)?.join(job_name);
        let length = dir.to_string_lossy().encode_utf16().count();
        let longest_file = [MANIFEST_FILE, VALIDATION_FILE]
            .into_iter()
            .map(str::len)
            .chain([job_name.encode_utf16().count() + GCODE_SUFFIX.len()])
            .max()
            .unwrap_or_default();
        let max = MAX_PATH_CHARS - STAGE_CHARS - longest_file;
        if length > max {
            return Err(CoreError::new(
                ErrorCode::InvalidInput,
                tr!(
                    es: "La ruta de la carpeta del trabajo es demasiado larga: tiene {length} caracteres y el máximo con este nombre es {max}: {}",
                    en: "The path of the job folder is too long: it has {length} characters and the maximum with this name is {max}: {}",
                    dir.display(),
                ),
                tr!(
                    es: "Elige una carpeta de salida menos profunda o un nombre más corto.",
                    en: "Choose an output folder that is less deep or a shorter name.",
                ),
            ));
        }
        let file = |suffix: &str| dir.join(format!("{job_name}{suffix}"));
        Ok(Self {
            cad_3mf: file(".cad.3mf"),
            project_3mf: file(".3mf"),
            gcode_3mf: file(GCODE_SUFFIX),
            preview_png: file(".png"),
            manifest_json: dir.join(MANIFEST_FILE),
            validation_json: dir.join(VALIDATION_FILE),
            script_py: file(".py"),
            job_name: job_name.to_string(),
            dir,
        })
    }

    pub fn view_png(&self, view: &str) -> PathBuf {
        self.dir.join(format!("{}.{view}.png", self.job_name))
    }

    pub fn extra_views(&self) -> Vec<PathBuf> {
        EXTRA_VIEWS.iter().map(|v| self.view_png(v)).collect()
    }

    /// Lo que sale de un modelo, que deja de valer cuando hay otro.
    fn made_from_model(&self) -> Vec<PathBuf> {
        let mut files = vec![
            self.manifest_json.clone(),
            self.project_3mf.clone(),
            self.gcode_3mf.clone(),
            self.validation_json.clone(),
            self.preview_png.clone(),
        ];
        files.extend(self.extra_views());
        files
    }
}

/// Trabajo en curso sobre su carpeta: mientras existe, nadie más escribe en ella. Lo que produce se
/// prepara aparte y no llega a la carpeta hasta [`publish`](Self::publish).
#[derive(Debug)]
pub struct JobLease {
    layout: JobLayout,
    stage: Option<Stage>,
    lock: JobLock,
    created_dirs: Vec<PathBuf>,
}

impl JobLease {
    /// Falla enseguida si otro trabajo, de este proceso o de otro, usa la misma carpeta.
    pub fn open(output_dir: &Path, job_name: &str) -> Result<Self, CoreError> {
        let layout = JobLayout::new(output_dir, job_name)?;
        let created_dirs = layout
            .dir
            .ancestors()
            .take_while(|dir| !dir.exists())
            .map(Path::to_path_buf)
            .collect();
        fs::create_dir_all(&layout.dir).map_err(|e| {
            CoreError::new(
                ErrorCode::IoError,
                tr!(
                    es: "No se pudo crear la carpeta del trabajo {}: {e}",
                    en: "Could not create the job folder {}: {e}",
                    layout.dir.display(),
                ),
                tr!(
                    es: "Verifica los permisos de escritura en output_dir.",
                    en: "Check that you can write to output_dir.",
                ),
            )
        })?;
        let lock = JobLock::take(&layout.dir)?;
        clean_job_dir(&layout.dir, None)?;
        Ok(Self {
            layout,
            stage: None,
            lock,
            created_dirs,
        })
    }

    pub(crate) fn layout(&self) -> &JobLayout {
        &self.layout
    }

    /// Falla si la carpeta ya tiene una pieza lista para imprimir: construir otro modelo encima la
    /// borraría, también cuando el nuevo sale mal.
    pub fn require_undelivered(&self) -> Result<(), CoreError> {
        if !self.layout.manifest_json.is_file() {
            return Ok(());
        }
        Err(CoreError::new(
            ErrorCode::InvalidInput,
            tr!(
                es: "'{}' ya tiene una pieza lista para imprimir en {} y no se reemplaza.",
                en: "'{}' already has a part that is ready to print in {} and it is not replaced.",
                self.layout.job_name,
                self.layout.gcode_3mf.display(),
            ),
            tr!(
                es: "Para una corrección usa job_name '{}'. Para laminar el mismo modelo con otros ajustes usa convert_to_bambu_p2s con {}.",
                en: "For a correction use job_name '{}'. To slice the same model with other settings use convert_to_bambu_p2s with {}.",
                self.next_version(),
                self.layout.cad_3mf.display(),
            ),
        ))
    }

    /// Lo mismo para un `.3mf` que ya existe: el de la propia pieza sí se lamina otra vez, con otros ajustes.
    pub fn require_no_other_model(&self, source: &Path) -> Result<(), CoreError> {
        let own = &self.layout.cad_3mf;
        let is_own = is_same_file(source, own)
            || matches!((sha256_of(source), sha256_of(own)), (Ok(a), Ok(b)) if a == b);
        if is_own || !source.is_file() {
            return Ok(());
        }
        self.require_undelivered()
    }

    /// `caja` → `caja-v2` → `caja-v3`: el primero que no existe en la misma carpeta de salida.
    fn next_version(&self) -> String {
        let name = &self.layout.job_name;
        let (base, current) = name
            .rsplit_once("-v")
            .and_then(|(base, number)| Some((base, number.parse::<u32>().ok()?)))
            .filter(|(base, _)| !base.is_empty())
            .unwrap_or((name, 1));
        (current.saturating_add(1)..)
            .map(|number| format!("{base}-v{number}"))
            .find(|next| !self.layout.dir.with_file_name(next).exists())
            .unwrap_or_else(|| name.clone())
    }

    /// La carpeta de preparación. La primera vez la crea y limpia lo que dejaron los trabajos muertos.
    pub(crate) fn start(&mut self) -> Result<&mut Stage, CoreError> {
        let stage = match self.stage.take() {
            Some(stage) => stage,
            None => {
                for_each_abandoned(&state::dir()?, clean_abandoned);
                Stage::create(&self.layout)?
            }
        };
        Ok(self.stage.insert(stage))
    }

    /// Repite la limpieza cuando ya se detuvo lo que un trabajo muerto dejó en marcha: mientras seguía,
    /// Windows no dejaba borrar la carpeta que tenía abierta.
    pub(crate) fn clean_leftovers(&self) -> Result<(), CoreError> {
        let own = self.stage.as_ref().map(|stage| stage.dir.path());
        clean_job_dir(&self.layout.dir, own)?;
        for_each_abandoned(&state::dir()?, clean_abandoned);
        Ok(())
    }

    /// Dónde está ahora un archivo del trabajo: ya preparado, o el que había en la carpeta.
    pub(crate) fn current(&self, target: &Path) -> PathBuf {
        self.stage
            .as_ref()
            .and_then(|stage| stage.current(target))
            .unwrap_or_else(|| target.to_path_buf())
    }

    /// Guarda el código que llegó como texto, para ejecutarlo y entregarlo junto a la pieza. No pisa
    /// un script que cad2bambu no guardó.
    pub fn save_script(&mut self, code: &str) -> Result<PathBuf, CoreError> {
        let target = self.layout.script_py.clone();
        let is_other = fs::read(&target).is_ok_and(|existing| existing != code.as_bytes());
        if is_other && !owns_script(&self.layout) {
            return Err(CoreError::new(
                ErrorCode::InvalidInput,
                tr!(
                    es: "Ya existe un script distinto en {} y cad2bambu no lo guardó, así que no lo reemplaza.",
                    en: "There is already a different script at {} that cad2bambu did not save, so it does not replace it.",
                    target.display(),
                ),
                tr!(
                    es: "Usa ese archivo con script_path, elige otro job_name o mueve el archivo a otra carpeta.",
                    en: "Use that file with script_path, choose another job_name, or move the file to another folder.",
                ),
            ));
        }
        let script = self.start()?.run_dir().join(relative_name(&target));
        fs::write(&script, code).map_err(io_err)?;
        Ok(script)
    }

    /// Entrega lo preparado de una vez: o queda todo lo nuevo o sigue todo lo anterior.
    pub async fn publish(&mut self) -> Result<(), CoreError> {
        // Quien cancela suelta este futuro en un punto de espera. Este es el último: desde aquí la
        // entrega ya no se interrumpe.
        tokio::task::yield_now().await;
        let Some(stage) = self.stage.take() else {
            return Ok(());
        };
        // El manifiesto es lo último que prepara una conversión: sin él no hay pieza que anotar.
        let converted = stage.staged(&self.layout.manifest_json).is_file();
        stage.publish()?;
        if converted {
            history::record_delivered(&self.layout.dir);
        }
        Ok(())
    }
}

/// `None` si `cancelled` llegó antes que el final de `work`, que para entonces ya está detenido y
/// limpio.
pub async fn unless_cancelled<T>(
    cancelled: impl Future<Output = ()>,
    work: impl Future<Output = T>,
) -> Option<T> {
    tokio::select! {
        biased;
        () = cancelled => None,
        done = work => Some(done),
    }
}

impl Drop for JobLease {
    fn drop(&mut self) {
        self.stage.take();
        self.lock.release();
        // Un trabajo que no entregó nada no deja ni la carpeta; una con algo dentro no se borra.
        let _ = self.created_dirs.iter().try_for_each(fs::remove_dir);
    }
}

/// Carpeta de preparación de un trabajo.
#[derive(Debug)]
pub(crate) struct Stage {
    dir: TrackedDir,
    job_dir: PathBuf,
    /// Archivos de la carpeta del trabajo que dejan de valer con lo nuevo.
    retired: BTreeSet<PathBuf>,
}

/// Donde se ejecuta el script.
const RUN_DIR: &str = "run";
/// Lo que se va a entregar, con el nombre que tendrá en la carpeta del trabajo.
const NEW_DIR: &str = "new";
/// Lo anterior, mientras se aparta y ya apartado entero.
const SAVING_DIR: &str = "saving";
const OLD_DIR: &str = "old";
/// Los nombres de todo lo que había en `new` al empezar la entrega.
const DELIVERY_FILE: &str = "delivery.json";

impl Stage {
    fn create(layout: &JobLayout) -> Result<Self, CoreError> {
        let dir = TrackedDir::create(STAGE_PREFIX, &layout.dir)?;
        for name in [RUN_DIR, NEW_DIR] {
            fs::create_dir(dir.path().join(name)).map_err(io_err)?;
        }
        Ok(Self {
            dir,
            job_dir: layout.dir.clone(),
            retired: BTreeSet::new(),
        })
    }

    pub fn run_dir(&self) -> PathBuf {
        self.dir.path().join(RUN_DIR)
    }

    /// La hora del disco, que puede ir unos milisegundos por detrás del reloj.
    pub fn time_mark(&self) -> Result<SystemTime, CoreError> {
        let mark = self.dir.path().join("start");
        File::create(&mark).map_err(io_err)?;
        fs::metadata(mark)
            .and_then(|mark| mark.modified())
            .map_err(io_err)
    }

    /// Dónde preparar el archivo que se entregará como `target`.
    pub fn staged(&self, target: &Path) -> PathBuf {
        self.dir
            .path()
            .join(NEW_DIR)
            .join(target.strip_prefix(&self.job_dir).unwrap_or(target))
    }

    /// Dónde está ahora lo que quedará como `target` al entregar, si va a quedar algo.
    pub fn current(&self, target: &Path) -> Option<PathBuf> {
        let staged = self.staged(target);
        if staged.is_file() {
            return Some(staged);
        }
        (!self.retired.contains(target) && target.is_file()).then(|| target.to_path_buf())
    }

    /// El modelo nuevo, que sale de `source`, deja sin valor lo que salió del anterior, también el
    /// script que guardó cad2bambu.
    pub fn retire_previous_model(&mut self, layout: &JobLayout, source: &Path) {
        self.retired.extend(layout.made_from_model());
        if owns_script(layout) && !is_same_file(source, &layout.script_py) {
            self.retired.insert(layout.script_py.clone());
        }
    }

    /// Entrega también lo que el script escribió por su cuenta, menos lo que usa un nombre del
    /// trabajo.
    pub fn adopt_run_files(&self, layout: &JobLayout) -> Result<(), CoreError> {
        let mut reserved = layout.made_from_model();
        reserved.push(layout.cad_3mf.clone());
        let reserved: Vec<String> = reserved
            .iter()
            .map(|path| relative_name(path).to_lowercase())
            .collect();
        let run = self.run_dir();
        for file in files_in(&run).map_err(io_err)? {
            let name = file.to_string_lossy().to_lowercase();
            if reserved.contains(&name) || name.contains("__pycache__") {
                continue;
            }
            let staged = self.staged(&self.job_dir.join(&file));
            move_file(&run.join(&file), &staged).map_err(io_err)?;
        }
        Ok(())
    }

    fn publish(self) -> Result<(), CoreError> {
        let root = self.dir.path().to_path_buf();
        let Err((target, e)) = self.swap(&root) else {
            return Ok(());
        };
        let restored = undo_delivery(&root, &self.job_dir);
        let mut error = CoreError::new(
            ErrorCode::IoError,
            tr!(
                es: "No se pudo guardar {}: {e}",
                en: "Could not save {}: {e}",
                target.display(),
            ),
            tr!(
                es: "Cierra la aplicación que tenga abierto el archivo y repite. La versión anterior sigue completa.",
                en: "Close the application that has the file open and try again. The previous version is still complete.",
            ),
        );
        if restored.is_err() {
            error.remedy = tr!(
                es: "Cierra la aplicación que tenga abierto el archivo y repite: al empezar se repone la versión anterior, guardada en {}.",
                en: "Close the application that has the file open and try again: the previous version, kept in {}, is put back at the start.",
                root.display(),
            );
            self.dir.abandon();
        }
        Err(error)
    }

    /// Aparta lo anterior y pone lo nuevo. El manifiesto sale el primero y entra el último: mientras
    /// falta, la carpeta está incompleta.
    fn swap(&self, root: &Path) -> Result<(), (PathBuf, io::Error)> {
        let at_root = |e: io::Error| (self.job_dir.clone(), e);
        let mut new = files_in(&root.join(NEW_DIR)).map_err(at_root)?;
        new.sort_by_key(|file| file == Path::new(MANIFEST_FILE));
        let names = serde_json::to_vec(&new).map_err(|e| at_root(e.into()))?;
        fs::write(root.join(DELIVERY_FILE), names).map_err(at_root)?;

        let mut leaving: BTreeSet<PathBuf> = self.retired.clone();
        leaving.extend(new.iter().map(|file| self.job_dir.join(file)));
        let mut leaving: Vec<PathBuf> = leaving.into_iter().filter(|file| file.is_file()).collect();
        leaving.sort_by_key(|file| relative_name(file) != MANIFEST_FILE);

        let saving = root.join(SAVING_DIR);
        fs::create_dir(&saving).map_err(at_root)?;
        for file in leaving {
            let name = file.strip_prefix(&self.job_dir).unwrap_or(&file);
            move_file(&file, &saving.join(name)).map_err(|e| (file.clone(), e))?;
        }
        move_file(&saving, &root.join(OLD_DIR)).map_err(at_root)?;
        for file in new {
            let target = self.job_dir.join(&file);
            move_file(&root.join(NEW_DIR).join(&file), &target).map_err(|e| (target, e))?;
        }
        fs::remove_file(root.join(DELIVERY_FILE)).map_err(at_root)
    }
}

/// Vuelve a dejar la carpeta como estaba antes de una entrega que no terminó. No hace nada si no la
/// hubo o si terminó.
fn undo_delivery(stage: &Path, job_dir: &Path) -> io::Result<()> {
    let delivery = stage.join(DELIVERY_FILE);
    let Ok(names) = fs::read(&delivery) else {
        return Ok(());
    };
    let new: Vec<PathBuf> = serde_json::from_slice(&names).unwrap_or_default();
    let old = stage.join(OLD_DIR);
    if old.is_dir() {
        for file in new {
            let staged = stage.join(NEW_DIR).join(&file);
            if !staged.exists() && job_dir.join(&file).is_file() {
                move_file(&job_dir.join(&file), &staged)?;
            }
        }
    }
    for saved in [old, stage.join(SAVING_DIR)] {
        if saved.is_dir() {
            for file in files_in(&saved)? {
                move_file(&saved.join(&file), &job_dir.join(&file))?;
            }
        }
    }
    fs::remove_file(delivery)
}

/// Los archivos de una carpeta y de las que tenga dentro, relativos a ella.
fn files_in(dir: &Path) -> io::Result<Vec<PathBuf>> {
    let mut files = Vec::new();
    let mut pending = vec![PathBuf::new()];
    while let Some(folder) = pending.pop() {
        for entry in fs::read_dir(dir.join(&folder))? {
            let entry = entry?;
            let kind = entry.file_type()?;
            let name = folder.join(entry.file_name());
            if kind.is_dir() {
                pending.push(name);
            } else if kind.is_file() {
                files.push(name);
            }
        }
    }
    Ok(files)
}

fn move_file(from: &Path, to: &Path) -> io::Result<()> {
    if let Some(parent) = to.parent() {
        fs::create_dir_all(parent)?;
    }
    patiently(|| fs::rename(from, to))
}

/// El antivirus y el buscador de Windows abren un momento los archivos recién escritos.
fn patiently(mut action: impl FnMut() -> io::Result<()>) -> io::Result<()> {
    let started = Instant::now();
    loop {
        match action() {
            Err(e) if is_held(&e) && started.elapsed() < Duration::from_secs(1) => {
                sleep(Duration::from_millis(50));
            }
            result => return result,
        }
    }
}

fn is_held(e: &io::Error) -> bool {
    e.kind() == io::ErrorKind::PermissionDenied
        || (cfg!(windows) && e.raw_os_error() == Some(ERROR_SHARING_VIOLATION))
}

/// Limpia lo que dejó en esta carpeta un trabajo que murió. Quien llama tiene su candado, así que
/// el único que puede seguir vivo es el suyo, `own`.
fn clean_job_dir(job_dir: &Path, own: Option<&Path>) -> Result<(), CoreError> {
    let own = own.map(relative_name);
    for entry in fs::read_dir(job_dir).map_err(io_err)?.flatten() {
        let stage = entry.path();
        let name = relative_name(&stage);
        if !name.starts_with(STAGE_PREFIX) || Some(&name) == own.as_ref() || !stage.is_dir() {
            continue;
        }
        undo_delivery(&stage, job_dir).map_err(|e| {
            CoreError::new(
                ErrorCode::IoError,
                tr!(
                    es: "No se pudo reponer la versión anterior de {}, que quedó en {}: {e}",
                    en: "Could not put back the previous version of {}, which is in {}: {e}",
                    job_dir.display(),
                    stage.display(),
                ),
                tr!(
                    es: "Cierra las aplicaciones que tengan abiertos esos archivos y repite.",
                    en: "Close the applications that have those files open and try again.",
                ),
            )
        })?;
        removed(&stage);
    }
    Ok(())
}

/// Si la carpeta de un proceso muerto ya no necesita más limpieza.
pub(crate) fn clean_abandoned(dir: &Path) -> bool {
    let name = relative_name(dir);
    if name.starts_with(WORK_PREFIX) {
        return removed(dir);
    }
    if !name.starts_with(STAGE_PREFIX) {
        return false;
    }
    let Some(job_dir) = dir.parent().filter(|_| dir.is_dir()) else {
        return true;
    };
    JobLock::take(job_dir).is_ok_and(|_lock| clean_job_dir(job_dir, None).is_ok() && !dir.exists())
}

/// Candado de una carpeta de trabajo. Windows lo suelta y borra su archivo aunque el proceso muera.
#[derive(Debug)]
struct JobLock {
    file: Option<File>,
    #[cfg(not(windows))]
    path: PathBuf,
}

impl JobLock {
    fn take(job_dir: &Path) -> Result<Self, CoreError> {
        let path = job_dir.join(LOCK_FILE);
        let started = Instant::now();
        loop {
            let refused = match open_exclusive(&path) {
                Ok(Some(file)) => {
                    return Ok(Self {
                        file: Some(file),
                        #[cfg(not(windows))]
                        path,
                    });
                }
                Ok(None) => CoreError::new(
                    ErrorCode::Busy,
                    tr!(
                        es: "Ya hay otro trabajo en curso en {}.",
                        en: "Another job is already running in {}.",
                        job_dir.display(),
                    ),
                    tr!(
                        es: "Espera a que termine o usa otro nombre de trabajo.",
                        en: "Wait for it to finish or use another job name.",
                    ),
                ),
                Err(e) => {
                    let error = CoreError::new(
                        ErrorCode::IoError,
                        tr!(
                            es: "No se puede escribir en {}: {e}",
                            en: "Cannot write to {}: {e}",
                            job_dir.display(),
                        ),
                        tr!(
                            es: "Verifica los permisos de escritura en output_dir.",
                            en: "Check that you can write to output_dir.",
                        ),
                    );
                    if e.kind() != io::ErrorKind::PermissionDenied {
                        return Err(error);
                    }
                    error
                }
            };
            // Quien limpia restos ajenos también toma el candado un momento, y Windows niega el acceso
            // por un instante al que se acaba de soltar.
            if started.elapsed() > LOCK_PATIENCE {
                return Err(refused);
            }
            sleep(Duration::from_millis(20));
        }
    }

    fn release(&mut self) {
        #[cfg(not(windows))]
        if self.file.is_some() {
            let _ = fs::remove_file(&self.path);
        }
        self.file = None;
    }
}

impl Drop for JobLock {
    fn drop(&mut self) {
        self.release();
    }
}

/// `None` si lo tiene otro.
#[cfg(windows)]
fn open_exclusive(path: &Path) -> io::Result<Option<File>> {
    use std::os::windows::fs::OpenOptionsExt;
    const FILE_FLAG_DELETE_ON_CLOSE: u32 = 0x0400_0000;
    let opened = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .share_mode(0)
        .custom_flags(FILE_FLAG_DELETE_ON_CLOSE)
        .open(path);
    match opened {
        Ok(file) => Ok(Some(file)),
        Err(e) if e.raw_os_error() == Some(ERROR_SHARING_VIOLATION) => Ok(None),
        Err(e) => Err(e),
    }
}

#[cfg(not(windows))]
fn open_exclusive(path: &Path) -> io::Result<Option<File>> {
    let file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)?;
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(fs::TryLockError::WouldBlock) => Ok(None),
        Err(fs::TryLockError::Error(e)) => Err(e),
    }
}

pub(crate) fn is_same_file(a: &Path, b: &Path) -> bool {
    matches!((a.canonicalize(), b.canonicalize()), (Ok(a), Ok(b)) if a == b)
}

/// Los procesos hijos corren con otra carpeta de trabajo: una ruta relativa les apuntaría a otro sitio.
pub(crate) fn absolute(path: &Path) -> Result<PathBuf, CoreError> {
    std::path::absolute(path).map_err(|e| {
        CoreError::new(
            ErrorCode::InvalidInput,
            tr!(es: "Ruta inválida '{}': {e}", en: "Invalid path '{}': {e}", path.display()),
            tr!(
                es: "Indica una ruta completa y no vacía.",
                en: "Give a full path that is not empty.",
            ),
        )
    })
}

pub(crate) fn remove_if_present(path: &Path) -> Result<(), CoreError> {
    match fs::remove_file(path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(CoreError::new(
            ErrorCode::IoError,
            tr!(
                es: "No se pudo reemplazar {}: {e}",
                en: "Could not replace {}: {e}",
                path.display(),
            ),
            tr!(
                es: "Cierra el programa que tenga abierto el archivo y repite.",
                en: "Close the program that has the file open and try again.",
            ),
        )),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lang::{Language, use_in_this_thread};
    use crate::threemf::write_atomic;
    use tempfile::TempDir;

    #[test]
    fn accepts_plain_names_and_rejects_unsafe_ones() {
        for good in [
            "caja",
            "Caja tornillos_2",
            "pieza.v1",
            "piñón-3",
            "COM10",
            "console",
        ] {
            assert!(validate_job_name(good).is_ok(), "{good} debe aceptarse");
        }
        for bad in [
            "", "   ", "..", "a..b", "../x", "a/b", "a\\b", "C:x", "a*b", "a?", "a\"b", "a|b",
            "a<b", "a\nb", " a", "a ", "a.", "-a", "CON", "nul", "aux.txt", "COM1", "lpt9.3mf",
            "COM¹", "conin$",
        ] {
            let err = validate_job_name(bad).expect_err(bad);
            assert_eq!(err.code, ErrorCode::InvalidInput, "{bad}");
        }
        assert!(validate_job_name(&"a".repeat(MAX_NAME_CHARS + 1)).is_err());
    }

    #[test]
    fn a_correction_takes_the_next_name_that_is_free() {
        let tmp = TempDir::new().unwrap();
        fs::create_dir(tmp.path().join("tapa-v2")).unwrap();
        for (name, next) in [
            ("caja", "caja-v2"),
            ("caja-v2", "caja-v3"),
            ("caja-vieja", "caja-vieja-v2"),
            ("tapa", "tapa-v3"),
        ] {
            let job = JobLease::open(tmp.path(), name).unwrap();
            assert_eq!(job.next_version(), next, "{name}");
        }
    }

    #[test]
    fn a_finished_part_is_only_sliced_again_from_its_own_model() {
        let tmp = TempDir::new().unwrap();
        let [other, copy, missing] =
            ["otro.3mf", "copia.3mf", "falta.3mf"].map(|name| tmp.path().join(name));
        fs::write(&other, "otro").unwrap();
        fs::write(&copy, "modelo").unwrap();
        let job = JobLease::open(tmp.path(), "caja").unwrap();
        let own = job.layout().cad_3mf.clone();
        fs::write(&own, "modelo").unwrap();
        job.require_no_other_model(&other).unwrap();

        fs::write(&job.layout().manifest_json, "{}").unwrap();
        for source in [&own, &copy, &missing] {
            job.require_no_other_model(source).unwrap();
        }
        let error = job.require_no_other_model(&other).unwrap_err();
        assert!(error.to_string().contains("caja-v2"), "{error}");
    }

    #[test]
    fn a_folder_too_deep_for_the_tools_is_refused_with_its_length() {
        let _language = use_in_this_thread(Language::Es);
        let tmp = TempDir::new().unwrap();
        let mut out = tmp.path().to_path_buf();
        while out.as_os_str().len() < 150 {
            out.push("n".repeat(20));
        }
        // La ruta más larga del trabajo repite el nombre: en la carpeta y en el laminado.
        let rest = out.as_os_str().len() + 1 + STAGE_CHARS + GCODE_SUFFIX.len();
        let free = (MAX_PATH_CHARS - rest) / 2;
        assert!(free > VALIDATION_FILE.len(), "{free}");
        // Donde corre el script del trabajo más profundo todavía arranca un programa.
        let mut longest = JobLease::open(&out, &"p".repeat(free)).unwrap();
        let gcode = longest.layout().gcode_3mf.clone();
        let stage = longest.start().unwrap();
        let _run = stage.run_dir();
        // `tempfile` escribe con las funciones de Windows que no admiten rutas más largas.
        write_atomic(&stage.staged(&gcode), |_| Ok(())).unwrap();
        #[cfg(windows)]
        assert!(
            std::process::Command::new("cmd")
                .args(["/c", "exit 0"])
                .current_dir(&_run)
                .status()
                .unwrap()
                .success()
        );

        let err = JobLease::open(&out, &"p".repeat(free + 1)).unwrap_err();
        assert_eq!(err.code, ErrorCode::InvalidInput);
        assert!(err.message.contains("demasiado larga"), "{err}");
        assert!(
            err.message
                .contains(&(out.as_os_str().len() + free + 2).to_string()),
            "{err}"
        );
        assert!(!out.join("p".repeat(free + 1)).exists());

        // Con un nombre corto, el archivo más largo es el registro de la revisión.
        let name = "p";
        let mut deep = tmp.path().to_path_buf();
        let max = MAX_PATH_CHARS - STAGE_CHARS - VALIDATION_FILE.len();
        while max - deep.as_os_str().len() > 60 {
            deep.push("n".repeat(20));
        }
        let left = max - deep.as_os_str().len() - 1 - name.len() - 1;
        let mut lease = JobLease::open(&deep.join("m".repeat(left)), name).unwrap();
        let record = lease.layout().validation_json.clone();
        write_atomic(&lease.start().unwrap().staged(&record), |_| Ok(())).unwrap();
        assert!(JobLease::open(&deep.join("m".repeat(left + 1)), name).is_err());
    }

    #[test]
    fn layout_never_leaves_output_dir_and_keeps_source_apart_from_project() {
        let tmp = TempDir::new().unwrap();
        assert!(JobLease::open(tmp.path(), "../fuera").is_err());
        assert_eq!(fs::read_dir(tmp.path()).unwrap().count(), 0);

        let layout = JobLayout::new(tmp.path(), "caja").unwrap();
        assert_eq!(layout.dir, tmp.path().join("caja"));
        assert_ne!(layout.cad_3mf, layout.project_3mf);
        assert_eq!(layout.view_png("top"), layout.dir.join("caja.top.png"));
    }

    /// Los archivos de una carpeta con su contenido, menos el candado del trabajo en curso.
    fn contents(dir: &Path) -> Vec<(String, String)> {
        let mut found: Vec<_> = files_in(dir)
            .unwrap()
            .into_iter()
            .filter(|file| file != Path::new(LOCK_FILE))
            .map(|file| {
                let text = fs::read_to_string(dir.join(&file)).unwrap();
                (file.to_string_lossy().replace('\\', "/"), text)
            })
            .collect();
        found.sort();
        found
    }

    fn pairs(files: &[(&str, &str)]) -> Vec<(String, String)> {
        files
            .iter()
            .map(|(name, text)| (name.to_string(), text.to_string()))
            .collect()
    }

    const PREVIOUS: [(&str, &str); 6] = [
        ("caja.3mf", "proyecto 1"),
        ("caja.cad.3mf", "modelo 1"),
        ("caja.gcode.3mf", "laminado 1"),
        ("caja.png", "vista 1"),
        ("manifest.json", "manifiesto 1"),
        ("notas.txt", "de la persona"),
    ];

    /// Una carpeta con una entrega anterior y un modelo nuevo ya preparado.
    fn with_a_new_model(out: &Path) -> JobLease {
        let dir = out.join("caja");
        fs::create_dir_all(&dir).unwrap();
        for (name, text) in PREVIOUS {
            fs::write(dir.join(name), text).unwrap();
        }
        let mut job = JobLease::open(out, "caja").unwrap();
        let layout = job.layout().clone();
        let stage = job.start().unwrap();
        fs::write(stage.staged(&layout.cad_3mf), "modelo 2").unwrap();
        fs::write(stage.staged(&layout.preview_png), "vista 2").unwrap();
        stage.retire_previous_model(&layout, Path::new("otro.py"));
        job
    }

    #[test]
    fn a_second_job_on_the_same_folder_is_refused_at_once() {
        let _language = use_in_this_thread(Language::Es);
        let tmp = TempDir::new().unwrap();
        let first = JobLease::open(tmp.path(), "caja").unwrap();
        let started = Instant::now();
        let err = JobLease::open(tmp.path(), "caja").unwrap_err();
        assert!(started.elapsed() < Duration::from_secs(2));
        assert_eq!(err.code, ErrorCode::Busy);
        assert!(err.message.contains("otro trabajo en curso"), "{err}");
        // Windows no distingue mayúsculas: es la misma carpeta.
        #[cfg(windows)]
        assert!(JobLease::open(tmp.path(), "CAJA").is_err());

        let mut other = JobLease::open(tmp.path(), "tapa").unwrap();
        other.start().unwrap();
        drop((first, other));
        let left = fs::read_dir(tmp.path()).unwrap().count();
        assert_eq!(left, 0, "no entregaron nada");
        JobLease::open(tmp.path(), "caja").unwrap();
    }

    #[tokio::test]
    async fn a_new_model_replaces_everything_made_from_the_previous_one() {
        let tmp = TempDir::new().unwrap();
        let mut job = with_a_new_model(tmp.path());
        let dir = tmp.path().join("caja");
        assert_eq!(fs::read(dir.join("caja.cad.3mf")).unwrap(), b"modelo 1");
        assert_eq!(
            fs::read(job.current(&dir.join("caja.cad.3mf"))).unwrap(),
            b"modelo 2"
        );
        job.publish().await.unwrap();
        let expected = pairs(&[
            ("caja.cad.3mf", "modelo 2"),
            ("caja.png", "vista 2"),
            ("notas.txt", "de la persona"),
        ]);
        assert_eq!(contents(&dir), expected);
        drop(job);
        assert_eq!(contents(&dir), expected);
        assert!(!dir.join(LOCK_FILE).exists());
    }

    #[tokio::test]
    async fn a_job_that_is_dropped_leaves_the_previous_delivery_whole() {
        let tmp = TempDir::new().unwrap();
        let dir = tmp.path().join("caja");
        drop(with_a_new_model(tmp.path()));
        assert_eq!(contents(&dir), pairs(&PREVIOUS));

        // Se cancela cuando ya iba a entregar.
        let mut job = with_a_new_model(tmp.path());
        tokio::select! {
            biased;
            _ = job.publish() => panic!("entregó sin dar ocasión de cancelar"),
            () = std::future::ready(()) => {}
        }
        drop(job);
        assert_eq!(contents(&dir), pairs(&PREVIOUS));
        assert_eq!(fs::read_dir(&dir).unwrap().count(), PREVIOUS.len());
    }

    #[tokio::test]
    async fn a_delivery_that_fails_halfway_puts_the_previous_one_back() {
        let _language = use_in_this_thread(Language::Es);
        let tmp = TempDir::new().unwrap();
        let dir = tmp.path().join("caja");

        // Al poner lo nuevo: el sitio de una vista lo ocupa una carpeta.
        let mut job = with_a_new_model(tmp.path());
        let blocked = dir.join("caja.top.png");
        fs::create_dir_all(blocked.join("x")).unwrap();
        let view = job.start().unwrap().staged(&blocked);
        fs::write(view, "vista 2").unwrap();
        let err = job.publish().await.unwrap_err();
        assert_eq!(err.code, ErrorCode::IoError);
        assert!(err.message.contains("caja.top.png"), "{err}");
        assert!(err.remedy.contains("sigue completa"), "{err}");
        drop(job);
        fs::remove_dir_all(blocked).unwrap();
        assert_eq!(contents(&dir), pairs(&PREVIOUS));

        // Al apartar lo anterior: otro programa tiene abierto el laminado.
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            let mut job = with_a_new_model(tmp.path());
            let open = OpenOptions::new()
                .read(true)
                .share_mode(1)
                .open(dir.join("caja.gcode.3mf"))
                .unwrap();
            let err = job.publish().await.unwrap_err();
            assert!(err.message.contains("caja.gcode.3mf"), "{err}");
            drop((job, open));
            assert_eq!(contents(&dir), pairs(&PREVIOUS));
        }
    }

    #[test]
    fn a_delivery_cut_by_a_dead_process_is_undone_by_the_next_job() {
        let previous_model = ("caja.cad.3mf", "modelo 1");
        let delivery = r#"["caja.cad.3mf", "caja.stl", "manifest.json"]"#;
        // Las tres paradas posibles: apartando lo anterior, poniendo lo nuevo y ya terminada.
        let cases = [
            (
                vec![
                    ("saving/manifest.json", "manifiesto 1"),
                    ("new/caja.cad.3mf", "modelo 2"),
                    ("new/caja.stl", "malla 2"),
                    ("new/manifest.json", "manifiesto 2"),
                    ("delivery.json", delivery),
                ],
                vec![previous_model],
                pairs(&[previous_model, ("manifest.json", "manifiesto 1")]),
            ),
            (
                vec![
                    ("old/manifest.json", "manifiesto 1"),
                    ("old/caja.cad.3mf", "modelo 1"),
                    ("new/manifest.json", "manifiesto 2"),
                    ("delivery.json", delivery),
                ],
                vec![("caja.cad.3mf", "modelo 2"), ("caja.stl", "malla 2")],
                pairs(&[previous_model, ("manifest.json", "manifiesto 1")]),
            ),
            (
                vec![("old/caja.cad.3mf", "modelo 1")],
                vec![("caja.cad.3mf", "modelo 2")],
                pairs(&[("caja.cad.3mf", "modelo 2")]),
            ),
        ];
        for (left_behind, delivered, expected) in cases {
            let tmp = TempDir::new().unwrap();
            let dir = tmp.path().join("caja");
            let stage = dir.join(".cad2bambu-muerto");
            for (name, text) in left_behind
                .iter()
                .map(|(name, text)| (stage.join(name), text))
                .chain(delivered.iter().map(|(name, text)| (dir.join(name), text)))
            {
                fs::create_dir_all(name.parent().unwrap()).unwrap();
                fs::write(name, text).unwrap();
            }
            let _job = JobLease::open(tmp.path(), "caja").unwrap();
            assert_eq!(contents(&dir), expected);
            assert!(!stage.exists());
        }
    }

    #[test]
    fn what_a_dead_job_left_is_removed_and_a_live_one_is_not_touched() {
        let tmp = TempDir::new().unwrap();
        let state = tmp.path().join("estado");
        let [dead_job, live_job] = ["muerto", "vivo"].map(|name| tmp.path().join(name));
        fs::create_dir_all(&dead_job).unwrap();
        let dead = TrackedDir::create_in(&state, STAGE_PREFIX, &dead_job).unwrap();
        let work = TrackedDir::create_in(&state, WORK_PREFIX, tmp.path()).unwrap();
        let foreign = TrackedDir::create_in(&state, "ajena-", tmp.path()).unwrap();
        let left_behind = [dead.path().to_path_buf(), work.path().to_path_buf()];
        let not_ours = foreign.path().to_path_buf();
        dead.abandon();
        work.abandon();
        foreign.abandon();
        let live = JobLease::open(tmp.path(), "vivo").unwrap();
        let running = TrackedDir::create_in(&state, STAGE_PREFIX, &live_job).unwrap();
        // Su ficha está suelta, pero otro trabajo tiene ahora la carpeta.
        let retaken = TrackedDir::create_in(&state, STAGE_PREFIX, &live_job).unwrap();
        let retaken_dir = retaken.path().to_path_buf();
        retaken.abandon();

        for_each_abandoned(&state, clean_abandoned);
        for dir in left_behind {
            assert!(!dir.exists(), "{}", dir.display());
        }
        assert!(running.path().is_dir());
        assert!(retaken_dir.is_dir());
        assert!(not_ours.is_dir());
        drop(live);
        for_each_abandoned(&state, clean_abandoned);
        assert!(!retaken_dir.exists());
    }

    #[tokio::test]
    async fn a_script_of_the_person_is_never_replaced() {
        let _language = use_in_this_thread(Language::Es);
        let tmp = TempDir::new().unwrap();
        let dir = tmp.path().join("caja");
        let script = dir.join("caja.py");
        // Guarda el script y su huella como lo hace una construcción.
        let build = async |code: &str| -> Result<(), CoreError> {
            let mut job = JobLease::open(tmp.path(), "caja")?;
            let layout = job.layout().clone();
            let saved = job.save_script(code)?;
            let sha256 = crate::validation::sha256_of(&saved).unwrap();
            let stage = job.start()?;
            let model = stage.staged(&layout.cad_3mf);
            fs::write(&model, code).unwrap();
            stage.retire_previous_model(&layout, &saved);
            crate::validation::ModelVerdict::new(&model, true, &[], Some(sha256))?
                .save(&stage.staged(&layout.validation_json))?;
            stage.adopt_run_files(&layout)?;
            job.publish().await
        };
        build("uno").await.unwrap();
        assert_eq!(fs::read(&script).unwrap(), b"uno");
        build("dos").await.unwrap();
        assert_eq!(fs::read(&script).unwrap(), b"dos");

        fs::write(&script, "dos, corregido a mano").unwrap();
        let err = build("tres").await.unwrap_err();
        assert_eq!(err.code, ErrorCode::InvalidInput);
        assert!(err.message.contains("caja.py"), "{err}");
        assert_eq!(fs::read(&script).unwrap(), b"dos, corregido a mano");
        assert_eq!(fs::read(dir.join("caja.cad.3mf")).unwrap(), b"dos");
    }
}

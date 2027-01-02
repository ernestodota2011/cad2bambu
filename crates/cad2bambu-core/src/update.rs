//! Versiones nuevas de cad2bambu: las busca en GitHub, descarga su instalador y lo abre. Lo que llega
//! de la red es un dato sin comprobar: de ahí solo salen un número de versión, un tamaño y una huella.
//! Quien controle esa cuenta puede cambiar los tres, así que el instalador solo se abre si además lleva
//! nuestra firma, hecha con una clave que nunca está en GitHub.

use crate::process::run;
use crate::threemf::{io_err, write_atomic};
use crate::validation::sha256_of;
use crate::{CoreError, ErrorCode, lang, tr};
use minisign_verify::{PublicKey, Signature};
use serde::{Deserialize, Serialize};
use std::fs::{self, File};
use std::io::{Read, Write};
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use std::{env, fmt};
use tokio::sync::{Mutex, Notify};

const LATEST: &str = "https://api.github.com/repos/ernestodota2011/cad2bambu/releases/latest";
const RELEASES: &str = "https://github.com/ernestodota2011/cad2bambu/releases";
/// La pareja de la clave privada con la que `cargo xtask installer` firma.
const PUBLIC_KEY: &str = include_str!("../../../installer/cad2bambu.pub");
const STATE_FILE: &str = "state.json";
/// El nombre que le da cad2bambu.iss.
const ASIDE: &str = "previous";
/// Así empieza todo lo que se descarga. Lo demás de la carpeta no se borra.
const DOWNLOAD_PREFIX: &str = "cad2bambu-setup";
const DAY_SECS: u64 = 24 * 60 * 60;
const MAX_ANSWER_BYTES: u64 = 4 * 1024 * 1024;
const MAX_SIGNATURE_BYTES: u64 = 4 * 1024;
const MAX_INSTALLER_BYTES: u64 = 1024 * 1024 * 1024;
/// La versión nueva se copia mientras la anterior sigue en el disco.
const INSTALL_ROOM_BYTES: u64 = 1024 * 1024 * 1024;
const SEARCH_LIMIT: Duration = Duration::from_secs(30);
/// Alcanza para una conexión lenta; una que no avanza se corta mucho antes.
const DOWNLOAD_LIMIT: Duration = Duration::from_secs(2 * 60 * 60);
const WATCH_INTERVAL: Duration = Duration::from_millis(100);
/// Un instalador que arrancó bien sigue abierto pasado este tiempo.
const START_CHECK: Duration = Duration::from_secs(1);
/// Lo que tarda en irse el instalador después de abrir la ventana.
const INSTALLER_LEAVES: Duration = Duration::from_secs(5);
const FILE_SHARE_READ: u32 = 1;
const ERROR_SHARING_VIOLATION: i32 = 32;

/// `/PANEL=1` es propio de cad2bambu.iss: hay una persona delante, así que el instalador le explica lo
/// que impide seguir y al terminar vuelve a abrir la ventana.
pub const INSTALLER_ARGS: [&str; 4] = ["/SILENT", "/NORESTART", "/NOCANCEL", "/PANEL=1"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Version([u32; 3]);

impl Version {
    fn parse(text: &str) -> Option<Self> {
        let parts: Option<Vec<u32>> = text.split('.').map(|part| part.parse().ok()).collect();
        let version = Self(parts?.try_into().ok()?);
        // `parse` también acepta «+1» y «01», que no son la forma publicada.
        (version.to_string() == text).then_some(version)
    }

    fn installer_name(self) -> String {
        format!("{DOWNLOAD_PREFIX}-{self}-x64.exe")
    }

    fn signature_name(self) -> String {
        format!("{}.minisig", self.installer_name())
    }

    fn url(self, releases: &str, file: &str) -> String {
        format!("{releases}/download/v{self}/{file}")
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self([major, minor, patch]) = self;
        write!(f, "{major}.{minor}.{patch}")
    }
}

impl TryFrom<String> for Version {
    type Error = String;

    fn try_from(text: String) -> Result<Self, String> {
        Self::parse(&text).ok_or(text)
    }
}

impl From<Version> for String {
    fn from(version: Version) -> Self {
        version.to_string()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Release {
    pub version: Version,
    /// Falta cuando la publicación no trae un instalador que se pueda comprobar.
    pub installer: Option<Installer>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Installer {
    size: u64,
    sha256: String,
}

impl Installer {
    fn matches(&self, file: &Path) -> bool {
        size_of(file) == self.size && sha256_of(file).is_ok_and(|found| found == self.sha256)
    }

    async fn matches_in_background(&self, file: &Path) -> bool {
        let (installer, file) = (self.clone(), file.to_path_buf());
        in_background(move || installer.matches(&file)).await
    }
}

/// Lo que se usa de la respuesta de GitHub.
#[derive(Deserialize)]
struct Published {
    tag_name: String,
    draft: bool,
    prerelease: bool,
    assets: Vec<Asset>,
}

#[derive(Deserialize)]
struct Asset {
    name: String,
    size: u64,
    digest: Option<String>,
    browser_download_url: String,
}

fn release_in(answer: &[u8]) -> Option<Release> {
    let published: Published = serde_json::from_slice(answer).ok()?;
    let version = Version::parse(published.tag_name.strip_prefix('v')?)?;
    if published.draft || published.prerelease {
        return None;
    }
    let is = |asset: &Asset, name: String| {
        asset.browser_download_url == version.url(RELEASES, &name) && asset.name == name
    };
    let mut assets = published.assets;
    let is_signed = assets
        .iter()
        .any(|asset| is(asset, version.signature_name()));
    assets.retain(|asset| is_signed && is(asset, version.installer_name()));
    let installer = assets.pop().and_then(verifiable);
    Some(Release { version, installer })
}

fn verifiable(asset: Asset) -> Option<Installer> {
    let sha256 = asset.digest?.strip_prefix("sha256:")?.to_ascii_lowercase();
    let is_sha256 = sha256.len() == 64 && sha256.bytes().all(|byte| byte.is_ascii_hexdigit());
    let is_sensible = (1..=MAX_INSTALLER_BYTES).contains(&asset.size);
    (is_sha256 && is_sensible).then_some(Installer {
        size: asset.size,
        sha256,
    })
}

/// Si `signature` es nuestra, de ese archivo y de esa versión: sin lo último, un instalador viejo y bien
/// firmado podría pasar por uno nuevo.
fn is_signed(key: &str, version: Version, signature: &str, file: &Path) -> bool {
    let check = || {
        let key = PublicKey::decode(key).ok()?;
        let signature = Signature::decode(signature).ok()?;
        if signature.trusted_comment() != version.installer_name() {
            return None;
        }
        let mut signed = key.verify_stream(&signature).ok()?;
        let mut file = File::open(file).ok()?;
        let mut piece = vec![0; 1024 * 1024];
        loop {
            match file.read(&mut piece).ok()? {
                0 => return signed.finalize().ok(),
                read => signed.update(&piece[..read]),
            }
        }
    };
    check().is_some()
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct State {
    searched_at_unix: u64,
    latest: Option<Release>,
    /// La versión cuyo instalador se abrió, hasta que la ventana cuenta cómo terminó.
    installing: Option<Version>,
}

/// De dónde se descarga. Las pruebas usan un servidor de esta PC.
struct Source {
    latest: String,
    releases: String,
    protocol: &'static str,
}

impl Default for Source {
    fn default() -> Self {
        Self {
            latest: LATEST.into(),
            releases: RELEASES.into(),
            protocol: "=https",
        }
    }
}

/// Cómo terminó una instalación.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Installed,
    NotInstalled,
    /// Se cortó a mitad: faltan programas y hay que instalar otra vez.
    Unfinished,
}

pub struct Updates {
    folder: PathBuf,
    programs: PathBuf,
    installed: Version,
    source: Source,
    key: String,
    searching: Mutex<()>,
    downloading: Mutex<()>,
}

/// Cancela una sola descarga, también si se pide antes de que empiece.
#[derive(Clone, Default)]
pub struct Cancel(Arc<Notify>);

impl Cancel {
    pub fn cancel(&self) {
        self.0.notify_one();
    }
}

impl Updates {
    /// `folder` es solo para esto: ahí se guardan las descargas y se borran las que ya no sirven.
    /// `programs` es donde está instalado cad2bambu.
    pub fn new(folder: PathBuf, programs: PathBuf) -> Self {
        Self {
            folder,
            programs,
            installed: Version::parse(env!("CARGO_PKG_VERSION")).expect("cargo fija X.Y.Z"),
            source: Source::default(),
            key: PUBLIC_KEY.into(),
            searching: Mutex::new(()),
            downloading: Mutex::new(()),
        }
    }

    /// La versión nueva, si la hay. Sin pedirlo la persona pregunta como mucho una vez al día, y entre
    /// medias o si falla contesta con lo último que supo. Con `manual` pregunta siempre. Una
    /// instalación a medias también cuenta como versión nueva.
    pub async fn search(&self, manual: bool) -> Result<Option<Release>, CoreError> {
        let _one_at_a_time = self.searching.lock().await;
        self.clean();
        let mut state = self.state();
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |since| since.as_secs());
        let last = state.searched_at_unix;
        let lost_installer = self.is_unfinished() && self.offered().is_err();
        // Una fecha futura es de un reloj que se corrigió después.
        if manual || lost_installer || last > now || now - last >= DAY_SECS {
            // Se anota antes de preguntar: un intento fallido también cuenta para el límite diario.
            state.searched_at_unix = now;
            self.save(&state)?;
            match self.ask().await {
                Some(latest) => {
                    state.latest = Some(latest);
                    self.save(&state)?;
                }
                None if manual => return Err(search_failed()),
                None => {}
            }
        }
        Ok(self.newer(state))
    }

    /// Descarga el instalador de la versión nueva, o aprovecha el que ya está completo. `false` si se
    /// canceló.
    pub async fn download(
        &self,
        cancel: &Cancel,
        free_bytes: impl FnOnce(&Path) -> Result<u64, String> + Send + 'static,
    ) -> Result<bool, CoreError> {
        let Ok(_only_one) = self.downloading.try_lock() else {
            return Ok(false);
        };
        let partial = self.temporary("part");
        let result = tokio::select! {
            biased;
            () = cancel.0.notified() => Ok(false),
            done = self.fetch_installer(&partial, free_bytes) => done.map(|()| true),
        };
        let _ = fs::remove_file(self.temporary("minisig"));
        if !matches!(result, Ok(true)) {
            let _ = fs::remove_file(&partial);
        }
        result
    }

    /// Cuánto lleva la descarga en curso, de 0 a 100.
    pub fn progress(&self) -> u64 {
        self.offered().map_or(0, |(_, installer)| {
            let done = size_of(&self.temporary("part"));
            (done * 100).checked_div(installer.size).unwrap_or(0)
        })
    }

    /// Falla si el instalador descargado ya no es el que firmamos, antes de cerrarle nada a la persona.
    pub fn check_installer(&self) -> Result<(), CoreError> {
        self.checked_installer().map(drop)
    }

    /// Mientras el archivo siga abierto, nadie puede cambiarlo entre la comprobación y el arranque.
    fn checked_installer(&self) -> Result<(Version, PathBuf, File), CoreError> {
        let (version, installer) = self.offered()?;
        let setup = self.folder.join(version.installer_name());
        let held = File::options()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .open(&setup);
        match held {
            Ok(held) if self.is_ready(version, &installer) => Ok((version, setup, held)),
            _ => Err(changed_on_disk()),
        }
    }

    fn is_ready(&self, version: Version, installer: &Installer) -> bool {
        let setup = self.folder.join(version.installer_name());
        let signature = fs::read_to_string(self.folder.join(version.signature_name()));
        installer.matches(&setup)
            && signature.is_ok_and(|signature| is_signed(&self.key, version, &signature, &setup))
    }

    /// Abre el instalador descargado, que espera a que la ventana se cierre.
    pub fn install(&self) -> Result<(), CoreError> {
        let (version, setup, _held) = self.checked_installer()?;
        let mut state = self.state();
        state.installing = Some(version);
        self.save(&state)?;
        if keeps_running(&setup, &self.folder) {
            return Ok(());
        }
        state.installing = None;
        self.save(&state)?;
        Err(not_opened())
    }

    /// Si el instalador que se abrió desde aquí sigue trabajando.
    pub fn is_installing(&self) -> bool {
        self.state().installing.is_some_and(|attempted| {
            // El que terminó bien abre la ventana nueva antes de irse: a ese no se le espera.
            (attempted > self.installed || self.is_unfinished())
                && !closes_soon(&self.folder.join(attempted.installer_name()))
        })
    }

    /// Cómo terminó lo que se intentó instalar desde aquí. Se cuenta una sola vez, salvo que haya
    /// quedado a medias, y nada mientras el instalador siga abierto.
    pub fn take_outcome(&self) -> Option<Outcome> {
        if self.is_installing() {
            return None;
        }
        if self.is_unfinished() {
            return Some(Outcome::Unfinished);
        }
        let mut state = self.state();
        let attempted = state.installing.take()?;
        // Si no se puede guardar, lo peor es contarlo otra vez.
        let _ = self.save(&state);
        Some(if attempted <= self.installed {
            Outcome::Installed
        } else {
            Outcome::NotInstalled
        })
    }

    /// El instalador aparta ahí la versión anterior mientras copia la nueva, y la quita al terminar.
    fn is_unfinished(&self) -> bool {
        self.programs.join(ASIDE).is_dir()
    }

    /// La página de la versión nueva o, si no hay, la de todas.
    pub fn page(&self) -> String {
        self.newer(self.state()).map_or_else(
            || RELEASES.into(),
            |release| format!("{RELEASES}/tag/v{}", release.version),
        )
    }

    fn newer(&self, state: State) -> Option<Release> {
        state.latest.filter(|release| {
            release.version > self.installed
                || (release.version == self.installed && self.is_unfinished())
        })
    }

    fn offered(&self) -> Result<(Version, Installer), CoreError> {
        self.newer(self.state())
            .and_then(|release| Some((release.version, release.installer?)))
            .ok_or_else(nothing_to_install)
    }

    async fn ask(&self) -> Option<Release> {
        let url = &self.source.latest;
        release_in(&self.fetch_small("answer", url, MAX_ANSWER_BYTES).await?)
    }

    async fn fetch_small(&self, extension: &str, url: &str, max_bytes: u64) -> Option<Vec<u8>> {
        let file = self.temporary(extension);
        let content = if self.fetch(url, &file, max_bytes, SEARCH_LIMIT).await {
            fs::read(&file).ok()
        } else {
            None
        };
        let _ = fs::remove_file(&file);
        content
    }

    async fn fetch_installer(
        &self,
        partial: &Path,
        free_bytes: impl FnOnce(&Path) -> Result<u64, String> + Send + 'static,
    ) -> Result<(), CoreError> {
        let (version, installer) = self.offered()?;
        let ready = self.folder.join(version.installer_name());
        let ready_signature = self.folder.join(version.signature_name());
        if installer.matches_in_background(&ready).await
            && let Ok(signature) = fs::read_to_string(&ready_signature)
            && self
                .is_signed_in_background(version, &signature, &ready)
                .await
        {
            return Ok(());
        }
        let folder = self.folder.clone();
        let free = tokio::task::spawn_blocking(move || free_bytes(&folder)).await;
        // Si Windows no dice cuánto queda, se intenta: sin sitio, la descarga falla y se explica.
        if let Ok(Ok(free)) = free
            && free < installer.size + INSTALL_ROOM_BYTES
        {
            return Err(no_room(installer.size + INSTALL_ROOM_BYTES - free));
        }
        // En memoria: otra ventana abierta a la vez podría borrar el archivo durante la descarga larga.
        let url = version.url(&self.source.releases, &version.signature_name());
        let Some(signature) = self.fetch_small("minisig", &url, MAX_SIGNATURE_BYTES).await else {
            return Err(download_failed());
        };
        let signature = String::from_utf8(signature).map_err(|_| not_signed())?;
        let url = version.url(&self.source.releases, &version.installer_name());
        if !self
            .fetch(&url, partial, installer.size, DOWNLOAD_LIMIT)
            .await
        {
            return Err(download_failed());
        }
        if !installer.matches_in_background(partial).await {
            return Err(not_as_published());
        }
        if !self
            .is_signed_in_background(version, &signature, partial)
            .await
        {
            return Err(not_signed());
        }
        fs::write(&ready_signature, signature)
            .and_then(|()| fs::rename(partial, &ready))
            .map_err(|_| not_saved())
    }

    async fn is_signed_in_background(&self, version: Version, by: &str, file: &Path) -> bool {
        let (key, by, file) = (self.key.clone(), by.to_owned(), file.to_path_buf());
        in_background(move || is_signed(&key, version, &by, &file)).await
    }

    /// `false` si no llegó entero. Al soltar el futuro, o si este programa se cierra, curl también.
    async fn fetch(&self, url: &str, to: &Path, max_bytes: u64, limit: Duration) -> bool {
        let mut curl = Command::new(curl_exe());
        curl.args(curl_args(self.source.protocol, max_bytes, limit))
            .arg("--output")
            .arg(to)
            .arg("--url")
            .arg(url);
        // Antes de la 8.4, curl solo respeta su propio tope si el servidor anuncia el tamaño.
        let too_big = async {
            while size_of(to) <= max_bytes {
                tokio::time::sleep(WATCH_INTERVAL).await;
            }
        };
        tokio::select! {
            done = run(curl, limit + SEARCH_LIMIT) => done.is_ok_and(|done| done.code == Some(0)),
            () = too_big => false,
        }
    }

    /// Lo que siga abierto se queda para la próxima vez.
    fn clean(&self) {
        let wanted = self.offered().map_or_else(
            |_| Vec::new(),
            |(version, _)| vec![version.installer_name(), version.signature_name()],
        );
        for entry in fs::read_dir(&self.folder).into_iter().flatten().flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with(DOWNLOAD_PREFIX) && !wanted.contains(&name) {
                let _ = fs::remove_file(entry.path());
            }
        }
    }

    /// Con el número de proceso, para que dos ventanas no escriban en el mismo archivo.
    fn temporary(&self, extension: &str) -> PathBuf {
        let process = std::process::id();
        self.folder
            .join(format!("{DOWNLOAD_PREFIX}.{process}.{extension}"))
    }

    /// Un archivo que falta o está dañado equivale a no haber buscado nunca.
    fn state(&self) -> State {
        fs::read(self.folder.join(STATE_FILE))
            .ok()
            .and_then(|text| serde_json::from_slice(&text).ok())
            .unwrap_or_default()
    }

    fn save(&self, state: &State) -> Result<(), CoreError> {
        let text = serde_json::to_vec_pretty(state).map_err(|_| not_saved())?;
        write_atomic(&self.folder.join(STATE_FILE), |file| {
            file.write_all(&text).map_err(io_err)
        })
        .map_err(|_| not_saved())
    }
}

fn size_of(file: &Path) -> u64 {
    fs::metadata(file).map_or(0, |found| found.len())
}

async fn in_background(check: impl FnOnce() -> bool + Send + 'static) -> bool {
    tokio::task::spawn_blocking(check).await.unwrap_or(false)
}

/// El que trae Windows, nunca otro que esté antes en el PATH.
fn curl_exe() -> PathBuf {
    let windows = env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
    Path::new(&windows).join(r"System32\curl.exe")
}

fn curl_args(protocol: &str, max_bytes: u64, limit: Duration) -> Vec<String> {
    let (max_bytes, limit) = (max_bytes.to_string(), limit.as_secs().to_string());
    [
        // Solo cuenta si va primero: sin él, curl leería la configuración de la persona.
        "-q",
        "--silent",
        "--fail",
        "--globoff",
        "--location",
        "--max-redirs",
        "5",
        "--proto",
        protocol,
        "--proto-redir",
        protocol,
        "--connect-timeout",
        "20",
        "--speed-limit",
        "1000",
        "--speed-time",
        "60",
        "--max-time",
        &limit,
        "--max-filesize",
        &max_bytes,
        "--user-agent",
        "cad2bambu",
    ]
    .map(str::to_owned)
    .to_vec()
}

fn keeps_running(setup: &Path, folder: &Path) -> bool {
    let started = Command::new(setup)
        .args(INSTALLER_ARGS)
        .arg(format!("/LANG={}", lang::current().code()))
        .current_dir(folder)
        .spawn();
    let Ok(mut installer) = started else {
        return false;
    };
    std::thread::sleep(START_CHECK);
    matches!(installer.try_wait(), Ok(None))
}

/// Windows no deja escribir en un programa que está en marcha.
fn closes_soon(setup: &Path) -> bool {
    let is_open = || {
        let writable = File::options().write(true).open(setup);
        writable.is_err_and(|why| why.raw_os_error() == Some(ERROR_SHARING_VIOLATION))
    };
    let started = Instant::now();
    while is_open() {
        if started.elapsed() >= INSTALLER_LEAVES {
            return false;
        }
        std::thread::sleep(WATCH_INTERVAL);
    }
    true
}

fn search_failed() -> CoreError {
    CoreError::new(
        ErrorCode::ProcessFailed,
        tr!(
            es: "No se pudo comprobar si hay una versión nueva.",
            en: "Could not check for a new version.",
        ),
        tr!(
            es: "Revisa tu conexión a internet y repite en unos minutos.",
            en: "Check your internet connection and try again in a few minutes.",
        ),
    )
}

fn not_saved() -> CoreError {
    CoreError::new(
        ErrorCode::IoError,
        tr!(
            es: "Windows no dejó guardar la actualización en tu carpeta de usuario.",
            en: "Windows did not allow saving the update in your user folder.",
        ),
        tr!(
            es: "Comprueba que quede espacio en el disco y repite. Si sigue igual, reinicia Windows.",
            en: "Check that there is free disk space and try again. If it stays the same, restart Windows.",
        ),
    )
}

fn nothing_to_install() -> CoreError {
    CoreError::new(
        ErrorCode::ConfigError,
        tr!(
            es: "Ya no hay una versión nueva preparada.",
            en: "There is no longer a new version ready.",
        ),
        tr!(
            es: "Pulsa «Buscar actualizaciones» para comprobarlo otra vez.",
            en: "Press \"Check for updates\" to check again.",
        ),
    )
}

fn no_room(missing_bytes: u64) -> CoreError {
    let missing = missing_bytes.div_ceil(1024 * 1024);
    CoreError::new(
        ErrorCode::IoError,
        tr!(
            es: "No hay espacio para actualizar: faltan {missing} MB libres.",
            en: "There is no room for the update: {missing} MB more are needed.",
        ),
        tr!(
            es: "Borra archivos que no uses, vacía la papelera y repite.",
            en: "Delete files you do not use, empty the recycle bin and try again.",
        ),
    )
}

fn download_failed() -> CoreError {
    CoreError::new(
        ErrorCode::ProcessFailed,
        tr!(es: "La descarga no terminó.", en: "The download did not finish."),
        tr!(
            es: "Revisa tu conexión a internet y vuelve a intentarlo.",
            en: "Check your internet connection and try again.",
        ),
    )
}

fn not_as_published() -> CoreError {
    CoreError::new(
        ErrorCode::ValidationFailed,
        tr!(
            es: "Lo descargado no es igual a lo que se publicó, así que se borró.",
            en: "The download is not the same as what was published, so it was deleted.",
        ),
        tr!(
            es: "Vuelve a intentarlo. Si se repite, avísanos desde «Ayuda».",
            en: "Try again. If it keeps happening, tell us from \"Help\".",
        ),
    )
}

fn not_signed() -> CoreError {
    CoreError::new(
        ErrorCode::ValidationFailed,
        tr!(
            es: "Lo descargado no lleva la firma de AetherLogik, así que se borró y no se abrió.",
            en: "The download does not have AetherLogik's signature, so it was deleted and not opened.",
        ),
        tr!(
            es: "No instales esa versión tampoco a mano. Avísanos desde «Ayuda».",
            en: "Do not install that version by hand either. Tell us from \"Help\".",
        ),
    )
}

fn changed_on_disk() -> CoreError {
    CoreError::new(
        ErrorCode::ValidationFailed,
        tr!(
            es: "El instalador descargado cambió o ya no está, así que no se abrió.",
            en: "The downloaded installer changed or is gone, so it was not opened.",
        ),
        tr!(
            es: "Vuelve a intentarlo: se descargará otra vez.",
            en: "Try again: it will be downloaded again.",
        ),
    )
}

fn not_opened() -> CoreError {
    CoreError::new(
        ErrorCode::ProcessFailed,
        tr!(
            es: "Windows no pudo abrir el instalador.",
            en: "Windows could not open the installer.",
        ),
        tr!(
            es: "Puede que tu antivirus lo haya bloqueado. Vuelve a intentarlo y, si se repite, avísanos desde «Ayuda».",
            en: "Your antivirus may have blocked it. Try again and, if it keeps happening, tell us from \"Help\".",
        ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};
    use std::io::Read;
    use std::net::TcpListener;
    use std::sync::{Arc, LazyLock, Mutex as Shared};
    use std::thread;
    use tempfile::TempDir;

    struct Signer {
        public: String,
        secret: minisign::SecretKey,
    }

    impl Signer {
        fn new() -> Self {
            let pair =
                minisign::KeyPair::generate_unencrypted_keypair(minisign::KeyAlgorithm::Ed25519)
                    .unwrap();
            Self {
                public: pair.pk.to_box().unwrap().to_string(),
                secret: pair.sk,
            }
        }

        fn sign(&self, content: &[u8], comment: &str) -> Vec<u8> {
            minisign::sign(None, &self.secret, content, Some(comment), None)
                .unwrap()
                .into_string()
                .into_bytes()
        }
    }

    /// La clave de las pruebas, que hace de nuestra.
    static OURS: LazyLock<Signer> = LazyLock::new(Signer::new);

    fn signature_of(content: &[u8]) -> Vec<u8> {
        OURS.sign(content, SETUP)
    }

    const SHA256: &str = "b94d27b9934d3e08a52e52d7da7dabfac484efe37a5380ee9088f7ace2efcde9";

    fn version(text: &str) -> Version {
        Version::parse(text).unwrap()
    }

    /// Lo que contesta GitHub, con lo que la prueba quiera cambiar en el instalador publicado.
    fn answer(tag: &str, change: impl FnOnce(&mut Value)) -> Vec<u8> {
        let name = format!("cad2bambu-setup-{}-x64.exe", tag.trim_start_matches('v'));
        let mut asset = json!({
            "name": name, "size": 11, "digest": format!("sha256:{SHA256}"),
            "browser_download_url": format!("{RELEASES}/download/{tag}/{name}"),
        });
        change(&mut asset);
        let signature = json!({
            "name": format!("{name}.minisig"), "size": 300, "digest": null,
            "browser_download_url": format!("{RELEASES}/download/{tag}/{name}.minisig"),
        });
        let notes =
            json!({"name": "notas.txt", "size": 1, "digest": null, "browser_download_url": ""});
        json!({"tag_name": tag, "draft": false, "prerelease": false, "assets": [notes, asset, signature]})
            .to_string()
            .into_bytes()
    }

    #[test]
    fn versions_compare_by_number_and_only_admit_the_published_form() {
        assert!(version("0.10.0") > version("0.9.0"));
        assert!(version("1.0.0") > version("0.99.99"));
        assert!(version("0.2.0") == version("0.2.0"));
        assert!(Version::parse(env!("CARGO_PKG_VERSION")).is_some());
        for bad in [
            "",
            "1",
            "1.2",
            "1.2.3.4",
            "v1.2.3",
            "1.2.x",
            "+1.2.3",
            "01.2.3",
            "1.2.3-rc1",
            " 1.2.3",
            "1.2.-3",
            "1.2.4294967296",
            "1..3",
            "../1.2.3",
        ] {
            assert_eq!(Version::parse(bad), None, "{bad}");
        }
    }

    #[test]
    fn only_a_final_release_with_a_verifiable_installer_can_be_installed() {
        let good = release_in(&answer("v0.10.0", |_| {})).unwrap();
        assert_eq!(good.version, version("0.10.0"));
        let installer = good.installer.unwrap();
        assert_eq!((installer.size, installer.sha256.as_str()), (11, SHA256));

        let elsewhere = format!("https://example.com/{}", good.version.installer_name());
        for (field, value) in [
            ("name", json!("cad2bambu-setup-0.10.0-x86.exe")),
            ("name", json!("..\\cad2bambu-setup-0.10.0-x64.exe")),
            ("browser_download_url", json!(elsewhere)),
            ("digest", Value::Null),
            ("digest", json!(SHA256)),
            ("digest", json!("sha256:abc")),
            ("digest", json!(format!("sha256:{}", "z".repeat(64)))),
            ("size", json!(0)),
            ("size", json!(MAX_INSTALLER_BYTES + 1)),
        ] {
            let found = release_in(&answer("v0.10.0", |asset| asset[field] = value.clone()));
            let found = found.unwrap();
            assert_eq!(found.version, version("0.10.0"));
            assert_eq!(found.installer, None, "{field}: {value}");
        }

        for (field, value) in [
            ("name", json!("cad2bambu-setup-0.10.0-x64.exe.sig")),
            (
                "browser_download_url",
                json!(format!("{elsewhere}.minisig")),
            ),
        ] {
            let mut published: Value = serde_json::from_slice(&answer("v0.10.0", |_| {})).unwrap();
            published["assets"][2][field] = value.clone();
            let found = release_in(published.to_string().as_bytes()).unwrap();
            assert_eq!(found.installer, None, "firma con {field}: {value}");
        }

        for tag in ["0.10.0", "v0.10", "v0.10.0-rc1", "nueva"] {
            assert_eq!(release_in(&answer(tag, |_| {})), None, "{tag}");
        }
        for unfinished in ["draft", "prerelease"] {
            let mut published: Value = serde_json::from_slice(&answer("v0.10.0", |_| {})).unwrap();
            published[unfinished] = json!(true);
            assert_eq!(release_in(published.to_string().as_bytes()), None);
            published.as_object_mut().unwrap().remove(unfinished);
            assert_eq!(release_in(published.to_string().as_bytes()), None);
        }
        assert_eq!(release_in(b"<html>"), None);
    }

    /// Una respuesta y si después la conexión queda abierta sin mandar nada más.
    type Reply = (Vec<u8>, bool);

    fn http(status: &str, length: usize, body: &[u8]) -> Vec<u8> {
        let head =
            format!("HTTP/1.1 {status}\r\nContent-Length: {length}\r\nConnection: close\r\n");
        [head.as_bytes(), b"\r\n", body].concat()
    }

    fn page(body: &[u8]) -> Reply {
        (http("200 OK", body.len(), body), false)
    }

    /// Da cada respuesta a una petición, en orden, y después deja de atender.
    fn serve(replies: Vec<Reply>) -> (String, Arc<Shared<Vec<String>>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let requests = Arc::new(Shared::new(Vec::new()));
        let seen = Arc::clone(&requests);
        thread::spawn(move || {
            for (reply, stays_open) in replies {
                let (mut client, _) = listener.accept().unwrap();
                let (mut request, mut byte) = (Vec::new(), [0]);
                while !request.ends_with(b"\r\n\r\n") && client.read(&mut byte).unwrap() == 1 {
                    request.push(byte[0]);
                }
                let request = String::from_utf8(request).unwrap();
                seen.lock().unwrap().push(request);
                client.write_all(&reply).unwrap();
                if stays_open {
                    let _ = client.read(&mut byte);
                }
            }
        });
        (address, requests)
    }

    /// La carpeta tiene un espacio y una ñ, como la de muchas personas.
    fn updates(dir: &TempDir, address: &str) -> Updates {
        Updates {
            installed: version("0.9.0"),
            source: Source {
                latest: format!("{address}/latest"),
                releases: address.into(),
                protocol: "=http",
            },
            key: OURS.public.clone(),
            ..Updates::new(dir.path().join("año nuevo"), dir.path().join("programas"))
        }
    }

    /// Como si una búsqueda ya hubiera encontrado la 0.10.0 con ese contenido.
    fn offer(updates: &Updates, content: &[u8]) {
        fs::create_dir_all(&updates.folder).unwrap();
        let sample = updates.folder.join("muestra");
        fs::write(&sample, content).unwrap();
        let sha256 = sha256_of(&sample).unwrap();
        fs::remove_file(sample).unwrap();
        let size = content.len() as u64;
        let latest = Release {
            version: version("0.10.0"),
            installer: Some(Installer { size, sha256 }),
        };
        let state = State {
            latest: Some(latest),
            ..State::default()
        };
        updates.save(&state).unwrap();
    }

    fn files(updates: &Updates) -> Vec<String> {
        let entries = fs::read_dir(&updates.folder).unwrap();
        let mut names: Vec<_> = entries
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .filter(|name| name != STATE_FILE)
            .collect();
        names.sort();
        names
    }

    const SETUP: &str = "cad2bambu-setup-0.10.0-x64.exe";
    const SIGNATURE: &str = "cad2bambu-setup-0.10.0-x64.exe.minisig";

    fn plenty(_: &Path) -> Result<u64, String> {
        Ok(u64::MAX)
    }

    async fn found(updates: &Updates, manual: bool) -> Option<String> {
        let release = updates.search(manual).await.unwrap();
        release.map(|release| release.version.to_string())
    }

    #[tokio::test]
    async fn it_asks_once_a_day_and_remembers_the_answer() {
        let dir = TempDir::new().unwrap();
        let latest = page(&answer("v0.10.0", |_| {}));
        let (address, requests) = serve(vec![latest.clone(), latest]);
        let updates = updates(&dir, &address);
        let asked = || requests.lock().unwrap().len();

        for _ in 0..2 {
            assert_eq!(found(&updates, false).await.as_deref(), Some("0.10.0"));
            assert_eq!(asked(), 1);
        }
        assert!(updates.page().ends_with("/releases/tag/v0.10.0"));
        assert_eq!(files(&updates), Vec::<String>::new());
        let request = requests.lock().unwrap()[0].to_lowercase();
        let headers: Vec<_> = request.lines().skip(1).filter(|l| !l.is_empty()).collect();
        assert_eq!(headers.len(), 3, "{request}");
        assert!(request.starts_with("get /latest "), "{request}");
        assert!(request.contains("\r\nuser-agent: cad2bambu\r\n"));

        let searched_at = |at: u64| {
            let state = State {
                searched_at_unix: at,
                ..updates.state()
            };
            updates.save(&state).unwrap();
        };
        let now = updates.state().searched_at_unix;
        searched_at(now - DAY_SECS + 60);
        found(&updates, false).await;
        assert_eq!(asked(), 1);
        searched_at(now - DAY_SECS);
        found(&updates, false).await;
        assert_eq!(asked(), 2);

        // Ya nadie contesta. El intento fallido también cuenta para el día.
        for overdue in [0, now + DAY_SECS] {
            searched_at(overdue);
            assert_eq!(found(&updates, false).await.as_deref(), Some("0.10.0"));
            assert!((now..now + 600).contains(&updates.state().searched_at_unix));
        }
        let err = updates.search(true).await.unwrap_err();
        assert!(err.message.contains("Could not check"), "{err}");
    }

    #[tokio::test]
    async fn a_version_that_is_not_newer_is_not_offered() {
        let dir = TempDir::new().unwrap();
        for tag in ["v0.9.0", "v0.8.10"] {
            let (address, _) = serve(vec![page(&answer(tag, |_| {}))]);
            let updates = updates(&dir, &address);
            assert_eq!(found(&updates, true).await, None, "{tag}");
            assert!(updates.page().ends_with("/releases"));
            assert!(updates.download(&Cancel::default(), plenty).await.is_err());
            assert!(updates.install().is_err());
        }
        for refused in [http("404 Not Found", 0, b""), http("200 OK", 2, b"{}")] {
            let (address, _) = serve(vec![(refused, false)]);
            assert!(updates(&dir, &address).search(true).await.is_err());
        }
    }

    #[tokio::test]
    async fn nothing_travels_without_https() {
        let source = Source::default();
        assert!(source.latest.starts_with("https://") && source.releases.starts_with("https://"));
        let args = curl_args(source.protocol, 1, SEARCH_LIMIT).join(" ");
        assert!(args.starts_with("-q "), "{args}");
        assert!(
            args.contains("--proto =https --proto-redir =https "),
            "{args}"
        );

        let dir = TempDir::new().unwrap();
        let (address, requests) = serve(vec![page(&answer("v0.10.0", |_| {}))]);
        let mut updates = updates(&dir, &address);
        updates.source.protocol = source.protocol;
        assert!(updates.search(true).await.is_err());
        assert!(requests.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_complete_download_is_kept_and_reused() {
        let dir = TempDir::new().unwrap();
        let content = b"instalador nuevo".repeat(1000);
        let (address, requests) = serve(vec![page(&signature_of(&content)), page(&content)]);
        let updates = updates(&dir, &address);
        offer(&updates, &content);
        fs::write(
            updates.folder.join("cad2bambu-setup-0.9.5-x64.exe"),
            "viejo",
        )
        .unwrap();
        fs::write(updates.folder.join("cad2bambu-setup.1.part"), "a medias").unwrap();
        fs::write(updates.folder.join(SETUP), "dañado").unwrap();
        updates.clean();
        assert_eq!(files(&updates), [SETUP]);

        for _ in 0..2 {
            assert!(updates.download(&Cancel::default(), plenty).await.unwrap());
            updates.clean();
            assert_eq!(files(&updates), [SETUP, SIGNATURE]);
            assert_eq!(fs::read(updates.folder.join(SETUP)).unwrap(), content);
            assert!(updates.check_installer().is_ok());
        }
        let requests = requests.lock().unwrap();
        assert_eq!(requests.len(), 2);
        for (request, file) in requests.iter().zip([SIGNATURE, SETUP]) {
            let path = format!("GET /download/v0.10.0/{file} ");
            assert!(request.starts_with(&path), "{requests:?}");
        }
    }

    #[tokio::test]
    async fn a_download_that_is_not_the_published_one_leaves_nothing() {
        let dir = TempDir::new().unwrap();
        let content = b"instalador nuevo";
        let endless = [&b"HTTP/1.1 200 OK\r\n\r\n"[..], &[b'x'; 100_000]].concat();
        for (reply, stays_open, why) in [
            (http("200 OK", 16, b"instalador"), false, "did not finish"),
            (http("200 OK", 10, b"instalador"), false, "not the same"),
            (
                http("200 OK", 16, b"instalador falso"),
                false,
                "not the same",
            ),
            (
                http("200 OK", 17, b"instalador nuevo2"),
                false,
                "did not finish",
            ),
            (endless, true, "did not finish"),
            (http("404 Not Found", 0, b""), false, "did not finish"),
        ] {
            let signature = page(&signature_of(content));
            let (address, _) = serve(vec![signature, (reply, stays_open)]);
            let updates = updates(&dir, &address);
            offer(&updates, content);
            let err = updates
                .download(&Cancel::default(), plenty)
                .await
                .unwrap_err();
            assert!(err.message.contains(why), "{err}");
            assert_eq!(files(&updates), Vec::<String>::new(), "{why}");
        }

        let (address, requests) = serve(vec![page(&signature_of(content)), page(content)]);
        let updates = updates(&dir, &address);
        let little = |_: &Path| Ok(INSTALL_ROOM_BYTES);
        let err = updates
            .download(&Cancel::default(), little)
            .await
            .unwrap_err();
        assert!(err.message.contains("no room"), "{err}");
        assert!(requests.lock().unwrap().is_empty());
        assert!(
            updates
                .download(&Cancel::default(), |_: &Path| Err("?".into()))
                .await
                .unwrap()
        );
    }

    /// Lo que podría publicar quien controle la cuenta de GitHub: el tamaño y la huella son siempre los
    /// del archivo que se descarga.
    fn not_ours(content: &[u8]) -> Vec<(&'static str, Vec<u8>)> {
        let mut damaged = signature_of(content);
        // Al final de la segunda línea, lejos del número de clave, que también va en ella.
        let lines = damaged.split(|byte| *byte == b'\n');
        let inside = lines.take(2).map(|line| line.len() + 1).sum::<usize>() - 20;
        damaged[inside] = if damaged[inside] == b'A' { b'B' } else { b'A' };
        let renamed = String::from_utf8(OURS.sign(content, "cad2bambu-setup-0.9.5-x64.exe"));
        let renamed = renamed.unwrap().replace("0.9.5", "0.10.0").into_bytes();
        vec![
            ("de otra clave", Signer::new().sign(content, SETUP)),
            ("de otro archivo", signature_of(b"otro instalador")),
            (
                "de una versión vieja",
                OURS.sign(content, "cad2bambu-setup-0.9.5-x64.exe"),
            ),
            ("de una versión vieja, disfrazada", renamed),
            ("dañada", damaged),
            ("vacía", Vec::new()),
            ("que no es una firma", b"<html>".to_vec()),
        ]
    }

    /// Si se diera por bueno, la ventana diría «lista» y después no podría abrirlo nunca.
    #[tokio::test]
    async fn a_kept_installer_without_our_signature_is_downloaded_again() {
        let dir = TempDir::new().unwrap();
        let content = b"instalador nuevo";
        let kept = [None, Some(Signer::new().sign(content, SETUP))];
        for signature in kept {
            let (address, requests) = serve(vec![page(&signature_of(content)), page(content)]);
            let updates = updates(&dir, &address);
            offer(&updates, content);
            fs::write(updates.folder.join(SETUP), content).unwrap();
            let _ = fs::remove_file(updates.folder.join(SIGNATURE));
            if let Some(signature) = signature {
                fs::write(updates.folder.join(SIGNATURE), signature).unwrap();
            }
            assert!(updates.download(&Cancel::default(), plenty).await.unwrap());
            assert_eq!(requests.lock().unwrap().len(), 2);
            assert!(updates.check_installer().is_ok());
        }
    }

    /// Dos ventanas a la vez: al abrirse la segunda, limpia lo que no reconoce.
    #[tokio::test]
    async fn cleaning_during_the_download_does_not_raise_a_false_alarm() {
        let dir = TempDir::new().unwrap();
        let content = b"instalador nuevo";
        let (address, requests) = serve(vec![page(&signature_of(content)), page(content)]);
        let updates = updates(&dir, &address);
        offer(&updates, content);
        let other_window = async {
            while requests.lock().unwrap().len() < 2 {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
            let _ = fs::remove_file(updates.temporary("minisig"));
        };
        let this_window = Cancel::default();
        let (done, ()) = tokio::join!(updates.download(&this_window, plenty), other_window);
        assert!(done.unwrap());
        assert!(updates.check_installer().is_ok());
    }

    #[tokio::test]
    async fn an_installer_without_our_signature_is_deleted_and_never_opened() {
        let dir = TempDir::new().unwrap();
        let content = b"instalador falso";
        for (what, signature) in not_ours(content) {
            let (address, _) = serve(vec![page(&signature), page(content)]);
            let updates = updates(&dir, &address);
            offer(&updates, content);
            let done = updates.download(&Cancel::default(), plenty).await;
            assert!(
                done.is_err_and(|err| err.message.contains("signature")),
                "{what}"
            );
            assert_eq!(files(&updates), Vec::<String>::new(), "{what}");
        }
        let too_big = [signature_of(content), vec![b' '; 5000]].concat();
        for reply in [(http("404 Not Found", 0, b""), false), page(&too_big)] {
            let (address, requests) = serve(vec![reply, page(content)]);
            let updates = updates(&dir, &address);
            offer(&updates, content);
            assert!(updates.download(&Cancel::default(), plenty).await.is_err());
            assert_eq!(files(&updates), Vec::<String>::new());
            assert_eq!(requests.lock().unwrap().len(), 1);
        }
    }

    #[test]
    fn a_downloaded_installer_needs_our_signature_to_be_opened() {
        let dir = TempDir::new().unwrap();
        let updates = updates(&dir, "");
        let program = fs::read(r"C:\Windows\System32\whoami.exe").unwrap();
        offer(&updates, &program);
        fs::write(updates.folder.join(SETUP), &program).unwrap();
        let refused = || {
            let refused = |done: Result<(), CoreError>| {
                done.is_err_and(|err| err.message.contains("changed or is gone"))
            };
            refused(updates.check_installer()) && refused(updates.install())
        };
        assert!(refused(), "sin firma");
        for (what, signature) in not_ours(&program) {
            fs::write(updates.folder.join(SIGNATURE), signature).unwrap();
            assert!(refused(), "{what}");
        }
        fs::write(updates.folder.join(SIGNATURE), signature_of(&program)).unwrap();
        assert!(updates.check_installer().is_ok());
    }

    /// Si la clave que lleva el programa no fuera la pareja de la que firma, ninguna ventana ya
    /// instalada podría volver a actualizarse sola.
    #[test]
    fn the_key_inside_the_program_accepts_what_we_really_sign() {
        const SAMPLE: &str = include_str!("../tests/firma/muestra.txt");
        const SIGNED: &str = include_str!("../tests/firma/muestra.txt.minisig");
        let dir = TempDir::new().unwrap();
        let sample = dir.path().join("muestra");
        let accepts = |content: &str, signed: &str, version: Version| {
            fs::write(&sample, content).unwrap();
            let updates = Updates::new(dir.path().into(), dir.path().into());
            is_signed(&updates.key, version, signed, &sample)
        };
        assert!(accepts(SAMPLE, SIGNED, version("0.0.0")));
        assert!(!accepts(SAMPLE, SIGNED, version("0.0.1")));
        assert!(!accepts(
            &SAMPLE.replace('a', "e"),
            SIGNED,
            version("0.0.0")
        ));
        let with_the_test_key = OURS.sign(SAMPLE.as_bytes(), &version("0.0.0").installer_name());
        let with_the_test_key = String::from_utf8(with_the_test_key).unwrap();
        assert!(!accepts(SAMPLE, &with_the_test_key, version("0.0.0")));
    }

    #[tokio::test]
    async fn cancelling_closes_curl_and_deletes_the_partial_file() {
        let dir = TempDir::new().unwrap();
        let content = [b'x'; 200_000];
        let half = http("200 OK", content.len(), &content[..100_000]);
        let (address, _) = serve(vec![page(&signature_of(&content)), (half, true)]);
        let updates = updates(&dir, &address);
        offer(&updates, &content);
        let cancelled = Cancel::default();
        let cancel = async {
            while updates.progress() == 0 {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            assert!(updates.progress() <= 50);
            assert!(
                !updates.download(&Cancel::default(), plenty).await.unwrap(),
                "ya hay una en curso"
            );
            cancelled.cancel();
        };
        let both = async { tokio::join!(updates.download(&cancelled, plenty), cancel) };
        let ended = tokio::time::timeout(Duration::from_secs(60), both).await;
        assert!(!ended.unwrap().0.unwrap());
        // Si curl siguiera abierto, Windows no dejaría borrar el archivo.
        assert_eq!(files(&updates), Vec::<String>::new());
    }

    #[tokio::test]
    async fn cancelling_before_the_download_starts_stops_only_that_one() {
        let dir = TempDir::new().unwrap();
        let content = b"instalador";
        let answers = vec![
            page(&signature_of(content)),
            (http("200 OK", content.len(), content), false),
        ];
        let (address, _) = serve(answers);
        let updates = updates(&dir, &address);
        offer(&updates, content);
        let early = Cancel::default();
        early.cancel();
        assert!(!updates.download(&early, plenty).await.unwrap());
        assert_eq!(files(&updates), Vec::<String>::new());
        assert!(updates.download(&Cancel::default(), plenty).await.unwrap());
    }

    #[tokio::test]
    async fn a_folder_that_cannot_be_used_is_explained_in_plain_words() {
        let dir = TempDir::new().unwrap();
        let updates = updates(&dir, "http://127.0.0.1:1");
        fs::write(&updates.folder, "un archivo donde va la carpeta").unwrap();
        let err = updates.search(true).await.unwrap_err();
        assert!(err.message.contains("did not allow saving"), "{err}");
        assert_eq!(updates.take_outcome(), None);
    }

    #[test]
    fn a_file_changed_after_the_download_is_not_opened() {
        let dir = TempDir::new().unwrap();
        let updates = updates(&dir, "");
        // Un programa que termina enseguida, como un instalador que no llega a arrancar.
        let program = fs::read(r"C:\Windows\System32\whoami.exe").unwrap();
        offer(&updates, &program);
        let setup = updates.folder.join(SETUP);
        fs::write(updates.folder.join(SIGNATURE), signature_of(&program)).unwrap();
        let why = || updates.install().unwrap_err().message;
        let is_as_published = || updates.check_installer().is_ok();

        assert!(why().contains("changed or is gone"));
        let mut other = program.clone();
        *other.last_mut().unwrap() ^= 1;
        fs::write(&setup, other).unwrap();
        assert!(why().contains("changed or is gone"));
        assert!(!is_as_published());
        fs::write(&setup, program).unwrap();
        assert!(is_as_published());
        assert!(why().contains("could not open"));
        assert_eq!(updates.take_outcome(), None);
    }

    #[test]
    fn the_window_tells_once_how_the_installation_ended() {
        let dir = TempDir::new().unwrap();
        let updates = updates(&dir, "");
        assert_eq!(updates.take_outcome(), None);
        for (attempted, outcome) in [
            ("0.9.0", Outcome::Installed),
            ("0.10.0", Outcome::NotInstalled),
        ] {
            let state = State {
                installing: Some(version(attempted)),
                ..State::default()
            };
            updates.save(&state).unwrap();
            assert_eq!(updates.take_outcome(), Some(outcome));
            assert_eq!(updates.take_outcome(), None);
        }
        fs::write(updates.folder.join(STATE_FILE), "{\"latest\": 3").unwrap();
        assert_eq!(updates.take_outcome(), None);
    }

    #[test]
    fn nothing_is_told_while_the_installer_is_open() {
        let dir = TempDir::new().unwrap();
        let updates = updates(&dir, "");
        // Un programa que sigue en marcha hasta que se cierra su entrada.
        let start = |setup: &Path| {
            fs::copy(r"C:\Windows\System32\findstr.exe", setup).unwrap();
            let mut waiting = Command::new(setup);
            waiting.arg("x").stdin(std::process::Stdio::piped());
            waiting.spawn().unwrap()
        };
        let installing = |attempted: &str| State {
            installing: Some(version(attempted)),
            ..State::default()
        };
        updates.save(&installing("0.10.0")).unwrap();
        let mut installer = start(&updates.folder.join(SETUP));
        assert!(updates.is_installing());
        assert_eq!(updates.take_outcome(), None);
        installer.kill().unwrap();
        installer.wait().unwrap();
        assert!(!updates.is_installing());
        assert_eq!(updates.take_outcome(), Some(Outcome::NotInstalled));

        // El que terminó bien abre la ventana nueva antes de irse.
        updates.save(&installing("0.9.0")).unwrap();
        let mut installer = start(&updates.folder.join(version("0.9.0").installer_name()));
        assert!(!updates.is_installing());
        assert_eq!(updates.take_outcome(), Some(Outcome::Installed));
        installer.kill().unwrap();
        installer.wait().unwrap();

        // La ventana nueva ya se copió, pero el instalador sigue con lo demás.
        fs::create_dir_all(updates.programs.join(ASIDE)).unwrap();
        updates.save(&installing("0.9.0")).unwrap();
        let mut installer = start(&updates.folder.join(version("0.9.0").installer_name()));
        assert!(updates.is_installing());
        assert_eq!(updates.take_outcome(), None);
        installer.kill().unwrap();
        installer.wait().unwrap();
        assert_eq!(updates.take_outcome(), Some(Outcome::Unfinished));
    }

    #[tokio::test]
    async fn an_installation_cut_halfway_is_told_until_it_is_finished() {
        let dir = TempDir::new().unwrap();
        let (address, requests) = serve(vec![page(&answer("v0.9.0", |_| {}))]);
        let updates = updates(&dir, &address);
        let aside = updates.programs.join(ASIDE);
        fs::create_dir_all(&aside).unwrap();
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
        let state = State {
            searched_at_unix: now.as_secs(),
            installing: Some(version("0.9.0")),
            ..State::default()
        };
        updates.save(&state).unwrap();
        // El instalador ya descargado sirve para terminar.
        let setup = version("0.9.0").installer_name();
        for _ in 0..2 {
            assert_eq!(updates.take_outcome(), Some(Outcome::Unfinished));
            assert_eq!(found(&updates, false).await.as_deref(), Some("0.9.0"));
            fs::write(updates.folder.join(&setup), "instalador").unwrap();
            updates.clean();
            assert_eq!(files(&updates), [setup.as_str()]);
        }
        assert_eq!(requests.lock().unwrap().len(), 1);

        fs::remove_dir(aside).unwrap();
        assert_eq!(updates.take_outcome(), Some(Outcome::Installed));
        assert_eq!(updates.take_outcome(), None);
        assert_eq!(found(&updates, false).await, None);
        assert_eq!(files(&updates), Vec::<String>::new());
    }

    /// El botón de la ventana cambia de nombre según cómo quedó la última instalación.
    #[test]
    fn what_fails_while_updating_does_not_name_a_button_that_may_not_be_there() {
        for source in [
            include_str!("update.rs"),
            include_str!("../../cad2bambu-setup/src/running_apps.rs"),
        ] {
            for button in ["Actualizar", "Update"] {
                for (open, close) in [("«", "»"), ("\\\"", "\\\"")] {
                    let named = format!("{open}{button}{close}");
                    assert!(!source.contains(&named), "{named}");
                }
            }
        }
    }

    #[test]
    fn the_installer_script_agrees_with_what_is_downloaded_and_run() {
        const ISS: &str = include_str!("../../../installer/cad2bambu.iss");
        assert!(ISS.contains("OutputBaseFilename=cad2bambu-setup-{#MyAppVersion}-x64"));
        assert!(ISS.contains(&format!(r"MovePrograms(AppDir, AppDir + '\{ASIDE}',")));
        let (name, value) = INSTALLER_ARGS[3][1..].split_once('=').unwrap();
        assert!(ISS.contains(&format!("ExpandConstant('{{param:{name}}}') = '{value}'")));
    }
}

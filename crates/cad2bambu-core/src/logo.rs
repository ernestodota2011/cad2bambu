//! Lo que sale del logo o el dibujo de una persona antes de modelarlo: colores, cuerpos y lo que se pierde.

use crate::cad_cli::{CAD_FIRST_USE_TIMEOUT, cad_failed, run_cad};
use crate::cad_server::CadServerSession;
use crate::cad_watch::FILES_FILE;
use crate::person_files::{Unusable, require_file};
use crate::profiles::validate_filament_colors;
use crate::threemf::io_err;
use crate::{CoreError, ErrorCode, ToolchainPaths, tr};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

const MOST_MM: f64 = 256.0;
/// Con menos, el borde de cada píxel se nota en la pieza.
const SHARP_PIXELS_PER_MM: f64 = 3.0;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct LogoRequest {
    pub path: PathBuf,
    #[serde(rename = "width")]
    pub width_mm: f64,
    /// Los de los filamentos. Sin ellos, los del propio dibujo.
    pub colors: Vec<String>,
    pub keep_background: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LogoZone {
    pub color: String,
    pub bodies: usize,
    pub area_mm2: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct LogoReport {
    pub size_mm: [f64; 2],
    /// Color del fondo que se quitó.
    pub background: Option<String>,
    /// Los colores del dibujo, del que más ocupa al que menos.
    pub tones: Vec<String>,
    pub zones: Vec<LogoZone>,
    pub findings: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum Answer {
    Unusable { unusable: Unusable },
    Found(Found),
}

#[derive(Debug, Deserialize)]
struct Found {
    size_mm: [f64; 2],
    background: Option<String>,
    tones: Vec<String>,
    zones: Vec<LogoZone>,
    lost_mm2: f64,
    /// Solo de una imagen de píxeles.
    pixels_per_mm: Option<f64>,
    skipped: Vec<Skipped>,
}

/// Lo que un SVG puede llevar y no se convierte en zonas.
#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Skipped {
    Text,
    Pictures,
    Gradients,
}

pub async fn inspect_logo(
    toolchain: &ToolchainPaths,
    req: &LogoRequest,
) -> Result<LogoReport, CoreError> {
    validate(req)?;
    let server = CadServerSession::open(toolchain).await?;
    let answer = ask(toolchain, req, server.watch().path()).await;
    let closed = server.close().await;
    let report = read(answer?, req)?;
    closed?;
    Ok(report)
}

fn validate(req: &LogoRequest) -> Result<(), CoreError> {
    if !(req.width_mm > 0.0 && req.width_mm <= MOST_MM) {
        return Err(CoreError::new(
            ErrorCode::InvalidInput,
            tr!(
                es: "El ancho del logo es de {} mm y debe ser mayor que 0 y de {MOST_MM} mm como máximo.",
                en: "The logo is {} mm wide, and it must be more than 0 and at most {MOST_MM} mm.",
                req.width_mm,
            ),
            tr!(
                es: "Pasa el ancho que tendrá el logo en la pieza.",
                en: "Pass the width the logo will have on the part.",
            ),
        ));
    }
    if !req.colors.is_empty() {
        validate_filament_colors(&req.colors)?;
    }
    require_file(&req.path)
}

async fn ask(
    toolchain: &ToolchainPaths,
    req: &LogoRequest,
    dir: &Path,
) -> Result<Answer, CoreError> {
    let broken = |e: serde_json::Error| {
        CoreError::new(
            ErrorCode::ProcessFailed,
            format!("{FILES_FILE}: {e}"),
            tr!(es: "Repite la operación.", en: "Try again."),
        )
    };
    let [script, asked, answer] =
        [FILES_FILE, "logo.json", "logo.answer.json"].map(|name| dir.join(name));
    fs::write(&asked, serde_json::to_vec(req).map_err(broken)?).map_err(io_err)?;
    let paths = [&script, &asked, &answer].map(|path| path.to_string_lossy());
    let run = ["run", &paths[0], &paths[1], &paths[2]];
    let output = run_cad(toolchain, &run, dir, CAD_FIRST_USE_TIMEOUT).await?;
    if !output.success() {
        return Err(cad_failed(
            FILES_FILE,
            &output,
            &tr!(
                es: "Guarda el logo otra vez como PNG y repite.",
                en: "Save the logo again as a PNG and try once more.",
            ),
        ));
    }
    serde_json::from_slice(&fs::read(&answer).map_err(io_err)?).map_err(broken)
}

fn read(answer: Answer, req: &LogoRequest) -> Result<LogoReport, CoreError> {
    let found = match answer {
        Answer::Unusable { unusable } => return Err(unusable.to_error(&req.path.to_string_lossy())),
        Answer::Found(found) => found,
    };
    Ok(LogoReport {
        findings: findings(&found, req),
        size_mm: found.size_mm,
        background: found.background,
        tones: found.tones,
        zones: found.zones,
    })
}

fn findings(found: &Found, req: &LogoRequest) -> Vec<String> {
    let mut findings = Vec::new();
    for skipped in &found.skipped {
        findings.push(match skipped {
            Skipped::Text => tr!(
                es: "El SVG lleva texto sin convertir en trazos, y ese texto queda fuera. Pide el logo en PNG, o con el texto convertido en trazos.",
                en: "The SVG has text that is not turned into outlines, and that text is left out. Ask for the logo as a PNG, or with the text turned into outlines.",
            ),
            Skipped::Pictures => tr!(
                es: "El SVG lleva una imagen dentro, que queda fuera. Pide el logo en PNG.",
                en: "The SVG has a picture inside, which is left out. Ask for the logo as a PNG.",
            ),
            Skipped::Gradients => tr!(
                es: "El SVG lleva degradados, que quedan fuera. Pide una versión de colores lisos.",
                en: "The SVG has gradients, which are left out. Ask for a version in flat colors.",
            ),
        });
    }
    let empty = found.zones.iter().filter(|zone| zone.bodies == 0);
    let empty = empty.map(|zone| zone.color.as_str()).collect::<Vec<_>>();
    if !empty.is_empty() {
        let empty = empty.join(", ");
        findings.push(tr!(
            es: "Nada del logo queda en {empty}: o no lo usa, o es demasiado fino a este tamaño.",
            en: "Nothing in the logo is left in {empty}: either it does not use it, or it is too thin at this size.",
        ));
    }
    if found.lost_mm2 > 0.0 {
        let lost = found.lost_mm2;
        findings.push(tr!(
            es: "{lost:.1} mm² del logo son más finos que 0.8 mm a este tamaño y quedan fuera: se pierden líneas o letras finas. Hazlo más ancho o pregunta si se puede quitar ese detalle.",
            en: "{lost:.1} mm² of the logo are thinner than 0.8 mm at this size and are left out: thin lines or letters are lost. Make it wider, or ask whether that detail can go.",
        ));
    }
    if found
        .pixels_per_mm
        .is_some_and(|sharp| sharp < SHARP_PIXELS_PER_MM)
    {
        findings.push(tr!(
            es: "La imagen tiene pocos píxeles para este tamaño y los bordes saldrán bastos. Pide una más grande o un SVG.",
            en: "The picture has few pixels for this size and the edges will look rough. Ask for a larger one or an SVG.",
        ));
    }
    if req.colors.is_empty() && found.tones.len() > found.zones.len() {
        findings.push(tr!(
            es: "Tiene {} tonos, como una foto o un degradado, y solo se usan los {} principales. Acuerda con la persona pocos colores y pásalos en colors.",
            en: "It has {} tones, like a photo or a gradient, and only the main {} are used. Agree on a few colors with the person and pass them in colors.",
            found.tones.len(),
            found.zones.len(),
        ));
    }
    findings
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Language;
    use crate::cad_server::tests::FakeCad;
    use crate::lang::use_in_this_thread;

    const ANSWER: &str = r##"{"size_mm": [60, 27.9], "background": "#FFFFFF", "tones": ["#1F4E79", "#D9822B"],
        "zones": [{"color": "#1F4E79", "bodies": 5, "area_mm2": 466.5}, {"color": "#D9822B", "bodies": 1, "area_mm2": 75.5}],
        "lost_mm2": 0.0, "pixels_per_mm": 9.3, "skipped": []}"##;

    fn request(path: &Path) -> LogoRequest {
        LogoRequest {
            path: path.into(),
            width_mm: 60.0,
            colors: Vec::new(),
            keep_background: false,
        }
    }

    fn found(change: impl FnOnce(&mut Found)) -> Found {
        let mut found = serde_json::from_str(ANSWER).unwrap();
        change(&mut found);
        found
    }

    #[tokio::test]
    async fn the_answer_of_the_script_reaches_the_report() {
        let cad = FakeCad::new();
        let logo = cad.root.path().join("logo.png");
        fs::write(&logo, "png").unwrap();
        fs::write(cad.root.path().join("logo.answer"), ANSWER).unwrap();
        let session = cad.session().await;
        let answer = ask(&cad.toolchain, &request(&logo), session.watch().path()).await;
        session.close().await.unwrap();
        let report = read(answer.unwrap(), &request(&logo)).unwrap();
        assert_eq!(report.size_mm, [60.0, 27.9]);
        assert_eq!(report.background.as_deref(), Some("#FFFFFF"));
        assert_eq!(
            report.zones.iter().map(|zone| zone.bodies).sum::<usize>(),
            6
        );
        assert!(report.findings.is_empty(), "{:?}", report.findings);
    }

    #[test]
    fn each_problem_of_the_drawing_is_said_and_only_then() {
        let _language = use_in_this_thread(Language::Es);
        let said = |change: fn(&mut Found)| {
            let list = findings(&found(change), &request(Path::new("logo.svg")));
            assert_eq!(list.len(), 1, "{list:?}");
            list[0].clone()
        };
        assert!(said(|f| f.skipped = vec![Skipped::Text]).contains("texto sin convertir"));
        assert!(said(|f| f.skipped = vec![Skipped::Pictures]).contains("imagen dentro"));
        assert!(said(|f| f.skipped = vec![Skipped::Gradients]).contains("degradados"));
        assert!(said(|f| f.zones[1].bodies = 0).contains("#D9822B"));
        assert!(said(|f| f.lost_mm2 = 5.6).starts_with("5.6 mm²"));
        assert!(said(|f| f.pixels_per_mm = Some(1.0)).contains("pocos píxeles"));
        assert!(said(|f| f.tones.push("#000000".into())).contains("3 tonos"));

        let chosen = LogoRequest {
            colors: vec!["#1F4E79".into(), "#D9822B".into()],
            ..request(Path::new("logo.svg"))
        };
        let photo = found(|f| f.tones.push("#000000".into()));
        assert!(findings(&photo, &chosen).is_empty());
    }

    #[test]
    fn a_wrong_request_stops_before_opening_cad() {
        let logo = tempfile::NamedTempFile::new().unwrap();
        let good = request(logo.path());
        assert!(validate(&good).is_ok());
        for width_mm in [0.0, -5.0, 256.1, f64::NAN, f64::INFINITY] {
            let req = LogoRequest {
                width_mm,
                ..good.clone()
            };
            assert!(validate(&req).is_err(), "{width_mm}");
        }
        let colors = vec!["azul".into()];
        assert!(
            validate(&LogoRequest {
                colors,
                ..good.clone()
            })
            .is_err()
        );
        let missing = validate(&request(Path::new("no/existe.png"))).unwrap_err();
        assert!(missing.message.contains("existe.png"), "{missing}");
    }

    #[test]
    fn a_file_with_nothing_to_print_says_why() {
        for language in Language::ALL {
            let _language = use_in_this_thread(language);
            for reason in ["logo_unreadable", "logo_empty"] {
                let answer = format!("{{\"unusable\": \"{reason}\"}}");
                let answer = serde_json::from_str(&answer).unwrap();
                let error = read(answer, &request(Path::new("logo.png"))).unwrap_err();
                assert!(error.message.starts_with("logo.png"), "{error}");
                assert!(error.remedy.contains("PNG"), "{error}");
            }
        }
    }
}

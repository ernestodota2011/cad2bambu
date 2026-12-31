use std::path::Path;
use std::time::Duration;

use cad2bambu_core::{is_cad_prepared, tr};
use cad2bambu_setup::cad_tool::CAD_STEP_ID;
use cad2bambu_setup::preflight::{
    SystemProbe, check_bambu_firstguide, check_bambu_studio_p2s, check_bundled_tools,
    check_system_disk, check_vcredist_x64,
};
use serde::{Deserialize, Serialize};

const CAD_ANSWER_LIMIT: Duration = Duration::from_secs(20);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Component {
    Colors,
    Designer,
    BambuStudio,
    Disk,
}

#[derive(Debug, PartialEq, Serialize)]
pub struct ComponentStatus {
    pub ready: bool,
    /// Qué falta y cómo se arregla. Vacío cuando está bien.
    pub problem: Option<String>,
    pub steps: Vec<String>,
}

impl ComponentStatus {
    fn ready() -> Self {
        Self {
            ready: true,
            problem: None,
            steps: Vec::new(),
        }
    }

    fn missing(problem: String, step: String) -> Self {
        Self {
            ready: false,
            problem: Some(problem),
            steps: vec![step],
        }
    }
}

/// De las comprobaciones solo se toma si pasan. Sus textos llevan rutas y órdenes, que sirven en la
/// consola de `setup`; la ventana dice lo que la persona puede hacer desde ella.
pub fn check(probe: &dyn SystemProbe, install_dir: &Path, component: Component) -> ComponentStatus {
    match component {
        Component::Disk => disk(probe, install_dir),
        Component::BambuStudio => bambu_studio(probe),
        Component::Colors | Component::Designer => bundled(probe, install_dir, component),
    }
}

fn disk(probe: &dyn SystemProbe, install_dir: &Path) -> ComponentStatus {
    if check_system_disk(probe, install_dir).passed {
        return ComponentStatus::ready();
    }
    let os = probe.os_info();
    if !os.is_windows_10_or_11 || os.arch != "x86_64" {
        return ComponentStatus::missing(
            tr!(
                es: "cad2bambu necesita Windows 10 u 11 de 64 bits con procesador Intel o AMD, y esta PC no los tiene.",
                en: "cad2bambu needs 64-bit Windows 10 or 11 with an Intel or AMD processor, and this PC does not have that.",
            ),
            tr!(
                es: "Instálalo en otra PC que sí los tenga.",
                en: "Install it on another PC that does.",
            ),
        );
    }
    match probe.free_disk_bytes(install_dir) {
        Ok(_) => ComponentStatus::missing(
            tr!(
                es: "Queda poco espacio en el disco: cad2bambu necesita al menos 2,5 GB libres.",
                en: "The disk is almost full: cad2bambu needs at least 2.5 GB free.",
            ),
            tr!(
                es: "Pulsa «Reparar»: se abre Almacenamiento de Windows, donde puedes borrar archivos temporales. Después cierra cad2bambu y ábrelo otra vez.",
                en: "Press \"Repair\": Windows Storage opens, where you can delete temporary files. Then close cad2bambu and open it again.",
            ),
        ),
        Err(_) => ComponentStatus::missing(
            tr!(
                es: "No se pudo comprobar cuánto espacio libre queda en el disco.",
                en: "The free disk space could not be checked.",
            ),
            tr!(
                es: "Pulsa «Reparar»: se abre Almacenamiento de Windows, donde puedes ver el espacio libre.",
                en: "Press \"Repair\": Windows Storage opens, where you can see the free space.",
            ),
        ),
    }
}

fn bambu_studio(probe: &dyn SystemProbe) -> ComponentStatus {
    let (studio, exe) = check_bambu_studio_p2s(probe);
    if !studio.passed {
        return if exe.is_some() {
            ComponentStatus::missing(
                tr!(
                    es: "Bambu Studio está instalado, pero le falta la información de la impresora P2S o está dañada.",
                    en: "Bambu Studio is installed, but the information for the P2S printer is missing or damaged.",
                ),
                tr!(
                    es: "Abre Bambu Studio, actualízalo y ciérralo. Después pulsa «Reparar» para comprobarlo otra vez.",
                    en: "Open Bambu Studio, update it and close it. Then press \"Repair\" to check it again.",
                ),
            )
        } else if studio.auto_install_cmd.is_none() {
            // Con una ubicación puesta a mano, `setup` no instala nada.
            set_by_hand(tr!(
                es: "En los ajustes avanzados de esta PC se indicó dónde está Bambu Studio, y ahí no está.",
                en: "The advanced settings of this PC say where Bambu Studio is, and it is not there.",
            ))
        } else {
            ComponentStatus::missing(
                tr!(
                    es: "Bambu Studio no está instalado en esta PC.",
                    en: "Bambu Studio is not installed on this PC.",
                ),
                tr!(
                    es: "Pulsa «Reparar» y acepta cuando la ventana negra te pregunte: se instala solo. Hace falta internet.",
                    en: "Press \"Repair\" and accept when the black window asks you: it installs by itself. It needs the internet.",
                ),
            )
        };
    }
    if !check_vcredist_x64(probe).passed {
        return ComponentStatus::missing(
            tr!(
                es: "A Windows le falta un componente de Microsoft que Bambu Studio necesita para abrir.",
                en: "Windows is missing a Microsoft component that Bambu Studio needs in order to open.",
            ),
            tr!(
                es: "Pulsa «Reparar» y acepta cuando la ventana negra te pregunte: se instala solo. Hace falta internet.",
                en: "Press \"Repair\" and accept when the black window asks you: it installs by itself. It needs the internet.",
            ),
        );
    }
    if !check_bambu_firstguide(probe).passed {
        return ComponentStatus::missing(
            tr!(
                es: "Faltan los primeros pasos de Bambu Studio.",
                en: "The first steps of Bambu Studio are not done.",
            ),
            tr!(
                es: "Abre Bambu Studio desde el menú Inicio, acepta los términos, elige tu región y la impresora Bambu Lab P2S, y termina su asistente. Después pulsa «Reparar» para comprobarlo.",
                en: "Open Bambu Studio from the Start menu, accept the terms, choose your region and the Bambu Lab P2S printer, and finish its setup wizard. Then press \"Repair\" to check it.",
            ),
        );
    }
    ComponentStatus::ready()
}

fn bundled(probe: &dyn SystemProbe, install_dir: &Path, component: Component) -> ComponentStatus {
    let repairs = check_bundled_tools(probe, install_dir).repairs;
    // `packaged_tools` es lo que trae el instalador; el otro arreglo posible es cad.
    let packaged = repairs.iter().any(|repair| repair.id == "packaged_tools");
    if component == Component::Colors {
        return if packaged {
            reinstall()
        } else {
            ComponentStatus::ready()
        };
    }
    match repairs.iter().find(|repair| repair.id == CAD_STEP_ID) {
        None => ComponentStatus::ready(),
        Some(cad) if cad.auto_install_cmd.is_some() => ComponentStatus::missing(
            damaged_part(),
            tr!(
                es: "Pulsa «Reparar»: se descarga y se instala sola. Hace falta internet y tarda unos minutos.",
                en: "Press \"Repair\": it downloads and installs by itself. It needs the internet and takes a few minutes.",
            ),
        ),
        // Sin una pieza del instalador, `setup` no puede descargar cad.
        Some(_) if packaged => reinstall(),
        Some(_) => set_by_hand(tr!(
            es: "En los ajustes avanzados de esta PC se indicó otra copia del motor de diseño, y no funciona.",
            en: "The advanced settings of this PC point to another copy of the design engine, and it does not work.",
        )),
    }
}

fn damaged_part() -> String {
    tr!(
        es: "Falta una parte de cad2bambu o está dañada.",
        en: "A part of cad2bambu is missing or damaged.",
    )
}

fn reinstall() -> ComponentStatus {
    ComponentStatus::missing(
        damaged_part(),
        tr!(
            es: "Vuelve a ejecutar el instalador de cad2bambu: la repone y conserva tus piezas, conexiones y ajustes.",
            en: "Run the cad2bambu installer again: it puts it back and keeps your parts, connections and settings.",
        ),
    )
}

fn set_by_hand(problem: String) -> ComponentStatus {
    ComponentStatus::missing(
        problem,
        tr!(
            es: "Pide ayuda a quien lo configuró. Si pulsas «Reparar», la ventana negra muestra los detalles.",
            en: "Ask whoever set it up for help. If you press \"Repair\", the black window shows the details.",
        ),
    )
}

/// `cad` puede estar instalado y todavía sin las piezas que descarga la primera vez.
pub async fn with_downloads(status: ComponentStatus) -> ComponentStatus {
    if !status.ready {
        return status;
    }
    match tokio::time::timeout(CAD_ANSWER_LIMIT, is_cad_prepared()).await {
        Ok(true) => status,
        Ok(false) => not_downloaded(),
        Err(_) => no_answer(),
    }
}

fn not_downloaded() -> ComponentStatus {
    ComponentStatus::missing(
        tr!(
            es: "Falta terminar la descarga del motor de diseño.",
            en: "The design engine download is not finished.",
        ),
        tr!(
            es: "Pulsa «Reparar» y acepta cuando la ventana negra te pregunte. Hace falta internet y tarda unos minutos.",
            en: "Press \"Repair\" and accept when the black window asks you. It needs the internet and takes a few minutes.",
        ),
    )
}

fn no_answer() -> ComponentStatus {
    ComponentStatus::missing(
        tr!(
            es: "El motor de diseño no respondió en {} segundos.",
            en: "The design engine did not answer within {} seconds.",
            CAD_ANSWER_LIMIT.as_secs(),
        ),
        tr!(
            es: "Pulsa «Reparar» para comprobarlo otra vez.",
            en: "Press \"Repair\" to check it again.",
        ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use cad2bambu_core::Language;
    use cad2bambu_core::lang::use_in_this_thread;
    use cad2bambu_setup::cad_tool::cad_exe;
    use cad2bambu_setup::preflight::{CommandOutput, MockSystemProbe};

    const ALL: [Component; 4] = [
        Component::Colors,
        Component::Designer,
        Component::BambuStudio,
        Component::Disk,
    ];

    fn not_ready(probe: &MockSystemProbe, base: &Path) -> Vec<Component> {
        ALL.into_iter()
            .filter(|component| !check(probe, base, *component).ready)
            .collect()
    }

    #[test]
    fn a_healthy_pc_has_every_component() {
        let base = Path::new(r"C:\cad2bambu");
        let probe = MockSystemProbe::healthy_windows_default(base);
        assert_eq!(not_ready(&probe, base), []);
    }

    #[test]
    fn a_missing_program_only_fails_its_own_component() {
        let base = Path::new(r"C:\cad2bambu");
        for (file, component) in [
            (cad_exe(base), Component::Designer),
            (
                base.join("orca-slicer").join("orca-slicer.exe"),
                Component::Colors,
            ),
            (
                r"C:\Program Files\Bambu Studio\bambu-studio.exe".into(),
                Component::BambuStudio,
            ),
        ] {
            let mut probe = MockSystemProbe::healthy_windows_default(base);
            probe.remove_file(&file);
            assert_eq!(not_ready(&probe, base), [component], "{}", file.display());
            assert!(check(&probe, base, component).problem.is_some());
        }
    }

    type Sabotage = fn(&mut MockSystemProbe, &Path);

    fn failed_answer(stderr: &str) -> CommandOutput {
        CommandOutput {
            success: false,
            status_code: Some(1),
            stdout: String::new(),
            stderr: stderr.into(),
        }
    }

    fn command(exe: &Path) -> String {
        format!("{} --version", exe.display())
    }

    const STUDIO: &str = r"C:\Program Files\Bambu Studio\bambu-studio.exe";
    const CONF: &str = r"C:\Users\Usuario\AppData\Roaming\BambuStudio\BambuStudio.conf";

    /// Cada forma de fallar de cada componente, y si «Reparar» sirve para algo en ella.
    fn failures() -> Vec<(&'static str, Component, bool, Sabotage)> {
        use Component::{BambuStudio, Colors, Designer, Disk};
        vec![
            ("poco espacio", Disk, true, |probe, _| probe.free_bytes = 0),
            ("otro procesador", Disk, false, |probe, _| {
                probe.os.arch = "aarch64".into();
            }),
            ("disco sin consultar", Disk, true, |probe, _| {
                probe.disk_error = Some(r"Get-PSDrive : C:\ is denied".into());
            }),
            ("sin Bambu Studio", BambuStudio, true, |probe, _| {
                probe.remove_file(Path::new(STUDIO));
            }),
            (
                "Bambu Studio indicado a mano",
                BambuStudio,
                true,
                |probe, _| {
                    probe.set_env("CAD2BAMBU_BAMBU_EXE", r"E:\no\bambu-studio.exe");
                },
            ),
            ("perfiles rotos", BambuStudio, true, |probe, _| {
                probe.add_file(
                    r"C:\Program Files\Bambu Studio\resources\profiles\BBL\machine\Bambu Lab P2S 0.4 nozzle.json",
                    "missing fdm_bbl_3dp_001_common",
                );
            }),
            ("sin Visual C++", BambuStudio, true, |probe, _| {
                probe.remove_file(Path::new(r"C:\Windows\System32\msvcp140.dll"));
            }),
            ("sin abrir", BambuStudio, true, |probe, _| {
                probe.remove_file(Path::new(CONF));
            }),
            ("asistente a medias", BambuStudio, true, |probe, _| {
                probe.add_file(CONF, r#"{"firstguide": {"finish": false}}"#);
            }),
            ("ajustes ilegibles", BambuStudio, true, |probe, _| {
                probe.add_file(CONF, "roto");
            }),
            ("sin OrcaSlicer", Colors, false, |probe, base| {
                probe.remove_file(&base.join("orca-slicer").join("orca-slicer.exe"));
            }),
            ("sin licencia", Colors, false, |probe, base| {
                probe.remove_file(&base.join("orca-slicer").join("LICENSE.txt"));
            }),
            ("otro OrcaSlicer", Colors, false, |probe, base| {
                probe.add_file_path(&base.join("orca-slicer").join("orca-slicer.exe"), "2.4.1");
            }),
            ("OrcaSlicer indicado a mano", Colors, false, |probe, _| {
                probe.set_env("CAD2BAMBU_ORCA_EXE", r"E:\no\orca-slicer.exe");
            }),
            ("sin uv", Colors, false, |probe, base| {
                probe.remove_file(&base.join(r"bin\uv.exe"));
            }),
            ("uv no arranca", Colors, false, |probe, base| {
                let uv = command(&base.join("bin").join("uv.exe"));
                probe.set_command_response(&uv, Ok(failed_answer("error: entity not found")));
            }),
            ("sin cad", Designer, true, |probe, base| {
                probe.remove_file(&cad_exe(base));
            }),
            ("cad no arranca", Designer, true, |probe, base| {
                let trampoline = failed_answer("error: uv trampoline failed to spawn");
                probe.set_command_response(&command(&cad_exe(base)), Ok(trampoline));
            }),
            ("cad indicado a mano", Designer, true, |probe, _| {
                probe.set_env("CAD2BAMBU_CAD_EXE", r"D:\no\cad.exe");
            }),
            ("sin cad ni uv", Designer, false, |probe, base| {
                probe.remove_file(&cad_exe(base));
                probe.remove_file(&base.join(r"bin\uv.exe"));
            }),
        ]
    }

    /// Lo que la ventana puede decir en el idioma actual: el caso, la respuesta y si cabe «Reparar».
    fn everything_told() -> Vec<(&'static str, ComponentStatus, bool)> {
        let base = Path::new(r"C:\cad2bambu");
        let checked = failures()
            .into_iter()
            .map(|(name, component, repairable, sabotage)| {
                let mut probe = MockSystemProbe::healthy_windows_default(base);
                sabotage(&mut probe, base);
                (name, check(&probe, base, component), repairable)
            });
        let downloads = [
            ("sin descargas", not_downloaded(), true),
            ("cad no contesta", no_answer(), true),
        ];
        checked.chain(downloads).collect()
    }

    #[test]
    fn the_window_never_shows_commands_variables_or_folders() {
        const TECHNICAL: [&str; 13] = [
            "winget",
            "cad2bambu setup",
            "PowerShell",
            "\\",
            "_",
            "--",
            "://",
            ".exe",
            ".conf",
            ".dll",
            ".json",
            "%",
            "trampoline",
        ];
        for (language, repair) in [(Language::Es, "«Reparar»"), (Language::En, "\"Repair\"")] {
            let _language = use_in_this_thread(language);
            for (name, status, repairable) in everything_told() {
                assert!(!status.ready, "{name}");
                let problem = status.problem.unwrap_or_default();
                assert!(!problem.is_empty(), "{name}");
                assert!(!status.steps.is_empty(), "{name}: {problem}");
                let told = format!("{problem} {}", status.steps.join(" "));
                for technical in TECHNICAL {
                    assert!(!told.contains(technical), "{name}: {technical} en {told}");
                }
                assert_eq!(told.contains(repair), repairable, "{name}: {told}");
                if language == Language::En {
                    assert!(
                        !told.contains(['á', 'é', 'í', 'ó', 'ú', 'ñ', '«']),
                        "{name}: {told}"
                    );
                }
            }
        }
    }
}

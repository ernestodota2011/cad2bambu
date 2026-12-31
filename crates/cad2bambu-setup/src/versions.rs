use cad2bambu_core::tr;
use cad2bambu_core::{CoreError, ErrorCode};
use serde::{Deserialize, Serialize};

pub const BASELINE_VERIFIED_DATE: &str = "2026-12-28";
pub const ORCA_VERSION: &str = "2.5.5";
pub const BAMBU_STUDIO_VERSION: &str = "02.09.02.65";
pub const UV_VERSION: &str = "0.14.0";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComponentVersion {
    pub id: String,
    pub name: String,
    pub version: String,
    pub prerelease: bool,
    pub package_id: Option<String>,
    pub note: Option<String>,
    pub official_url: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StableManifest {
    pub verified_at: String,
    pub bambu_bbl_profile_version: String,
    pub build123d_version: String,
    pub components: Vec<ComponentVersion>,
}

impl StableManifest {
    pub fn verified_baseline() -> Self {
        Self {
            verified_at: BASELINE_VERIFIED_DATE.into(),
            bambu_bbl_profile_version: "02.09.00.89".into(),
            build123d_version: "0.13.0".into(),
            components: vec![
                ComponentVersion {
                    id: "orcaslicer".into(),
                    name: "OrcaSlicer".into(),
                    version: ORCA_VERSION.into(),
                    prerelease: false,
                    package_id: None,
                    note: Some(tr!(
                        es: "Portable con LICENSE.txt GNU AGPLv3",
                        en: "Portable, with its GNU AGPLv3 LICENSE.txt",
                    )),
                    official_url: "https://github.com/OrcaSlicer/OrcaSlicer/releases/tag/v2.5.5"
                        .into(),
                },
                ComponentVersion {
                    id: "bambu_studio".into(),
                    name: "Bambu Studio".into(),
                    version: BAMBU_STUDIO_VERSION.into(),
                    prerelease: false,
                    package_id: Some("Bambulab.Bambustudio".into()),
                    note: Some(tr!(
                        es: "Perfil BBL.json 02.09.00.89",
                        en: "BBL.json profile 02.09.00.89",
                    )),
                    official_url: "https://bambulab.com/en/download/studio".into(),
                },
                ComponentVersion {
                    id: "uv".into(),
                    name: "uv".into(),
                    version: "0.14.0".into(),
                    prerelease: false,
                    package_id: Some("astral-sh.uv".into()),
                    note: None,
                    official_url: "https://docs.astral.sh/uv/getting-started/installation/".into(),
                },
                ComponentVersion {
                    id: "python".into(),
                    name: "Python".into(),
                    version: "3.14.11".into(),
                    prerelease: false,
                    package_id: None,
                    note: Some(tr!(es: "Con build123d 0.13.0", en: "With build123d 0.13.0")),
                    official_url: "https://www.python.org/downloads/".into(),
                },
                ComponentVersion {
                    id: "cad".into(),
                    name: "cad".into(),
                    version: "0.11.30".into(),
                    prerelease: false,
                    package_id: None,
                    note: Some(tr!(
                        es: "Crea las piezas, con la telemetría y las actualizaciones automáticas apagadas",
                        en: "Creates the parts, with telemetry and automatic updates turned off",
                    )),
                    official_url: "https://github.com/earthtojake/text-to-cad".into(),
                },
                ComponentVersion {
                    id: "vcredist_x64".into(),
                    name: "VC++".into(),
                    version: "14.52.37029.0".into(),
                    prerelease: false,
                    package_id: Some("Microsoft.VCRedist.2015+.x64".into()),
                    note: None,
                    official_url: "https://aka.ms/vs/17/release/vc_redist.x64.exe".into(),
                },
                ComponentVersion {
                    id: "claude_desktop".into(),
                    name: "Claude Desktop".into(),
                    version: "19.39161.7".into(),
                    prerelease: false,
                    package_id: Some("Anthropic.Claude".into()),
                    note: None,
                    official_url: "https://claude.ai/download".into(),
                },
                ComponentVersion {
                    id: "claude_cli".into(),
                    name: "Claude Code CLI".into(),
                    version: "2.1.358".into(),
                    prerelease: false,
                    package_id: Some("Anthropic.ClaudeCode".into()),
                    note: None,
                    official_url: "https://docs.anthropic.com/en/docs/claude-code".into(),
                },
                ComponentVersion {
                    id: "openai_desktop".into(),
                    name: "OpenAI ChatGPT Desktop".into(),
                    version: "26.1218.6710.0".into(),
                    prerelease: false,
                    package_id: Some("OpenAI.ChatGPT".into()),
                    note: None,
                    official_url: "https://chatgpt.com/download".into(),
                },
                ComponentVersion {
                    id: "codex_cli".into(),
                    name: "Codex CLI".into(),
                    version: "0.180.0".into(),
                    prerelease: false,
                    package_id: Some("OpenAI.Codex".into()),
                    note: None,
                    official_url: "https://github.com/openai/codex".into(),
                },
                ComponentVersion {
                    id: "antigravity_desktop".into(),
                    name: "Antigravity App".into(),
                    version: "2.43.1".into(),
                    prerelease: false,
                    package_id: Some("Google.Antigravity".into()),
                    note: None,
                    official_url: "https://antigravity.google/download".into(),
                },
                ComponentVersion {
                    id: "agy_cli".into(),
                    name: "AGY CLI".into(),
                    version: "1.6.4".into(),
                    prerelease: false,
                    package_id: Some("Google.AntigravityCLI".into()),
                    note: None,
                    official_url: "https://antigravity.google/cli".into(),
                },
            ],
        }
    }

    pub fn find(&self, id: &str) -> Option<&ComponentVersion> {
        self.components.iter().find(|c| c.id == id)
    }
}

/// Las versiones estables de este catálogo son solo números y puntos. Cada proyecto marca las de
/// prueba a su manera (`0.11.30rc1`, `2.6.0-beta`, `1.0.dev0`), así que no se buscan las marcas.
fn is_stable_version(version: &str) -> bool {
    let is_number = |part: &str| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit());
    version.split('.').all(is_number)
}

pub fn check_blocked_product(
    name: &str,
    version: &str,
    package_id: Option<&str>,
) -> Option<String> {
    let lower_name = name.to_ascii_lowercase();
    let lower_version = version.to_ascii_lowercase();
    let lower_pkg = package_id.unwrap_or("").to_ascii_lowercase();

    if lower_name.contains("bambu connect")
        || lower_name.contains("bambu-connect")
        || lower_name.contains("bambu_connect")
        || lower_pkg.contains("bambuconnect")
        || lower_version == "v2.7.1-beta.12"
        || lower_version == "2.7.1-beta.12"
    {
        return Some(tr!(
            es: "Bambu Connect (v2.7.1-beta.12) está bloqueado por política anti-beta",
            en: "Bambu Connect (v2.7.1-beta.12) is blocked by the no-beta policy",
        ));
    }

    if lower_name.contains("chatgpt beta")
        || lower_name.contains("chatgpt-beta")
        || lower_pkg == "9n8cj4w95tbz"
        || lower_version == "9n8cj4w95tbz"
    {
        return Some(tr!(
            es: "ChatGPT Beta (9N8CJ4W95TBZ) está bloqueado por política anti-beta",
            en: "ChatGPT Beta (9N8CJ4W95TBZ) is blocked by the no-beta policy",
        ));
    }

    None
}

pub fn validate_stable_manifest(manifest: &StableManifest) -> Result<(), CoreError> {
    let mut violations = Vec::new();

    if !is_stable_version(&manifest.bambu_bbl_profile_version) {
        violations.push(tr!(
            es: "perfil BBL.json con etiqueta pre-release prohibida: {}",
            en: "BBL.json profile with a forbidden pre-release tag: {}",
            manifest.bambu_bbl_profile_version,
        ));
    }

    if !is_stable_version(&manifest.build123d_version) {
        violations.push(tr!(
            es: "build123d con etiqueta pre-release prohibida: {}",
            en: "build123d with a forbidden pre-release tag: {}",
            manifest.build123d_version,
        ));
    }

    for component in &manifest.components {
        if component.prerelease {
            violations.push(tr!(
                es: "{} ({}) tiene prerelease = true",
                en: "{} ({}) has prerelease = true",
                component.name,
                component.version,
            ));
        }

        if !is_stable_version(&component.version) {
            violations.push(tr!(
                es: "{} tiene versión pre-release prohibida: {}",
                en: "{} has a forbidden pre-release version: {}",
                component.name,
                component.version,
            ));
        }

        if let Some(reason) = check_blocked_product(
            &component.name,
            &component.version,
            component.package_id.as_deref(),
        ) {
            violations.push(format!(
                "{} ({}): {reason}",
                component.name, component.version
            ));
        }
    }

    if violations.is_empty() {
        Ok(())
    } else {
        Err(CoreError::new(
            ErrorCode::ValidationFailed,
            tr!(
                es: "El catálogo de versiones incumple la guardia anti-beta: {}",
                en: "The version catalog breaks the no-beta policy: {}",
                violations.join("; "),
            ),
            tr!(
                es: "Usa solo versiones estables, escritas con números y puntos, y excluye Bambu Connect y ChatGPT Beta.",
                en: "Use only stable versions, written with numbers and dots, and leave out Bambu Connect and ChatGPT Beta.",
            ),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cad2bambu_core::lang::{Language, use_in_this_thread};

    #[test]
    fn baseline_manifest_passes_anti_beta_guard() {
        let manifest = StableManifest::verified_baseline();
        assert_eq!(manifest.verified_at, "2026-12-28");
        assert_eq!(manifest.bambu_bbl_profile_version, "02.09.00.89");
        assert_eq!(manifest.build123d_version, "0.13.0");
        assert_eq!(manifest.find("orcaslicer").unwrap().version, "2.5.5");
        assert_eq!(
            manifest.find("bambu_studio").unwrap().version,
            "02.09.02.65"
        );
        assert_eq!(manifest.find("uv").unwrap().version, UV_VERSION);
        assert_eq!(manifest.find("python").unwrap().version, "3.14.11");
        assert_eq!(manifest.find("cad").unwrap().version, "0.11.30");
        assert_eq!(
            manifest.find("vcredist_x64").unwrap().version,
            "14.52.37029.0"
        );
        assert_eq!(
            manifest.find("claude_desktop").unwrap().version,
            "19.39161.7"
        );
        assert_eq!(manifest.find("claude_cli").unwrap().version, "2.1.358");
        assert_eq!(
            manifest.find("openai_desktop").unwrap().version,
            "26.1218.6710.0"
        );
        assert_eq!(manifest.find("codex_cli").unwrap().version, "0.180.0");
        assert_eq!(
            manifest.find("antigravity_desktop").unwrap().version,
            "2.43.1"
        );
        assert_eq!(manifest.find("agy_cli").unwrap().version, "1.6.4");
        assert!(validate_stable_manifest(&manifest).is_ok());
    }

    #[test]
    fn rejects_prerelease_tags_and_blocked_products() {
        for tag in [
            "-alpha", "-beta", "-rc", "-dev", "-nightly", "-preview", "a1", "b2", "rc1", ".dev0",
        ] {
            let mut manifest = StableManifest::verified_baseline();
            manifest.components[0].version = format!("2.6.0{tag}");
            let err = validate_stable_manifest(&manifest).unwrap_err();
            assert_eq!(err.code, ErrorCode::ValidationFailed);
        }

        let mut connect = StableManifest::verified_baseline();
        connect.components.push(ComponentVersion {
            id: "bambu_connect".into(),
            name: "Bambu Connect".into(),
            version: "v2.7.1-beta.12".into(),
            prerelease: false,
            package_id: None,
            note: None,
            official_url: "https://bambulab.com".into(),
        });
        for (language, message) in [
            (
                Language::Es,
                "El catálogo de versiones incumple la guardia anti-beta: Bambu Connect tiene \
                 versión pre-release prohibida: v2.7.1-beta.12; Bambu Connect (v2.7.1-beta.12): \
                 Bambu Connect (v2.7.1-beta.12) está bloqueado por política anti-beta",
            ),
            (
                Language::En,
                "The version catalog breaks the no-beta policy: Bambu Connect has a forbidden \
                 pre-release version: v2.7.1-beta.12; Bambu Connect (v2.7.1-beta.12): Bambu \
                 Connect (v2.7.1-beta.12) is blocked by the no-beta policy",
            ),
        ] {
            let _language = use_in_this_thread(language);
            let err = validate_stable_manifest(&connect).unwrap_err();
            assert_eq!(err.message, message);
        }

        let mut chatgpt_beta = StableManifest::verified_baseline();
        chatgpt_beta.components.push(ComponentVersion {
            id: "chatgpt_beta".into(),
            name: "ChatGPT Beta".into(),
            version: "1.0.0".into(),
            prerelease: false,
            package_id: Some("9N8CJ4W95TBZ".into()),
            note: None,
            official_url: "https://apps.microsoft.com/detail/9N8CJ4W95TBZ".into(),
        });
        assert!(validate_stable_manifest(&chatgpt_beta).is_err());
    }
}

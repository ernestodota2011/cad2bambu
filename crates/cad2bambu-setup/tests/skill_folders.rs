use cad2bambu_core::lang::{Language, use_in_this_thread};
use cad2bambu_setup::AgentClientKind::{self, *};
use cad2bambu_setup::mcp_config::{
    McpRegistrationReport, McpRemovalReport, McpTargetPaths, refresh_skill,
    register_mcp_for_clients, unregister_mcp,
};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use tempfile::TempDir;

const SKILL: &str = include_str!("../skill/SKILL.md");
const CLAUDE: &str = ".claude/skills/cad2bambu";
const CODEX: &str = ".agents/skills/cad2bambu";
const ANTIGRAVITY: &str = ".gemini/config/skills/cad2bambu";
/// Nombre y contenido de cada archivo de una carpeta.
type Files<'a> = &'a [(&'a str, &'a [u8])];

const ALL: [AgentClientKind; 6] = [
    ClaudeDesktop,
    ClaudeCli,
    OpenAiDesktop,
    CodexCli,
    AntigravityDesktop,
    AgyCli,
];

/// Una versión anterior con su huella FNV-1a, calculada aparte: si el formato de la marca cambia,
/// las skills ya instaladas dejarían de reconocerse.
const OLDER: &str = "---\nname: cad2bambu\ndescription: Una versión anterior.\n---\n\n<!-- installed by cad2bambu d720119427080e54 -->\n";

struct Profile {
    dir: TempDir,
    home: PathBuf,
}

impl Profile {
    fn new() -> Self {
        let dir = TempDir::new().unwrap();
        let home = dir.path().join("Íñigo Peña");
        fs::create_dir(&home).unwrap();
        fs::write(home.join("cad2bambu.exe"), "").unwrap();
        Self { dir, home }
    }

    fn at(&self, path: &str) -> PathBuf {
        self.home.join(path)
    }

    /// La ruta como la escribe Windows, con un solo tipo de barra.
    fn shown(&self, path: &str) -> String {
        let path: PathBuf = self.at(path).components().collect();
        path.display().to_string()
    }

    fn write(&self, path: &str, contents: impl AsRef<[u8]>) {
        fs::create_dir_all(self.at(path).parent().unwrap()).unwrap();
        fs::write(self.at(path), contents).unwrap();
    }

    fn skill(&self, folder: &str) -> String {
        fs::read_to_string(self.at(folder).join("SKILL.md")).unwrap()
    }

    fn targets(&self) -> McpTargetPaths {
        McpTargetPaths {
            user_home: self.home.clone(),
            claude_json: self.at(".claude.json"),
            claude_desktop_roaming_config: self.at("Roaming/claude_desktop_config.json"),
            claude_msix_configs: vec![],
            codex_config_toml: self.at(".codex/config.toml"),
            antigravity_mcp_json: self.at(".gemini/config/mcp_config.json"),
        }
    }

    fn register(&self, clients: &[AgentClientKind]) -> McpRegistrationReport {
        register_mcp_for_clients(&self.targets(), clients, &self.at("cad2bambu.exe"))
    }

    fn unregister(&self) -> McpRemovalReport {
        unregister_mcp(&self.targets(), &self.at("cad2bambu.exe"))
    }

    /// Unión de NTFS, que no pide permisos de administrador como un enlace simbólico.
    fn junction(&self, link: &str, target: &Path) {
        fs::create_dir_all(self.at(link).parent().unwrap()).unwrap();
        let link = link.replace('/', "\\");
        let made = Command::new("cmd")
            .args(["/D", "/C", "mklink", "/J", &link])
            .arg(target.components().collect::<PathBuf>())
            .current_dir(&self.home)
            .output()
            .unwrap();
        assert!(made.status.success(), "{made:?}");
    }
}

/// Todos los archivos y carpetas que hay debajo, sin seguir enlaces.
fn tree(root: &Path) -> BTreeMap<PathBuf, Option<Vec<u8>>> {
    let mut found = BTreeMap::new();
    let mut pending = vec![root.to_path_buf()];
    while let Some(folder) = pending.pop() {
        for entry in fs::read_dir(folder).unwrap() {
            let entry = entry.unwrap();
            let kind = entry.file_type().unwrap();
            found.insert(
                entry.path(),
                kind.is_file().then(|| fs::read(entry.path()).unwrap()),
            );
            if kind.is_dir() {
                pending.push(entry.path());
            }
        }
    }
    found
}

#[test]
fn every_app_gets_the_skill_once_and_removing_leaves_the_other_skills() {
    let profile = Profile::new();
    profile.write(".claude/skills/otra/SKILL.md", "de la persona");
    let folders = [CLAUDE, CODEX, ANTIGRAVITY].map(|folder| profile.at(folder));

    let installed = profile.register(&ALL);
    assert_eq!(installed.skill_folders, folders);
    assert!(installed.skill_problems.is_empty());
    for folder in [CLAUDE, CODEX, ANTIGRAVITY] {
        let text = profile.skill(folder);
        assert!(text.starts_with(&SKILL.replace("\r\n", "\n")), "{text}");
        assert!(!text.contains('\r'));
    }

    let written = profile.at(CLAUDE).join("SKILL.md");
    let before = fs::metadata(&written).unwrap().modified().unwrap();
    assert_eq!(profile.register(&ALL).skill_folders, folders);
    assert_eq!(fs::metadata(&written).unwrap().modified().unwrap(), before);

    let removed = profile.unregister();
    assert!(removed.problems.is_empty(), "{:?}", removed.problems);
    assert_eq!(removed.skill_folders, folders);
    assert!(folders.iter().all(|folder| !folder.exists()));
    assert!(profile.at(".claude/skills/otra/SKILL.md").is_file());
    assert!(profile.unregister().skill_folders.is_empty());
}

#[test]
fn only_the_apps_that_are_present_get_a_folder() {
    for (client, folder, others) in [
        (ClaudeDesktop, CLAUDE, [".agents", ".gemini"]),
        (CodexCli, CODEX, [".claude", ".gemini"]),
        (AgyCli, ANTIGRAVITY, [".claude", ".agents"]),
    ] {
        let profile = Profile::new();
        let report = profile.register(&[client]);
        assert_eq!(report.skill_folders, [profile.at(folder)]);
        assert!(others.iter().all(|other| !profile.at(other).exists()));
    }
}

#[test]
fn an_older_version_is_updated_and_line_endings_do_not_count_as_changes() {
    for older in [OLDER.to_string(), OLDER.replace('\n', "\r\n")] {
        let profile = Profile::new();
        profile.write(&format!("{CLAUDE}/SKILL.md"), &older);
        let report = profile.register(&[ClaudeCli]);
        assert!(report.skill_problems.is_empty());
        assert_ne!(profile.skill(CLAUDE), older);
        assert!(
            profile
                .skill(CLAUDE)
                .starts_with(&SKILL.replace("\r\n", "\n"))
        );

        profile.write(&format!("{CLAUDE}/SKILL.md"), &older);
        assert_eq!(profile.unregister().skill_folders, [profile.at(CLAUDE)]);
        assert!(!profile.at(CLAUDE).exists());
    }
}

#[test]
fn an_update_refreshes_the_skill_only_where_cad2bambu_put_it() {
    let profile = Profile::new();
    let mine = OLDER.replace("anterior", "mía");
    profile.write(&format!("{CLAUDE}/SKILL.md"), OLDER);
    profile.write(&format!("{CODEX}/SKILL.md"), &mine);

    let report = refresh_skill(&profile.targets());
    assert_eq!(report.skill_folders, [profile.at(CLAUDE)]);
    assert!(
        profile
            .skill(CLAUDE)
            .starts_with(&SKILL.replace("\r\n", "\n"))
    );
    assert_eq!(report.skill_problems.len(), 1);
    assert_eq!(profile.skill(CODEX), mine);
    assert!(!profile.at(ANTIGRAVITY).exists());

    let again = refresh_skill(&profile.targets());
    assert!(again.skill_folders.is_empty());

    profile.write(&format!("{CODEX}/SKILL.md"), "la escribí yo");
    assert!(refresh_skill(&profile.targets()).skill_problems.is_empty());
    assert_eq!(profile.skill(CODEX), "la escribí yo");
}

#[test]
fn a_folder_of_the_person_is_never_written_or_deleted() {
    let changed = OLDER.replace("anterior", "mía");
    let no_mark = OLDER.split("\n\n").next().unwrap();
    let cases: [(Files, usize); 6] = [
        (&[("SKILL.md", b"---\nname: cad2bambu\n---\n")], 0),
        (&[("SKILL.md", no_mark.as_bytes())], 0),
        (&[("SKILL.md", b"\xff\xfe")], 0),
        (&[("notas.txt", b"mis notas")], 0),
        (&[("SKILL.md", changed.as_bytes())], 1),
        (
            &[
                ("SKILL.md", OLDER.as_bytes()),
                ("references/mio.md", b"mio"),
            ],
            1,
        ),
    ];
    for (language, not_installed, not_updated, not_deleted) in [
        (
            Language::Es,
            "no la creó cad2bambu",
            "no se actualizó",
            "no se borró",
        ),
        (
            Language::En,
            "did not create it",
            "was not updated",
            "was not deleted",
        ),
    ] {
        let _language = use_in_this_thread(language);
        for (files, problems_when_removing) in cases {
            let profile = Profile::new();
            for (name, contents) in files {
                profile.write(&format!("{CODEX}/{name}"), contents);
            }
            let before = tree(&profile.at(".agents"));

            let installed = profile.register(&ALL);
            assert_eq!(
                installed.skill_folders,
                [profile.at(CLAUDE), profile.at(ANTIGRAVITY)]
            );
            let [problem] = &installed.skill_problems[..] else {
                panic!("{:?}", installed.skill_problems);
            };
            let expected = if problems_when_removing == 0 {
                not_installed
            } else {
                not_updated
            };
            assert!(problem.message.contains(expected), "{problem}");
            assert!(problem.message.contains(&profile.shown(CODEX)), "{problem}");
            assert_eq!(tree(&profile.at(".agents")), before);

            let removed = profile.unregister();
            assert_eq!(removed.problems.len(), problems_when_removing);
            for problem in &removed.problems {
                assert!(problem.message.contains(not_deleted), "{problem}");
            }
            assert_eq!(tree(&profile.at(".agents")), before);
            assert!(!profile.at(CLAUDE).exists() && !profile.at(ANTIGRAVITY).exists());
        }
    }
}

#[test]
fn a_file_in_place_of_the_folder_is_left_alone_and_an_empty_folder_is_used() {
    let profile = Profile::new();
    profile.write(CLAUDE, "un archivo");
    fs::create_dir_all(profile.at(CODEX)).unwrap();
    let report = profile.register(&[ClaudeCli, CodexCli]);
    assert_eq!(report.skill_folders, [profile.at(CODEX)]);
    assert_eq!(report.skill_problems.len(), 1);
    assert!(profile.unregister().problems.is_empty());
    assert_eq!(fs::read(profile.at(CLAUDE)).unwrap(), b"un archivo");
    assert!(!profile.at(CODEX).exists());
}

#[test]
fn links_between_the_skill_folders_install_and_remove_only_once() {
    for link in [".agents/skills", CODEX] {
        let profile = Profile::new();
        let target = profile.at(&link.replace(".agents", ".claude"));
        fs::create_dir_all(&target).unwrap();
        profile.junction(link, &target);

        for _ in 0..2 {
            let installed = profile.register(&[CodexCli, ClaudeCli]);
            assert_eq!(installed.skill_folders, [profile.at(CLAUDE)]);
            assert!(installed.skill_problems.is_empty(), "{link}");
        }
        assert_eq!(profile.skill(CODEX), profile.skill(CLAUDE));

        let removed = profile.unregister();
        assert_eq!(removed.skill_folders, [profile.at(CLAUDE)]);
        assert!(removed.problems.is_empty(), "{:?}", removed.problems);
        assert!(!profile.at(CLAUDE).exists());
        let meta = fs::symlink_metadata(profile.at(link)).unwrap();
        assert!(meta.file_type().is_symlink(), "la unión sigue en su sitio");
    }
}

#[test]
fn nothing_is_written_or_deleted_through_a_link_to_another_folder() {
    for link in [".claude", ".claude/skills", CLAUDE] {
        let profile = Profile::new();
        let outside = profile.dir.path().join("fuera");
        let inner = CLAUDE.strip_prefix(link).unwrap().trim_start_matches('/');
        fs::create_dir_all(outside.join(inner)).unwrap();
        profile.junction(link, &outside);

        let before = tree(&outside);
        let installed = profile.register(&[ClaudeCli, CodexCli]);
        assert_eq!(installed.skill_folders, [profile.at(CODEX)]);
        let [problem] = &installed.skill_problems[..] else {
            panic!("{:?}", installed.skill_problems);
        };
        let start = format!("{} ", profile.shown(link));
        assert!(problem.message.starts_with(&start), "{problem}");
        assert_eq!(tree(&outside), before);

        fs::write(outside.join(inner).join("SKILL.md"), OLDER).unwrap();
        let before = tree(&outside);
        let removed = profile.unregister();
        assert_eq!(removed.skill_folders, [profile.at(CODEX)]);
        assert!(removed.problems.is_empty());
        assert_eq!(tree(&outside), before);
    }

    let profile = Profile::new();
    fs::create_dir_all(profile.at(".claude/skills")).unwrap();
    profile.junction(".agents/skills", &profile.at(".claude/skills"));
    let installed = profile.register(&[CodexCli]);
    assert!(installed.skill_folders.is_empty());
    assert_eq!(installed.skill_problems.len(), 1);
    assert!(!profile.at(CLAUDE).exists(), "Claude no está instalado");
}

use std::io;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};

use cad2bambu_core::{CoreError, ErrorCode, tr};

const CREATE_NEW_CONSOLE: u32 = 0x10;
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

fn in_windows(relative: &str) -> PathBuf {
    let root = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
    PathBuf::from(root).join(relative)
}

/// Abre una carpeta, una página o una sección de Configuración con el programa que use Windows.
pub fn open_with_windows(target: &str) -> Result<(), CoreError> {
    started(
        Command::new(in_windows("explorer.exe")).arg(target).spawn(),
        target,
    )
}

pub fn open_file_in(program: &Path, file: &Path) -> Result<(), CoreError> {
    started(
        Command::new(program).arg(file).spawn(),
        &program.display().to_string(),
    )
}

/// `setup` pregunta y muestra el avance, así que necesita su propia consola. La pausa evita que se
/// cierre antes de poder leer lo que falta.
pub fn setup_in_console(cad2bambu_exe: &Path) -> io::Result<Child> {
    Command::new(in_windows(r"System32\cmd.exe"))
        .raw_arg(setup_line(cad2bambu_exe))
        .creation_flags(CREATE_NEW_CONSOLE)
        .spawn()
}

fn setup_line(cad2bambu_exe: &Path) -> String {
    format!(r#"/D /C ""{}" setup & pause""#, cad2bambu_exe.display())
}

/// Sin ventana donde contarlo, se usa un cuadro de Windows.
pub fn show_window_error(why: &str) {
    let text = tr!(
        es: "La ventana de cad2bambu no puede abrirse o seguir abierta. Reinicia Windows y ábrela otra vez. Si pasa de nuevo, actualiza el controlador de tu tarjeta gráfica. Tus apps de IA siguen funcionando sin la ventana.",
        en: "The cad2bambu window cannot open or stay open. Restart Windows and open it again. If it happens again, update your graphics card driver. Your AI apps keep working without the window.",
    );
    message_box(&format!("{text}\n\n{why}"));
}

/// GPUI no devuelve sus fallos graves, como quedarse sin gráficos: se detiene. Sin consola, la ventana
/// desaparecería sin decir nada.
pub fn tell_if_it_stops() {
    let window = std::thread::current().id();
    let before = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |stopped| {
        before(stopped);
        if std::thread::current().id() == window {
            show_window_error(stopped.payload_as_str().unwrap_or_default());
        }
    }));
}

pub fn show_updating() {
    message_box(&tr!(
        es: "cad2bambu se está actualizando. Su ventana se abre sola al terminar. Si el instalador te pregunta algo, contéstale.",
        en: "cad2bambu is being updated. Its window opens by itself when it is done. If the installer asks you something, answer it.",
    ));
}

fn message_box(text: &str) {
    let shown = Command::new(in_windows(
        r"System32\WindowsPowerShell\v1.0\powershell.exe",
    ))
    .args([
        "-NoProfile",
        "-NonInteractive",
        "-Command",
        "Add-Type -AssemblyName System.Windows.Forms; [void][System.Windows.Forms.MessageBox]::Show($env:CAD2BAMBU_TEXT, 'cad2bambu')",
    ])
    .env("CAD2BAMBU_TEXT", text)
    .creation_flags(CREATE_NO_WINDOW)
    .status();
    if let Err(err) = shown {
        eprintln!("{text}\n{err}");
    }
}

fn started(result: io::Result<Child>, what: &str) -> Result<(), CoreError> {
    result.map(drop).map_err(|why| not_started(what, &why))
}

pub fn not_started(what: &str, why: &io::Error) -> CoreError {
    CoreError::new(
        ErrorCode::ConfigError,
        tr!(es: "Windows no pudo abrir {what}: {why}", en: "Windows could not open {what}: {why}"),
        tr!(es: "Ábrelo tú desde Windows.", en: "Open it yourself from Windows."),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_setup_line_survives_spaces_in_the_folder() {
        assert_eq!(
            setup_line(Path::new(r"C:\Ana María\cad2bambu.exe")),
            r#"/D /C ""C:\Ana María\cad2bambu.exe" setup & pause""#
        );
    }
}

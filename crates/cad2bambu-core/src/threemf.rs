use crate::{CoreError, ErrorCode, tr};
use quick_xml::XmlVersion;
use quick_xml::events::BytesStart;
use std::fs;
use std::io::{Read, Write};
use std::path::Path;
use tempfile::NamedTempFile;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

pub(crate) const ROOT_MODEL_ENTRY: &str = "3D/3dmodel.model";
pub(crate) const PROJECT_SETTINGS_ENTRY: &str = "Metadata/project_settings.config";
pub(crate) const MODEL_SETTINGS_ENTRY: &str = "Metadata/model_settings.config";

pub(crate) fn open_3mf(path: &Path) -> Result<ZipArchive<fs::File>, CoreError> {
    let file = fs::File::open(path).map_err(|e| {
        CoreError::new(
            ErrorCode::IoError,
            tr!(es: "No se pudo abrir {}: {e}", en: "Could not open {}: {e}", path.display()),
            tr!(
                es: "Verifica que el archivo 3MF exista y sea legible.",
                en: "Check that the 3MF file exists and can be read.",
            ),
        )
    })?;
    ZipArchive::new(file).map_err(|e| {
        CoreError::new(
            ErrorCode::ArchiveError,
            tr!(
                es: "Archivo 3MF inválido en {}: {e}",
                en: "Invalid 3MF file at {}: {e}",
                path.display(),
            ),
            tr!(es: "Vuelve a generar el archivo.", en: "Generate the file again."),
        )
    })
}

/// Copia un 3MF entrada por entrada; `edit` devuelve el contenido nuevo o `None` para omitirla.
pub(crate) fn rewrite_3mf(
    src: &Path,
    dst: &Path,
    extra: &[(&str, &str)],
    mut edit: impl FnMut(&str, Vec<u8>) -> Result<Option<Vec<u8>>, CoreError>,
) -> Result<(), CoreError> {
    let mut zin = open_3mf(src)?;
    write_atomic(dst, |out| {
        let mut zout = ZipWriter::new(out);
        let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        let mut put = |name: &str, bytes: &[u8]| -> Result<(), CoreError> {
            zout.start_file(name, options).map_err(|e| zip_err(&e))?;
            zout.write_all(bytes).map_err(io_err)
        };
        for index in 0..zin.len() {
            let mut entry = zin.by_index(index).map_err(|e| zip_err(&e))?;
            let name = entry.name().map_err(|e| zip_err(&e))?.into_owned();
            let mut bytes = Vec::new();
            entry.read_to_end(&mut bytes).map_err(io_err)?;
            if let Some(bytes) = edit(&name, bytes)? {
                put(&name, &bytes)?;
            }
        }
        for (name, text) in extra {
            put(name, text.as_bytes())?;
        }
        zout.finish().map_err(|e| zip_err(&e))?;
        Ok(())
    })
}

pub(crate) fn atomic_copy(src: &Path, dst: &Path) -> Result<(), CoreError> {
    let mut src_file = fs::File::open(src).map_err(io_err)?;
    write_atomic(dst, |out| {
        std::io::copy(&mut src_file, out).map_err(io_err)?;
        Ok(())
    })
}

pub(crate) fn write_atomic(
    dst: &Path,
    fill: impl FnOnce(&mut fs::File) -> Result<(), CoreError>,
) -> Result<(), CoreError> {
    let parent = dst.parent().ok_or_else(|| {
        CoreError::new(
            ErrorCode::IoError,
            tr!(
                es: "Ruta destino sin carpeta padre: {}",
                en: "The destination path has no parent folder: {}",
                dst.display(),
            ),
            tr!(es: "Proporciona una ruta de salida válida.", en: "Give a valid output path."),
        )
    })?;
    fs::create_dir_all(parent).map_err(io_err)?;
    let mut tmp = NamedTempFile::new_in(parent).map_err(io_err)?;
    fill(tmp.as_file_mut())?;
    tmp.as_file().sync_all().map_err(io_err)?;
    tmp.persist(dst).map_err(|e| {
        CoreError::new(
            ErrorCode::IoError,
            tr!(
                es: "No se pudo guardar {}: {}",
                en: "Could not save {}: {}",
                dst.display(),
                e.error,
            ),
            tr!(
                es: "Cierra cualquier aplicación que bloquee el archivo destino.",
                en: "Close any application that is using the destination file.",
            ),
        )
    })?;
    Ok(())
}

pub(crate) fn read_zip_string(
    zin: &mut ZipArchive<fs::File>,
    entry_name: &str,
) -> Result<String, CoreError> {
    read_zip_string_opt(zin, entry_name)?.ok_or_else(|| {
        CoreError::new(
            ErrorCode::ArchiveError,
            tr!(
                es: "Falta '{entry_name}' dentro del archivo 3MF.",
                en: "'{entry_name}' is missing from the 3MF file.",
            ),
            tr!(
                es: "Asegúrate de usar un archivo 3MF completo.",
                en: "Make sure you use a complete 3MF file.",
            ),
        )
    })
}

pub(crate) fn read_zip_string_opt(
    zin: &mut ZipArchive<fs::File>,
    entry_name: &str,
) -> Result<Option<String>, CoreError> {
    let Ok(mut entry) = zin.by_name(entry_name) else {
        return Ok(None);
    };
    let mut text = String::new();
    entry.read_to_string(&mut text).map_err(|e| {
        CoreError::new(
            ErrorCode::ArchiveError,
            tr!(
                es: "Error al leer '{entry_name}' como UTF-8: {e}",
                en: "Could not read '{entry_name}' as UTF-8: {e}",
            ),
            tr!(es: "El archivo 3MF puede estar dañado.", en: "The 3MF file may be damaged."),
        )
    })?;
    Ok(Some(text))
}

pub(crate) fn xml_attr(e: &BytesStart<'_>, key: &str) -> Result<Option<String>, CoreError> {
    for attr in e.attributes() {
        let attr = attr.map_err(|err| {
            CoreError::new(
                ErrorCode::ArchiveError,
                tr!(
                    es: "Error leyendo atributo XML: {err}",
                    en: "Could not read an XML attribute: {err}",
                ),
                tr!(
                    es: "Verifica la integridad del archivo 3MF.",
                    en: "Check that the 3MF file is not damaged.",
                ),
            )
        })?;
        if attr.key.as_ref() == key {
            let val = attr
                .normalized_value(XmlVersion::Implicit1_0)
                .map_err(|err| {
                    CoreError::new(
                        ErrorCode::ArchiveError,
                        tr!(
                            es: "Error decodificando atributo XML: {err}",
                            en: "Could not decode an XML attribute: {err}",
                        ),
                        tr!(
                            es: "Verifica la codificación UTF-8.",
                            en: "Check that the file is encoded in UTF-8.",
                        ),
                    )
                })?;
            return Ok(Some(val.into_owned()));
        }
    }
    Ok(None)
}

pub(crate) fn invalid_xml(entry: &str, e: &quick_xml::Error) -> CoreError {
    CoreError::new(
        ErrorCode::ArchiveError,
        tr!(es: "XML inválido en {entry}: {e}", en: "Invalid XML in {entry}: {e}"),
        tr!(es: "Vuelve a generar el archivo 3MF.", en: "Generate the 3MF file again."),
    )
}

pub(crate) fn io_err(err: std::io::Error) -> CoreError {
    CoreError::new(
        ErrorCode::IoError,
        tr!(es: "Error de entrada/salida: {err}", en: "Input/output error: {err}"),
        tr!(
            es: "Verifica permisos y espacio en disco.",
            en: "Check the permissions and the free disk space.",
        ),
    )
}

fn zip_err(err: &zip::result::ZipError) -> CoreError {
    CoreError::new(
        ErrorCode::ArchiveError,
        tr!(
            es: "Error al reescribir el archivo 3MF: {err}",
            en: "Could not rewrite the 3MF file: {err}",
        ),
        tr!(
            es: "Verifica espacio en disco y que el archivo no esté dañado.",
            en: "Check the free disk space and that the file is not damaged.",
        ),
    )
}

#[cfg(test)]
pub(crate) fn write_zip(path: &Path, entries: &[(&str, &[u8])]) {
    let mut zip = ZipWriter::new(fs::File::create(path).unwrap());
    for (name, data) in entries {
        zip.start_file(*name, SimpleFileOptions::default()).unwrap();
        zip.write_all(data).unwrap();
    }
    zip.finish().unwrap();
}

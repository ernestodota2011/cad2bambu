//! El borde que sujeta a la placa las esquinas de una pieza larga. El automático de Bambu Studio solo
//! mira lo alta y estrecha que es: a una placa de 200 mm no le pone ninguno, ni siquiera en ABS.

use crate::PrinterSpec;
use crate::placement::{DesignBody, footprint};

/// Con menos no sujeta.
const NARROWEST_MM: f64 = 3.0;
/// Hueco que queda libre hasta el final de la placa.
const MARGIN_MM: f64 = 1.0;

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Brim {
    NotNeeded,
    /// Le hace falta y no cabe en la placa.
    NoRoom,
    Width(f64),
}

pub(crate) fn brim_for(design: &[DesignBody], printer: &PrinterSpec) -> Brim {
    let Some((longest_safe, width)) = limits(printer.material()) else {
        return Brim::NotNeeded;
    };
    let footprint = footprint(design);
    if footprint.longest_contact <= longest_safe {
        return Brim::NotNeeded;
    }
    let [x, y] = footprint.size;
    let room = (printer.bed_width_mm - x).min(printer.bed_depth_mm - y) / 2.0 - MARGIN_MM;
    let width = width.min(room.floor());
    if width >= NARROWEST_MM {
        Brim::Width(width)
    } else {
        Brim::NoRoom
    }
}

/// Lo más largo que se apoya sin borde, que es la longitud con la que Bambu Studio compara cada
/// material (`getThermalLength`), y el ancho del borde a partir de ahí.
fn limits(material: &str) -> Option<(f64, f64)> {
    let is = |kind: &str| material.contains(kind);
    if is("TPU") {
        None
    } else if is("ABS") || is("ASA") {
        Some((100.0, 8.0))
    } else {
        Some((200.0, 5.0))
    }
}

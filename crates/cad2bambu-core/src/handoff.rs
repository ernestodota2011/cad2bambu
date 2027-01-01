//! Lo que la persona tiene que hacer con la pieza entregada, igual en la ventana de la IA y en la consola.

use crate::filaments::{detect, suggested_slot};
use crate::{ConversionDeliverable, tr};

/// Dónde cargar un filamento, para añadirlo a su línea del resumen. Vacío si la pieza es de un color.
pub fn slot_note(deliverable: &ConversionDeliverable, filament_id: u32) -> String {
    if !deliverable.is_multicolor {
        return String::new();
    }
    suggested_slot(filament_id, detect().count)
        .map(|slot| {
            tr!(
                es: ", cárgalo en la ranura {slot} del AMS",
                en: ", load it in AMS slot {slot}",
            )
        })
        .unwrap_or_default()
}

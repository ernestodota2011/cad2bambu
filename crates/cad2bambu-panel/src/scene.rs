//! Dibuja la pieza desde la misma esquina que la placa y a la misma escala.

use std::sync::Arc;

use gpui::RenderImage;
use image::{Frame, RgbaImage};

use crate::model::Model;

/// La placa de la P2S mide 256 × 256 mm.
pub const PLATE_MM: f32 = 256.0;

/// La cámara mira desde la esquina delantera derecha: 30° de lado y 35° hacia abajo.
const SIDE: [f32; 2] = [0.866_025_4, 0.5];
const DOWN: [f32; 2] = [0.819_152, 0.573_576_4];

const SHADOW: u8 = 71;

/// Un punto de la placa visto en pantalla, en milímetros desde el centro de la placa, y su lejanía.
pub fn seen([x, y, z]: [f32; 3]) -> [f32; 3] {
    let (x, y) = (x - PLATE_MM / 2.0, y - PLATE_MM / 2.0);
    let right = x * SIDE[0] + y * SIDE[1];
    let back = y * SIDE[0] - x * SIDE[1];
    [
        right,
        -(back * DOWN[1] + z * DOWN[0]),
        back * DOWN[0] - z * DOWN[1],
    ]
}

/// Dónde cae en la placa la sombra de un punto, con la luz a la izquierda, delante y arriba.
fn shadow([x, y, z]: [f32; 3]) -> [f32; 3] {
    [x + z * 0.45, y + z * 0.25, 0.0]
}

pub struct Drawing {
    pub image: Arc<RenderImage>,
    /// Esquina superior izquierda, en milímetros de pantalla desde el centro de la placa.
    pub corner: [f32; 2],
    pub size: [f32; 2],
}

/// Cuánto ocupa en pantalla la caja que encierra la pieza, en milímetros.
pub fn extent(box_of_part: [[f32; 3]; 2]) -> [[f32; 2]; 2] {
    let corners = (0..8).map(|corner| [0, 1, 2].map(|axis| box_of_part[corner >> axis & 1][axis]));
    around(corners.map(seen))
}

fn around(points: impl Iterator<Item = [f32; 3]>) -> [[f32; 2]; 2] {
    let mut around = [[f32::INFINITY; 2], [f32::NEG_INFINITY; 2]];
    for point in points {
        for side in 0..2 {
            around[0][side] = around[0][side].min(point[side]);
            around[1][side] = around[1][side].max(point[side]);
        }
    }
    around
}

fn corners(model: &Model) -> impl Iterator<Item = [f32; 3]> {
    let triangles = model.bodies.iter().flat_map(|body| &body.triangles);
    triangles.flatten().copied()
}

/// Cómo se dibuja una pieza.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Shot {
    /// Píxeles reales de pantalla por milímetro.
    pub scale: f32,
    /// Hasta qué altura está impresa, en milímetros.
    pub cut: f32,
    /// Puntos por píxel en cada sentido: con uno solo los bordes salen en escalera.
    pub finer: u32,
}

/// El plano por donde se cortó, debajo de un punto de la pantalla.
fn on_cut([across, down]: [f32; 2], cut: f32) -> [f32; 2] {
    let back = -(down + cut * DOWN[0]) / DOWN[1];
    [
        across * SIDE[0] - back * SIDE[1],
        across * SIDE[1] + back * SIDE[0],
    ]
}

/// El relleno que se vería al parar la impresión a esa altura.
fn is_infill([x, y]: [f32; 2]) -> bool {
    const APART: f32 = 5.0;
    const WIDE: f32 = 1.1;
    [x + y, x - y]
        .iter()
        .any(|along| (along * std::f32::consts::FRAC_1_SQRT_2).rem_euclid(APART) < WIDE)
}

pub fn draw(model: &Model, colors: &[[u8; 3]], shot: Shot) -> Drawing {
    let Shot { scale, cut, finer } = shot;
    let cast = |corner| {
        let [x, y, z]: [f32; 3] = corner;
        shadow([x, y, z.min(cut)])
    };
    let extent = around(corners(model).flat_map(|corner| {
        let under = if model.shadow { shadow(corner) } else { corner };
        [seen(corner), seen(under)]
    }));
    let side = |at: usize| ((extent[1][at] - extent[0][at]) * scale).ceil() as u32 + 2;
    let (width, height) = (side(0), side(1));
    let fine = scale * finer as f32;
    let corner = [extent[0][0] - 1.0 / scale, extent[0][1] - 1.0 / scale];
    let at = |point: [f32; 3]| {
        let [x, y, far] = seen(point);
        [(x - corner[0]) * fine, (y - corner[1]) * fine, far]
    };

    let (wide, high) = ((width * finer) as usize, (height * finer) as usize);
    let mut nearest = vec![f32::INFINITY; wide * high];
    let mut pixels = vec![[0u8; 4]; wide * high];
    if model.shadow && cut > 0.0 {
        for triangle in model.bodies.iter().flat_map(|body| &body.triangles) {
            if triangle.iter().all(|corner| corner[2] > cut) {
                continue;
            }
            fill(triangle.map(cast).map(at), wide, high, |place, _| {
                pixels[place] = [0, 0, 0, SHADOW];
            });
        }
    }
    for body in &model.bodies {
        let color = colors.get(body.filament).copied().unwrap_or([128; 3]);
        let inside = [0.58, 1.04].map(|light| color.map(|part| lit(part, light)));
        for triangle in &body.triangles {
            if triangle.iter().all(|corner| corner[2] > cut) {
                continue;
            }
            let (light, faces_us) = light(triangle);
            let outside = color.map(|part| lit(part, light));
            let heights = triangle.map(|corner| corner[2]);
            // Dos cuerpos pegados comparten pared: al cortarlos gana el que se entró por el corte.
            let nearer = if faces_us || cut == f32::INFINITY {
                0.0
            } else {
                0.05
            };
            let flat = triangle.map(at);
            fill(flat, wide, high, |place, parts| {
                let mix = |of: [f32; 3]| parts[0] * of[0] + parts[1] * of[1] + parts[2] * of[2];
                let far = mix(flat.map(|corner| corner[2])) - nearer;
                if far >= nearest[place] || mix(heights) > cut {
                    return;
                }
                nearest[place] = far;
                // Si lo que se ve es una cara por dentro, se entró por el corte.
                let [red, green, blue] = if faces_us || cut == f32::INFINITY {
                    outside
                } else {
                    let screen = [place % wide, place / wide];
                    let screen = [0, 1].map(|at| (screen[at] as f32 + 0.5) / fine + corner[at]);
                    inside[usize::from(is_infill(on_cut(screen, cut)))]
                };
                pixels[place] = [red, green, blue, 255];
            });
        }
    }

    let all = finer * finer;
    let image = RgbaImage::from_fn(width, height, |x, y| {
        let mut sum = [0u32; 4];
        for (down, along) in (0..finer).flat_map(|d| (0..finer).map(move |a| (d, a))) {
            let place = (y * finer + down) as usize * wide + (x * finer + along) as usize;
            let [red, green, blue, cover] = pixels[place].map(u32::from);
            for (total, part) in
                sum.iter_mut()
                    .zip([red * cover, green * cover, blue * cover, cover])
            {
                *total += part;
            }
        }
        let part = |at: usize| (sum[at] / sum[3].max(1)) as u8;
        // GPUI espera azul, verde y rojo, en ese orden.
        [part(2), part(1), part(0), (sum[3] / all) as u8].into()
    });
    Drawing {
        image: Arc::new(RenderImage::new([Frame::new(image)])),
        corner,
        size: [width as f32 / scale, height as f32 / scale],
    }
}

/// La pieza sola, en el tamaño justo para un hueco de `room` píxeles.
pub fn small(mut model: Model, colors: &[[u8; 3]], room: [f32; 2]) -> Arc<RenderImage> {
    model.shadow = false;
    let [low, high] = around(corners(&model).map(seen));
    let fits = (room[0] / (high[0] - low[0])).min(room[1] / (high[1] - low[1]));
    // Un archivo dañado puede traer una pieza sin tamaño.
    let scale = fits.min(100.0);
    let shot = Shot {
        scale,
        cut: f32::INFINITY,
        finer: 2,
    };
    draw(&model, colors, shot).image
}

fn lit(part: u8, light: f32) -> u8 {
    // Por encima de 1 aclara hacia el blanco, para que un filamento negro también muestre su forma.
    let part = f32::from(part);
    let part = if light <= 1.0 {
        part * light
    } else {
        part + (255.0 - part) * (light - 1.0)
    };
    part.round() as u8
}

/// Cuánta luz le da y si la cara mira hacia la cámara.
fn light([a, b, c]: &[[f32; 3]; 3]) -> (f32, bool) {
    let [u, v] = [b, c].map(|corner| [0, 1, 2].map(|at| corner[at] - a[at]));
    let normal = [
        u[1] * v[2] - u[2] * v[1],
        u[2] * v[0] - u[0] * v[2],
        u[0] * v[1] - u[1] * v[0],
    ];
    let long = normal.iter().map(|part| part * part).sum::<f32>().sqrt();
    if long == 0.0 {
        return (1.0, true);
    }
    let toward = normal[0] * -0.41 + normal[1] * -0.23 + normal[2] * 0.88;
    let to_camera =
        normal[0] * SIDE[1] * DOWN[0] - normal[1] * SIDE[0] * DOWN[0] + normal[2] * DOWN[1];
    (0.62 + 0.52 * (toward / long).max(0.0), to_camera > 0.0)
}

fn fill(corners: [[f32; 3]; 3], wide: usize, high: usize, mut paint: impl FnMut(usize, [f32; 3])) {
    let [a, b, c] = corners;
    let area = |p: [f32; 3], q: [f32; 3], x: f32, y: f32| {
        (q[0] - p[0]) * (y - p[1]) - (q[1] - p[1]) * (x - p[0])
    };
    let whole = area(a, b, c[0], c[1]);
    if whole == 0.0 {
        return;
    }
    let range = |at: usize, limit: usize| {
        let low = a[at].min(b[at]).min(c[at]).floor().max(0.0) as usize;
        let high = a[at].max(b[at]).max(c[at]).ceil().max(0.0) as usize;
        low..high.min(limit)
    };
    for row in range(1, high) {
        for column in range(0, wide) {
            let (x, y) = (column as f32 + 0.5, row as f32 + 0.5);
            let parts =
                [area(b, c, x, y), area(c, a, x, y), area(a, b, x, y)].map(|part| part / whole);
            if parts.iter().all(|part| *part >= 0.0) {
                paint(row * wide + column, parts);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model;
    use crate::solids;

    const WHOLE: Shot = Shot {
        scale: 4.0,
        cut: f32::INFINITY,
        finer: 2,
    };

    fn dice() -> Model {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("dados.3mf");
        model::tests::project(&file);
        model::read(&file).unwrap()
    }

    #[test]
    fn the_part_is_drawn_at_the_scale_of_the_plate() {
        let [low, high] = extent(dice().bounds());
        // 10 × 20 mm en la placa y 10 mm de alto, vistos desde la esquina.
        assert!((high[0] - low[0] - (10.0 * SIDE[0] + 20.0 * SIDE[1])).abs() < 0.01);
        let floor = (20.0 * SIDE[0] + 10.0 * SIDE[1]) * DOWN[1];
        assert!((high[1] - low[1] - (floor + 10.0 * DOWN[0])).abs() < 0.01);
    }

    #[test]
    fn each_body_has_the_color_of_its_filament_and_hides_what_is_behind() {
        let drawing = draw(&dice(), &[[255, 0, 0], [0, 0, 200]], WHOLE);
        let bytes = drawing.image.as_bytes(0).unwrap();
        let solid = bytes
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|pixel| pixel[3] == 255);
        let (mut count, mut shades) = (0, std::collections::HashSet::new());
        for pixel in solid {
            count += 1;
            shades.insert(pixel[0]);
            assert!(pixel[0] > pixel[2], "{pixel:?}");
        }
        assert!(count > 1000);
        // Arriba y los dos lados que se ven.
        assert!(shades.len() >= 3);
    }

    /// Cuántos píxeles son de la pieza, sin la sombra.
    fn solid(drawing: &Drawing) -> usize {
        let bytes = drawing.image.as_bytes(0).unwrap();
        let pixels = bytes.as_chunks::<4>().0.iter();
        pixels.filter(|pixel| pixel[3] == 255).count()
    }

    #[test]
    fn a_part_stopped_halfway_is_closed_by_its_infill_and_stays_in_its_place() {
        let colors = [[255, 0, 0], [0, 0, 200]];
        let whole = draw(&dice(), &colors, WHOLE);
        let half = draw(&dice(), &colors, Shot { cut: 5.0, ..WHOLE });
        assert_eq!((half.corner, half.size), (whole.corner, whole.size));
        let (all, some) = (solid(&whole), solid(&half));
        assert!(some < all && some > all / 2, "{some} de {all}");

        let bytes = half.image.as_bytes(0).unwrap();
        let blues = bytes.as_chunks::<4>().0.iter().map(|pixel| pixel[0]);
        let [gap, line] = [0.58, 1.04].map(|light| lit(200, light));
        let count = |of: u8| blues.clone().filter(|blue| *blue == of).count();
        assert!(count(gap) > count(line) && count(line) > 50);
    }

    #[test]
    fn two_bodies_that_touch_are_cut_cleanly() {
        let model = solids::inlaid();
        let colors = [[255, 0, 0], [0, 0, 200]];
        let drawing = draw(&model, &colors, Shot { cut: 5.0, ..WHOLE });
        let bytes = drawing.image.as_bytes(0).unwrap();
        let (wide, pixels) = (
            drawing.image.size(0).width.0 as usize,
            bytes.as_chunks::<4>().0,
        );
        // Detrás de este punto del corte está la pared que comparten.
        let [x, y, _] = seen([128.0 - 4.0, 128.0 + 7.0, 5.0]);
        let [x, y] = [0, 1].map(|at| (([x, y][at] - drawing.corner[at]) * 4.0) as usize);
        for (down, along) in (0..8).flat_map(|down| (0..3).map(move |along| (down, along))) {
            let [blue, _, red, _] = pixels[(y + down - 4) * wide + x + along - 1];
            assert!(blue > 100 && red < 20, "{down} {along}: {blue} {red}");
        }
    }

    #[test]
    fn nothing_is_drawn_before_the_first_layer() {
        let nothing = draw(&dice(), &[], Shot { cut: -0.1, ..WHOLE });
        let bytes = nothing.image.as_bytes(0).unwrap();
        assert!(bytes.iter().all(|byte| *byte == 0));
    }

    #[test]
    fn a_point_of_the_screen_goes_back_to_the_cut() {
        let [x, y, _] = seen([128.0 + 20.0, 128.0 - 7.0, 12.0]);
        let [x, y] = on_cut([x, y], 12.0);
        assert!((x - 20.0).abs() < 0.001 && (y + 7.0).abs() < 0.001);
    }
}

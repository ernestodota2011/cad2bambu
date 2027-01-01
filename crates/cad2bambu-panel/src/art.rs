use std::path::Path;
use std::sync::Arc;

use gpui::prelude::*;
use gpui::{Canvas, Hsla, PathBuilder, Pixels, RenderImage, Rgba, Window, canvas, point, px, rgb};
use image::imageops::{self, FilterType};
use image::{Frame, RgbaImage};

use crate::scene::{PLATE_MM, seen};

/// Lado mayor de las miniaturas: el doble de lo que miden en pantalla, para la escala al 200 %.
const SMALL: u32 = 168;

#[derive(Clone, Copy)]
pub struct Colors {
    pub surface: Hsla,
    pub side: Hsla,
    pub hover: Hsla,
    pub text: Hsla,
    pub soft: Hsla,
    pub outline: Hsla,
    pub plate: Hsla,
    pub plate_edge: Hsla,
    pub ember: Hsla,
    pub ember_text: Hsla,
    pub warning: Hsla,
    pub on_ember: Hsla,
    pub good: Hsla,
}

const fn palette(dark: bool) -> [u32; 13] {
    if dark {
        [
            0x171b1d, 0x101315, 0x1f2527, 0xe9edec, 0xa5afad, 0x6d797b, 0x2b3235, 0x3f494c,
            0xff6b1a, 0xff8d4d, 0xffc14d, 0x1b0b02, 0x8ed6a4,
        ]
    } else {
        [
            0xeff2f1, 0xe0e5e3, 0xd3dad8, 0x1a2022, 0x4d5957, 0x73807d, 0xdde3e1, 0xbcc6c3,
            0xff6b1a, 0xa83a00, 0x855200, 0x1b0b02, 0x1c6a39,
        ]
    }
}

impl Colors {
    pub fn new(dark: bool) -> Self {
        let [
            surface,
            side,
            hover,
            text,
            soft,
            outline,
            plate,
            plate_edge,
            ember,
            ember_text,
            warning,
            on_ember,
            good,
        ] = palette(dark).map(|color| rgb(color).into());
        Self {
            surface,
            side,
            hover,
            text,
            soft,
            outline,
            plate,
            plate_edge,
            ember,
            ember_text,
            warning,
            on_ember,
            good,
        }
    }

    /// Los colores de lo que se dibuja en cada sección, en el orden de `solids::Tone`.
    pub fn of_solids(&self) -> Vec<[u8; 3]> {
        {
            let [ember, darker] = self.strands();
            [ember, darker, self.frame(), self.outline]
        }
        .map(plain)
        .to_vec()
    }

    /// Dos tonos seguidos del mismo filamento, para distinguir un tramo del siguiente.
    pub fn strands(&self) -> [Hsla; 2] {
        [self.ember, rgb(0xd9530a).into()]
    }

    /// Una bobina lleva su color cuando su app está conectada.
    pub fn of_spool(&self, lit: bool) -> Vec<[u8; 3]> {
        let mut colors = self.of_solids();
        if !lit {
            colors[0] = plain(self.outline);
        }
        colors
    }

    fn frame(&self) -> Hsla {
        // Entre la placa y el contorno: se distingue de las dos en ambos temas.
        let [a, b] = [self.plate_edge, self.outline].map(plain);
        paint([0, 1, 2].map(|at| ((u16::from(a[at]) * 2 + u16::from(b[at])) / 3) as u8))
    }
}

/// Cuánto se acerca la cámara a la placa y qué punto queda en el centro.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Camera {
    /// Puntos de la ventana por milímetro.
    pub scale: f32,
    /// En milímetros de pantalla desde el centro de la placa.
    pub center: [f32; 2],
}

impl Camera {
    /// Acerca siempre al mismo ritmo, por eso la escala se multiplica y no se suma.
    pub fn between(self, other: Self, part: f32) -> Self {
        let scale = self.scale * (other.scale / self.scale).powf(part);
        // El punto que no se mueve durante el acercamiento depende de la escala, no del tiempo.
        let moved = if (other.scale - self.scale).abs() < f32::EPSILON {
            part
        } else {
            (1.0 / scale - 1.0 / self.scale) / (1.0 / other.scale - 1.0 / self.scale)
        };
        let center =
            [0, 1].map(|at| self.center[at] + (other.center[at] - self.center[at]) * moved);
        Self { scale, center }
    }

    /// En puntos desde el centro de la escena.
    pub fn at(self, [x, y]: [f32; 2]) -> [f32; 2] {
        [
            (x - self.center[0]) * self.scale,
            (y - self.center[1]) * self.scale,
        ]
    }

    pub fn on_plate(self, place: [f32; 3]) -> [f32; 2] {
        let [x, y, _] = seen(place);
        self.at([x, y])
    }
}

pub struct Pen<'a> {
    pub window: &'a mut Window,
    /// Dónde cae el punto [0, 0].
    pub middle: gpui::Point<Pixels>,
    pub camera: Camera,
}

impl Pen<'_> {
    fn draw(&mut self, mut path: PathBuilder, corners: &[[f32; 2]], closed: bool, color: Hsla) {
        for (index, [x, y]) in corners.iter().enumerate() {
            let place = self.middle + point(px(*x), px(*y));
            if index == 0 {
                path.move_to(place);
            } else {
                path.line_to(place);
            }
        }
        if closed {
            path.close();
        }
        if let Ok(path) = path.build() {
            self.window.paint_path(path, color);
        }
    }

    fn fill(&mut self, corners: &[[f32; 3]], color: Hsla) {
        let corners: Vec<_> = corners.iter().map(|c| self.camera.on_plate(*c)).collect();
        self.draw(PathBuilder::fill(), &corners, true, color);
    }

    /// Un filamento por el aire, con su brillo.
    pub fn strand(&mut self, along: &[[f32; 2]], wide: f32, color: Hsla, shine: Hsla) {
        if along.len() > 1 {
            self.draw(PathBuilder::stroke(px(wide)), along, false, color);
            let above: Vec<_> = along
                .iter()
                .map(|[x, y]| [x - wide * 0.14, y - wide * 0.18])
                .collect();
            self.draw(PathBuilder::stroke(px(wide * 0.26)), &above, false, shine);
        }
    }

    pub fn dashed(&mut self, corners: &[[f32; 2]], wide: f32, dash: f32, color: Hsla) {
        let path = PathBuilder::stroke(px(wide)).dash_array(&[px(dash), px(dash * 0.8)]);
        self.draw(path, corners, true, color);
    }

    pub fn dot(&mut self, [x, y]: [f32; 2], radius: f32, color: Hsla) {
        let corners: Vec<_> = (0..20)
            .map(|side| {
                let (down, across) = (side as f32 / 20.0 * std::f32::consts::TAU).sin_cos();
                [x + across * radius, y + down * radius]
            })
            .collect();
        self.draw(PathBuilder::fill(), &corners, true, color);
    }

    pub fn line(&mut self, from: [f32; 2], to: [f32; 2], wide: f32, color: Hsla) {
        self.draw(PathBuilder::stroke(px(wide)), &[from, to], false, color);
    }

    fn on_plate(&mut self, from: [f32; 2], to: [f32; 2], color: Hsla) {
        let [from, to] = [from, to].map(|[x, y]| self.camera.on_plate([x, y, 0.0]));
        self.line(from, to, 1.0, color);
    }

    /// La placa de la P2S a escala, con una línea cada 32 mm.
    pub fn plate(&mut self, colors: Colors) {
        const THICK: f32 = -3.0;
        let side = PLATE_MM;
        self.fill(
            &[
                [0.0, 0.0, 0.0],
                [side, 0.0, 0.0],
                [side, side, 0.0],
                [side, side, THICK],
                [side, 0.0, THICK],
                [0.0, 0.0, THICK],
            ],
            colors.plate_edge,
        );
        self.fill(
            &[
                [0.0, 0.0, 0.0],
                [side, 0.0, 0.0],
                [side, side, 0.0],
                [0.0, side, 0.0],
            ],
            colors.plate,
        );
        for step in 1..8 {
            let along = step as f32 * side / 8.0;
            self.on_plate([along, 0.0], [along, side], colors.plate_edge);
            self.on_plate([0.0, along], [side, along], colors.plate_edge);
        }
    }

    /// Una cota: la línea medida y un remate corto en cada punta.
    pub fn measure(&mut self, from: [f32; 2], to: [f32; 2], color: Hsla) {
        self.line(from, to, 1.0, color);
        let long = (to[0] - from[0]).hypot(to[1] - from[1]).max(1.0);
        let cap = [
            -(to[1] - from[1]) / long * 4.0,
            (to[0] - from[0]) / long * 4.0,
        ];
        for [x, y] in [from, to] {
            self.line(
                [x - cap[0], y - cap[1]],
                [x + cap[0], y + cap[1]],
                1.0,
                color,
            );
        }
    }
}

/// Un dibujo a mano del tamaño de donde se ponga, con el punto [0, 0] en `middle`.
pub fn drawing(
    middle: [f32; 2],
    camera: Camera,
    draw: impl FnOnce(&mut Pen) + 'static,
) -> Canvas<()> {
    canvas(
        |_, _, _| (),
        move |bounds, (), window, _| {
            draw(&mut Pen {
                window,
                middle: bounds.origin + point(px(middle[0]), px(middle[1])),
                camera,
            });
        },
    )
    .absolute()
    .size_full()
}

/// Una curva hecha de tramos cortos, hasta `part` de su largo.
pub fn curve(ends: [[f32; 2]; 4], part: f32) -> Vec<[f32; 2]> {
    const PIECES: f32 = 60.0;
    let pieces = (PIECES * part).round() as usize;
    (0..=pieces)
        .map(|piece| {
            let t = piece as f32 / PIECES;
            let left = 1.0 - t;
            let weights = [
                left * left * left,
                3.0 * left * left * t,
                3.0 * left * t * t,
                t * t * t,
            ];
            [0, 1].map(|at| (0..4).map(|end| ends[end][at] * weights[end]).sum())
        })
        .collect()
}

/// La vista guardada de una pieza, sin su fondo.
pub fn picture(file: &Path) -> image::ImageResult<Arc<RenderImage>> {
    let mut picture = cut_out(image::open(file)?.to_rgba8());
    let (width, height) = picture.dimensions();
    let factor = f64::from(SMALL) / f64::from(width.max(height));
    if factor < 1.0 {
        let smaller = |side: u32| ((f64::from(side) * factor).round() as u32).max(1);
        picture = imageops::resize(
            &picture,
            smaller(width),
            smaller(height),
            FilterType::Triangle,
        );
    }
    // GPUI espera azul, verde y rojo, en ese orden.
    for pixel in picture.pixels_mut() {
        pixel.0.swap(0, 2);
    }
    Ok(Arc::new(RenderImage::new([Frame::new(picture)])))
}

/// Las vistas traen un fondo liso: se borra desde los bordes.
fn cut_out(mut picture: RgbaImage) -> RgbaImage {
    let (width, height) = picture.dimensions();
    if width == 0 || height == 0 {
        return picture;
    }
    let plain = picture.get_pixel(0, 0).0;
    let sides = (0..width).flat_map(|x| [(x, 0), (x, height - 1)]);
    let mut pending: Vec<(u32, u32)> = sides
        .chain((0..height).flat_map(|y| [(0, y), (width - 1, y)]))
        .collect();
    let mut seen = vec![false; width as usize * height as usize];
    while let Some((x, y)) = pending.pop() {
        let seen = &mut seen[y as usize * width as usize + x as usize];
        let pixel = &mut picture.get_pixel_mut(x, y).0;
        let apart: u32 = (0..3)
            .map(|at| u32::from(pixel[at].abs_diff(plain[at])))
            .sum();
        if *seen || apart > 14 {
            continue;
        }
        *seen = true;
        pixel[3] = 0;
        if x > 0 {
            pending.push((x - 1, y));
        }
        if x + 1 < width {
            pending.push((x + 1, y));
        }
        if y > 0 {
            pending.push((x, y - 1));
        }
        if y + 1 < height {
            pending.push((x, y + 1));
        }
    }
    let left = || picture.enumerate_pixels().filter(|(_, _, p)| p.0[3] != 0);
    let (Some(low_x), Some(high_x)) = (left().map(|p| p.0).min(), left().map(|p| p.0).max()) else {
        return picture;
    };
    let (Some(low_y), Some(high_y)) = (left().map(|p| p.1).min(), left().map(|p| p.1).max()) else {
        return picture;
    };
    let (wide, high) = (high_x - low_x + 1, high_y - low_y + 1);
    imageops::crop_imm(&picture, low_x, low_y, wide, high).to_image()
}

pub fn filament(color: &str) -> Option<[u8; 3]> {
    let digits = color.strip_prefix('#')?.get(..6)?;
    let value = u32::from_str_radix(digits, 16).ok()?;
    let [_, red, green, blue] = value.to_be_bytes();
    Some([red, green, blue])
}

pub fn paint([red, green, blue]: [u8; 3]) -> Hsla {
    rgb(u32::from_be_bytes([0, red, green, blue])).into()
}

pub fn plain(color: Hsla) -> [u8; 3] {
    let color = Rgba::from(color);
    [color.r, color.g, color.b].map(|part| (part * 255.0).round() as u8)
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgba;

    #[test]
    fn the_plain_background_goes_and_a_hole_of_the_same_color_stays() {
        let back = Rgba([240, 240, 240, 255]);
        let part = Rgba([200, 80, 30, 255]);
        let mut view = RgbaImage::from_pixel(20, 16, back);
        for x in 5..12 {
            for y in 4..10 {
                view.put_pixel(x, y, part);
            }
        }
        view.put_pixel(8, 7, back);
        let cut = cut_out(view);
        assert_eq!(cut.dimensions(), (7, 6));
        assert_eq!(*cut.get_pixel(0, 0), part);
        assert_eq!(*cut.get_pixel(3, 3), back);
    }

    #[test]
    fn a_background_that_is_already_clear_is_cut_too() {
        let mut view = RgbaImage::new(8, 8);
        view.put_pixel(3, 4, Rgba([10, 20, 30, 255]));
        assert_eq!(cut_out(view).dimensions(), (1, 1));
    }

    #[test]
    fn a_strand_grows_from_one_end_to_the_other() {
        let ends = [[0.0, 0.0], [0.0, 10.0], [20.0, 10.0], [20.0, 0.0]];
        assert_eq!(curve(ends, 0.0), [[0.0, 0.0]]);
        assert_eq!(curve(ends, 1.0).last(), Some(&[20.0, 0.0]));
        assert_eq!(curve(ends, 0.5).last(), Some(&[10.0, 7.5]));
    }

    #[test]
    fn getting_closer_starts_and_ends_where_it_should() {
        let far = Camera {
            scale: 2.0,
            center: [0.0, 0.0],
        };
        let near = Camera {
            scale: 8.0,
            center: [30.0, -10.0],
        };
        assert_eq!(far.between(near, 0.0), far);
        let end = far.between(near, 1.0);
        assert!((end.scale - 8.0).abs() < 0.001 && (end.center[0] - 30.0).abs() < 0.001);
        assert!((far.between(near, 0.5).scale - 4.0).abs() < 0.001);
    }

    /// Contraste según WCAG.
    fn contrast(a: u32, b: u32) -> f64 {
        let bright = |color: u32| {
            let part = |shift: u32| {
                let part = f64::from(color >> shift & 255) / 255.0;
                if part <= 0.03928 {
                    part / 12.92
                } else {
                    ((part + 0.055) / 1.055).powf(2.4)
                }
            };
            0.2126 * part(16) + 0.7152 * part(8) + 0.0722 * part(0)
        };
        let (a, b) = (bright(a), bright(b));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    #[test]
    fn every_text_can_be_read_in_both_themes() {
        for dark in [false, true] {
            let [
                surface,
                side,
                hover,
                text,
                soft,
                outline,
                plate,
                _,
                ember,
                ember_text,
                warning,
                on_ember,
                good,
            ] = palette(dark);
            for back in [surface, side, hover, plate] {
                assert!(contrast(text, back) >= 4.5, "{dark} {back:06x}");
                assert!(contrast(soft, back) >= 4.5, "{dark} {back:06x}");
            }
            for color in [ember_text, warning, good] {
                assert!(contrast(color, surface) >= 4.5, "{dark} {color:06x}");
            }
            assert!(contrast(ember_text, side) >= 4.5, "{dark}");
            assert!(contrast(on_ember, ember) >= 4.5, "{dark}");
            // El borde de un botón basta con que se distinga.
            assert!(contrast(outline, surface) >= 3.0, "{dark}");
            assert!(contrast(outline, side) >= 3.0, "{dark}");
        }
    }
}

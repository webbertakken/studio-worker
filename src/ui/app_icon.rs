//! The app's mark: a W for worker that is also a person cheering.  Painted from geometry on a
//! 16-unit grid, so the tray, the window and the `.ico` are one drawing, sharp at every size.
//! Only the dot (the head) ever changes colour; the W and its tile never do.

use eframe::egui::{self, pos2, Color32, Pos2, Rect, Shape, Stroke};

/// Side of the grid the mark is drawn on.
const GRID: f32 = 16.0;
const TILE_RADIUS: f32 = 3.6;
const TILE: [f32; 3] = [27.0, 28.0, 32.0];
const W: [[f32; 2]; 5] = [
    [2.75, 4.7],
    [5.4, 12.5],
    [8.0, 8.7],
    [10.6, 12.5],
    [13.25, 4.7],
];
const W_WIDTH: f32 = 2.0;
/// The W's brass, from its top to its foot.
const W_TOP: [f32; 3] = [244.0, 203.0, 128.0];
const W_FOOT: [f32; 3] = [219.0, 160.0, 72.0];
const DOT: [f32; 2] = [8.0, 4.1];
const DOT_RADIUS: f32 = 2.2;

/// The dot when it says nothing about the worker: the window's icon, the program's icon.
pub const DOT_PLAIN: Color32 = Color32::from_rgb(0xF1, 0xEC, 0xE2);

/// Side of the window's icon.
const WINDOW_SIDE: u32 = 256;

/// The mark on its tile, `side` x `side` straight-alpha RGBA, with the dot in `dot`.
pub fn rgba(side: u32, dot: Color32) -> Vec<u8> {
    let unit = GRID / side as f32;
    let dot = [dot.r(), dot.g(), dot.b()].map(f32::from);
    let mut out = Vec::with_capacity((side * side * 4) as usize);
    for y in 0..side {
        for x in 0..side {
            let at = [(x as f32 + 0.5) * unit, (y as f32 + 0.5) * unit];
            let colour = mix(TILE, brass(at[1]), coverage(w_distance(at), unit));
            let colour = mix(colour, dot, coverage(distance(at, DOT) - DOT_RADIUS, unit));
            out.extend(colour.map(|c| c.round() as u8));
            out.push((coverage(tile_distance(at), unit) * 255.0).round() as u8);
        }
    }
    out
}

/// The window's icon, as eframe wants it.
pub fn window_icon() -> egui::IconData {
    egui::IconData {
        rgba: rgba(WINDOW_SIDE, DOT_PLAIN),
        width: WINDOW_SIDE,
        height: WINDOW_SIDE,
    }
}

/// The mark without its tile, for a surface of the window that has its own background.
pub fn shapes(rect: Rect, w: Color32, dot: Color32) -> Vec<Shape> {
    let unit = rect.width() / GRID;
    let at = |[x, y]: [f32; 2]| rect.min + egui::vec2(x, y) * unit;
    let points: Vec<Pos2> = W.map(at).to_vec();
    let radius = W_WIDTH * unit / 2.0;
    let mut shapes: Vec<Shape> = points
        .iter()
        .map(|p| Shape::circle_filled(*p, radius, w))
        .collect();
    shapes.push(Shape::line(points, Stroke::new(W_WIDTH * unit, w)));
    shapes.push(Shape::circle_filled(at(DOT), DOT_RADIUS * unit, dot));
    shapes
}

/// Show the mark at `side` points in the layout.
pub fn show(ui: &mut egui::Ui, side: f32, w: Color32, dot: Color32) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(egui::Vec2::splat(side), egui::Sense::hover());
    ui.painter().extend(shapes(
        Rect::from_min_size(pos2(rect.min.x, rect.min.y), rect.size()),
        w,
        dot,
    ));
    response
}

/// How much of a pixel `unit` wide lies inside an edge `distance` away (negative is inside).
fn coverage(distance: f32, unit: f32) -> f32 {
    (0.5 - distance / unit).clamp(0.0, 1.0)
}

fn mix(under: [f32; 3], over: [f32; 3], amount: f32) -> [f32; 3] {
    std::array::from_fn(|i| under[i] + (over[i] - under[i]) * amount)
}

fn brass(y: f32) -> [f32; 3] {
    let (top, foot) = (W[0][1], W[1][1]);
    mix(W_TOP, W_FOOT, ((y - top) / (foot - top)).clamp(0.0, 1.0))
}

fn distance(a: [f32; 2], b: [f32; 2]) -> f32 {
    let (dx, dy) = (a[0] - b[0], a[1] - b[1]);
    (dx * dx + dy * dy).sqrt()
}

/// Distance to the edge of the W's stroke, its ends and corners round.
fn w_distance(at: [f32; 2]) -> f32 {
    let nearest = W
        .windows(2)
        .map(|leg| {
            let along = [leg[1][0] - leg[0][0], leg[1][1] - leg[0][1]];
            let from = [at[0] - leg[0][0], at[1] - leg[0][1]];
            let t = (from[0] * along[0] + from[1] * along[1])
                / (along[0] * along[0] + along[1] * along[1]);
            let t = t.clamp(0.0, 1.0);
            distance(from, [along[0] * t, along[1] * t])
        })
        .fold(f32::INFINITY, f32::min);
    nearest - W_WIDTH / 2.0
}

fn tile_distance(at: [f32; 2]) -> f32 {
    let half = GRID / 2.0;
    let corner = at.map(|c| (c - half).abs() - (half - TILE_RADIUS));
    let outside = distance(corner.map(|c| c.max(0.0)), [0.0, 0.0]);
    outside + corner[0].max(corner[1]).min(0.0) - TILE_RADIUS
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::tray::TrayVariant;

    const ICO: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/assets/icon/studio-worker.ico");
    const ICO_SIDES: [u32; 6] = [16, 24, 32, 48, 64, 256];

    fn pixel(buf: &[u8], side: u32, x: u32, y: u32) -> [u8; 4] {
        let i = ((y * side + x) * 4) as usize;
        buf[i..i + 4].try_into().unwrap()
    }

    /// The pixel at a point of the 16-unit grid.
    fn at_grid(buf: &[u8], side: u32, [x, y]: [f32; 2]) -> [u8; 4] {
        let scale = side as f32 / GRID;
        pixel(buf, side, (x * scale) as u32, (y * scale) as u32)
    }

    fn png(side: u32) -> Vec<u8> {
        let mut out = std::io::Cursor::new(Vec::new());
        image::RgbaImage::from_raw(side, side, rgba(side, DOT_PLAIN))
            .unwrap()
            .write_to(&mut out, image::ImageFormat::Png)
            .unwrap();
        out.into_inner()
    }

    /// 32-bit bottom-up BGRA with an empty mask: what every Windows reads at small sizes.
    fn dib(side: u32) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend(40u32.to_le_bytes());
        out.extend(side.to_le_bytes());
        out.extend((side * 2).to_le_bytes());
        out.extend(1u16.to_le_bytes());
        out.extend(32u16.to_le_bytes());
        out.extend([0u8; 24]);
        let pixels = rgba(side, DOT_PLAIN);
        for row in pixels.chunks_exact(side as usize * 4).rev() {
            for px in row.as_chunks::<4>().0 {
                out.extend([px[2], px[1], px[0], px[3]]);
            }
        }
        out.extend(vec![0u8; (side.div_ceil(32) * 4 * side) as usize]);
        out
    }

    fn ico() -> Vec<u8> {
        let images = ICO_SIDES.map(|side| (side, if side < 256 { dib(side) } else { png(side) }));
        let mut out = Vec::new();
        out.extend(
            [0u16, 1, images.len() as u16]
                .map(u16::to_le_bytes)
                .concat(),
        );
        let mut offset = 6 + 16 * images.len() as u32;
        for (side, data) in &images {
            // A side of 256 is written as 0.
            out.extend([*side as u8, *side as u8, 0, 0]);
            out.extend([1u16, 32].map(u16::to_le_bytes).concat());
            out.extend((data.len() as u32).to_le_bytes());
            out.extend(offset.to_le_bytes());
            offset += data.len() as u32;
        }
        out.extend(images.into_iter().flat_map(|(_, data)| data));
        out
    }

    #[test]
    fn the_dot_carries_its_colour_and_the_corners_are_clear() {
        for side in [16, 22, 24, 32, 64, 256] {
            let buf = rgba(side, Color32::RED);
            assert_eq!(buf.len(), (side * side * 4) as usize);
            assert_eq!(at_grid(&buf, side, DOT), [255, 0, 0, 255], "{side}");
            assert_eq!(pixel(&buf, side, 0, 0)[3], 0, "{side}");
        }
    }

    #[test]
    fn only_the_dot_changes_between_colours() {
        for side in [16, 32, 64] {
            let (a, b) = (rgba(side, Color32::RED), rgba(side, Color32::GREEN));
            let unit = GRID / side as f32;
            for y in 0..side {
                for x in 0..side {
                    let at = [(x as f32 + 0.5) * unit, (y as f32 + 0.5) * unit];
                    if distance(at, DOT) > DOT_RADIUS + unit {
                        assert_eq!(
                            pixel(&a, side, x, y),
                            pixel(&b, side, x, y),
                            "{side}: {x},{y}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn the_dot_stands_free_of_the_w() {
        let gap = w_distance(DOT) - DOT_RADIUS;
        assert!(gap > 0.8, "{gap}");
    }

    #[test]
    fn the_w_keeps_its_brass_in_every_tray_state() {
        for variant in TrayVariant::ALL {
            let buf = variant.rgba(64);
            let [r, g, b, a] = at_grid(&buf, 64, W[1]);
            assert!(r > g && g > b && r > 200 && a == 255, "{variant:?}");
        }
    }

    #[test]
    fn the_window_icon_is_a_square_the_window_system_can_scale() {
        let icon = window_icon();
        assert_eq!((icon.width, icon.height), (256, 256));
        assert_eq!(icon.rgba.len(), 256 * 256 * 4);
    }

    #[test]
    fn the_rail_mark_stays_inside_its_square() {
        let rect = Rect::from_min_size(pos2(10.0, 20.0), egui::vec2(26.0, 26.0));
        for shape in shapes(rect, Color32::WHITE, Color32::WHITE) {
            assert!(
                rect.contains_rect(shape.visual_bounding_rect()),
                "{shape:?}"
            );
        }
    }

    /// `UPDATE_ICON=1 cargo test the_ico_file` writes the file after a change to the mark.
    #[test]
    fn the_ico_file_is_this_drawing() {
        let expected = ico();
        if std::env::var_os("UPDATE_ICON").is_some() {
            std::fs::write(ICO, &expected).unwrap();
        }
        let file = std::fs::read(ICO).unwrap();
        // Up to the last image, byte for byte; that one is a PNG, compared by its pixels.
        let last = 6
            + 16 * ICO_SIDES.len()
            + ICO_SIDES[..ICO_SIDES.len() - 1]
                .iter()
                .map(|side| dib(*side).len())
                .sum::<usize>();
        let directory_of_last = 6 + 16 * (ICO_SIDES.len() - 1);
        assert!(file[..directory_of_last] == expected[..directory_of_last]);
        assert!(file[6 + 16 * ICO_SIDES.len()..last] == expected[6 + 16 * ICO_SIDES.len()..last]);
        let png = image::load_from_memory(&file[last..]).unwrap().to_rgba8();
        assert_eq!(png.dimensions(), (256, 256));
        assert!(png.into_raw() == rgba(256, DOT_PLAIN));
    }
}

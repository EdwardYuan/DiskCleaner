use crate::model::{View, bytes};
use diskcleaner_core::{i18n::t, trf};
use gtk4::cairo::Context;
use std::f64::consts::TAU;

#[derive(Clone, Copy)]
enum Shape {
    Rect(f64, f64, f64, f64),
    Ring(f64, f64, f64, f64, f64, f64),
}
pub struct Tile {
    pub id: Option<usize>,
    shape: Shape,
    color: usize,
    amount: u128,
}
impl Tile {
    pub fn contains(&self, x: f64, y: f64) -> bool {
        match self.shape {
            Shape::Rect(l, t, w, h) => x >= l && x < l + w && y >= t && y < t + h,
            Shape::Ring(cx, cy, r, s, a, b) => {
                let d = (x - cx).hypot(y - cy);
                let angle = (y - cy).atan2(x - cx).rem_euclid(TAU);
                d >= r && d < s && angle >= a && angle < b
            }
        }
    }
    pub fn tip(&self, v: &View) -> String {
        self.id.map_or_else(
            || {
                trf!(
                    "其他小项 · {}\n请在文件列表中查看",
                    "Other small items · {}\nSee the file list for details",
                    bytes(self.amount)
                )
            },
            |i| v.info(i),
        )
    }
}

struct Layout<'a> {
    v: &'a View,
    mode: u32,
    tiles: Vec<Tile>,
}
impl Layout<'_> {
    fn branch(&mut self, parent: usize, area: Shape, depth: usize) {
        if depth >= 5 {
            return;
        }
        let total = self.v.size(parent);
        if total == 0 {
            return;
        }
        let mut remaining = total;
        let mut offset = 0.;
        for (order, &i) in self.v.children[parent].iter().enumerate() {
            let size = self.v.size(i);
            if size == 0 {
                break;
            }
            let span = match area {
                Shape::Rect(_, _, w, h) => {
                    if self.mode == 0 {
                        w
                    } else {
                        w.max(h)
                    }
                }
                Shape::Ring(_, _, _, s, a, b) => s * (b - a),
            };
            let small = span * size as f64 / (total as f64) < 3. || order >= 128;
            let amount = if small { remaining } else { size };
            let frac = amount as f64 / total as f64;
            let (shape, next) = match area {
                Shape::Rect(x, y, w, h) if self.mode == 0 => {
                    let l = x + offset * w;
                    let width = w * frac;
                    (Shape::Rect(l, y, width, h), Shape::Rect(l, y + h, width, h))
                }
                Shape::Rect(x, y, w, h) => {
                    let (l, t, width, height) = if w >= h {
                        (x + w * offset, y, w * frac, h)
                    } else {
                        (x, y + h * offset, w, h * frac)
                    };
                    (
                        Shape::Rect(l, t, width, height),
                        Shape::Rect(l + 3., t + 21., width - 6., height - 24.),
                    )
                }
                Shape::Ring(x, y, r, s, a, b) => {
                    let l = a + (b - a) * offset;
                    let end = l + (b - a) * frac;
                    (
                        Shape::Ring(x, y, r, s, l, end),
                        Shape::Ring(x, y, s, s + s - r, l, end),
                    )
                }
            };
            self.tiles.push(Tile {
                id: (!small).then_some(i),
                shape,
                color: (order + depth * 3) % 7,
                amount,
            });
            if small {
                break;
            }
            if !matches!(next,Shape::Rect(_,_,w,h) if w<8.||h<8.) {
                self.branch(i, next, depth + 1)
            }
            offset += frac;
            remaining -= size;
        }
    }
}
pub fn layout(v: &View, mode: u32, w: f64, h: f64) -> Vec<Tile> {
    let mut l = Layout {
        v,
        mode,
        tiles: vec![],
    };
    let ring = w.min(h) / 12.;
    let area = match mode {
        0 => Shape::Rect(0., 0., w, h / 5.),
        1 => Shape::Rect(0., 0., w, h),
        _ => Shape::Ring(w / 2., h / 2., ring, ring * 2., 0., TAU),
    };
    l.branch(v.q.scope, area, 0);
    if mode == 0 {
        let bottom = l
            .tiles
            .iter()
            .map(|tile| match tile.shape {
                Shape::Rect(_, y, _, height) => y + height,
                _ => 0.,
            })
            .fold(0., f64::max);
        if bottom > 0. {
            for tile in &mut l.tiles {
                if let Shape::Rect(_, y, _, height) = &mut tile.shape {
                    *y *= h / bottom;
                    *height *= h / bottom;
                }
            }
        }
    }
    l.tiles
}
pub fn draw(c: &Context, v: &View, tiles: &[Tile], selected: Option<usize>) {
    let palette = [
        0x2463ba, 0x047e79, 0x7354b0, 0xb5562d, 0xac4168, 0x42698c, 0x53732c,
    ];
    for tile in tiles {
        let rgb = if tile.id.is_none() {
            0x727782
        } else {
            palette[tile.color]
        };
        c.set_source_rgb(
            ((rgb >> 16) & 255) as f64 / 255.,
            ((rgb >> 8) & 255) as f64 / 255.,
            (rgb & 255) as f64 / 255.,
        );
        c.new_path();
        match tile.shape {
            Shape::Rect(x, y, w, h) => c.rectangle(x, y, w, h),
            Shape::Ring(x, y, r, s, a, b) => {
                c.arc(x, y, s, a, b);
                c.arc_negative(x, y, r, b, a);
                c.close_path()
            }
        }
        let _ = c.fill_preserve();
        c.set_source_rgb(1., 1., 1.);
        c.set_line_width(if selected.is_some() && selected == tile.id {
            4.
        } else {
            1.
        });
        let _ = c.stroke();
        if let Shape::Rect(x, y, w, h) = tile.shape
            && w > 36.
            && h > 16.
        {
            let _ = c.save();
            c.rectangle(x + 4., y, w - 8., h);
            c.clip();
            c.set_font_size(12.);
            c.move_to(x + 6., y + 15.);
            let name = tile
                .id
                .map_or_else(|| t("其他", "Other").into(), |i| v.name(i));
            let mut caption = name;
            let available = w - 12.;
            let fits = |text: &str| {
                c.text_extents(text)
                    .is_ok_and(|e| e.x_advance() <= available)
            };
            let full = format!("{}  {}", caption, bytes(tile.amount));
            if fits(&full) {
                caption = full
            } else if !fits(&caption) {
                while !caption.is_empty() && !fits(&format!("{caption}…")) {
                    caption.pop();
                }
                caption.push('…');
            }
            let _ = c.show_text(&caption);
            let _ = c.restore();
        }
    }
}

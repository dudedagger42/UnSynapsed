//! Decode the Chroma REST arrays into immutable color planes. Clients never
//! provide a USB address, report, brightness or persistent device setting.
//! Coordinate references are Razer's RzChromaSDKTypes.h (RZKEY, RZLED2)
//! and the REST keyboard and mouse examples, linked in the user guide.
use crate::studio::{
    Rgb,
    layout::{Cell, Layout},
};
use serde_json::Value;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub enum Kind {
    Keyboard,
    Mouse,
    Headset,
    Mousepad,
    Keypad,
    Link,
}

impl Kind {
    pub(super) fn parse(name: &str) -> Option<Self> {
        Some(match name {
            "keyboard" => Self::Keyboard,
            "mouse" => Self::Mouse,
            "headset" => Self::Headset,
            "mousepad" => Self::Mousepad,
            "keypad" => Self::Keypad,
            "chromalink" => Self::Link,
            _ => return None,
        })
    }

    // Only consulted after the normal catalog lighting checks. A family
    // chooses the SDK canvas, it never grants a device a lighting endpoint.
    pub fn for_product(product: &crate::catalog::Product) -> Self {
        // The SDK's logical device class isn't always its USB family.
        // See Razer's LED profiles for the ring, headset and Link layouts.
        match product.model {
            0x0517 | 0x0518 | 0x055a | 0x055c => return Self::Headset,
            0x0f08 | 0x0f0d | 0x0f12 | 0x0f20 | 0x0f28 | 0x0f2b | 0x0f6a => return Self::Mousepad,
            0x0c01 | 0x0c02 | 0x0c06 | 0x023b | 0x0246 | 0x024a | 0x0252 | 0x0255 | 0x0259
            | 0x0268 | 0x026f | 0x027a => return Self::Link,
            _ => {}
        }
        match product.family {
            "Keyboard" | "Laptop" => Self::Keyboard,
            "Mouse" => Self::Mouse,
            "Audio" | "Earbuds" | "Audio earphones" => Self::Headset,
            "Mouse mat" => Self::Mousepad,
            "Keypad" => Self::Keypad,
            _ => Self::Link,
        }
    }
}

#[derive(Debug)]
pub struct Frame {
    pub kind: Kind,
    image: Image,
}

#[derive(Debug)]
enum Image {
    Solid(Rgb),
    Colors {
        rows: usize,
        cols: usize,
        data: Box<[Rgb]>,
        keys: Option<Box<[Option<Rgb>]>>,
    },
}

fn rgb(n: u32) -> Rgb {
    [n as u8, (n >> 8) as u8, (n >> 16) as u8]
}

fn bgr(v: &Value) -> Option<Rgb> {
    let n = v.as_u64().filter(|n| *n <= 0xff_ffff)?;
    Some(rgb(n as u32))
}

fn key_color(v: &Value) -> Option<Option<Rgb>> {
    // Razer's REST keyboard examples set bit 24 with (16777216 | ~255).
    // The complement can arrive as either a signed or unsigned 32-bit
    // integer. Only the key plane accepts the extended high byte.
    let n = v.as_i64()?;
    match n {
        0..=0xff_ffff => Some(None),
        0x0100_0000..=0x01ff_ffff | -0x0100_0000..=-1 | 0xff00_0000..=0xffff_ffff => {
            Some(Some(rgb(n as u32)))
        }
        _ => None,
    }
}

fn grid<T>(
    v: &Value,
    rows: usize,
    cols: usize,
    parse: impl Fn(&Value) -> Option<T>,
) -> Option<Box<[T]>> {
    let outer = v.as_array()?;
    let mut data = Vec::with_capacity(rows * cols);
    if rows == 1 && outer.len() == cols {
        for sample in outer {
            data.push(parse(sample)?);
        }
    } else {
        if outer.len() != rows {
            return None;
        }
        for line in outer {
            let pixels = line.as_array().filter(|r| r.len() == cols)?;
            for pixel in pixels {
                data.push(parse(pixel)?);
            }
        }
    }
    Some(data.into_boxed_slice())
}

impl Frame {
    pub(super) fn parse(kind: Kind, v: &Value) -> Option<Self> {
        let effect = v.get("effect")?.as_str()?;
        let p = &v["param"];
        Self::decode(
            kind,
            effect,
            if effect == "CHROMA_STATIC" {
                &p["color"]
            } else {
                p
            },
        )
    }

    // Razer's UnityChromaSDK ChromaApi.cs sends the operation in the
    // endpoint and serializes a bare integer or array for the body.
    pub(super) fn unity(kind: Kind, operation: &str, body: &Value) -> Option<Self> {
        let effect = match operation {
            "none" if body.is_null() => "CHROMA_NONE",
            "static" => "CHROMA_STATIC",
            "custom2" if kind == Kind::Mouse => "CHROMA_CUSTOM2",
            "custom" if kind != Kind::Mouse => "CHROMA_CUSTOM",
            _ => return None,
        };
        Self::decode(kind, effect, body)
    }

    fn decode(kind: Kind, effect: &str, p: &Value) -> Option<Self> {
        let image = match effect {
            "CHROMA_NONE" => Image::Solid([0; 3]),
            "CHROMA_STATIC" => Image::Solid(bgr(p)?),
            effect => {
                use Kind::*;
                let (rows, cols, colors) = match (kind, effect) {
                    (Keyboard, "CHROMA_CUSTOM") => (6, 22, p),
                    (Keyboard, "CHROMA_CUSTOM_KEY") => (6, 22, &p["color"]),
                    (Keyboard, "CHROMA_CUSTOM2") => (8, 24, &p["color"]),
                    (Mouse, "CHROMA_CUSTOM2") => (9, 7, p),
                    (Mouse, "CHROMA_CUSTOM") => (1, 30, p),
                    (Headset | Link, "CHROMA_CUSTOM") => (1, 5, p),
                    (Mousepad, "CHROMA_CUSTOM" | "CHROMA_CUSTOM2") => (1, 20, p),
                    (Keypad, "CHROMA_CUSTOM") => (4, 5, p),
                    _ => return None,
                };
                let data = if kind == Mousepad
                    && effect == "CHROMA_CUSTOM"
                    && colors.as_array()?.len() == 15
                {
                    // Mousepad::CUSTOM_EFFECT_TYPE has the same right,
                    // bottom and left edges as v2, without the top edge.
                    let mut data = grid(colors, 1, 15, bgr)?.into_vec();
                    data.resize(cols, [0; 3]);
                    data.into_boxed_slice()
                } else {
                    grid(colors, rows, cols, bgr)?
                };
                // The extended keyboard's *color* canvas is larger, but
                // RZKEY indexes still address the 6 x 22 key plane.
                let keys = if kind == Keyboard && effect != "CHROMA_CUSTOM" {
                    Some(grid(&p["key"], 6, 22, key_color)?)
                } else {
                    None
                };
                Image::Colors {
                    rows,
                    cols,
                    data,
                    keys,
                }
            }
        };
        Some(Self { kind, image })
    }

    // Use all three channels of a key's explicit override, including black.
    // A smaller keyboard uses HID usages, not the LED's physical column.
    pub fn cell(&self, layout: &Layout, cell: &Cell, index: usize) -> Rgb {
        let Image::Colors {
            rows,
            cols,
            data,
            keys,
        } = &self.image
        else {
            return self.zone(cell.region, index, layout.cells.len());
        };
        if self.kind == Kind::Keyboard {
            let key = cell.key.and_then(key_coordinate);
            let logo = cell.groups & (1 << 11) != 0;
            let address = if logo { Some((0, 20)) } else { key };
            if let Some(keys) = keys
                && let Some((r, c)) = address.or_else(|| macro_coordinate(layout, cell))
                && let Some(color) = keys[r * 22 + c]
            {
                return color;
            }
            if let Some((r, c)) = address {
                let border = usize::from(*rows == 8);
                return data[(r + border) * cols + c + border];
            }
        }
        let [x, y, ..] = cell.bounds.map(usize::from);
        let [width, height] = layout.size.map(usize::from);
        if self.kind == Kind::Mousepad {
            return data[ring(x, y, width, height)];
        }
        if self.kind == Kind::Keypad {
            // Keypads use a 4x5 master plane even on staggered hardware.
            // The optional thumb button shares the bottom-right cell.
            let [row, col] = cell.id.to_be_bytes().map(usize::from);
            return data[row.min(3) * 5 + col.min(4)];
        }
        if self.kind == Kind::Link && layout.cells.len() > 1 {
            return link_color(data, scale(x, width, 4));
        }
        if self.kind == Kind::Mouse {
            if cell.groups & (1 << 15) != 0 || cell.region == 1 {
                return self.zone(1, index, 1);
            }
            if cell.groups & (1 << 11) != 0 || cell.region == 4 {
                return self.zone(4, index, 1);
            }
            if cell.groups & (1 << 16) != 0 || cell.region == 5 {
                return self.zone(5, index, 1);
            }
            let side = scale(y, height, 7);
            let left = cell.groups & ((1 << 9) | (1 << 12)) != 0 || cell.region == 17;
            let right = cell.groups & ((1 << 10) | (1 << 13)) != 0 || cell.region == 16;
            if left || right {
                return data[if *rows == 1 {
                    if left { 4 + side } else { 11 + side }
                } else {
                    (side + 1) * 7 + if left { 0 } else { 6 }
                }];
            }
            if *rows > 1 && (cell.region == 10 || cell.groups & (1 << 8) != 0) {
                let col = scale(x, width, 7);
                if col == 0 || col == 6 {
                    return data[(side + 1) * 7 + col];
                }
                return data[8 * 7 + col];
            }
        }
        if *rows == 1 {
            return self.zone(cell.region, index, layout.cells.len());
        }
        // Visual coordinates are relative to the particular form factor,
        // independent of the order the device expects in each USB row.
        let x = scale(x, width, *cols);
        let y = scale(y, height, *rows);
        data[y * cols + x]
    }

    pub fn zone(&self, id: u8, index: usize, count: usize) -> Rgb {
        match &self.image {
            Image::Solid(color) => *color,
            Image::Colors {
                rows,
                cols,
                data,
                keys,
            } => match self.kind {
                Kind::Mouse if *rows == 9 => {
                    data[match id {
                        1 => 2 * 7 + 3,
                        4 => 7 * 7 + 3,
                        16 => 4 * 7 + 6,
                        17 => 4 * 7,
                        _ => 4 * 7 + 3,
                    }]
                }
                Kind::Mouse => {
                    data[match id {
                        1 => 1,
                        4 => 2,
                        17 => 4,
                        16 => 11,
                        _ => 3,
                    }]
                }
                Kind::Headset => {
                    data[match id {
                        17 => 0,
                        16 => 1,
                        _ => index.min(4),
                    }]
                }
                Kind::Link if count > 1 => link_color(data, scale(index, count, 4)),
                Kind::Link => data[0],
                Kind::Mousepad => data[scale(index, count, data.len())],
                // A single-zone keyboard cannot display a spatial frame.
                // Blend the lit keys so a one-key event remains visible.
                _ => {
                    let mut sums = [0usize; 3];
                    let mut lit = 0;
                    for (i, pixel) in data.iter().enumerate() {
                        let border = usize::from(*rows == 8);
                        let row = i / cols;
                        let col = i % cols;
                        let key = keys
                            .as_ref()
                            .filter(|_| {
                                (border..border + 6).contains(&row)
                                    && (border..border + 22).contains(&col)
                            })
                            .and_then(|k| k[(row - border) * 22 + col - border]);
                        let pixel = key.unwrap_or(*pixel);
                        if pixel == [0; 3] {
                            continue;
                        }
                        for i in 0..3 {
                            sums[i] += usize::from(pixel[i]);
                        }
                        lit += 1;
                    }
                    sums.map(|s| (s / lit.max(1)) as u8)
                }
            },
        }
    }
}

fn scale(position: usize, size: usize, count: usize) -> usize {
    (position * count / size.max(1)).min(count - 1)
}

// Chroma Link 1 is the base for the whole product. Channels 2–5 can
// temporarily illuminate a section, returning to the base when cleared.
fn link_color(data: &[Rgb], segment: usize) -> Rgb {
    let over = data[1 + segment];
    if over == [0; 3] { data[0] } else { over }
}

// Clockwise from the top right, five addresses per edge. Never assume the
// controller's wire order is the same as the visual perimeter.
fn ring(x: usize, y: usize, width: usize, height: usize) -> usize {
    let x = scale(x, width, 1024);
    let y = scale(y, height, 1024);
    let edge = [1023 - x, 1023 - y, x, y]
        .into_iter()
        .enumerate()
        .min_by_key(|v| v.1)
        .unwrap()
        .0;
    edge * 5 + scale([y, 1023 - x, 1023 - y, x][edge], 1024, 5)
}

// The BlackWidow layouts number the column from M1 at the bottom.
// RZKEY_MACRO1..5 are explicit key overrides. M6 and unmasked keys
// continue to follow the visual color plane, including its top row.
fn macro_coordinate(layout: &Layout, cell: &Cell) -> Option<(usize, usize)> {
    let is_macro = |c: &Cell| c.groups & (1 << 6) != 0 && c.visible();
    if !is_macro(cell) {
        return None;
    }
    let number = 1 + layout
        .cells
        .iter()
        .filter(|c| is_macro(c) && c.bounds[1] > cell.bounds[1])
        .count();
    (number <= 5).then_some((number, 0))
}

fn key_coordinate(hid: u8) -> Option<(usize, usize)> {
    // USB keyboard page 0x07 to RZKEY. Keep the column gaps for the
    // function row, navigation block and number pad.
    const LETTERS: [u16; 26] = [
        0x302, 0x407, 0x405, 0x304, 0x204, 0x305, 0x306, 0x307, 0x209, 0x308, 0x309, 0x30a, 0x409,
        0x408, 0x20a, 0x20b, 0x202, 0x205, 0x303, 0x206, 0x208, 0x406, 0x203, 0x404, 0x207, 0x403,
    ];
    let address = match hid {
        4..=29 => LETTERS[usize::from(hid - 4)],
        30..=39 => 0x102 + u16::from(hid - 30),
        40..=57 => [
            0x30e, 0x001, 0x10e, 0x201, 0x507, 0x10c, 0x10d, 0x20c, 0x20d, 0x20e, 0x30d, 0x30b,
            0x30c, 0x101, 0x40a, 0x40b, 0x40c, 0x301,
        ][usize::from(hid - 40)],
        58..=69 => 3 + u16::from(hid - 58),
        70..=88 => [
            0x00f, 0x010, 0x011, 0x10f, 0x110, 0x111, 0x20f, 0x210, 0x211, 0x511, 0x50f, 0x510,
            0x410, 0x112, 0x113, 0x114, 0x115, 0x215, 0x415,
        ][usize::from(hid - 70)],
        89..=97 => 0x412 - u16::from((hid - 89) / 3) * 256 + u16::from((hid - 89) % 3),
        98..=101 => [0x513, 0x514, 0x402, 0x50d][usize::from(hid - 98)],
        224..=231 => {
            [0x501, 0x401, 0x503, 0x502, 0x50e, 0x40e, 0x50b, 0x50c][usize::from(hid - 224)]
        }
        _ => return None,
    };
    Some((usize::from(address / 256), usize::from(address % 256)))
}

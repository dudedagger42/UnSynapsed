//! The display draws readings over static labels. Rasterize only the
//! selected labels in the UI and keep a tiny digit set for midnight.
use super::{Field, Layout, Picture, Result, Time, WIDTH, ensure};
use crate::catalog::oled::HEIGHT;
use std::{collections::BTreeMap, sync::Arc};

struct Letter {
    w: usize,
    h: usize,
    pixels: Vec<u8>,
}
impl Letter {
    fn new(p: Picture) -> Result<Self> {
        ensure!(
            p.width == WIDTH && p.height == HEIGHT,
            "System label too wide"
        );
        let data = p.frame(0).collect::<Vec<_>>();
        let (mut left, mut right, mut top, mut bottom) = (WIDTH, 0, HEIGHT, 0);
        for (i, v) in data.iter().enumerate() {
            if *v > 0 {
                left = left.min(i % WIDTH);
                right = right.max(i % WIDTH + 1);
                top = top.min(i / WIDTH);
                bottom = bottom.max(i / WIDTH + 1);
            }
        }
        ensure!(
            left < right && top < bottom && right - left <= WIDTH / 2 && bottom - top <= HEIGHT / 2,
            "Invalid display label"
        );
        let mut pixels = Vec::new();
        for row in top..bottom {
            pixels.extend_from_slice(&data[row * WIDTH + left..row * WIDTH + right]);
        }
        Ok(Self {
            w: right - left,
            h: bottom - top,
            pixels,
        })
    }
    fn draw(&self, out: &mut [u8], x: usize, y: usize) {
        for j in 0..self.h {
            let at = x + (y + j - self.h / 2) * WIDTH;
            out[at..at + self.w].copy_from_slice(&self.pixels[j * self.w..(j + 1) * self.w]);
        }
    }
}

#[derive(Clone)]
pub(super) struct Labels(Arc<BTreeMap<String, Letter>>);
impl Labels {
    pub(super) fn new(layout: Layout, render: impl Fn(&str) -> Result<Picture>) -> Result<Self> {
        let mut words = BTreeMap::new();
        for &f in layout.pages.iter().flatten() {
            if f == Field::Date {
                for c in "0123456789/".chars() {
                    let key = c.to_string();
                    words.insert(key.clone(), Letter::new(render(&key)?)?);
                }
            } else if !f.label().is_empty() {
                words.insert(f.label().into(), Letter::new(render(f.label())?)?);
            }
        }
        Ok(Self(Arc::new(words)))
    }
    pub(super) fn pages(&self, pid: u16, layout: Layout, t: Time) -> Result<[Picture; 3]> {
        let one = |[left, right]: [Field; 2]| {
            let mut out = vec![0; WIDTH * HEIGHT];
            for (pos, field) in [left, right].into_iter().enumerate() {
                let center = if left == Field::Blank || right == Field::Blank {
                    WIDTH / 2
                } else {
                    (pos * 2 + 1) * WIDTH / 4
                };
                if field == Field::Date {
                    let letters = layout
                        .day
                        .text(t)
                        .chars()
                        .map(|c| &self.0[&c.to_string()])
                        .collect::<Vec<_>>();
                    let w = letters.iter().map(|g| g.w + 1).sum::<usize>();
                    ensure!(w <= WIDTH / 2, "Date does not fit on this slide");
                    let mut x = center - w / 2;
                    for g in letters {
                        g.draw(&mut out, x, HEIGHT / 2);
                        x += g.w + 1;
                    }
                } else if !field.label().is_empty() {
                    let g = &self.0[field.label()];
                    g.draw(&mut out, center - g.w / 2, HEIGHT * 2 / 3);
                }
            }
            Picture::banner(pid, WIDTH, &out)
        };
        let [a, b, c] = layout.pages;
        Ok([one(a)?, one(b)?, one(c)?])
    }
}

//! Herdr turns virtual placeholders into a separate placement for each row.
//! Send one regular Kitty placement per visible rectangle instead. Scrolling
//! can then move or crop it by reusing the same image and placement IDs.

use super::{kitty, Picture, Placement, Transport, Uploads};
use ratatui::{buffer::Buffer, layout::Rect, style::Color};
use std::{
    collections::HashMap,
    io::{self, Write},
};

pub(super) struct Renderer {
    area: Rect,
    uploads: Uploads<Vec<(u32, Region)>>,
    last_placement: u32,
}

#[derive(PartialEq, Eq)]
struct Region {
    target: Rect,
    source: (u16, u16),
    grid: (u16, u16),
}

impl Region {
    fn place(&self, out: &mut impl Write, id: u32, p: u32, size: (u32, u32)) -> io::Result<()> {
        // Scale both edges so adjacent crops meet even at fractional cell sizes.
        let crop = |start: u16, len: u16, cells: u16, pixels: u32| {
            let edge = |i: u16| (u64::from(i) * u64::from(pixels) / u64::from(cells)) as u32;
            let offset = edge(start);
            (offset, (edge(start + len) - offset).max(1))
        };
        let rect = self.target;
        let (x, w) = crop(self.source.0, rect.width, self.grid.0, size.0);
        let (y, h) = crop(self.source.1, rect.height, self.grid.1, size.1);
        write!(
            out,
            "\x1b7\x1b[{};{}H\x1b_Ga=p,q=2,C=1,i={id},p={p},x={x},y={y},w={w},h={h},c={},r={}\x1b\\\x1b8",
            rect.y + 1, rect.x + 1, rect.width, rect.height,
        )
    }
}

/// Read the final frame so gutters, wrapping and popups are already accounted for.
/// Leave the cell backgrounds in place for transparent pixels.
fn regions(buffer: &mut Buffer, layout: &HashMap<u32, Placement>) -> HashMap<u32, Vec<Region>> {
    let mut result: HashMap<u32, Vec<Region>> = HashMap::new();
    let area = buffer.area;
    let width = usize::from(area.width).max(1);
    for (row, cells) in buffer.content.chunks_mut(width).enumerate() {
        let y = area.y + row as u16;
        let mut col = 0;
        while col < cells.len() {
            let start = col;
            let cell = &cells[col];
            col += 1;
            let Some((sx, sy)) = kitty::coordinates(cell.symbol()) else {
                continue;
            };
            let Color::Rgb(r, g, b) = cell.fg else {
                continue;
            };
            let id = u32::from_be_bytes([0, r, g, b]);
            let Some(&Placement { grid, .. }) = layout.get(&id) else {
                continue;
            };
            while col < cells.len()
                && cells[col].fg == cell.fg
                && kitty::coordinates(cells[col].symbol()) == Some((sx + (col - start) as u16, sy))
            {
                col += 1;
            }
            for cell in &mut cells[start..col] {
                cell.set_char(' ').set_fg(Color::Reset);
            }
            let x = area.x + start as u16;
            let w = (col - start) as u16;
            let parts = result.entry(id).or_default();
            if let Some(part) = parts.iter_mut().rev().find(|part| {
                part.target.x == x
                    && part.target.width == w
                    && part.target.bottom() == y
                    && part.source.0 == sx
                    && part.source.1 + part.target.height == sy
            }) {
                part.target.height += 1;
            } else {
                parts.push(Region {
                    target: Rect::new(x, y, w, 1),
                    source: (sx, sy),
                    grid,
                });
            }
        }
    }
    result
}

impl Renderer {
    pub(super) fn new() -> Self {
        Self {
            area: Rect::default(),
            uploads: Uploads::new(Transport::Herdr),
            last_placement: 0,
        }
    }

    pub(super) fn clear(&mut self, out: &mut impl Write) -> io::Result<()> {
        self.uploads.clear(out)
    }

    pub(super) fn present(
        &mut self,
        buffer: &mut Buffer,
        layout: &HashMap<u32, Placement>,
        pictures: &HashMap<u32, Picture>,
        out: &mut impl Write,
    ) -> io::Result<()> {
        // Ratatui clears the screen on resize.
        if self.area != buffer.area {
            self.clear(out)?;
            self.area = buffer.area;
        }
        if layout.is_empty() && self.uploads.placements.is_empty() {
            return Ok(());
        }
        let mut next = regions(buffer, layout);
        self.uploads.prepare(&next, layout, pictures, out)?;
        for (&id, old) in &mut self.uploads.placements {
            let parts = next.remove(&id).unwrap_or_default();
            if old.iter().map(|(_, region)| region).eq(&parts) {
                continue;
            }

            let removed = old.len() > parts.len();
            if removed {
                for (p, _) in old.drain(parts.len()..) {
                    write!(out, "\x1b_Ga=d,d=i,q=2,i={id},p={p}\x1b\\")?;
                }
            }

            let size = pictures[&layout[&id].picture].png_size;
            let mut parts = parts.into_iter();
            for ((p, previous), part) in old.iter_mut().zip(&mut parts) {
                // Neokitty forwards a single placement deletion as a deletion
                // of all placements of that image. Restore every surviving crop.
                if removed || *previous != part {
                    part.place(out, id, *p, size)?;
                    *previous = part;
                }
            }
            for part in parts {
                // Neokitty keys direct placements by p alone across the buffer.
                // Allocate once per visible crop and reuse its ID as it moves.
                self.last_placement = self.last_placement.wrapping_add(1).max(1);
                let p = self.last_placement;
                part.place(out, id, p, size)?;
                old.push((p, part));
            }
        }
        out.flush()
    }
}

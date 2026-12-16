//! Herdr turns virtual placeholders into a separate placement for each row.
//! Send one regular Kitty placement per visible rectangle instead. Scrolling
//! can then move or crop it by reusing the same image and placement IDs.

use super::{kitty, Picture, Placement, Transport};
use ratatui::{buffer::Buffer, layout::Rect, style::Color};
use std::{
    collections::{hash_map::Entry, HashMap, VecDeque},
    io::{self, Write},
};

// Include visible images in the pixel budget, but only evict offscreen ones.
// The count limit also bounds the number of small formulas cached in the pane.
const CACHE_PIXELS: u64 = 8_000_000;
const MAX_IDLE: usize = 8;

#[derive(Default)]
pub(super) struct Renderer {
    area: Rect,
    uploads: HashMap<u32, Vec<Region>>,
    /// Offscreen uploads in eviction order. Their region lists are empty.
    idle: VecDeque<u32>,
}

#[derive(PartialEq, Eq)]
struct Region {
    target: Rect,
    source: (u16, u16),
    grid: (u16, u16),
}

impl Region {
    fn place(&self, out: &mut impl Write, id: u32, p: usize, size: (u32, u32)) -> io::Result<()> {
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
    pub(super) fn clear(&mut self, out: &mut impl Write) -> io::Result<()> {
        for &id in self.uploads.keys() {
            Transport::Herdr.delete(out, id)?;
        }
        self.uploads.clear();
        self.idle.clear();
        out.flush()
    }

    pub(super) fn present(
        &mut self,
        buffer: &mut Buffer,
        layout: &HashMap<u32, Placement>,
        pictures: &HashMap<u32, Picture>,
        out: &mut impl Write,
    ) -> io::Result<()> {
        // Ratatui clears the screen on resize. A new document also invalidates
        // every upload, including images that were scrolled out of view.
        if self.area != buffer.area || self.uploads.keys().any(|id| !layout.contains_key(id)) {
            self.clear(out)?;
            self.area = buffer.area;
        }
        if layout.is_empty() {
            return Ok(());
        }

        let next = regions(buffer, layout);
        for (&id, old) in &mut self.uploads {
            let count = next.get(&id).map_or(0, Vec::len);
            for p in count + 1..=old.len() {
                write!(out, "\x1b_Ga=d,d=i,q=2,i={id},p={p}\x1b\\")?;
            }
            if count == 0 && !old.is_empty() {
                old.clear();
                self.idle.push_back(id);
            }
        }
        self.idle.retain(|id| !next.contains_key(id));
        let picture = |id: &u32| &pictures[&layout[id].picture];
        let pixels = |id: &u32| {
            let (w, h) = picture(id).png_size;
            u64::from(w) * u64::from(h)
        };
        let mut total = next.keys().chain(&self.idle).map(pixels).sum::<u64>();
        while self.idle.len() > MAX_IDLE || total > CACHE_PIXELS {
            let Some(id) = self.idle.pop_front() else {
                break;
            };
            Transport::Herdr.delete(out, id)?;
            self.uploads.remove(&id);
            total -= pixels(&id);
        }

        for (id, parts) in next {
            let picture = picture(&id);
            let old = match self.uploads.entry(id) {
                Entry::Occupied(entry) => entry.into_mut(),
                Entry::Vacant(entry) => {
                    Transport::Herdr.upload(out, id, &picture.png)?;
                    // Track it before placing so cleanup still works on a write failure.
                    entry.insert(Vec::new())
                }
            };
            for (i, part) in parts.iter().enumerate() {
                if old.get(i) != Some(part) {
                    part.place(out, id, i + 1, picture.png_size)?;
                }
            }
            *old = parts;
        }
        out.flush()
    }
}

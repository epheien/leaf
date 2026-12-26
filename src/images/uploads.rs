//! Terminal uploads shared by the virtual and cropped placement renderers.

use super::{Picture, Placement, Transport};
use std::{
    collections::{hash_map::Entry, HashMap, VecDeque},
    io::{self, Write},
};

// Include visible images in the pixel budget, but only evict offscreen ones.
// The count limit also bounds the number of small formulas cached in a pane.
const CACHE_PIXELS: u64 = 8_000_000;
const MAX_IDLE: usize = 8;

pub(super) struct Uploads<T> {
    pub(super) transport: Transport,
    /// Last placement state per upload, including images kept offscreen.
    pub(super) placements: HashMap<u32, T>,
    /// Least recently visible first.
    idle: VecDeque<u32>,
}

impl<T: Default> Uploads<T> {
    pub(super) fn new(transport: Transport) -> Self {
        Self {
            transport,
            placements: HashMap::new(),
            idle: VecDeque::new(),
        }
    }

    pub(super) fn clear(&mut self, out: &mut impl Write) -> io::Result<()> {
        for &id in self.placements.keys() {
            self.transport.delete(out, id)?;
        }
        self.placements.clear();
        self.idle.clear();
        out.flush()
    }

    /// Keep the last placement state until the renderer has applied this frame.
    pub(super) fn prepare<U>(
        &mut self,
        next: &HashMap<u32, U>,
        layout: &HashMap<u32, Placement>,
        pictures: &HashMap<u32, Picture>,
        out: &mut impl Write,
    ) -> io::Result<()> {
        // A document change invalidates even uploads that are no longer visible.
        if self.placements.keys().any(|id| !layout.contains_key(id)) {
            self.clear(out)?;
        }
        self.idle.retain(|id| !next.contains_key(id));
        // Scrolling within an image can change its placement without changing
        // which PNGs are resident. The renderer still updates the placement.
        if self.placements.len() == next.len() + self.idle.len()
            && next.keys().all(|id| self.placements.contains_key(id))
        {
            return Ok(());
        }

        // Each key occurs once, so only search the bounded queue from last frame.
        let previous_idle = self.idle.len();
        for &id in self.placements.keys() {
            if !next.contains_key(&id) && !self.idle.range(..previous_idle).any(|&old| old == id) {
                self.idle.push_back(id);
            }
        }

        let pixels = |id: &u32| {
            let (w, h) = layout[id].upload_size(pictures);
            u64::from(w) * u64::from(h)
        };
        let mut total = next.keys().chain(&self.idle).map(pixels).sum::<u64>();
        let limit = if self.transport == Transport::Direct {
            0
        } else {
            MAX_IDLE
        };
        while self.idle.len() > limit || total > CACHE_PIXELS {
            let Some(id) = self.idle.pop_front() else {
                break;
            };
            self.transport.delete(out, id)?;
            self.placements.remove(&id);
            total -= pixels(&id);
        }

        for &id in next.keys() {
            if let Entry::Vacant(entry) = self.placements.entry(id) {
                // Pad only on a cache miss. Movement and clipping reuse the
                // same upload without re-encoding the formula.
                let placement = layout[&id];
                let png = pictures[&placement.picture]
                    .upload_png(placement.canvas)
                    .map_err(io::Error::other)?;
                self.transport.upload(out, id, &png)?;
                // Track it before placing so cleanup still works on a write failure.
                entry.insert(T::default());
            }
        }
        Ok(())
    }
}

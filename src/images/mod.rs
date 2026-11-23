mod kitty;
mod source;
#[cfg(test)]
mod tests;

use kitty::Transport;
pub(crate) use kitty::PLACEHOLDER;
use ratatui::{buffer::Buffer, style::Color, text::Line};
use source::{Picture, Source};
use std::{
    collections::{HashMap, HashSet},
    hash::{BuildHasher, RandomState},
    io::{self, Write},
    path::Path,
    sync::mpsc::{self, Receiver, Sender},
    thread,
};

struct Loader {
    requests: Sender<(u32, Source)>,
    results: Receiver<(u32, Option<Picture>)>,
}

impl Loader {
    fn new() -> Self {
        let (requests, jobs) = mpsc::channel::<(u32, Source)>();
        let (results, ready) = mpsc::sync_channel(1);
        thread::spawn(move || {
            for (id, source) in jobs {
                if results.send((id, source.load())).is_err() {
                    break;
                }
            }
        });
        Self {
            requests,
            results: ready,
        }
    }
}

/// Image data belongs to one document. Only visible virtual placements occupy terminal memory.
pub(crate) struct Images {
    transport: Transport,
    cell: (u16, u16),
    next_id: u32,
    loader: Option<Loader>,
    pending: usize,
    ids: HashMap<String, u32>,
    pictures: HashMap<u32, Picture>,
    layout: HashMap<u32, (u16, u16)>,
    uploaded: HashMap<u32, (u16, u16)>,
}

impl Images {
    pub(crate) fn detect() -> Option<Self> {
        Some(Self::new(Transport::detect()?, kitty::cell_pixels()))
    }

    fn new(transport: Transport, cell: (u16, u16)) -> Self {
        Self {
            transport,
            cell,
            next_id: RandomState::new().hash_one(std::process::id()) as u32,
            loader: None,
            pending: 0,
            ids: HashMap::new(),
            pictures: HashMap::new(),
            layout: HashMap::new(),
            uploaded: HashMap::new(),
        }
    }

    pub(crate) fn reset_document(&mut self) {
        self.loader = None;
        self.pending = 0;
        self.ids.clear();
        self.pictures.clear();
        self.layout.clear();
    }

    pub(crate) fn layout(
        &mut self,
        document: Option<&Path>,
        dest: &str,
        width: usize,
    ) -> Vec<Line<'static>> {
        let id = if let Some(&id) = self.ids.get(dest) {
            id
        } else {
            let Some(source) = Source::resolve(document, dest) else {
                return Vec::new();
            };
            self.next_id = self.next_id % 0xff_ffff + 1;
            let id = self.next_id;
            self.ids.insert(dest.to_owned(), id);
            if self
                .loader
                .get_or_insert_with(Loader::new)
                .requests
                .send((id, source))
                .is_ok()
            {
                self.pending += 1;
            }
            id
        };
        let Some(picture) = self.pictures.get(&id) else {
            return Vec::new();
        };
        let grid = kitty::grid(picture.size, self.cell, width);
        self.layout.insert(id, grid);
        kitty::rows(id, grid)
    }

    pub(crate) fn loading(&self) -> bool {
        self.pending != 0
    }

    pub(crate) fn poll(&mut self) -> bool {
        let Some(loader) = &self.loader else {
            return false;
        };
        let mut changed = false;
        for (id, picture) in loader.results.try_iter() {
            self.pending -= 1;
            if let Some(picture) = picture {
                self.pictures.insert(id, picture);
                changed = true;
            }
        }
        changed
    }

    pub(crate) fn update_cell_size(&mut self) -> bool {
        let cell = kitty::cell_pixels();
        let changed = cell != self.cell;
        self.cell = cell;
        changed
    }

    pub(crate) fn present(&mut self, buffer: &Buffer, out: &mut impl Write) -> io::Result<()> {
        if self.layout.is_empty() && self.uploaded.is_empty() {
            return Ok(());
        }
        let visible: HashSet<u32> = buffer
            .content
            .iter()
            .filter_map(|cell| {
                if !cell.symbol().starts_with(kitty::PLACEHOLDER) {
                    return None;
                }
                if let Color::Rgb(r, g, b) = cell.fg {
                    Some(u32::from_be_bytes([0, r, g, b]))
                } else {
                    None
                }
            })
            .collect();
        for &id in self.uploaded.keys() {
            if !visible.contains(&id) {
                self.transport.delete(out, id)?;
            }
        }
        self.uploaded.retain(|id, _| visible.contains(id));
        for id in visible {
            let Some(&grid) = self.layout.get(&id) else {
                continue;
            };
            if self.uploaded.get(&id) == Some(&grid) {
                continue;
            }
            if !self.uploaded.contains_key(&id) {
                self.transport.upload(out, id, &self.pictures[&id].png)?;
            }
            self.transport.place(out, id, grid)?;
            self.uploaded.insert(id, grid);
        }
        out.flush()
    }

    pub(crate) fn clear_terminal(&mut self, out: &mut impl Write) -> io::Result<()> {
        for &id in self.uploaded.keys() {
            self.transport.delete(out, id)?;
        }
        self.uploaded.clear();
        out.flush()
    }
}

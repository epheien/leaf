mod herdr;
mod kitty;
mod math;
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

#[derive(Clone, Copy)]
pub(crate) enum Graphic<'a> {
    Image(&'a str),
    InlineMath {
        tex: &'a str,
        text: &'a str,
        color: Color,
    },
    DisplayMath {
        tex: &'a str,
        color: Color,
    },
}

struct InlineFormula {
    text: String,
    cells: String,
}

struct Placement {
    picture: u32,
    grid: (u16, u16),
}

struct Loader {
    requests: Sender<(u32, Source)>,
    results: Receiver<(u32, Option<Picture>)>,
}

impl Loader {
    fn new() -> Self {
        let (requests, jobs) = mpsc::channel::<(u32, Source)>();
        let (results, ready) = mpsc::channel();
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

enum Renderer {
    Virtual {
        transport: Transport,
        uploaded: HashMap<u32, (u16, u16)>,
    },
    Herdr(herdr::Renderer),
}

/// Keep terminal state across document changes so the next frame can free old uploads.
pub(crate) struct Images {
    renderer: Renderer,
    cell: (u16, u16),
    next_id: u32,
    loader: Option<Loader>,
    formula_loader: Option<Loader>,
    pending: usize,
    ids: HashMap<Source, u32>,
    pictures: HashMap<u32, Picture>,
    formula_placements: HashMap<(u32, (u16, u16)), u32>,
    inline: HashMap<Color, InlineFormula>,
    layout: HashMap<u32, Placement>,
}

impl Images {
    pub(crate) fn detect() -> Option<Self> {
        Some(Self::new(Transport::detect()?, kitty::cell_pixels()))
    }

    fn new(transport: Transport, cell: (u16, u16)) -> Self {
        let renderer = match transport {
            Transport::Herdr => Renderer::Herdr(herdr::Renderer::default()),
            Transport::Direct | Transport::Tmux => Renderer::Virtual {
                transport,
                uploaded: HashMap::new(),
            },
        };
        Self {
            renderer,
            cell,
            next_id: RandomState::new().hash_one(std::process::id()) as u32,
            loader: None,
            formula_loader: None,
            pending: 0,
            ids: HashMap::new(),
            pictures: HashMap::new(),
            formula_placements: HashMap::new(),
            inline: HashMap::new(),
            layout: HashMap::new(),
        }
    }

    pub(crate) fn reset_document(&mut self) {
        self.loader = None;
        self.formula_loader = None;
        self.pending = 0;
        self.ids.clear();
        self.pictures.clear();
        self.formula_placements.clear();
        self.inline.clear();
        self.layout.clear();
    }

    fn allocate_id(&mut self) -> u32 {
        self.next_id = self.next_id % 0xff_ffff + 1;
        self.next_id
    }

    fn request(&mut self, source: Source) -> u32 {
        if let Some(&id) = self.ids.get(&source) {
            return id;
        }
        let id = self.allocate_id();
        self.ids.insert(source.clone(), id);
        // Local typesetting should still complete while an HTTP image is waiting for a response.
        let loader = match source {
            Source::Formula { .. } => &mut self.formula_loader,
            _ => &mut self.loader,
        };
        if loader
            .get_or_insert_with(Loader::new)
            .requests
            .send((id, source))
            .is_ok()
        {
            self.pending += 1;
        }
        id
    }

    pub(crate) fn layout(
        &mut self,
        document: Option<&Path>,
        graphic: Graphic<'_>,
        width: usize,
    ) -> Vec<Line<'static>> {
        let source = match graphic {
            Graphic::Image(dest) => {
                let Some(source) = Source::resolve(document, dest) else {
                    return Vec::new();
                };
                source
            }
            Graphic::InlineMath { tex, color, .. } => Source::Formula {
                tex: tex.to_owned(),
                display: false,
                color,
            },
            Graphic::DisplayMath { tex, color } => Source::Formula {
                tex: tex.trim().to_owned(),
                display: true,
                color,
            },
        };
        let id = self.request(source);
        let Some(picture) = self.pictures.get(&id) else {
            return Vec::new();
        };
        let grid = match graphic {
            Graphic::Image(_) => kitty::grid(picture.size, self.cell, width),
            _ => math::grid(
                picture.size,
                self.cell,
                width,
                matches!(graphic, Graphic::DisplayMath { .. }),
            ),
        };
        // The same equation may occur in both a full-width block and a narrower list.
        let placement_id = if matches!(graphic, Graphic::Image(_)) {
            id
        } else if let Some(&placement) = self.formula_placements.get(&(id, grid)) {
            placement
        } else {
            let placement = self.allocate_id();
            self.formula_placements.insert((id, grid), placement);
            placement
        };
        self.layout
            .insert(placement_id, Placement { picture: id, grid });
        let rows = kitty::rows(placement_id, grid);
        if let Graphic::InlineMath { text, .. } = graphic {
            let row = &rows[0].spans[0];
            self.inline.entry(row.style.fg.unwrap()).or_insert_with(|| {
                let pad = width.saturating_sub(usize::from(grid.0));
                InlineFormula {
                    text: format!(" {text} "),
                    cells: format!(
                        "{}{}{}",
                        " ".repeat(pad / 2),
                        row.content,
                        " ".repeat(pad - pad / 2)
                    ),
                }
            });
        }
        rows
    }

    /// Math spans carry their image ID in the unused underline color until painted.
    /// Keeping the text in the document preserves search, copying, TOC titles and link geometry.
    pub(crate) fn paint_inline(&self, lines: &mut [Line<'static>]) {
        if self.inline.is_empty() {
            return;
        }
        for span in lines.iter_mut().flat_map(|line| &mut line.spans) {
            let Some(id) = span.style.underline_color else {
                continue;
            };
            if let Some(formula) = self.inline.get(&id) {
                span.style.underline_color = None;
                // A search match or a narrow table cell may show just part of the formula.
                if span.content == formula.text {
                    span.content = formula.cells.clone().into();
                    span.style.fg = Some(id);
                }
            }
        }
    }

    pub(crate) fn loading(&self) -> bool {
        self.pending != 0
    }

    pub(crate) fn has_herdr_graphics(&self) -> bool {
        matches!(self.renderer, Renderer::Herdr(_)) && !self.layout.is_empty()
    }

    pub(crate) fn poll(&mut self) -> bool {
        let mut changed = false;
        for (id, picture) in [&self.loader, &self.formula_loader]
            .into_iter()
            .flatten()
            .flat_map(|loader| loader.results.try_iter())
        {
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

    pub(crate) fn present(&mut self, buffer: &mut Buffer, out: &mut impl Write) -> io::Result<()> {
        let (transport, uploaded) = match &mut self.renderer {
            Renderer::Herdr(renderer) => {
                return renderer.present(buffer, &self.layout, &self.pictures, out);
            }
            Renderer::Virtual {
                transport,
                uploaded,
            } => (*transport, uploaded),
        };
        if self.layout.is_empty() && uploaded.is_empty() {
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
        for &id in uploaded.keys() {
            if !visible.contains(&id) {
                transport.delete(out, id)?;
            }
        }
        uploaded.retain(|id, _| visible.contains(id));
        for id in visible {
            let Some(&Placement { picture, grid }) = self.layout.get(&id) else {
                continue;
            };
            if uploaded.get(&id) == Some(&grid) {
                continue;
            }
            if !uploaded.contains_key(&id) {
                transport.upload(out, id, &self.pictures[&picture].png)?;
            }
            transport.place(out, id, grid)?;
            uploaded.insert(id, grid);
        }
        out.flush()
    }

    pub(crate) fn clear_terminal(&mut self, out: &mut impl Write) -> io::Result<()> {
        match &mut self.renderer {
            Renderer::Herdr(renderer) => renderer.clear(out),
            Renderer::Virtual {
                transport,
                uploaded,
            } => {
                for &id in uploaded.keys() {
                    transport.delete(out, id)?;
                }
                uploaded.clear();
                out.flush()
            }
        }
    }
}

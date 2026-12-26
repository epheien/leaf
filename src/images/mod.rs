mod herdr;
mod kitty;
mod math;
mod source;
#[cfg(test)]
mod tests;
mod uploads;

use kitty::Transport;
pub(crate) use kitty::PLACEHOLDER;
use ratatui::{buffer::Buffer, style::Color, text::Line};
use source::{Picture, Source};
use std::{
    collections::HashMap,
    hash::{BuildHasher, RandomState},
    io::{self, Write},
    path::Path,
    sync::mpsc::{self, Receiver, Sender},
    thread,
};
use uploads::Uploads;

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

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Placement {
    picture: u32,
    grid: (u16, u16),
    /// A transparent canvas for terminals that stretch an image to fill its grid.
    canvas: Option<(u32, u32)>,
}

impl Placement {
    fn upload_size(&self, pictures: &HashMap<u32, Picture>) -> (u32, u32) {
        self.canvas
            .unwrap_or_else(|| pictures[&self.picture].png_size)
    }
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
    Virtual(Uploads<(u16, u16)>),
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
    formula_placements: HashMap<Placement, u32>,
    inline: HashMap<Color, InlineFormula>,
    layout: HashMap<u32, Placement>,
}

impl Images {
    pub(crate) fn detect() -> Option<Self> {
        Some(Self::new(Transport::detect()?, kitty::cell_pixels()))
    }

    fn new(transport: Transport, cell: (u16, u16)) -> Self {
        let renderer = match transport {
            Transport::Herdr => Renderer::Herdr(herdr::Renderer::new()),
            Transport::Direct | Transport::Tmux => Renderer::Virtual(Uploads::new(transport)),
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
        let is_formula = !matches!(graphic, Graphic::Image(_));
        let canvas = if is_formula && matches!(self.renderer, Renderer::Herdr(_)) {
            let Some(size) = math::canvas_size(picture.png_size, grid, self.cell) else {
                return Vec::new();
            };
            (size != picture.png_size).then_some(size)
        } else {
            None
        };
        let placement = Placement {
            picture: id,
            grid,
            canvas,
        };
        // The same equation can have different grids in a list and a full-width
        // block. A font change can also alter the grid's pixel aspect ratio.
        let placement_id = if !is_formula {
            id
        } else if let Some(&existing) = self.formula_placements.get(&placement) {
            existing
        } else {
            let new = self.allocate_id();
            self.formula_placements.insert(placement, new);
            new
        };
        self.layout.insert(placement_id, placement);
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

    pub(crate) fn should_batch_scroll(&self) -> bool {
        !self.layout.is_empty()
            && match &self.renderer {
                Renderer::Herdr(_) => true,
                Renderer::Virtual(uploads) => uploads.transport == Transport::Tmux,
            }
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
        let uploads = match &mut self.renderer {
            Renderer::Herdr(renderer) => {
                return renderer.present(buffer, &self.layout, &self.pictures, out);
            }
            Renderer::Virtual(uploads) => uploads,
        };
        if self.layout.is_empty() && uploads.placements.is_empty() {
            return Ok(());
        }
        // Virtual placements are invisible without their placeholders. Let tmux
        // position those cells, including when a pane moves or is partly clipped.
        let mut visible = HashMap::new();
        let mut last_image = None;
        for cell in &buffer.content {
            if !cell.symbol().starts_with(kitty::PLACEHOLDER) || last_image == Some(cell.fg) {
                continue;
            }
            if let Color::Rgb(r, g, b) = cell.fg {
                last_image = Some(cell.fg);
                let id = u32::from_be_bytes([0, r, g, b]);
                if let Some(placement) = self.layout.get(&id) {
                    visible.insert(id, placement.grid);
                }
            }
        }
        uploads.prepare(&visible, &self.layout, &self.pictures, out)?;
        for (id, grid) in visible {
            if uploads.placements.get(&id) != Some(&grid) {
                uploads.transport.place(out, id, grid)?;
                uploads.placements.insert(id, grid);
            }
        }
        out.flush()
    }

    pub(crate) fn clear_terminal(&mut self, out: &mut impl Write) -> io::Result<()> {
        match &mut self.renderer {
            Renderer::Herdr(renderer) => renderer.clear(out),
            Renderer::Virtual(uploads) => uploads.clear(out),
        }
    }
}

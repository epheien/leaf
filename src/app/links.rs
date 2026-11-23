use super::{App, LinkFlash};
use crate::markdown::{LinkId, LinkSpan};
use percent_encoding::percent_decode_str;
use std::{
    collections::{HashMap, HashSet},
    path::{Component, Path, PathBuf},
};
use syntect::{highlighting::ThemeSet, parsing::SyntaxSet};

pub(super) fn link_spans_to_map(link_spans: Vec<LinkSpan>) -> HashMap<usize, Vec<LinkSpan>> {
    let mut map: HashMap<usize, Vec<LinkSpan>> = HashMap::new();
    for span in link_spans {
        map.entry(span.line_idx).or_default().push(span);
    }
    map
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct ScreenGeometryCacheKey {
    scroll: usize,
    width: u16,
    height: u16,
    gutter: usize,
}

enum LinkOrigin {
    File(PathBuf),
    Stdin(String),
}

pub(super) struct LinkVisit {
    origin: LinkOrigin,
    position: ReadingPosition,
}

pub(super) struct ReadingPosition {
    source_line: usize,
    row_in_line: usize,
}

impl App {
    pub(crate) fn set_links(&mut self, link_urls: Vec<String>, link_spans: Vec<LinkSpan>) {
        self.link_urls = link_urls;
        self.link_spans_by_line = link_spans_to_map(link_spans);
        self.screen_geometry = crate::render::ScreenGeometry::default();
        self.screen_geometry_cache = None;
        self.link_select = None;
    }

    pub(crate) fn link_url(&self, id: LinkId) -> Option<&str> {
        self.link_urls.get(id.0).map(String::as_str)
    }

    pub(crate) fn link_span(&self, line_idx: usize, span_idx: usize) -> Option<&LinkSpan> {
        self.link_spans_by_line.get(&line_idx)?.get(span_idx)
    }

    pub(crate) fn link_at_position(&self, col: u16, row: u16) -> Option<&LinkSpan> {
        let (line, index) = self.find_hovered_link(col, row)?;
        self.link_span(line, index)
    }

    pub(crate) fn find_hovered_link(&self, col: u16, row: u16) -> Option<(usize, usize)> {
        let (column, row) = self.screen_cell(col, row)?;
        let links = &self.screen_geometry.links;
        let first = links.partition_point(|link| link.row < row);
        links[first..]
            .iter()
            .take_while(|link| link.row == row)
            .find(|link| link.start_col <= column && column < link.end_col)
            .map(|link| (self.screen_geometry.row_lines[row], link.span_idx))
    }

    pub(crate) fn line_idx_at(&self, col: u16, row: u16) -> Option<usize> {
        let (_, row) = self.screen_cell(col, row)?;
        self.screen_geometry.row_lines.get(row).copied()
    }

    pub(super) fn screen_cell(&self, col: u16, row: u16) -> Option<(usize, usize)> {
        let area = crate::render::inner_content_area(self.content_area);
        if !area.contains(ratatui::layout::Position::new(col, row)) {
            return None;
        }
        Some((usize::from(col - area.x), usize::from(row - area.y)))
    }

    pub(crate) fn refresh_screen_geometry(
        &mut self,
        lines: &[ratatui::text::Line<'_>],
        width: u16,
        height: u16,
    ) {
        let key = ScreenGeometryCacheKey {
            scroll: self.scroll,
            width,
            height,
            gutter: self.line_number_gutter_width(),
        };
        if self.screen_geometry_cache == Some(key) {
            return;
        }
        self.screen_geometry = crate::render::screen_geometry(
            lines,
            &self.link_spans_by_line,
            key.scroll,
            key.gutter,
            width,
            height,
        );
        self.screen_geometry_cache = Some(key);
        self.retain_visible_link_selection();
    }

    fn visible_link_ids(&self) -> Vec<LinkId> {
        let mut seen = HashSet::new();
        self.screen_geometry
            .links
            .iter()
            .filter_map(|link| {
                self.link_span(self.screen_geometry.row_lines[link.row], link.span_idx)
            })
            .map(|span| span.link_id)
            .filter(|id| seen.insert(*id))
            .collect()
    }

    pub(crate) fn is_link_select_mode(&self) -> bool {
        self.link_select.is_some()
    }

    pub(crate) fn selected_link(&self) -> Option<LinkId> {
        self.link_select
    }

    pub(crate) fn selected_link_url(&self) -> Option<&str> {
        self.link_url(self.link_select?)
    }

    pub(crate) fn enter_link_select_mode(&mut self) {
        match self.visible_link_ids().first() {
            Some(&id) => {
                self.clear_active_goto_line();
                self.link_select = Some(id);
            }
            None => self.set_link_flash(LinkFlash::NoneVisible),
        }
    }

    pub(crate) fn exit_link_select_mode(&mut self) -> bool {
        let was_active = self.link_select.is_some();
        self.link_select = None;
        was_active
    }

    pub(crate) fn link_select_next(&mut self) {
        self.step_link_selection(true);
    }

    pub(crate) fn link_select_prev(&mut self) {
        self.step_link_selection(false);
    }

    fn step_link_selection(&mut self, forward: bool) {
        let ids = self.visible_link_ids();
        let Some(index) = ids.iter().position(|id| Some(*id) == self.link_select) else {
            self.link_select = None;
            return;
        };
        let next = if forward {
            (index + 1) % ids.len()
        } else {
            (index + ids.len() - 1) % ids.len()
        };
        self.link_select = Some(ids[next]);
    }

    fn retain_visible_link_selection(&mut self) {
        if self
            .link_select
            .is_some_and(|id| !self.visible_link_ids().contains(&id))
        {
            self.link_select = None;
        }
    }

    fn link_target(&self, id: LinkId) -> Option<LinkTarget<'_>> {
        let destination = self.link_url(id)?;
        Some(if destination.starts_with('#') {
            LinkTarget::CurrentFile
        } else {
            LinkTarget::Url(destination)
        })
    }

    pub(crate) fn copy_link_with(&mut self, id: LinkId, copy: impl FnOnce(&str) -> bool) {
        let copied = match self.link_target(id) {
            Some(LinkTarget::Url(url)) => copy(url),
            Some(LinkTarget::CurrentFile) => copy(self.filename()),
            None => return,
        };
        self.link_select = None;
        self.set_link_flash(if copied {
            LinkFlash::Copied
        } else {
            LinkFlash::CopyFailed
        });
    }

    pub(crate) fn open_link_with(
        &mut self,
        id: LinkId,
        ss: &SyntaxSet,
        themes: &ThemeSet,
        open: impl FnOnce(&str),
    ) {
        match self.link_target(id) {
            Some(LinkTarget::Url(url)) => {
                let Some(relative) = relative_markdown_path(url) else {
                    return open(url);
                };
                let base = self
                    .filepath()
                    .and_then(Path::parent)
                    .unwrap_or(Path::new(""));
                let path = base.join(relative);
                let Some(src) = read_linked_file(&path) else {
                    self.exit_link_select_mode();
                    self.set_link_flash(LinkFlash::OpenFailed);
                    return;
                };
                let position = self.reading_position();
                let origin = match &self.filepath {
                    Some(path) => LinkOrigin::File(path.clone()),
                    None => LinkOrigin::Stdin(std::mem::take(&mut self.source)),
                };
                self.link_history.push(LinkVisit { origin, position });
                self.install_source(Some(path), src, ss, themes);
            }
            Some(LinkTarget::CurrentFile) => {
                if let Some(path) = self.filepath() {
                    open(&path.display().to_string());
                }
            }
            None => {}
        }
    }

    pub(crate) fn go_back_link(&mut self, ss: &SyntaxSet, themes: &ThemeSet) -> bool {
        let Some(visit) = self.link_history.pop() else {
            return false;
        };
        let (path, src) = match visit.origin {
            LinkOrigin::File(ref path) => {
                let Some(src) = read_linked_file(path) else {
                    self.link_history.push(visit);
                    self.set_link_flash(LinkFlash::BackFailed);
                    return true;
                };
                (Some(path.clone()), src)
            }
            LinkOrigin::Stdin(src) => (None, src),
        };
        self.install_source(path, src, ss, themes);
        // The restored document's TOC or line numbers can change the available width.
        crate::runtime::sync_render_width_for_app(self.terminal_width, self, ss, themes);
        self.scroll_to(self.row_for_reading_position(visit.position));
        true
    }

    pub(super) fn reading_position(&self) -> ReadingPosition {
        let source_line = self.source_line_at(self.scroll);
        let row_in_line = self
            .source_line_map
            .iter()
            .take(self.scroll)
            .filter(|&&line| line == source_line)
            .count();
        ReadingPosition {
            source_line,
            row_in_line,
        }
    }

    pub(super) fn row_for_reading_position(&self, position: ReadingPosition) -> usize {
        self.source_line_map
            .iter()
            .enumerate()
            .filter(|&(_, &line)| line == position.source_line)
            .map(|(row, _)| row)
            .take(position.row_in_line + 1)
            .last()
            .or_else(|| {
                self.source_line_map
                    .iter()
                    .position(|&line| line > position.source_line)
            })
            .unwrap_or(self.max_scroll())
    }
}

fn read_linked_file(path: &Path) -> Option<String> {
    if path.is_file() {
        super::mode::read_text_file(path).ok()
    } else {
        None
    }
}

fn relative_markdown_path(destination: &str) -> Option<PathBuf> {
    let raw_path = destination.split(['?', '#']).next()?;
    // A URI scheme or a Windows drive prefix can both look like a filename.
    let first_segment = raw_path.split(['/', '\\']).next()?;
    if first_segment.contains(':') {
        return None;
    }
    let decoded = percent_decode_str(raw_path).decode_utf8().ok()?;
    let path = Path::new(decoded.as_ref());
    if decoded.starts_with(['/', '\\'])
        || matches!(path.components().next(), Some(Component::Prefix(_)))
    {
        return None;
    }
    App::is_markdown_extension(path.extension()?.to_str()?).then(|| path.to_path_buf())
}

enum LinkTarget<'a> {
    Url(&'a str),
    CurrentFile,
}

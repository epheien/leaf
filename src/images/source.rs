use image::{ImageFormat, ImageReader, Limits};
use percent_encoding::percent_decode_str;
use std::{
    borrow::Cow,
    fs::File,
    io::{self, Cursor, Read},
    path::{Path, PathBuf},
    time::Duration,
};

const MAX_BYTES: u64 = 16 * 1024 * 1024;

#[derive(Clone, PartialEq, Eq, Hash)]
pub(super) enum Source {
    File(PathBuf),
    Web(String),
    Formula {
        tex: String,
        display: bool,
        color: ratatui::style::Color,
    },
}

impl Source {
    pub(super) fn resolve(document: Option<&Path>, destination: &str) -> Option<Self> {
        if destination.starts_with("https://") || destination.starts_with("http://") {
            return Some(Self::Web(destination.to_owned()));
        }
        let path = destination.split(['?', '#']).next()?;
        if path.is_empty() || path.contains("://") || path.starts_with("//") {
            return None;
        }
        let decoded = percent_decode_str(path).decode_utf8().ok()?;
        let dir = document.and_then(Path::parent).unwrap_or(Path::new(""));
        Some(Self::File(dir.join(decoded.as_ref())))
    }

    pub(super) fn load(self) -> Option<Picture> {
        let mut bytes = Vec::new();
        match self {
            Self::Formula {
                tex,
                display,
                color,
            } => return super::math::render(&tex, display, color),
            Self::File(path) => {
                if !path.is_file() {
                    return None;
                }
                let file = File::open(path).ok()?;
                if file.metadata().ok()?.len() > MAX_BYTES {
                    return None;
                }
                file.take(MAX_BYTES + 1).read_to_end(&mut bytes).ok()?;
            }
            Self::Web(url) => {
                let agent: ureq::Agent = ureq::Agent::config_builder()
                    .timeout_global(Some(Duration::from_secs(8)))
                    .build()
                    .into();
                let mut response = agent.get(&url).call().ok()?;
                response
                    .body_mut()
                    .as_reader()
                    .take(MAX_BYTES + 1)
                    .read_to_end(&mut bytes)
                    .ok()?;
            }
        }
        if bytes.len() as u64 > MAX_BYTES {
            return None;
        }
        Picture::decode(bytes)
    }
}

pub(super) struct Picture {
    pub(super) png: Vec<u8>,
    /// Original dimensions used for layout.
    pub(super) size: (u32, u32),
    /// Encoded dimensions before any placement-specific padding.
    pub(super) png_size: (u32, u32),
}

impl Picture {
    pub(super) fn upload_png(
        &self,
        canvas: Option<(u32, u32)>,
    ) -> image::ImageResult<Cow<'_, [u8]>> {
        let Some((w, h)) = canvas else {
            return Ok(Cow::Borrowed(&self.png));
        };
        let source = image::load_from_memory_with_format(&self.png, ImageFormat::Png)?.into_rgba8();
        let mut canvas = image::RgbaImage::new(w, h);
        let x = (w - source.width()) / 2;
        let y = (h - source.height()) / 2;
        image::imageops::replace(&mut canvas, &source, i64::from(x), i64::from(y));
        let mut bytes = Cursor::new(Vec::new());
        canvas.write_to(&mut bytes, ImageFormat::Png)?;
        Ok(Cow::Owned(bytes.into_inner()))
    }

    pub(super) fn decode(bytes: Vec<u8>) -> Option<Self> {
        let reader = || {
            ImageReader::new(Cursor::new(&bytes))
                .with_guessed_format()
                .ok()
        };
        let (w, h) = reader()?.into_dimensions().ok()?;
        if w == 0 || h == 0 || u64::from(w) * u64::from(h) > 16_000_000 {
            return None;
        }
        let mut reader = reader()?;
        let format = reader.format()?;
        let mut limits = Limits::default();
        limits.max_alloc = Some(128 * 1024 * 1024);
        reader.limits(limits);
        let image = reader.decode().ok()?;
        let image = if w > 1600 || h > 1600 {
            image.thumbnail(1600, 1600)
        } else {
            image
        };
        let png_size = (image.width(), image.height());
        let png = if format == ImageFormat::Png && png_size == (w, h) {
            bytes
        } else {
            let mut png = io::Cursor::new(Vec::new());
            image.write_to(&mut png, ImageFormat::Png).ok()?;
            png.into_inner()
        };
        Some(Picture {
            png,
            size: (w, h),
            png_size,
        })
    }
}

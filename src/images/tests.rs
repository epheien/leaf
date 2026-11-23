use super::*;
use image::{DynamicImage, ImageFormat};
use ratatui::layout::Rect;
use std::io::Cursor;

#[test]
fn resolves_encoded_paths_beside_the_markdown_and_keeps_web_queries() {
    let doc = Some(Path::new("docs/guide.md"));
    assert!(
        matches!(Source::resolve(doc, "../assets/a%20b.png#preview"),
        Some(Source::File(p)) if p == Path::new("docs/../assets/a b.png"))
    );
    let url = "https://example.org/img?id=2#preview";
    assert!(matches!(Source::resolve(doc, url), Some(Source::Web(s)) if s == url));
    assert!(Source::resolve(doc, "ftp://example.org/img").is_none());
}

#[test]
fn decodes_supported_formats_and_skips_invalid_images() {
    let input = DynamicImage::new_rgb8(9, 5);
    for format in [
        ImageFormat::Png,
        ImageFormat::Jpeg,
        ImageFormat::Gif,
        ImageFormat::WebP,
    ] {
        let mut bytes = Cursor::new(Vec::new());
        input.write_to(&mut bytes, format).unwrap();
        let picture = Picture::decode(bytes.into_inner()).unwrap();
        assert_eq!(picture.size, (9, 5));
        assert_eq!(image::guess_format(&picture.png).unwrap(), ImageFormat::Png);
    }
    assert!(Picture::decode(b"not an image".to_vec()).is_none());
}

#[test]
fn uploads_protocol_sized_chunks_and_escapes_each_apc_for_tmux() {
    let data = vec![0; 3073];
    let chunk1 = format!("a=t,t=d,f=100,i=7,q=2,m=1;{}", "A".repeat(4096));
    let chunk2 = "q=2,m=0;AA==";
    for transport in [Transport::Direct, Transport::Tmux] {
        let mut bytes = Vec::new();
        transport.upload(&mut bytes, 7, &data).unwrap();
        let expected: String = [chunk1.as_str(), chunk2]
            .into_iter()
            .map(|body| match transport {
                Transport::Direct => format!("\x1b_G{body}\x1b\\"),
                Transport::Tmux => format!("\x1bPtmux;\x1b\x1b_G{body}\x1b\x1b\\\x1b\\"),
            })
            .collect();
        assert_eq!(bytes, expected.as_bytes());
    }
}

#[test]
fn visible_placements_survive_redraw_resize_and_document_replacement() {
    let mut images = Images::new(Transport::Direct, (8, 16));
    let picture = Picture {
        png: vec![1, 2, 3],
        size: (128, 64),
    };
    let id = 0x010203;
    images.ids.insert("test.png".into(), id);
    images.pictures.insert(id, picture);
    let rows = images.layout(None, "test.png", 8);
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].width(), 8);
    assert_eq!(crate::markdown::build_searchable_lines(&rows), ["", ""]);
    let mut frame = Buffer::empty(Rect::new(0, 0, 8, 1));
    frame.set_line(0, 0, &rows[1], 8);
    assert_eq!(frame[(1, 0)].fg, Color::Rgb(1, 2, 3));
    assert_eq!(frame[(1, 0)].symbol(), "\u{10eeee}\u{030d}\u{030d}");
    let mut commands = Vec::new();
    images.present(&frame, &mut commands).unwrap();
    let first = std::str::from_utf8(&commands).unwrap();
    assert!(first.contains("a=t,") && first.contains("c=8,r=2"));
    commands.clear();
    images.present(&frame, &mut commands).unwrap();
    assert!(commands.is_empty());
    images.layout(None, "test.png", 4);
    images.present(&frame, &mut commands).unwrap();
    let resized = std::str::from_utf8(&commands).unwrap();
    assert!(!resized.contains("a=t,") && resized.contains("c=4,r=1"));
    commands.clear();
    images.reset_document();
    frame.reset();
    images.present(&frame, &mut commands).unwrap();
    assert_eq!(commands, b"\x1b_Ga=d,d=I,q=2,i=66051\x1b\\");
}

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
    images.ids.insert(Source::File("test.png".into()), id);
    images.pictures.insert(id, picture);
    let rows = images.layout(None, Graphic::Image("test.png"), 8);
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
    images.layout(None, Graphic::Image("test.png"), 4);
    images.present(&frame, &mut commands).unwrap();
    let resized = std::str::from_utf8(&commands).unwrap();
    assert!(!resized.contains("a=t,") && resized.contains("c=4,r=1"));
    commands.clear();
    images.reset_document();
    frame.reset();
    images.present(&frame, &mut commands).unwrap();
    assert_eq!(commands, b"\x1b_Ga=d,d=I,q=2,i=66051\x1b\\");
}

#[test]
fn typesets_fractions_matrices_and_integrals_as_transparent_pngs() {
    let color = Color::Rgb(87, 163, 124);
    for tex in [
        r"\frac{1}{\sqrt{x^2+1}}",
        r"\begin{pmatrix}a & b \\ c & d\end{pmatrix}",
        r"\int_0^\infty e^{-x^2}\,dx",
    ] {
        let picture = math::render(tex, true, color).unwrap();
        let png = image::load_from_memory(&picture.png).unwrap().to_rgba8();
        assert_eq!(png.dimensions(), picture.size);
        assert!(png.pixels().any(|p| p[3] == 0));
        assert!(png.pixels().any(|p| p.0 == [87, 163, 124, 255]));
        assert_eq!(math::grid(picture.size, (8, 16), 80, false).1, 1);
        assert!(math::grid(picture.size, (8, 16), 80, true).1 >= 2);
    }
    assert!(math::render(r"\unknownLeaf{x}", false, color).is_none());
}

#[test]
fn inline_and_block_math_share_the_image_lifecycle_and_keep_text_for_reading() {
    use crate::markdown::{build_searchable_lines, parse_markdown_with_images};
    use crate::tests::{test_assets, test_md_theme};
    use std::time::{Duration, Instant};

    let (ss, theme) = test_assets();
    let md = test_md_theme();
    let source = r"# Title $x^2$

Some words for wrapping around $E = mc^2$ and then more text.

| Name | Math |
| --- | --- |
| Area | $x^2$ |

$$\frac{a+b}{c}$$

```tex
\int_0^1 x\,dx
```

Unknown $\unknownLeaf{x}$.
";
    let mut images = Images::new(Transport::Direct, (8, 16));
    let parse = |images: &mut Images| {
        parse_markdown_with_images(
            source,
            &ss,
            &theme,
            32,
            &md,
            false,
            false,
            false,
            &mut |graphic, width| images.layout(None, graphic, width),
        )
    };
    parse(&mut images);
    assert_eq!(
        images.pending, 5,
        "the heading and table reuse one equation"
    );
    let deadline = Instant::now() + Duration::from_secs(10);
    while images.loading() {
        assert!(Instant::now() < deadline, "formula loader timed out");
        images.poll();
        std::thread::sleep(Duration::from_millis(1));
    }
    let parsed = parse(&mut images);
    assert!(
        !images.loading(),
        "failed formulas should not be retried on redraw"
    );
    assert!(parsed.toc[0].title.contains("x²"));
    let logical = build_searchable_lines(&parsed.lines);
    let mut painted = parsed.lines.clone();
    images.paint_inline(&mut painted);
    for needle in ["Title", "mc²", "Area"] {
        let i = logical
            .iter()
            .position(|line| line.contains(needle))
            .unwrap();
        assert!(painted[i].to_string().contains(PLACEHOLDER), "{needle}");
        assert_eq!(painted[i].width(), parsed.lines[i].width());
        assert!(painted[i].width() <= 32);
    }
    let unsupported = painted
        .iter()
        .find(|line| line.to_string().contains("unknownLeaf"))
        .unwrap();
    assert!(!unsupported.to_string().contains(PLACEHOLDER));
    for block in &parsed.code_blocks {
        assert!(painted[block.rendered_start + 1]
            .to_string()
            .contains(PLACEHOLDER));
        assert!(block.raw_content.contains('\\'));
    }
    assert_eq!(parsed.code_blocks.len(), 2);
    let mut app = crate::app::App::new(vec![], vec![], "math.md".into(), false, false, None, None);
    app.replace_content(parsed);
    for query in ["mc²", "a+b"] {
        app.set_search_query(query);
        app.run_search();
        assert_eq!(app.search_match_count(), 1, "{query}");
    }
}

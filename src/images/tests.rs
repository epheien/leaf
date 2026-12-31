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
fn thumbnail_keeps_original_layout_size_and_reports_uploaded_pixels() {
    let mut bytes = Cursor::new(Vec::new());
    DynamicImage::new_rgb8(3200, 32)
        .write_to(&mut bytes, ImageFormat::Png)
        .unwrap();
    let picture = Picture::decode(bytes.into_inner()).unwrap();
    assert_eq!(picture.size, (3200, 32));
    assert_eq!(picture.png_size, (1600, 16));
    let png = image::load_from_memory(&picture.png).unwrap();
    assert_eq!((png.width(), png.height()), picture.png_size);
}

#[test]
fn uploads_protocol_sized_chunks_and_escapes_each_apc_for_tmux() {
    let data = vec![0; 3073];
    let chunk1 = format!("a=t,t=d,f=100,i=7,q=2,m=1;{}", "A".repeat(4096));
    let chunk2 = "q=2,m=0;AA==";
    for transport in [Transport::Direct, Transport::Herdr, Transport::Tmux] {
        let mut bytes = Vec::new();
        transport.upload(&mut bytes, 7, &data).unwrap();
        let expected: String = [chunk1.as_str(), chunk2]
            .into_iter()
            .map(|body| match transport {
                Transport::Direct | Transport::Herdr => format!("\x1b_G{body}\x1b\\"),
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
        png_size: (128, 64),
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
    images.present(&mut frame, &mut commands).unwrap();
    let first = std::str::from_utf8(&commands).unwrap();
    assert!(first.contains("a=t,") && first.contains("c=8,r=2"));
    commands.clear();
    images.present(&mut frame, &mut commands).unwrap();
    assert!(commands.is_empty());
    images.layout(None, Graphic::Image("test.png"), 4);
    images.present(&mut frame, &mut commands).unwrap();
    let resized = std::str::from_utf8(&commands).unwrap();
    assert!(!resized.contains("a=t,") && resized.contains("c=4,r=1"));
    commands.clear();
    images.reset_document();
    frame.reset();
    images.present(&mut frame, &mut commands).unwrap();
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
            &[],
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

fn chart_rows(images: &mut Images, id: u32) -> Vec<Line<'static>> {
    let path = format!("{id}.png");
    images.ids.insert(Source::File(path.clone().into()), id);
    images.pictures.insert(
        id,
        Picture {
            png: vec![1, 2, 3],
            size: (3200, 3200),
            png_size: (1600, 1600),
        },
    );
    images.layout(None, Graphic::Image(&path), 8)
}

fn present(images: &mut Images, buffer: &mut Buffer) -> String {
    let mut out = Vec::new();
    images.present(buffer, &mut out).unwrap();
    String::from_utf8(out).unwrap()
}

#[test]
fn tmux_keeps_the_virtual_placement_until_resize_or_document_change() {
    let mut images = Images::new(Transport::Tmux, (8, 16));
    assert!(!images.should_batch_scroll());
    let lines = chart_rows(&mut images, 7);
    assert!(images.should_batch_scroll());
    let mut frame = Buffer::empty(Rect::new(0, 0, 10, 1));
    frame.set_line(1, 0, &lines[0], 8);
    let original = frame.clone();
    let first = present(&mut images, &mut frame);
    assert_eq!(frame, original, "tmux must retain the placeholder cells");
    assert_eq!(first.matches("a=t,").count(), 1);
    assert!(first.contains("\x1bPtmux;\x1b\x1b_Ga=p,U=1,q=2,i=7,p=1,c=8,r=4\x1b\x1b\\\x1b\\"));

    frame.reset();
    assert!(present(&mut images, &mut frame).is_empty());
    frame.set_line(2, 0, &lines[2], 8);
    assert!(present(&mut images, &mut frame).is_empty());

    frame.reset();
    assert!(present(&mut images, &mut frame).is_empty());
    let smaller = images.layout(None, Graphic::Image("7.png"), 4);
    frame.set_line(1, 0, &smaller[0], 4);
    assert_eq!(
        present(&mut images, &mut frame),
        "\x1bPtmux;\x1b\x1b_Ga=p,U=1,q=2,i=7,p=1,c=4,r=2\x1b\x1b\\\x1b\\"
    );

    frame.reset();
    assert!(present(&mut images, &mut frame).is_empty());
    images.reset_document();
    assert_eq!(
        present(&mut images, &mut frame),
        "\x1bPtmux;\x1b\x1b_Ga=d,d=I,q=2,i=7\x1b\x1b\\\x1b\\"
    );
}

#[test]
fn tmux_evicts_the_least_recently_visible_upload_and_reloads_it_on_demand() {
    let mut images = Images::new(Transport::Tmux, (8, 16));
    let mut frame = Buffer::empty(Rect::new(0, 0, 8, 1));
    let mut show = |id| {
        let chart = chart_rows(&mut images, id);
        frame.set_line(0, 0, &chart[0], 8);
        present(&mut images, &mut frame)
    };
    for id in 1..=3 {
        assert!(show(id).contains("a=t,"));
    }
    assert!(show(1).is_empty());
    let fourth = show(4);
    assert!(fourth.contains("a=d,d=I,q=2,i=2"));
    assert!(show(1).is_empty());
    assert!(show(2).contains("a=t,t=d,f=100,i=2,"));

    let mut out = Vec::new();
    images.clear_terminal(&mut out).unwrap();
    assert_eq!(
        String::from_utf8(out).unwrap().matches("a=d,d=I").count(),
        3
    );
}

#[test]
fn tmux_never_evicts_visible_images_to_meet_the_pixel_budget() {
    let mut images = Images::new(Transport::Tmux, (8, 16));
    let mut frame = Buffer::empty(Rect::new(0, 0, 8, 4));
    // Four 1600x1600 images exceed the budget even without any idle uploads.
    for row in 0..4 {
        let chart = chart_rows(&mut images, u32::from(row) + 1);
        frame.set_line(0, row, &chart[0], 8);
    }
    let first = present(&mut images, &mut frame);
    assert_eq!(first.matches("a=t,").count(), 4);
    assert!(!first.contains("a=d,"));
    assert!(present(&mut images, &mut frame).is_empty());

    // Hiding just one image makes it the only eligible eviction candidate.
    frame.set_string(0, 1, "        ", ratatui::style::Style::default());
    assert_eq!(
        present(&mut images, &mut frame),
        "\x1bPtmux;\x1b\x1b_Ga=d,d=I,q=2,i=2\x1b\x1b\\\x1b\\"
    );
}

#[test]
fn tmux_bounds_the_number_of_idle_uploads_even_for_tiny_images() {
    let mut images = Images::new(Transport::Tmux, (8, 16));
    let mut frame = Buffer::empty(Rect::new(0, 0, 8, 1));
    for id in 1..=9 {
        let chart = chart_rows(&mut images, id);
        images.pictures.get_mut(&id).unwrap().png_size = (64, 64);
        frame.set_line(0, 0, &chart[0], 8);
        assert!(!present(&mut images, &mut frame).contains("a=d,"));
    }
    frame.reset();
    let evicted = present(&mut images, &mut frame);
    assert_eq!(evicted.matches("a=d,").count(), 1);
    assert!(evicted.contains("d=I,q=2,i=1"));
    assert!(present(&mut images, &mut frame).is_empty());
}

#[test]
fn direct_terminal_still_deletes_images_immediately_when_hidden() {
    let mut images = Images::new(Transport::Direct, (8, 16));
    let lines = chart_rows(&mut images, 7);
    assert!(!images.should_batch_scroll());
    let mut frame = Buffer::empty(Rect::new(0, 0, 8, 1));
    frame.set_line(0, 0, &lines[0], 8);
    present(&mut images, &mut frame);
    frame.reset();
    assert_eq!(
        present(&mut images, &mut frame),
        "\x1b_Ga=d,d=I,q=2,i=7\x1b\\"
    );
}

#[test]
fn herdr_fits_formulas_to_the_pixel_aspect_of_their_cells() {
    // A wide equation leaves space above and below. A narrow one needs
    // transparent columns instead. Keep the existing raster size limit.
    assert_eq!(
        math::canvas_size((325, 45), (17, 2), (8, 16)),
        Some((325, 76))
    );
    assert_eq!(math::canvas_size((8, 48), (1, 1), (10, 24)), Some((20, 48)));
    assert_eq!(math::canvas_size((28, 24), (1, 1), (8, 16)), Some((28, 56)));
    assert_eq!(math::canvas_size((8, 48), (1, 1), (0, 0)), None);
    assert_eq!(math::canvas_size((4000, 1), (1, 1), (8, 16)), None);
}

#[test]
fn herdr_centers_the_formula_once_before_scrolling_and_cropping() {
    let mut images = Images::new(Transport::Herdr, (8, 16));
    let color = Color::White;
    let tex = "x^2+y";
    let picture = math::render(tex, true, color).unwrap();
    let original = image::load_from_memory(&picture.png).unwrap().into_rgba8();
    images.ids.insert(
        Source::Formula {
            tex: tex.into(),
            display: true,
            color,
        },
        7,
    );
    images.pictures.insert(7, picture);
    let formula = Graphic::DisplayMath { tex, color };
    let rows = images.layout(None, formula, 80);
    let placement = *images.layout.values().next().unwrap();
    let (cols, height) = placement.grid;
    assert_eq!(height, 2);
    let size = placement.canvas.unwrap();
    let png = images.pictures[&7]
        .upload_png(Some(size))
        .unwrap()
        .into_owned();
    let padded = image::load_from_memory(&png).unwrap().into_rgba8();
    assert_eq!(padded.dimensions(), size);
    let top = (size.1 - original.height()) / 2;
    assert!(top > 0);
    assert!(padded
        .rows()
        .take(top as usize)
        .flatten()
        .all(|p| p[3] == 0));
    assert_eq!(
        image::imageops::crop_imm(&padded, 0, top, size.0, original.height()).to_image(),
        original
    );

    let mut frame = Buffer::empty(Rect::new(0, 0, cols, 1));
    frame.set_line(0, 0, &rows[0], cols);
    let first = present(&mut images, &mut frame);
    assert!(first.contains(&crate::clipboard::base64_encode(&png)));
    assert!(first.contains(&format!("x=0,y=0,w={},h={},", size.0, size.1 / 2)));
    frame.set_line(0, 0, &rows[1], cols);
    let moved = present(&mut images, &mut frame);
    assert!(!moved.contains("a=t,"));
    assert!(moved.contains(&format!(
        "x=0,y={},w={},h={},",
        size.1 / 2,
        size.0,
        size.1 - size.1 / 2
    )));
}

#[test]
fn only_herdr_needs_a_new_formula_upload_when_cell_aspect_changes() {
    for transport in [Transport::Herdr, Transport::Direct, Transport::Tmux] {
        let mut images = Images::new(transport, (8, 16));
        let color = Color::White;
        let tex = "x";
        images.ids.insert(
            Source::Formula {
                tex: tex.into(),
                display: false,
                color,
            },
            7,
        );
        images
            .pictures
            .insert(7, math::render(tex, false, color).unwrap());
        let formula = Graphic::InlineMath {
            tex,
            text: tex,
            color,
        };
        let mut draw = |cell| {
            images.cell = cell;
            let rows = images.layout(None, formula, 1);
            let mut frame = Buffer::empty(Rect::new(0, 0, 1, 1));
            frame.set_line(0, 0, &rows[0], 1);
            present(&mut images, &mut frame)
        };
        assert!(draw((8, 16)).contains("a=t,"));
        assert_eq!(
            draw((10, 16)).contains("a=t,"),
            transport == Transport::Herdr
        );
        // Returning to the original cell size should hit the upload cache.
        assert!(!draw((8, 16)).contains("a=t,"));
    }
}

#[test]
fn herdr_scroll_reuses_one_placement_and_crops_the_uploaded_thumbnail() {
    let mut images = Images::new(Transport::Herdr, (8, 16));
    let lines = chart_rows(&mut images, 7);
    let mut frame = Buffer::empty(Rect::new(0, 0, 12, 3));
    let draw = |frame: &mut Buffer, start: usize| {
        frame.set_line(2, 1, &lines[start], 8);
        frame.set_line(2, 2, &lines[start + 1], 8);
    };
    draw(&mut frame, 0);
    let first = present(&mut images, &mut frame);
    assert_eq!(first.matches("a=t,").count(), 1);
    assert_eq!(first.matches("a=p,").count(), 1);
    assert!(first.contains("\x1b[2;3H\x1b_Ga=p,q=2,C=1,i=7,p=1,x=0,y=0,w=1600,h=800,c=8,r=2"));
    assert!(frame.content.iter().all(|cell| cell.symbol() == " "));
    draw(&mut frame, 0);
    assert!(present(&mut images, &mut frame).is_empty());

    draw(&mut frame, 1);
    let moved = present(&mut images, &mut frame);
    assert!(moved.contains("i=7,p=1,x=0,y=400,w=1600,h=800,c=8,r=2"));
    assert!(!moved.contains("a=t,") && !moved.contains("a=d,"));

    frame.reset();
    assert_eq!(
        present(&mut images, &mut frame),
        "\x1b_Ga=d,d=i,q=2,i=7,p=1\x1b\\"
    );
    draw(&mut frame, 0);
    let back = present(&mut images, &mut frame);
    assert!(back.contains("a=p,") && !back.contains("a=t,"));
    frame.reset();
    present(&mut images, &mut frame);
    images.reset_document();
    assert_eq!(
        present(&mut images, &mut frame),
        "\x1b_Ga=d,d=I,q=2,i=7\x1b\\"
    );
}

#[test]
fn herdr_keeps_placement_ids_distinct_across_images_while_scrolling() {
    let mut images = Images::new(Transport::Herdr, (8, 16));
    let first = chart_rows(&mut images, 7);
    let second = chart_rows(&mut images, 8);
    let mut frame = Buffer::empty(Rect::new(0, 0, 8, 2));

    frame.set_line(0, 1, &first[3], 8);
    assert!(present(&mut images, &mut frame).contains("i=7,p=1,"));

    // Neokitty tracks p across the whole terminal, even when i differs.
    frame.reset();
    frame.set_line(0, 0, &first[3], 8);
    frame.set_line(0, 1, &second[0], 8);
    let both = present(&mut images, &mut frame);
    assert!(both.contains("i=7,p=1,") && both.contains("i=8,p=2,"));
    assert_eq!(both.matches("a=t,").count(), 1);

    frame.reset();
    frame.set_line(0, 0, &second[0], 8);
    frame.set_line(0, 1, &second[1], 8);
    let moved = present(&mut images, &mut frame);
    assert!(moved.contains("a=d,d=i,q=2,i=7,p=1"));
    assert!(moved.contains("a=p,q=2,C=1,i=8,p=2,"));
    assert!(!moved.contains("a=t,"));
}

#[test]
fn herdr_restores_the_other_copy_when_one_placement_is_hidden() {
    let mut images = Images::new(Transport::Herdr, (8, 16));
    let chart = chart_rows(&mut images, 42);
    let mut frame = Buffer::empty(Rect::new(0, 0, 16, 1));
    frame.set_line(0, 0, &chart[0], 8);
    let mut both = frame.clone();
    both.set_line(8, 0, &chart[0], 8);
    let initial = present(&mut images, &mut both.clone());
    assert_eq!(initial.matches("a=p,").count(), 2);

    let hidden = present(&mut images, &mut frame);
    let (_, after_delete) = hidden.split_once("a=d,d=i,q=2,i=42,p=2").unwrap();
    assert!(after_delete.contains("a=p,q=2,C=1,i=42,p=1,"));
    assert!(!hidden.contains("a=t,"));
    frame.set_line(0, 0, &chart[0], 8);
    assert!(present(&mut images, &mut frame).is_empty());

    // Closing the popup adds only the second copy and reuses the upload.
    let restored = present(&mut images, &mut both);
    assert_eq!(restored.matches("a=p,").count(), 1);
    assert!(restored.contains("\x1b[1;9H"));
    assert!(!restored.contains("i=42,p=1,") && !restored.contains("a=t,"));
}

#[test]
fn herdr_clips_around_overlays_and_removes_only_obsolete_placements() {
    let mut images = Images::new(Transport::Herdr, (8, 16));
    let lines = chart_rows(&mut images, 42);
    let mut frame = Buffer::empty(Rect::new(0, 0, 16, 2));
    for y in 0..2 {
        let line = &lines[usize::from(y)];
        frame.set_line(0, y, line, 8);
        frame.set_line(8, y, line, 8);
    }
    let mut covered = frame.clone();
    for y in 0..2 {
        covered.set_string(2, y, "menu", ratatui::style::Style::default());
    }
    let split = present(&mut images, &mut covered);
    assert_eq!(covered[(2, 0)].symbol(), "m");
    assert_eq!(split.matches("a=t,").count(), 1);
    assert_eq!(split.matches("a=p,").count(), 3);
    assert!(split.contains("p=1,x=0,y=0,w=400,h=800,c=2,r=2"));
    assert!(split.contains("p=2,x=1200,y=0,w=400,h=800,c=2,r=2"));
    assert!(split.contains("p=3,x=0,y=0,w=1600,h=800,c=8,r=2"));
    let restored = present(&mut images, &mut frame);
    assert!(restored.contains("a=d,d=i,q=2,i=42,p=3"));
    assert_eq!(restored.matches("a=p,").count(), 2);
    assert!(!restored.contains("a=t,"));
}

#[test]
fn herdr_can_release_an_upload_when_placing_it_fails() {
    let mut images = Images::new(Transport::Herdr, (8, 16));
    let chart = chart_rows(&mut images, 7);
    let mut frame = Buffer::empty(Rect::new(0, 0, 8, 1));
    frame.set_line(0, 0, &chart[0], 8);

    // Allow the upload to finish, then simulate a write failure on the placement.
    let mut bytes = Vec::new();
    Transport::Herdr.upload(&mut bytes, 7, &[1, 2, 3]).unwrap();
    let err = images
        .present(&mut frame, &mut bytes.as_mut_slice())
        .unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::WriteZero);
    bytes.clear();
    images.clear_terminal(&mut bytes).unwrap();
    assert_eq!(bytes, b"\x1b_Ga=d,d=I,q=2,i=7\x1b\\");
}

#[test]
fn herdr_evicts_old_charts_and_clears_active_and_cached_images() {
    let mut images = Images::new(Transport::Herdr, (8, 16));
    let mut frame = Buffer::empty(Rect::new(0, 0, 8, 1));
    for id in 1..=4 {
        let chart = chart_rows(&mut images, id);
        frame.set_line(0, 0, &chart[0], 8);
        let out = present(&mut images, &mut frame);
        assert_eq!(out.contains("d=I,q=2,i=1"), id == 4);
    }
    let mut out = Vec::new();
    images.clear_terminal(&mut out).unwrap();
    let deletes = String::from_utf8(out).unwrap();
    assert_eq!(deletes.matches("a=d,d=I").count(), 3);
    for id in 2..=4 {
        assert!(deletes.contains(&format!("i={id}\x1b\\")));
    }
    assert!(present(&mut images, &mut frame).is_empty());
}

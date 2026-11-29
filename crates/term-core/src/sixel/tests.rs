use crate::{Image, Terminal};

fn image(t: &Terminal) -> &Image {
    let p = t.visible_placements();
    assert_eq!(p.len(), 1);
    t.image(p[0].placement.image_id).unwrap()
}

#[test]
fn dense_bands_transfer_their_allocation_to_the_image() {
    let mut decoder = super::Decoder::new(&Terminal::new(80, 24), 0, true);
    for &b in b"\"1;1;32;18#1;2;100;0;0" {
        decoder.put(b).unwrap();
    }
    for band in 1..=3 {
        for &b in b"!16~!16~$#2;2;0;0;100@#1" {
            decoder.put(b).unwrap();
        }
        if band < 3 {
            decoder.put(b'-').unwrap();
            assert_eq!(decoder.packed.len(), band * 6 * 32);
            assert!(decoder.rows.is_empty());
        }
    }
    let ptr = decoder.packed.as_ptr().cast::<u8>();
    let img = decoder.finish().unwrap();
    assert_eq!(img.pixels.as_ptr(), ptr);
    assert_eq!((img.width, img.height), (32, 18));
    for (i, pixel) in img.pixels.as_chunks::<4>().0.iter().enumerate() {
        let blue = i % (32 * 6) == 0;
        assert_eq!(
            *pixel,
            if blue {
                [0, 0, 255, 255]
            } else {
                [255, 0, 0, 255]
            }
        );
    }
}

#[test]
fn a_raster_header_and_sparse_rows_do_not_reserve_a_canvas() {
    let mut decoder = super::Decoder::new(&Terminal::new(80, 24), 0, true);
    for &b in b"\"1;1;4096;4096$" {
        decoder.put(b).unwrap();
    }
    assert!(decoder.rows.is_empty());
    assert_eq!(decoder.packed.capacity(), 0);
    for &b in b"!2~-@-" {
        decoder.put(b).unwrap();
    }
    assert_eq!(decoder.packed.capacity(), 0);
    assert_eq!(decoder.rows.iter().map(Vec::len).sum::<usize>(), 13);
}

#[test]
fn late_raster_changes_preserve_dense_and_sparse_rows() {
    for transparent in [false, true] {
        for (sx, sy, declared, painted) in [(1, 1, 4, 5), (1, 1, 3, 3), (1, 2, 3, 3), (2, 1, 3, 3)]
        {
            let mut t = Terminal::new(80, 24);
            let stream = format!(
                "\x1b[48;2;1;2;3m\x1bP0;{}q\"1;1;3;6#1;2;100;0;0!3~-\
                 \"{sy};{sx};{declared};14-#2;2;0;0;100!{painted}@\x1b\\",
                u8::from(transparent)
            );
            for chunk in stream.as_bytes().chunks(3) {
                t.advance(chunk);
            }
            let img = image(&t);
            assert_eq!((img.width, img.height), (painted * sx, 14 * sy));
            for (i, pixel) in img.pixels.as_chunks::<4>().0.iter().enumerate() {
                let (x, y) = (i as u32 % img.width / sx, i as u32 / img.width / sy);
                let expected = match (x, y) {
                    (0..3, 0..6) => [255, 0, 0, 255],
                    (_, 12) => [0, 0, 255, 255],
                    _ if transparent => [0; 4],
                    _ => [1, 2, 3, 255],
                };
                assert_eq!(*pixel, expected, "at {x},{y}");
            }
        }
    }
}

#[test]
fn incomplete_cancelled_and_over_quota_dense_images_are_not_placed() {
    for suffix in [
        b"".as_slice(),
        b"\x18",
        b"\x1a",
        b"\"2;1;3;6\x1b\\",
        b"!4~\x1b\\",
    ] {
        let mut t = Terminal::new(80, 24);
        t.set_image_quota(3 * 6 * 4);
        t.advance(b"\x1bPq\"1;1;3;6!3~-");
        t.advance(suffix);
        assert_eq!(t.image_bytes(), 0);
        assert_eq!(t.cursor_position(), Some((0, 0)));
    }
}

#[test]
fn img2sixel_golden_at_every_split() {
    // img2sixel 1.10.3: 13x8 red PNG, blue rectangle (2,1) through (5,6).
    let bytes = include_bytes!("img2sixel.six");
    for split in 0..=bytes.len() {
        let mut t = Terminal::new(80, 24);
        t.advance(b"abc");
        t.advance(&bytes[..split]);
        t.advance(&bytes[split..]);
        let img = image(&t);
        assert_eq!((img.width, img.height), (13, 8));
        for (n, &pixel) in img.pixels.as_chunks::<4>().0.iter().enumerate() {
            let blue = (2..=5).contains(&(n % 13)) && (1..=6).contains(&(n / 13));
            assert_eq!(
                pixel,
                if blue {
                    [0, 0, 247, 255]
                } else {
                    [247, 0, 0, 255]
                }
            );
        }
        let v = t.visible_placements()[0];
        assert_eq!(
            (v.row, v.placement.col, v.placement.cols, v.placement.rows),
            (0, 3, 2, 1)
        );
        assert_eq!(t.cursor_position(), Some((1, 3)));
    }
}

#[test]
fn layered_pixels_hls_padding_and_transparency() {
    let mut t = Terminal::new(80, 24);
    // Reprogram the register between passes. Existing dots keep their color.
    for &b in b"\x1bP0;1q\"1;1;3;3#7;1;120;50;100!2B$#7;1;0;50;100@\x9c" {
        t.advance(&[b]);
    }
    let r = [255, 0, 0, 255];
    let b = [0, 0, 255, 255];
    let z = [0; 4];
    assert_eq!(image(&t).pixels, [b, r, z, r, r, z, z, z, z].concat());
}

#[test]
fn opaque_background_and_pixel_aspect() {
    let mut t = Terminal::new(80, 24);
    t.advance(b"\x1b[48;2;1;2;3m\x1bPq\"2;1;2;1#4;2;0;100;50@\x1b\\");
    let img = image(&t);
    assert_eq!((img.width, img.height), (2, 2));
    assert_eq!(
        img.pixels,
        [[0, 255, 128, 255], [1, 2, 3, 255]].repeat(2).concat()
    );
}

#[test]
fn aborted_or_oversize_images_do_not_place_or_move_cursor() {
    let mut t = Terminal::new(80, 24);
    t.set_image_quota(128);
    for data in [
        b"\x1bPq@\x18".as_slice(),
        b"\x1bPq@\x1a",
        b"\x1bPq@\x1b[0m",
        b"\x1bPq!4097@\x1b\\",
        b"\x1bPq!999999999999~\x1b\\",
        b"\x1bPq#256~\x1b\\",
        b"\x1bPq\"1;1;8;8\x1b\\",
        b"\x1bPq!32~\x1b\\",
        b"\x1bPq#0;2;100;0;0;99~\x1b\\",
        b"\x1bPq\x1b\\",
    ] {
        t.advance(data);
        assert_eq!(t.image_bytes(), 0, "{data:?}");
        assert_eq!(t.cursor_position(), Some((0, 0)));
    }
    t.advance(b"\x1bP7q@\x1b\\ok");
    assert_eq!(image(&t).height, 1);
    assert_eq!(t.viewport_row(1).text(), "ok");
}

#[test]
fn a_full_height_image_keeps_its_visible_bands_without_hiding_following_text() {
    let colors = [
        [255, 0, 0, 255],
        [0, 255, 0, 255],
        [0, 0, 255, 255],
        [255, 255, 0, 255],
    ];
    for (setup, row, skipped) in [
        (b"".as_slice(), 0, 1),
        (b"\x1b[?1049h", 0, 1),
        (b"\x1b[2;4r\x1b[2H", 1, 2),
    ] {
        let mut t = Terminal::new(5, 4);
        t.set_cell_pixel_size(8., 6.);
        if setup.is_empty() {
            t.set_scrollback_limit(0);
        }
        t.advance(setup);
        t.advance(b"\x1bP7q#1;2;100;0;0~-#2;2;0;100;0~-#3;2;0;0;100~-#4;2;100;100;0~\x1b\\");
        let img = image(&t);
        assert_eq!((img.width, img.height), (1, 24));
        let v = t.visible_placements()[0];
        let source = v.placement.source;
        assert_eq!((v.row, v.placement.rows), (row, 4 - skipped));
        assert_eq!((source.x, source.width), (0, 1));
        assert_eq!(
            (source.y, source.height),
            (6 * skipped as u32, 24 - 6 * skipped as u32)
        );
        let pixels = img.pixels.as_chunks::<4>().0;
        assert_eq!(
            &pixels[source.y as usize..(source.y + source.height) as usize],
            colors[skipped..]
                .iter()
                .flat_map(|c| [*c; 6])
                .collect::<Vec<_>>()
        );
        assert_eq!(t.cursor_position(), Some((3, 0)));
        t.advance(b"X");
        assert_eq!(t.viewport_row(3).text(), "X");
        assert_eq!(t.cursor_position(), Some((3, 1)));
    }
}

#[test]
fn command_budget_keeps_the_same_three_live_sixel_bands_as_unmarked_output() {
    for marked in [false, true] {
        let mut t = Terminal::new(40, 4);
        t.set_scrollback_limit(32);
        t.set_command_budget(true, 0.5);
        t.set_cell_pixel_size(8., 6.);
        if marked {
            t.advance(b"\x1b]133;A\x07$ \x1b]133;B\x07img\r\n\x1b]133;C\x07");
        } else {
            t.advance(b"$ img\r\n");
        }
        t.advance(b"\x1bP7q#1;2;100;0;0");
        for _ in 0..21 {
            t.advance(b"~-");
        }
        t.advance(b"#2;2;0;100;0~-#3;2;0;0;100~-#4;2;100;100;0~\x1b\\following text");

        assert_eq!(t.scrollback_len(), if marked { 16 } else { 22 });
        assert_eq!(t.viewport_row(3).text(), "following text");
        let placements = t.visible_placements();
        let [v] = placements.as_slice() else {
            panic!("expected one visible image fragment, got {placements:?}");
        };
        let p = v.placement;
        assert!(v.row <= 0);
        assert_eq!(v.row + p.visible_rows() as isize, 3);
        let first = p.source.y as usize + (p.skipped_rows + (-v.row) as usize) * 6;
        let img = t.image(p.image_id).unwrap();
        assert_eq!((img.width, img.height), (1, 144));
        for (band, color) in [[0, 255, 0, 255], [0, 0, 255, 255], [255, 255, 0, 255]]
            .into_iter()
            .enumerate()
        {
            let top = first + band * 6;
            assert_eq!(&img.pixels.as_chunks::<4>().0[top..top + 6], &[color; 6]);
        }
    }
}

#[test]
fn output_outside_scroll_margins_clips_at_the_bottom() {
    for (start, row, height, cursor) in [(1, 0, 48, 3), (5, 4, 16, 5), (6, 5, 16, 5)] {
        let mut t = Terminal::new(5, 6);
        t.advance(format!("\x1b[2;4r\x1b[{start}H\x1bPq\"1;1;1;96@\x1b\\X").as_bytes());
        let v = t.visible_placements()[0];
        assert_eq!(
            (v.row, v.placement.source.y, v.placement.source.height),
            (row, 0, height)
        );
        assert_eq!(t.viewport_row(cursor).text(), "X");
        if row == cursor as isize {
            assert!(v.placement.z < 0);
        }
    }
}

#[test]
fn graphics_queries_are_distinct_from_scroll_up() {
    let mut t = Terminal::new(80, 24);
    t.advance(b"hi\x1b[c\x1b[?1;1;0S\x1b[?1;4S\x1b[?2;1S\x1b[?2;4S\x1b[?3;1S\x1b[?1;3;99S");
    assert_eq!(t.take_responses(), b"\x1b[?62;4;22c\x1b[?1;0;256S\x1b[?1;0;256S\x1b[?2;0;640;384S\x1b[?2;0;4096;4096S\x1b[?3;1S\x1b[?1;2S");
    assert_eq!(t.viewport_row(0).text(), "hi");
}

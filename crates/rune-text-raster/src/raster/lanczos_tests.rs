use super::downscale_rgba;

/// Straight RGBA pixels of `width` x `height`, each from its column and row.
fn image(width: u32, height: u32, px: impl Fn(u32, u32) -> [u8; 4]) -> Vec<u8> {
    (0..height).flat_map(|y| (0..width).map(move |x| (x, y))).flat_map(|(x, y)| px(x, y)).collect()
}

#[test]
fn solid_fills_stay_solid_at_text_sizes() {
    for alpha in [255, 128, 1] {
        let src = image(48, 48, |_, _| [200, 100, 50, alpha]);
        for side in [30, 32, 37, 47] {
            let out = downscale_rgba(48, 48, &src, side, side).unwrap();
            assert_eq!(out.len(), (side * side * 4) as usize);
            assert!(out.chunks_exact(4).all(|p| p == [200, 100, 50, alpha]), "{side} {alpha}");
        }
    }
}

#[test]
fn transparent_pixels_do_not_tint_their_neighbours() {
    // Red on the left, fully transparent green on the right: no green may show.
    let src = image(48, 48, |x, _| if x < 24 { [255, 0, 0, 255] } else { [0, 255, 0, 0] });
    let out = downscale_rgba(48, 48, &src, 30, 30).unwrap();
    assert!(out.chunks_exact(4).all(|p| p[3] == 0 || (p[0] == 255 && p[1] == 0)));
}

#[test]
fn fine_detail_keeps_more_contrast_than_with_area_averaging() {
    // Stripes two pixels wide, which 30 pixels can still show.
    let src = image(48, 48, |_, y| if y % 4 < 2 { [0, 0, 0, 255] } else { [255, 255, 255, 255] });
    let contrast = |rgba: &[u8]| {
        let rows: Vec<f32> = rgba.chunks_exact(30 * 4).map(|row| f32::from(row[0])).collect();
        let mean = rows.iter().sum::<f32>() / rows.len() as f32;
        rows.iter().map(|v| (v - mean).abs()).sum::<f32>()
    };
    let sharp = downscale_rgba(48, 48, &src, 30, 30).unwrap();
    let soft = rune_image::downsample_rgba(48, 48, &src, 30, 30).unwrap();
    assert!(contrast(&sharp) > contrast(&soft) * 1.05);
}

#[test]
fn other_sizes_are_left_to_the_caller() {
    let src = image(4, 4, |_, _| [1, 2, 3, 255]);
    assert!(downscale_rgba(4, 4, &src, 5, 4).is_none());
    assert!(downscale_rgba(4, 4, &src, 0, 4).is_none());
    assert!(downscale_rgba(4, 4, &src[..60], 2, 2).is_none());
    let wide = image(1025, 1, |_, _| [1, 2, 3, 255]);
    assert!(downscale_rgba(1025, 1, &wide, 10, 1).is_none());
}

use super::*;

#[test]
fn dc_transform_preserves_coefficient_order_and_normalization() {
    let block = std::array::from_fn(|i| i as i32 * 517 - 4053);
    assert_eq!(hadamard4(hadamard4(block)), block.map(|v| 16 * v));
    let mut dc = [0; 16];
    dc[0] = 16 * 4080;
    assert_eq!(hadamard4([4080; 16]), dc);
    let mut impulse = [0; 16];
    impulse[2] = 1;
    assert_eq!(
        hadamard4(impulse),
        [1, -1, -1, 1, 1, -1, -1, 1, 1, -1, -1, 1, 1, -1, -1, 1]
    );
}

#[test]
fn level_boundaries_and_signed_reconstruction() {
    let uv = quantize(&[1, -1, 3, -3], &[1; 4], 1, 2);
    assert_eq!(uv, [0, 0, 1, -1]);
    assert_eq!(inverse_chroma_dc(uv, 3, 1), [0, 3, 0, -3]);
    assert_eq!(inverse_chroma_dc([0, 1, 0, 0], 3, 1), [1, -2, 1, -2]);
    assert_eq!(inverse_chroma_dc([0, 1, 0, 0], 48, 5), [1, -2, 1, -2]);
    let x = [0, 1, -1, 2, -2, 3, -3, 4, -4, 5, -5, 6, -6, 7, -7, 8];
    assert_eq!(
        quantize(&x, &[1; 16], 1, 2),
        [0, 0, 0, 0, 0, 1, -1, 1, -1, 1, -1, 1, -1, 2, -2, 2]
    );
    assert_eq!(
        nearest_levels(&x, &[1; 16], 2),
        [0, 0, 0, 1, 1, 1, 1, 1, 1, 1, 1, 2, 2, 2, 2, 2]
    );
    assert_eq!(
        rescale(&x, &[1; 16], 0, 2),
        [0, 0, 0, 1, 0, 1, -1, 1, -1, 1, -1, 2, -1, 2, -2, 2]
    );
    assert_eq!(inverse_step(&[0; 16], &[16; 16], 2), [1; 16]);
    assert_eq!(inverse_step(&[0; 16], &[16; 16], -2), [0; 16]);
    let steps = std::array::from_fn::<_, 64, _>(|i| i as i32 + 1);
    for shift in 16..=24 {
        assert_eq!(nearest_levels(&[1 << shift; 64], &steps, shift), steps);
        assert_eq!(
            quantize(&[-(1 << shift); 64], &steps, (1 << shift) / 3, shift),
            steps.map(|i| -i)
        );
    }
    assert_eq!(rescale(&[-2; 64], &steps, 3, 2), steps.map(|i| -4 * i));
    // Damaged DC levels still wrap before the arithmetic right shift.
    assert_eq!(rescale(&[i32::MAX; 16], &[1; 16], 0, 6), [-33554432; 16]);
    assert_eq!(rescale(&[i32::MAX; 16], &[2; 16], 0, 6), [0; 16]);
    assert_eq!(rescale(&[3; 16], &[1 << 28; 16], 3, 6), [-33554432; 16]);
    assert_eq!(inverse_chroma_dc([0, 1, 0, 0], i32::MIN, 5), [-67108864; 4]);
}

#[test]
fn intra_costs_include_each_active_pixel_once() {
    assert_eq!(
        intra_sad(&[[255; 16]; 16], [0; 16], [254; 16], 255),
        [65280, 256, 0]
    );
    let ramp = std::array::from_fn::<_, 8, _>(|i| i as u8);
    assert_eq!(intra_sad(&[ramp; 8], ramp, [255; 8], 0), [0, 16096, 224]);
    let (plane, sad) = intra_plane(&[[0; 16]; 16], [0, 32, 0]);
    assert_eq!(
        plane,
        [[0, 0, 0, 0, 0, 0, 0, 0, 1, 2, 3, 4, 5, 6, 7, 8]; 16]
    );
    assert_eq!(sad, 16 * 36);
    let (plane, sad) = intra_plane(&[[255; 16]; 16], [8160, 0, -32]);
    assert_eq!(plane[0], [255; 16]);
    assert_eq!(plane[15], [247; 16]);
    assert_eq!(sad, 16 * 36);
}

#[test]
fn edge_pairing_and_clipping_stay_inside_the_block() {
    let mut src = [[0; 16]; 16];
    src[0][0] = 254;
    assert_eq!(edge_strength(&src), 254);
    assert_eq!(residual_pairs(&src, &[[0; 16]; 16]), [0, 0]);
    src[13][15] = 255;
    assert_eq!(edge_strength(&src), 255);
    assert_eq!(residual_pairs(&src, &[[0; 16]; 16]), [255, 255]);
    let ramp = std::array::from_fn::<_, 16, _>(|i| i as u8);
    assert_eq!(edge_strength(&[ramp; 16]), 1);
    assert_eq!(residual_pairs(&[[255; 16]; 16], &[[0; 16]; 16]), [16320, 0]);
    let mut pred = [[3; 16]; 16];
    add_dc8(&mut pred, 2, -500);
    add_dc8(&mut pred, 1, 500);
    assert_eq!(
        pred[7],
        [
            3, 3, 3, 3, 3, 3, 3, 3, 255, 255, 255, 255, 255, 255, 255, 255
        ]
    );
    assert_eq!(pred[8], [0, 0, 0, 0, 0, 0, 0, 0, 3, 3, 3, 3, 3, 3, 3, 3]);
    assert_eq!(
        reconstructed_error(&[255; 16], &[1; 16], &[-1000; 16]),
        16 * 255 * 255
    );
    assert_eq!(reconstructed_error(&[255; 16], &[1; 16], &[1000; 16]), 0);
}

use super::*;

#[test]
fn first_alias_butterfly_and_excluded_boundary() {
    let mut input = [0.; 576];
    input[18] = 1.;
    input[36] = 1.;
    antialias(&mut input, 1);
    assert!((input[18] - 0.8574929).abs() < 1e-6);
    assert!((input[17] - 0.5144958).abs() < 1e-6);
    assert_eq!(input[36], 1.);
    assert_eq!(input[35], 0.);
}

#[test]
fn every_block_type_restores_the_middle_six_samples() {
    for prefix in [0, 2, 4] {
        let mut x = [0.; 576];
        let mut history = [0.; 288];
        let first = prefix * 9;
        history[first..first + 6].copy_from_slice(&[1., 2., 3., 4., 5., 6.]);
        hybrid(&mut x, &mut history, true, false, prefix);
        assert_eq!(&x[prefix * 18..][..6], &[1., 2., 3., 4., 5., 6.]);
        assert!(history.iter().all(|&y| y == 0.));
        assert_eq!(x.iter().filter(|&&y| y != 0.).count(), 6);
    }
}

#[test]
fn synthesis_respects_the_granule_boundary() {
    for channels in 1..=2 {
        let mut pcm = [1.; 1153];
        let mut buf = [[0.; 576]; 2];
        synthesize(
            &mut [0.; 960],
            &mut buf,
            channels,
            &mut pcm,
            &mut [0.; 2112],
        );
        assert!(pcm[..channels * 576].iter().all(|&x| x == 0.));
        assert!(pcm[channels * 576..].iter().all(|&x| x == 1.));
    }
}

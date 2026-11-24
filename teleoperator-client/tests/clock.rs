//! PRO-0021 worked example, signed differences, frequency holdover and the
//! client's documented startup/spike/step policy.
use teleoperator_client::clock::{ClockUpdate, SoftwareClock};

#[test]
fn worked_example_keeps_the_captured_times() {
    let mut clock = SoftwareClock::new(1_000, 1).unwrap();
    let t1 = clock.capture(100_000_000);
    let t4 = clock.capture(112_200_000);
    let (sample, update) = clock
        .observe(t1, 1_106_000_000, 1_106_200_000, t4, 112_200_000)
        .unwrap();
    assert_eq!(
        (sample.residual_ns, sample.delay_ns),
        (1_000_000_000, 12_000_000)
    );
    assert_eq!(update, ClockUpdate::Aligned);
    assert_eq!(clock.capture(112_200_000), 1_112_200_000);
    assert_eq!((t1, t4), (100_000_000, 112_200_000));
}

const ORIGIN: u64 = (1 << 61) + 17;
fn probe(
    clock: &mut SoftwareClock,
    at: u64,
    ppm: i64,
    shift: i64,
    forward: u64,
    back: u64,
) -> i128 {
    let actual = |t: u64| {
        i128::from(ORIGIN)
            + i128::from(t)
            + i128::from(t) * i128::from(ppm) / 1_000_000
            + i128::from(shift)
    };
    let arrived = at + forward + back;
    let t2 = u64::try_from(actual(at + forward)).unwrap();
    clock
        .observe(clock.capture(at), t2, t2, clock.capture(arrived), arrived)
        .unwrap();
    clock.capture(arrived) - actual(arrived)
}

#[test]
fn drift_converges_in_both_directions_and_holds_over_without_replies() {
    for ppm in [-200, 200] {
        let mut c = SoftwareClock::default();
        for i in 0..2400 {
            let error = probe(&mut c, i * 250_000_000, ppm, 0, 1_000_000, 1_000_000);
            if i == 2399 {
                assert!(error.abs() < 100_000, "{error}");
            }
        }
        let later = 620_000_000_000;
        let estimate = c.estimate(later).unwrap();
        assert!((estimate.rate - ppm as f64 / 1e6).abs() < 0.00001);
        assert!(
            (c.capture(later)
                - i128::from(ORIGIN)
                - i128::from(later)
                - i128::from(later) * i128::from(ppm) / 1_000_000)
                .abs()
                < 300_000
        );
    }
}

#[test]
fn isolated_fast_spike_cannot_confirm_itself_and_sustained_step_realigns() {
    let mut c = SoftwareClock::default();
    for i in 0..100 {
        probe(&mut c, i * 250_000_000, 0, 0, 1_000_000, 1_000_000);
    }
    probe(&mut c, 25_000_000_000, 0, 5_000_000, 250_000, 250_000);
    for i in 101..111 {
        probe(&mut c, i * 250_000_000, 0, 0, 1_000_000, 1_000_000);
    }
    assert_eq!(
        c.estimate(28_000_000_000).unwrap().offset_ns,
        i128::from(ORIGIN)
    );
    for i in 111..130 {
        probe(&mut c, i * 250_000_000, 0, 2_000_000_000, 250_000, 250_000);
    }
    let estimate = c.estimate(33_000_000_000).unwrap();
    assert_eq!(estimate.offset_ns, i128::from(ORIGIN) + 2_000_000_000);
    assert_eq!(estimate.rate, 0.);
}

#[test]
fn one_way_asymmetry_and_precision_floor() {
    let mut c = SoftwareClock::new(10_000, 1).unwrap();
    let (obs, _) = c
        .observe(1_000_000, 2_000_000, 2_000_000, 11_000_000, 11_000_000)
        .unwrap();
    assert_eq!((obs.residual_ns, obs.delay_ns), (-4_000_000, 10_000_000));
    c.reset();
    let (obs, _) = c.observe(1_000, 1_200, 1_300, 1_050, 1_050).unwrap();
    assert_eq!((obs.residual_ns, obs.delay_ns), (225, 10_000));
}

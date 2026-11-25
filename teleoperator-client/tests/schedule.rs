//! PRO-0026 client timing hints and optional, device-independent lead policy.
use teleoperator_client::clock::ClockEstimate;
use teleoperator_client::core::Timing;
use teleoperator_client::schedule::{DeliveryLead, DeliveryObservation, consumption_schedule};

#[test]
fn signed_phase_modulo_and_checked_lead() {
    assert_eq!(
        consumption_schedule(100, 4, -20, 10, 2, 1).unwrap(),
        Timing {
            interval: 100,
            phase: 71,
            prediction_offset: 13
        }
    );
    assert!(consumption_schedule(100, 0, 0, u64::MAX, 1, 1).is_none());
}

#[test]
fn low_delay_filter_rejects_queued_arrivals_and_reports_unattributable_slots() {
    let timing = Timing {
        interval: 10_000_000,
        phase: 0,
        prediction_offset: 0,
    };
    let mut lead = DeliveryLead::default();
    let mut observe = |seq: u64, delay: u64, stale: bool| {
        let slot = seq * timing.interval;
        let at = slot + delay;
        lead.observe(
            timing,
            DeliveryObservation {
                acquired_at: if stale { slot - timing.interval } else { slot },
                received_at: at,
                clock: ClockEstimate {
                    offset_ns: 0,
                    delay_ns: 2_000_000,
                    observed_at: at,
                    rate: 0.,
                },
                upper_offset_ns: 0,
                position: None,
            },
            1_000,
        );
        lead.estimate()
    };
    for i in 0..7 {
        assert_eq!(observe(i, 2_000_000, false), None);
    }
    assert_eq!(observe(7, 2_000_000, false), Some(2_000_000));
    assert_eq!(observe(9, 8_000_000, false), Some(2_000_000));
    for i in 10..17 {
        assert_eq!(observe(i, 2_000_000, true), Some(2_000_000));
    }
    assert_eq!(observe(17, 2_000_000, true), None);
    assert_eq!(observe(18, 2_000_000, false), Some(2_000_000));
}

#[test]
fn arrivals_before_the_scheduled_slot_do_not_look_one_interval_late() {
    let timing = Timing {
        interval: 100,
        phase: 5,
        prediction_offset: 0,
    };
    let mut lead = DeliveryLead::default();
    for i in 1..=8 {
        let slot = i * timing.interval + timing.phase;
        let at = slot - 2;
        lead.observe(
            timing,
            DeliveryObservation {
                acquired_at: slot - 4,
                received_at: at,
                clock: ClockEstimate {
                    offset_ns: 0,
                    delay_ns: 2,
                    observed_at: at,
                    rate: 0.,
                },
                upper_offset_ns: 0,
                position: None,
            },
            1,
        );
    }
    assert_eq!(lead.estimate(), None);
}

#[test]
fn acquisition_before_or_after_the_slot_can_establish_delivery() {
    let timing = Timing {
        interval: 16_000_000,
        phase: 50_000,
        prediction_offset: 0,
    };
    let mut lead = DeliveryLead::default();
    for i in 1..=8 {
        let slot = i * timing.interval + timing.phase;
        let received_at = slot + 500_000;
        lead.observe(
            timing,
            DeliveryObservation {
                acquired_at: if i % 2 == 0 {
                    slot + 60_000
                } else {
                    slot - 120_000
                },
                received_at,
                clock: ClockEstimate {
                    offset_ns: 0,
                    delay_ns: 400_000,
                    observed_at: received_at,
                    rate: 0.,
                },
                upper_offset_ns: 300_000,
                position: None,
            },
            100_000,
        );
    }
    assert_eq!(lead.estimate(), Some(500_000));
}

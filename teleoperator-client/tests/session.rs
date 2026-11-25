//! V1 replacement, publication ordering, clock boundary and error handling.
use std::sync::Arc;
use teleoperator_client::core::{
    self as wire, Capabilities, Channel::*, Descriptor, Message, Request, SampleBinding,
    SequenceNumberFormat, Value,
};
use teleoperator_client::{ClientEvent, ClientSession, Phase};

fn send(s: &mut ClientSession, at: u64) -> Vec<u8> {
    let frame = s.prepare_send(at).unwrap().unwrap();
    s.complete_send(frame.token, true).unwrap();
    frame.bytes
}

fn control(s: &mut ClientSession, msg: Message) {
    s.receive(Reliable, &wire::encode(&msg), 10).unwrap();
}

fn ready() -> ClientSession {
    let mut s = ClientSession::new(1000, 1).unwrap();
    s.start().unwrap();
    assert_eq!(send(&mut s, 0), wire::encode(&Message::Offer(vec![1])));
    control(&mut s, Message::Selection(1));
    let caps = Capabilities {
        groups: vec![60.],
        descriptors: vec![Descriptor {
            id: "press-count".into(),
            group: 0,
            kind: 3,
            formats: vec![2],
            ..Default::default()
        }],
        skeletons: vec![],
    };
    control(&mut s, Message::Capabilities(Arc::new(caps)));
    s
}

fn request(ch: u8) -> Request {
    Request {
        id: 1,
        group: 0,
        channel: ch,
        interval: 20_000_000,
        phase: 0,
        prediction_offset: 0,
        sequence_number_format: Some(SequenceNumberFormat::U16),
        bundles: vec![
            vec![],
            vec![SampleBinding {
                descriptor: 0,
                format: 2,
                space: 0,
            }],
        ],
    }
}

fn packet(
    s: &mut ClientSession,
    ch: wire::Channel,
    seq: u64,
    timestamp: u64,
    value: Option<u8>,
    target: Option<u64>,
) {
    let bytes = value.map(|n| [n]);
    let body = wire::publication_body(
        1,
        timestamp,
        target,
        Some(SequenceNumberFormat::U16),
        Some(seq),
        &[Some(&[]), bytes.as_ref().map(|b| b.as_slice())],
    )
    .unwrap();
    s.receive(ch, &wire::encode(&Message::Publication(body)), timestamp)
        .unwrap();
}

fn subscribe(s: &mut ClientSession, ch: wire::Channel) {
    s.subscribe(request(ch as u8)).unwrap();
    send(s, 12);
    control(s, Message::Accepted { id: 1 });
    while s.pop_event().is_some() {}
}

#[test]
fn replacement_keeps_old_reliable_data_suppresses_acks_and_handles_separate_termination() {
    let mut s = ready();
    subscribe(&mut s, Reliable);
    packet(&mut s, Reliable, 0, 100, Some(254), None);
    assert_eq!(s.next_send(), Some(Unreliable));
    s.subscribe(request(1)).unwrap();
    assert_eq!(send(&mut s, 101)[0], 4);
    packet(&mut s, Unreliable, 0, 101, Some(100), None);
    packet(&mut s, Reliable, 1, 110, Some(1), None);
    assert_eq!(s.next_send(), None);
    let retained = s.selected(1, None).unwrap();
    assert_eq!(retained[1].as_ref().unwrap().counter_deltas, vec![Some(3)]);
    assert_eq!(retained[1].as_ref().unwrap().sample_lag(115), None);
    control(
        &mut s,
        Message::Rejected {
            id: 1,
            reason: Some("busy".into()),
        },
    );
    assert_eq!(s.selected(1, None).unwrap(), retained);
    packet(&mut s, Reliable, 1, 110, Some(1), None);
    assert_eq!(
        send(&mut s, 120),
        wire::encode_acknowledgment(1, 1, SequenceNumberFormat::U16).unwrap()
    );

    s.subscribe(request(1)).unwrap();
    send(&mut s, 130);
    control(
        &mut s,
        Message::Ended {
            id: 1,
            reason: "group ended".into(),
        },
    );
    assert!(s.selected(1, None).is_none() && s.pending_request(1).is_some());
    control(&mut s, Message::Accepted { id: 1 });
    packet(&mut s, Unreliable, 0, 140, Some(4), None);
    assert_eq!(
        s.selected(1, None).unwrap()[1]
            .as_ref()
            .unwrap()
            .counter_deltas,
        vec![None]
    );
}

#[test]
fn window_across_omissions_wrap_reordering_and_duplicate_acks() {
    let mut s = ready();
    subscribe(&mut s, Unreliable);
    packet(&mut s, Unreliable, 65535, 100, Some(1), Some(200));
    send(&mut s, 101);
    packet(&mut s, Unreliable, 1, 110, None, Some(400));
    let retained = s.selected(1, None).unwrap();
    assert_eq!(retained[1].as_ref().unwrap().acquired_at, 100);
    assert_eq!(retained[1].as_ref().unwrap().predicted_for, Some(200));
    assert_eq!(retained[1].as_ref().unwrap().sample_lag(195), Some(-5));
    packet(&mut s, Unreliable, 0, 105, Some(3), Some(205));
    let bundles = s.selected(1, None).unwrap();
    assert_eq!(bundles[0].as_ref().unwrap().position, 65537);
    assert_eq!(bundles[1].as_ref().unwrap().position, 65536);
    assert_eq!(
        send(&mut s, 115),
        wire::encode_acknowledgment(1, 0, SequenceNumberFormat::U16).unwrap()
    );
    assert_eq!(
        s.selected(1, Some(201)).unwrap()[1]
            .as_ref()
            .unwrap()
            .values,
        vec![Value::Unsigned(1)]
    );
    packet(&mut s, Unreliable, 32769, 120, Some(99), None);
    assert_eq!(s.next_send(), None);
    assert_eq!(s.selected(1, None).unwrap(), bundles);
    packet(&mut s, Unreliable, 65535, 100, Some(1), Some(200));
    assert_eq!(
        send(&mut s, 125),
        wire::encode_acknowledgment(1, 65535, SequenceNumberFormat::U16).unwrap()
    );
    s.update_schedule(1, 5, 0, 3).unwrap();
    assert_eq!(s.selected(1, None).unwrap(), bundles);
}

#[test]
fn probe_uses_actual_send_boundary_and_ignores_refusals_and_prealignment_requests() {
    let mut s = ready();
    s.tick(10).unwrap();
    let failed = s.prepare_send(100).unwrap().unwrap();
    s.complete_send(failed.token, false).unwrap();
    s.request_probe().unwrap();
    let bytes = send(&mut s, 100_000_000);
    assert_eq!(wire::decode_clock_request(&bytes).unwrap(), 1);
    s.request_probe().unwrap();
    send(&mut s, 100_100_000);
    for id in [0, 1, 2] {
        let bytes = wire::try_clock_response(id, 1_106_000_000, 1_106_200_000).unwrap();
        s.receive(Unreliable, &bytes, 112_200_000).unwrap();
    }
    let e = s.clock_estimate(112_200_000).unwrap();
    assert_eq!((e.offset_ns, e.delay_ns), (1_000_000_000, 12_000_000));
    let mut clocks = 0;
    while let Some(event) = s.pop_event() {
        if matches!(event, ClientEvent::Clock { .. }) {
            clocks += 1;
        }
    }
    assert_eq!(clocks, 1);
    s.disconnect();
    assert!(s.clock_estimate(200_000_000).is_none());
}

#[test]
fn malformed_publications_discard_but_wrong_reliable_control_ends_the_connection() {
    let mut s = ready();
    subscribe(&mut s, Reliable);
    s.receive(Reliable, &[9, 1], 55).unwrap();
    s.receive(Unreliable, &[1], 55).unwrap();
    assert_eq!(s.phase(), Phase::Ready);
    packet(&mut s, Unreliable, 0, 55, Some(2), None);
    assert!(s.selected(1, None).unwrap().iter().all(Option::is_none));
    assert!(s.receive(Reliable, &[10, 1, 0, 0, 0], 55).is_err());
    assert_eq!(s.phase(), Phase::Closed);
}

// Host policy: event backpressure refuses an input before accepting any portion
// of it. A snapshot-only consumer can avoid publication notifications entirely.
#[test]
fn full_event_queue_preserves_control_and_allows_retry_after_drain() {
    let mut s = ready();
    while s.pop_event().is_some() {}
    s.event_limit = 1;
    s.subscribe(request(1)).unwrap();
    send(&mut s, 12);
    control(&mut s, Message::Accepted { id: 1 });
    let end = wire::encode(&Message::Ended {
        id: 1,
        reason: "gone".into(),
    });
    assert!(s.receive(Reliable, &end, 15).is_err());
    assert!(s.active_request(1).is_some());
    assert!(matches!(
        s.pop_event(),
        Some(ClientEvent::Accepted { id: 1 })
    ));
    s.receive(Reliable, &end, 15).unwrap();
    assert!(matches!(
        s.pop_event(),
        Some(ClientEvent::Ended { id: 1, .. })
    ));

    subscribe(&mut s, Unreliable);
    s.publication_events = false;
    for i in 0..1000 {
        packet(&mut s, Unreliable, i, i, Some(1), None);
    }
    assert!(s.pop_event().is_none());
    assert_eq!(
        s.selected(1, None).unwrap()[1].as_ref().unwrap().sequence,
        Some(999)
    );
}

// Slot attribution resets at transport submission, while the learned minimum
// survives a phase change. A refused update leaves the old schedule in force.
#[test]
fn schedule_update_preserves_delivery_lead_across_phase_edit_and_retry() {
    use teleoperator_client::{ClientCommand, clock::ClockEstimate, schedule::DeliveryObservation};
    let mut s = ready();
    subscribe(&mut s, Unreliable);
    let observe = |s: &mut ClientSession, t: u64| {
        let at = t + 2_000_000;
        s.command(ClientCommand::ObserveDelivery {
            id: 1,
            sample: DeliveryObservation {
                acquired_at: t,
                received_at: at,
                clock: ClockEstimate {
                    offset_ns: 0,
                    delay_ns: 1_000_000,
                    observed_at: at,
                    rate: 0.,
                },
                upper_offset_ns: 0,
                position: None,
            },
        })
        .unwrap();
        if let Some(ClientEvent::DeliveryLead { nanoseconds, .. }) = s.pop_event() {
            nanoseconds
        } else {
            panic!("missing delivery sample")
        }
    };
    for i in 0..7 {
        assert!(observe(&mut s, i * 20_000_000).is_none());
    }
    assert_eq!(observe(&mut s, 140_000_000), Some(2_000_000));
    s.update_schedule(1, 20_000_000, 1000, 0).unwrap();
    let refused = s.prepare_send(161_000_000).unwrap().unwrap();
    s.complete_send(refused.token, false).unwrap();
    assert_eq!(s.active_request(1).unwrap().phase, 0);
    send(&mut s, 200_000_000);
    assert_eq!(s.active_request(1).unwrap().phase, 1000);
    assert_eq!(observe(&mut s, 200_001_000), Some(2_000_000));
}

// A dashboard counts valid duplicates separately from malformed/early records.
// Render ticks request keys into the data it already received.
#[test]
fn receive_outcomes_and_selection_keys_preserve_forward_prediction_semantics() {
    use teleoperator_client::ReceiveOutcome;
    let mut s = ready();
    let frame = |seq, timestamp, target, value| {
        wire::encode(&Message::Publication(
            wire::publication_body(
                1,
                timestamp,
                target,
                Some(SequenceNumberFormat::U16),
                Some(seq),
                &[Some(&[]), Some(&[value])],
            )
            .unwrap(),
        ))
    };
    let early = frame(0, 100, Some(200), 1);
    assert_eq!(
        s.receive_message(Unreliable, &early, 10).unwrap(),
        ReceiveOutcome::Discarded
    );
    subscribe(&mut s, Unreliable);
    for (seq, ts, target, at) in [(0, 100, Some(200), 40), (1, 110, Some(205), 41)] {
        let bytes = frame(seq, ts, target, 1);
        assert_eq!(
            s.receive_message(Unreliable, &bytes, at).unwrap(),
            ReceiveOutcome::Publication(1)
        );
    }
    let key = s.selected_keys(1, Some(201)).unwrap()[1].unwrap();
    assert_eq!(
        (key.position, key.received_at, key.predicted_for),
        (0, 40, Some(200))
    );
    while s.pop_event().is_some() {}
    assert_eq!(
        s.receive_message(Unreliable, &early, 42).unwrap(),
        ReceiveOutcome::Publication(1)
    );
    assert!(s.pop_event().is_none());
    // A source may return a past target. Keep it as metadata on the latest
    // sample, then stop selecting earlier predictions for that bundle.
    s.receive_message(Unreliable, &frame(2, 120, Some(115), 3), 43)
        .unwrap();
    let key = s.selected_keys(1, Some(200)).unwrap()[1].unwrap();
    assert_eq!((key.position, key.predicted_for), (2, Some(115)));
    assert_eq!(
        s.receive_message(Unreliable, &[9], 45).unwrap(),
        ReceiveOutcome::Discarded
    );
    assert_eq!(
        s.receive_message(Unreliable, &[11], 45).unwrap(),
        ReceiveOutcome::Discarded
    );
}

#[test]
fn automatic_lead_uses_recent_upper_bound_from_captured_server_receive_time() {
    let mut s = ready();
    subscribe(&mut s, Unreliable);
    s.enable_delivery_lead(1).unwrap();
    let base = 1_000_000_000;
    s.request_probe().unwrap();
    let id = wire::decode_clock_request(&send(&mut s, base)).unwrap();
    // Clocks agree. The outbound path takes 1 ms and the return path 3 ms.
    // The estimated (symmetric) offset is -1 ms, but T2-send bounds it above.
    let reply = wire::try_clock_response(id, base + 1_000_000, base + 1_000_000).unwrap();
    assert_eq!(
        s.receive_message(Unreliable, &reply, base + 4_000_000)
            .unwrap(),
        teleoperator_client::ReceiveOutcome::Clock
    );
    assert_eq!(s.upper_offset(base + 4_000_000), Some(1_005_000));
    for seq in 1..=10 {
        let slot = base + seq * 20_000_000;
        let data = wire::publication_body(
            1,
            slot,
            None,
            Some(SequenceNumberFormat::U16),
            Some(seq),
            &[Some(&[]), None],
        )
        .unwrap();
        s.receive(
            Unreliable,
            &wire::encode(&Message::Publication(data)),
            slot + 3_000_000,
        )
        .unwrap();
    }
    assert_eq!(s.delivery_lead(1), Some(2_000_000));
    assert!(s.missed_delivery_budget(1, 1_000_000, base));
    assert!(!s.missed_delivery_budget(1, 2_000_000, base));
    assert!(s.upper_offset(base + 2_004_000_001).is_none());
}

#[test]
fn capacity_is_terminal_only_on_the_established_reliable_channel() {
    let mut session = ready();
    subscribe(&mut session, Unreliable);
    packet(&mut session, Unreliable, 6000, 60, Some(7), None);
    assert!(session.selected(1, None).is_some());
    assert_eq!(session.next_send(), Some(Unreliable));
    let notice = wire::encode(&Message::AtCapacity);
    session.receive(Unreliable, &notice, 61).unwrap();
    assert_eq!(session.phase(), Phase::Ready);
    let mut pending = request(2);
    pending.id = 2;
    session.subscribe(pending).unwrap();
    session.receive(Reliable, &notice, 62).unwrap();
    assert_eq!(session.phase(), Phase::Closed);
    assert!(session.pending_request(2).is_none() && session.active_request(1).is_none());
    assert!(session.capabilities().is_none() && session.next_deadline().is_none());
    assert!(session.next_send().is_none());
    assert!(
        matches!(session.pop_event(), Some(ClientEvent::AtCapacity { retry_after_ns }) if retry_after_ns > 0)
    );
    assert!(session.pop_event().is_none() && session.start().is_err());

    for (mut s, bytes) in [(ClientSession::default(), notice), (ready(), vec![14, 0])] {
        if s.phase() == Phase::Idle {
            s.start().unwrap();
            control(&mut s, Message::Selection(1));
        }
        assert!(s.receive(Reliable, &bytes, 63).is_err());
        assert!(matches!(s.pop_event(), Some(ClientEvent::Closed { .. })));
    }
}

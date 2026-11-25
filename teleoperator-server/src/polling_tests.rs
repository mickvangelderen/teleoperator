use super::*;
use crate::*;
use std::sync::atomic::AtomicUsize;

const MS: u64 = 1_000_000;

fn peer() -> ServerPeer {
    let catalog = Capabilities {
        groups: vec![200.0],
        descriptors: vec![Descriptor {
            id: "pressed".into(),
            kind: 2,
            formats: vec![1],
            ..Default::default()
        }],
        skeletons: vec![],
    };
    let mut peer = ServerPeer::new(catalog, 65535).unwrap();
    peer.receive(Channel::Reliable, &encode(&Message::Offer(vec![1])), 0)
        .unwrap();
    for _ in 0..2 {
        let send = peer.prepare(0).unwrap().unwrap();
        peer.submitted(send.token, true).unwrap();
    }
    peer
}

fn subscribe(
    peer: &mut ServerPeer,
    id: u32,
    channel: u8,
    interval: u64,
    first: u64,
) -> Subscription {
    let request = Request {
        id,
        channel,
        group: 0,
        interval,
        phase: first,
        prediction_offset: 30 * MS,
        sequence_number_format: Some(SequenceNumberFormat::U16),
        bundles: vec![vec![SampleBinding {
            descriptor: 0,
            format: 1,
            space: 0,
        }]],
    };
    peer.receive_admitted_at(
        Channel::Reliable,
        &encode(&Message::Subscribe(request)),
        0,
        0,
        |_| Ok(first),
    )
    .unwrap();
    let accepted = peer.prepare(first).unwrap().unwrap();
    assert_eq!(
        decode_server(&accepted.bytes).unwrap(),
        Message::Accepted { id }
    );
    peer.submitted(accepted.token, true).unwrap();
    peer.session().active[&id].clone()
}

fn query(poll: &mut PollingLoop, plan: &mut PollPlan, now: u64) -> PollQuery {
    match poll.next(plan, now) {
        PollStep::Query(q) => q,
        _ => panic!("expected a due query at {now}"),
    }
}

fn acquisition(at: u64) -> Result<EncodedAcquisition> {
    Ok(EncodedAcquisition {
        number: at,
        acquired_at: at,
        predicted_for: None,
        bundles: vec![vec![1]],
    })
}

#[test]
fn independent_deadline_ordering_vectors() {
    let fixture: serde_json::Value = serde_json::from_str(include_str!(
        "../../protocol/testdata/specification-v1.json"
    ))
    .unwrap();
    let ns = |v: &serde_json::Value| v.as_str().unwrap().parse::<u64>().unwrap();
    for example in fixture["polling_plans"].as_array().unwrap() {
        let mut poll = PollingLoop::default();
        let domain = PollingDomain::default();
        let mut connections = BTreeMap::new();
        let mut peers = BTreeMap::new();
        let mut labels = Vec::new();
        for row in example["subscriptions"].as_array().unwrap() {
            let key = labels.len() as u64;
            let name = row["connection"].as_str().unwrap();
            let id = row["subscription_id"].as_u64().unwrap() as u32;
            labels.push((name, id));
            let conn = connections
                .entry(name)
                .or_insert_with(|| domain.establish(|| {}));
            let peer = peers.entry(name).or_insert_with(peer);
            let queue = row["queue"].as_str().unwrap();
            let channel = if queue == "slow" { 2 } else { 1 };
            let sub = subscribe(peer, id, channel, 20 * MS, ns(&row["slot"]));
            poll.insert(key, &sub, conn);
            conn.0.queues[channel as usize - 1]
                .lock()
                .unwrap()
                .observe(ns(&example["queue_delays"][queue]));
            poll.demands
                .get_mut(&key)
                .unwrap()
                .duration
                .observe(ns(&row["query_duration"]));
        }
        poll.woke(0, ns(&example["wakeup_allowance"]));
        let plan = poll.plan();
        assert_eq!(plan.wake(), Some(ns(&example["wake_at"])));
        for (q, expected) in plan
            .queries
            .iter()
            .zip(example["queries"].as_array().unwrap())
        {
            let (name, id) = labels[q.key as usize];
            assert_eq!(name, expected["connection"]);
            assert_eq!(id, expected["subscription_id"]);
            assert_eq!(q.start, ns(&expected["planned_start"]) as i128);
            assert_eq!(q.deadline, ns(&expected["acquire_by"]) as i128);
        }
    }
}

#[test]
fn wakeup_history_expires_old_timer_observations_at_the_configured_length() {
    let mut poll = PollingLoop::with_wakeup_history(NonZeroUsize::new(5).unwrap());
    let sub = subscribe(&mut peer(), 1, 1, 20 * MS, 10 * MS);
    poll.insert(1, &sub, &PollingDomain::default().establish(|| {}));
    poll.woke(0, MS / 2);
    assert_eq!(poll.plan().wake(), Some(10 * MS - MS));
    for _ in 0..4 {
        poll.woke(MS, MS + 10);
    }
    assert_eq!(poll.plan().wake(), Some(10 * MS - MS / 2));
    poll.woke(MS, MS + 10);
    assert_eq!(poll.plan().wake(), Some(10 * MS - 10));
}

#[test]
fn acquisition_submission_and_wakeup_observations_have_distinct_scopes() {
    let mut poll = PollingLoop::default();
    let domain = PollingDomain::default();
    let conn = domain.establish(|| {});
    let mut peer = peer();
    // Warm the first stream and its queue through actual preparation and completion.
    let sub = subscribe(&mut peer, 1, 1, 20 * MS, 100 * MS);
    poll.insert(1, &sub, &conn);
    let mut plan = poll.plan();
    let q = query(&mut poll, &mut plan, 99 * MS);
    assert_eq!(q.target, 130 * MS);
    poll.complete(q, acquisition(103 * MS), 103 * MS);
    let encoded = peer.prepare(103 * MS).unwrap().unwrap();
    peer.submitted_at(encoded.token, true, 104 * MS).unwrap();
    for (id, channel, slot) in [(2, 1, 122 * MS), (3, 2, 124 * MS)] {
        poll.insert(
            id as u64,
            &subscribe(&mut peer, id, channel, 20 * MS, slot),
            &conn,
        );
    }
    poll.woke(10 * MS, 11 * MS);
    let plan = poll.plan();
    let deadlines: Vec<_> = plan
        .queries
        .iter()
        .map(|q| (q.key, q.deadline, q.duration))
        .collect();
    assert_eq!(
        deadlines,
        [
            (1, 119_000_000, 4 * MS),
            (2, 121_000_000, 0),
            (3, 124_000_000, 0)
        ]
    );
    assert_eq!(plan.wake(), Some(114 * MS));
    for late in [1, 2, 3] {
        poll.woke(0, late);
    }
    assert_eq!(poll.plan().allowance, 3);
}

#[test]
fn fast_stream_rejoins_before_a_slow_streams_timer() {
    let domain = PollingDomain::default();
    let conn = domain.establish(|| {});
    let mut poll = PollingLoop::default();
    let mut peer = peer();
    poll.insert(1, &subscribe(&mut peer, 1, 2, 5 * MS, 5 * MS), &conn);
    poll.insert(
        2,
        &subscribe(&mut peer, 2, 2, 1_000 * MS, 1_000 * MS),
        &conn,
    );
    let mut plan = poll.plan();
    let q = query(&mut poll, &mut plan, 5 * MS);
    poll.complete(q, acquisition(5 * MS), 5 * MS);
    assert!(matches!(poll.next(&mut plan, 5 * MS), PollStep::Idle));
    assert_eq!(poll.plan().wake(), Some(9 * MS));
}

#[test]
fn live_update_rejects_inflight_query_even_when_slot_is_unchanged() {
    let mut poll = PollingLoop::default();
    let conn = PollingDomain::default().establish(|| {});
    let mut peer = peer();
    let sub = subscribe(&mut peer, 1, 2, 20 * MS, 105 * MS);
    poll.insert(1, &sub, &conn);
    let mut plan = poll.plan();
    let old = query(&mut poll, &mut plan, 104 * MS);
    assert_eq!(old.target, 135 * MS);
    let timing = Timing {
        prediction_offset: 5 * MS,
        ..sub.request.timing()
    };
    peer.receive(
        Channel::Reliable,
        &encode(&Message::UpdateSchedule { id: 1, timing }),
        104 * MS,
    )
    .unwrap();
    poll.complete(old, acquisition(105 * MS), 105 * MS);
    assert!(peer.prepare(105 * MS).unwrap().is_none());
    let mut plan = poll.plan();
    let new = query(&mut poll, &mut plan, 105 * MS);
    assert_eq!((new.slot, new.target), (105 * MS, 110 * MS));
    poll.complete(new, acquisition(105 * MS), 105 * MS);
    let out = peer.prepare(105 * MS).unwrap().unwrap();
    let published =
        decode_publication(&out.bytes, &peer.session().capabilities, &sub.request).unwrap();
    assert_eq!(published.sequence, Some(0));
    assert_eq!(published.predicted_for, None);
}

#[test]
fn capacity_selects_newest_contributor_and_waits_for_close_and_fresh_evidence() {
    let notified = Arc::new(AtomicUsize::new(0));
    let domain = PollingDomain::default();
    let connections: Vec<_> = (0..4)
        .map(|i| {
            let notified = notified.clone();
            domain.establish(move || {
                notified.fetch_or(1 << i, Ordering::SeqCst);
            })
        })
        .collect();
    let mut hands = PollingLoop::default();
    let mut body = PollingLoop::default();
    let mut peers: Vec<_> = (0..4).map(|_| peer()).collect();
    // The newest contributor to hands subscribes first; a still newer connection only uses body.
    for (i, sensor, id) in [(2, 0, 1), (3, 1, 1), (2, 1, 2), (1, 0, 7), (0, 0, 8)] {
        let sub = subscribe(&mut peers[i], id, 1, 10 * MS, 100 * MS);
        let poll = if sensor == 0 { &mut hands } else { &mut body };
        poll.insert(id as u64, &sub, &connections[i]);
    }
    let skip = |poll: &mut PollingLoop| {
        let mut plan = poll.plan();
        let slot = plan.queries.front().unwrap().slot;
        assert!(matches!(poll.next(&mut plan, slot + 1), PollStep::Skipped));
    };
    for _ in 0..7 {
        skip(&mut body);
        skip(&mut hands);
    }
    assert_eq!(notified.load(Ordering::SeqCst), 0);
    skip(&mut hands);
    assert_eq!(notified.load(Ordering::SeqCst), 1 << 2);
    assert!(body.plan().queries.iter().all(|q| q.key != 2));
    // Counts on the other loop and misses during the drain cannot cause a cascade.
    for _ in 0..9 {
        skip(&mut body);
    }
    connections[2].closed();
    for _ in 0..7 {
        skip(&mut body);
    }
    assert_eq!(notified.load(Ordering::SeqCst), 1 << 2);
    skip(&mut body);
    assert_eq!(notified.load(Ordering::SeqCst), (1 << 2) | (1 << 3));
}

#[test]
fn empty_results_and_transport_only_misses_do_not_evict() {
    let conn = PollingDomain::default().establish(|| panic!("spurious capacity termination"));
    let mut peer = peer();
    let sub = subscribe(&mut peer, 1, 1, 20 * MS, 100 * MS);
    let mut poll = PollingLoop::default();
    poll.insert(1, &sub, &conn);
    for n in 0..16 {
        let mut plan = poll.plan();
        let deadline = plan.queries[0].deadline as u64;
        let slot = plan.queries[0].slot;
        let q = query(&mut poll, &mut plan, deadline);
        poll.complete(q, acquisition(deadline), deadline);
        let out = peer.prepare(deadline).unwrap().unwrap();
        // Transport handoff is late although acquisition finished by its deadline.
        peer.submitted_at(out.token, true, slot + MS).unwrap();
        if n == 8 {
            // Isolated timer misses are tolerated too.
            let mut plan = poll.plan();
            let late = plan.queries[0].slot + 1;
            assert!(matches!(poll.next(&mut plan, late), PollStep::Skipped));
        }
    }
    // An on-change subscription with an empty continuous bundle has nothing to
    // submit after the pending state was acknowledged.
    let req = Request {
        channel: 2,
        bundles: vec![vec![], sub.request.bundles[0].clone()],
        ..sub.request
    };
    peer.receive(
        Channel::Reliable,
        &encode(&Message::Subscribe(req)),
        500 * MS,
    )
    .unwrap();
    let accepted = peer.prepare(500 * MS).unwrap().unwrap();
    peer.submitted(accepted.token, true).unwrap();
    poll.insert(1, &peer.session().active[&1], &conn);
    for n in 0..180 {
        let mut plan = poll.plan();
        // Widely separated timer misses must age out even during ACK silence.
        if n % 20 == 19 {
            let late = plan.queries[0].slot + 1;
            assert!(matches!(poll.next(&mut plan, late), PollStep::Skipped));
            continue;
        }
        let start = plan.queries[0].start as u64;
        let slot = plan.queries[0].slot;
        let q = query(&mut poll, &mut plan, start);
        let at = slot + MS;
        let encoded = EncodedAcquisition {
            number: at,
            acquired_at: at,
            predicted_for: None,
            bundles: vec![vec![], vec![1]],
        };
        poll.complete(q, Ok(encoded), at);
        let send = peer.prepare(at).unwrap();
        if n == 0 {
            peer.submitted_at(send.unwrap().token, true, at).unwrap();
            peer.receive(Channel::Unreliable, &[13, 1, 0, 0, 0, 0, 0], at)
                .unwrap();
        } else {
            assert!(send.is_none());
        }
    }
}

#[test]
fn a_single_late_wake_across_many_streams_cannot_evict() {
    let domain = PollingDomain::default();
    let conn = domain.establish(|| panic!("isolated wake triggered eviction"));
    let mut peer = peer();
    let mut poll = PollingLoop::default();
    for id in 0..12 {
        poll.insert(
            id,
            &subscribe(&mut peer, id as u32, 2, 20 * MS, 100 * MS),
            &conn,
        );
    }
    let mut batch = poll.plan();
    poll.woke(99 * MS, 110 * MS);
    for _ in 0..12 {
        assert!(matches!(poll.next(&mut batch, 110 * MS), PollStep::Skipped));
    }
    assert!(matches!(poll.next(&mut batch, 110 * MS), PollStep::Idle));
    // The timer observation survives a pass in which every query was skipped.
    assert_eq!(poll.plan().wake(), Some(109 * MS));
}

#[test]
fn signed_deadlines_preserve_order_before_the_clock_origin() {
    let domain = PollingDomain::default();
    let conn = domain.establish(|| {});
    let mut peer = peer();
    let mut poll = PollingLoop::default();
    poll.insert(1, &subscribe(&mut peer, 1, 1, 20 * MS, 1), &conn);
    poll.insert(2, &subscribe(&mut peer, 2, 2, 20 * MS, 2), &conn);
    conn.0.queues[0].lock().unwrap().observe(10);
    conn.0.queues[1].lock().unwrap().observe(100);
    let mut plan = poll.plan();
    assert_eq!(plan.wake(), Some(0));
    assert_eq!((plan.queries[0].key, plan.queries[0].deadline), (2, -98));
    assert!(matches!(poll.next(&mut plan, 0), PollStep::Skipped));
}

#[test]
fn repeated_misses_on_one_stream_survive_interleaved_silent_polls_on_another() {
    let evicted = Arc::new(AtomicUsize::new(0));
    let notices = evicted.clone();
    let domain = PollingDomain::default();
    let poses = domain.establish(|| panic!("newer contributing connection should end"));
    let rest = domain.establish(move || {
        notices.fetch_add(1, Ordering::SeqCst);
    });
    let mut poll = PollingLoop::default();
    let mut pose_peer = peer();
    let mut rest_peer = peer();
    poll.insert(
        1,
        &subscribe(&mut pose_peer, 1, 1, 20 * MS, 100 * MS),
        &poses,
    );
    let sub = subscribe(&mut rest_peer, 1, 2, 20 * MS, 105 * MS);
    let req = Request {
        bundles: vec![vec![], sub.request.bundles[0].clone()],
        ..sub.request
    };
    rest_peer
        .receive(
            Channel::Reliable,
            &encode(&Message::Subscribe(req)),
            105 * MS,
        )
        .unwrap();
    let accepted = rest_peer.prepare(105 * MS).unwrap().unwrap();
    rest_peer.submitted(accepted.token, true).unwrap();
    poll.insert(2, &rest_peer.session().active[&1], &rest);
    for n in 0..8 {
        let mut plan = poll.plan();
        let slot = (100 + 20 * n) * MS;
        assert_eq!(plan.queries[0].key, 1);
        assert!(matches!(poll.next(&mut plan, slot + 1), PollStep::Skipped));
        if n == 7 {
            break;
        }
        assert_eq!(evicted.load(Ordering::SeqCst), 0);
        let mut plan = poll.plan();
        let at = slot + 5 * MS;
        let q = query(&mut poll, &mut plan, at);
        assert_eq!(q.key, 2);
        poll.complete(
            q,
            Ok(EncodedAcquisition {
                number: at,
                acquired_at: at,
                predicted_for: None,
                bundles: vec![vec![], vec![1]],
            }),
            at,
        );
        let send = rest_peer.prepare(at).unwrap();
        if n == 0 {
            rest_peer
                .submitted_at(send.unwrap().token, true, at)
                .unwrap();
            rest_peer
                .receive(Channel::Unreliable, &[13, 1, 0, 0, 0, 0, 0], at)
                .unwrap();
        } else {
            assert!(send.is_none());
        }
    }
    assert_eq!(evicted.load(Ordering::SeqCst), 1);
}

#[test]
fn timely_polls_age_out_sparse_misses_even_when_no_submit_succeeds() {
    let conn = PollingDomain::default().establish(|| panic!("sparse misses triggered eviction"));
    let mut poll = PollingLoop::default();
    let mut peer = peer();
    poll.insert(1, &subscribe(&mut peer, 1, 1, 20 * MS, 100 * MS), &conn);
    for n in 0..180 {
        let mut plan = poll.plan();
        let at = plan.queries[0].slot;
        if n % 20 == 0 {
            assert!(matches!(poll.next(&mut plan, at + 1), PollStep::Skipped));
        } else {
            let q = query(&mut poll, &mut plan, at);
            poll.complete(q, acquisition(at), at);
            if n % 2 == 0 {
                let send = peer.prepare(at).unwrap().unwrap();
                peer.submitted_at(send.token, false, at).unwrap();
            }
            // Odd slots are superseded while the outgoing queue is still blocked.
        }
    }
}

#[test]
fn a_late_handoff_counts_when_polling_also_missed_its_deadline() {
    let evicted = Arc::new(AtomicUsize::new(0));
    let notices = evicted.clone();
    let conn = PollingDomain::default().establish(move || {
        notices.fetch_add(1, Ordering::SeqCst);
    });
    let mut poll = PollingLoop::default();
    let mut peer = peer();
    poll.insert(1, &subscribe(&mut peer, 1, 1, 20 * MS, 100 * MS), &conn);
    conn.0.queues[0].lock().unwrap().observe(MS);
    for _ in 0..8 {
        let mut plan = poll.plan();
        let start = plan.queries[0].start as u64;
        let slot = plan.queries[0].slot;
        let q = query(&mut poll, &mut plan, start);
        let at = slot - MS / 2;
        poll.complete(q, acquisition(at), at);
        assert_eq!(evicted.load(Ordering::SeqCst), 0);
        let send = peer.prepare(at).unwrap().unwrap();
        peer.submitted_at(send.token, true, at + MS).unwrap();
    }
    assert_eq!(evicted.load(Ordering::SeqCst), 1);
}

#[test]
fn acquiring_releases_the_device_before_encoding_or_transport() {
    let conn = PollingDomain::default().establish(|| {});
    let mut poll = PollingLoop::default();
    let mut peer = peer();
    let sub = subscribe(&mut peer, 1, 1, 20 * MS, 100 * MS);
    poll.insert(1, &sub, &conn);
    poll.insert(2, &subscribe(&mut peer, 2, 1, 20 * MS, 100 * MS), &conn);
    let mut plan = poll.plan();
    let first = query(&mut poll, &mut plan, 99 * MS);
    let at = 99 * MS + 100_000;
    let encoding = poll.acquired(first, at, at).unwrap();
    assert_eq!(sub.publication.lock().unwrap().next_wake(), Some(120 * MS));
    assert_eq!(poll.demands[&1].duration.maximum(0), 100_000);
    // A second device query can finish while encoding the first is still pending.
    let second = query(&mut poll, &mut plan, at);
    assert_eq!(second.key, 2);
    let next = poll.acquired(second, at + 20, at + 20).unwrap();
    assert!(peer.prepare(100 * MS).unwrap().is_none());
    let sent_at = 101 * MS;
    encoding.finish(acquisition(at));
    let packet = peer.prepare(sent_at).unwrap().unwrap();
    let decoded =
        decode_publication(&packet.bytes, &peer.session().capabilities, &sub.request).unwrap();
    assert_eq!(decoded.acquired_at, at);
    peer.submitted_at(packet.token, true, sent_at).unwrap();
    assert_eq!(conn.0.queues[0].lock().unwrap().maximum(0), sent_at - at);
    assert_eq!(poll.demands[&1].duration.maximum(0), 100_000);
    next.finish(acquisition(at + 20));
    assert!(peer.prepare(sent_at).unwrap().is_some());
}

#[test]
fn stale_encoding_cannot_publish_or_end_a_changed_subscription() {
    let conn = PollingDomain::default().establish(|| {});
    for change in [
        "timing",
        "invalidate",
        "replace lease",
        "remove lease",
        "replace subscription",
    ] {
        let mut poll = PollingLoop::default();
        let mut peer = peer();
        let sub = subscribe(&mut peer, 1, 1, 20 * MS, 100 * MS);
        poll.insert(1, &sub, &conn);
        let mut plan = poll.plan();
        let q = query(&mut poll, &mut plan, 100 * MS);
        let pending = poll.acquired(q, 100 * MS, 100 * MS).unwrap();
        match change {
            "timing" => peer
                .receive(
                    Channel::Reliable,
                    &encode(&Message::UpdateSchedule {
                        id: 1,
                        timing: sub.request.timing(),
                    }),
                    100 * MS,
                )
                .unwrap(),
            "invalidate" => peer.invalidate(1).unwrap(),
            "replace lease" => poll.insert(1, &sub, &conn),
            "remove lease" => poll.remove(1),
            "replace subscription" => {
                subscribe(&mut peer, 1, 1, 20 * MS, 100 * MS);
            }
            _ => unreachable!(),
        }
        // Even an encoding error for stale work must not terminate its successor.
        pending.finish(Err("stale encoding error".into()));
        assert!(sub.publication.lock().unwrap().error.is_none(), "{change}");
        assert!(peer.prepare(100 * MS).unwrap().is_none(), "{change}");
        assert!(peer.session().active.contains_key(&1));
    }
}

#[test]
fn fifo_native_observations_supersede_old_values_and_preserve_the_following_acquisition() {
    let connection = PollingDomain::default().establish(|| {});
    let mut peer = peer();
    let first = subscribe(&mut peer, 1, 2, 20 * MS, 100 * MS);
    let request = Request {
        bundles: vec![vec![], first.request.bundles[0].clone()],
        ..first.request
    };
    let at = 100 * MS;
    peer.receive(Channel::Reliable, &encode(&Message::Subscribe(request)), at)
        .unwrap();
    let accepted = peer.prepare(at).unwrap().unwrap();
    peer.submitted(accepted.token, true).unwrap();
    let sub = peer.session().active[&1].clone();
    let mut poll = PollingLoop::default();
    poll.insert(1, &sub, &connection);
    let sample = |at| {
        Ok(EncodedAcquisition {
            number: at,
            acquired_at: at,
            predicted_for: None,
            bundles: vec![vec![], vec![0]],
        })
    };
    let mut plan = poll.plan();
    let q = query(&mut poll, &mut plan, at);
    poll.complete(q, sample(at), at);

    // The old sample is still ready when the next physical read finishes.
    let next = at + 20 * MS;
    let mut plan = poll.plan();
    let q = query(&mut poll, &mut plan, next);
    let encoding = poll.acquired(q, next, next).unwrap();
    // The FIFO encoder sees press/release events before encoding the final snapshot.
    for value in [1, 0] {
        sub.publication
            .lock()
            .unwrap()
            .observe_values(&[vec![], vec![value]]);
    }
    assert!(peer.prepare(next).unwrap().is_none());
    encoding.finish(sample(next));
    let send = peer.prepare(next).unwrap().unwrap();
    let packet =
        decode_publication(&send.bytes, &peer.session().capabilities, &sub.request).unwrap();
    assert_eq!(packet.acquired_at, next);
    assert!(packet.bundles[1].is_some());
}

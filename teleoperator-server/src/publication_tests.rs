use super::*;
use std::sync::Arc;
fn fixture() -> serde_json::Value {
    serde_json::from_str(include_str!(
        "../../protocol/testdata/specification-v1.json"
    ))
    .unwrap()
}
fn hex(s: &str) -> Vec<u8> {
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
        .collect()
}
fn number(v: &serde_json::Value) -> u64 {
    v.as_str()
        .map(|s| s.parse().unwrap())
        .unwrap_or_else(|| v.as_u64().unwrap())
}
fn optional(v: &serde_json::Value) -> Option<u64> {
    (!v.is_null()).then(|| number(v))
}
fn fixture_capabilities(v: &serde_json::Value) -> Capabilities {
    let index = |v: &serde_json::Value, field: &str| v[field].as_u64().map(|n| n as u32);
    Capabilities {
        groups: v["sample_groups"]
            .as_array()
            .unwrap()
            .iter()
            .map(|g| g["max_sample_rate_hz"].as_f64().unwrap() as f32)
            .collect(),
        descriptors: v["sample_descriptors"]
            .as_array()
            .unwrap()
            .iter()
            .map(|d| Descriptor {
                id: d["id"].as_str().unwrap().into(),
                name: d["name"].as_str().unwrap().into(),
                description: d["description"].as_str().unwrap().into(),
                kind: d["kind"].as_u64().unwrap() as u8,
                group: index(d, "group").unwrap(),
                formats: d["supported_formats"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|f| f.as_u64().unwrap() as u8)
                    .collect(),
                spaces: d["supported_spaces"].as_array().map_or_else(Vec::new, |s| {
                    s.iter().map(|v| v.as_u64().unwrap() as u8).collect()
                }),
                press_count_sample: index(d, "press_count_sample"),
                release_count_sample: index(d, "release_count_sample"),
                touch_count_sample: index(d, "touch_count_sample"),
                untouch_count_sample: index(d, "untouch_count_sample"),
                position_valid_sample: index(d, "position_valid_sample"),
                orientation_valid_sample: index(d, "orientation_valid_sample"),
                position_tracked_sample: index(d, "position_tracked_sample"),
                orientation_tracked_sample: index(d, "orientation_tracked_sample"),
                confidence_sample: index(d, "confidence_sample"),
                revision_of: index(d, "revision_of"),
            })
            .collect(),
        skeletons: v["skeletons"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| {
                s["joints"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|j| Joint {
                        parent: index(j, "parent").unwrap(),
                        pose_sample: index(j, "pose_sample").unwrap(),
                        rest_pose_sample: index(j, "rest_pose_sample").unwrap(),
                    })
                    .collect()
            })
            .collect(),
    }
}
fn timing(v: &serde_json::Value) -> Timing {
    Timing {
        interval: number(&v["interval"]),
        phase: number(&v["phase"]),
        prediction_offset: number(&v["prediction_offset"]),
    }
}
fn fixture_request(v: &serde_json::Value) -> Request {
    Request {
        id: number(&v["subscription_id"]) as u32,
        group: number(&v["group"]) as u32,
        channel: number(&v["channel"]) as u8,
        interval: number(&v["interval"]),
        phase: number(&v["phase"]),
        prediction_offset: number(&v["prediction_offset"]),
        sequence_number_format: SequenceNumberFormat::from_tag(
            v["sequence_number_format"].as_u64().unwrap_or(0) as u8,
        )
        .unwrap(),
        bundles: v["bundles"]
            .as_array()
            .unwrap()
            .iter()
            .map(|bundle| {
                bundle
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|s| SampleBinding {
                        descriptor: number(&s["descriptor"]) as u32,
                        format: number(&s["format"]) as u8,
                        space: s["reference_space"].as_u64().unwrap_or(0) as u8,
                    })
                    .collect()
            })
            .collect(),
    }
}
fn request(name: &str) -> (Capabilities, Request) {
    let f = fixture();
    let setup = &f["requests"][name];
    (
        fixture_capabilities(&f["capabilities"][setup["capabilities"].as_str().unwrap()]),
        fixture_request(&setup["value"]),
    )
}
fn session(name: &str) -> Session {
    let (c, r) = request(name);
    let mut s = Session::new(c);
    s.handle(Message::Offer(vec![1]), 0).unwrap();
    s.handle(Message::Subscribe(r), 0).unwrap();
    s
}
fn observed(state: &mut PublicationState, values: Vec<Vec<u8>>, number: u64) {
    state.observe(EncodedAcquisition {
        number,
        acquired_at: number,
        predicted_for: None,
        bundles: values,
    });
}
fn pending(state: &PublicationState) -> Vec<usize> {
    state
        .states
        .iter()
        .enumerate()
        .skip(1)
        .filter_map(|(i, s)| s.pending.then_some(i))
        .collect()
}
#[test]
fn independent_ack_loss_delay_supersession_and_wrap_traces() {
    for trace in fixture()["acknowledgment_traces"].as_array().unwrap() {
        for channel in [1, 2] {
            let (_, mut r) = request("mixed");
            let count = trace["steps"][0]["acquire"].as_array().unwrap().len();
            r.channel = channel;
            r.bundles = vec![vec![]; count + 1];
            if trace["continuous"].as_bool().unwrap() {
                r.bundles[0].push(SampleBinding {
                    descriptor: 0,
                    format: 1,
                    space: 0,
                });
            }
            r.sequence_number_format = SequenceNumberFormat::from_tag(
                trace["sequence_format"].as_u64().unwrap_or(0) as u8,
            )
            .unwrap();
            let mut state = PublicationState::new(&r, 0);
            state.next_sequence = number(&trace["initial_sequence"]);
            state.history_limit = number(&trace["history_limit"]) as usize;
            for (n, step) in trace["steps"].as_array().unwrap().iter().enumerate() {
                if let Some(acquire) = step.get("acquire") {
                    let mut values = vec![if r.bundles[0].is_empty() {
                        vec![]
                    } else {
                        vec![1]
                    }];
                    values.extend(
                        acquire
                            .as_array()
                            .unwrap()
                            .iter()
                            .map(|v| hex(v.as_str().unwrap())),
                    );
                    observed(&mut state, values, n as u64);
                }
                if let Some(expected) = step.get("publish") {
                    let candidate = state.candidate();
                    if expected.is_null() {
                        assert!(candidate.is_none());
                    } else {
                        let candidate = candidate.unwrap();
                        assert_eq!(candidate.sequence, Some(number(&expected["sequence"])));
                        let included = std::iter::once(0)
                            .chain(candidate.revisions.iter().map(|(i, _)| *i))
                            .collect::<Vec<_>>();
                        assert_eq!(
                            included,
                            expected["included"]
                                .as_array()
                                .unwrap()
                                .iter()
                                .map(|v| number(v) as usize)
                                .collect::<Vec<_>>()
                        );
                        state.submitted(candidate);
                    }
                }
                if let Some(ack) = step.get("ack") {
                    state.acknowledge(number(ack));
                }
                if let Some(expected) = step.get("pending") {
                    assert_eq!(
                        pending(&state),
                        expected
                            .as_array()
                            .unwrap()
                            .iter()
                            .map(|v| number(v) as usize)
                            .collect::<Vec<_>>(),
                        "{} step {n}",
                        trace["name"]
                    );
                }
            }
        }
    }
}
#[test]
fn observed_aba_and_change_during_send_never_acknowledge_new_state() {
    let (_, r) = request("mixed");
    let mut state = PublicationState::new(&r, 0);
    observed(&mut state, vec![vec![0], vec![1], vec![2]], 1);
    let candidate = state.candidate().unwrap();
    observed(&mut state, vec![vec![0], vec![3], vec![2]], 2);
    observed(&mut state, vec![vec![0], vec![1], vec![2]], 3);
    state.submitted(candidate);
    state.acknowledge(0);
    assert_eq!(pending(&state), vec![1]);
    let candidate = state.candidate().unwrap();
    state.submitted(candidate);
    state.acknowledge(1);
    assert!(pending(&state).is_empty());
}
#[test]
fn a_change_after_a_long_idle_period_uses_the_next_publication_slot() {
    let (_, mut r) = request("mixed");
    r.bundles[0].clear();
    r.interval = 10;
    r.phase = 3;
    let mut state = PublicationState::new(&r, 0);
    state.poll_on_source_change(0);
    assert_eq!(state.next_wake(), Some(3));
    observed(&mut state, vec![vec![], vec![1], vec![2]], 1);
    assert!(state.opportunity(3));
    state.submitted(state.candidate().unwrap());
    assert_eq!(state.next_wake(), Some(13));
    state.acknowledge(0);
    assert_eq!(state.next_wake(), None);
    state.poll_on_source_change(456);
    assert_eq!(state.next_wake(), Some(463));
    assert!(!state.opportunity(456));
    observed(&mut state, vec![vec![], vec![1], vec![2]], 2);
    assert_eq!(state.next_wake(), None, "selected values are unchanged");
}
#[test]
fn bounded_history_retires_half_range_even_during_continuous_only_sends() {
    for format in [
        SequenceNumberFormat::U16,
        SequenceNumberFormat::U32,
        SequenceNumberFormat::U64,
    ] {
        let (_, mut r) = request("mixed");
        r.sequence_number_format = Some(format);
        let mut state = PublicationState::new(&r, 0);
        observed(&mut state, vec![vec![0], vec![1], vec![2]], 1);
        for _ in 0..1000 {
            let candidate = state.candidate().unwrap();
            state.submitted(candidate);
        }
        assert!(state.history.len() <= SENT_HISTORY_LIMIT);
        state.acknowledge(0);
        assert_eq!(pending(&state), vec![1, 2]);
        state.acknowledge(999);
        assert!(pending(&state).is_empty());
        state.next_sequence = 998 + format.half();
        let candidate = state.candidate().unwrap();
        state.submitted(candidate);
        assert!(state.history.is_empty());
        state.next_sequence = format.mask();
        let c = state.candidate().unwrap();
        assert_eq!(c.sequence, Some(format.mask()));
        state.submitted(c);
        assert_eq!(state.candidate().unwrap().sequence, Some(0));
    }
}
#[test]
fn independent_timing_initial_targets_updates_and_cached_retries() {
    let (_, mut r) = request("mixed");
    for example in fixture()["schedule_examples"].as_array().unwrap() {
        let t = timing(example);
        let next = t.next_at(number(&example["now"]));
        assert_eq!(next, optional(&example["next_publication_time"]));
        assert_eq!(
            next.and_then(|n| t.target_at(n)),
            optional(&example["target_time"])
        );
    }
    for e in fixture()["initial_target_examples"].as_array().unwrap() {
        let t = timing(e);
        r.interval = t.interval;
        r.phase = t.phase;
        r.prediction_offset = t.prediction_offset;
        let state = PublicationState::new(&r, number(&e["opportunity_time"]));
        assert_eq!(
            state.requested_target(number(&e["opportunity_time"])),
            optional(&e["requested_target"])
        );
    }
    r.interval = 20;
    r.phase = 5;
    r.prediction_offset = 0;
    let mut state = PublicationState::new(&r, 100);
    assert_eq!(state.next_wake(), Some(105)); // a cold source participates immediately
    assert!(!state.opportunity(101));
    observed(&mut state, vec![vec![0], vec![1], vec![2]], 10);
    assert!(!state.opportunity(104)); // even a cached acquisition waits for the first slot
    assert!(state.opportunity(105));
    assert!(!state.opportunity(105));
    assert_eq!(state.next_wake(), Some(125));
    let candidate = state.candidate().unwrap();
    state.submitted(candidate);
    assert!(state.opportunity(181));
    assert!(!state.opportunity(181));
    assert_eq!(state.next_wake(), Some(185));
    let candidate = state.candidate().unwrap();
    assert_eq!(candidate.sequence, Some(1));
    assert_eq!(&candidate.body[4..12], &10u64.to_le_bytes());
    state.update(
        Timing {
            interval: 30,
            phase: 8,
            prediction_offset: 50,
        },
        182,
    );
    assert_eq!(state.next_wake(), Some(188));
    assert!(!state.opportunity(182));
    assert_eq!(state.next_sequence, 1);
    state.acknowledge(0);
    assert!(pending(&state).is_empty());
    assert!(state.opportunity(188)); // no immediate repeat after update
    // An unsent candidate consumes no sequence; a skipped slot also consumes none.
    assert_eq!(state.candidate().unwrap().sequence, Some(1));
}
#[test]
fn independent_reliable_control_outcomes() {
    for case in fixture()["message_outcomes"].as_array().unwrap() {
        let bytes = hex(case["hex"].as_str().unwrap());
        if case["receiver"] == "client" || case["channel"] != 2 || bytes.first() == Some(&9) {
            continue;
        } // publication reception belongs to the client
        let name = case["request"].as_str().unwrap_or("mixed");
        let (c, r) = request(name);
        let mut s = Session::new(c);
        s.handle(Message::Offer(vec![1]), 0).unwrap();
        if case.get("request").is_some() && case["subscription_state"] != "ended" {
            s.handle(Message::Subscribe(r.clone()), 0).unwrap();
        }
        if let Some(n) = case["limits"]["max_publication_bytes"].as_u64() {
            s.packet_limit = n as usize;
        }
        if let Some(n) = case["limits"]["max_publication_rate_hz"].as_f64() {
            s.max_publication_rate_hz = n;
        }
        let limit = case["limits"]["max_message_bytes"]
            .as_u64()
            .map_or(MAX_CLIENT_MESSAGE, |n| n as usize);
        let result = decode_client_with_limit(&bytes, limit).and_then(|m| s.handle(m, 0));
        let outcome = match result {
            Err(_) => "close_connection",
            Ok(replies) => match replies.first() {
                Some(Message::Rejected { .. }) => "reject_subscription",
                Some(Message::Ended { .. }) => "terminate_subscription",
                None => "ignore_update",
                _ => "unexpected",
            },
        };
        assert_eq!(
            outcome,
            case["outcome"].as_str().unwrap(),
            "{}",
            case["name"]
        );
        if outcome == "reject_subscription" {
            assert_eq!(s.active[&r.id].request, r);
        }
    }
}
#[test]
fn replacement_and_fresh_id_isolation_on_both_channels() {
    for channel in [1, 2] {
        let mut s = session("mixed");
        let mut r = s.active[&11].request.clone();
        r.channel = channel;
        let old = s.active[&11].publication.clone();
        observed(&mut old.lock().unwrap(), vec![vec![0], vec![1], vec![2]], 1);
        let candidate = old.lock().unwrap().candidate().unwrap();
        old.lock().unwrap().submitted(candidate);
        r.id = 12;
        s.handle(Message::Subscribe(r.clone()), 0).unwrap();
        let fresh = s.active[&12].publication.clone();
        observed(
            &mut fresh.lock().unwrap(),
            vec![vec![0], vec![1], vec![2]],
            1,
        );
        let candidate = fresh.lock().unwrap().candidate().unwrap();
        fresh.lock().unwrap().submitted(candidate);
        s.acknowledge(&[13, 11, 0, 0, 0, 0, 0]);
        assert_eq!(pending(&fresh.lock().unwrap()), vec![1, 2]);
        let replies = s.handle(Message::Subscribe(r), 1).unwrap();
        assert_eq!(replies, vec![Message::Accepted { id: 12 }]);
        assert!(!std::sync::Arc::ptr_eq(&fresh, &s.active[&12].publication));
        assert_eq!(s.active[&12].publication.lock().unwrap().next_sequence, 0);
        assert_eq!(
            pending(&s.active[&12].publication.lock().unwrap()),
            vec![1, 2]
        );
    }
}
#[test]
fn acquisition_rate_does_not_cap_publication() {
    let (mut c, mut r) = request("quality");
    c.groups[0] = 1.;
    r.interval = 1_000_000; // A 1 kHz publication request can reuse this 1 Hz source.
    let mut s = Session::new(c);
    s.handle(Message::Offer(vec![1]), 0).unwrap();
    assert_eq!(
        s.handle(Message::Subscribe(r), 0).unwrap(),
        vec![Message::Accepted { id: 8 }]
    );
}

#[test]
fn server_acknowledgment_discard_vectors_preserve_live_pending_state() {
    let f = fixture();
    let mut count = 0;
    for case in f["message_outcomes"].as_array().unwrap() {
        let bytes = hex(case["hex"].as_str().unwrap());
        if case["channel"] != 1 || bytes.first() != Some(&13) {
            continue;
        }
        count += 1;
        let name = case["request"].as_str().unwrap();
        let s = session(name);
        let (_, r) = request(name);
        let state = s.active[&r.id].publication.clone();
        observed(
            &mut state.lock().unwrap(),
            vec![vec![0]; r.bundles.len()],
            1,
        );
        for _ in 0..2 {
            let c = state.lock().unwrap().candidate().unwrap();
            state.lock().unwrap().submitted(c);
        }
        let before = format!("{:?}", state.lock().unwrap());
        s.acknowledge(&bytes);
        assert_eq!(
            format!("{:?}", state.lock().unwrap()),
            before,
            "{}",
            case["name"]
        );
        if let Some(format) = r.sequence_number_format {
            let mut ack = vec![13];
            ack.extend(r.id.to_le_bytes());
            ack.extend(&0u64.to_le_bytes()[..format.width()]);
            s.acknowledge(&ack);
            assert!(
                pending(&state.lock().unwrap()).is_empty(),
                "A real exact ACK proves that the discard check had live pending state"
            );
        }
    }
    assert_eq!(count, 4);
    // Exercise expiration through the public session dispatch, too.
    let s = session("mixed");
    let state = s.active[&11].publication.clone();
    observed(
        &mut state.lock().unwrap(),
        vec![vec![0], vec![1], vec![2]],
        1,
    );
    for _ in 0..=SENT_HISTORY_LIMIT {
        let c = state.lock().unwrap().candidate().unwrap();
        state.lock().unwrap().submitted(c);
    }
    s.acknowledge(&[13, 11, 0, 0, 0, 0, 0]);
    assert_eq!(pending(&state.lock().unwrap()), vec![1, 2]);
    let last = SENT_HISTORY_LIMIT as u16;
    let mut ack = vec![13, 11, 0, 0, 0];
    ack.extend(last.to_le_bytes());
    s.acknowledge(&ack);
    assert!(pending(&state.lock().unwrap()).is_empty());
}
#[test]
fn one_admission_policy_controls_subscriptions_updates_and_source_checks() {
    let (c, mut r) = request("mixed");
    let mut s = Session::new(c);
    s.handle(Message::Offer(vec![1]), 0).unwrap();
    s.max_publication_rate_hz = 1000.;
    r.interval = 1_000_000;
    let mut calls = 0;
    let replies = s
        .handle_with_source(Message::Subscribe(r.clone()), 0, |_| {
            calls += 1;
            Ok(())
        })
        .unwrap();
    assert_eq!(replies, vec![Message::Accepted { id: 11 }]);
    assert_eq!(calls, 1);
    s.handle(
        Message::UpdateSchedule {
            id: 11,
            timing: Timing {
                interval: 2_000_000,
                phase: 0,
                prediction_offset: 0,
            },
        },
        0,
    )
    .unwrap();
    assert_eq!(
        s.active[&11].request.interval, 2_000_000,
        "No second hardcoded 200 Hz admission policy"
    );
    let before = s.active[&11].publication.clone();
    let rejected = s
        .handle_with_source(Message::Subscribe(r.clone()), 0, |_| {
            Err("Source unavailable".into())
        })
        .unwrap();
    assert!(matches!(&rejected[..], [Message::Rejected { id: 11, .. }]));
    assert!(Arc::ptr_eq(&before, &s.active[&11].publication));
    r.channel = 3;
    assert!(
        s.handle_with_source(Message::Subscribe(r), 0, |_| panic!(
            "Malformed requests cannot reach source admission"
        ))
        .is_err()
    );
}

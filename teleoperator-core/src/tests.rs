//! Protocol requirements PRO-0001, PRO-0004, PRO-0008, PRO-0010, PRO-0011,
//! PRO-0016, PRO-0020 and PRO-0024 through PRO-0029.
use super::*;
use crate::publication::encode_value_into;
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
fn encode_value(value: &Value, kind: u8, format: u8) -> Option<Vec<u8>> {
    let mut buffer = Vec::new();
    encode_value_into(value, kind, format, &mut buffer)?;
    Some(buffer)
}
#[test]
fn all_formats_and_invalid_source_values() {
    for entry in fixture()["formats"].as_array().unwrap() {
        let f = entry["format"].as_u64().unwrap() as u8;
        let n = entry["value"].as_str().unwrap();
        let value = match f {
            1 => Value::Bit(true),
            2..=5 => Value::Unsigned(n.parse().unwrap()),
            6..=9 => Value::Signed(n.parse().unwrap()),
            _ => Value::Numbers(vec![n.parse().unwrap()]),
        };
        assert_eq!(
            encode_value(&value, 1, f).unwrap(),
            hex(entry["hex"].as_str().unwrap())
        );
    }
    assert!(encode_value(&Value::Unsigned(256), 1, 2).is_none());
    assert_eq!(encode_value(&Value::Unsigned(256), 3, 2).unwrap(), [0]);
    assert!(encode_value(&Value::Signed(128), 1, 6).is_none());
    for f in [10, 11, 12, 13] {
        for n in [
            f64::NAN,
            f64::INFINITY,
            -0.1,
            1.1,
            1.0 + f64::EPSILON,
            -f64::EPSILON,
        ] {
            assert!(encode_value(&Value::Numbers(vec![n]), 8, f).is_none());
        }
    }
    assert_eq!(
        encode_value(&Value::Numbers(vec![2.5 / 255.]), 8, 12).unwrap(),
        [2]
    );
    assert_eq!(
        encode_value(&Value::Numbers(vec![3.5 / 255.]), 8, 12).unwrap(),
        [4]
    );
    assert!(encode_value(&Value::Numbers(vec![f64::NAN]), 1, 11).is_some());
    for f in [10, 11] {
        let tolerance: f64 = if f == 10 { 1e-5 } else { 1e-12 };
        for (error, expected) in [(tolerance / 2., true), (tolerance * 2., false)] {
            assert_eq!(
                valid_numbers(10, f, &[0., 0., 0., 0., 0., 0., (1. + error).sqrt()]),
                expected
            );
        }
        assert!(!valid_numbers(10, f, &[0.; 7]));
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
#[test]
fn independent_control_and_publication_vectors() {
    let f = fixture();
    for record in f["records"].as_array().unwrap() {
        let v = &record["value"];
        let id = || number(&v["subscription_id"]) as u32;
        let message = match record["tag"].as_u64().unwrap() {
            1 => Message::Offer(
                v["supported_versions"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|n| number(n) as u16)
                    .collect(),
            ),
            2 => Message::Selection(number(&v["selected_version"]) as u16),
            3 => {
                let mut c = f["capabilities"][record["capabilities"].as_str().unwrap()].clone();
                if let Some(skeletons) = record.get("skeletons") {
                    c["skeletons"] = skeletons.clone();
                }
                let c = fixture_capabilities(&c);
                c.validate().unwrap();
                Message::Capabilities(c.into())
            }
            4 => {
                let (c, r) = request(record["request"].as_str().unwrap());
                let wire = hex(record["hex"].as_str().unwrap());
                assert_eq!(decode_subscription(&wire[1..], &c).unwrap(), r);
                for end in 0..wire.len() - 1 {
                    assert!(decode_subscription(&wire[1..=end], &c).is_err());
                }
                c.validate_request(&r).unwrap();
                Message::Subscribe(r)
            }
            5 => Message::Accepted { id: id() },
            6 => Message::Rejected {
                id: id(),
                reason: v["reason"].as_str().map(str::to_owned),
            },
            7 => Message::Unsubscribe { id: id() },
            8 => Message::Ended {
                id: id(),
                reason: v["reason"].as_str().unwrap().into(),
            },
            12 => Message::UpdateSchedule {
                id: id(),
                timing: timing(v),
            },
            14 => Message::AtCapacity,
            tag => panic!("Unexpected record {tag}"),
        };
        let expected = hex(record["hex"].as_str().unwrap());
        let catalog = record["request"].as_str().map(|name| request(name).0);
        assert_eq!(
            encode_control(&message, catalog.as_ref()).unwrap(),
            expected,
            "{}",
            record["name"]
        );
        if matches!(expected[0], 2 | 3 | 5 | 6 | 8 | 14) {
            assert!(decode_client(&expected).is_err());
            assert_eq!(decode_server(&expected).unwrap(), message);
            for end in 0..expected.len() {
                assert!(decode_server(&expected[..end]).is_err());
            }
        }
        if matches!(
            message,
            Message::Offer(_) | Message::Unsubscribe { .. } | Message::UpdateSchedule { .. }
        ) {
            assert_eq!(decode_client(&expected).unwrap(), message);
        }
    }
    for publication in f["publications"].as_array().unwrap() {
        let v = &publication["value"];
        for name in publication["requests"].as_array().unwrap() {
            let (c, r) = request(name.as_str().unwrap());
            let bundles = v["bundles"]
                .as_array()
                .unwrap()
                .iter()
                .zip(&r.bundles)
                .map(|(bundle, bindings)| {
                    bundle.as_array().map(|bundle| {
                        bundle
                            .iter()
                            .zip(bindings)
                            .map(|(v, b)| match b.format {
                                1 => Value::Bit(v.as_bool().unwrap()),
                                2..=5 => Value::Unsigned(number(v)),
                                6..=9 => Value::Signed(v.as_i64().unwrap()),
                                _ => Value::Numbers(v.as_array().map_or_else(
                                    || vec![v.as_f64().unwrap()],
                                    |parts| parts.iter().map(|v| v.as_f64().unwrap()).collect(),
                                )),
                            })
                            .collect::<Vec<_>>()
                    })
                })
                .collect();
            let packet = Publication {
                id: r.id,
                acquired_at: number(&v["acquired_at"]),
                predicted_for: optional(&v["predicted_for"]),
                sequence: optional(&v["sequence_number"]),
                bundles,
            };
            let mut expected = hex(publication["hex"].as_str().unwrap());
            let decoded = decode_publication(&expected, &c, &r).unwrap();
            assert_eq!(decoded.id, packet.id);
            assert_eq!(decoded.acquired_at, packet.acquired_at);
            assert_eq!(decoded.predicted_for, packet.predicted_for);
            assert_eq!(decoded.sequence, packet.sequence);
            assert_eq!(decoded.bundles.len(), packet.bundles.len());
            for ((got, want), bindings) in
                decoded.bundles.iter().zip(&packet.bundles).zip(&r.bundles)
            {
                match (got, want) {
                    (Some(got), Some(want)) => {
                        assert_eq!(got.len(), want.len());
                        for ((actual, expected), binding) in got.iter().zip(want).zip(bindings) {
                            if let (Value::Numbers(a), Value::Numbers(b)) = (actual, expected) {
                                for (actual, expected) in a.iter().zip(b) {
                                    let expected = if binding.format == 10 {
                                        *expected as f32 as f64
                                    } else {
                                        *expected
                                    };
                                    assert!((actual - expected).abs() < 1e-12);
                                }
                            } else {
                                assert_eq!(actual, expected);
                            }
                        }
                    }
                    (None, None) => {}
                    _ => panic!("Wrong bundle presence"),
                }
            }
            for end in 0..expected.len() {
                assert!(decode_publication(&expected[..end], &c, &r).is_err());
            }
            if publication["name"] == "ignored_bitmap_padding" {
                // Independent corpus deliberately sets ignored high bits; writer emits canonical zero padding.
                expected[23] &= 3;
                expected[24] &= 1;
                expected[26] &= 1;
            }
            assert_eq!(
                encode_publication(&packet, &c, &r).unwrap(),
                expected,
                "{} / {name}",
                publication["name"]
            );
        }
    }
    for d in f["datagrams"].as_array().unwrap() {
        let v = &d["value"];
        let bytes = hex(d["hex"].as_str().unwrap());
        match d["tag"].as_u64().unwrap() {
            11 => {
                assert_eq!(
                    decode_clock_response(&bytes).unwrap(),
                    (
                        number(&v["request_id"]) as u32,
                        number(&v["received_at"]),
                        number(&v["sent_at"])
                    )
                );
                assert_eq!(
                    clock_response(
                        number(&v["request_id"]) as u32,
                        number(&v["received_at"]),
                        number(&v["sent_at"])
                    ),
                    bytes
                );
            }
            13 => {
                let (_, r) = request(d["request"].as_str().unwrap());
                assert_eq!(
                    decode_acknowledgment(&bytes, r.sequence_number_format.unwrap()).unwrap(),
                    (r.id, number(&v["sequence_number"]))
                );
                assert_eq!(
                    encode_acknowledgment(
                        r.id,
                        number(&v["sequence_number"]),
                        r.sequence_number_format.unwrap()
                    )
                    .unwrap(),
                    bytes
                );
                for end in 0..bytes.len() {
                    assert!(
                        decode_acknowledgment(&bytes[..end], r.sequence_number_format.unwrap())
                            .is_err()
                    );
                }
            }
            10 => {
                let id = number(&v["request_id"]) as u32;
                assert_eq!(clock_request(id), bytes);
                assert_eq!(decode_clock_request(&bytes).unwrap(), id);
            }
            tag => panic!("Unknown datagram {tag}"),
        }
    }
}
#[test]
fn capability_references_hierarchies_spaces_and_repeated_bindings() {
    let (mut c, mut r) = request("quality");
    c.validate().unwrap();
    let repeated = r.bundles[1][0].clone();
    r.bundles[1].push(repeated);
    c.validate_request(&r).unwrap();
    let original = c.clone();
    c.skeletons[0][0].parent = 1;
    assert!(c.validate().is_err());
    c = original.clone();
    c.skeletons[0].push(Joint {
        parent: 2,
        pose_sample: 16,
        rest_pose_sample: 17,
    });
    assert!(c.validate().is_err());
    c = original.clone();
    c.skeletons.clear();
    assert!(c.validate().is_err());
    c = original.clone();
    c.descriptors[0].press_count_sample = Some(2);
    assert!(c.validate().is_err());
    c = original.clone();
    c.groups[0] = f32::NAN;
    assert!(c.validate().is_err());
    c = original.clone();
    c.descriptors[0].formats = vec![4];
    assert!(c.validate().is_err());
    c = original.clone();
    c.descriptors[14].revision_of = Some(900);
    assert!(c.validate().is_err());
    for case in fixture()["capability_cases"].as_array().unwrap() {
        let mut value = fixture()["capabilities"]["device"].clone();
        value["skeletons"] = case["skeletons"].clone();
        for (index, spaces) in case["descriptor_spaces"].as_object().unwrap() {
            value["sample_descriptors"][index.parse::<usize>().unwrap()]["supported_spaces"] =
                spaces.clone();
        }
        assert_eq!(
            fixture_capabilities(&value).validate().is_ok(),
            case["valid"].as_bool().unwrap()
        );
    }
}

#[test]
fn sequence_and_time_arithmetic_matches_v1_examples() {
    for v in fixture()["sequence_examples"].as_array().unwrap() {
        let f = SequenceNumberFormat::from_tag(number(&v["format"]) as u8)
            .unwrap()
            .unwrap();
        let prev = i128::from(number(&v["previous"]));
        let at = f.position(number(&v["current"]), Some(prev));
        let order = match at {
            None => "ambiguous",
            Some(i) if i > prev => "newer",
            Some(i) if i < prev => "older",
            Some(_) => "duplicate",
        };
        assert_eq!(order, v["order"].as_str().unwrap());
    }
    for v in fixture()["schedule_examples"].as_array().unwrap() {
        let t = timing(v);
        let next = t.next_at(number(&v["now"]));
        assert_eq!(next, optional(&v["next_publication_time"]));
        assert_eq!(
            next.and_then(|at| t.target_at(at)),
            optional(&v["target_time"])
        );
    }
    for v in fixture()["initial_target_examples"].as_array().unwrap() {
        let t = timing(v);
        let slot = t.next_at(number(&v["opportunity_time"]));
        assert_eq!(slot, optional(&v["first_slot"]));
        assert_eq!(
            slot.and_then(|p| t.target_at(p)),
            optional(&v["requested_target"])
        );
    }
    assert_eq!(counter_delta(1, u64::MAX, 5).unwrap(), 2);
    assert_eq!(counter_delta(1, 255, 2).unwrap(), 2);
    assert!(counter_delta(256, 0, 2).is_err());
}

#[test]
fn malformed_records_never_expose_partial_publications() {
    let f = fixture();
    for v in f["message_outcomes"].as_array().unwrap() {
        let bytes = hex(v["hex"].as_str().unwrap());
        let name = v["name"].as_str().unwrap();
        match bytes.first() {
            Some(3 | 6) if v["outcome"] == "close_connection" => {
                assert!(decode_server(&bytes).is_err(), "{name}")
            }
            Some(9) if !matches!(name, "publication_wrong_channel") => {
                let (c, r) = request(v["request"].as_str().unwrap_or("mixed"));
                assert!(decode_publication(&bytes, &c, &r).is_err(), "{name}");
            }
            _ => {}
        }
    }
    assert!(decode_server(&[8, 0, 0, 0, 0, 1, 0, 0, 0, 0xff]).is_err());
    assert!(try_clock_response(1, u64::MAX, 0).is_err());
    assert!(try_clock_response(1, 6, 5).is_err());
    assert!(encode_acknowledgment(0, 65_536, SequenceNumberFormat::U16).is_err());
}

#[test]
fn all_component_decoders_retain_v1_values() {
    for v in fixture()["formats"].as_array().unwrap() {
        let format = number(&v["format"]) as u8;
        let caps = Capabilities {
            groups: vec![1.],
            descriptors: vec![Descriptor {
                kind: 1,
                formats: vec![format],
                ..Default::default()
            }],
            skeletons: vec![],
        };
        let req = Request {
            id: 0,
            group: 0,
            channel: 1,
            interval: 1,
            phase: 0,
            prediction_offset: 0,
            sequence_number_format: None,
            bundles: vec![vec![SampleBinding {
                descriptor: 0,
                format,
                space: 0,
            }]],
        };
        let mut bytes = vec![9];
        bytes.extend([0; 4]);
        bytes.extend((u64::MAX - 1).to_le_bytes());
        bytes.extend([0xff; 8]);
        bytes.extend(hex(v["hex"].as_str().unwrap()));
        let packet = decode_publication(&bytes, &caps, &req).unwrap();
        assert_eq!(packet.acquired_at, u64::MAX - 1);
        assert_eq!(packet.predicted_for, None);
        let n = v["decoded"].as_str().unwrap();
        let expected = match format {
            1 => Value::Bit(n.parse().unwrap()),
            2..=5 => Value::Unsigned(n.parse().unwrap()),
            6..=9 => Value::Signed(n.parse().unwrap()),
            _ => Value::Numbers(vec![n.parse().unwrap()]),
        };
        assert_eq!(packet.bundles, vec![Some(vec![expected])]);
    }
}

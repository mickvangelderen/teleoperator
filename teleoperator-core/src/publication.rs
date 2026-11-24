use crate::wire::Reader;
use crate::*;

/// One latest encoded acquisition and bounded metadata; no historical source snapshots.
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[derive(Clone, Debug)]
pub struct EncodedAcquisition {
    pub number: u64,
    pub acquired_at: u64,
    pub predicted_for: Option<u64>,
    pub bundles: Vec<Vec<u8>>,
}

#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Bit(bool),
    Unsigned(u64),
    Signed(i64),
    Numbers(Vec<f64>),
}
pub fn valid_numbers(kind: u8, format: u8, values: &[f64]) -> bool {
    if values.len() != components(kind) {
        return false;
    }
    if kind == 1 {
        return true;
    }
    if !values.iter().all(|x| x.is_finite()) {
        return false;
    }
    match kind {
        8 | 16 => (0.0..=1.0).contains(&values[0]),
        9 => values.iter().all(|x| (-1.0..=1.0).contains(x)),
        10 => {
            (values[3..].iter().map(|x| x * x).sum::<f64>() - 1.).abs()
                <= if format == 10 { 1e-5 } else { 1e-12 }
        }
        _ => false,
    }
}
pub(crate) fn encode_value_into(
    value: &Value,
    kind: u8,
    format: u8,
    b: &mut Vec<u8>,
) -> Option<()> {
    if !compatible(kind, format) {
        return None;
    }
    match (value, format) {
        (Value::Bit(v), 1) => b.push(u8::from(*v)),
        (Value::Unsigned(v), 2..=5) => {
            let bits = width(format) * 8;
            if kind == 1 && bits < 64 && *v >= 1u64 << bits {
                return None;
            }
            b.extend(&v.to_le_bytes()[..width(format)]);
        }
        (Value::Signed(v), 6..=9) => {
            let bits = width(format) * 8;
            if bits < 64 && (*v < -(1i64 << (bits - 1)) || *v >= 1i64 << (bits - 1)) {
                return None;
            }
            b.extend(&v.to_le_bytes()[..width(format)]);
        }
        (Value::Numbers(values), 10..=15) => {
            if values.len() != components(kind) {
                return None;
            }
            let mut scratch = [0.; 7];
            let converted = &mut scratch[..values.len()];
            converted.copy_from_slice(values);
            if kind == 10 {
                if !converted.iter().all(|n| n.is_finite()) {
                    return None;
                }
                let rotation = &mut converted[3..];
                let mut norm = rotation.iter().map(|q| q * q).sum::<f64>().sqrt();
                if norm == 0. || !norm.is_finite() || norm < f64::MIN_POSITIVE.sqrt() {
                    // Avoid overflow and underflow for extreme finite components.
                    let scale = rotation.iter().fold(0_f64, |max, n| max.max(n.abs()));
                    if scale == 0. {
                        return None;
                    }
                    for q in rotation.iter_mut() {
                        *q /= scale;
                    }
                    norm = rotation.iter().map(|q| q * q).sum::<f64>().sqrt();
                }
                for q in rotation {
                    *q /= norm;
                }
            } else if !valid_numbers(kind, format, values) {
                return None;
            }
            if format == 10 {
                for value in converted.iter_mut() {
                    *value = f64::from(*value as f32);
                }
            }
            if !valid_numbers(kind, format, converted) {
                return None;
            }
            for &v in converted.iter() {
                match format {
                    10 => b.extend((v as f32).to_le_bytes()),
                    11 => b.extend(v.to_le_bytes()),
                    12 | 13 if v.is_finite() && (0.0..=1.0).contains(&v) => {
                        let n =
                            (v * if format == 12 { 255. } else { 65535. }).round_ties_even() as u16;
                        b.extend(&n.to_le_bytes()[..width(format)]);
                    }
                    14 | 15 if v.is_finite() && (-1.0..=1.0).contains(&v) => {
                        let n =
                            (v * if format == 14 { 127. } else { 32767. }).round_ties_even() as i16;
                        b.extend(&n.to_le_bytes()[..width(format)]);
                    }
                    _ => return None,
                }
            }
        }
        _ => return None,
    }
    Some(())
}
pub fn encode_bundle(
    c: &Capabilities,
    bindings: &[SampleBinding],
    values: &[Value],
) -> Result<Vec<u8>> {
    if bindings.len() != values.len() {
        return Err("Incomplete bundle".into());
    }
    let bits = bindings.iter().filter(|s| s.format == 1).count();
    let mut buffer = vec![0; bits.div_ceil(8)];
    let mut bit = 0;
    for (binding, value) in bindings.iter().zip(values) {
        let descriptor = c
            .descriptors
            .get(binding.descriptor as usize)
            .ok_or("Unknown publication descriptor")?;
        if binding.format == 1 {
            let Value::Bit(value) = value else {
                return Err("Invalid boolean value".into());
            };
            if !compatible(descriptor.kind, 1) {
                return Err("Invalid boolean format".into());
            }
            buffer[bit / 8] |= u8::from(*value) << (bit % 8);
            bit += 1;
        } else {
            encode_value_into(value, descriptor.kind, binding.format, &mut buffer).ok_or_else(
                || format!("Invalid value for selected source {}", binding.descriptor),
            )?;
        }
    }
    Ok(buffer)
}
pub fn publication_body(
    id: u32,
    acquired_at: u64,
    predicted_for: Option<u64>,
    format: Option<SequenceNumberFormat>,
    sequence: Option<u64>,
    bundles: &[Option<&[u8]>],
) -> Result<Vec<u8>> {
    if acquired_at == u64::MAX
        || predicted_for == Some(u64::MAX)
        || bundles.is_empty()
        || bundles[0].is_none()
        || format.is_some() != sequence.is_some()
        || (bundles.len() > 1 && format.is_none())
    {
        return Err("Invalid publication layout or timestamps".into());
    }
    let mut body = Vec::new();
    body.extend(id.to_le_bytes());
    body.extend(acquired_at.to_le_bytes());
    body.extend(predicted_for.unwrap_or(u64::MAX).to_le_bytes());
    if let Some(format) = format {
        let sequence = sequence.unwrap();
        if sequence > format.mask() {
            return Err("Sequence exceeds selected width".into());
        }
        body.extend(&sequence.to_le_bytes()[..format.width()]);
    }
    let presence_at = body.len();
    body.resize(presence_at + (bundles.len() - 1).div_ceil(8), 0);
    for (i, bundle) in bundles.iter().enumerate() {
        if let Some(bytes) = bundle {
            if i > 0 {
                body[presence_at + (i - 1) / 8] |= 1 << ((i - 1) % 8);
            }
            body.extend(*bytes);
        }
    }
    Ok(body)
}

/// Values from one acquisition. Bundle 0 is present even when it has no
/// bindings. An omitted on-change bundle has no value in this publication.
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[derive(Clone, Debug, PartialEq)]
pub struct Publication {
    pub id: u32,
    pub acquired_at: u64,
    pub predicted_for: Option<u64>,
    pub sequence: Option<u64>,
    pub bundles: Vec<Option<Vec<Value>>>,
}

/// Encode a complete publication, checking the catalog, subscription and every
/// included value. The typed subscription id must match the accepted request.
pub fn encode_publication(
    publication: &Publication,
    caps: &Capabilities,
    request: &Request,
) -> Result<Vec<u8>> {
    caps.validate_request(request)?;
    if publication.id != request.id || publication.bundles.len() != request.bundles.len() {
        return Err("Publication does not match its subscription".into());
    }
    let encoded: Vec<_> = publication
        .bundles
        .iter()
        .zip(&request.bundles)
        .map(|(values, bindings)| {
            values
                .as_ref()
                .map(|values| encode_bundle(caps, bindings, values))
                .transpose()
        })
        .collect::<Result<_>>()?;
    let bundles: Vec<_> = encoded.iter().map(Option::as_deref).collect();
    let body = publication_body(
        publication.id,
        publication.acquired_at,
        publication.predicted_for,
        request.sequence_number_format,
        publication.sequence,
        &bundles,
    )?;
    Ok(encode(&Message::Publication(body)))
}

fn numeric_value(r: &mut Reader<'_>, kind: u8, format: u8) -> Result<Value> {
    match format {
        2 => Ok(Value::Unsigned(u64::from(r.u8()?))),
        3 => Ok(Value::Unsigned(u64::from(r.u16()?))),
        4 => Ok(Value::Unsigned(u64::from(r.u32()?))),
        5 => Ok(Value::Unsigned(r.u64()?)),
        6 => Ok(Value::Signed(i64::from(r.u8()? as i8))),
        7 => Ok(Value::Signed(i64::from(r.u16()? as i16))),
        8 => Ok(Value::Signed(i64::from(r.u32()? as i32))),
        9 => Ok(Value::Signed(r.u64()? as i64)),
        10..=15 => {
            let mut values = Vec::with_capacity(components(kind));
            for _ in 0..components(kind) {
                let n = match format {
                    10 => f64::from(f32::from_bits(r.u32()?)),
                    11 => f64::from_bits(r.u64()?),
                    12 => f64::from(r.u8()?) / 255.,
                    13 => f64::from(r.u16()?) / 65535.,
                    14 => (f64::from(r.u8()? as i8) / 127.).max(-1.),
                    15 => (f64::from(r.u16()? as i16) / 32767.).max(-1.),
                    _ => unreachable!(),
                };
                values.push(n);
            }
            if !valid_numbers(kind, format, &values) {
                return Err("Invalid sample components".into());
            }
            Ok(Value::Numbers(values))
        }
        _ => Err("Invalid numeric sample format".into()),
    }
}

fn bitmap_bit(bytes: &[u8], index: usize) -> bool {
    bytes[index / 8] & (1 << (index % 8)) != 0
}

/// Decode an entire tagged publication against an accepted request. Integer
/// values retain their wire width's full range and timestamps stay in nanoseconds.
pub fn decode_publication(
    bytes: &[u8],
    caps: &Capabilities,
    request: &Request,
) -> Result<Publication> {
    let mut r = Reader::new(bytes);
    if r.u8()? != 9 {
        return Err("Not a publication".into());
    }
    let id = r.u32()?;
    if id != request.id {
        return Err("Unexpected subscription id".into());
    }
    let acquired_at = r.u64()?;
    if acquired_at == u64::MAX {
        return Err("Missing acquisition time".into());
    }
    let predicted = r.u64()?;
    let predicted_for = (predicted != u64::MAX).then_some(predicted);
    let max_body = caps.validate_request(request)?;
    if bytes.len() - 1 > max_body {
        return Err("Publication exceeds accepted layout".into());
    }
    let sequence = request
        .sequence_number_format
        .map(|f| r.sequence(f))
        .transpose()?;
    let presence = r.take((request.bundles.len() - 1).div_ceil(8))?;
    let mut bundles = Vec::with_capacity(request.bundles.len());
    for (i, bindings) in request.bundles.iter().enumerate() {
        if i != 0 && !bitmap_bit(presence, i - 1) {
            bundles.push(None);
            continue;
        }
        let bit_count = bindings.iter().filter(|s| s.format == 1).count();
        let bits = r.take(bit_count.div_ceil(8))?;
        let mut bit = 0;
        let mut values = Vec::new();
        for binding in bindings {
            let value = if binding.format == 1 {
                let value = Value::Bit(bitmap_bit(bits, bit));
                bit += 1;
                value
            } else {
                let kind = caps.descriptors[binding.descriptor as usize].kind;
                numeric_value(&mut r, kind, binding.format)?
            };
            values.push(value);
        }
        bundles.push(Some(values));
    }
    r.done()?;
    Ok(Publication {
        id,
        acquired_at,
        predicted_for,
        sequence,
        bundles,
    })
}

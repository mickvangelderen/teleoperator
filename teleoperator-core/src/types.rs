use crate::Result;
use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

/// The accepted subscription selects which channel carries its publications.
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum Channel {
    Unreliable = 1,
    Reliable = 2,
}
impl TryFrom<u8> for Channel {
    type Error = String;
    fn try_from(value: u8) -> Result<Self> {
        match value {
            1 => Ok(Self::Unreliable),
            2 => Ok(Self::Reliable),
            _ => Err("Invalid channel".into()),
        }
    }
}

#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Descriptor {
    pub id: String,
    pub name: String,
    pub description: String,
    pub kind: u8,
    pub formats: Vec<u8>,
    pub group: u32,
    pub spaces: Vec<u8>,
    pub press_count_sample: Option<u32>,
    pub release_count_sample: Option<u32>,
    pub touch_count_sample: Option<u32>,
    pub untouch_count_sample: Option<u32>,
    pub position_valid_sample: Option<u32>,
    pub orientation_valid_sample: Option<u32>,
    pub position_tracked_sample: Option<u32>,
    pub orientation_tracked_sample: Option<u32>,
    pub confidence_sample: Option<u32>,
    pub revision_of: Option<u32>,
}
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[derive(Clone, Debug, PartialEq)]
pub struct Joint {
    pub parent: u32,
    pub pose_sample: u32,
    pub rest_pose_sample: u32,
}
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Capabilities {
    pub groups: Vec<f32>,
    pub descriptors: Vec<Descriptor>,
    pub skeletons: Vec<Vec<Joint>>,
}
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[derive(Clone, Debug, PartialEq)]
pub struct SampleBinding {
    pub descriptor: u32,
    pub format: u8,
    pub space: u8,
}
/// Nanosecond timing is direct protocol data, with no publication modes.
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Timing {
    pub interval: u64,
    pub phase: u64,
    pub prediction_offset: u64,
}
impl Timing {
    pub fn validate(&self) -> Result<()> {
        if self.interval == 0
            || [self.interval, self.phase, self.prediction_offset].contains(&u64::MAX)
        {
            return Err("Invalid required duration".into());
        }
        Ok(())
    }
    pub fn next_at(&self, now: u64) -> Option<u64> {
        self.validate().ok()?;
        let offset = (self.phase as u128 + self.interval as u128
            - now as u128 % self.interval as u128)
            % self.interval as u128;
        u64::try_from(now as u128 + offset)
            .ok()
            .filter(|t| *t < u64::MAX)
    }
    pub fn target_at(&self, opportunity: u64) -> Option<u64> {
        opportunity
            .checked_add(self.prediction_offset)
            .filter(|t| *t < u64::MAX)
    }
}
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[derive(Clone, Debug, PartialEq)]
pub struct Request {
    pub id: u32,
    pub group: u32,
    pub channel: u8,
    pub interval: u64,
    pub phase: u64,
    pub prediction_offset: u64,
    pub sequence_number_format: Option<SequenceNumberFormat>,
    pub bundles: Vec<Vec<SampleBinding>>,
}
impl Request {
    pub fn timing(&self) -> Timing {
        Timing {
            interval: self.interval,
            phase: self.phase,
            prediction_offset: self.prediction_offset,
        }
    }
    pub fn bindings(&self) -> impl Iterator<Item = &SampleBinding> {
        self.bundles.iter().flatten()
    }
    pub fn validate_structure(&self, c: &Capabilities) -> Result<()> {
        self.timing().validate()?;
        wire_count(self.bundles.len())?;
        for bundle in &self.bundles {
            wire_count(bundle.len())?;
        }
        if self.group == u32::MAX
            || !matches!(self.channel, 1 | 2)
            || self.bundles.is_empty()
            || (self.bundles.len() > 1 && self.sequence_number_format.is_none())
        {
            return Err("Invalid subscription structure".into());
        }
        for binding in self.bindings() {
            let d = c
                .descriptors
                .get(binding.descriptor as usize)
                .ok_or("Unknown descriptor in binding layout")?;
            if !(1..=15).contains(&binding.format)
                || (d.kind == 10 && !(1..=6).contains(&binding.space))
                || (d.kind != 10 && binding.space != 0)
            {
                return Err("Invalid binding enum or layout".into());
            }
        }
        Ok(())
    }
}
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum SequenceNumberFormat {
    U16 = 1,
    U32 = 2,
    U64 = 3,
}
impl SequenceNumberFormat {
    pub fn from_tag(tag: u8) -> Result<Option<Self>> {
        match tag {
            0 => Ok(None),
            1 => Ok(Some(Self::U16)),
            2 => Ok(Some(Self::U32)),
            3 => Ok(Some(Self::U64)),
            _ => Err("Invalid sequence format".into()),
        }
    }
    pub fn width(self) -> usize {
        match self {
            Self::U16 => 2,
            Self::U32 => 4,
            Self::U64 => 8,
        }
    }
    pub fn mask(self) -> u64 {
        u64::MAX >> (64 - self.width() * 8)
    }
    pub fn half(self) -> u64 {
        1 << (self.width() * 8 - 1)
    }
    /// Unwrap relative to the newest publication in the subscription. A half-range
    /// separation has no defined ordering. Positions may be negative after reordering.
    pub fn position(self, sequence: u64, newest: Option<i128>) -> Option<i128> {
        if sequence > self.mask() {
            return None;
        }
        let Some(newest) = newest else {
            return Some(i128::from(sequence));
        };
        let forward = sequence.wrapping_sub(newest as u64) & self.mask();
        if forward == self.half() {
            return None;
        }
        let mut delta = i128::from(forward);
        if forward > self.half() {
            delta -= i128::from(self.mask()) + 1;
        }
        newest.checked_add(delta)
    }
    pub fn next(self, sequence: u64) -> u64 {
        sequence.wrapping_add(1) & self.mask()
    }
}
#[derive(Clone, Debug, PartialEq)]
pub enum Message {
    Publication(Vec<u8>),
    Offer(Vec<u16>),
    Selection(u16),
    Capabilities(Arc<Capabilities>),
    Subscribe(Request),
    SubscribeBody(Vec<u8>),
    Accepted { id: u32 },
    Rejected { id: u32, reason: Option<String> },
    Unsubscribe { id: u32 },
    Ended { id: u32, reason: String },
    UpdateSchedule { id: u32, timing: Timing },
    AtCapacity,
}

pub fn compatible(kind: u8, format: u8) -> bool {
    match kind {
        1 => (1..=15).contains(&format),
        2 | 5 | 12..=15 => format == 1,
        3 | 4 | 6 | 7 | 11 => (2..=5).contains(&format),
        8 | 16 => matches!(format, 10..=13),
        9 => matches!(format, 10 | 11 | 14 | 15),
        10 => matches!(format, 10 | 11),
        _ => false,
    }
}
pub fn components(kind: u8) -> usize {
    match kind {
        9 => 2,
        10 => 7,
        _ => 1,
    }
}
pub fn width(format: u8) -> usize {
    match format {
        1 => 0,
        2 | 6 | 12 | 14 => 1,
        3 | 7 | 13 | 15 => 2,
        4 | 8 | 10 => 4,
        5 | 9 | 11 => 8,
        _ => 0,
    }
}
fn wire_count(n: usize) -> Result<()> {
    u32::try_from(n)
        .map(|_| ())
        .map_err(|_| "List or string exceeds wire length".into())
}

impl Capabilities {
    pub fn validate(&self) -> Result<()> {
        for n in [
            self.groups.len(),
            self.descriptors.len(),
            self.skeletons.len(),
        ] {
            wire_count(n)?;
        }
        if self.groups.iter().any(|r| !r.is_finite() || *r <= 0.) {
            return Err("Invalid group rate".into());
        }
        let mut ids = HashSet::new();
        for d in &self.descriptors {
            for n in [
                d.id.len(),
                d.name.len(),
                d.description.len(),
                d.formats.len(),
                d.spaces.len(),
            ] {
                wire_count(n)?;
            }
            if !ids.insert(&d.id)
                || d.group as usize >= self.groups.len()
                || d.formats.is_empty()
                || d.formats.iter().any(|f| !compatible(d.kind, *f))
                || (d.kind == 10
                    && (d.spaces.is_empty() || d.spaces.iter().any(|s| !(1..=6).contains(s))))
                || (d.kind != 10 && !d.spaces.is_empty())
            {
                return Err("Invalid descriptor".into());
            }
            for (index, kind, owner) in [
                (d.press_count_sample, 3, 2),
                (d.release_count_sample, 4, 2),
                (d.touch_count_sample, 6, 5),
                (d.untouch_count_sample, 7, 5),
                (d.position_valid_sample, 12, 10),
                (d.orientation_valid_sample, 13, 10),
                (d.position_tracked_sample, 14, 10),
                (d.orientation_tracked_sample, 15, 10),
                (d.confidence_sample, 16, 10),
            ] {
                if let Some(index) = index
                    && (d.kind != owner
                        || self
                            .descriptors
                            .get(index as usize)
                            .is_none_or(|target| target.kind != kind))
                {
                    return Err("Invalid descriptor reference".into());
                }
            }
            if (d.kind == 11
                && d.revision_of
                    .is_none_or(|g| g as usize >= self.groups.len()))
                || (d.kind != 11 && d.revision_of.is_some())
            {
                return Err("Invalid revision group".into());
            }
        }
        for skeleton in &self.skeletons {
            wire_count(skeleton.len())?;
            if skeleton.is_empty() {
                return Err("Empty skeleton".into());
            }
            for joint in skeleton {
                if joint.parent as usize >= skeleton.len()
                    || [joint.pose_sample, joint.rest_pose_sample].iter().any(|i| {
                        self.descriptors
                            .get(*i as usize)
                            .is_none_or(|d| d.kind != 10)
                    })
                {
                    return Err("Invalid skeleton reference".into());
                }
            }
        }
        let mut parent_frames = BTreeMap::<u32, u32>::new();
        for skeleton in &self.skeletons {
            // Each joint is visited at most twice even in a long chain.
            let mut resolved = vec![false; skeleton.len()];
            let mut visiting = vec![false; skeleton.len()];
            let mut path = Vec::new();
            for (index, joint) in skeleton.iter().enumerate() {
                let mut at = index;
                while !resolved[at] {
                    if visiting[at] {
                        return Err("Cyclic skeleton hierarchy".into());
                    }
                    visiting[at] = true;
                    path.push(at);
                    let parent = skeleton[at].parent as usize;
                    if at == parent {
                        break;
                    }
                    at = parent;
                }
                for at in path.drain(..) {
                    resolved[at] = true;
                }
                let parent = &skeleton[joint.parent as usize];
                for (descriptor, frame) in [
                    (joint.pose_sample, parent.pose_sample),
                    (joint.rest_pose_sample, parent.rest_pose_sample),
                ] {
                    if self.descriptors[descriptor as usize].spaces.contains(&5)
                        && parent_frames
                            .insert(descriptor, frame)
                            .is_some_and(|previous| previous != frame)
                    {
                        return Err("Ambiguous parent frame".into());
                    }
                }
            }
        }
        if self
            .descriptors
            .iter()
            .enumerate()
            .any(|(i, d)| d.spaces.contains(&5) && !parent_frames.contains_key(&(i as u32)))
        {
            return Err("Missing parent frame".into());
        }
        Ok(())
    }
    /// Check this layout against its catalog and compute the largest publication body, excluding the tag.
    pub fn validate_request(&self, r: &Request) -> Result<usize> {
        r.validate_structure(self)?;
        self.groups.get(r.group as usize).ok_or("Unknown group")?;
        let mut size = 20usize
            + r.sequence_number_format.map_or(0, |f| f.width())
            + (r.bundles.len() - 1).div_ceil(8);
        for bundle in &r.bundles {
            let mut bits: usize = 0;
            for s in bundle {
                let d = &self.descriptors[s.descriptor as usize];
                if d.group != r.group {
                    return Err("Wrong acquisition group".into());
                }
                if !d.formats.contains(&s.format) || !compatible(d.kind, s.format) {
                    return Err("Unsupported sample format".into());
                }
                if d.kind == 10 && !d.spaces.contains(&s.space) {
                    return Err("Unsupported reference space".into());
                }
                if s.format == 1 {
                    bits += 1;
                } else {
                    size = size
                        .checked_add(components(d.kind) * width(s.format))
                        .ok_or("Publication size overflow")?;
                }
            }
            size = size
                .checked_add(bits.div_ceil(8))
                .ok_or("Publication size overflow")?;
        }
        Ok(size)
    }
}

/// Difference between two received unsigned counters, modulo the selected wire width.
pub fn counter_delta(current: u64, previous: u64, format: u8) -> Result<u64> {
    if !(2..=5).contains(&format) {
        return Err("Counter requires an unsigned integer format".into());
    }
    let mask = u64::MAX >> (64 - width(format) * 8);
    if current > mask || previous > mask {
        return Err("Counter exceeds selected width".into());
    }
    Ok(current.wrapping_sub(previous) & mask)
}

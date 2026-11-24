//! Borrowed C data views. Each pointer must identify a valid allocation for its
//! length. A null pointer is permitted for a zero-length slice.
use super::*;
use std::mem;
use teleoperator_core::{Descriptor, Joint, SampleBinding, SequenceNumberFormat, Timing};

pub(super) unsafe fn slice<'a, T>(p: *const T, n: usize) -> Result<&'a [T]> {
    if n == 0 {
        return Ok(&[]);
    }
    if p.is_null() || !p.is_aligned() || n > isize::MAX as usize / mem::size_of::<T>().max(1) {
        return Err("Invalid pointer or slice length".into());
    }
    Ok(unsafe { std::slice::from_raw_parts(p, n) })
}
pub(super) unsafe fn required<'a, T>(p: *const T) -> Result<&'a T> {
    unsafe { slice(p, 1).map(|s| &s[0]) }
}

#[derive(Clone, Copy, Default)]
#[repr(C)]
pub struct TpBytes {
    pub ptr: *const u8,
    pub len: usize,
}
impl TpBytes {
    pub fn view(b: &[u8]) -> Self {
        Self {
            ptr: b.as_ptr(),
            len: b.len(),
        }
    }
    pub unsafe fn read(&self) -> Result<&[u8]> {
        unsafe { slice(self.ptr, self.len) }
    }
    pub unsafe fn text(&self) -> Result<&str> {
        std::str::from_utf8(unsafe { self.read()? }).map_err(|_| "Invalid UTF-8".into())
    }
}

#[derive(Clone, Copy, Default)]
#[repr(C)]
pub struct TpOptionalU64 {
    pub present: u8,
    pub value: u64,
}
impl From<Option<u64>> for TpOptionalU64 {
    fn from(n: Option<u64>) -> Self {
        Self {
            present: n.is_some() as u8,
            value: n.unwrap_or(0),
        }
    }
}
impl TpOptionalU64 {
    pub fn get(self) -> Result<Option<u64>> {
        match self.present {
            0 => Ok(None),
            1 => Ok(Some(self.value)),
            _ => Err("Invalid presence flag".into()),
        }
    }
}

/// Signed two's-complement high and low words of a 128-bit integer.
#[derive(Clone, Copy, Default)]
#[repr(C)]
pub struct TpI128 {
    pub high: i64,
    pub low: u64,
}
impl From<i128> for TpI128 {
    fn from(v: i128) -> Self {
        Self {
            high: (v >> 64) as i64,
            low: v as u64,
        }
    }
}
impl From<TpI128> for i128 {
    fn from(v: TpI128) -> Self {
        (i128::from(v.high) << 64) | i128::from(v.low)
    }
}

#[derive(Clone, Copy, Default)]
#[repr(C)]
pub struct TpJoint {
    pub parent: u32,
    pub pose_sample: u32,
    pub rest_pose_sample: u32,
}
#[derive(Clone, Copy, Default)]
#[repr(C)]
pub struct TpSkeleton {
    pub joints: *const TpJoint,
    pub count: usize,
}
/// Descriptor references and revision_of use UINT32_MAX for absence.
/// All three text fields are UTF-8 bytes.
#[derive(Clone, Copy, Default)]
#[repr(C)]
pub struct TpDescriptor {
    pub id: TpBytes,
    pub name: TpBytes,
    pub description: TpBytes,
    pub kind: u8,
    pub formats: TpBytes,
    pub group: u32,
    pub spaces: TpBytes,
    pub press_count_sample: u32,
    pub release_count_sample: u32,
    pub touch_count_sample: u32,
    pub untouch_count_sample: u32,
    pub position_valid_sample: u32,
    pub orientation_valid_sample: u32,
    pub position_tracked_sample: u32,
    pub orientation_tracked_sample: u32,
    pub confidence_sample: u32,
    pub revision_of: u32,
}
#[derive(Clone, Copy, Default)]
#[repr(C)]
pub struct TpCatalog {
    pub groups: *const f32,
    pub group_count: usize,
    pub descriptors: *const TpDescriptor,
    pub descriptor_count: usize,
    pub skeletons: *const TpSkeleton,
    pub skeleton_count: usize,
}
impl TpCatalog {
    pub unsafe fn read(&self) -> Result<Capabilities> {
        fn index(n: u32) -> Option<u32> {
            (n != u32::MAX).then_some(n)
        }
        let mut descriptors = Vec::new();
        for d in unsafe { slice(self.descriptors, self.descriptor_count)? } {
            descriptors.push(Descriptor {
                id: unsafe { d.id.text()? }.into(),
                name: unsafe { d.name.text()? }.into(),
                description: unsafe { d.description.text()? }.into(),
                kind: d.kind,
                formats: unsafe { d.formats.read()? }.into(),
                group: d.group,
                spaces: unsafe { d.spaces.read()? }.into(),
                press_count_sample: index(d.press_count_sample),
                release_count_sample: index(d.release_count_sample),
                touch_count_sample: index(d.touch_count_sample),
                untouch_count_sample: index(d.untouch_count_sample),
                position_valid_sample: index(d.position_valid_sample),
                orientation_valid_sample: index(d.orientation_valid_sample),
                position_tracked_sample: index(d.position_tracked_sample),
                orientation_tracked_sample: index(d.orientation_tracked_sample),
                confidence_sample: index(d.confidence_sample),
                revision_of: index(d.revision_of),
            });
        }
        let mut skeletons = Vec::new();
        for s in unsafe { slice(self.skeletons, self.skeleton_count)? } {
            skeletons.push(
                unsafe { slice(s.joints, s.count)? }
                    .iter()
                    .map(|j| Joint {
                        parent: j.parent,
                        pose_sample: j.pose_sample,
                        rest_pose_sample: j.rest_pose_sample,
                    })
                    .collect(),
            );
        }
        Ok(Capabilities {
            groups: unsafe { slice(self.groups, self.group_count)? }.into(),
            descriptors,
            skeletons,
        })
    }
}
impl From<&Descriptor> for TpDescriptor {
    fn from(d: &Descriptor) -> Self {
        Self {
            id: TpBytes::view(d.id.as_bytes()),
            name: TpBytes::view(d.name.as_bytes()),
            description: TpBytes::view(d.description.as_bytes()),
            kind: d.kind,
            group: d.group,
            formats: TpBytes::view(&d.formats),
            spaces: TpBytes::view(&d.spaces),
            press_count_sample: d.press_count_sample.unwrap_or(u32::MAX),
            release_count_sample: d.release_count_sample.unwrap_or(u32::MAX),
            touch_count_sample: d.touch_count_sample.unwrap_or(u32::MAX),
            untouch_count_sample: d.untouch_count_sample.unwrap_or(u32::MAX),
            position_valid_sample: d.position_valid_sample.unwrap_or(u32::MAX),
            orientation_valid_sample: d.orientation_valid_sample.unwrap_or(u32::MAX),
            position_tracked_sample: d.position_tracked_sample.unwrap_or(u32::MAX),
            orientation_tracked_sample: d.orientation_tracked_sample.unwrap_or(u32::MAX),
            confidence_sample: d.confidence_sample.unwrap_or(u32::MAX),
            revision_of: d.revision_of.unwrap_or(u32::MAX),
        }
    }
}

#[derive(Clone, Copy, Default)]
#[repr(C)]
pub struct TpTiming {
    pub interval: u64,
    pub phase: u64,
    pub prediction_offset: u64,
}
impl From<TpTiming> for Timing {
    fn from(t: TpTiming) -> Self {
        Self {
            interval: t.interval,
            phase: t.phase,
            prediction_offset: t.prediction_offset,
        }
    }
}
#[derive(Clone, Copy, Default)]
#[repr(C)]
pub struct TpBinding {
    pub descriptor: u32,
    pub format: u8,
    pub space: u8,
}
#[derive(Clone, Copy, Default)]
#[repr(C)]
pub struct TpBindings {
    pub bindings: *const TpBinding,
    pub count: usize,
}
/// sequence_format uses zero for absent and 1, 2, 3 for u16, u32, u64.
#[derive(Clone, Copy, Default)]
#[repr(C)]
pub struct TpRequest {
    pub id: u32,
    pub group: u32,
    pub channel: u8,
    pub timing: TpTiming,
    pub sequence_format: u8,
    pub bundles: *const TpBindings,
    pub bundle_count: usize,
}
impl TpRequest {
    pub unsafe fn read(&self) -> Result<Request> {
        let mut bundles = Vec::new();
        for b in unsafe { slice(self.bundles, self.bundle_count)? } {
            bundles.push(
                unsafe { slice(b.bindings, b.count)? }
                    .iter()
                    .map(|s| SampleBinding {
                        descriptor: s.descriptor,
                        format: s.format,
                        space: s.space,
                    })
                    .collect(),
            );
        }
        Ok(Request {
            id: self.id,
            group: self.group,
            channel: self.channel,
            interval: self.timing.interval,
            phase: self.timing.phase,
            prediction_offset: self.timing.prediction_offset,
            sequence_number_format: SequenceNumberFormat::from_tag(self.sequence_format)?,
            bundles,
        })
    }
}
/// tag is 1 for a bit, 2 for unsigned, 3 for signed, 4 for floating components.
/// bit is carried in unsigned_value and must be zero or one.
#[derive(Clone, Copy, Default)]
#[repr(C)]
pub struct TpValue {
    pub tag: u8,
    pub unsigned_value: u64,
    pub signed_value: i64,
    pub components: *const f64,
    pub count: usize,
}
impl TpValue {
    pub unsafe fn read(&self) -> Result<Value> {
        match self.tag {
            1 if self.unsigned_value <= 1 => Ok(Value::Bit(self.unsigned_value != 0)),
            2 => Ok(Value::Unsigned(self.unsigned_value)),
            3 => Ok(Value::Signed(self.signed_value)),
            4 if (1..=7).contains(&self.count) => Ok(Value::Numbers(
                unsafe { slice(self.components, self.count)? }.into(),
            )),
            _ => Err("Invalid value tag or components".into()),
        }
    }
}
impl From<&Value> for TpValue {
    fn from(v: &Value) -> Self {
        match v {
            Value::Bit(b) => Self {
                tag: 1,
                unsigned_value: *b as u64,
                ..Self::default()
            },
            Value::Unsigned(n) => Self {
                tag: 2,
                unsigned_value: *n,
                ..Self::default()
            },
            Value::Signed(n) => Self {
                tag: 3,
                signed_value: *n,
                ..Self::default()
            },
            Value::Numbers(ns) => Self {
                tag: 4,
                components: ns.as_ptr(),
                count: ns.len(),
                ..Self::default()
            },
        }
    }
}
#[derive(Clone, Copy, Default)]
#[repr(C)]
pub struct TpValues {
    pub values: *const TpValue,
    pub count: usize,
}

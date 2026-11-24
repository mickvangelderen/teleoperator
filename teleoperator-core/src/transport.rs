//! Shared WebRTC binding details for the native peer drivers.
use crate::Result;
pub use rtc::peer_connection::configuration::setting_engine::SctpMaxMessageSize;
pub use webrtc;
use webrtc::peer_connection::RTCSessionDescription;

/// Effective complete-message send limit for this peer. Absent remote limits
/// default to 64 KiB and zero advertises no remote limit (RFC 8841 §6.1).
pub fn negotiated_limit(description: &RTCSessionDescription, local: u32) -> Result<usize> {
    let sdp = description.unmarshal().map_err(|e| e.to_string())?;
    let media = sdp
        .media_descriptions
        .iter()
        .find(|m| m.media_name.media == "application")
        .ok_or("Missing application media section")?;
    let remote = match media.attribute("max-message-size") {
        None => 65_536,
        Some(Some(value)) => value
            .parse::<u64>()
            .map_err(|_| "Invalid max-message-size")?,
        Some(None) => return Err("Missing max-message-size value".into()),
    };
    let limit = SctpMaxMessageSize::Bounded(local)
        .as_usize()
        .min(local as usize);
    Ok(if remote == 0 {
        limit
    } else {
        limit.min(usize::try_from(remote).unwrap_or(usize::MAX))
    })
}

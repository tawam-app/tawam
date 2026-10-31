//! Each playing stream's volume in the sound server, to turn the desktop's
//! media down while a phone is in a call (docs/media.md, "Turning it down
//! instead of pausing"). PipeWire and PulseAudio both speak PulseAudio's
//! protocol; this goes through `pactl`. Windows' is in
//! `src/windows/volume.rs`. Blocking: call from `spawn_blocking`.

use std::collections::HashMap;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};

use serde::Deserialize;

/// A stream playing now.
#[derive(Debug, PartialEq, Eq)]
pub struct Stream {
    /// The sound server's number for it.
    pub id: String,
    /// Per channel; `tawam_core::media_control::FULL_VOLUME` is 100 %.
    pub volume: Vec<u32>,
}

#[derive(Deserialize)]
struct SinkInput {
    index: u32,
    corked: bool,
    mute: bool,
    channel_map: String,
    volume: HashMap<String, Channel>,
    #[serde(default)]
    properties: HashMap<String, serde_json::Value>,
}

#[derive(Deserialize)]
struct Channel {
    value: u32,
}

/// Whether volumes can be read and set here (`pactl` runs and reaches a
/// sound server). Only a yes is kept: the sound server may start after
/// `tawamd`.
pub fn available() -> bool {
    static YES: AtomicBool = AtomicBool::new(false);
    if YES.load(Ordering::Relaxed) {
        return true;
    }
    let yes = pactl(&["info"]).is_some();
    YES.store(yes, Ordering::Relaxed);
    yes
}

/// The streams playing now (not paused, not muted), Tawam's own left out.
pub fn playing() -> Result<Vec<Stream>, String> {
    let out = pactl(&["--format=json", "list", "sink-inputs"]).ok_or("pactl failed")?;
    Ok(parse(&out, std::process::id()))
}

/// `id`'s volume now; `None` once it's gone.
pub fn volume(id: &str) -> Option<Vec<u32>> {
    let out = pactl(&["--format=json", "list", "sink-inputs"])?;
    let inputs: Vec<SinkInput> = serde_json::from_str(&out).ok()?;
    inputs
        .iter()
        .find(|i| i.index.to_string() == id)
        .and_then(channels)
}

/// Sets `id`'s volume, one value per channel.
pub fn set(id: &str, volume: &[u32]) -> bool {
    let mut args = vec!["set-sink-input-volume".to_string(), id.to_string()];
    args.extend(volume.iter().map(u32::to_string));
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    pactl(&args).is_some()
}

fn pactl(args: &[&str]) -> Option<String> {
    let out = Command::new("pactl")
        .args(args)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

fn parse(json: &str, own_pid: u32) -> Vec<Stream> {
    let Ok(inputs) = serde_json::from_str::<Vec<SinkInput>>(json) else {
        return Vec::new();
    };
    let own_pid = own_pid.to_string();
    inputs
        .iter()
        .filter(|i| !i.corked && !i.mute)
        .filter(|i| {
            i.properties
                .get("application.process.id")
                .and_then(|v| v.as_str())
                != Some(own_pid.as_str())
        })
        .filter_map(|i| {
            Some(Stream {
                id: i.index.to_string(),
                volume: channels(i)?,
            })
        })
        .collect()
}

/// The volumes in the channel map's order, which is the order
/// `set-sink-input-volume` takes them in.
fn channels(input: &SinkInput) -> Option<Vec<u32>> {
    input
        .channel_map
        .split(',')
        .map(|name| input.volume.get(name).map(|c| c.value))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn playing_streams_in_channel_order() {
        let json = r#"[
            {"index":7,"corked":false,"mute":false,"channel_map":"front-left,front-right,lfe",
             "volume":{"lfe":{"value":3},"front-right":{"value":2},"front-left":{"value":1}},
             "properties":{"application.process.id":"10"}},
            {"index":8,"corked":true,"mute":false,"channel_map":"mono",
             "volume":{"mono":{"value":65536}},"properties":{}},
            {"index":9,"corked":false,"mute":true,"channel_map":"mono",
             "volume":{"mono":{"value":65536}},"properties":{}},
            {"index":10,"corked":false,"mute":false,"channel_map":"mono",
             "volume":{"mono":{"value":65536}},"properties":{"application.process.id":"42"}}
        ]"#;
        assert_eq!(
            parse(json, 42),
            vec![Stream {
                id: "7".into(),
                volume: vec![1, 2, 3]
            }]
        );
        assert!(parse("not json", 42).is_empty());
    }
}

//! A recording plays: real H.264 through [`Mp4Writer`], read back by ffprobe.
//! Skipped where ffmpeg isn't installed.

use std::fs::File;
use std::process::Command;

use tawam_core::mp4::{Config, Mp4Writer, nal_units};

const FPS: i64 = 30;
const FRAMES: i64 = 60;

/// Two seconds of a test picture as H.264 (Annex B), one frame an access unit.
fn encode(path: &std::path::Path) -> Option<Vec<u8>> {
    let done = Command::new("ffmpeg")
        .args(["-loglevel", "error", "-y", "-f", "lavfi", "-i"])
        .arg(format!("testsrc=size=320x640:rate={FPS}:duration=2"))
        .args([
            "-c:v", "libx264", "-bf", "0", "-g", "15", "-pix_fmt", "yuv420p", "-f", "h264",
        ])
        .arg(path)
        .status()
        .ok()?;
    done.success().then(|| std::fs::read(path).ok()).flatten()
}

#[test]
fn ffprobe_reads_a_recording() {
    let dir = tempfile::tempdir().unwrap();
    let raw = dir.path().join("in.h264");
    let Some(stream) = encode(&raw) else {
        eprintln!("skipped: no ffmpeg with libx264");
        return;
    };
    let mut config = Vec::new();
    let mut frames: Vec<Vec<u8>> = Vec::new();
    let mut frame: Vec<u8> = Vec::new();
    let mut key = Vec::new();
    for unit in nal_units(&stream) {
        let start = [&[0, 0, 0, 1][..], unit].concat();
        match unit[0] & 0x1f {
            7 | 8 => config.extend_from_slice(&start),
            1 | 5 => {
                // first_mb_in_slice is 0, so its first coded bit is 1: a new
                // picture.
                if unit[1] & 0x80 != 0 && !frame.is_empty() {
                    frames.push(std::mem::take(&mut frame));
                }
                if frame.is_empty() {
                    key.push(unit[0] & 0x1f == 5);
                }
                frame.extend_from_slice(&start);
            }
            _ => {}
        }
    }
    frames.push(frame);
    assert_eq!(frames.len() as i64, FRAMES);

    let out = dir.path().join("out.mp4");
    let mut writer = Mp4Writer::new(
        File::create(&out).unwrap(),
        Config::parse(&config, 320, 640).unwrap(),
    )
    .unwrap();
    for (i, data) in frames.iter().enumerate() {
        let pts = 7_000_000 + i as i64 * 1_000_000 / FPS;
        writer.add_frame(data, pts, key[i]).unwrap();
    }
    writer.finish().unwrap();

    let probe = Command::new("ffprobe")
        .args(["-v", "error", "-count_frames", "-select_streams", "v:0"])
        .args([
            "-show_entries",
            "stream=codec_name,width,height,nb_read_frames:format=duration",
            "-of",
            "default=noprint_wrappers=1",
        ])
        .arg(&out)
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&probe.stdout);
    assert!(
        probe.status.success() && probe.stderr.is_empty(),
        "ffprobe: {}",
        String::from_utf8_lossy(&probe.stderr)
    );
    for line in [
        "codec_name=h264",
        "width=320",
        "height=640",
        "nb_read_frames=60",
    ] {
        assert!(text.contains(line), "no {line} in:\n{text}");
    }
    let duration: f64 = text
        .lines()
        .find_map(|l| l.strip_prefix("duration="))
        .and_then(|d| d.parse().ok())
        .unwrap_or(0.0);
    assert!((duration - 2.0).abs() < 0.1, "duration {duration}");
}

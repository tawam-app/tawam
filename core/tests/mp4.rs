//! A recording plays: real H.264 through [`Mp4Writer`], read back by ffprobe.
//! Skipped where ffmpeg isn't installed.

use std::fs::File;
use std::process::Command;

use tawam_core::media::SoundConfig;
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

/// Raw AAC frames (two seconds of a tone) and their config: what comes from
/// Android's encoder.
fn encode_sound(dir: &std::path::Path) -> Option<(SoundConfig, Vec<Vec<u8>>)> {
    let path = dir.join("in.aac");
    let done = Command::new("ffmpeg")
        .args(["-loglevel", "error", "-y", "-f", "lavfi", "-i"])
        .arg("sine=frequency=440:sample_rate=48000:duration=2")
        .args(["-ac", "2", "-c:a", "aac", "-b:a", "128k", "-f", "adts"])
        .arg(&path)
        .status()
        .ok()?;
    if !done.success() {
        return None;
    }
    let adts = std::fs::read(&path).ok()?;
    let config = SoundConfig::parse(&[0x11, 0x90])?;
    let mut frames = Vec::new();
    let mut at = 0;
    while at + 7 <= adts.len() {
        let header = &adts[at..at + 7];
        assert_eq!(header[0], 0xff);
        let len = ((header[3] & 3) as usize) << 11
            | (header[4] as usize) << 3
            | (header[5] as usize) >> 5;
        // What this side makes for the pipe is what ffmpeg made.
        assert_eq!(config.adts_header(len - 7).unwrap()[..3], header[..3]);
        frames.push(adts[at + 7..at + len].to_vec());
        at += len;
    }
    Some((config, frames))
}

#[test]
fn ffmpeg_hears_a_recordings_sound() {
    let dir = tempfile::tempdir().unwrap();
    let raw = dir.path().join("in.h264");
    let Some(stream) = encode(&raw) else {
        eprintln!("skipped: no ffmpeg with libx264");
        return;
    };
    let Some((sound, sound_frames)) = encode_sound(dir.path()) else {
        eprintln!("skipped: no ffmpeg with aac");
        return;
    };
    let mut config = Vec::new();
    let mut frames: Vec<(Vec<u8>, bool)> = Vec::new();
    for unit in nal_units(&stream) {
        let start = [&[0, 0, 0, 1][..], unit].concat();
        match unit[0] & 0x1f {
            7 | 8 => config.extend_from_slice(&start),
            kind @ (1 | 5) if unit[1] & 0x80 != 0 => frames.push((start, kind == 5)),
            1 | 5 => frames.last_mut().unwrap().0.extend_from_slice(&start),
            _ => {}
        }
    }
    let out = dir.path().join("out.mp4");
    let mut writer = Mp4Writer::new(
        File::create(&out).unwrap(),
        Config::parse(&config, 320, 640).unwrap(),
    )
    .unwrap();
    // As they arrive: both in time order, the sound starting a little after the
    // picture.
    const START: i64 = 7_000_000;
    const LATE: i64 = 250_000;
    let mut sound_at = sound_frames.iter().enumerate().peekable();
    for (i, (data, key)) in frames.iter().enumerate() {
        let pts = START + i as i64 * 1_000_000 / FPS;
        writer.add_frame(data, pts, *key).unwrap();
        while let Some((n, frame)) = sound_at.peek() {
            let sound_pts = START + LATE + *n as i64 * 1024 * 1_000_000 / 48_000;
            if sound_pts > pts {
                break;
            }
            writer.add_sound(&sound, frame, sound_pts).unwrap();
            sound_at.next();
        }
    }
    writer.finish().unwrap();

    let probe = Command::new("ffprobe")
        .args(["-v", "error", "-select_streams", "a:0"])
        .args([
            "-show_entries",
            "stream=codec_name,sample_rate,channels,start_time",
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
    for line in ["codec_name=aac", "sample_rate=48000", "channels=2"] {
        assert!(text.contains(line), "no {line} in:\n{text}");
    }
    let start: f64 = text
        .lines()
        .find_map(|l| l.strip_prefix("start_time="))
        .and_then(|d| d.parse().ok())
        .expect("a start time");
    assert!((start - 0.25).abs() < 0.03, "the sound starts at {start}");

    // Decoded end to end with no complaint, and it isn't silence.
    let heard = Command::new("ffmpeg")
        .args(["-v", "info", "-nostats", "-i"])
        .arg(&out)
        .args(["-af", "volumedetect", "-f", "null", "-"])
        .output()
        .unwrap();
    assert!(heard.status.success());
    let log = String::from_utf8_lossy(&heard.stderr);
    let mean: f64 = log
        .lines()
        .find_map(|l| l.split("mean_volume: ").nth(1))
        .and_then(|v| v.trim_end_matches(" dB").parse().ok())
        .unwrap_or_else(|| panic!("no volume in:\n{log}"));
    assert!(mean > -40.0, "too quiet ({mean} dB):\n{log}");
}

#[test]
fn a_recording_cut_off_plays_after_recovery() {
    let dir = tempfile::tempdir().unwrap();
    let Some(stream) = encode(&dir.path().join("in.h264")) else {
        eprintln!("skipped: no ffmpeg with libx264");
        return;
    };
    let Some((sound, sound_frames)) = encode_sound(dir.path()) else {
        eprintln!("skipped: no ffmpeg with aac");
        return;
    };
    let mut config = Vec::new();
    let mut frames: Vec<(Vec<u8>, bool)> = Vec::new();
    for unit in nal_units(&stream) {
        let start = [&[0, 0, 0, 1][..], unit].concat();
        match unit[0] & 0x1f {
            7 | 8 => config.extend_from_slice(&start),
            kind @ (1 | 5) if unit[1] & 0x80 != 0 => frames.push((start, kind == 5)),
            1 | 5 => frames.last_mut().unwrap().0.extend_from_slice(&start),
            _ => {}
        }
    }
    let out = dir.path().join("out.mp4");
    let journal = dir.path().join("out.mp4.index");
    // Unbuffered, as if what was written had reached the disk when it died.
    let mut writer = Mp4Writer::with_journal(
        File::create(&out).unwrap(),
        Config::parse(&config, 320, 640).unwrap(),
        Box::new(File::create(&journal).unwrap()),
    )
    .unwrap();
    const START: i64 = 7_000_000;
    let mut sound_at = sound_frames.iter().enumerate().peekable();
    for (i, (data, key)) in frames.iter().enumerate() {
        let pts = START + i as i64 * 1_000_000 / FPS;
        writer.add_frame(data, pts, *key).unwrap();
        while let Some((n, frame)) = sound_at.peek() {
            let sound_pts = START + *n as i64 * 1024 * 1_000_000 / 48_000;
            if sound_pts > pts {
                break;
            }
            writer.add_sound(&sound, frame, sound_pts).unwrap();
            sound_at.next();
        }
    }
    // Dies: no index. The file's last bytes and half a journal record never
    // made it either.
    drop(writer);
    let len = std::fs::metadata(&out).unwrap().len();
    File::options()
        .write(true)
        .open(&out)
        .unwrap()
        .set_len(len - 3000)
        .unwrap();
    let journal_len = std::fs::metadata(&journal).unwrap().len();
    File::options()
        .write(true)
        .open(&journal)
        .unwrap()
        .set_len(journal_len - 5)
        .unwrap();
    let unplayable = Command::new("ffprobe").arg(&out).output().unwrap();
    assert!(!unplayable.status.success(), "it played before recovery");

    let kept = tawam_core::mp4::recover(
        File::options().read(true).write(true).open(&out).unwrap(),
        File::open(&journal).unwrap(),
    )
    .unwrap();
    assert!((50..60).contains(&kept), "{kept} frames kept");

    let probe = Command::new("ffprobe")
        .args(["-v", "error", "-count_frames"])
        .args([
            "-show_entries",
            "stream=codec_name,nb_read_frames",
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
    assert!(text.contains("codec_name=h264"), "{text}");
    assert!(text.contains("codec_name=aac"), "{text}");
    assert!(text.contains(&format!("nb_read_frames={kept}")), "{text}");
    // Decodes to the end with no complaint.
    let decoded = Command::new("ffmpeg")
        .args(["-v", "error", "-i"])
        .arg(&out)
        .args(["-f", "null", "-"])
        .output()
        .unwrap();
    assert!(
        decoded.status.success() && decoded.stderr.is_empty(),
        "{}",
        String::from_utf8_lossy(&decoded.stderr)
    );
}

//! Try the background clipboard on this desktop (see docs/clipboard.md).
//!
//! `cargo run -p tawam-desktop --example clipboard -- watch`        print each copy
//! `cargo run -p tawam-desktop --example clipboard -- set <text>`   copy, serve until replaced
//! `cargo run -p tawam-desktop --example clipboard -- set-image <file.png>`   same, with an image
//! `cargo run -p tawam-desktop --example clipboard -- echo-test`    set, and check it isn't reported back

use std::time::Duration;

use tawam_core::clipboard::{Clip, Image};
use tawam_desktop::clipboard::Clipboard;

fn show(clip: &Clip) -> String {
    match clip {
        Clip::Text(text) => {
            let preview: String = text.chars().take(40).collect();
            format!("{} chars: {preview:?}", text.chars().count())
        }
        Clip::Image(image) => format!("{} image, {} bytes", image.mime, image.bytes.len()),
    }
}

fn mime_of(path: &str) -> &'static str {
    match path
        .rsplit('.')
        .next()
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("webp") => "image/webp",
        Some("gif") => "image/gif",
        _ => "image/png",
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (tx, rx) = std::sync::mpsc::channel::<Clip>();
    let clipboard = match Clipboard::watch(move |text| drop(tx.send(text))) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("can't use the clipboard: {e}");
            std::process::exit(1);
        }
    };
    eprintln!("clipboard through {}", clipboard.kind());
    match args.first().map(String::as_str) {
        Some("watch") => {
            println!("watching; copy something in any app (ctrl-c to stop)");
            for clip in rx {
                println!("copied: {}", show(&clip));
            }
        }
        Some(command @ ("set" | "set-image")) => {
            let clip = if command == "set" {
                Clip::Text(args[1..].join(" "))
            } else {
                let path = args.get(1).map(String::as_str).unwrap_or_default();
                match std::fs::read(path) {
                    Ok(bytes) => Clip::Image(Image {
                        mime: mime_of(path).into(),
                        bytes: bytes.into(),
                    }),
                    Err(e) => {
                        eprintln!("can't read {path:?}: {e}");
                        std::process::exit(1);
                    }
                }
            };
            clipboard.set(clip);
            println!("on the clipboard; paste it anywhere (ctrl-c to stop serving)");
            for clip in rx {
                println!("replaced by: {}", show(&clip));
            }
        }
        Some("echo-test") => {
            std::thread::sleep(Duration::from_millis(300));
            clipboard.set(Clip::Text(format!(
                "tawam echo test {}",
                std::process::id()
            )));
            match rx.recv_timeout(Duration::from_secs(2)) {
                Ok(clip) => {
                    println!("FAIL: our own copy came back: {}", show(&clip));
                    std::process::exit(1);
                }
                Err(_) => println!("ok: our own copy wasn't reported"),
            }
        }
        _ => eprintln!("usage: clipboard watch | set <text> | set-image <file> | echo-test"),
    }
}

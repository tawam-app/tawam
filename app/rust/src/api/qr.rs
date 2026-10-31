//! QR codes for pairing: the desktop draws its invite link, the phone reads
//! it from camera frames. Both in Rust, so no scanner library (or Google's
//! ML Kit) is needed: nothing leaves the LAN.

use flutter_rust_bridge::frb;

/// A QR code's modules, row by row (`size` × `size`), true for dark. The
/// quiet zone around it is the drawer's job.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QrModules {
    pub size: u32,
    pub dark: Vec<bool>,
}

/// Encodes `text` (a pairing link) as a QR code, with medium error
/// correction: enough for a screen seen at an angle.
#[frb(sync)]
pub fn qr_modules(text: String) -> anyhow::Result<QrModules> {
    let code = qrcode::QrCode::with_error_correction_level(text, qrcode::EcLevel::M)?;
    Ok(QrModules {
        size: code.width() as u32,
        dark: code
            .to_colors()
            .into_iter()
            .map(|c| c == qrcode::Color::Dark)
            .collect(),
    })
}

/// Looks for a QR code in one camera frame's brightness plane (`width` ×
/// `height` bytes, rows `row_stride` bytes apart, as Android's YUV frames
/// give it) and returns the first one that decodes. Any rotation works.
pub fn decode_qr(width: u32, height: u32, row_stride: u32, luma: Vec<u8>) -> Option<String> {
    let (w, h, stride) = (width as usize, height as usize, row_stride as usize);
    if w == 0 || h == 0 || stride < w || luma.len() < stride * (h - 1) + w {
        return None;
    }
    let mut image = rqrr::PreparedImage::prepare_from_greyscale(w, h, |x, y| luma[y * stride + x]);
    image
        .detect_grids()
        .into_iter()
        .find_map(|grid| grid.decode().ok().map(|(_, text)| text))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What [`qr_modules`] draws, [`decode_qr`] reads back: rendered at 4
    /// pixels a module with a quiet zone and rows padded like a camera's.
    #[test]
    fn round_trip() {
        let link = "tawam://pair?v=1&h=192.168.1.20&p=47120&id=ab&s=c2VjcmV0&n=Desk";
        let qr = qr_modules(link.into()).unwrap();
        let (n, scale, quiet) = (qr.size as usize, 4, 4);
        let side = (n + 2 * quiet) * scale;
        let stride = side + 16;
        let mut luma = vec![255u8; stride * side];
        for y in 0..side {
            for x in 0..side {
                let (mx, my) = (x / scale, y / scale);
                let inside = (quiet..quiet + n).contains(&mx) && (quiet..quiet + n).contains(&my);
                if inside && qr.dark[(my - quiet) * n + (mx - quiet)] {
                    luma[y * stride + x] = 20;
                }
            }
        }
        let side = side as u32;
        assert_eq!(
            decode_qr(side, side, stride as u32, luma.clone()).as_deref(),
            Some(link)
        );
        assert_eq!(
            decode_qr(side, side, stride as u32, vec![128; luma.len()]),
            None
        );
        assert_eq!(
            decode_qr(side, side, stride as u32, vec![0; 10]),
            None,
            "short buffer"
        );
    }

    #[test]
    fn qr_modules_are_square_with_finder_corners() {
        let link = "tawam://pair?v=1&h=192.168.1.20,fd00::5&p=47120&id=00&s=secret&n=Workstation";
        let qr = qr_modules(link.into()).unwrap();
        let n = qr.size as usize;
        assert_eq!(qr.dark.len(), n * n);
        // Finder patterns: dark top-left and top-right corners, a light gap
        // inside them.
        assert!(qr.dark[0] && qr.dark[n - 1] && qr.dark[(n - 1) * n]);
        assert!(!qr.dark[n + 1]);
    }
}

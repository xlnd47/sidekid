//! The square that the app on a phone scans to get the pairing code.

use crate::settings::Pairing;
use anyhow::Result;
use slint::{Rgb8Pixel, SharedPixelBuffer};
use std::net::SocketAddr;

/// White around it, in blocks. Without it a camera does not recognise the square.
const EDGE: usize = 4;

/// What is in it. `at` is where the pc is now, which helps on a network where nobody can be found by name.
fn words(pairing: &Pairing, at: Option<SocketAddr>) -> String {
    let safe = |text: &str| -> String {
        let keep = |b: u8| b.is_ascii_alphanumeric() || b"-._~".contains(&b);
        text.bytes().map(|b| if keep(b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
    };
    let at = at.map(|a| format!("&at={}", safe(&a.to_string()))).unwrap_or_default();
    format!("sidekid:pair?code={}&name={}{at}", pairing.code, safe(&pairing.child))
}

/// One pixel per block; the window makes it bigger.
pub fn square(pairing: &Pairing, at: Option<SocketAddr>) -> Result<SharedPixelBuffer<Rgb8Pixel>> {
    let code = qrcode::QrCode::new(words(pairing, at))?;
    let (n, blocks) = (code.width(), code.to_colors());
    let side = n + 2 * EDGE;
    let mut picture = SharedPixelBuffer::<Rgb8Pixel>::new(side as u32, side as u32);
    for (i, pixel) in picture.make_mut_slice().iter_mut().enumerate() {
        let (x, y) = ((i % side).wrapping_sub(EDGE), (i / side).wrapping_sub(EDGE));
        let dark = x < n && y < n && blocks[y * n + x] == qrcode::Color::Dark;
        *pixel = if dark { Rgb8Pixel::new(0, 0, 0) } else { Rgb8Pixel::new(255, 255, 255) };
    }
    Ok(picture)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_with_strange_letters_stays_whole() {
        let p: Pairing = serde_json::from_str(r#"{"code":"TEST-TEST-TEST-TEST-TEST","child":"Zoë & Bo"}"#).unwrap();
        let at = Some("10.0.0.5:47821".parse().unwrap());
        assert_eq!(words(&p, at), "sidekid:pair?code=TEST-TEST-TEST-TEST-TEST&name=Zo%C3%AB%20%26%20Bo&at=10.0.0.5%3A47821");
        let s = square(&p, at).unwrap();
        // White all around, and the corner block of the code itself is dark.
        assert!(s.as_slice()[..s.width() as usize * EDGE].iter().all(|p| p.r == 255));
        assert_eq!(s.as_slice()[(s.width() as usize + 1) * EDGE].r, 0);
    }
}

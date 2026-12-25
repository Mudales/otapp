//! QR decoding from encoded images (photos, screenshots, camera frames) and QR drawing.

use image::{imageops, GrayImage};
use qrcode::{render::svg, EcLevel, QrCode};
use rxing::{helpers, BarcodeFormat, DecodeHints};
use std::collections::HashSet;

fn detect(img: &GrayImage) -> Vec<String> {
    let (w, h) = img.dimensions();
    let mut hints = DecodeHints {
        PossibleFormats: Some(HashSet::from([BarcodeFormat::QR_CODE])),
        // Dark-mode QR codes
        AlsoInverted: Some(true),
        ..Default::default()
    };
    let many = helpers::detect_multiple_in_luma_with_hints(img.as_raw().clone(), w, h, &mut hints);
    // The single-code search finds some difficult codes that the other one misses
    let one = helpers::detect_in_luma_with_hints(img.as_raw().clone(), w, h, Some(BarcodeFormat::QR_CODE), &mut hints);
    let mut texts: Vec<String> = vec![];
    for result in many.unwrap_or_default().into_iter().chain(one) {
        if !texts.iter().any(|t| t == result.getText()) {
            texts.push(result.getText().to_string());
        }
    }
    texts
}

pub fn decode(bytes: &[u8]) -> Result<Vec<String>, String> {
    let mut img = image::load_from_memory(bytes).map_err(|e| e.to_string())?.into_luma8();
    // Big photos are slow to search without improving detection
    if img.width().max(img.height()) > 1600 {
        img = image::DynamicImage::from(img).resize(1600, 1600, imageops::FilterType::Triangle).into_luma8();
    }
    Ok(detect(&img))
}

pub fn to_svg(text: &str) -> Result<String, String> {
    let code = QrCode::with_error_correction_level(text, EcLevel::M).map_err(|e| e.to_string())?;
    Ok(code.render::<svg::Color>().quiet_zone(true).build())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::accounts::{build_migration_uris, Account};
    use std::io::Cursor;

    fn png(text: &str, scale: u32, invert: bool) -> Vec<u8> {
        let code = QrCode::with_error_correction_level(text, EcLevel::M).unwrap();
        let mut img = code.render::<image::Luma<u8>>().module_dimensions(scale, scale).build();
        if invert {
            imageops::invert(&mut img);
        }
        let mut out = Cursor::new(vec![]);
        img.write_to(&mut out, image::ImageFormat::Png).unwrap();
        out.into_inner()
    }

    #[test]
    fn decodes_small_dense_and_inverted() {
        let uri = Account::new("Test", "JBSWY3DPEHPK3PXP").to_uri();
        assert_eq!(decode(&png(&uri, 8, false)).unwrap(), [uri.as_str()]);
        assert_eq!(decode(&png(&uri, 8, true)).unwrap(), [uri.as_str()]);
        // The densest code Google Authenticator makes: 10 accounts with long names
        let full: Vec<_> = (0..10)
            .map(|i| Account::new(format!("Some Service:someone{i}@example.com"), "KRSXG5CTMVRXEZLUKN2XAZLSKNSWG4TF"))
            .collect();
        let uri = build_migration_uris(&full).remove(0);
        assert_eq!(decode(&png(&uri, 4, false)).unwrap(), [uri.as_str()]);
    }

    /// A frame from the Android camera, tilted.
    #[test]
    fn decodes_camera_frame() {
        let texts = decode(include_bytes!("../tests/fixtures/camera.jpg")).unwrap();
        assert_eq!(texts, ["otpauth://totp/Camera:test?secret=JBSWY3DPEHPK3PXP&issuer=Camera"]);
    }

    #[test]
    fn finds_every_code_in_one_image() {
        let mut sheet = GrayImage::from_pixel(1000, 500, image::Luma([255]));
        for (i, text) in ["otpauth://totp/a?secret=MFRGG", "otpauth://totp/b?secret=MFRGG"].iter().enumerate() {
            let code = image::load_from_memory(&png(text, 8, false)).unwrap().into_luma8();
            imageops::replace(&mut sheet, &code, 40 + 500 * i as i64, 60);
        }
        let mut out = Cursor::new(vec![]);
        sheet.write_to(&mut out, image::ImageFormat::Png).unwrap();
        assert_eq!(decode(&out.into_inner()).unwrap().len(), 2);
    }

    #[test]
    fn junk_is_an_error_and_blank_is_empty() {
        assert!(decode(b"nope").is_err());
        let mut out = Cursor::new(vec![]);
        GrayImage::from_pixel(50, 50, image::Luma([255])).write_to(&mut out, image::ImageFormat::Png).unwrap();
        assert!(decode(&out.into_inner()).unwrap().is_empty());
    }
}

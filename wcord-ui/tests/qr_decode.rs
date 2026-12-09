//! Proves the QR geometry used by the login screen is actually decodable by
//! a real QR reader (rqrr), including the 4-module quiet zone.

use wcord_ui::widgets::qr_layout;

fn render_and_decode(url: &str, area: f32) -> String {
    let code = qrcode::QrCode::new(url.as_bytes()).unwrap();
    let width = code.width();
    let colors = code.to_colors();
    let layout = qr_layout(width, 0.0, 0.0, area, area);
    let dim = area as u32;
    let mut image = image::GrayImage::from_pixel(dim, dim, image::Luma([255]));
    let module = layout.module as u32;
    for row in 0..width {
        for col in 0..width {
            if colors[row * width + col] == qrcode::types::Color::Dark {
                let x0 = (layout.origin_x + col as f32 * layout.module).round() as u32;
                let y0 = (layout.origin_y + row as f32 * layout.module).round() as u32;
                for y in y0..y0 + module {
                    for x in x0..x0 + module {
                        if x < dim && y < dim {
                            image.put_pixel(x, y, image::Luma([0]));
                        }
                    }
                }
            }
        }
    }
    let mut prepared = rqrr::PreparedImage::prepare(image);
    let grids = prepared.detect_grids();
    assert_eq!(grids.len(), 1, "no QR grid detected for {url}");
    let (_meta, content) = grids[0].decode().expect("QR did not decode");
    content
}

#[test]
fn short_url_decodes() {
    let url = "https://discord.com/ra/mock-fingerprint";
    assert_eq!(render_and_decode(url, 240.0), url);
}

#[test]
fn realistic_fingerprint_decodes() {
    let url = "https://discord.com/ra/a1b2c3d4e5f6a7b8c9d0e1f2a3b4c5d6e7f8a9b0";
    assert_eq!(render_and_decode(url, 240.0), url);
}

#[test]
fn minimum_area_still_decodes() {
    let url = "https://discord.com/ra/a1b2c3d4e5f6a7b8c9d0e1f2a3b4c5d6e7f8a9b0";
    assert_eq!(render_and_decode(url, 220.0), url);
}

//! The pairing dialog: a QR code the phone's camera opens in kDesk.

use adw::prelude::*;
use gtk::{gdk, glib};
use qrcode::{Color, QrCode};

/// Pixels per module, and the white margin (in modules) scanners need.
const SCALE: usize = 8;
const QUIET: usize = 4;

/// `text` as an RGB image: (side in pixels, bytes).
fn render(text: &str) -> Option<(usize, Vec<u8>)> {
    let code = QrCode::new(text.as_bytes()).ok()?;
    let modules = code.width();
    let colors = code.to_colors();
    let side = (modules + 2 * QUIET) * SCALE;
    let mut rgb = vec![255u8; side * side * 3];
    for y in 0..side {
        for x in 0..side {
            let (mx, my) = (x / SCALE, y / SCALE);
            let inside =
                (QUIET..QUIET + modules).contains(&mx) && (QUIET..QUIET + modules).contains(&my);
            if inside && colors[(my - QUIET) * modules + mx - QUIET] == Color::Dark {
                rgb[(y * side + x) * 3..][..3].fill(0);
            }
        }
    }
    Some((side, rgb))
}

/// Show the code for `uri`. `unpair` runs if the user forgets all phones.
pub fn show(parent: &impl IsA<gtk::Widget>, uri: &str, port: u16, unpair: impl Fn() + 'static) {
    let body = format!(
        "Scan with your phone's camera and open it in kDesk. Both must be on \
         the same network, and a firewall must allow TCP port {port}.\n\n\
         Keep this code private: it lets a device connect to this PC."
    );
    let dialog = adw::AlertDialog::new(Some("Pair your phone"), Some(&body));
    if let Some((side, rgb)) = render(uri) {
        let texture = gdk::MemoryTexture::new(
            side as i32,
            side as i32,
            gdk::MemoryFormat::R8g8b8,
            &glib::Bytes::from_owned(rgb),
            side * 3,
        );
        let picture = gtk::Picture::for_paintable(&texture);
        picture.set_size_request(280, 280);
        picture.set_halign(gtk::Align::Center);
        dialog.set_extra_child(Some(&picture));
    }
    dialog.add_responses(&[
        ("unpair", "Unpair All"),
        ("copy", "Copy Link"),
        ("done", "Done"),
    ]);
    dialog.set_response_appearance("unpair", adw::ResponseAppearance::Destructive);
    dialog.set_default_response(Some("done"));
    dialog.set_close_response("done");
    let uri = uri.to_string();
    let clipboard = parent.as_ref().clipboard();
    dialog.connect_response(None, move |_, response| match response {
        "unpair" => unpair(),
        "copy" => clipboard.set_text(&uri),
        _ => {}
    });
    dialog.present(Some(parent));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_a_square_with_a_white_border() {
        let (side, rgb) = render("kdesk://pair?h=192.168.1.2&p=7421").unwrap();
        assert_eq!(rgb.len(), side * side * 3);
        assert!(rgb[..side * 3 * QUIET * SCALE].iter().all(|&b| b == 255));
        assert!(rgb.contains(&0));
    }
}

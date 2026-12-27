//! Avatars in the colors Meron gives them, where libadwaita picks others for
//! the same names, a gray among them.

use adw::prelude::*;

/// How many colors there are (see `.tint-0` and on in style.rs).
const TINTS: u64 = 8;

/// The color of a name, by the same hash as Meron's `avatarColor`.
fn tint(name: &str) -> u64 {
    // As JavaScript counts: only the shift wraps around at 32 bits.
    let hash = name.encode_utf16().fold(0i64, |hash, unit| {
        i64::from(unit) + i64::from((hash as i32) << 5) - hash
    });
    hash.unsigned_abs() % TINTS
}

/// An avatar whose color follows its text.
pub fn new(size: i32, text: Option<&str>, show_initials: bool) -> adw::Avatar {
    let avatar = adw::Avatar::new(size, text, show_initials);
    let color = |avatar: &adw::Avatar| {
        let now = tint(&avatar.text().unwrap_or_default());
        for one in 0..TINTS {
            let class = format!("tint-{one}");
            if one == now {
                avatar.add_css_class(&class);
            } else {
                avatar.remove_css_class(&class);
            }
        }
    };
    color(&avatar);
    avatar.connect_text_notify(color);
    avatar
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_have_the_colors_meron_gives_them() {
        // What Meron's avatarColor picks.
        for (name, color) in EXPECTED {
            assert_eq!(tint(name), color, "{name}");
        }
    }

    const EXPECTED: [(&str, u64); 5] = [
        ("", 0),
        ("Ping Chen", 4),
        ("GitHub", 5),
        ("受信トレイ", 2),
        ("notifications@github.com with a rather long name", 2),
    ];
}

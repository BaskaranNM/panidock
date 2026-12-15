//! The window and task-bar icon: raw pixels drawn by `assets/icon/generate.py`.

use rust_glass::WindowIcon;

const SIZE: u32 = 128;
const RGBA: &[u8] = include_bytes!("../assets/icon/window-128.rgba");

pub fn window_icon() -> WindowIcon {
    WindowIcon { width: SIZE, height: SIZE, rgba: RGBA.to_vec() }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pixel(icon: &WindowIcon, x: u32, y: u32) -> [u8; 4] {
        let i = ((y * icon.width + x) * 4) as usize;
        icon.rgba[i..i + 4].try_into().unwrap()
    }

    #[test]
    fn the_icon_is_a_128_square_of_rgba_with_transparent_corners_and_an_opaque_centre() {
        let icon = window_icon();
        assert_eq!((icon.width, icon.height), (128, 128));
        assert_eq!(icon.rgba.len(), 128 * 128 * 4);
        assert_eq!(pixel(&icon, 0, 0)[3], 0, "the corner is outside the rounded square");
        assert_eq!(pixel(&icon, 127, 127)[3], 0);
        assert_eq!(pixel(&icon, 64, 64)[3], 255, "the centre is the letter");
    }
}

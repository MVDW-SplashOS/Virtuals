//! Keys: from the numbers of Linux to those of QEMU ("qnum", what a PC
//! keyboard sends). Made from data/keymaps.csv of
//! https://gitlab.com/keycodemap/keycodemapdb (GPL-2.0-or-later or BSD).

/// The place in the list is the number of Linux; 0 is no key.
const QNUM: [u8; 240] = [
    0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19,
    20, 21, 22, 23, 24, 25, 26, 27, 28, 29, 30, 31, 32, 33, 34, 35, 36, 37, 38, 39,
    40, 41, 42, 43, 44, 45, 46, 47, 48, 49, 50, 51, 52, 53, 54, 55, 56, 57, 58, 59,
    60, 61, 62, 63, 64, 65, 66, 67, 68, 69, 70, 71, 72, 73, 74, 75, 76, 77, 78, 79,
    80, 81, 82, 83, 84, 118, 86, 87, 88, 115, 120, 119, 121, 112, 123, 92, 156, 157, 181, 84,
    184, 91, 199, 200, 201, 203, 205, 207, 208, 209, 210, 211, 239, 160, 174, 176, 222, 89, 206, 198,
    139, 126, 114, 113, 125, 219, 220, 221, 232, 133, 134, 135, 140, 248, 100, 101, 193, 188, 245, 158,
    161, 102, 223, 227, 103, 104, 105, 147, 159, 151, 130, 106, 146, 107, 166, 236, 230, 235, 234, 233,
    163, 108, 253, 153, 162, 144, 164, 177, 152, 99, 0, 129, 178, 231, 0, 0, 136, 117, 143, 246,
    251, 137, 138, 93, 94, 95, 85, 131, 247, 132, 90, 116, 249, 109, 111, 149, 150, 154, 155, 167,
    168, 169, 171, 172, 173, 165, 175, 179, 180, 182, 185, 186, 187, 189, 190, 191, 192, 229, 194, 195,
    196, 197, 148, 202, 204, 212, 237, 214, 215, 216, 217, 218, 228, 142, 213, 240, 241, 242, 243, 244,
];

/// `code` as GTK has it, which is that of Linux plus 8.
pub fn qnum(code: u32) -> Option<u32> {
    QNUM.get(code.checked_sub(8)? as usize).filter(|q| **q != 0).map(|q| *q as u32)
}

pub const CTRL: u32 = 29;
pub const ALT: u32 = 56;
pub const DELETE: u32 = 211;
pub const SUPER: u32 = 219;
pub const PRINT: u32 = 84;
/// The X11 name of these keys, for servers that only know those.
pub fn symbol(q: u32) -> gtk::gdk::Key {
    use gtk::gdk::Key;
    match q {
        CTRL => Key::Control_L,
        ALT => Key::Alt_L,
        DELETE => Key::Delete,
        SUPER => Key::Super_L,
        PRINT => Key::Print,
        14 => Key::BackSpace,
        _ => F.iter().position(|f| *f == q).map_or(Key::VoidSymbol, |i| [Key::F1, Key::F2, Key::F3, Key::F4, Key::F5, Key::F6, Key::F7, Key::F8, Key::F9, Key::F10, Key::F11, Key::F12][i]),
    }
}

/// F1 to F12
pub const F: [u32; 12] = [59, 60, 61, 62, 63, 64, 65, 66, 67, 68, 87, 88];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known() {
        // Escape, A, right Ctrl, arrow up, Delete, left Super
        for (linux, q) in [(1, 1), (30, 30), (97, 157), (103, 200), (111, 211), (125, 219), (88, 88)] {
            assert_eq!(qnum(linux + 8), Some(q));
        }
        assert_eq!((qnum(3), qnum(8), qnum(900)), (None, None, None));
    }
}

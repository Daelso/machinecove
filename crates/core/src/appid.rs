//! The number that names a shortcut, its artwork and its Proton prefix.

/// Steam's own formula: CRC-32 of the quoted .exe path followed by the title, with the top bit set.
///
/// Use this once per game and store the result. The Proton prefix, and any saves in it, is filed
/// under this number, so calculating it again after a rename would lose them.
pub fn calculate(quoted_exe: &str, title: &str) -> u32 {
    let mut hash = crc32fast::Hasher::new();
    hash.update(quoted_exe.as_bytes());
    hash.update(title.as_bytes());
    hash.finalize() | 0x8000_0000
}

/// Like [`calculate`], but steps past numbers that another shortcut already uses.
pub fn allocate(quoted_exe: &str, title: &str, taken: impl Fn(u32) -> bool) -> u32 {
    let mut id = calculate(quoted_exe, title);
    while taken(id) {
        id = id.wrapping_add(1) | 0x8000_0000;
    }
    id
}

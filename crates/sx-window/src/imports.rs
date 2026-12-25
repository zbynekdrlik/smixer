//! The functions a loaded module takes from a library of Windows: the places in
//! its import table where it keeps their addresses. Only the ordinary table is
//! read. A module that hides its imports has nothing here and is left alone.
#![cfg_attr(not(windows), allow(dead_code))]

/// More entries than any real table has: a broken one ends here.
const MOST: usize = 1 << 16;

/// The offsets in the module of the addresses of `names` out of `library`, each
/// with the place of its name in the list. `read` fills a buffer from an offset
/// in the module, or says false.
pub(crate) fn of(
    read: impl Fn(usize, &mut [u8]) -> bool,
    library: &str,
    names: &[&str],
) -> Vec<(usize, usize)> {
    Module(read).imports(library, names).unwrap_or_default()
}

struct Module<R>(R);

impl<R: Fn(usize, &mut [u8]) -> bool> Module<R> {
    /// The parts are those of a 64-bit module, as Microsoft's "PE Format" has
    /// them.
    fn imports(&self, library: &str, names: &[&str]) -> Option<Vec<(usize, usize)>> {
        const DIRECTORIES: usize = 24 + 112;
        const DESCRIPTOR: usize = 20;
        const SLOT: usize = 8;

        let header = self.number(0x3c)?;
        if self.bytes(header)? != *b"PE\0\0" || self.bytes(header + 24)? != [0x0b, 0x02] {
            return None;
        }
        let table = self.number(header + DIRECTORIES + 8)?;
        let mut found = Vec::new();
        for descriptor in (table..).step_by(DESCRIPTOR).take(MOST) {
            let (named, name, slots) = (
                self.number(descriptor)?,
                self.number(descriptor + 12)?,
                self.number(descriptor + 16)?,
            );
            if table == 0 || name == 0 {
                break;
            }
            // Without the names nothing tells what an address is.
            if named == 0 || !self.says(name, library) {
                continue;
            }
            for entry in (0..MOST).map(|entry| entry * SLOT) {
                let import = u64::from_le_bytes(self.bytes(named + entry)?);
                if import == 0 {
                    break;
                }
                // The upper half is empty, or it is a number and no name.
                let Ok(import) = u32::try_from(import) else {
                    continue;
                };
                // Two bytes before the name are a hint for the loader.
                let is_it = |name: &&str| self.says(import as usize + 2, name);
                if let Some(which) = names.iter().position(is_it) {
                    found.push((which, slots + entry));
                }
            }
        }
        Some(found)
    }

    fn bytes<const N: usize>(&self, offset: usize) -> Option<[u8; N]> {
        let mut bytes = [0; N];
        (self.0)(offset, &mut bytes).then_some(bytes)
    }

    fn number(&self, offset: usize) -> Option<usize> {
        self.bytes(offset)
            .map(|bytes| u32::from_le_bytes(bytes) as usize)
    }

    /// Whether the text there is `text`; Windows does not mind capitals.
    fn says(&self, offset: usize, text: &str) -> bool {
        let mut there = vec![0; text.len() + 1];
        (self.0)(offset, &mut there)
            && there.split_last().is_some_and(|(end, there)| {
                *end == 0 && there.eq_ignore_ascii_case(text.as_bytes())
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NAMES: [&str; 2] = ["GetMessagePos", "GetCursorPos"];

    /// A module that is nothing but its headers and its import table.
    struct Image(Vec<u8>);

    impl Image {
        fn new() -> Self {
            let mut image = Self(vec![0; 0x1000]);
            image.put(0x3c, &0x80_u32.to_le_bytes());
            image.put(0x80, b"PE\0\0");
            image.put(0x80 + 24, &[0x0b, 0x02]);
            image.put(0x80 + 24 + 112 + 8, &0x200_u32.to_le_bytes());
            image
        }

        fn put(&mut self, offset: usize, bytes: &[u8]) {
            self.0[offset..offset + bytes.len()].copy_from_slice(bytes);
        }

        /// The `nth` library: its imports from `at` on, its slots 0x100 behind.
        fn library(&mut self, nth: usize, at: usize, name: &str, imports: &[&str]) {
            let descriptor = 0x200 + nth * 20;
            let number = |value: usize| u32::try_from(value).unwrap().to_le_bytes();
            self.put(descriptor, &number(at));
            self.put(descriptor + 12, &number(at + 0x200));
            self.put(descriptor + 16, &number(at + 0x100));
            self.put(at + 0x200, name.as_bytes());
            for (index, import) in imports.iter().enumerate() {
                let text = at + 0x240 + index * 0x20;
                self.put(at + index * 8, &(text as u64).to_le_bytes());
                self.put(text + 2, import.as_bytes());
            }
        }

        fn imports(&self) -> Vec<(usize, usize)> {
            let read = |offset: usize, to: &mut [u8]| {
                let Some(from) = self.0.get(offset..offset + to.len()) else {
                    return false;
                };
                to.copy_from_slice(from);
                true
            };
            of(read, "user32.dll", &NAMES)
        }
    }

    #[test]
    fn the_slots_are_found_by_library_and_name() {
        let mut image = Image::new();
        image.library(0, 0x400, "KERNEL32.dll", &["GetCursorPos"]);
        let imports = [
            "GetCursorPosX",
            "GetCursorPos",
            "SetCursor",
            "GetMessagePos",
        ];
        image.library(1, 0x800, "USER32.dll", &imports);
        assert_eq!(image.imports(), [(1, 0x908), (0, 0x918)]);
    }

    #[test]
    fn an_import_by_number_is_passed_over() {
        let mut image = Image::new();
        image.library(0, 0x400, "USER32.dll", &["", "GetCursorPos"]);
        image.put(0x400, &(1_u64 << 63 | 0x640).to_le_bytes());
        image.put(0x642, b"GetMessagePos");
        assert_eq!(image.imports(), [(1, 0x508)]);
    }

    #[test]
    fn a_table_without_names_says_nothing() {
        let mut image = Image::new();
        image.library(0, 0x400, "USER32.dll", &["GetCursorPos"]);
        image.library(1, 0x800, "USER32.dll", &["GetMessagePos"]);
        image.put(0x200, &[0; 4]);
        assert_eq!(image.imports(), [(0, 0x900)]);
    }

    #[test]
    fn what_is_no_such_module_has_no_imports() {
        let mut whole = Image::new();
        whole.library(0, 0x400, "USER32.dll", &["GetCursorPos"]);
        assert_eq!(whole.imports().len(), 1);
        for (offset, byte) in [(0x80, b'X'), (0x80 + 24, 0x0a), (0x80 + 25, 0x01)] {
            let mut image = Image(whole.0.clone());
            image.put(offset, &[byte]);
            assert_eq!(image.imports(), [], "{offset:#x}");
        }
        // No import table at all; the offset 0 then reads as one.
        let mut image = Image(whole.0.clone());
        image.put(0x80 + 24 + 112 + 8, &[0; 4]);
        image.put(12, &whole.0[0x20c..0x210]);
        image.put(0, &whole.0[0x200..0x204]);
        image.put(16, &whole.0[0x210..0x214]);
        assert_eq!(image.imports(), []);
        assert_eq!(Image(vec![]).imports(), []);
    }

    #[test]
    fn a_table_that_leaves_the_module_is_no_table() {
        let mut image = Image::new();
        image.library(0, 0x400, "USER32.dll", &["GetCursorPos"]);
        image.put(0x200, &0xff8_u32.to_le_bytes());
        image.put(0xff8, &0x640_u64.to_le_bytes());
        assert_eq!(image.imports(), []);
    }
}

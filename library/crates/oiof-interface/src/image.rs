/// Bytes of the header that is written here. Others can have more.
pub const HEADER: usize = 32;

/// What comes before the pixels of an image.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Header {
    /// Where the pixels start.
    pub header: u32,
    pub frame: u32,
    pub width: u32,
    pub height: u32,
    pub scale: f32,
    /// The image against which the changes are given; 0, they are not.
    pub since: u32,
    pub top: u32,
    pub rows: u32,
}

impl Header {
    pub fn write(&self) -> [u8; HEADER] {
        let fields = [
            self.header.to_le_bytes(),
            self.frame.to_le_bytes(),
            self.width.to_le_bytes(),
            self.height.to_le_bytes(),
            self.scale.to_le_bytes(),
            self.since.to_le_bytes(),
            self.top.to_le_bytes(),
            self.rows.to_le_bytes(),
        ];
        let mut bytes = [0; HEADER];
        for (place, field) in bytes.as_chunks_mut::<4>().0.iter_mut().zip(fields) {
            *place = field;
        }
        bytes
    }

    /// The header of an image of `size` bytes in all; none if it does not
    /// hold together, and then nothing of it can be trusted.
    pub fn read(bytes: &[u8; HEADER], size: usize) -> Option<Self> {
        let field = |index: usize| [bytes[index], bytes[index + 1], bytes[index + 2], bytes[index + 3]];
        let number = |index| u32::from_le_bytes(field(index));
        let header = Self {
            header: number(0),
            frame: number(4),
            width: number(8),
            height: number(12),
            scale: f32::from_le_bytes(field(16)),
            since: number(20),
            top: number(24),
            rows: number(28),
        };
        let pixels = (header.width as usize).checked_mul(header.height as usize)?.checked_mul(4)?;
        let whole = (header.header as usize).checked_add(pixels)?;
        let is_valid = header.header as usize >= HEADER
            && header.frame > 0
            && pixels > 0
            && whole <= size
            && header.scale.is_finite()
            && header.scale > 0.0
            && header.top.checked_add(header.rows)? <= header.height;
        is_valid.then_some(header)
    }

    /// The first row to copy and how many, for who has the image `had`, of
    /// this size, received in the same delivery.
    pub fn changed_since(&self, had: Option<u32>) -> (u32, u32) {
        if self.since != 0 && had == Some(self.since) {
            (self.top, self.rows)
        } else {
            (0, self.height)
        }
    }

    /// Where a row starts.
    pub fn row(&self, row: u32) -> usize {
        self.header as usize + row as usize * self.width as usize * 4
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const IMAGE: Header = Header { header: 32, frame: 7, width: 3, height: 2, scale: 1.5, since: 6, top: 1, rows: 1 };

    #[test]
    fn it_reads_as_it_was_written() {
        assert_eq!(Header::read(&IMAGE.write(), 32 + 24), Some(IMAGE));
        assert_eq!(IMAGE.write()[4..8], [7, 0, 0, 0]);
    }

    #[test]
    fn one_that_does_not_hold_together_is_nothing() {
        assert_eq!(Header::read(&IMAGE.write(), 32 + 23), None);
        let wrong = [
            Header { header: 31, ..IMAGE },
            Header { frame: 0, ..IMAGE },
            Header { width: 0, ..IMAGE },
            Header { width: u32::MAX, height: u32::MAX, ..IMAGE },
            Header { scale: f32::NAN, ..IMAGE },
            Header { top: 2, ..IMAGE },
            Header { top: u32::MAX, ..IMAGE },
        ];
        for header in wrong {
            assert_eq!(Header::read(&header.write(), 1 << 20), None, "{header:?}");
        }
    }

    #[test]
    fn only_who_has_the_one_before_copies_what_changed() {
        assert_eq!(IMAGE.changed_since(Some(6)), (1, 1));
        assert_eq!(IMAGE.changed_since(Some(5)), (0, 2));
        assert_eq!(IMAGE.changed_since(None), (0, 2));
        assert_eq!(Header { since: 0, ..IMAGE }.changed_since(Some(0)), (0, 2));
    }
}

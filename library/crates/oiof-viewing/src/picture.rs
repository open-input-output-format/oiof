use oiof_interface::{Header, HEADER};
use oiof_opcp::{Data, Mapping, Mappings};
use std::sync::Arc;

/// The last image that a program gave, in pixels `0x..RRGGBB`.
#[derive(Debug, Default)]
pub struct Picture {
    /// Its number; 0, there is none yet.
    pub frame: u32,
    pub width: u32,
    pub height: u32,
    /// Pixels per logical pixel.
    pub scale: f32,
    pub pixels: Vec<u32>,
}

/// How the bytes are reached: in place, or reading a copy.
enum Source<'a> {
    Mapped(Arc<Mapping>),
    Read(&'a Data),
}

impl Source<'_> {
    fn read(&self, offset: usize, bytes: &mut [u8]) -> Option<()> {
        match self {
            Self::Mapped(mapping) => mapping.read_at(offset, bytes).then_some(()),
            Self::Read(data) => data.read_at(offset, bytes).ok(),
        }
    }
}

impl Picture {
    /// Takes an image; `had` is the one that came before in the same
    /// delivery. None if it is not an image.
    pub(crate) fn take(&mut self, data: &Data, mappings: &mut Mappings, had: Option<u32>) -> Option<()> {
        let (source, size) = match mappings.open(data).ok()? {
            Some(mapping) => {
                let size = mapping.size();
                (Source::Mapped(mapping), size)
            }
            None => (Source::Read(data), data.size().ok()?),
        };
        let mut start = [0; HEADER];
        source.read(0, &mut start)?;
        let header = Header::read(&start, size)?;
        let same = (self.width, self.height) == (header.width, header.height);
        let (top, rows) = header.changed_since(had.filter(|_| same));
        if !same {
            let count = header.width as usize * header.height as usize;
            self.pixels.clear();
            self.pixels.try_reserve_exact(count).ok()?;
            self.pixels.resize(count, 0);
            (self.width, self.height) = (header.width, header.height);
        }
        let from = top as usize * header.width as usize;
        let changed = &mut self.pixels[from..from + rows as usize * header.width as usize];
        // SAFETY: the pixels are plain numbers, seen as their bytes: on a
        // little-endian machine, blue, green, red and one that is not used.
        let bytes = unsafe { std::slice::from_raw_parts_mut(changed.as_mut_ptr().cast::<u8>(), changed.len() * 4) };
        source.read(header.row(top), bytes)?;
        (self.frame, self.scale) = (header.frame, header.scale);
        Some(())
    }

    /// How many times larger it is shown on `width` × `height`, whole and
    /// with its proportions, and where it starts.
    fn fitted(&self, width: u32, height: u32) -> (f64, f64, f64) {
        let (own_width, own_height) = (f64::from(self.width.max(1)), f64::from(self.height.max(1)));
        let (width, height) = (f64::from(width), f64::from(height));
        let larger = (width / own_width).min(height / own_height);
        (larger, ((width - own_width * larger) / 2.0).floor(), ((height - own_height * larger) / 2.0).floor())
    }

    /// Paints it on `pixels`, of `width` × `height`: as it is if it has that
    /// size, and otherwise scaled whole, without distorting it.
    pub fn paint(&self, pixels: &mut [u32], width: u32, height: u32) {
        if (self.width, self.height) == (width, height) && self.pixels.len() == pixels.len() {
            return pixels.copy_from_slice(&self.pixels);
        }
        pixels.fill(0);
        if self.pixels.is_empty() || width == 0 {
            return;
        }
        let (larger, left, top) = self.fitted(width, height);
        let own = |place: usize, start: f64, most: u32| {
            let own = (place as f64 + 0.5 - start) / larger;
            (own >= 0.0 && own < f64::from(most)).then_some(own as usize)
        };
        let columns: Vec<Option<usize>> = (0..width as usize).map(|column| own(column, left, self.width)).collect();
        for (row, line) in pixels.chunks_exact_mut(width as usize).enumerate().take(height as usize) {
            let Some(row) = own(row, top, self.height) else { continue };
            let from = &self.pixels[row * self.width as usize..][..self.width as usize];
            for (pixel, column) in line.iter_mut().zip(&columns) {
                if let Some(column) = column {
                    *pixel = from[*column];
                }
            }
        }
    }

    /// Where the place `x`, `y` of the image is when it is painted on `width`
    /// × `height`, and how many times larger the image is there.
    pub fn shown_at(&self, x: f64, y: f64, width: u32, height: u32) -> (f64, f64, f64) {
        let (larger, left, top) = self.fitted(width, height);
        (x * larger + left, y * larger + top, larger)
    }

    /// The place of the image that is at `x`, `y` where it is painted on
    /// `width` × `height`.
    pub fn place(&self, x: f64, y: f64, width: u32, height: u32) -> (f64, f64) {
        let (larger, left, top) = self.fitted(width, height);
        if larger > 0.0 {
            ((x - left) / larger, (y - top) / larger)
        } else {
            (x, y)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn image(frame: u32, since: u32, (top, rows): (u32, u32), pixels: [u32; 6]) -> Data {
        let header = Header { header: 32, frame, width: 2, height: 3, scale: 1.0, since, top, rows };
        let mut bytes = header.write().to_vec();
        bytes.extend(pixels.iter().flat_map(|pixel| pixel.to_le_bytes()));
        bytes.into()
    }

    #[test]
    fn what_changed_is_enough_for_who_has_the_one_before() {
        let (mut picture, mut mappings) = (Picture::default(), Mappings::default());
        picture.take(&image(1, 0, (0, 0), [1; 6]), &mut mappings, None).unwrap();
        assert_eq!(picture.pixels, [1; 6]);
        // The other rows say something else to see that they are not read.
        picture.take(&image(2, 1, (1, 1), [2; 6]), &mut mappings, Some(1)).unwrap();
        assert_eq!(picture.pixels, [1, 1, 2, 2, 1, 1]);
        picture.take(&image(4, 3, (1, 1), [4; 6]), &mut mappings, Some(2)).unwrap();
        assert_eq!((picture.frame, picture.pixels), (4, vec![4; 6]));
    }

    #[test]
    fn what_is_not_an_image_is_not_taken() {
        let (mut picture, mut mappings) = (Picture::default(), Mappings::default());
        assert_eq!(picture.take(&Data::from("no"), &mut mappings, None), None);
        assert_eq!(picture.take(&Data::from(vec![255; 100]), &mut mappings, None), None);
        assert_eq!(picture.frame, 0);
    }

    #[test]
    fn it_is_shown_whole_in_any_size() {
        let picture = Picture { frame: 1, width: 1, height: 1, scale: 1.0, pixels: vec![7] };
        let mut pixels = [9; 8];
        picture.paint(&mut pixels, 4, 2);
        assert_eq!(pixels, [0, 7, 7, 0, 0, 7, 7, 0]);
        assert_eq!(picture.place(2.0, 1.0, 4, 2), (0.5, 0.5));
    }
}

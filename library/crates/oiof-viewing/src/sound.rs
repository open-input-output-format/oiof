//! The sound of a program, from the thread that makes it to those that send
//! it. The one that makes it never waits: it takes no lock, asks for no
//! memory and calls nothing of the system but the clock.

use std::sync::atomic::{fence, AtomicU32, AtomicU64, AtomicUsize, Ordering};

/// How much is kept, in parts of a second. A reader that is later than this
/// misses the oldest.
const KEPT: u32 = 2;

/// The last samples that were made, for one writer and any number of
/// readers. A sample is the values of all the channels at one instant.
#[derive(Debug)]
pub(crate) struct SoundRing {
    values: Box<[AtomicU32]>,
    channels: usize,
    rate: u64,
    /// How many samples have been made, counting those that are being written.
    started: AtomicU64,
    /// How many can be read.
    written: AtomicU64,
    /// When sample 0 would have been, by the last ones.
    origin: AtomicU64,
    /// How many listen. Without any, nothing is kept.
    listeners: AtomicUsize,
}

/// Samples that follow one another.
#[derive(Debug, PartialEq)]
pub(crate) struct Block {
    /// The first one.
    pub position: u64,
    pub count: u64,
    /// When the first one is from, in microseconds.
    pub time: u64,
    /// Its values, as the type of sound has them.
    pub bytes: Vec<u8>,
}

impl SoundRing {
    pub fn new(rate: u32, channels: u32) -> Self {
        let channels = channels.max(1) as usize;
        let kept = (rate / KEPT).max(1) as usize;
        Self {
            values: (0..kept * channels).map(|_| AtomicU32::new(0)).collect(),
            channels,
            rate: u64::from(rate.max(1)),
            started: AtomicU64::new(0),
            written: AtomicU64::new(0),
            origin: AtomicU64::new(0),
            listeners: AtomicUsize::new(0),
        }
    }

    fn kept(&self) -> u64 {
        (self.values.len() / self.channels) as u64
    }

    fn microseconds(&self, samples: u64) -> u64 {
        (u128::from(samples) * 1_000_000 / u128::from(self.rate)) as u64
    }

    /// From when someone listens: the position of the next sample.
    pub fn listen(&self) -> u64 {
        self.listeners.fetch_add(1, Ordering::Relaxed);
        self.written.load(Ordering::Acquire)
    }

    pub fn stop_listening(&self) {
        self.listeners.fetch_sub(1, Ordering::Relaxed);
    }

    /// Adds samples made at `time`. Only from one thread at a time.
    pub fn write(&self, values: &[f32], time: u64) {
        let count = (values.len() / self.channels) as u64;
        if count == 0 || self.listeners.load(Ordering::Relaxed) == 0 {
            return;
        }
        let start = self.written.load(Ordering::Relaxed);
        let end = start + count;
        self.started.store(end, Ordering::Relaxed);
        // The one that reads a value written after this sees `started` too.
        fence(Ordering::Release);
        let skipped = count.saturating_sub(self.kept());
        for (index, sample) in values.chunks_exact(self.channels).enumerate().skip(skipped as usize) {
            for (place, value) in self.places(start + index as u64).zip(sample) {
                self.values[place].store(value.to_bits(), Ordering::Relaxed);
            }
        }
        self.origin.store(time.wrapping_sub(self.microseconds(start)), Ordering::Relaxed);
        self.written.store(end, Ordering::Release);
    }

    fn places(&self, position: u64) -> std::ops::Range<usize> {
        let place = (position % self.kept()) as usize * self.channels;
        place..place + self.channels
    }

    /// Those from `position` on that are still kept; none if there are none
    /// yet. If the block starts later, those in between are lost.
    pub fn read(&self, position: u64) -> Option<Block> {
        let end = self.written.load(Ordering::Acquire);
        let mut first = position.max(end.saturating_sub(self.kept()));
        if first >= end {
            return None;
        }
        let places = (first..end).flat_map(|position| self.places(position));
        let mut bytes: Vec<u8> =
            places.flat_map(|place| self.values[place].load(Ordering::Relaxed).to_le_bytes()).collect();
        let origin = self.origin.load(Ordering::Relaxed);
        // What was written over meanwhile is not of these.
        fence(Ordering::Acquire);
        let oldest = self.started.load(Ordering::Relaxed).saturating_sub(self.kept());
        if oldest >= end {
            return None;
        }
        if oldest > first {
            bytes.drain(..(oldest - first) as usize * self.channels * 4);
            first = oldest;
        }
        let time = origin.wrapping_add(self.microseconds(first));
        Some(Block { position: first, count: end - first, time, bytes })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn values(block: &Block) -> Vec<f32> {
        block.bytes.as_chunks::<4>().0.iter().map(|bytes| f32::from_le_bytes(*bytes)).collect()
    }

    #[test]
    fn what_is_read_is_what_was_written_and_when() {
        let ring = SoundRing::new(1000, 2);
        ring.write(&[9.0, 9.0], 0);
        let start = ring.listen();
        assert_eq!((start, ring.read(start)), (0, None));
        ring.write(&[0.1, 0.2, 0.3, 0.4], 5_000);
        ring.write(&[0.5, 0.6], 7_000);
        let block = ring.read(start).unwrap();
        assert_eq!((block.position, block.count, block.time), (0, 3, 5_000));
        assert_eq!(values(&block), [0.1, 0.2, 0.3, 0.4, 0.5, 0.6]);
        assert_eq!(ring.read(2).unwrap().time, 7_000);
        assert_eq!(ring.read(3), None);
    }

    #[test]
    fn a_reader_that_is_late_knows_what_it_missed() {
        // It keeps 500.
        let ring = SoundRing::new(1000, 1);
        let start = ring.listen();
        for block in 0..8 {
            let made: Vec<f32> = (0..100).map(|value| (block * 100 + value) as f32).collect();
            ring.write(&made, 0);
        }
        let block = ring.read(start).unwrap();
        assert_eq!((block.position, block.count), (300, 500));
        assert_eq!((values(&block)[0], values(&block)[499]), (300.0, 799.0));
        // More at once than it keeps: the last ones.
        ring.write(&(800..2000).map(|value| value as f32).collect::<Vec<_>>(), 0);
        let block = ring.read(800).unwrap();
        assert_eq!((block.position, block.count, values(&block)[0]), (1500, 500, 1500.0));
    }

    #[test]
    fn what_is_written_while_it_is_read_is_never_taken_for_another() {
        let ring = SoundRing::new(2_000, 1);
        let mut next = ring.listen();
        std::thread::scope(|scope| {
            let writer = scope.spawn(|| {
                for block in 0..40_000u32 {
                    let first = block * 50;
                    let made: [f32; 50] = std::array::from_fn(|index| (first + index as u32) as f32);
                    ring.write(&made, 0);
                }
            });
            while !writer.is_finished() {
                if let Some(block) = ring.read(next) {
                    assert!(block.position >= next);
                    let expected = (block.position..).map(|position| position as f32);
                    assert!(values(&block).into_iter().zip(expected).all(|(value, position)| value == position));
                    next = block.position + block.count;
                }
            }
        });
    }
}

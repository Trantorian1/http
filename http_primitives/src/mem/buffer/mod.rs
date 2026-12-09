//! Allocator-backed sliding [`Buffer`]s.

mod read;
mod write;

#[cfg(test)]
mod invariants;

#[cfg(feature = "nightly")]
use std::vec::Vec;

pub use read::BufReader;
pub use write::BufWriter;

use crate::size::KB;
use crate::status::Status;

/// A buffer which can **ONLY** be used for [reading].
///
/// [reading]: BufReader
pub type BufferForReading<'arena> = Buffer<'arena, read::ReadIn>;

/// A buffer which can **ONLY** be used for [writing].
///
/// [writing]: BufWriter
pub type BufferForWriting<'arena> = Buffer<'arena, write::WriteOut>;

/// Minimum backing size a [`Buffer`] expands to on its first growth.
const GROWTH_FLOOR: usize = 8 * KB;

/// Growable sliding view buffer which guards against invalid writes and ensures proper flushing.
///
/// The backing memory is allocated from an [`Arena`]: a [`Buffer`] starts empty and expands on
/// demand as data is read into or written to it.
///
/// [`Arena`]: arena::Arena
pub struct Buffer<'arena, Mode> {
    backing: Vec<u8, &'arena arena::Arena>,
    window: std::ops::Range<usize>,

    _phantom: std::marker::PhantomData<Mode>,
}

impl<'arena, Mode> Buffer<'arena, Mode> {
    /// Creates a new empty [`Buffer`] backed by `arena`.
    ///
    /// # Examples
    ///
    /// ```rust
    /// # #![cfg_attr(feature = "nightly", feature(allocator_api))]
    /// # use http_primitives::prelude::*;
    /// # use arena::Arena;
    /// #
    /// # let arena = arena::Arena::new(64 * KB).unwrap();
    /// let buffer = BufferForReading::new(&arena);
    ///
    /// assert!(buffer.is_empty());
    /// ```
    pub fn new(arena: &'arena arena::Arena) -> Self {
        Self {
            backing: Vec::new_in(arena),
            window: 0..0,

            _phantom: std::marker::PhantomData,
        }
    }

    /// Creates a new [`Buffer`] using `contents` as initialized memory, allocated through `arena`.
    /// This can be useful for testing, for example.
    ///
    /// # Panics
    ///
    /// Panics if `contents` is empty.
    ///
    /// # Examples
    ///
    /// ```rust
    /// # #![cfg_attr(feature = "nightly", feature(allocator_api))]
    /// # use http_primitives::prelude::*;
    /// # use arena::Arena;
    /// #
    /// # let arena = arena::Arena::new(64 * KB).unwrap();
    /// let buffer = BufferForReading::pre_populate(&[0, 1, 2, 3, 4, 5, 6, 7], &arena);
    ///
    /// assert_eq!(buffer.as_ref(), &[0, 1, 2, 3, 4, 5, 6, 7]);
    /// ```
    pub fn pre_populate(contents: &[u8], arena: &'arena arena::Arena) -> Self {
        assert_ne!(contents, []);

        let mut backing = Vec::new_in(arena);
        backing.resize(contents.len(), 0);
        backing.copy_from_slice(contents);

        Self {
            window: 0..backing.len(),
            backing,

            _phantom: std::marker::PhantomData,
        }
    }

    /// Total available memory the buffer has access to.
    #[must_use]
    pub fn capacity(&self) -> usize {
        self.backing.len()
    }

    /// Returns the length of the buffer. This is different from a buffer's full size and only
    /// counts data which has already been written to it.
    #[must_use]
    pub fn len(&self) -> usize {
        self.window.len()
    }

    /// Returns true if the buffer contains no elements.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.window.is_empty()
    }

    /// Resets the buffer to an empty state, retaining its allocated capacity for future reuse.
    pub fn clear(&mut self) {
        self.backing.clear();
        self.window = 0..0;
    }

    /// Expands the backing so that it can hold at least `target_min` bytes, doubling the current
    /// size and never expanding below [`GROWTH_FLOOR`].
    fn grow(&mut self, target_min: usize) -> Result<(), Status> {
        let target = target_min
            .max(self.backing.len().saturating_mul(2))
            .max(GROWTH_FLOOR);

        self.backing
            .try_reserve(target - self.backing.len())
            .map_err(|_| Status::ContentTooLarge)?;

        self.backing.resize(target, 0);

        debug_assert_eq!(self.backing.len(), target);

        Ok(())
    }
}

impl<Mode> AsRef<[u8]> for Buffer<'_, Mode> {
    fn as_ref(&self) -> &[u8] {
        &self.backing[self.window.clone()]
    }
}

impl<Mode> std::fmt::Debug for Buffer<'_, Mode> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:?}", self.as_ref())
    }
}

impl<Mode> std::ops::Index<std::ops::Range<usize>> for Buffer<'_, Mode> {
    type Output = [u8];

    fn index(&self, range: std::ops::Range<usize>) -> &Self::Output {
        &self.as_ref()[range]
    }
}

impl<Mode> std::ops::Index<std::ops::RangeInclusive<usize>> for Buffer<'_, Mode> {
    type Output = [u8];

    fn index(&self, range: std::ops::RangeInclusive<usize>) -> &Self::Output {
        &self.as_ref()[range]
    }
}

impl<Mode> std::ops::Index<std::ops::RangeFrom<usize>> for Buffer<'_, Mode> {
    type Output = [u8];

    fn index(&self, range: std::ops::RangeFrom<usize>) -> &Self::Output {
        &self.as_ref()[range]
    }
}

impl<Mode> std::ops::Index<std::ops::RangeTo<usize>> for Buffer<'_, Mode> {
    type Output = [u8];

    fn index(&self, range: std::ops::RangeTo<usize>) -> &Self::Output {
        &self.as_ref()[range]
    }
}

impl<Mode> std::ops::Index<std::ops::RangeFull> for Buffer<'_, Mode> {
    type Output = [u8];

    fn index(&self, _range: std::ops::RangeFull) -> &Self::Output {
        self.as_ref()
    }
}

#[cfg(test)]
mod test {
    use super::*;
    use crate::prelude::*;

    const SIZE: usize = 64;
    const _: () = assert!(SIZE >= 16);

    /// An arena which has been mostly exhausted, so that a [`Buffer`]'s first growth — which
    /// targets [`GROWTH_FLOOR`] — cannot be satisfied. Used to exercise allocation failure paths.
    fn exhausted_arena() -> arena::Arena {
        let arena = arena::Arena::new(64 * KB).unwrap();

        // Hog all but a few KiB of the arena. `forget` keeps the allocation from being reclaimed,
        // leaving the arena exhausted for the lifetime of the test.
        let hog: Vec<u8, &arena::Arena> = Vec::with_capacity_in(60 * KB, &arena);
        std::mem::forget(hog);

        arena
    }

    #[rstest::fixture]
    fn array() -> [u8; SIZE] {
        std::array::from_fn(|i| i as u8)
    }

    #[rstest::rstest]
    fn index_range_base(array: [u8; SIZE], #[from(array)] oracle: [u8; SIZE]) {
        let arena = arena::Arena::new(SIZE).unwrap();
        let buffer = BufferForReading::pre_populate(&array, &arena);

        pretty_assertions::assert_eq!(buffer[1..10], oracle[1..10]);
    }

    #[rstest::rstest]
    fn index_range_inclusive(array: [u8; SIZE], #[from(array)] oracle: [u8; SIZE]) {
        let arena = arena::Arena::new(SIZE).unwrap();
        let buffer = BufferForReading::pre_populate(&array, &arena);

        pretty_assertions::assert_eq!(buffer[1..=10], oracle[1..=10]);
    }

    #[rstest::rstest]
    fn index_range_from(array: [u8; SIZE], #[from(array)] oracle: [u8; SIZE]) {
        let arena = arena::Arena::new(SIZE).unwrap();
        let buffer = BufferForReading::pre_populate(&array, &arena);

        pretty_assertions::assert_eq!(buffer[1..], oracle[1..]);
    }

    #[rstest::rstest]
    fn index_range_to(array: [u8; SIZE], #[from(array)] oracle: [u8; SIZE]) {
        let arena = arena::Arena::new(SIZE).unwrap();
        let buffer = BufferForReading::pre_populate(&array, &arena);

        pretty_assertions::assert_eq!(buffer[..SIZE], oracle[..SIZE]);
    }

    #[rstest::rstest]
    fn index_range_full(array: [u8; SIZE], #[from(array)] oracle: [u8; SIZE]) {
        let arena = arena::Arena::new(SIZE).unwrap();
        let buffer = BufferForReading::pre_populate(&array, &arena);

        pretty_assertions::assert_eq!(buffer[..], oracle[..]);
    }

    #[test]
    fn growth_beyond_floor_read() {
        const TEN_KB: usize = 10 * KB;

        let mut stream_backing = [0u8; TEN_KB];
        let mut stream = ByteStream::any(&mut stream_backing, 0, TEN_KB);

        let arena = arena::Arena::new(64 * KB).unwrap();
        let mut buffer = BufferForReading::new(&arena);

        let parser = |data: &[u8]| {
            if data.len() >= TEN_KB {
                Ok(std::num::NonZeroUsize::new(TEN_KB))
            } else {
                Ok(None)
            }
        };

        let res = buffer.read_in(&mut stream, |reader| reader.read(parser));

        assert_eq!(res, Ok(0..TEN_KB));
    }

    #[test]
    fn growth_beyond_floor_write() {
        const TEN_KB: usize = 10 * KB;

        let mut stream_backing = [0u8; TEN_KB];
        let mut stream = ByteStream::new(&mut stream_backing);

        let arena = arena::Arena::new(64 * KB).unwrap();
        let mut buffer = BufferForWriting::new(&arena);

        let data = [7u8; TEN_KB];

        buffer
            .write_out(&mut stream, |writer| writer.write(&data))
            .unwrap();

        assert_eq!(stream.len(), TEN_KB);
    }

    #[test]
    fn growth_failure_read_maps_content_too_large() {
        let arena = exhausted_arena();
        let mut buffer = BufferForReading::new(&arena);

        let mut stream_backing = *b"data";
        let mut stream = ByteStream::pre_populate(&mut stream_backing);

        let res = buffer.read_in(&mut stream, |reader| reader.read(|_| Ok(None)));

        assert_eq!(res, Err(Status::ContentTooLarge));
    }

    #[test]
    fn growth_failure_write_errors() {
        let arena = exhausted_arena();
        let mut buffer = BufferForWriting::new(&arena);

        let mut stream_backing = [0u8; 8];
        let mut stream = ByteStream::new(&mut stream_backing);

        let res = buffer.write_out(&mut stream, |writer| writer.write(b"data"));

        assert!(res.is_err());
    }

    #[test]
    fn clear_then_reuse() {
        let arena = arena::Arena::new(64 * KB).unwrap();
        let mut buffer = BufferForReading::pre_populate(b"abcd", &arena);

        assert_eq!(buffer.len(), 4);

        buffer.clear();

        assert!(buffer.is_empty());
        assert_eq!(buffer.len(), 0);

        let mut stream_backing = *b"ef";
        let mut stream = ByteStream::pre_populate(&mut stream_backing);

        let res = buffer.read_in(&mut stream, |reader| {
            reader.read(|data| {
                if data.len() >= 2 {
                    Ok(std::num::NonZeroUsize::new(2))
                } else {
                    Ok(None)
                }
            })
        });

        assert_eq!(res, Ok(0..2));
        assert_eq!(buffer.as_ref(), b"ef");
    }
}

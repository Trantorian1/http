//! Allocator-backed sliding [`Buffer`]s.

mod read;
mod write;

#[cfg(test)]
mod invariants;

#[cfg(feature = "nightly")]
use std::alloc::Allocator;
#[cfg(feature = "nightly")]
use std::vec::Vec;

#[cfg(not(feature = "nightly"))]
use allocator_api2::alloc::Allocator;
#[cfg(not(feature = "nightly"))]
use allocator_api2::vec::Vec;
pub use read::BufReader;
pub use write::BufWriter;

use crate::size::KB;
use crate::status::Status;

/// A buffer which can **ONLY** be used for [reading].
///
/// [reading]: BufReader
pub type BufferForReading<A> = Buffer<A, read::ReadIn>;

/// A buffer which can **ONLY** be used for [writing].
///
/// [writing]: BufWriter
pub type BufferForWriting<A> = Buffer<A, write::WriteOut>;

/// Minimum backing size a [`Buffer`] expands to on its first growth.
const GROWTH_FLOOR: usize = 8 * KB;

/// Growable sliding view buffer which guards against invalid writes and ensures proper flushing.
///
/// The backing memory is owned by an [`Allocator`]: a [`Buffer`] starts empty and expands on
/// demand as data is read into or written to it.
pub struct Buffer<A: Allocator, Mode> {
    backing: Vec<u8, A>,
    window: std::ops::Range<usize>,

    _phantom: std::marker::PhantomData<Mode>,
}

impl<A: Allocator, Mode> Buffer<A, Mode> {
    /// Creates a new empty [`Buffer`] backed by `alloc`.
    ///
    /// # Examples
    ///
    /// ```rust
    /// # #![cfg_attr(feature = "nightly", feature(allocator_api))]
    /// # use http_primitives::prelude::*;
    /// # #[cfg(feature = "nightly")]
    /// # use std::alloc::Global;
    /// # #[cfg(not(feature = "nightly"))]
    /// # use allocator_api2::alloc::Global;
    /// #
    /// let buffer = BufferForReading::new(Global);
    ///
    /// assert!(buffer.is_empty());
    /// ```
    pub fn new(alloc: A) -> Self {
        Self {
            backing: Vec::new_in(alloc),
            window: 0..0,

            _phantom: std::marker::PhantomData,
        }
    }

    /// Creates a new [`Buffer`] using `contents` as initialized memory, allocated through `alloc`.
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
    /// # #[cfg(feature = "nightly")]
    /// # use std::alloc::Global;
    /// # #[cfg(not(feature = "nightly"))]
    /// # use allocator_api2::alloc::Global;
    /// #
    /// let buffer = BufferForReading::pre_populate(&[0, 1, 2, 3, 4, 5, 6, 7], Global);
    ///
    /// assert_eq!(buffer.as_ref(), &[0, 1, 2, 3, 4, 5, 6, 7]);
    /// ```
    pub fn pre_populate(contents: &[u8], alloc: A) -> Self {
        assert_ne!(contents, []);

        let mut backing = Vec::new_in(alloc);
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

impl<A: Allocator, Mode> AsRef<[u8]> for Buffer<A, Mode> {
    fn as_ref(&self) -> &[u8] {
        &self.backing[self.window.clone()]
    }
}

impl<A: Allocator, Mode> std::fmt::Debug for Buffer<A, Mode> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:?}", self.as_ref())
    }
}

impl<A: Allocator, Mode> std::ops::Index<std::ops::Range<usize>> for Buffer<A, Mode> {
    type Output = [u8];

    fn index(&self, range: std::ops::Range<usize>) -> &Self::Output {
        &self.as_ref()[range]
    }
}

impl<A: Allocator, Mode> std::ops::Index<std::ops::RangeInclusive<usize>> for Buffer<A, Mode> {
    type Output = [u8];

    fn index(&self, range: std::ops::RangeInclusive<usize>) -> &Self::Output {
        &self.as_ref()[range]
    }
}

impl<A: Allocator, Mode> std::ops::Index<std::ops::RangeFrom<usize>> for Buffer<A, Mode> {
    type Output = [u8];

    fn index(&self, range: std::ops::RangeFrom<usize>) -> &Self::Output {
        &self.as_ref()[range]
    }
}

impl<A: Allocator, Mode> std::ops::Index<std::ops::RangeTo<usize>> for Buffer<A, Mode> {
    type Output = [u8];

    fn index(&self, range: std::ops::RangeTo<usize>) -> &Self::Output {
        &self.as_ref()[range]
    }
}

impl<A: Allocator, Mode> std::ops::Index<std::ops::RangeFull> for Buffer<A, Mode> {
    type Output = [u8];

    fn index(&self, _range: std::ops::RangeFull) -> &Self::Output {
        self.as_ref()
    }
}

#[cfg(test)]
mod test {
    #[cfg(feature = "nightly")]
    use std::alloc::AllocError;
    #[cfg(feature = "nightly")]
    use std::alloc::Allocator;
    #[cfg(feature = "nightly")]
    use std::alloc::Global;

    #[cfg(not(feature = "nightly"))]
    use allocator_api2::alloc::AllocError;
    #[cfg(not(feature = "nightly"))]
    use allocator_api2::alloc::Allocator;
    #[cfg(not(feature = "nightly"))]
    use allocator_api2::alloc::Global;

    use super::*;
    use crate::prelude::*;

    const SIZE: usize = 64;
    const _: () = assert!(SIZE >= 16);

    /// An allocator which always fails, used to exercise allocation failure paths.
    struct FailingAlloc;

    // SAFETY: `allocate` never hands out memory, and `deallocate` is never reached.
    unsafe impl Allocator for FailingAlloc {
        fn allocate(
            &self,
            _layout: std::alloc::Layout,
        ) -> Result<std::ptr::NonNull<[u8]>, AllocError> {
            Err(AllocError)
        }

        unsafe fn deallocate(&self, _ptr: std::ptr::NonNull<u8>, _layout: std::alloc::Layout) {}
    }

    #[rstest::fixture]
    fn array() -> [u8; SIZE] {
        std::array::from_fn(|i| i as u8)
    }

    #[rstest::rstest]
    fn index_range_base(array: [u8; SIZE], #[from(array)] oracle: [u8; SIZE]) {
        let buffer = BufferForReading::pre_populate(&array, Global);

        pretty_assertions::assert_eq!(buffer[1..10], oracle[1..10]);
    }

    #[rstest::rstest]
    fn index_range_inclusive(array: [u8; SIZE], #[from(array)] oracle: [u8; SIZE]) {
        let buffer = BufferForReading::pre_populate(&array, Global);

        pretty_assertions::assert_eq!(buffer[1..=10], oracle[1..=10]);
    }

    #[rstest::rstest]
    fn index_range_from(array: [u8; SIZE], #[from(array)] oracle: [u8; SIZE]) {
        let buffer = BufferForReading::pre_populate(&array, Global);

        pretty_assertions::assert_eq!(buffer[1..], oracle[1..]);
    }

    #[rstest::rstest]
    fn index_range_to(array: [u8; SIZE], #[from(array)] oracle: [u8; SIZE]) {
        let buffer = BufferForReading::pre_populate(&array, Global);

        pretty_assertions::assert_eq!(buffer[..SIZE], oracle[..SIZE]);
    }

    #[rstest::rstest]
    fn index_range_full(array: [u8; SIZE], #[from(array)] oracle: [u8; SIZE]) {
        let buffer = BufferForReading::pre_populate(&array, Global);

        pretty_assertions::assert_eq!(buffer[..], oracle[..]);
    }

    #[test]
    fn growth_beyond_floor_read() {
        const TEN_KB: usize = 10 * KB;

        let mut stream_backing = [0u8; TEN_KB];
        let mut stream = ByteStream::any(&mut stream_backing, 0, TEN_KB);

        let mut buffer = BufferForReading::new(Global);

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

        let mut buffer = BufferForWriting::new(Global);

        let data = [7u8; TEN_KB];

        buffer
            .write_out(&mut stream, |writer| writer.write(&data))
            .unwrap();

        assert_eq!(stream.len(), TEN_KB);
    }

    #[test]
    fn growth_failure_read_maps_content_too_large() {
        let mut buffer = BufferForReading::new(FailingAlloc);

        let mut stream_backing = *b"data";
        let mut stream = ByteStream::pre_populate(&mut stream_backing);

        let res = buffer.read_in(&mut stream, |reader| reader.read(|_| Ok(None)));

        assert_eq!(res, Err(Status::ContentTooLarge));
    }

    #[test]
    fn growth_failure_write_errors() {
        let mut buffer = BufferForWriting::new(FailingAlloc);

        let mut stream_backing = [0u8; 8];
        let mut stream = ByteStream::new(&mut stream_backing);

        let res = buffer.write_out(&mut stream, |writer| writer.write(b"data"));

        assert!(res.is_err());
    }

    #[test]
    fn clear_then_reuse() {
        let mut buffer = BufferForReading::pre_populate(b"abcd", Global);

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

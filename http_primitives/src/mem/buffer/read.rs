#[cfg(feature = "nightly")]
use std::alloc::Allocator;

#[cfg(not(feature = "nightly"))]
use allocator_api2::alloc::Allocator;
use macro_util::prelude::*;

use crate::prelude::*;

#[derive(Debug)]
pub struct ReadIn;

/// Misuse-resistant byte stream parser, allowing for zero-copy parsing of incoming data streams.
/// Because the backing memory is allocator managed, byte streams are limited in size to the
/// amount of memory the [`Buffer`]'s allocator can hand out. Parsing a stream which cannot be
/// expanded any further will result in a [`ContentTooLarge`] error.
///
/// [`ContentTooLarge`]: Status::ContentTooLarge
pub struct BufReader<'buf, 'reader, R, A: Allocator>
where
    R: std::io::Read,
{
    buffer: &'buf mut BufferForReading<A>,
    reader: &'reader mut R,
}

impl<A: Allocator> Buffer<A, ReadIn> {
    /// Parse in a byte stream. See [`BufReader`] for a list of available methods.
    ///
    /// # Errors
    ///
    /// Returns an HTTP error [`Status`] code if the provided [`BufReader`] fails to parse the byte
    /// stream which is passed to it.
    ///
    /// See [`read`] for a more complete list of read-related errors.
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
    /// # let mut buffer = BufferForReading::new(Global);
    /// #
    /// # let mut backing_stream = *b"GET / HTTP/1.1\r\n\r\n";
    /// # let mut stream = ByteStream::pre_populate(&mut backing_stream);
    /// #
    /// // Parses in an HTTP/1.1 GET method
    /// fn parser(data: &[u8]) -> Result<Option<std::num::NonZeroUsize>, Status> {
    ///     const GET: &[u8] = b"GET";
    ///
    ///     if data.len() < GET.len() {
    ///         return Ok(None);
    ///     }
    ///
    ///     match &data[..GET.len()] {
    ///         GET => Ok(Some(std::num::NonZero::new(GET.len()).unwrap())),
    ///         _ => Err(Status::NotImplemented),
    ///     }
    /// }
    ///
    /// let method = buffer
    ///     .read_in(&mut stream, |reader| reader.read(parser))
    ///     .unwrap();
    /// ```
    ///
    /// [`read`]: BufReader::read
    pub fn read_in<'buf, 'reader, R, T>(
        &'buf mut self,
        reader: &'reader mut R,
        apply_reads: impl FnOnce(&mut BufReader<'buf, 'reader, R, A>) -> Result<T, Status>,
    ) -> Result<T, Status>
    where
        R: std::io::Read,
    {
        // Make sure we are not re-using data from previous requests/responses.
        self.clear();

        let mut buf_reader = BufReader::new(self, reader);
        let reads = apply_reads(&mut buf_reader);

        buf_reader.flush();

        reads
    }

    /// Slide the start of the viewing window forwards by `n` bytes.
    fn process(&mut self, n: std::num::NonZeroUsize) -> std::ops::Range<usize> {
        let stop = self.window.start + n.get();
        let start = std::mem::replace(&mut self.window.start, stop);

        assert_le!(start, stop);
        assert_leq!(stop, self.capacity());
        start..stop
    }

    /// Read in a byte stream and updates the viewing window accordingly, expanding the backing
    /// when no more space is left.
    ///
    /// Returns the number of bytes which have been read. A return value of 0 indicates that
    /// the byte stream is empty or that no more space could be made available.
    fn append_from<R: std::io::Read>(&mut self, stream: &mut R) -> Result<usize, Status> {
        if self.window.end >= self.backing.len() {
            self.grow(self.backing.len())?;
        }

        let bytes_read = stream
            .read(&mut self.backing[self.window.end..])
            .map_err(Status::internal)?;

        self.window.end += bytes_read;

        debug_assert!(self.window.end <= self.backing.len());

        Ok(bytes_read)
    }
}

impl<'buf, 'reader, R, A: Allocator> BufReader<'buf, 'reader, R, A>
where
    R: std::io::Read,
{
    /// New [`BufReader`]s cannot be created by the user: they are only exposed by [`read_in`] as
    /// a safe reading interface.
    ///
    /// [`read_in`]: Buffer::read_in
    pub(crate) fn new(buffer: &'buf mut BufferForReading<A>, reader: &'reader mut R) -> Self {
        Self { buffer, reader }
    }

    /// Keeps trying to parse a byte stream with the provided parser.
    ///
    /// # Errors
    ///
    /// Returns [`ContentTooLarge`] if the buffer's allocator can no longer expand the buffer to
    /// write all parsed bytes.
    ///
    /// Returns [`RequestTimetout`] if no bytes are left to consume and parsing still fails.
    ///
    /// Returns an [`InternalServerError`] wrapping an [`io::Error`] if the underlying reader fails
    /// to read new bytes.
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
    /// # let mut buffer = BufferForReading::new(Global);
    /// #
    /// # let mut backing_stream = *b"GET / HTTP/1.1\r\n\r\n";
    /// # let mut stream = ByteStream::pre_populate(&mut backing_stream);
    /// #
    /// # let _ = buffer.read_in(&mut stream, |reader| {
    /// #
    /// // Parses in an HTTP/1.1 GET method
    /// fn parser(data: &[u8]) -> Result<Option<std::num::NonZeroUsize>, Status> {
    ///     const GET: &[u8] = b"GET";
    ///
    ///     if data.len() < GET.len() {
    ///         return Ok(None);
    ///     }
    ///
    ///     match &data[..GET.len()] {
    ///         GET => Ok(Some(std::num::NonZero::new(GET.len()).unwrap())),
    ///         _ => Err(Status::NotImplemented),
    ///     }
    /// }
    ///
    /// let method = reader.read(parser)?;
    /// # Ok(method)
    /// # }).unwrap();
    /// ```
    ///
    /// [`ContentTooLarge`]: Status::ContentTooLarge
    /// [`RequestTimetout`]: Status::RequestTimetout
    /// [`InternalServerError`]: Status::InternalServerError
    /// [`io::Error`]: std::io::Error
    pub fn read(
        &mut self,
        parse: impl Fn(&[u8]) -> Result<Option<std::num::NonZeroUsize>, Status>,
    ) -> Result<std::ops::Range<usize>, Status> {
        loop {
            if let Some(index) = parse(self.buffer.as_ref())? {
                break Ok(self.buffer.process(index));
            }

            let new_bytes = self.buffer.append_from(self.reader)?;

            if new_bytes == 0 {
                return Err(Status::RequestTimetout);
            }
        }
    }

    fn flush(&mut self) {
        self.buffer.window.start = 0;
    }
}

impl<R, A: Allocator> std::fmt::Debug for BufReader<'_, '_, R, A>
where
    R: std::io::Read,
{
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BufReader")
            .field("buffer", &self.buffer)
            .finish()
    }
}

#[cfg(test)]
use super::invariants::*;

#[cfg(test)]
mod validate {
    use super::*;

    #[test]
    #[cfg_attr(kani, kani::proof)]
    #[cfg_attr(kani, kani::unwind(17))]
    // #[cfg_attr(kani, kani::stub_verified(ByteStream::read_impl))]
    // #[cfg_attr(kani, kani::stub_verified(ByteStream::write_impl))]
    fn buf_read_harness() {
        let generator = (
            // Number of bytes to read
            bolero::produce::<usize>().with().bounds(..MAX_SIZE),
            // Initial buffer capacity, cannot be 0
            bolero::produce::<usize>().with().bounds(1..MAX_SIZE),
        );

        bolero::check!()
            .with_generator(generator)
            .and_then(|(n_read, capacity)| {
                (
                    n_read,
                    capacity,
                    bolero::produce::<usize>().with().bounds(1..capacity),
                )
            })
            .cloned()
            .for_each(|(n_read, capacity, chunk)| {
                buffer_read_invariant_problem(n_read, nonzero!(capacity), nonzero!(chunk));
            });
    }
}

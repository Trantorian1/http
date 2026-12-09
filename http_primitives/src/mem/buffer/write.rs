use crate::prelude::*;

#[derive(Debug)]
pub struct WriteOut;

/// Misuse-resistant [`Buffer`] mutator. Allows the user to specify which parts of the HTTP message
/// to push to a given [`Writer`] while handling flushing and other buffering operations.
///
/// [`Writer`]: std::io::Write
pub struct BufWriter<'buf, 'arena, 'writer, W>
where
    W: std::io::Write,
{
    buffer: &'buf mut BufferForWriting<'arena>,
    writer: &'writer mut W,
}

impl<'arena> Buffer<'arena, WriteOut> {
    /// Writes out a set of bytes to a [`Writer`], guaranteeing proper flushing. See [`BufWriter`]
    /// for a list of available writing methods.
    ///
    /// # Errors
    ///
    /// Errors if the underlying writer returns an [`io::Error`] during flushing, or if the buffer
    /// can neither be expanded nor partitioned with the capacity it still has.
    ///
    /// # Examples
    ///
    /// ```rust
    /// # #![cfg_attr(feature = "nightly", feature(allocator_api))]
    /// # use http_primitives::prelude::*;
    /// # use http_alloc::arena::Arena;
    /// #
    /// # let arena = Arena::new(64 * KB).unwrap();
    /// # let mut buffer = BufferForWriting::new(&arena);
    /// #
    /// # let mut backing_stream = [0; 8 * KB];
    /// # let mut stream = ByteStream::new(&mut backing_stream);
    /// #
    /// buffer.write_out(&mut stream, |writer| writer.write(b"HTTP/1.1 200 OK\r\n"));
    /// ```
    ///
    /// [`Writer`]: std::io::Write
    /// [`io::Error`]: std::io::Error
    pub fn write_out<'buf, 'writer, W>(
        &'buf mut self,
        writer: &'writer mut W,
        apply_writes: impl FnOnce(&mut BufWriter<'buf, 'arena, 'writer, W>) -> std::io::Result<()>,
    ) -> std::io::Result<()>
    where
        W: std::io::Write,
    {
        // Make sure we are not re-using data from previous requests/responses.
        self.clear();

        let mut buf_writer = BufWriter::new(self, writer);
        let applied = apply_writes(&mut buf_writer);

        // Flush unconditionally: even if the writes failed, we must not silently drop any bytes
        // which made it into the buffer.
        let flushed = buf_writer.flush();

        // Prefer the writes error (the root cause) when both fail.
        applied?;

        flushed
    }

    /// Appends data to the [`Buffer`], returning any bytes which could not be written. If this
    /// happens the buffer will have to be manually flushed.
    fn append_to<'b>(&mut self, data: &'b [u8]) -> Result<&'b [u8], std::io::Error> {
        let index_start = self.window.end;
        let index_stop = index_start + data.len();

        if index_stop > self.backing.len() && self.grow(index_stop).is_err() {
            // The buffer could not be expanded: partition the write with whatever capacity
            // remains.
            let available_space = self.backing.len() - index_start;

            if available_space == 0 {
                return Err(std::io::Error::other(
                    "buffer growth failed and no capacity remains to partition a write",
                ));
            }

            self.backing[index_start..].copy_from_slice(&data[..available_space]);
            self.window.end = self.backing.len();

            return Ok(&data[available_space..]);
        }

        self.backing[index_start..index_stop].copy_from_slice(data);
        self.window.end = index_stop;

        Ok(&data[0..0])
    }
}

impl<'buf, 'arena, 'writer, W> BufWriter<'buf, 'arena, 'writer, W>
where
    W: std::io::Write,
{
    /// New [`BufWriter`]s cannot be created by the user: they are only exposed by [`write_out`] as
    /// a safe writing interface.
    ///
    /// [`write_out`]: Buffer::write_out
    pub(crate) fn new(buffer: &'buf mut BufferForWriting<'arena>, writer: &'writer mut W) -> Self {
        Self { buffer, writer }
    }

    /// Writes new data to a [`Buffer`], handling flushing and buffering.
    ///
    /// # Errors
    ///
    /// Errors if the underlying writer returns an [`io::Error`] during flushing.
    ///
    /// # Examples
    ///
    /// ```rust
    /// # #![cfg_attr(feature = "nightly", feature(allocator_api))]
    /// # use http_primitives::prelude::*;
    /// # use http_alloc::arena::Arena;
    /// #
    /// # let arena = Arena::new(64 * KB).unwrap();
    /// # let mut buffer = BufferForWriting::new(&arena);
    /// #
    /// # let mut backing_stream = [0; 8 * KB];
    /// # let mut stream = ByteStream::new(&mut backing_stream);
    /// #
    /// # let _ = buffer.write_out(&mut stream, |writer| {
    /// #
    /// writer.write(b"HTTP/1.1 200 OK\r\n\r\n")?;
    /// #   Ok(())
    /// # });
    /// ```
    ///
    /// [`io::Error`]: std::io::Error
    pub fn write(&mut self, mut data: &[u8]) -> std::io::Result<()> {
        loop {
            data = self.buffer.append_to(data)?;

            if data.is_empty() {
                break Ok(());
            }

            self.writer.write_all(self.buffer.as_ref())?;
            self.buffer.clear();
        }
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.writer.write_all(self.buffer.as_ref())
    }
}

impl<W> std::fmt::Debug for BufWriter<'_, '_, '_, W>
where
    W: std::io::Write,
{
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BufWriter")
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
    fn buf_write_harness() {
        let generator = (
            // Number of bytes to write
            bolero::produce::<usize>().with().bounds(..MAX_SIZE),
            // Initial write buffer capacity, cannot be 0
            bolero::produce::<usize>().with().bounds(1..MAX_SIZE),
        );

        bolero::check!()
            .with_generator(generator)
            .cloned()
            .for_each(|(n_write, capacity)| {
                buffer_write_invariant_problem(n_write, capacity);
            });
    }
}

#[cfg(feature = "nightly")]
use std::alloc::Global;

#[cfg(not(feature = "nightly"))]
use allocator_api2::alloc::Global;

use crate::prelude::*;

pub(crate) const MAX_SIZE: usize = 16;
const _: () = assert!(MAX_SIZE > 0);

pub(crate) fn buffer_write_invariant_problem(n_write: usize, capacity: usize) {
    let bytes: [u8; MAX_SIZE] = std::array::from_fn(|i| i as u8);

    let mut stream_backing = [0; MAX_SIZE];
    let mut stream = ByteStream::new(&mut stream_backing);

    let buffer_backing = [0; MAX_SIZE];
    let mut buffer = BufferForWriting::pre_populate(&buffer_backing[..capacity], Global);

    buffer
        .write_out(&mut stream, |writer| writer.write(&bytes[..n_write]))
        .unwrap();

    let mut iter = stream.iter();
    for b in &bytes[..n_write] {
        assert_eq!(Some(*b), iter.next());
    }

    assert_eq!(stream.len(), n_write);
}

pub(crate) fn buffer_read_invariant_problem(
    n_read: usize,
    capacity: std::num::NonZeroUsize,
    chunk: std::num::NonZeroUsize,
) {
    let parser = |data: &[u8]| {
        if data.len() >= chunk.get() {
            // SAFETY: chunk is non-zero
            Ok(Some(unsafe {
                std::num::NonZeroUsize::new_unchecked(chunk.get())
            }))
        } else {
            Ok(None)
        }
    };

    let mut stream_backing: [u8; MAX_SIZE] = std::array::from_fn(|i| i as u8);
    let mut stream = ByteStream::any(&mut stream_backing, 0, n_read);

    let buffer_backing = [0; MAX_SIZE];
    let mut buffer = BufferForReading::pre_populate(&buffer_backing[..capacity.get()], Global);

    let res = buffer.read_in(&mut stream, |reader| reader.read(parser));

    // The buffer grows on demand, so a chunk larger than the initial capacity is still readable;
    // only a chunk larger than the stream itself can time out.
    if chunk.get() > n_read {
        assert_eq!(res, Err(Status::RequestTimetout));
    } else {
        assert_eq!(res, Ok(0..chunk.get()));
    }
}

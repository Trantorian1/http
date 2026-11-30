#[cfg(feature = "nightly")]
use std::alloc::Allocator;
#[cfg(feature = "nightly")]
use std::vec::Vec;

#[cfg(not(feature = "nightly"))]
use allocator_api2::alloc::Allocator;
#[cfg(not(feature = "nightly"))]
use allocator_api2::vec::Vec;

use super::error::*;

pub(crate) fn validate<A: Allocator>(bytes: &[u8], alloc: A) -> Result<Vec<LineInfo, A>, Error> {
    let mut search_crlf = memchr::memmem::find_iter(bytes, crate::constants::CRLF);
    let mut info = Vec::new_in(alloc);
    let mut start = 0;

    while let Some(stop) = search_crlf.next() {
        let field = &bytes[start..stop];

        if field.is_empty() {
            if search_crlf.next().is_some() {
                return Err(Error::MissingFieldDelimiter);
            } else {
                continue;
            }
        }

        let field_delimiter = match memchr::memchr(b':', field) {
            Some(0) => return Err(Error::MissingFieldName),
            Some(n) => start + n,
            None => return Err(Error::MissingFieldDelimiter),
        };

        info.push(LineInfo {
            start,
            stop,
            field_delimiter,
        });

        start = stop + crate::constants::CRLF.len();
    }

    Ok(info)
}

pub(crate) fn sort<A: Allocator>(info: &mut [LineInfo], alloc: A) -> Result<(), Error> {
    // Copied from glidesort's `glidesort_alloc_size`. We use 0 instead of SMALL_SORT (48) as
    // glidesort does not allocate for small array sizes.
    let n = info.len();
    let tlen = core::mem::size_of::<std::mem::MaybeUninit<LineInfo>>();
    let full_allowed = n.min(1024 * 1024 / tlen);
    let half_allowed = (n / 2).min(1024 * 1024 * 1024 / tlen);
    let eighth_allowed = n / 8;
    let size = full_allowed.max(half_allowed).max(eighth_allowed).max(0);

    // Keeps control of allocation by handling a custom scratch buffer to glidesort. This is
    // mostly done to support static allocation via custom memory arenas.
    let mut scratch = Vec::new_in(alloc);

    match scratch.try_reserve_exact(size) {
        Ok(_) => Ok(glidesort::sort_with_buffer(info, &mut scratch)),
        Err(_) => Err(Error::OOM),
    }
}

#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct LineInfo {
    pub start: usize,
    pub stop: usize,
    pub field_delimiter: usize,
}

impl<const N: usize> std::ops::Index<LineInfo> for [u8; N] {
    type Output = [u8];

    fn index(&self, info: LineInfo) -> &Self::Output {
        &self[info.start..info.stop]
    }
}

impl<const N: usize> std::ops::Index<&LineInfo> for [u8; N] {
    type Output = [u8];

    fn index(&self, info: &LineInfo) -> &Self::Output {
        &self[info.start..info.stop]
    }
}

#[cfg(test)]
mod test {
    use http_alloc::prelude::*;

    use super::*;

    #[test]
    fn sanitize() {
        let mut lines = *b"\
            Content-Type: text/plain\r\n\
            Example-Dates: \"Sat, 04 May 1996\"\r\n\
            Example-List: 1, 2, 3\r\n\
            Content-Length: 3\r\n\
            Example-List: 4, 5, 6\r\n\
            Example-Dates: \"Wed, 14 Sep 2005\"\r\n\
            \r\n\
        ";

        let alloc = Arena::new(4096).unwrap();
        let mut info = validate(&mut lines, &alloc).unwrap();

        assert_eq!(&lines[&info[0]], b"Content-Type: text/plain");
        assert_eq!(&lines[&info[1]], b"Example-Dates: \"Sat, 04 May 1996\"");
        assert_eq!(&lines[&info[2]], b"Example-List: 1, 2, 3");
        assert_eq!(&lines[&info[3]], b"Content-Length: 3");
        assert_eq!(&lines[&info[4]], b"Example-List: 4, 5, 6");
        assert_eq!(&lines[&info[5]], b"Example-Dates: \"Wed, 14 Sep 2005\"");

        for LineInfo {
            field_delimiter, ..
        } in &info
        {
            let c = char::from(lines[*field_delimiter]);
            assert_eq!(c, ':');
        }

        sort(&mut info, &alloc).unwrap();

        assert_eq!(&lines[&info[0]], b"Content-Type: text/plain");
        assert_eq!(&lines[&info[1]], b"Example-Dates: \"Sat, 04 May 1996\"");
        assert_eq!(&lines[&info[5]], b"Example-Dates: \"Wed, 14 Sep 2005\"");
        assert_eq!(&lines[&info[2]], b"Example-List: 1, 2, 3");
        assert_eq!(&lines[&info[4]], b"Example-List: 4, 5, 6");
        assert_eq!(&lines[&info[3]], b"Content-Length: 3");
    }
}

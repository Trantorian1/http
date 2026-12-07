#[cfg(feature = "nightly")]
use std::alloc::Allocator;
#[cfg(feature = "nightly")]
use std::vec::Vec;

#[cfg(not(feature = "nightly"))]
use allocator_api2::alloc::Allocator;
#[cfg(not(feature = "nightly"))]
use allocator_api2::vec::Vec;

use super::bytestr::*;
use super::error::*;

pub(crate) mod info {
    use super::*;

    /// A single header field line, holding mutable slices directly into the backing buffer.
    ///
    /// Comparison and ordering only consider the field name. [`extract`] lower cases names in
    /// place, so ordering is case-insensitive as required by the specs.
    #[derive(Debug)]
    pub(crate) struct LineInfo<'de> {
        pub field_name: ByteStrMut<'de>,
        pub field_value: ByteStrMut<'de>,
    }

    impl PartialEq for LineInfo<'_> {
        fn eq(&self, other: &Self) -> bool {
            self.field_name == other.field_name
        }
    }

    impl Eq for LineInfo<'_> {}

    impl PartialOrd for LineInfo<'_> {
        fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
            Some(self.cmp(other))
        }
    }

    impl Ord for LineInfo<'_> {
        fn cmp(&self, other: &Self) -> std::cmp::Ordering {
            self.field_name.cmp(&other.field_name)
        }
    }

    pub(crate) fn extract<A: Allocator>(
        mut bytes: &mut [u8],
        alloc: A,
    ) -> Result<Vec<LineInfo<'_>, A>, Error> {
        let mut info = Vec::new_in(alloc);

        while !bytes.is_empty() && !bytes.starts_with(crate::constants::CRLF) {
            // Only the positions of the delimiters are needed, and the immutable borrows which
            // produce them end before any of the mutable splits below, so no iterator ever has to
            // survive a split of the backing buffer.
            let Some(crlf) = memchr::memmem::find(bytes, crate::constants::CRLF) else {
                return Err(Error::MissingCRLFDelimiter);
            };

            // Split off the current line (without its CRLF) and whatever remains after it.
            let (line_and_crlf, rest) = bytes.split_at_mut(crlf + crate::constants::CRLF.len());
            let (line, _) = line_and_crlf.split_at_mut(crlf);

            let Some(delim) = memchr::memchr(b':', line) else {
                return Err(Error::MissingFieldDelimiter);
            };

            if delim == 0 {
                return Err(Error::MissingFieldName);
            }

            if let Some(c) = validate::is_legal_header_name(&line[..delim]) {
                return Err(Error::InvalidFieldName(c));
            }

            let (name, value_and_colon) = line.split_at_mut(delim);
            let (_, value) = value_and_colon.split_at_mut(1);

            // Field names are case-insensitive, so they are lower cased in place as part of
            // sanitization. This also makes the ordering imposed by `Ord` case-insensitive.
            name.make_ascii_lowercase();

            info.push(LineInfo {
                field_name: name.into(),
                field_value: value.into(),
            });

            bytes = rest;
        }

        Ok(info)
    }

    pub(crate) fn sort<'de, A: Allocator>(
        info: &mut [LineInfo<'de>],
        alloc: A,
    ) -> Result<(), Error> {
        // Copied from glidesort's `glidesort_alloc_size`. We use 0 instead of SMALL_SORT (48) as
        // glidesort does not allocate for small array sizes.
        let n = info.len();
        let tlen = core::mem::size_of::<std::mem::MaybeUninit<LineInfo<'de>>>();
        let full_allowed = n.min(1024 * 1024 / tlen);
        let half_allowed = (n / 2).min(1024 * 1024 * 1024 / tlen);
        let eighth_allowed = n / 8;
        let size = full_allowed.max(half_allowed).max(eighth_allowed).max(0);

        // Keeps control of allocation by handling a custom scratch buffer to glidesort. This is
        // mostly done to support static allocation via custom memory arenas.
        let mut scratch = Vec::<std::mem::MaybeUninit<LineInfo<'de>>, A>::new_in(alloc);

        match scratch.try_reserve_exact(size) {
            Ok(_) => Ok(glidesort::sort_with_buffer(info, &mut scratch)),
            Err(_) => Err(Error::OOM),
        }
    }
}

/// Header field validation logic.
pub(crate) mod validate {
    use super::*;

    macro_rules! vchar {
        () => {
            0x21..=0x7E
        };
    }

    macro_rules! obs_text {
        () => {
            0x80..=0xFF
        };
    }

    macro_rules! field_vchar {
        () => {
            vchar!() | obs_text!()
        };
    }

    macro_rules! quoted_pair {
        () => {
            b'\t' | b' ' | vchar!() | obs_text!()
        };
    }

    macro_rules! tchar {
        () => {
            b'!'
            | b'#'
            | b'$'
            | b'%'
            | b'&'
            | b'\''
            | b'*'
            | b'+'
            | b'-'
            | b'.'
            | b'^'
            | b'_'
            | b'`'
            | b'|'
            | b'~'
            | b'0'..=b'9'
            | b'a'..=b'z'
            | b'A'..=b'Z'
        };
    }

    /// HTTP header field names can be made up of any visible ASCII character (VCHAR), except for
    /// delimiters (DQUOTE and "(),/:;<=>?@[\]{}").
    ///
    /// # ABNF
    ///
    /// ```text
    /// field-name     = token
    ///
    /// token          = 1*tchar
    ///
    /// tchar          = "!" / "#" / "$" / "%" / "&" / "'" / "*"
    ///                / "+" / "-" / "." / "^" / "_" / "`" / "|" / "~"
    ///                / DIGIT / ALPHA
    ///                ; any VCHAR, except delimiters
    /// ```
    ///
    /// See [RFC9110] for more information.
    ///
    /// [RFC9110]: https://www.rfc-editor.org/info/rfc9110/#section-5.6.2
    pub(crate) fn is_legal_header_name(bytes: &[u8]) -> Option<char> {
        for c in bytes {
            if !matches!(c, tchar!(),) {
                return Some(char::from(*c));
            }
        }

        None
    }

    /// HTTP header single field value elements cannot start nor end with any OWS, even when quoted,
    /// and their inner bodies can be any combination of OWS and VCHAR.
    ///
    /// # ABNF
    ///
    /// ```text
    /// field-value    = *field-content
    /// field-content  = field-vchar
    ///                  [ 1*( SP / HTAB / field-vchar ) field-vchar ]
    /// field-vchar    = VCHAR / obs-text
    /// obs-text       = %x80-FF
    /// ```
    pub(crate) fn is_legal_header_element(bytes: &[u8]) -> Option<char> {
        if bytes.is_empty() {
            return None;
        }

        if !matches!(bytes[0], field_vchar!()) {
            return Some(char::from(bytes[0]));
        }

        if bytes.len() > 1 {
            for c in &bytes[1..bytes.len() - 1] {
                #[allow(clippy::unnested_or_patterns)]
                if !matches!(c, field_vchar!() | b' ' | b'\t') {
                    return Some(char::from(*c));
                }
            }
        }

        if !matches!(bytes[bytes.len() - 1], field_vchar!()) {
            return Some(char::from(bytes[bytes.len() - 1]));
        }

        None
    }

    /// Checks for invalid quoted pairs.
    ///
    /// Since quotes are then checked against a field value element, we don't check the validity of
    /// each individual character here since that will be done by [`is_legal_header_element`].
    pub(crate) fn is_legal_header_quote(bytes: &[u8]) -> Option<char> {
        let mut iter = bytes.iter();
        while let Some(c) = iter.next() {
            if c == &b'\\' {
                match iter.next() {
                    Some(quoted_pair!()) => (),
                    Some(next) => return Some(char::from(*next)),
                    None => unreachable!(
                        "empty quoted pairs are not possible as the parser does not count \\\" as \
                         a quote delimiter"
                    ),
                }
            }
        }

        None
    }

    /// Header field value parameter keys and values can be composed of any combination of `tchar`s
    /// (that is to say, any visible ASCII character except for delimiters), as long as they are non-empty.
    pub(crate) fn is_legal_header_parameter(bytes: &[u8]) -> Option<char> {
        for c in bytes {
            if !matches!(c, tchar!()) {
                return Some(char::from(*c));
            }
        }

        None
    }

    /// '\' is not a legal `tchar`, so we have to fuse field parameter checks and quote pair checks
    /// into a single function so they don't interfere with each other, otherwise this would cause a
    /// parsing error as `\` is not normally a valid character in a header parameter.
    pub(crate) fn is_legal_header_parameter_quote(bytes: &[u8]) -> Option<Error> {
        let mut iter = bytes.iter();
        while let Some(c) = iter.next() {
            if c == &b'\\' {
                match iter.next() {
                    Some(quoted_pair!()) => continue,
                    Some(next) => {
                        return Some(Error::InvalidEscapeSequence(char::from(*next)));
                    },
                    None => unreachable!(
                        "empty quoted pairs are not possible as the parser does not count \\\" as \
                         a quote delimiter"
                    ),
                }
            }

            if !matches!(c, tchar!()) {
                return Some(Error::InvalidFieldParameter(char::from(*c)));
            }
        }

        None
    }

    pub(crate) fn is_legal_header_parameter_value(mut val: &mut [u8]) -> Result<&mut [u8], Error> {
        val = ows::skip_ows_trailing(val);

        if val.is_empty() {
            return Err(Error::MissingParameterValue);
        }

        if val[0] == b'"' {
            let Some(closing_quote) = quote::next_quote_valid(val, 1) else {
                return Err(Error::MissingClosingQuote);
            };

            if closing_quote != val.len() - 1 {
                return Err(Error::LeftoverBytes);
            }

            // Value can once again be empty after unquoting
            val = &mut val[1..closing_quote];
            if val.is_empty() {
                return Err(Error::MissingParameterValue);
            }

            if let Some(err) = is_legal_header_parameter_quote(val) {
                return Err(err);
            }

            let unpaired = quote::decode_quoted_pairs(val);
            val = &mut val[..unpaired];
        } else {
            if let Some(c) = is_legal_header_parameter(val) {
                return Err(Error::InvalidFieldParameter(char::from(c)));
            }
        }

        Ok(val)
    }
}

pub(crate) mod quote {
    pub(crate) fn next_quote_valid(bytes: &[u8], offset: usize) -> Option<usize> {
        let quotes = memchr::memchr_iter(b'"', &bytes[offset..]);
        for quote in quotes {
            if quote == 0 || bytes[offset + quote - 1] != b'\\' {
                return Some(quote + offset);
            }
        }

        None
    }

    pub(crate) fn next_unquoted(c: u8, bytes: &[u8]) -> Option<usize> {
        let mut from = 0;

        while let Some(pos_delimiter) = memchr::memchr(c, &bytes[from..]) {
            if let Some(pos_quote_open) = next_quote_valid(bytes, from)
                && let Some(pos_quote_close) = next_quote_valid(bytes, pos_quote_open + 1)
                && pos_quote_open < pos_delimiter
                && pos_delimiter < pos_quote_close
            {
                from = pos_quote_close + 1;
                continue;
            }

            return Some(pos_delimiter);
        }

        None
    }

    pub(crate) fn decode_quoted_pairs(bytes: &mut [u8]) -> usize {
        let mut from = 0;
        let mut len = bytes.len();

        while let Some(n) = memchr::memchr(b'\\', &bytes[from..]) {
            bytes.copy_within(from + n + 1..len, from + n);
            from += n + 1;
            len -= 1;
        }

        len
    }
}

pub(crate) mod ows {
    #[inline]
    pub(crate) fn skip_ows_all(bytes: &mut [u8]) -> &mut [u8] {
        skip_ows_trailing(skip_ows_leading(bytes))
    }

    #[inline]
    pub(crate) fn skip_ows_leading(bytes: &mut [u8]) -> &mut [u8] {
        let mut start = 0;
        while start < bytes.len() && crate::constants::OWS.contains(&bytes[start]) {
            start += 1;
        }

        &mut bytes[start..]
    }

    #[inline]
    // TODO: make this return a start index instead
    pub(crate) fn skip_ows_leading_immut(bytes: &[u8]) -> &[u8] {
        let mut start = 0;
        while start < bytes.len() && crate::constants::OWS.contains(&bytes[start]) {
            start += 1;
        }

        &bytes[start..]
    }

    #[inline]
    pub(crate) fn skip_ows_trailing(bytes: &mut [u8]) -> &mut [u8] {
        let mut stop = bytes.len();
        while stop > 0 && crate::constants::OWS.contains(&bytes[stop - 1]) {
            stop -= 1;
        }

        &mut bytes[..stop]
    }
}

pub(crate) mod identifier {
    use super::*;

    #[inline]
    pub(crate) fn normalize_in<A: Allocator + Copy>(
        identifier: &'static str,
        backing: &mut Vec<u8, A>,
    ) -> Result<(), Error> {
        let bytes = identifier.as_bytes();

        if backing.try_reserve(bytes.len()).is_err() {
            return Err(Error::OOM);
        }

        backing.extend(bytes);
        backing.make_ascii_lowercase();

        for sep in memchr::memchr_iter(b'_', bytes) {
            backing[sep] = b'-';
        }

        Ok(())
    }
}

#[cfg(test)]
mod test {
    use http_alloc::prelude::*;
    use macro_util::prelude::*;

    use super::*;

    #[test]
    fn info() {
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
        let mut info = info::extract(&mut lines, &alloc).unwrap();

        // Field names are lower cased in place, values are left untouched.
        assert_utf8_eq!(info[0].field_name.as_ref(), b"content-type");
        assert_utf8_eq!(info[0].field_value.as_ref(), b" text/plain");
        assert_utf8_eq!(info[1].field_name.as_ref(), b"example-dates");
        assert_utf8_eq!(info[1].field_value.as_ref(), b" \"Sat, 04 May 1996\"");
        assert_utf8_eq!(info[2].field_name.as_ref(), b"example-list");
        assert_utf8_eq!(info[2].field_value.as_ref(), b" 1, 2, 3");
        assert_utf8_eq!(info[3].field_name.as_ref(), b"content-length");
        assert_utf8_eq!(info[3].field_value.as_ref(), b" 3");
        assert_utf8_eq!(info[4].field_name.as_ref(), b"example-list");
        assert_utf8_eq!(info[4].field_value.as_ref(), b" 4, 5, 6");
        assert_utf8_eq!(info[5].field_name.as_ref(), b"example-dates");
        assert_utf8_eq!(info[5].field_value.as_ref(), b" \"Wed, 14 Sep 2005\"");

        info::sort(&mut info, &alloc).unwrap();

        // Sorted by lower cased field name; glidesort is stable, so lines with equal names keep
        // their original relative order.
        assert_utf8_eq!(info[0].field_name.as_ref(), b"content-length");
        assert_utf8_eq!(info[0].field_value.as_ref(), b" 3");
        assert_utf8_eq!(info[1].field_name.as_ref(), b"content-type");
        assert_utf8_eq!(info[1].field_value.as_ref(), b" text/plain");
        assert_utf8_eq!(info[2].field_name.as_ref(), b"example-dates");
        assert_utf8_eq!(info[2].field_value.as_ref(), b" \"Sat, 04 May 1996\"");
        assert_utf8_eq!(info[3].field_name.as_ref(), b"example-dates");
        assert_utf8_eq!(info[3].field_value.as_ref(), b" \"Wed, 14 Sep 2005\"");
        assert_utf8_eq!(info[4].field_name.as_ref(), b"example-list");
        assert_utf8_eq!(info[4].field_value.as_ref(), b" 1, 2, 3");
        assert_utf8_eq!(info[5].field_name.as_ref(), b"example-list");
        assert_utf8_eq!(info[5].field_value.as_ref(), b" 4, 5, 6");
    }

    #[test]
    fn quoted_pair_decode() {
        let mut input = *b"\\\"el\\ement\\\"";
        let n = quote::decode_quoted_pairs(&mut input);

        assert_eq!(n, input.len() - 3);
        assert_utf8_eq!(&input[..n], b"\"element\"");
    }
}

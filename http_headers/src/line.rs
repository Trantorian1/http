use macro_util::prelude::*;

use super::bytestr::*;
use super::error::*;
use super::sanitize::*;

/// Header section parser.
///
/// # Specs
///
/// See the HTTP field format as described in [section 5] of [RFC9110], HTTP Semantics.
///
/// Parsing is implemented as an iterator over each header field line which allows it to remain
/// allocation-free and zero-copy, though some minimal mutation of the underlying buffer might still
/// take place for sanitization purposes, such as header field name lower casing and quote pair
/// decoding.
///
/// Keep in mind that the parser will hand back **raw network bytes** which may or may not be safe
/// for consumption into a [`str`] or other types. Use with caution and make sure to perform your
/// own validation logic on top!
///
/// [section 5]: https://www.rfc-editor.org/rfc/rfc9110.html#name-fields
/// [RFC9110]: https://www.rfc-editor.org/rfc/rfc9110.html
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Headers<'de, A: std::alloc::Allocator> {
    info: Vec<info::LineInfo<'de>, A>,
    idx: usize,
}

impl<'de, A: std::alloc::Allocator> Headers<'de, A> {
    /// Initializes a new parser with the extracted header lines to be processed.
    #[must_use]
    pub(crate) fn new(info: Vec<info::LineInfo<'de>, A>) -> Self {
        Self { info, idx: 0 }
    }

    pub(crate) fn next_key(&mut self) -> Result<Option<ByteStrMut<'de>>, Error> {
        if self.idx >= self.info.len() {
            return Ok(None);
        }

        // The field name is taken out of the line info, leaving an empty slice behind: every line
        // is read at most once, as `next_value_seed` always follows a `next_key_seed` call.
        Ok(Some(self.info[self.idx].field_name.take()))
    }

    pub(crate) fn next_val(&mut self) -> HeaderList<'de> {
        assert_le!(self.idx, self.info.len());

        let field_value = self.info[self.idx].field_value.take();
        self.idx += 1;

        HeaderList::new(field_value.0)
    }
}

/// Header field value list parser.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct HeaderList<'de> {
    bytes: Option<ByteStrMut<'de>>,
    entries: usize,
    is_empty: bool,
}

impl<'de> HeaderList<'de> {
    /// Initializes a new header [`Value`] list iterator with the provided content.
    #[must_use]
    pub(crate) fn new(bytes: &'de mut [u8]) -> Self {
        Self {
            bytes: Some(ows::skip_ows_leading(bytes).into()),
            entries: 0,
            is_empty: true,
        }
    }

    pub(crate) fn is_seq(&self) -> bool {
        if let Some(ByteStrMut(bytes)) = &self.bytes {
            if quote::next_unquoted(b',', bytes).is_some() {
                return true;
            }
        }

        false
    }

    pub(crate) fn next_val(
        &mut self,
    ) -> Result<Option<(ByteStrMut<'de>, HeaderParameters<'de, '_>)>, Error> {
        let bytes = match self.bytes.take() {
            // Empty list checks
            Some(ByteStrMut([])) | None => {
                return if self.is_empty && self.entries > 0 {
                    Err(Error::EmptyList)
                } else {
                    Ok(None)
                };
            },

            Some(ByteStrMut(bytes)) => bytes,
        };

        let (element, parameters, remaining) = match bytes[0] {
            // Quoted Element
            b'"' => {
                let Some(pos_quote) = quote::next_quote_valid(bytes, 1) else {
                    return Err(Error::MissingClosingQuote);
                };

                let pos_unquoted = pos_quote + 1;
                let (pos_segment, skip_segment) =
                    match quote::next_unquoted(b',', &bytes[pos_unquoted..]) {
                        Some(n) => (pos_unquoted + n, 1),
                        None => (bytes.len(), 0),
                    };

                let (pos_parameters, skip_parameters) =
                    match quote::next_unquoted(b';', &bytes[..pos_segment]) {
                        Some(n) => (n, 1),
                        None => (pos_segment, 0),
                    };

                let leftover = ows::skip_ows_leading(&mut bytes[pos_unquoted..pos_parameters]);
                if !leftover.is_empty() {
                    return Err(Error::LeftoverBytes);
                }

                let (segment, mut remaining) = bytes.split_at_mut(pos_segment);
                let (mut element, mut parameters) = segment.split_at_mut(pos_parameters);

                element = &mut element[1..pos_quote];
                parameters = &mut parameters[skip_parameters..];
                remaining = ows::skip_ows_leading(&mut remaining[skip_segment..]);

                if let Some(c) = validate::is_legal_header_quote(element) {
                    return Err(Error::InvalidEscapeSequence(c));
                }

                let n = quote::decode_quoted_pairs(element);
                element = &mut element[..n];

                (element, parameters, remaining)
            },
            _ => {
                let (pos_segment, skip_segment) = match quote::next_unquoted(b',', bytes) {
                    Some(n) => (n, 1),
                    None => (bytes.len(), 0),
                };

                let (segment, mut remaining) = bytes.split_at_mut(pos_segment);

                let (pos_parameters, skip_parameters) = match quote::next_unquoted(b';', segment) {
                    Some(n) => (n, 1),
                    None => (segment.len(), 0),
                };

                let (mut element, mut parameters) = segment.split_at_mut(pos_parameters);

                element = ows::skip_ows_all(element);
                parameters = &mut parameters[skip_parameters..];
                remaining = ows::skip_ows_leading(&mut remaining[skip_segment..]);

                (element, parameters, remaining)
            },
        };

        if !element.is_empty() {
            self.is_empty = false;

            if let Some(c) = validate::is_legal_header_element(element) {
                return Err(Error::InvalidFieldValue(c));
            }
        }

        self.bytes = Some(ByteStrMut(remaining));

        Ok(Some((
            ByteStrMut(element),
            HeaderParameters::new(parameters, &mut self.is_empty),
        )))
    }
}

/// Header parameter parser.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct HeaderParameters<'de, 'a> {
    pub(crate) bytes: Option<ByteStrMut<'de>>,
    pub(crate) is_empty: &'a mut bool,
}

impl<'de, 'a> HeaderParameters<'de, 'a> {
    #[must_use]
    pub(crate) fn new(bytes: &'de mut [u8], is_empty: &'a mut bool) -> Self {
        Self {
            bytes: Some(ows::skip_ows_leading(bytes).into()),
            is_empty,
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        if let Some(ByteStrMut(bytes)) = &self.bytes {
            if quote::next_unquoted(b';', bytes).is_some() {
                return false;
            }
        }

        true
    }

    pub(crate) fn next_key(&mut self) -> Result<Option<ByteStrMut<'de>>, Error> {
        loop {
            let bytes = match self.bytes.take() {
                None | Some(ByteStrMut([])) => return Ok(None),
                Some(ByteStrMut(bytes)) => bytes,
            };

            let (pos_parameter, skip) = match quote::next_unquoted(b';', bytes) {
                Some(n) => (n, 1),
                None => (bytes.len(), 0),
            };

            // empty parameters are skipped as otherwise parsing would flag them as invalid
            if ows::skip_ows_leading(&mut bytes[..pos_parameter]).is_empty() {
                self.bytes = Some(ByteStrMut(&mut bytes[skip..]));
                continue;
            }

            let pos_delimiter = match quote::next_unquoted(b'=', bytes) {
                Some(n) => n,
                None => return Err(Error::MissingParameterDelimiter),
            };

            let (key, remaining) = bytes.split_at_mut(pos_delimiter);

            if key.is_empty() {
                return Err(Error::MissingParameterKey);
            }

            if let Some(c) = validate::is_legal_header_parameter(key) {
                return Err(Error::InvalidFieldParameter(c));
            }

            // Parameter names are case-insensitive, so they are lower cased in place as part of
            // sanitization, mirroring how field names are handled by `info::extract`.
            key.make_ascii_lowercase();

            self.bytes = Some(ByteStrMut(&mut remaining[1..]));
            return Ok(Some(ByteStrMut(key)));
        }
    }

    pub(crate) fn next_val(&mut self) -> Result<ByteStr<'de>, Error> {
        assert_ne!(self.bytes, None);

        let Some(ByteStrMut(bytes)) = self.bytes.take() else {
            unreachable!();
        };

        let (pos_parameter, skip) = match quote::next_unquoted(b';', bytes) {
            Some(n) => (n, 1),
            None => (bytes.len(), 0),
        };

        let (mut value, remaining) = bytes.split_at_mut(pos_parameter);
        value = validate::is_legal_header_parameter_value(value)?;

        *self.is_empty = false;

        self.bytes = Some(ByteStrMut(ows::skip_ows_leading(&mut remaining[skip..])));
        Ok(ByteStr(value))
    }
}

#[cfg(test)]
mod test {

    use super::*;

    const ALLOC_SIZE: usize = 4096;

    #[test]
    fn header_line_full() {
        let mut input = *b"Content-Type: text/plain\r\nContent-Length: 3\r\n\r\n";

        let alloc = arena::Arena::new(ALLOC_SIZE).unwrap();
        let info = info::extract(&mut input, &alloc).unwrap();

        let mut lines = Headers::new(info);

        assert_eq!(
            lines.next_key(),
            Ok(Some(ByteStrMut(&mut b"content-type".map(|b| b))))
        );

        macro_util::assert_matches!(lines.next_val(), mut line => {
            macro_util::assert_matches!(line.next_val(), Ok(Some((element, mut parameters))) => {
                assert_eq!(element, b"text/plain");
                assert_eq!(parameters.next_key(), Ok(None));
            });
            assert_eq!(line.next_val(), Ok(None));
        });

        assert_eq!(
            lines.next_key(),
            Ok(Some(ByteStrMut(&mut b"content-length".map(|b| b))))
        );

        macro_util::assert_matches!(lines.next_val(), mut line => {
            macro_util::assert_matches!(line.next_val(), Ok(Some((element, mut parameters))) => {
                assert_eq!(element, b"3");
                assert_eq!(parameters.next_key(), Ok(None));
            });
            assert_eq!(line.next_val(), Ok(None));
        });

        assert_eq!(lines.next_key(), Ok(None));
    }

    #[test]
    fn header_line_empty() {
        let mut input = *b"\r\n";

        let alloc = arena::Arena::new(ALLOC_SIZE).unwrap();
        let info = info::extract(&mut input, &alloc).unwrap();

        let mut lines = Headers::new(info);

        assert_eq!(lines.next_key(), Ok(None));
    }

    #[test]
    fn header_line_err_missing_crlf_delimiter() {
        let mut input = *b"Content-Type: text/plain";

        let alloc = arena::Arena::new(ALLOC_SIZE).unwrap();
        let info = info::extract(&mut input, &alloc);

        assert_eq!(info, Err(Error::MissingCRLFDelimiter));
    }

    #[test]
    fn header_line_err_missing_field_delimiter() {
        let mut input = *b"Content-Type text/plain\r\n\r\n";

        let alloc = arena::Arena::new(ALLOC_SIZE).unwrap();
        let info = info::extract(&mut input, &alloc);

        assert_eq!(info, Err(Error::MissingFieldDelimiter));
    }

    #[test]
    fn header_line_err_missing_field_name() {
        let mut input = *b": text/plain\r\n";

        let alloc = arena::Arena::new(ALLOC_SIZE).unwrap();
        let info = info::extract(&mut input, &alloc);

        assert_eq!(info, Err(Error::MissingFieldName));
    }

    #[test]
    fn header_line_err_invalid_field_name() {
        let mut input = *b"Content=Type: text/plain\r\n";

        let alloc = arena::Arena::new(ALLOC_SIZE).unwrap();
        let info = info::extract(&mut input, &alloc);

        assert_eq!(info, Err(Error::InvalidFieldName('=')));
    }

    #[test]
    fn header_line_err_invalid_field_value_simple() {
        let mut input = *b"Content-Type: text\0plain\r\n\r\n";

        let alloc = arena::Arena::new(ALLOC_SIZE).unwrap();
        let info = info::extract(&mut input, &alloc).unwrap();

        let mut lines = Headers::new(info);

        assert_eq!(
            lines.next_key(),
            Ok(Some(ByteStrMut(&mut b"content-type".map(|b| b)))),
        );

        macro_util::assert_matches!(lines.next_val(), mut line => {
            assert_eq!(line.next_val(), Err(Error::InvalidFieldValue('\0')));
            assert_eq!(line.next_val(), Ok(None));
        });

        assert_eq!(lines.next_key(), Ok(None));
    }

    #[test]
    fn header_line_err_invalid_field_value_quoted() {
        let mut input = *b"Content-Type: \" text/plain\"\r\n\r\n";

        let alloc = arena::Arena::new(ALLOC_SIZE).unwrap();
        let info = info::extract(&mut input, &alloc).unwrap();

        let mut lines = Headers::new(info);

        assert_eq!(
            lines.next_key(),
            Ok(Some(ByteStrMut(&mut b"content-type".map(|b| b)))),
        );

        macro_util::assert_matches!(lines.next_val(), mut line => {
            assert_eq!(line.next_val(), Err(Error::InvalidFieldValue(' ')));
            assert_eq!(line.next_val(), Ok(None));
        });

        assert_eq!(lines.next_key(), Ok(None));
    }

    #[test]
    fn header_line_list() {
        let mut input = *b"Example-Dates: Sat 04 May 1996, Wed 14 Sep 2005\r\n\r\n";

        let alloc = arena::Arena::new(ALLOC_SIZE).unwrap();
        let info = info::extract(&mut input, &alloc).unwrap();

        let mut lines = Headers::new(info);

        assert_eq!(
            lines.next_key(),
            Ok(Some(ByteStrMut(&mut b"example-dates".map(|b| b))))
        );

        macro_util::assert_matches!(lines.next_val(), mut line => {
            macro_util::assert_matches!(line.next_val(), Ok(Some((element, mut parameters))) => {
                assert_eq!(element, b"Sat 04 May 1996");
                assert_eq!(parameters.next_key(), Ok(None));
            });

            macro_util::assert_matches!(line.next_val(), Ok(Some((element, mut parameters))) => {
                assert_eq!(element, b"Wed 14 Sep 2005");
                assert_eq!(parameters.next_key(), Ok(None));
            });

            assert_eq!(line.next_val(), Ok(None));
        });

        assert_eq!(lines.next_key(), Ok(None));
    }

    #[test]
    fn header_line_err_empty_list_delimiter_single() {
        let mut input = *b"Example-List: ,\r\n\r\n";

        let alloc = arena::Arena::new(ALLOC_SIZE).unwrap();
        let info = info::extract(&mut input, &alloc).unwrap();

        let mut lines = Headers::new(info);

        assert_eq!(
            lines.next_key(),
            Ok(Some(ByteStrMut(&mut b"example-list".map(|b| b))))
        );

        macro_util::assert_matches!(lines.next_val(), mut line => {
            macro_util::assert_matches!(line.next_val(), Ok(Some((element, mut parameters))) => {
                assert_eq!(element, []);
                assert_eq!(parameters.next_key(), Ok(None));
            });
            assert_eq!(line.next_val(), Ok(None));
        });

        assert_eq!(lines.next_key(), Ok(None));
    }

    #[test]
    fn header_line_err_empty_list_delimiter_multiple() {
        let mut input = *b"Example-List: ,   , \r\n\r\n";

        let alloc = arena::Arena::new(ALLOC_SIZE).unwrap();
        let info = info::extract(&mut input, &alloc).unwrap();

        let mut lines = Headers::new(info);

        assert_eq!(
            lines.next_key(),
            Ok(Some(ByteStrMut(&mut b"example-list".map(|b| b))))
        );

        macro_util::assert_matches!(lines.next_val(), mut line => {
            macro_util::assert_matches!(line.next_val(), Ok(Some((element, mut parameters))) => {
                assert_eq!(element, []);
                assert_eq!(parameters.next_key(), Ok(None));
            });

            macro_util::assert_matches!(line.next_val(), Ok(Some((element, mut parameters))) => {
                assert_eq!(element, []);
                assert_eq!(parameters.next_key(), Ok(None));
            });

            assert_eq!(line.next_val(), Ok(None));
        });

        assert_eq!(lines.next_key(), Ok(None));
    }

    #[test]
    fn header_line_err_empty_list_delimiter_quoted() {
        let mut input = *b"Example-List: \"\",  \"\"\t, \"\"   \r\n\r\n";

        let alloc = arena::Arena::new(ALLOC_SIZE).unwrap();
        let info = info::extract(&mut input, &alloc).unwrap();

        let mut lines = Headers::new(info);

        assert_eq!(
            lines.next_key(),
            Ok(Some(ByteStrMut(&mut b"example-list".map(|b| b))))
        );

        macro_util::assert_matches!(lines.next_val(), mut line => {
            macro_util::assert_matches!(line.next_val(), Ok(Some((element, mut parameters))) => {
                assert_eq!(element, []);
                assert_eq!(parameters.next_key(), Ok(None));
            });

            macro_util::assert_matches!(line.next_val(), Ok(Some((element, mut parameters))) => {
                assert_eq!(element, []);
                assert_eq!(parameters.next_key(), Ok(None));
            });

            macro_util::assert_matches!(line.next_val(), Ok(Some((element, mut parameters))) => {
                assert_eq!(element, []);
                assert_eq!(parameters.next_key(), Ok(None));
            });

            assert_eq!(line.next_val(), Ok(None));
        });

        assert_eq!(lines.next_key(), Ok(None));
    }

    #[test]
    fn header_line_parameters_simple() {
        let mut input =
            *b"Content-Type: multipart/form-data; boundary=7MA4YWxk; charset=utf-8\r\n\r\n";

        let alloc = arena::Arena::new(ALLOC_SIZE).unwrap();
        let info = info::extract(&mut input, &alloc).unwrap();

        let mut lines = Headers::new(info);

        assert_eq!(
            lines.next_key(),
            Ok(Some(ByteStrMut(&mut b"content-type".map(|b| b))))
        );

        macro_util::assert_matches!(lines.next_val(), mut line => {
            macro_util::assert_matches!(line.next_val(), Ok(Some((element, mut parameters))) => {
                assert_eq!(element, b"multipart/form-data");

                assert_eq!(parameters.next_key(), Ok(Some(ByteStrMut(&mut b"boundary".map(|b| b)))));
                assert_eq!(parameters.next_val(), Ok(ByteStr(b"7MA4YWxk")));

                assert_eq!(parameters.next_key(), Ok(Some(ByteStrMut(&mut b"charset".map(|b| b)))));
                assert_eq!(parameters.next_val(), Ok(ByteStr(b"utf-8")));

                assert_eq!(parameters.next_key(), Ok(None));
            });

            assert_eq!(line.next_val(), Ok(None));
        });

        assert_eq!(lines.next_key(), Ok(None));
    }

    #[test]
    fn header_line_parameters_lower_cased_keys() {
        let mut input =
            *b"Content-Type: multipart/form-data; BOUNDARY=7MA4YWxk; Charset=utf-8\r\n\r\n";

        let alloc = arena::Arena::new(ALLOC_SIZE).unwrap();
        let info = info::extract(&mut input, &alloc).unwrap();

        let mut lines = Headers::new(info);

        assert_eq!(
            lines.next_key(),
            Ok(Some(ByteStrMut(&mut b"content-type".map(|b| b))))
        );

        macro_util::assert_matches!(lines.next_val(), mut line => {
            macro_util::assert_matches!(line.next_val(), Ok(Some((element, mut parameters))) => {
                assert_eq!(element, b"multipart/form-data");

                // Parameter names are lower cased in place by the parser, values are left
                // untouched.
                assert_eq!(parameters.next_key(), Ok(Some(ByteStrMut(&mut b"boundary".map(|b| b)))));
                assert_eq!(parameters.next_val(), Ok(ByteStr(b"7MA4YWxk")));

                assert_eq!(parameters.next_key(), Ok(Some(ByteStrMut(&mut b"charset".map(|b| b)))));
                assert_eq!(parameters.next_val(), Ok(ByteStr(b"utf-8")));

                assert_eq!(parameters.next_key(), Ok(None));
            });

            assert_eq!(line.next_val(), Ok(None));
        });

        assert_eq!(lines.next_key(), Ok(None));
    }

    #[test]
    fn header_line_parameters_fuck_me() {
        let mut input = *b"\
            Accept:    text/*;q=0.3\
                , text/plain;q=0.7;; \t  ;\
                , text/plain;   format=flowed\
                ,text/plain;   \tformat=fixed;q=0.4, */*  ;    q=0.5\t\t\t\t\r\n\
            \r\n\
        ";

        let alloc = arena::Arena::new(ALLOC_SIZE).unwrap();
        let info = info::extract(&mut input, &alloc).unwrap();

        let mut lines = Headers::new(info);

        assert_eq!(
            lines.next_key(),
            Ok(Some(ByteStrMut(&mut b"accept".map(|b| b))))
        );

        macro_util::assert_matches!(lines.next_val(), mut list => {
            macro_util::assert_matches!(list.next_val(), Ok(Some((element, mut parameters))) => {
                assert_eq!(element, b"text/*");

                assert_eq!(parameters.next_key(), Ok(Some(ByteStrMut(&mut b"q".map(|b| b)))));
                assert_eq!(parameters.next_val(), Ok(ByteStr(b"0.3")));

                assert_eq!(parameters.next_key(), Ok(None));
            });

            macro_util::assert_matches!(list.next_val(), Ok(Some((element, mut parameters))) => {
                assert_eq!(element, b"text/plain");

                assert_eq!(parameters.next_key(), Ok(Some(ByteStrMut(&mut b"q".map(|b| b)))));
                assert_eq!(parameters.next_val(), Ok(ByteStr(b"0.7")));

                assert_eq!(parameters.next_key(), Ok(None));
            });

            macro_util::assert_matches!(list.next_val(), Ok(Some((element, mut parameters))) => {
                assert_eq!(element, b"text/plain");

                assert_eq!(parameters.next_key(), Ok(Some(ByteStrMut(&mut b"format".map(|b| b)))));
                assert_eq!(parameters.next_val(), Ok(ByteStr(b"flowed")));

                assert_eq!(parameters.next_key(), Ok(None));
            });

            macro_util::assert_matches!(list.next_val(), Ok(Some((element, mut parameters))) => {
                assert_eq!(element, b"text/plain");

                assert_eq!(parameters.next_key(), Ok(Some(ByteStrMut(&mut b"format".map(|b| b)))));
                assert_eq!(parameters.next_val(), Ok(ByteStr(b"fixed")));

                assert_eq!(parameters.next_key(), Ok(Some(ByteStrMut(&mut b"q".map(|b| b)))));
                assert_eq!(parameters.next_val(), Ok(ByteStr(b"0.4")));

                assert_eq!(parameters.next_key(), Ok(None));
            });

            macro_util::assert_matches!(list.next_val(), Ok(Some((element, mut parameters))) => {
                assert_eq!(element, b"*/*");

                assert_eq!(parameters.next_key(), Ok(Some(ByteStrMut(&mut b"q".map(|b| b)))));
                assert_eq!(parameters.next_val(), Ok(ByteStr(b"0.5")));

                assert_eq!(parameters.next_key(), Ok(None));
            });

            assert_eq!(list.next_val(), Ok(None));
        });

        assert_eq!(lines.next_key(), Ok(None));
    }

    #[test]
    fn header_line_parameters_err_missing_parameter_delimiter() {
        let mut input = *b"Content-Type: ;boundary7MA4YWxk\r\n\r\n";

        let alloc = arena::Arena::new(ALLOC_SIZE).unwrap();
        let info = info::extract(&mut input, &alloc).unwrap();

        let mut lines = Headers::new(info);

        assert_eq!(
            lines.next_key(),
            Ok(Some(ByteStrMut(&mut b"content-type".map(|b| b))))
        );

        macro_util::assert_matches!(lines.next_val(), mut line => {
            macro_util::assert_matches!(line.next_val(), Ok(Some((element, mut parameters))) => {
                assert_eq!(element, []);

                assert_eq!(parameters.next_key(), Err(Error::MissingParameterDelimiter));
                assert_eq!(parameters.next_key(), Ok(None));
            });

            assert_eq!(line.next_val(), Ok(None));
        });

        assert_eq!(lines.next_key(), Ok(None));
    }

    #[test]
    fn header_line_parameters_err_missing_parameter_key() {
        let mut input = *b"Content-Type: ;=7MA4YWxk\r\n\r\n";

        let alloc = arena::Arena::new(ALLOC_SIZE).unwrap();
        let info = info::extract(&mut input, &alloc).unwrap();

        let mut lines = Headers::new(info);

        assert_eq!(
            lines.next_key(),
            Ok(Some(ByteStrMut(&mut b"content-type".map(|b| b))))
        );

        macro_util::assert_matches!(lines.next_val(), mut line => {
            macro_util::assert_matches!(line.next_val(), Ok(Some((element, mut parameters))) => {
                assert_eq!(element, []);

                assert_eq!(parameters.next_key(), Err(Error::MissingParameterKey));
                assert_eq!(parameters.next_key(), Ok(None));
            });

            assert_eq!(line.next_val(), Ok(None));
        });

        assert_eq!(lines.next_key(), Ok(None));
    }

    #[test]
    fn header_line_parameters_err_missing_parameter_value() {
        let mut input = *b"Content-Type: ;boundary=\r\n\r\n";

        let alloc = arena::Arena::new(ALLOC_SIZE).unwrap();
        let info = info::extract(&mut input, &alloc).unwrap();

        let mut lines = Headers::new(info);

        assert_eq!(
            lines.next_key(),
            Ok(Some(ByteStrMut(&mut b"content-type".map(|b| b))))
        );

        macro_util::assert_matches!(lines.next_val(), mut line => {
            macro_util::assert_matches!(line.next_val(), Ok(Some((element, mut parameters))) => {
                assert_eq!(element, []);

                assert_eq!(parameters.next_key(), Ok(Some(ByteStrMut(&mut b"boundary".map(|b| b)))));
                assert_eq!(parameters.next_val(), Err(Error::MissingParameterValue));

                assert_eq!(parameters.next_key(), Ok(None));
            });

            assert_eq!(line.next_val(), Ok(None));
        });

        assert_eq!(lines.next_key(), Ok(None));
    }

    #[test]
    fn header_line_parameters_err_invalid_parameter_key() {
        let mut input = *b"Content-Type: ;bo\0undary=7ma4ywxk\r\n\r\n";

        let alloc = arena::Arena::new(ALLOC_SIZE).unwrap();
        let info = info::extract(&mut input, &alloc).unwrap();

        let mut lines = Headers::new(info);

        assert_eq!(
            lines.next_key(),
            Ok(Some(ByteStrMut(&mut b"content-type".map(|b| b))))
        );

        macro_util::assert_matches!(lines.next_val(), mut line => {
            macro_util::assert_matches!(line.next_val(), Ok(Some((element, mut parameters))) => {
                assert_eq!(element, []);

                assert_eq!(parameters.next_key(), Err(Error::InvalidFieldParameter('\0')));
                assert_eq!(parameters.next_key(), Ok(None));
            });

            assert_eq!(line.next_val(), Ok(None));
        });

        assert_eq!(lines.next_key(), Ok(None));
    }

    #[test]
    fn header_line_parameters_err_invalid_parameter_value() {
        let mut input = *b"Content-Type: ;boundary=7ma\04ywxk\r\n\r\n";

        let alloc = arena::Arena::new(ALLOC_SIZE).unwrap();
        let info = info::extract(&mut input, &alloc).unwrap();

        let mut lines = Headers::new(info);

        assert_eq!(
            lines.next_key(),
            Ok(Some(ByteStrMut(&mut b"content-type".map(|b| b))))
        );

        macro_util::assert_matches!(lines.next_val(), mut line => {
            macro_util::assert_matches!(line.next_val(), Ok(Some((element, mut parameters))) => {
                assert_eq!(element, []);

                assert_eq!(parameters.next_key(), Ok(Some(ByteStrMut(&mut b"boundary".map(|b| b)))));
                assert_eq!(parameters.next_val(), Err(Error::InvalidFieldParameter('\0')));

                assert_eq!(parameters.next_key(), Ok(None));
            });

            assert_eq!(line.next_val(), Ok(None));
        });

        assert_eq!(lines.next_key(), Ok(None));
    }

    #[test]
    fn header_line_quoted_element_simple() {
        let mut input = *b"Example-Dates: \"Sat, 04 May 1996\"\r\n\r\n";

        let alloc = arena::Arena::new(ALLOC_SIZE).unwrap();
        let info = info::extract(&mut input, &alloc).unwrap();

        let mut lines = Headers::new(info);

        assert_eq!(
            lines.next_key(),
            Ok(Some(ByteStrMut(&mut b"example-dates".map(|b| b))))
        );

        macro_util::assert_matches!(lines.next_val(), mut line => {
            macro_util::assert_matches!(line.next_val(), Ok(Some((element, mut parameters))) => {
                assert_eq!(element, b"Sat, 04 May 1996");
                assert_eq!(parameters.next_key(), Ok(None));
            });
            assert_eq!(line.next_val(), Ok(None));
        });

        assert_eq!(lines.next_key(), Ok(None));
    }

    #[test]
    fn header_line_quoted_element_empty() {
        let mut input = *b"Example-Dates: \"\"\r\n\r\n";

        let alloc = arena::Arena::new(ALLOC_SIZE).unwrap();
        let info = info::extract(&mut input, &alloc).unwrap();

        let mut lines = Headers::new(info);

        assert_eq!(
            lines.next_key(),
            Ok(Some(ByteStrMut(&mut b"example-dates".map(|b| b))))
        );

        macro_util::assert_matches!(lines.next_val(), mut line => {
            macro_util::assert_matches!(line.next_val(), Ok(Some((element, mut parameters))) => {
                assert_eq!(element, []);
                assert_eq!(parameters.next_key(), Ok(None));
            });
            assert_eq!(line.next_val(), Ok(None));
        });

        assert_eq!(lines.next_key(), Ok(None));
    }

    #[test]
    fn header_line_quoted_list_simple() {
        let mut input = *b"Example-Dates: \"Sat, 04 May 1996\", \"Wed, 14 Sep 2005\"\r\n\r\n";

        let alloc = arena::Arena::new(ALLOC_SIZE).unwrap();
        let info = info::extract(&mut input, &alloc).unwrap();

        let mut lines = Headers::new(info);

        assert_eq!(
            lines.next_key(),
            Ok(Some(ByteStrMut(&mut b"example-dates".map(|b| b))))
        );

        macro_util::assert_matches!(lines.next_val(), mut line => {
            macro_util::assert_matches!(line.next_val(), Ok(Some((element, mut parameters))) => {
                assert_eq!(element, b"Sat, 04 May 1996");
                assert_eq!(parameters.next_key(), Ok(None));
            });

            macro_util::assert_matches!(line.next_val(), Ok(Some((element, mut parameters))) => {
                assert_eq!(element, b"Wed, 14 Sep 2005");
                assert_eq!(parameters.next_key(), Ok(None));
            });

            assert_eq!(line.next_val(), Ok(None));
        });

        assert_eq!(lines.next_key(), Ok(None));
    }

    #[test]
    fn header_line_quoted_list_empty_element() {
        let mut input = *b"Example-Dates: \"Sat, 04 May 1996\", \"\"\r\n\r\n";

        let alloc = arena::Arena::new(ALLOC_SIZE).unwrap();
        let info = info::extract(&mut input, &alloc).unwrap();

        let mut lines = Headers::new(info);

        assert_eq!(
            lines.next_key(),
            Ok(Some(ByteStrMut(&mut b"example-dates".map(|b| b))))
        );

        macro_util::assert_matches!(lines.next_val(), mut line => {
            macro_util::assert_matches!(line.next_val(), Ok(Some((element, mut parameters))) => {
                assert_eq!(element, b"Sat, 04 May 1996");
                assert_eq!(parameters.next_key(), Ok(None));
            });

            macro_util::assert_matches!(line.next_val(), Ok(Some((element, mut parameters))) => {
                assert_eq!(element, []);
                assert_eq!(parameters.next_key(), Ok(None));
            });

            assert_eq!(line.next_val(), Ok(None));
        });

        assert_eq!(lines.next_key(), Ok(None));
    }

    #[test]
    fn header_line_quoted_parameter() {
        let mut input = *b"Content-Type: multipart/form-data; boundary=\"7MA4YWxk\"\r\n\r\n";

        let alloc = arena::Arena::new(ALLOC_SIZE).unwrap();
        let info = info::extract(&mut input, &alloc).unwrap();

        let mut lines = Headers::new(info);

        assert_eq!(
            lines.next_key(),
            Ok(Some(ByteStrMut(&mut b"content-type".map(|b| b))))
        );

        macro_util::assert_matches!(lines.next_val(), mut line => {
            macro_util::assert_matches!(line.next_val(), Ok(Some((element, mut parameters))) => {
                assert_eq!(element, b"multipart/form-data");

                assert_eq!(parameters.next_key(), Ok(Some(ByteStrMut(&mut b"boundary".map(|b| b)))));
                assert_eq!(parameters.next_val(), Ok(ByteStr(b"7MA4YWxk")));

                assert_eq!(parameters.next_key(), Ok(None));
            });

            assert_eq!(line.next_val(), Ok(None));
        });

        assert_eq!(lines.next_key(), Ok(None));
    }

    #[test]
    fn header_line_quoted_pair_element() {
        let mut input = *b"Content-Type: \"\\\"text/plain\\\"\"\r\n\r\n";

        let alloc = arena::Arena::new(ALLOC_SIZE).unwrap();
        let info = info::extract(&mut input, &alloc).unwrap();

        let mut lines = Headers::new(info);

        assert_eq!(
            lines.next_key(),
            Ok(Some(ByteStrMut(&mut b"content-type".map(|b| b))))
        );

        macro_util::assert_matches!(lines.next_val(), mut line => {
            macro_util::assert_matches!(line.next_val(), Ok(Some((element, mut parameters))) => {
                assert_eq!(element, b"\"text/plain\"");
                assert_eq!(parameters.next_key(), Ok(None));
            });
            assert_eq!(line.next_val(), Ok(None));
        });

        assert_eq!(lines.next_key(), Ok(None));
    }

    #[test]
    fn header_line_quoted_pair_parameter() {
        let mut input = *b"Content-Type: ; boundary=\"\\\"\\7MA4Y\\Wx\\kTrZu0gW\\\"\"\r\n\r\n";

        let alloc = arena::Arena::new(ALLOC_SIZE).unwrap();
        let info = info::extract(&mut input, &alloc).unwrap();

        let mut lines = Headers::new(info);

        assert_eq!(
            lines.next_key(),
            Ok(Some(ByteStrMut(&mut b"content-type".map(|b| b))))
        );

        macro_util::assert_matches!(lines.next_val(), mut line => {
            macro_util::assert_matches!(line.next_val(), Ok(Some((element, mut parameters))) => {
                assert_eq!(element, []);

                assert_eq!(parameters.next_key(), Ok(Some(ByteStrMut(&mut b"boundary".map(|b| b)))));
                assert_eq!(parameters.next_val(), Ok(ByteStr(b"\"7MA4YWxkTrZu0gW\"")));

                assert_eq!(parameters.next_key(), Ok(None));
            });

            assert_eq!(line.next_val(), Ok(None));
        });

        assert_eq!(lines.next_key(), Ok(None));
    }

    #[test]
    fn header_line_quoted_err_missing_closing_quote_element() {
        let mut input = *b"Content-Type: \"multipart/form-data\r\n\r\n";

        let alloc = arena::Arena::new(ALLOC_SIZE).unwrap();
        let info = info::extract(&mut input, &alloc).unwrap();

        let mut lines = Headers::new(info);

        assert_eq!(
            lines.next_key(),
            Ok(Some(ByteStrMut(&mut b"content-type".map(|b| b))))
        );

        macro_util::assert_matches!(lines.next_val(), mut line => {
            assert_eq!(line.next_val(), Err(Error::MissingClosingQuote));
            assert_eq!(line.next_val(), Ok(None));
        });

        assert_eq!(lines.next_key(), Ok(None));
    }

    #[test]
    fn header_line_quoted_err_missing_closing_quote_parameter() {
        let mut input = *b"Content-Type: multipart/form-data; boundary=\"7MA4YWxk\r\n\r\n";

        let alloc = arena::Arena::new(ALLOC_SIZE).unwrap();
        let info = info::extract(&mut input, &alloc).unwrap();

        let mut lines = Headers::new(info);

        assert_eq!(
            lines.next_key(),
            Ok(Some(ByteStrMut(&mut b"content-type".map(|b| b))))
        );

        macro_util::assert_matches!(lines.next_val(), mut line => {
            macro_util::assert_matches!(line.next_val(), Ok(Some((element, mut parameters))) => {
                assert_eq!(element, b"multipart/form-data");

                assert_eq!(parameters.next_key(), Ok(Some(ByteStrMut(&mut b"boundary".map(|b| b)))));
                assert_eq!(parameters.next_val(), Err(Error::MissingClosingQuote));

                assert_eq!(parameters.next_key(), Ok(None));
            });

            assert_eq!(line.next_val(), Ok(None));
        });

        assert_eq!(lines.next_key(), Ok(None));
    }

    #[test]
    fn header_line_quoted_err_leftover_bytes_element() {
        let mut input = *b"Content-Type: \"multipart\"/form-data\r\n\r\n";

        let alloc = arena::Arena::new(ALLOC_SIZE).unwrap();
        let info = info::extract(&mut input, &alloc).unwrap();

        let mut lines = Headers::new(info);

        assert_eq!(
            lines.next_key(),
            Ok(Some(ByteStrMut(&mut b"content-type".map(|b| b))))
        );

        macro_util::assert_matches!(lines.next_val(), mut line => {
            assert_eq!(line.next_val(), Err(Error::LeftoverBytes));
            assert_eq!(line.next_val(), Ok(None));
        });

        assert_eq!(lines.next_key(), Ok(None));
    }

    #[test]
    fn header_line_quoted_err_leftover_bytes_parameter() {
        let mut input = *b"Content-Type: multipart/form-data; boundary=\"7MA4YWxkTr\"Zu0gW\r\n\r\n";

        let alloc = arena::Arena::new(ALLOC_SIZE).unwrap();
        let info = info::extract(&mut input, &alloc).unwrap();

        let mut lines = Headers::new(info);

        assert_eq!(
            lines.next_key(),
            Ok(Some(ByteStrMut(&mut b"content-type".map(|b| b))))
        );

        macro_util::assert_matches!(lines.next_val(), mut line => {
            macro_util::assert_matches!(line.next_val(), Ok(Some((element, mut parameters))) => {
                assert_eq!(element, b"multipart/form-data");

                assert_eq!(parameters.next_key(), Ok(Some(ByteStrMut(&mut b"boundary".map(|b| b)))));
                assert_eq!(parameters.next_val(), Err(Error::LeftoverBytes));

                assert_eq!(parameters.next_key(), Ok(None));
            });

            assert_eq!(line.next_val(), Ok(None));
        });

        assert_eq!(lines.next_key(), Ok(None));
    }

    #[test]
    fn header_line_quoted_err_missing_parameter_value() {
        let mut input = *b"Content-Type: multipart/form-data; boundary=\"\"\r\n\r\n";

        let alloc = arena::Arena::new(ALLOC_SIZE).unwrap();
        let info = info::extract(&mut input, &alloc).unwrap();

        let mut lines = Headers::new(info);

        assert_eq!(
            lines.next_key(),
            Ok(Some(ByteStrMut(&mut b"content-type".map(|b| b))))
        );

        macro_util::assert_matches!(lines.next_val(), mut line => {
            macro_util::assert_matches!(line.next_val(), Ok(Some((element, mut parameters))) => {
                assert_eq!(element, b"multipart/form-data");

                assert_eq!(parameters.next_key(), Ok(Some(ByteStrMut(&mut b"boundary".map(|b| b)))));
                assert_eq!(parameters.next_val(), Err(Error::MissingParameterValue));

                assert_eq!(parameters.next_key(), Ok(None));
            });

            assert_eq!(line.next_val(), Ok(None));
        });

        assert_eq!(lines.next_key(), Ok(None));
    }

    #[test]
    fn header_line_quoted_err_invalid_pair_element() {
        let mut input = *b"Content-Type: \"text\\\0/plain\"\r\n\r\n";

        let alloc = arena::Arena::new(ALLOC_SIZE).unwrap();
        let info = info::extract(&mut input, &alloc).unwrap();

        let mut lines = Headers::new(info);

        assert_eq!(
            lines.next_key(),
            Ok(Some(ByteStrMut(&mut b"content-type".map(|b| b))))
        );

        macro_util::assert_matches!(lines.next_val(), mut line => {
            assert_eq!(line.next_val(), Err(Error::InvalidEscapeSequence('\0')));
            assert_eq!(line.next_val(), Ok(None));
        });

        assert_eq!(lines.next_key(), Ok(None));
    }

    #[test]
    fn header_line_quoted_err_invalid_pair_parameter() {
        let mut input = *b"Content-Type: ; boundary=\"7MA4Y\\\0WxkTrZu0gW\"\r\n\r\n";

        let alloc = arena::Arena::new(ALLOC_SIZE).unwrap();
        let info = info::extract(&mut input, &alloc).unwrap();

        let mut lines = Headers::new(info);

        assert_eq!(
            lines.next_key(),
            Ok(Some(ByteStrMut(&mut b"content-type".map(|b| b))))
        );

        macro_util::assert_matches!(lines.next_val(), mut line => {
            macro_util::assert_matches!(line.next_val(), Ok(Some((element, mut parameters))) => {
                assert_eq!(element, []);

                assert_eq!(parameters.next_key(), Ok(Some(ByteStrMut(&mut b"boundary".map(|b| b)))));
                assert_eq!(parameters.next_val(), Err(Error::InvalidEscapeSequence('\0')));

                assert_eq!(parameters.next_key(), Ok(None));
            });

            assert_eq!(line.next_val(), Ok(None));
        });

        assert_eq!(lines.next_key(), Ok(None));
    }
}

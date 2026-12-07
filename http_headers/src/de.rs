#[cfg(feature = "nightly")]
use std::alloc::Allocator;
#[cfg(feature = "nightly")]
use std::alloc::Global;

#[cfg(not(feature = "nightly"))]
use allocator_api2::alloc::Allocator;
#[cfg(not(feature = "nightly"))]
use allocator_api2::alloc::Global;

use super::bytestr::*;
use super::error::*;
use super::line::*;
use super::sanitize::*;

pub fn from_mut_bytes<'de, T>(bytes: &'de mut [u8]) -> Result<T, Error>
where
    T: serde::de::Deserialize<'de>,
{
    from_mut_bytes_in(bytes, Global)
}

pub fn from_mut_bytes_in<'de, T, A>(bytes: &'de mut [u8], alloc: A) -> Result<T, Error>
where
    T: serde::de::Deserialize<'de>,
    A: Allocator + Copy,
{
    T::deserialize(Deserializer::from_mut_bytes_in(bytes, alloc)?)
}

pub struct Deserializer<'de, A: Allocator + Copy = Global> {
    headers: Headers<'de, A>,
    alloc: A,
}

impl<'de> Deserializer<'de> {
    pub fn from_mut_bytes(bytes: &'de mut [u8]) -> Result<Self, Error> {
        Self::from_mut_bytes_in(bytes, Global)
    }
}

impl<'de, A: Allocator + Copy> Deserializer<'de, A> {
    pub fn from_mut_bytes_in(bytes: &'de mut [u8], alloc: A) -> Result<Self, Error> {
        let mut info = info::extract(bytes, alloc)?;
        info::sort(&mut info, alloc)?;

        Ok(Self {
            headers: Headers::new(info),
            alloc,
        })
    }
}

impl<'de, A: Allocator + Copy> serde::de::Deserializer<'de> for Deserializer<'de, A> {
    type Error = Error;

    fn deserialize_map<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: serde::de::Visitor<'de>,
    {
        visitor.visit_map(DeserializeMap::new(self.headers, &[], self.alloc))
    }

    fn deserialize_struct<V>(
        self,
        name: &'static str,
        fields: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, Self::Error>
    where
        V: serde::de::Visitor<'de>,
    {
        visitor.visit_map(DeserializeMap::new(self.headers, fields, self.alloc))
    }

    fn deserialize_any<V>(self, _visitor: V) -> Result<V::Value, Self::Error>
    where
        V: serde::de::Visitor<'de>,
    {
        unimplemented!()
    }

    serde::forward_to_deserialize_any! {
        bool i8 i16 i32 i64 i128 u8 u16 u32 u64 u128 f32 f64 char str string
        bytes byte_buf option unit unit_struct newtype_struct seq tuple
        tuple_struct enum identifier ignored_any
    }
}

struct DeserializeMap<'de, A: Allocator + Copy> {
    headers: Headers<'de, A>,
    fields: &'static [&'static str],
    alloc: A,
}

impl<'de, A: Allocator + Copy> DeserializeMap<'de, A> {
    fn new(headers: Headers<'de, A>, fields: &'static [&'static str], alloc: A) -> Self {
        Self {
            headers,
            fields,
            alloc,
        }
    }
}

impl<'de, A: Allocator + Copy> serde::de::MapAccess<'de> for DeserializeMap<'de, A> {
    type Error = Error;

    fn next_key_seed<K>(&mut self, seed: K) -> Result<Option<K::Value>, Self::Error>
    where
        K: serde::de::DeserializeSeed<'de>,
    {
        match self.headers.next_key()? {
            Some(key) => seed
                .deserialize(DeserializeKey::new(key, self.fields, self.alloc))
                .map(Some),
            None => Ok(None),
        }
    }

    fn next_value_seed<V>(&mut self, seed: V) -> Result<V::Value, Self::Error>
    where
        V: serde::de::DeserializeSeed<'de>,
    {
        let mut values = self.headers.next_val();

        if values.is_seq() {
            seed.deserialize(DeserializeList::new(values, self.alloc))
        } else {
            seed.deserialize(DeserializeValue::new(values.next_val()?, self.alloc))
        }
    }
}

struct DeserializeList<'de, A: Allocator + Copy> {
    values: HeaderList<'de>,
    alloc: A,
}

impl<'de, A: Allocator + Copy> DeserializeList<'de, A> {
    fn new(values: HeaderList<'de>, alloc: A) -> Self {
        Self { values, alloc }
    }
}

impl<'de, A: Allocator + Copy> serde::de::Deserializer<'de> for DeserializeList<'de, A> {
    type Error = Error;

    fn deserialize_seq<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: serde::de::Visitor<'de>,
    {
        visitor.visit_seq(self)
    }

    fn deserialize_tuple<V>(self, len: usize, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: serde::de::Visitor<'de>,
    {
        visitor.visit_seq(self)
    }

    fn deserialize_tuple_struct<V>(
        self,
        name: &'static str,
        len: usize,
        visitor: V,
    ) -> Result<V::Value, Self::Error>
    where
        V: serde::de::Visitor<'de>,
    {
        visitor.visit_seq(self)
    }

    fn deserialize_any<V>(self, _visitor: V) -> Result<V::Value, Self::Error>
    where
        V: serde::de::Visitor<'de>,
    {
        unimplemented!()
    }

    serde::forward_to_deserialize_any! {
        bool i8 i16 i32 i64 u8 u16 u32 u64 f32 f64 char str string bytes
        byte_buf option unit unit_struct newtype_struct map struct enum
        identifier ignored_any
    }
}

impl<'de, A: Allocator + Copy> serde::de::SeqAccess<'de> for DeserializeList<'de, A> {
    type Error = Error;

    fn next_element_seed<T>(&mut self, seed: T) -> Result<Option<T::Value>, Self::Error>
    where
        T: serde::de::DeserializeSeed<'de>,
    {
        match self.values.next_val()? {
            Some(value) => seed
                .deserialize(DeserializeValue::new(Some(value), self.alloc))
                .map(Some),
            None => Ok(None),
        }
    }
}

#[derive(Default)]
struct DeserializeKey<'de, A: Allocator + Copy> {
    key: ByteStrMut<'de>,
    fields: &'static [&'static str],
    alloc: A,
}

impl<'de, A: Allocator + Copy> DeserializeKey<'de, A> {
    fn new(key: ByteStrMut<'de>, fields: &'static [&'static str], alloc: A) -> Self {
        Self { key, fields, alloc }
    }
}

impl<'de, A: Allocator + Copy> serde::de::Deserializer<'de> for DeserializeKey<'de, A> {
    type Error = Error;

    fn deserialize_bool<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: serde::de::Visitor<'de>,
    {
        match self.key.as_ref() {
            b"true" => visitor.visit_bool(true),
            b"false" => visitor.visit_bool(false),
            b => visitor.visit_bytes(b),
        }
    }

    fn deserialize_i8<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: serde::de::Visitor<'de>,
    {
        let n = lexical_core::parse(self.key.as_ref()).map_err(Error::Arithmetic)?;
        visitor.visit_i8(n)
    }

    fn deserialize_i16<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: serde::de::Visitor<'de>,
    {
        let n = lexical_core::parse(self.key.as_ref()).map_err(Error::Arithmetic)?;
        visitor.visit_i16(n)
    }

    fn deserialize_i32<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: serde::de::Visitor<'de>,
    {
        let n = lexical_core::parse(self.key.as_ref()).map_err(Error::Arithmetic)?;
        visitor.visit_i32(n)
    }

    fn deserialize_i64<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: serde::de::Visitor<'de>,
    {
        let n = lexical_core::parse(self.key.as_ref()).map_err(Error::Arithmetic)?;
        visitor.visit_i64(n)
    }

    fn deserialize_u8<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: serde::de::Visitor<'de>,
    {
        let n = lexical_core::parse(self.key.as_ref()).map_err(Error::Arithmetic)?;
        visitor.visit_u8(n)
    }

    fn deserialize_u16<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: serde::de::Visitor<'de>,
    {
        let n = lexical_core::parse(self.key.as_ref()).map_err(Error::Arithmetic)?;
        visitor.visit_u16(n)
    }

    fn deserialize_u32<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: serde::de::Visitor<'de>,
    {
        let n = lexical_core::parse(self.key.as_ref()).map_err(Error::Arithmetic)?;
        visitor.visit_u32(n)
    }

    fn deserialize_u64<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: serde::de::Visitor<'de>,
    {
        let n = lexical_core::parse(self.key.as_ref()).map_err(Error::Arithmetic)?;
        visitor.visit_u64(n)
    }

    fn deserialize_f32<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: serde::de::Visitor<'de>,
    {
        let n = lexical_core::parse(self.key.as_ref()).map_err(Error::Arithmetic)?;
        visitor.visit_f32(n)
    }

    fn deserialize_f64<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: serde::de::Visitor<'de>,
    {
        let n = lexical_core::parse(self.key.as_ref()).map_err(Error::Arithmetic)?;
        visitor.visit_f64(n)
    }

    fn deserialize_char<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: serde::de::Visitor<'de>,
    {
        let string = std::str::from_utf8(self.key.0).map_err(Error::Utf8Error)?;
        visitor.visit_str(string)
    }

    fn deserialize_str<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: serde::de::Visitor<'de>,
    {
        let string = std::str::from_utf8(self.key.0).map_err(Error::Utf8Error)?;
        visitor.visit_borrowed_str(string)
    }

    #[cfg(feature = "alloc")]
    fn deserialize_string<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: serde::de::Visitor<'de>,
    {
        let string = std::str::from_utf8(self.key.0).map_err(Error::Utf8Error)?;
        visitor.visit_string(string.to_owned())
    }

    #[cfg(not(feature = "alloc"))]
    fn deserialize_string<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: serde::de::Visitor<'de>,
    {
        unimplemented!(
            "`string` deserialization requires the `alloc` feature to be enabled for \
             `http_headers`"
        );
    }

    fn deserialize_bytes<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: serde::de::Visitor<'de>,
    {
        visitor.visit_borrowed_bytes(self.key.0)
    }

    #[cfg(feature = "alloc")]
    fn deserialize_byte_buf<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: serde::de::Visitor<'de>,
    {
        visitor.visit_byte_buf(self.key.0.to_vec())
    }

    #[cfg(not(feature = "alloc"))]
    fn deserialize_byte_buf<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: serde::de::Visitor<'de>,
    {
        unimplemented!(
            "`byte_buf` deserialization requires the `alloc` feature to be enabled for \
             `http_headers`"
        );
    }

    fn deserialize_option<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: serde::de::Visitor<'de>,
    {
        visitor.visit_some(self)
    }

    fn deserialize_unit_struct<V>(
        self,
        name: &'static str,
        visitor: V,
    ) -> Result<V::Value, Self::Error>
    where
        V: serde::de::Visitor<'de>,
    {
        if self.key == name.as_bytes() {
            visitor.visit_unit()
        } else {
            visitor.visit_bytes(self.key.as_ref())
        }
    }

    fn deserialize_newtype_struct<V>(
        self,
        name: &'static str,
        visitor: V,
    ) -> Result<V::Value, Self::Error>
    where
        V: serde::de::Visitor<'de>,
    {
        visitor.visit_newtype_struct(self)
    }

    fn deserialize_identifier<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: serde::de::Visitor<'de>,
    {
        #[cfg(feature = "nightly")]
        use std::vec::Vec;

        #[cfg(not(feature = "nightly"))]
        use allocator_api2::vec::Vec;

        // Field names and parameter names both arrive lower cased, as they are sanitized in place
        // by the parser, so no lower casing is needed here.
        let key = self.key.0;

        let mut field_normalized = Vec::new_in(self.alloc);

        for field in self.fields {
            identifier::normalize_in(field, &mut field_normalized)?;

            if key == field_normalized {
                return visitor.visit_bytes(field.as_bytes());
            }

            field_normalized.clear();
        }

        visitor.visit_bytes(key)
    }

    fn deserialize_any<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: serde::de::Visitor<'de>,
    {
        unimplemented!()
    }

    serde::forward_to_deserialize_any! {
        unit seq tuple tuple_struct map struct enum ignored_any
    }
}

struct DeserializeValue<'de, 'a, A: Allocator + Copy> {
    value: Option<(ByteStrMut<'de>, HeaderParameters<'de, 'a>)>,
    alloc: A,
}

impl<'de, 'a, A: Allocator + Copy> DeserializeValue<'de, 'a, A> {
    fn new(value: Option<(ByteStrMut<'de>, HeaderParameters<'de, 'a>)>, alloc: A) -> Self {
        Self { value, alloc }
    }

    #[inline]
    fn deserialize_element<V>(
        self,
        visitor: V,
        de: impl FnOnce(V, ByteStrMut<'de>, HeaderParameters<'de, 'a>) -> Result<V::Value, Error>,
    ) -> Result<V::Value, Error>
    where
        V: serde::de::Visitor<'de>,
    {
        let Some((bytes, parameters)) = self.value else {
            return visitor.visit_none();
        };

        if !parameters.is_empty() {
            return visitor.visit_map(DeserializeParameters::new(parameters, &[], self.alloc));
        }

        de(visitor, bytes, parameters)
    }
}

impl<'de, 'a, A: Allocator + Copy> serde::de::Deserializer<'de> for DeserializeValue<'de, 'a, A> {
    type Error = Error;

    fn deserialize_bool<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: serde::de::Visitor<'de>,
    {
        self.deserialize_element(visitor, |visitor, bytes, _| match bytes.as_ref() {
            b"true" => visitor.visit_bool(true),
            b"false" => visitor.visit_bool(false),
            b => visitor.visit_bytes(b),
        })
    }

    fn deserialize_i8<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: serde::de::Visitor<'de>,
    {
        self.deserialize_element(visitor, |visitor, bytes, _| {
            let n = lexical_core::parse(bytes.as_ref()).map_err(Error::Arithmetic)?;
            visitor.visit_i8(n)
        })
    }

    fn deserialize_i16<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: serde::de::Visitor<'de>,
    {
        self.deserialize_element(visitor, |visitor, bytes, _| {
            let n = lexical_core::parse(bytes.as_ref()).map_err(Error::Arithmetic)?;
            visitor.visit_i16(n)
        })
    }

    fn deserialize_i32<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: serde::de::Visitor<'de>,
    {
        self.deserialize_element(visitor, |visitor, bytes, _| {
            let n = lexical_core::parse(bytes.as_ref()).map_err(Error::Arithmetic)?;
            visitor.visit_i32(n)
        })
    }

    fn deserialize_i64<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: serde::de::Visitor<'de>,
    {
        self.deserialize_element(visitor, |visitor, bytes, _| {
            let n = lexical_core::parse(bytes.as_ref()).map_err(Error::Arithmetic)?;
            visitor.visit_i64(n)
        })
    }

    fn deserialize_u8<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: serde::de::Visitor<'de>,
    {
        self.deserialize_element(visitor, |visitor, bytes, _| {
            let n = lexical_core::parse(bytes.as_ref()).map_err(Error::Arithmetic)?;
            visitor.visit_u8(n)
        })
    }

    fn deserialize_u16<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: serde::de::Visitor<'de>,
    {
        self.deserialize_element(visitor, |visitor, bytes, _| {
            let n = lexical_core::parse(bytes.as_ref()).map_err(Error::Arithmetic)?;
            visitor.visit_u16(n)
        })
    }

    fn deserialize_u32<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: serde::de::Visitor<'de>,
    {
        self.deserialize_element(visitor, |visitor, bytes, _| {
            let n = lexical_core::parse(bytes.as_ref()).map_err(Error::Arithmetic)?;
            visitor.visit_u32(n)
        })
    }

    fn deserialize_u64<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: serde::de::Visitor<'de>,
    {
        self.deserialize_element(visitor, |visitor, bytes, _| {
            let n = lexical_core::parse(bytes.as_ref()).map_err(Error::Arithmetic)?;
            visitor.visit_u64(n)
        })
    }

    fn deserialize_f32<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: serde::de::Visitor<'de>,
    {
        self.deserialize_element(visitor, |visitor, bytes, _| {
            let n = lexical_core::parse(bytes.as_ref()).map_err(Error::Arithmetic)?;
            visitor.visit_f32(n)
        })
    }

    fn deserialize_f64<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: serde::de::Visitor<'de>,
    {
        self.deserialize_element(visitor, |visitor, bytes, _| {
            let n = lexical_core::parse(bytes.as_ref()).map_err(Error::Arithmetic)?;
            visitor.visit_f64(n)
        })
    }

    fn deserialize_char<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: serde::de::Visitor<'de>,
    {
        self.deserialize_element(visitor, |visitor, bytes, _| {
            let string = std::str::from_utf8(bytes.as_ref()).map_err(Error::Utf8Error)?;
            visitor.visit_str(string)
        })
    }

    fn deserialize_str<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: serde::de::Visitor<'de>,
    {
        self.deserialize_element(visitor, |visitor, bytes, _| {
            visitor.visit_borrowed_bytes(bytes.0)
        })
    }

    #[cfg(feature = "alloc")]
    fn deserialize_string<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: serde::de::Visitor<'de>,
    {
        self.deserialize_element(visitor, |visitor, bytes, _| {
            visitor.visit_bytes(bytes.as_ref())
        })
    }

    #[cfg(not(feature = "alloc"))]
    fn deserialize_string<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: serde::de::Visitor<'de>,
    {
        unimplemented!(
            "`string` deserialization requires the `alloc` feature to be enabled for \
             `http_headers`"
        );
    }

    fn deserialize_bytes<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: serde::de::Visitor<'de>,
    {
        self.deserialize_element(visitor, |visitor, bytes, _| {
            visitor.visit_borrowed_bytes(bytes.0)
        })
    }

    #[cfg(feature = "alloc")]
    fn deserialize_byte_buf<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: serde::de::Visitor<'de>,
    {
        self.deserialize_element(visitor, |visitor, bytes, _| {
            visitor.visit_byte_buf(bytes.0.to_vec())
        })
    }

    #[cfg(not(feature = "alloc"))]
    fn deserialize_byte_buf<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: serde::de::Visitor<'de>,
    {
        unimplemented!(
            "`byte_buf` deserialization requires the `alloc` feature to be enabled for \
             `http_headers`"
        );
    }

    fn deserialize_option<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: serde::de::Visitor<'de>,
    {
        let alloc = self.alloc;

        self.deserialize_element(visitor, |visitor, bytes, parameters| {
            visitor.visit_some(DeserializeValue::new(Some((bytes, parameters)), alloc))
        })
    }

    fn deserialize_unit<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: serde::de::Visitor<'de>,
    {
        let Some((ByteStrMut(bytes), parameters)) = self.value else {
            return visitor.visit_unit();
        };

        if !parameters.is_empty() {
            return visitor.visit_map(DeserializeParameters::new(parameters, &[], self.alloc));
        }

        if bytes.is_empty() {
            visitor.visit_unit()
        } else {
            visitor.visit_bytes(bytes)
        }
    }

    fn deserialize_unit_struct<V>(
        self,
        name: &'static str,
        visitor: V,
    ) -> Result<V::Value, Self::Error>
    where
        V: serde::de::Visitor<'de>,
    {
        self.deserialize_element(visitor, |visitor, bytes, _| {
            if bytes == name.as_bytes() {
                visitor.visit_unit()
            } else {
                visitor.visit_bytes(bytes.as_ref())
            }
        })
    }

    fn deserialize_newtype_struct<V>(
        self,
        name: &'static str,
        visitor: V,
    ) -> Result<V::Value, Self::Error>
    where
        V: serde::de::Visitor<'de>,
    {
        let alloc = self.alloc;

        self.deserialize_element(visitor, |visitor, bytes, parameters| {
            visitor.visit_newtype_struct(DeserializeValue::new(Some((bytes, parameters)), alloc))
        })
    }

    fn deserialize_seq<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: serde::de::Visitor<'de>,
    {
        visitor.visit_seq(self)
    }

    fn deserialize_tuple<V>(self, len: usize, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: serde::de::Visitor<'de>,
    {
        visitor.visit_seq(self)
    }

    fn deserialize_tuple_struct<V>(
        self,
        name: &'static str,
        len: usize,
        visitor: V,
    ) -> Result<V::Value, Self::Error>
    where
        V: serde::de::Visitor<'de>,
    {
        visitor.visit_seq(self)
    }

    fn deserialize_map<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: serde::de::Visitor<'de>,
    {
        let Some((_, parameters)) = self.value else {
            return visitor.visit_none();
        };

        visitor.visit_map(DeserializeParameters::new(parameters, &[], self.alloc))
    }

    fn deserialize_struct<V>(
        self,
        name: &'static str,
        fields: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, Self::Error>
    where
        V: serde::de::Visitor<'de>,
    {
        #[cfg(feature = "nightly")]
        use std::vec::Vec;

        #[cfg(not(feature = "nightly"))]
        use allocator_api2::vec::Vec;

        let Some((ByteStrMut(key), parameters)) = self.value else {
            return visitor.visit_none();
        };

        // Value elements are not lower cased during sanitization, so the name tag is matched
        // case-insensitively here.
        key.make_ascii_lowercase();

        let mut name_normalized = Vec::new_in(self.alloc);
        identifier::normalize_in(name, &mut name_normalized)?;

        if key == name_normalized {
            visitor.visit_map(DeserializeParameters::new(parameters, fields, self.alloc))
        } else {
            Err(Error::InvalidStructName(name))
        }
    }

    fn deserialize_enum<V>(
        self,
        name: &'static str,
        variants: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, Self::Error>
    where
        V: serde::de::Visitor<'de>,
    {
        #[cfg(feature = "nightly")]
        use std::vec::Vec;

        #[cfg(not(feature = "nightly"))]
        use allocator_api2::vec::Vec;

        let Some((ByteStrMut(key), parameters)) = self.value else {
            return visitor.visit_none();
        };

        // Value elements are not lower cased during sanitization, so the name tag is matched
        // case-insensitively here.
        key.make_ascii_lowercase();

        let mut name_normalized = Vec::new_in(self.alloc);
        identifier::normalize_in(name, &mut name_normalized)?;

        if key == name_normalized {
            visitor.visit_enum(DeserializeParameters::new(parameters, variants, self.alloc))
        } else {
            Err(Error::InvalidEnumName(name))
        }
    }

    fn deserialize_any<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: serde::de::Visitor<'de>,
    {
        unimplemented!()
    }

    serde::forward_to_deserialize_any! {
        identifier ignored_any
    }
}

impl<'de, 'a, A: Allocator + Copy> serde::de::SeqAccess<'de> for DeserializeValue<'de, 'a, A> {
    type Error = Error;

    fn next_element_seed<T>(&mut self, seed: T) -> Result<Option<T::Value>, Self::Error>
    where
        T: serde::de::DeserializeSeed<'de>,
    {
        match self.value.take() {
            Some(value) => seed
                .deserialize(DeserializeValue::new(Some(value), self.alloc))
                .map(Some),
            None => Ok(None),
        }
    }
}

struct DeserializeParameters<'de, 'a, A: Allocator + Copy> {
    params: HeaderParameters<'de, 'a>,
    fields: &'static [&'static str],
    alloc: A,
}

impl<'de, 'a, A: Allocator + Copy> DeserializeParameters<'de, 'a, A> {
    fn new(params: HeaderParameters<'de, 'a>, fields: &'static [&'static str], alloc: A) -> Self {
        Self {
            params,
            fields,
            alloc,
        }
    }
}

impl<'de, 'a, A: Allocator + Copy> serde::de::MapAccess<'de> for DeserializeParameters<'de, 'a, A> {
    type Error = Error;

    fn next_key_seed<K>(&mut self, seed: K) -> Result<Option<K::Value>, Self::Error>
    where
        K: serde::de::DeserializeSeed<'de>,
    {
        match self.params.next_key()? {
            Some(key) => seed
                .deserialize(DeserializeKey::new(key, self.fields, self.alloc))
                .map(Some),
            None => Ok(None),
        }
    }

    fn next_value_seed<V>(&mut self, seed: V) -> Result<V::Value, Self::Error>
    where
        V: serde::de::DeserializeSeed<'de>,
    {
        seed.deserialize(DeserializeParameterValue::new(self.params.next_val()?))
    }
}

impl<'de, 'a, A: Allocator + Copy> serde::de::EnumAccess<'de>
    for DeserializeParameters<'de, 'a, A>
{
    type Error = Error;
    type Variant = Self;

    fn variant_seed<V>(mut self, seed: V) -> Result<(V::Value, Self::Variant), Self::Error>
    where
        V: serde::de::DeserializeSeed<'de>,
    {
        match self.params.next_key()? {
            Some(key) => Ok((
                seed.deserialize(DeserializeKey::new(key, self.fields, self.alloc))?,
                self,
            )),
            None => todo!(),
        }
    }
}

impl<'de, 'a, A: Allocator + Copy> serde::de::VariantAccess<'de>
    for DeserializeParameters<'de, 'a, A>
{
    type Error = Error;

    fn unit_variant(self) -> Result<(), Self::Error> {
        unimplemented!()
    }

    fn newtype_variant_seed<T>(mut self, seed: T) -> Result<T::Value, Self::Error>
    where
        T: serde::de::DeserializeSeed<'de>,
    {
        seed.deserialize(DeserializeParameterValue::new(self.params.next_val()?))
    }

    fn tuple_variant<V>(mut self, len: usize, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: serde::de::Visitor<'de>,
    {
        serde::de::Deserializer::deserialize_tuple(
            DeserializeParameterValue::new(self.params.next_val()?),
            len,
            visitor,
        )
    }

    fn struct_variant<V>(
        mut self,
        fields: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, Self::Error>
    where
        V: serde::de::Visitor<'de>,
    {
        serde::de::Deserializer::deserialize_map(
            DeserializeParameterValue::new(self.params.next_val()?),
            visitor,
        )
    }
}

#[derive(Default)]
struct DeserializeParameterValue<'de> {
    value: ByteStr<'de>,
}

impl<'de> DeserializeParameterValue<'de> {
    fn new(value: ByteStr<'de>) -> Self {
        Self { value }
    }
}

impl<'de> serde::de::Deserializer<'de> for DeserializeParameterValue<'de> {
    type Error = Error;

    fn deserialize_bool<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: serde::de::Visitor<'de>,
    {
        match &*self.value.0 {
            b"true" => visitor.visit_bool(true),
            b"false" => visitor.visit_bool(false),
            _ => visitor.visit_bytes(self.value.0),
        }
    }

    fn deserialize_i8<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: serde::de::Visitor<'de>,
    {
        let n = lexical_core::parse(self.value.0).map_err(Error::Arithmetic)?;
        visitor.visit_i8(n)
    }

    fn deserialize_i16<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: serde::de::Visitor<'de>,
    {
        let n = lexical_core::parse(self.value.0).map_err(Error::Arithmetic)?;
        visitor.visit_i16(n)
    }

    fn deserialize_i32<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: serde::de::Visitor<'de>,
    {
        let n = lexical_core::parse(self.value.0).map_err(Error::Arithmetic)?;
        visitor.visit_i32(n)
    }

    fn deserialize_i64<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: serde::de::Visitor<'de>,
    {
        let n = lexical_core::parse(self.value.0).map_err(Error::Arithmetic)?;
        visitor.visit_i64(n)
    }

    fn deserialize_u8<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: serde::de::Visitor<'de>,
    {
        let n = lexical_core::parse(self.value.0).map_err(Error::Arithmetic)?;
        visitor.visit_u8(n)
    }

    fn deserialize_u16<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: serde::de::Visitor<'de>,
    {
        let n = lexical_core::parse(self.value.0).map_err(Error::Arithmetic)?;
        visitor.visit_u16(n)
    }

    fn deserialize_u32<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: serde::de::Visitor<'de>,
    {
        let n = lexical_core::parse(self.value.0).map_err(Error::Arithmetic)?;
        visitor.visit_u32(n)
    }

    fn deserialize_u64<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: serde::de::Visitor<'de>,
    {
        let n = lexical_core::parse(self.value.0).map_err(Error::Arithmetic)?;
        visitor.visit_u64(n)
    }

    fn deserialize_f32<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: serde::de::Visitor<'de>,
    {
        let n = lexical_core::parse(self.value.0).map_err(Error::Arithmetic)?;
        visitor.visit_f32(n)
    }

    fn deserialize_f64<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: serde::de::Visitor<'de>,
    {
        let n = lexical_core::parse(self.value.0).map_err(Error::Arithmetic)?;
        visitor.visit_f64(n)
    }

    fn deserialize_char<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: serde::de::Visitor<'de>,
    {
        let string = std::str::from_utf8(self.value.0).map_err(Error::Utf8Error)?;
        visitor.visit_str(string)
    }

    fn deserialize_str<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: serde::de::Visitor<'de>,
    {
        visitor.visit_borrowed_bytes(self.value.0)
    }

    #[cfg(feature = "alloc")]
    fn deserialize_string<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: serde::de::Visitor<'de>,
    {
        visitor.visit_bytes(self.value.0)
    }

    #[cfg(not(feature = "alloc"))]
    fn deserialize_string<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: serde::de::Visitor<'de>,
    {
        unimplemented!(
            "`string` deserialization requires the `alloc` feature to be enabled for \
             `http_headers`"
        );
    }

    fn deserialize_bytes<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: serde::de::Visitor<'de>,
    {
        visitor.visit_borrowed_bytes(self.value.0)
    }

    #[cfg(feature = "alloc")]
    fn deserialize_byte_buf<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: serde::de::Visitor<'de>,
    {
        visitor.visit_byte_buf(self.value.0.to_vec())
    }

    #[cfg(not(feature = "alloc"))]
    fn deserialize_byte_buf<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: serde::de::Visitor<'de>,
    {
        unimplemented!(
            "`byte_buf` deserialization requires the `alloc` feature to be enabled for \
             `http_headers`"
        );
    }

    fn deserialize_option<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: serde::de::Visitor<'de>,
    {
        if self.value.0.is_empty() {
            visitor.visit_none()
        } else {
            visitor.visit_some(self)
        }
    }

    fn deserialize_unit<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: serde::de::Visitor<'de>,
    {
        visitor.visit_unit()
    }

    fn deserialize_unit_struct<V>(
        self,
        name: &'static str,
        visitor: V,
    ) -> Result<V::Value, Self::Error>
    where
        V: serde::de::Visitor<'de>,
    {
        visitor.visit_unit()
    }

    fn deserialize_newtype_struct<V>(
        self,
        name: &'static str,
        visitor: V,
    ) -> Result<V::Value, Self::Error>
    where
        V: serde::de::Visitor<'de>,
    {
        visitor.visit_newtype_struct(self)
    }

    fn deserialize_any<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: serde::de::Visitor<'de>,
    {
        unimplemented!()
    }

    serde::forward_to_deserialize_any! {
        seq tuple tuple_struct map struct enum identifier ignored_any
    }
}

#[cfg(test)]
mod test {
    use http_alloc::prelude::*;

    use super::*;

    const ALLOC_SIZE: usize = 4096;

    #[test]
    fn deserialize_headers_simple() {
        #[derive(Debug, PartialEq, Eq, serde::Deserialize)]
        struct Headers<'a> {
            #[serde(borrow)]
            content_type: &'a str,
            content_length: usize,
        }

        let mut lines = *b"\
            Content-Type: text/plain\r\n\
            Content-Length: 3\r\n\
            \r\n\
        ";

        let arena = Arena::new(ALLOC_SIZE).unwrap();
        let headers = from_mut_bytes_in(&mut lines, &arena);

        assert_eq!(
            headers,
            Ok(Headers {
                content_type: "text/plain",
                content_length: 3
            })
        );
    }

    #[test]
    fn deserialize_headers_value_bool() {
        #[derive(Debug, PartialEq, Eq, serde::Deserialize)]
        struct Headers {
            field_1: bool,

            field_2: bool,
        }

        let mut lines = *b"\
            Field-1: true\r\n\
            Field-2: false\r\n\
            \r\n\
            \
        ";

        let arena = Arena::new(ALLOC_SIZE).unwrap();
        let headers = from_mut_bytes_in(&mut lines, &arena);

        assert_eq!(
            headers,
            Ok(Headers {
                field_1: true,
                field_2: false
            })
        )
    }

    #[test]
    fn deserialize_headers_value_i8() {
        #[derive(Debug, PartialEq, Eq, serde::Deserialize)]
        struct Headers {
            field_value: i8,
        }

        let mut lines = *b"Field-Value: -128\r\n\r\n";

        let arena = Arena::new(ALLOC_SIZE).unwrap();
        let headers = from_mut_bytes_in(&mut lines, &arena);

        assert_eq!(
            headers,
            Ok(Headers {
                field_value: i8::MIN
            })
        )
    }

    #[test]
    fn deserialize_headers_value_i16() {
        #[derive(Debug, PartialEq, Eq, serde::Deserialize)]
        struct Headers {
            field_value: i16,
        }

        let mut lines = *b"Field-Value: -32768\r\n\r\n";

        let arena = Arena::new(ALLOC_SIZE).unwrap();
        let headers = from_mut_bytes_in(&mut lines, &arena);

        assert_eq!(
            headers,
            Ok(Headers {
                field_value: i16::MIN
            })
        )
    }

    #[test]
    fn deserialize_headers_value_i32() {
        #[derive(Debug, PartialEq, Eq, serde::Deserialize)]
        struct Headers {
            field_value: i32,
        }

        let mut lines = *b"Field-Value: -2147483648\r\n\r\n";

        let arena = Arena::new(ALLOC_SIZE).unwrap();
        let headers = from_mut_bytes_in(&mut lines, &arena);

        assert_eq!(
            headers,
            Ok(Headers {
                field_value: i32::MIN
            })
        )
    }

    #[test]
    fn deserialize_headers_value_i64() {
        #[derive(Debug, PartialEq, Eq, serde::Deserialize)]
        struct Headers {
            field_value: i64,
        }

        let mut lines = *b"Field-Value: -9223372036854775808\r\n\r\n";

        let arena = Arena::new(ALLOC_SIZE).unwrap();
        let headers = from_mut_bytes_in(&mut lines, &arena);

        assert_eq!(
            headers,
            Ok(Headers {
                field_value: i64::MIN
            })
        )
    }

    #[test]
    fn deserialize_headers_value_u8() {
        #[derive(Debug, PartialEq, Eq, serde::Deserialize)]
        struct Headers {
            field_value: u8,
        }

        let mut lines = *b"Field-Value: 255\r\n\r\n";

        let arena = Arena::new(ALLOC_SIZE).unwrap();
        let headers = from_mut_bytes_in(&mut lines, &arena);

        assert_eq!(
            headers,
            Ok(Headers {
                field_value: u8::MAX
            })
        )
    }

    #[test]
    fn deserialize_headers_value_u16() {
        #[derive(Debug, PartialEq, Eq, serde::Deserialize)]
        struct Headers {
            field_value: u16,
        }

        let mut lines = *b"Field-Value: 65535\r\n\r\n";

        let arena = Arena::new(ALLOC_SIZE).unwrap();
        let headers = from_mut_bytes_in(&mut lines, &arena);

        assert_eq!(
            headers,
            Ok(Headers {
                field_value: u16::MAX
            })
        )
    }

    #[test]
    fn deserialize_headers_value_u32() {
        #[derive(Debug, PartialEq, Eq, serde::Deserialize)]
        struct Headers {
            field_value: u32,
        }

        let mut lines = *b"Field-Value: 4294967295\r\n\r\n";

        let arena = Arena::new(ALLOC_SIZE).unwrap();
        let headers = from_mut_bytes_in(&mut lines, &arena);

        assert_eq!(
            headers,
            Ok(Headers {
                field_value: u32::MAX
            })
        )
    }

    #[test]
    fn deserialize_headers_value_u64() {
        #[derive(Debug, PartialEq, Eq, serde::Deserialize)]
        struct Headers {
            field_value: u64,
        }

        let mut lines = *b"Field-Value: 18446744073709551615\r\n\r\n";

        let arena = Arena::new(ALLOC_SIZE).unwrap();
        let headers = from_mut_bytes_in(&mut lines, &arena);

        assert_eq!(
            headers,
            Ok(Headers {
                field_value: u64::MAX
            })
        )
    }

    #[test]
    fn deserialize_headers_value_f32() {
        #[derive(Debug, PartialEq, serde::Deserialize)]
        struct Headers {
            field_value: f32,
        }

        let mut lines = *b"Field-Value: +inf\r\n\r\n";

        let arena = Arena::new(ALLOC_SIZE).unwrap();
        let headers = from_mut_bytes_in(&mut lines, &arena);

        assert_eq!(
            headers,
            Ok(Headers {
                field_value: f32::INFINITY
            })
        )
    }

    #[test]
    fn deserialize_headers_value_f64() {
        #[derive(Debug, PartialEq, serde::Deserialize)]
        struct Headers {
            field_value: f64,
        }

        let mut lines = *b"Field-Value: -inf\r\n\r\n";

        let arena = Arena::new(ALLOC_SIZE).unwrap();
        let headers = from_mut_bytes_in(&mut lines, &arena);

        assert_eq!(
            headers,
            Ok(Headers {
                field_value: f64::NEG_INFINITY
            })
        )
    }

    #[test]
    fn deserialize_headers_value_char() {
        #[derive(Debug, PartialEq, Eq, serde::Deserialize)]
        struct Headers {
            field_value: char,
        }

        let mut lines = *b"Field-Value: c\r\n\r\n";

        let arena = Arena::new(ALLOC_SIZE).unwrap();
        let headers = from_mut_bytes_in(&mut lines, &arena);

        assert_eq!(headers, Ok(Headers { field_value: 'c' }))
    }

    #[test]
    fn deserialize_headers_value_str() {
        #[derive(Debug, PartialEq, Eq, serde::Deserialize)]
        struct Headers<'a> {
            #[serde(borrow)]
            field_value: &'a str,
        }

        let mut lines = *b"Field-Value: \"Hello, World\"\r\n\r\n";

        let arena = Arena::new(ALLOC_SIZE).unwrap();
        let headers = from_mut_bytes_in(&mut lines, &arena);

        assert_eq!(
            headers,
            Ok(Headers {
                field_value: "Hello, World"
            })
        )
    }

    #[test]
    fn deserialize_headers_value_string() {
        #[derive(Debug, PartialEq, Eq, serde::Deserialize)]
        struct Headers {
            field_value: String,
        }

        let mut lines = *b"Field-Value: \"Hello, World\"\r\n\r\n";

        let arena = Arena::new(ALLOC_SIZE).unwrap();
        let headers = from_mut_bytes_in(&mut lines, &arena);

        assert_eq!(
            headers,
            Ok(Headers {
                field_value: String::from("Hello, World")
            })
        )
    }

    #[test]
    fn deserialize_headers_value_bytes() {
        #[derive(Debug, PartialEq, Eq, serde::Deserialize)]
        struct Headers<'a> {
            #[serde(borrow)]
            field_value: &'a [u8],
        }

        let mut lines = *b"Field-Value: \"Hello, World\"\r\n\r\n";

        let arena = Arena::new(ALLOC_SIZE).unwrap();
        let headers = from_mut_bytes_in(&mut lines, &arena);

        assert_eq!(
            headers,
            Ok(Headers {
                field_value: b"Hello, World"
            })
        )
    }

    #[test]
    fn deserialize_headers_value_byte_buf() {
        #[derive(Debug, PartialEq, Eq, serde::Deserialize)]
        struct Headers {
            field_value: ByteBuf,
        }

        #[derive(Debug, PartialEq, Eq)]
        struct ByteBuf(Vec<u8>);

        impl<'de> serde::de::Deserialize<'de> for ByteBuf {
            fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
            where
                D: serde::Deserializer<'de>,
            {
                struct Visitor;

                impl<'de> serde::de::Visitor<'de> for Visitor {
                    type Value = ByteBuf;

                    fn expecting(&self, formatter: &mut std::fmt::Formatter) -> std::fmt::Result {
                        write!(formatter, "a byte buf")
                    }

                    fn visit_byte_buf<E>(self, v: Vec<u8>) -> Result<Self::Value, E>
                    where
                        E: serde::de::Error,
                    {
                        Ok(ByteBuf(v))
                    }
                }

                deserializer.deserialize_byte_buf(Visitor)
            }
        }

        let mut lines = *b"Field-Value: \"Hello, World\"\r\n\r\n";

        let arena = Arena::new(ALLOC_SIZE).unwrap();
        let headers = from_mut_bytes_in(&mut lines, &arena);

        assert_eq!(
            headers,
            Ok(Headers {
                field_value: ByteBuf(b"Hello, World".to_vec())
            })
        )
    }

    #[test]
    fn deserialize_headers_value_option() {
        #[derive(Debug, PartialEq, Eq, serde::Deserialize)]
        struct Headers {
            field_1: Option<bool>,

            field_2: Option<bool>,

            field_3: Option<bool>,
        }

        let mut lines = *b"\
            Field-1: true\r\n\
            Field-2: \r\n\
            \r\n\
            \
        ";

        let arena = Arena::new(ALLOC_SIZE).unwrap();
        let headers = from_mut_bytes_in(&mut lines, &arena);

        assert_eq!(
            headers,
            Ok(Headers {
                field_1: Some(true),
                field_2: None,
                field_3: None
            })
        )
    }

    #[test]
    fn deserialize_headers_value_unit() {
        #[derive(Debug, PartialEq, Eq, serde::Deserialize)]
        struct Headers {
            field_value: (),
        }

        let mut lines = *b"Field-Value: \r\n\r\n";

        let arena = Arena::new(ALLOC_SIZE).unwrap();
        let headers = from_mut_bytes_in(&mut lines, &arena);

        assert_eq!(headers, Ok(Headers { field_value: () }))
    }

    #[test]
    fn deserialize_headers_value_unit_struct() {
        #[derive(Debug, PartialEq, Eq, serde::Deserialize)]
        struct Value;

        #[derive(Debug, PartialEq, Eq, serde::Deserialize)]
        struct Headers {
            field_value: Value,
        }

        let mut lines = *b"Field-Value: Value\r\n\r\n";

        let arena = Arena::new(ALLOC_SIZE).unwrap();
        let headers = from_mut_bytes_in(&mut lines, &arena);

        assert_eq!(headers, Ok(Headers { field_value: Value }))
    }

    #[test]
    fn deserialize_headers_value_newtype_struct() {
        #[derive(Debug, PartialEq, Eq, serde::Deserialize)]
        #[repr(transparent)]
        struct Height(u8);

        #[derive(Debug, PartialEq, Eq, serde::Deserialize)]
        struct Headers {
            field_value: Height,
        }

        let mut lines = *b"Field-Value: 42\r\n\r\n";

        let arena = Arena::new(ALLOC_SIZE).unwrap();
        let headers = from_mut_bytes_in(&mut lines, &arena);

        assert_eq!(
            headers,
            Ok(Headers {
                field_value: Height(42)
            })
        )
    }

    #[test]
    fn deserialize_headers_value_seq() {
        #[derive(Debug, PartialEq, Eq, serde::Deserialize)]
        struct Headers<'a> {
            #[serde(borrow)]
            field_value: Vec<&'a str>,
        }

        let mut lines = *b"Field-Value: \"Hello, World\"\r\n\r\n";

        let arena = Arena::new(ALLOC_SIZE).unwrap();
        let headers = from_mut_bytes_in(&mut lines, &arena);

        assert_eq!(
            headers,
            Ok(Headers {
                field_value: vec!["Hello, World"]
            })
        )
    }

    #[test]
    fn deserialize_headers_value_tuple_simple() {
        #[derive(Debug, PartialEq, Eq, serde::Deserialize)]
        struct Headers {
            field_value: (u8,),
        }

        let mut lines = *b"Field-Value: 42\r\n\r\n";

        let arena = Arena::new(ALLOC_SIZE).unwrap();
        let headers = from_mut_bytes_in(&mut lines, &arena);

        assert_eq!(headers, Ok(Headers { field_value: (42,) }))
    }

    #[test]
    fn deserialize_headers_value_tuple_struct() {
        #[derive(Debug, PartialEq, Eq, serde::Deserialize)]
        struct Tupple(u8);

        #[derive(Debug, PartialEq, Eq, serde::Deserialize)]
        struct Headers {
            field_value: Tupple,
        }

        let mut lines = *b"Field-Value: 42\r\n\r\n";

        let arena = Arena::new(ALLOC_SIZE).unwrap();
        let headers = from_mut_bytes_in(&mut lines, &arena);

        assert_eq!(
            headers,
            Ok(Headers {
                field_value: Tupple(42,)
            })
        )
    }

    #[test]
    fn deserialize_headers_value_map() {
        #[derive(Debug, PartialEq, Eq, serde::Deserialize)]
        struct Headers<'a> {
            #[serde(borrow)]
            field_value: std::collections::HashMap<&'a str, usize>,
        }

        let mut lines = *b"Field-Value: ; a=1; b=2; c=3\r\n\r\n";

        let arena = Arena::new(ALLOC_SIZE).unwrap();
        let headers = from_mut_bytes_in(&mut lines, &arena);

        assert_eq!(
            headers,
            Ok(Headers {
                field_value: std::collections::HashMap::from([("a", 1), ("b", 2), ("c", 3)])
            })
        )
    }

    #[test]
    fn deserialize_headers_value_struct() {
        #[derive(Debug, PartialEq, Eq, serde::Deserialize)]

        struct Data {
            a: usize,
            b: usize,
            c: usize,
        }

        #[derive(Debug, PartialEq, Eq, serde::Deserialize)]
        struct Headers {
            field_value: Data,
        }

        let mut lines = *b"Field-Value: data; a=1; b=2; c=3\r\n\r\n";

        let arena = Arena::new(ALLOC_SIZE).unwrap();
        let headers = from_mut_bytes_in(&mut lines, &arena);

        assert_eq!(
            headers,
            Ok(Headers {
                field_value: Data { a: 1, b: 2, c: 3 }
            })
        )
    }

    #[test]
    fn deserialize_headers_value_enum() {
        #[derive(Debug, PartialEq, Eq, serde::Deserialize)]

        enum Data {
            A(usize),
            B(usize),
        }

        #[derive(Debug, PartialEq, Eq, serde::Deserialize)]
        struct Headers {
            field_1: Data,
            field_2: Data,
        }

        let mut lines = *b"\
            Field-1: data; a=1\r\n\
            Field-2: data; b=2\r\n\
            \r\n";

        let arena = Arena::new(ALLOC_SIZE).unwrap();
        let headers = from_mut_bytes_in(&mut lines, &arena);

        assert_eq!(
            headers,
            Ok(Headers {
                field_1: Data::A(1),
                field_2: Data::B(2)
            })
        )
    }

    #[test]
    fn deserialize_headers_list_seq() {
        #[derive(Debug, PartialEq, Eq, serde::Deserialize)]
        struct Headers {
            field_value: Vec<usize>,
        }

        let mut lines = *b"Field-Value: 1, 2, 3, \r\n\r\n";

        let arena = Arena::new(ALLOC_SIZE).unwrap();
        let headers = from_mut_bytes_in(&mut lines, &arena);

        assert_eq!(
            headers,
            Ok(Headers {
                field_value: vec![1, 2, 3]
            })
        )
    }

    #[test]
    fn deserialize_headers_list_tuple_simple() {
        #[derive(Debug, PartialEq, Eq, serde::Deserialize)]
        struct Headers {
            field_value: (usize, usize, usize),
        }

        let mut lines = *b"Field-Value: 1, 2, 3, \r\n\r\n";

        let arena = Arena::new(ALLOC_SIZE).unwrap();
        let headers = from_mut_bytes_in(&mut lines, &arena);

        assert_eq!(
            headers,
            Ok(Headers {
                field_value: (1, 2, 3)
            })
        )
    }

    #[test]
    fn deserialize_headers_list_tuple_struct() {
        #[derive(Debug, PartialEq, Eq, serde::Deserialize)]
        struct Tuple(usize, usize, usize);

        #[derive(Debug, PartialEq, Eq, serde::Deserialize)]
        struct Headers {
            field_value: Tuple,
        }

        let mut lines = *b"Field-Value: 1, 2, 3, \r\n\r\n";

        let arena = Arena::new(ALLOC_SIZE).unwrap();
        let headers = from_mut_bytes_in(&mut lines, &arena);

        assert_eq!(
            headers,
            Ok(Headers {
                field_value: Tuple(1, 2, 3)
            })
        )
    }

    #[test]
    fn deserialize_headers_param_key_case_insensitive() {
        #[derive(Debug, PartialEq, Eq, serde::Deserialize)]
        struct Data {
            a: usize,
            b: usize,
            c: usize,
        }

        #[derive(Debug, PartialEq, Eq, serde::Deserialize)]
        struct Headers {
            field_value: Data,
        }

        // Parameter names are lower cased in place by the parser, so mixed-case keys still match
        // their corresponding fields.
        let mut lines = *b"Field-Value: data; A=1; B=2; C=3\r\n\r\n";

        let arena = Arena::new(ALLOC_SIZE).unwrap();
        let headers = from_mut_bytes_in(&mut lines, &arena);

        assert_eq!(
            headers,
            Ok(Headers {
                field_value: Data { a: 1, b: 2, c: 3 }
            })
        );
    }

    #[test]
    fn deserialize_headers_tag_case_insensitive() {
        #[derive(Debug, PartialEq, Eq, serde::Deserialize)]
        struct Data {
            a: usize,
        }

        #[derive(Debug, PartialEq, Eq, serde::Deserialize)]
        struct Headers {
            field_value: Data,
        }

        // Value elements are not lower cased during sanitization, so the name tag is matched
        // case-insensitively by the deserializer itself.
        let mut lines = *b"Field-Value: DATA; a=1\r\n\r\n";

        let arena = Arena::new(ALLOC_SIZE).unwrap();
        let headers = from_mut_bytes_in(&mut lines, &arena);

        assert_eq!(
            headers,
            Ok(Headers {
                field_value: Data { a: 1 }
            })
        );
    }

    #[test]
    fn deserialize_headers_enum_tag_case_insensitive() {
        #[derive(Debug, PartialEq, Eq, serde::Deserialize)]
        enum Data {
            A(usize),
        }

        #[derive(Debug, PartialEq, Eq, serde::Deserialize)]
        struct Headers {
            field_value: Data,
        }

        let mut lines = *b"Field-Value: DATA; a=1\r\n\r\n";

        let arena = Arena::new(ALLOC_SIZE).unwrap();
        let headers = from_mut_bytes_in(&mut lines, &arena);

        assert_eq!(
            headers,
            Ok(Headers {
                field_value: Data::A(1)
            })
        );
    }
}

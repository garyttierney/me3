use std::{
    borrow::{Borrow, Cow},
    ffi::CStr,
    hash::Hash,
    io, mem,
};

use rustc_hash::FxHashMap;
use zerocopy::{
    little_endian::{F32, I32, I64, U16, U32, U64},
    FromBytes,
};

use crate::string_table::StringTable;

#[derive(Debug, thiserror::Error)]
pub enum BinaryVdfError {
    #[error("unknown value type {0}")]
    UnknownValueType(u8),

    #[error("failed to access {0:?} at {1}")]
    AccessError(ValueType, usize),

    #[error("value type is not {0:?}")]
    TypeError(ValueType),

    #[error("index {0} is out of bounds")]
    UnexpectedEof(usize),
}

#[derive(Debug)]
pub struct BinaryVdf {
    bytes: Vec<u8>,
    string_table: Option<StringTable>,
    has_header: bool,
}

#[derive(Debug)]
pub struct BinaryVdfAccessor<'a> {
    inner: FxHashMap<Key<'a>, Value<'a>>,
}

struct BinaryVdfAccessorBuilder<'a> {
    raw: &'a BinaryVdf,
    pos: usize,
    key: Key<'a>,
}

pub type Key<'a> = Vec<&'a str>;

#[derive(Debug)]
pub enum Value<'a> {
    String(Cow<'a, str>),
    Bytes(&'a [u8]),
    Integer(i64),
    UnsignedInteger(u64),
    Float(f64),
}

/// Based on https://github.com/ValveResourceFormat/ValveKeyValue
#[derive(Clone, Copy, Debug)]
#[repr(u8)]
pub enum ValueType {
    Node,
    String,
    I32,
    F32,
    Pointer,
    WideString,
    Color,
    U64,
    End1,
    Blob,
    I64,
    End2,
    ValueTypeMax,
}

const MAGIC: &[u8] = b"VKBV";
const HEADER_SIZE: usize = 8;

impl BinaryVdf {
    pub fn access(&self) -> Result<BinaryVdfAccessor<'_>, BinaryVdfError> {
        BinaryVdfAccessorBuilder::new(self).build()
    }

    pub(super) fn from_reader<R: io::Read>(
        reader: &mut R,
        binary_vdf_size: usize,
        string_table: Option<StringTable>,
    ) -> io::Result<Self> {
        if binary_vdf_size < HEADER_SIZE {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "binary vdf size is too small",
            ));
        }

        let mut bytes = vec![0; binary_vdf_size];
        reader.read_exact(&mut bytes[..HEADER_SIZE])?;

        let has_header = bytes.starts_with(MAGIC);

        let remaining = if has_header {
            // Skip header and keep reading.
            bytes.truncate(binary_vdf_size - HEADER_SIZE);
            &mut bytes[..]
        } else {
            // No header.
            &mut bytes[HEADER_SIZE..]
        };

        reader.read_exact(remaining)?;

        Ok(BinaryVdf {
            bytes,
            string_table,
            has_header,
        })
    }
}

impl<'a> BinaryVdfAccessor<'a> {
    pub fn get<Q>(&self, key: &Q) -> Option<&Value<'a>>
    where
        Key<'a>: Borrow<Q>,
        Q: Hash + Eq + ?Sized,
    {
        self.inner.get(key)
    }

    pub fn get_str<Q>(&self, key: &Q) -> Option<Cow<'_, str>>
    where
        Key<'a>: Borrow<Q>,
        Q: Hash + Eq + ?Sized,
    {
        match self.get(key)? {
            Value::String(Cow::Borrowed(b)) => Some(Cow::Borrowed(b)),
            Value::String(Cow::Owned(o)) => Some(Cow::Borrowed(o)),
            _ => None,
        }
    }
}

impl<'a> BinaryVdfAccessorBuilder<'a> {
    fn new(binary_vdf: &'a BinaryVdf) -> Self {
        Self {
            raw: binary_vdf,
            pos: 0,
            key: vec![],
        }
    }

    fn build(&mut self) -> Result<BinaryVdfAccessor<'a>, BinaryVdfError> {
        let mut kv = FxHashMap::default();
        self.read_out(&mut kv)?;
        Ok(BinaryVdfAccessor { inner: kv })
    }

    fn read_out(
        &mut self,
        out: &mut FxHashMap<Key<'a>, Value<'a>>,
    ) -> Result<bool, BinaryVdfError> {
        let value_type = self.read_type()?;

        if value_type.is_end() {
            return Ok(false);
        }

        let key = self.read_key()?;
        self.key.push(key);

        let value = match value_type {
            ValueType::Node => {
                while self.read_out(out)? {}
                None
            }
            ValueType::String => {
                let str = self.read_string()?;
                Some(Value::String(Cow::Borrowed(str)))
            }
            ValueType::I32 => {
                let int = self.read_i32()?;
                Some(Value::Integer(int as i64))
            }
            ValueType::F32 => {
                let float = self.read_f32()?;
                Some(Value::Float(float as f64))
            }
            ValueType::Pointer => {
                let ptr = self.read_u64()?;
                Some(Value::UnsignedInteger(ptr))
            }
            ValueType::WideString => {
                let str = self.read_wide_string()?;
                Some(Value::String(Cow::Owned(str)))
            }
            ValueType::Color => {
                let color = self.read_color()?;
                Some(Value::Bytes(color))
            }
            ValueType::U64 => {
                let uint = self.read_u64()?;
                Some(Value::UnsignedInteger(uint))
            }
            ValueType::Blob => {
                let blob = self.read_blob()?;
                Some(Value::Bytes(blob))
            }
            ValueType::I64 => {
                let int = self.read_i64()?;
                Some(Value::Integer(int))
            }
            ValueType::End1 | ValueType::End2 => {
                unreachable!("end value does not have a key");
            }
            ValueType::ValueTypeMax => {
                unreachable!("read_type must not return ValueTypeMax");
            }
        };

        if let Some(value) = value {
            out.insert(self.key.clone(), value);
        }

        self.key.pop();

        Ok(true)
    }

    fn read_type(&mut self) -> Result<ValueType, BinaryVdfError> {
        let raw = self.read::<u8>(ValueType::Node)?;
        ValueType::try_from(raw)
    }

    fn read_key(&mut self) -> Result<&'a str, BinaryVdfError> {
        match &self.raw.string_table {
            None => self.read_string(),
            Some(string_table) => {
                let str_index = self.read::<U32>(ValueType::String)?.get() as usize;
                string_table
                    .get(str_index)
                    .ok_or_else(|| self.access_error(ValueType::String))
            }
        }
    }

    fn read_string(&mut self) -> Result<&'a str, BinaryVdfError> {
        self.read_dst(ValueType::String, |_, bytes| {
            let byte_str = CStr::from_bytes_until_nul(bytes).ok()?.to_bytes();
            let str = str::from_utf8(byte_str).ok()?;
            Some((str, str.len() + 1))
        })
    }

    fn read_i32(&mut self) -> Result<i32, BinaryVdfError> {
        let value = self.read::<I32>(ValueType::I32)?.get();
        Ok(value)
    }

    fn read_f32(&mut self) -> Result<f32, BinaryVdfError> {
        let value = self.read::<F32>(ValueType::F32)?.get();
        Ok(value)
    }

    fn read_wide_string(&mut self) -> Result<String, BinaryVdfError> {
        let len = if self.raw.has_header {
            self.read::<U16>(ValueType::WideString)?.get() as usize
        } else {
            self.read::<U32>(ValueType::WideString)?.get() as usize
        };

        self.read_dst(ValueType::WideString, |_, bytes| {
            let len = len * 2;
            let str = String::from_utf16le(bytes.get(..len)?).ok()?;
            Some((str, len))
        })
    }

    fn read_color(&mut self) -> Result<&'a [u8; 4], BinaryVdfError> {
        self.read_dst(ValueType::Color, |_, bytes| {
            let color = bytes.get(..4)?.as_array()?;
            Some((color, size_of_val(color)))
        })
    }

    fn read_u64(&mut self) -> Result<u64, BinaryVdfError> {
        let value = self.read::<U64>(ValueType::U64)?.get();
        Ok(value)
    }

    fn read_blob(&mut self) -> Result<&'a [u8], BinaryVdfError> {
        let len = self.read::<U32>(ValueType::Blob)?.get() as usize;
        self.read_dst(ValueType::Blob, |_, bytes| {
            let bytes = bytes.get(..len)?;
            Some((bytes, len))
        })
    }

    fn read_i64(&mut self) -> Result<i64, BinaryVdfError> {
        let value = self.read::<I64>(ValueType::I64)?.get();
        Ok(value)
    }

    fn read<T: FromBytes>(&mut self, value_type: ValueType) -> Result<T, BinaryVdfError> {
        let (value, _) = T::read_from_prefix(&self.raw.bytes[self.pos..])
            .map_err(|_| self.access_error(value_type))?;
        self.pos += size_of::<T>();
        Ok(value)
    }

    fn read_dst<T>(
        &mut self,
        value_type: ValueType,
        f: impl FnOnce(&mut Self, &'a [u8]) -> Option<(T, usize)>,
    ) -> Result<T, BinaryVdfError> {
        let (value, bytes_read) =
            f(self, &self.raw.bytes[self.pos..]).ok_or_else(|| self.access_error(value_type))?;

        if self.pos + bytes_read > self.raw.bytes.len() {
            return Err(BinaryVdfError::UnexpectedEof(self.pos));
        }

        self.pos += bytes_read;

        Ok(value)
    }

    const fn access_error(&self, value_type: ValueType) -> BinaryVdfError {
        BinaryVdfError::AccessError(value_type, self.pos)
    }
}

impl ValueType {
    fn is_end(self) -> bool {
        matches!(self, Self::End1 | Self::End2)
    }
}

impl TryFrom<u8> for ValueType {
    type Error = BinaryVdfError;

    fn try_from(value: u8) -> Result<Self, Self::Error> {
        if value as u32 >= Self::ValueTypeMax as u32 {
            return Err(BinaryVdfError::UnknownValueType(value));
        }

        // SAFETY: all possible variants can be represented by `value`.
        unsafe { Ok(mem::transmute::<u8, Self>(value)) }
    }
}

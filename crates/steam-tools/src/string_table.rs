use std::io::{self, BufRead, BufReader};

#[derive(Debug)]
pub struct StringTable {
    inner: String,
    offsets: Vec<usize>,
}

impl StringTable {
    pub fn from_reader<R: io::Read>(
        reader: &mut R,
        count: usize,
        size_hint: Option<usize>,
    ) -> io::Result<Self> {
        let mut buf_reader = BufReader::new(reader);

        let mut buf = size_hint.map(Vec::with_capacity).unwrap_or_default();
        let mut offsets = Vec::with_capacity(count);

        for _ in 0..count {
            offsets.push(buf.len());

            if buf_reader.read_until(b'\0', &mut buf)? == 0 {
                break;
            }

            // Pop trailing NUL, read_until also succeeds on EOF.
            buf.pop_if(|c| *c == b'\0');
        }

        let inner = String::from_utf8(buf).map_err(io::Error::other)?;

        Ok(Self { inner, offsets })
    }

    pub fn get(&self, index: usize) -> Option<&str> {
        let start = *self.offsets.get(index)?;
        let end = *self.offsets.get(index + 1).unwrap_or(&self.inner.len());
        Some(&self.inner[start..end])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_final_string_table_entry() {
        let mut data = &b"Steam\0Nightreign\0Proton\0"[..];
        let table = StringTable::from_reader(&mut data, 3, None).unwrap();

        assert_eq!(table.get(0), Some("Steam"));
        assert_eq!(table.get(1), Some("Nightreign"));
        assert_eq!(table.get(2), Some("Proton"));
        assert_eq!(table.get(3), None);
    }
}

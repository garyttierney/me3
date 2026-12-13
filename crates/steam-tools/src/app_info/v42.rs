use std::{
    fs::File,
    io::{BufReader, Seek, SeekFrom},
    path::Path,
};

use zerocopy::{little_endian::U32, FromBytes, Immutable, KnownLayout};

use crate::{app_info::AppInfoError, binary_vdf::BinaryVdf, string_table::StringTable};

#[derive(Clone, Copy, Debug, KnownLayout, Immutable, FromBytes)]
#[repr(C)]
struct Header {
    magic: U32,
    universe: U32,
    shard_index: U32,
    shard_count: U32,
    app_count: U32,
    index_size: U32,
    string_table_count: U32,
    string_table_size: U32,
    data_size: U32,
    index_crc: U32,
    header_crc: U32,
}

#[derive(Clone, Copy, Debug, KnownLayout, Immutable, FromBytes)]
#[repr(C)]
struct App {
    app_id: U32,
    data_offset: U32,
    data_size: U32,
    summary_size: U32,
}

const MAGIC: u32 = 0x0756442A;

pub fn read(path: &Path, app_id: u32) -> Result<BinaryVdf, AppInfoError> {
    let mut reader = BufReader::new(File::open(path)?);

    let header = Header::read_from_io(&mut reader)?;
    if header.magic != MAGIC {
        return Err(AppInfoError::Magic(MAGIC));
    }

    let app_info_index_start = reader.stream_position()?;
    let app_info_data_start = app_info_index_start
        + header.index_size.get() as u64
        + header.string_table_size.get() as u64;

    reader.seek_relative(header.index_size.get() as i64)?;

    let string_table_count = header.string_table_count.get() as usize;
    let string_table_size = header.string_table_size.get() as usize;
    let string_table =
        StringTable::from_reader(&mut reader, string_table_count, Some(string_table_size))?;

    reader.seek(SeekFrom::Start(app_info_index_start))?;

    let mut app = None;

    for _ in 0..header.app_count.get() {
        let next = App::read_from_io(&mut reader)?;

        if next.app_id == app_id {
            app = Some(next);
            break;
        }

        // Skip the rest of the summary fields.
        reader.seek_relative(next.summary_size.get() as i64)?;
    }

    let app = app.ok_or(AppInfoError::NotFound(app_id))?;

    // Some sort of header, probably a SHA-1?
    let binary_vdf_header_len = 20;
    let binary_vdf_size = (app.data_size.get() as usize)
        .checked_sub(binary_vdf_header_len)
        .ok_or(AppInfoError::Size)?;

    reader.seek(SeekFrom::Start(
        app_info_data_start + app.data_offset.get() as u64 + binary_vdf_header_len as u64,
    ))?;

    let binary_vdf = BinaryVdf::from_reader(&mut reader, binary_vdf_size, Some(string_table))?;

    Ok(binary_vdf)
}

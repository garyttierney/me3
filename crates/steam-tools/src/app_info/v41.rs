use std::{
    fs::File,
    io::{BufReader, Seek, SeekFrom},
    path::Path,
};

use zerocopy::{
    little_endian::{U32, U64},
    FromBytes, Immutable, KnownLayout,
};

use crate::{app_info::AppInfoError, binary_vdf::BinaryVdf, string_table::StringTable};

type Sha1Hash = [u8; 20];

#[derive(Clone, Copy, Debug, KnownLayout, Immutable, FromBytes)]
#[repr(C)]
struct Header {
    magic: U32,
    universe: U32,
    string_table_offset: U64,
}

#[derive(Clone, Copy, Debug, KnownLayout, Immutable, FromBytes)]
#[repr(C)]
struct AppHeader {
    app_id: U32,
}

#[derive(Clone, Copy, Debug, KnownLayout, Immutable, FromBytes)]
#[repr(C)]
struct App {
    size: U32,
    info_state: U32,
    last_updated: U32,
    pics_token: U64,
    response_hash: Sha1Hash,
    change_number: U32,
    binary_vdf_hash: Sha1Hash,
}

const MAGIC: u32 = 0x07564429;

pub fn read(path: &Path, app_id: u32) -> Result<BinaryVdf, AppInfoError> {
    let mut reader = BufReader::new(File::open(path)?);

    let header = Header::read_from_io(&mut reader)?;
    if header.magic != MAGIC {
        return Err(AppInfoError::Magic(MAGIC));
    }

    let app_info_start = reader.stream_position()?;

    reader.seek(SeekFrom::Start(header.string_table_offset.get()))?;

    let string_table_count = U32::read_from_io(&mut reader)?.get() as usize;
    let string_table = StringTable::from_reader(&mut reader, string_table_count, None)?;

    reader.seek(SeekFrom::Start(app_info_start))?;

    let mut app_header;
    let mut app;

    let mut binary_vdf_size;

    loop {
        app_header = AppHeader::read_from_io(&mut reader)?;

        if app_header.app_id == 0 {
            return Err(AppInfoError::NotFound(app_id));
        }

        app = App::read_from_io(&mut reader)?;
        binary_vdf_size = app.binary_vdf_size().ok_or(AppInfoError::Size)?;

        if app_header.app_id == app_id {
            break;
        }

        reader.seek_relative(binary_vdf_size as i64)?;
    }

    let binary_vdf = BinaryVdf::from_reader(&mut reader, binary_vdf_size, Some(string_table))?;

    Ok(binary_vdf)
}

impl App {
    fn binary_vdf_size(&self) -> Option<usize> {
        // Offset past the `size` field from the end since `size` excludes itself.
        (self.size.get() as usize).checked_sub(size_of::<Self>() - size_of::<u32>())
    }
}

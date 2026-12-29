//! Reads what a program says about itself. The program is not started, and nothing in it is believed.

use std::fmt;

use frt_items::{Malformed, Program, SECTION};

/// Why nothing could be read from a program.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ItemsError {
    /// It is no program for a computer with 64 bits, or damaged.
    NoProgram(&'static str),
    /// It does not have the section.
    NoItems,
    Malformed(Malformed),
}

impl fmt::Display for ItemsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoProgram(reason) => write!(f, "this is no program that can be read: {reason}"),
            Self::NoItems => f.write_str("the program does not say which queries it has"),
            Self::Malformed(err) => write!(f, "the list of queries is damaged: {err}"),
        }
    }
}

impl std::error::Error for ItemsError {}

/// Read all items of an ELF program.
pub fn read_items(program: &[u8]) -> Result<Program, ItemsError> {
    let section = section(program, SECTION).map_err(ItemsError::NoProgram)?;
    Program::read(section.ok_or(ItemsError::NoItems)?).map_err(ItemsError::Malformed)
}

const HEADER_BYTES: usize = 64;
/// A section without content in the file, for memory that begins with zeros.
const NOBITS: u32 = 8;

/// The content of a section by its name. All numbers in the file can be wrong.
fn section<'a>(program: &'a [u8], wanted: &str) -> Result<Option<&'a [u8]>, &'static str> {
    let header = program.get(..HEADER_BYTES).ok_or("it is too short")?;
    if header[..4] != *b"\x7fELF" {
        return Err("it is not an ELF file");
    }
    if header[4..6] != [2, 1] {
        return Err("it is not for 64 bits and little-endian");
    }
    let table = usize::try_from(u64_at(header, 0x28)?).map_err(|_| CUT)?;
    let (size, count, names) = (
        u16_at(header, 0x3a)?,
        u16_at(header, 0x3c)?,
        u16_at(header, 0x3e)?,
    );
    if table == 0 || count == 0 {
        return Err("it has no sections");
    }
    if usize::from(size) != HEADER_BYTES {
        return Err("its sections have an unknown format");
    }
    let table = program.get(table..).ok_or(CUT)?;
    let table = table.as_chunks::<HEADER_BYTES>().0;
    let table = table.get(..count.into()).ok_or(CUT)?;
    let names = table.get(usize::from(names)).ok_or(CUT)?;
    let names = content(program, names)?;

    let mut found = None;
    for header in table {
        let name = usize::try_from(u32_at(header, 0)?).map_err(|_| CUT)?;
        let name = names.get(name..).ok_or(CUT)?;
        let name = name.split(|&byte| byte == 0).next().unwrap_or_default();
        if name != wanted.as_bytes() {
            continue;
        }
        if found.replace(content(program, header)?).is_some() {
            return Err("it has two sections with the same name");
        }
    }
    Ok(found)
}

const CUT: &str = "it is cut off";

fn content<'a>(program: &'a [u8], header: &[u8]) -> Result<&'a [u8], &'static str> {
    if u32_at(header, 4)? == NOBITS {
        return Err("a section has no content");
    }
    let place = |at| usize::try_from(u64_at(header, at)?).map_err(|_| CUT);
    let (start, size) = (place(0x18)?, place(0x20)?);
    let end = start.checked_add(size).ok_or(CUT)?;
    program.get(start..end).ok_or(CUT)
}

fn bytes_at<const N: usize>(bytes: &[u8], at: usize) -> Result<[u8; N], &'static str> {
    let found = bytes.get(at..).and_then(|rest| rest.first_chunk());
    found.copied().ok_or(CUT)
}

fn u16_at(bytes: &[u8], at: usize) -> Result<u16, &'static str> {
    Ok(u16::from_le_bytes(bytes_at(bytes, at)?))
}

fn u32_at(bytes: &[u8], at: usize) -> Result<u32, &'static str> {
    Ok(u32::from_le_bytes(bytes_at(bytes, at)?))
}

fn u64_at(bytes: &[u8], at: usize) -> Result<u64, &'static str> {
    Ok(u64::from_le_bytes(bytes_at(bytes, at)?))
}

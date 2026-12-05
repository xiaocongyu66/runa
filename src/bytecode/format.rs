use super::{MAX_FILE_BYTES, MAX_ITEMS, MAX_POSITION_COMPONENT};
use crate::{Error, ErrorKind, Position};

pub(super) fn format_error(message: &'static str) -> Error {
    Error::at(ErrorKind::Compile, Position { line: 1, column: 1 }, message)
}

/// A rejection that lists what the payload needs, such as unsupported features.
pub(super) fn format_error_owned(message: String) -> Error {
    Error::at(ErrorKind::Compile, Position { line: 1, column: 1 }, message)
}

pub(super) fn reserve_items<T>(items: &mut Vec<T>, count: usize) -> Result<(), Error> {
    items
        .try_reserve(count)
        .map_err(|_| format_error("bytecode allocation failed"))
}

pub(super) fn reserve_item<T>(items: &mut Vec<T>) -> Result<(), Error> {
    reserve_items(items, 1)
}

pub(super) struct Decoder<'a> {
    pub(super) bytes: &'a [u8],
    pub(super) offset: usize,
}

impl<'a> Decoder<'a> {
    pub(super) fn take(&mut self, length: usize) -> Result<&'a [u8], Error> {
        let end = self
            .offset
            .checked_add(length)
            .ok_or_else(|| format_error("bytecode length overflow"))?;
        let bytes = self
            .bytes
            .get(self.offset..end)
            .ok_or_else(|| format_error("truncated bytecode"))?;
        self.offset = end;
        Ok(bytes)
    }

    pub(super) fn u8(&mut self) -> Result<u8, Error> {
        Ok(self.take(1)?[0])
    }

    fn u64(&mut self) -> Result<u64, Error> {
        Ok(u64::from_le_bytes(self.take(8)?.try_into().unwrap()))
    }

    pub(super) fn usize(&mut self) -> Result<usize, Error> {
        usize::try_from(self.u64()?)
            .map_err(|_| format_error("bytecode value exceeds platform limit"))
    }

    pub(super) fn position(&mut self) -> Result<Position, Error> {
        let line = self.usize()?;
        let column = self.usize()?;
        if line == 0
            || column == 0
            || line > MAX_POSITION_COMPONENT
            || column > MAX_POSITION_COMPONENT
        {
            return Err(format_error("invalid bytecode source position"));
        }
        Ok(Position { line, column })
    }

    pub(super) fn count(&mut self) -> Result<usize, Error> {
        let count = self.usize()?;
        if count > MAX_ITEMS {
            return Err(format_error("bytecode item limit exceeded"));
        }
        Ok(count)
    }
}

pub(super) fn put_usize(output: &mut Vec<u8>, value: usize) -> Result<(), Error> {
    let value =
        u64::try_from(value).map_err(|_| format_error("bytecode value exceeds format limit"))?;
    check_bytecode_size(output, 8)?;
    output.extend_from_slice(&value.to_le_bytes());
    Ok(())
}

pub(super) fn check_bytecode_size(output: &[u8], additional: usize) -> Result<(), Error> {
    check_bytecode_size_at(output.len(), additional)
}

pub(super) fn check_bytecode_size_at(current_size: usize, additional: usize) -> Result<(), Error> {
    if current_size
        .checked_add(additional)
        .is_none_or(|size| size > MAX_FILE_BYTES)
    {
        return Err(format_error("bytecode file limit exceeded"));
    }
    Ok(())
}

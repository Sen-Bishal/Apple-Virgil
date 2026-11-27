//! cpio archives in the "odc" (`070707`) and "newc" (`070701`, `070702`) formats.

use std::io::{self, Read, Write};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Dir,
    File,
    Symlink,
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Header {
    pub path: String,
    pub mode: u32,
    pub dev: u64,
    pub ino: u64,
    pub nlink: u64,
    pub size: u64,
}

impl Header {
    pub fn kind(&self) -> Kind {
        match self.mode & 0o170000 {
            0o040000 => Kind::Dir,
            0o100000 => Kind::File,
            0o120000 => Kind::Symlink,
            _ => Kind::Other,
        }
    }
}

pub struct Reader<R> {
    inner: R,
    /// Bytes read so far, for newc's 4-byte alignment and error messages.
    pos: u64,
    /// Data bytes of the current entry not read yet.
    remaining: u64,
    newc: bool,
}

impl<R: Read> Reader<R> {
    pub fn new(inner: R) -> Self {
        Self {
            inner,
            pos: 0,
            remaining: 0,
            newc: false,
        }
    }

    /// The next entry's header, or `None` at the end of the archive. Any unread data of the
    /// previous entry is skipped.
    pub fn next_entry(&mut self) -> io::Result<Option<Header>> {
        self.copy_data(&mut io::sink())?;
        let start = self.pos;
        let magic = self.read_bytes(6)?;
        let header = match magic.as_slice() {
            b"070707" => {
                self.newc = false;
                self.read_odc()?
            }
            b"070701" | b"070702" => {
                self.newc = true;
                self.read_newc()?
            }
            _ => return Err(invalid(format!("bad cpio header at byte {start}"))),
        };
        Ok((header.path != "TRAILER!!!").then_some(header))
    }

    /// Copies the current entry's data into `out`.
    pub fn copy_data(&mut self, out: &mut impl Write) -> io::Result<u64> {
        let expected = self.remaining;
        let copied = io::copy(&mut (&mut self.inner).take(expected), out)?;
        self.pos += copied;
        self.remaining = 0;
        if copied != expected {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "cpio archive ends in the middle of a file",
            ));
        }
        if self.newc {
            self.align4()?;
        }
        Ok(copied)
    }

    /// Reads the current entry's data, e.g. a symlink's target.
    pub fn read_data(&mut self) -> io::Result<Vec<u8>> {
        let mut data = Vec::new();
        self.copy_data(&mut data)?;
        Ok(data)
    }

    fn read_odc(&mut self) -> io::Result<Header> {
        // dev ino mode uid gid nlink rdev: 6 octal digits each; mtime 11; namesize 6; filesize 11
        let f = self.read_bytes(70)?;
        let field = |start: usize, len: usize| parse(&f[start..start + len], 8);
        let dev = field(0, 6)?;
        let ino = field(6, 6)?;
        let mode = field(12, 6)?;
        let nlink = field(30, 6)?;
        let name_size = field(53, 6)?;
        let size = field(59, 11)?;
        let path = self.read_name(name_size)?;
        self.remaining = size;
        Ok(Header {
            path,
            mode: mode as u32,
            dev,
            ino,
            nlink,
            size,
        })
    }

    fn read_newc(&mut self) -> io::Result<Header> {
        // 13 fields of 8 hex digits: ino mode uid gid nlink mtime filesize
        // devmajor devminor rdevmajor rdevminor namesize check
        let f = self.read_bytes(104)?;
        let field = |i: usize| parse(&f[i * 8..i * 8 + 8], 16);
        let ino = field(0)?;
        let mode = field(1)?;
        let nlink = field(4)?;
        let size = field(6)?;
        let dev = (field(7)? << 32) | field(8)?;
        let name_size = field(11)?;
        let path = self.read_name(name_size)?;
        self.align4()?;
        self.remaining = size;
        Ok(Header {
            path,
            mode: mode as u32,
            dev,
            ino,
            nlink,
            size,
        })
    }

    fn read_name(&mut self, size: u64) -> io::Result<String> {
        if size == 0 || size > 64 * 1024 {
            return Err(invalid(format!("bad cpio name length {size}")));
        }
        let mut name = self.read_bytes(size as usize)?;
        if name.last() == Some(&0) {
            name.pop();
        }
        Ok(String::from_utf8_lossy(&name).into_owned())
    }

    fn align4(&mut self) -> io::Result<()> {
        let pad = (4 - self.pos % 4) % 4;
        self.read_bytes(pad as usize).map(drop)
    }

    fn read_bytes(&mut self, n: usize) -> io::Result<Vec<u8>> {
        let mut buf = vec![0u8; n];
        self.inner.read_exact(&mut buf)?;
        self.pos += n as u64;
        Ok(buf)
    }
}

fn parse(digits: &[u8], radix: u32) -> io::Result<u64> {
    std::str::from_utf8(digits)
        .ok()
        .and_then(|s| u64::from_str_radix(s.trim(), radix).ok())
        .ok_or_else(|| invalid(format!("bad number in cpio header: {digits:?}")))
}

fn invalid(msg: String) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::xip::fixture::{self, Item};

    fn newc_entry(out: &mut Vec<u8>, path: &str, mode: u32, data: &[u8]) {
        let fields = [1, mode as u64, 0, 0, 1, 0, data.len() as u64, 0, 0, 0, 0, path.len() as u64 + 1, 0];
        out.extend_from_slice(b"070701");
        for f in fields {
            out.extend_from_slice(format!("{f:08X}").as_bytes());
        }
        out.extend_from_slice(path.as_bytes());
        out.push(0);
        while !out.len().is_multiple_of(4) {
            out.push(0);
        }
        out.extend_from_slice(data);
        while !out.len().is_multiple_of(4) {
            out.push(0);
        }
    }

    #[test]
    fn reads_newc_with_padding() {
        let mut archive = Vec::new();
        newc_entry(&mut archive, "a", 0o100644, b"hello");
        newc_entry(&mut archive, "dir/bb", 0o040755, b"");
        newc_entry(&mut archive, "link", 0o120777, b"a");
        newc_entry(&mut archive, "TRAILER!!!", 0, b"");

        let mut r = Reader::new(archive.as_slice());
        let a = r.next_entry().unwrap().unwrap();
        assert_eq!((a.path.as_str(), a.kind(), a.size), ("a", Kind::File, 5));
        assert_eq!(r.read_data().unwrap(), b"hello");
        let dir = r.next_entry().unwrap().unwrap();
        assert_eq!(dir.kind(), Kind::Dir);
        // The link's data is skipped automatically when asking for the next entry.
        assert_eq!(r.next_entry().unwrap().unwrap().kind(), Kind::Symlink);
        assert!(r.next_entry().unwrap().is_none());
    }

    #[test]
    fn reads_odc() {
        let archive = fixture::cpio_odc(&[
            Item::Dir("x".into()),
            Item::File("x/f.txt".into(), b"data".to_vec()),
        ]);
        let mut r = Reader::new(archive.as_slice());
        assert_eq!(r.next_entry().unwrap().unwrap().kind(), Kind::Dir);
        let f = r.next_entry().unwrap().unwrap();
        assert_eq!(f.path, "x/f.txt");
        assert_eq!(r.read_data().unwrap(), b"data");
        assert!(r.next_entry().unwrap().is_none());
    }

    #[test]
    fn rejects_garbage() {
        let mut r = Reader::new(&b"not a cpio archive at all"[..]);
        assert!(r.next_entry().is_err());
    }
}

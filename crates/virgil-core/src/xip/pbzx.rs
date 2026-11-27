//! pbzx, Apple's chunked xz format, used for the `Content` file inside `.xip` archives.
//!
//! Layout: `pbzx`, a big-endian u64 of flags, then chunks of (u64 flags, u64 length, bytes).
//! Each chunk is its own xz stream, or raw bytes where compression didn't help. Bit 24 of a
//! chunk's flags says another chunk follows. Because chunks are independent, a batch of them
//! is decompressed in parallel and handed out in order.

use std::collections::VecDeque;
use std::io::{self, Read};
use std::thread;

use lzma_rust2::XzReader;

const MAGIC: &[u8; 4] = b"pbzx";
const XZ_MAGIC: &[u8; 6] = b"\xFD7zXZ\0";
const MORE_CHUNKS: u64 = 1 << 24;
/// Chunks hold 16 MiB uncompressed. Anything far bigger means a corrupt file.
const MAX_CHUNK: u64 = 256 << 20;

pub struct PbzxReader<R> {
    inner: R,
    ready: VecDeque<Vec<u8>>,
    current: Vec<u8>,
    pos: usize,
    done: bool,
    batch: usize,
}

impl<R: Read> PbzxReader<R> {
    pub fn new(mut inner: R) -> io::Result<Self> {
        let mut header = [0u8; 12];
        inner.read_exact(&mut header)?;
        if &header[..4] != MAGIC {
            return Err(invalid("not a pbzx stream; is this an Xcode .xip?"));
        }
        let batch = thread::available_parallelism()
            .map_or(4, |n| n.get())
            .clamp(1, 8);
        Ok(Self {
            inner,
            ready: VecDeque::new(),
            current: Vec::new(),
            pos: 0,
            done: false,
            batch,
        })
    }

    /// Reads up to `batch` chunks and decompresses them on separate threads.
    fn refill(&mut self) -> io::Result<()> {
        let mut chunks = Vec::with_capacity(self.batch);
        while chunks.len() < self.batch && !self.done {
            let mut header = [0u8; 16];
            if !read_header(&mut self.inner, &mut header)? {
                self.done = true;
                break;
            }
            let flags = u64::from_be_bytes(header[..8].try_into().expect("8 bytes"));
            let length = u64::from_be_bytes(header[8..].try_into().expect("8 bytes"));
            if length > MAX_CHUNK {
                return Err(invalid("pbzx chunk is far too large; the file may be corrupt"));
            }
            let mut chunk = vec![0u8; length as usize];
            self.inner.read_exact(&mut chunk)?;
            chunks.push(chunk);
            if flags & MORE_CHUNKS == 0 {
                self.done = true;
            }
        }
        let decoded: Vec<io::Result<Vec<u8>>> = thread::scope(|s| {
            let workers: Vec<_> = chunks
                .into_iter()
                .map(|chunk| s.spawn(move || decode_chunk(chunk)))
                .collect();
            workers
                .into_iter()
                .map(|w| {
                    w.join()
                        .unwrap_or_else(|_| Err(io::Error::other("xz worker panicked")))
                })
                .collect()
        });
        for chunk in decoded {
            self.ready.push_back(chunk?);
        }
        Ok(())
    }
}

/// Fills a chunk header. Returns false at a clean end of stream.
fn read_header(r: &mut impl Read, buf: &mut [u8; 16]) -> io::Result<bool> {
    let mut filled = 0;
    while filled < buf.len() {
        match r.read(&mut buf[filled..]) {
            Ok(0) if filled == 0 => return Ok(false),
            Ok(0) => {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "pbzx stream ends in the middle of a chunk header",
                ));
            }
            Ok(n) => filled += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(true)
}

fn decode_chunk(chunk: Vec<u8>) -> io::Result<Vec<u8>> {
    if !chunk.starts_with(XZ_MAGIC) {
        return Ok(chunk);
    }
    let mut out = Vec::new();
    XzReader::new(chunk.as_slice(), false).read_to_end(&mut out)?;
    Ok(out)
}

impl<R: Read> Read for PbzxReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        loop {
            if self.pos < self.current.len() {
                let n = buf.len().min(self.current.len() - self.pos);
                buf[..n].copy_from_slice(&self.current[self.pos..self.pos + n]);
                self.pos += n;
                return Ok(n);
            }
            if let Some(next) = self.ready.pop_front() {
                self.current = next;
                self.pos = 0;
                continue;
            }
            if self.done {
                return Ok(0);
            }
            self.refill()?;
        }
    }
}

fn invalid(msg: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::xip::fixture;

    #[test]
    fn decodes_many_chunks_in_order() {
        // 25 chunks: more than one parallel batch, alternating xz and raw chunks.
        let data: Vec<u8> = (0..25_000u32).map(|i| (i * 7 % 251) as u8).collect();
        let stream = fixture::pbzx(&data, 1000);
        let mut out = Vec::new();
        PbzxReader::new(stream.as_slice())
            .unwrap()
            .read_to_end(&mut out)
            .unwrap();
        assert_eq!(out, data);
    }

    #[test]
    fn rejects_other_data() {
        assert!(PbzxReader::new(&b"PK\x03\x04 not pbzx"[..]).is_err());
    }
}

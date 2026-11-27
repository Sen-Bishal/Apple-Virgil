//! A minimal reader for xar archives, the container format of `.xip` files.
//!
//! Layout: a big-endian header (usually 28 bytes), a zlib-compressed XML table of contents,
//! then the heap, which holds each file's bytes at the offset the table of contents gives.

use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom, Take};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};
use flate2::read::ZlibDecoder;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// Path inside the archive, `/`-separated.
    pub name: String,
    /// Where the stored bytes start, counted from the start of the heap.
    pub offset: u64,
    /// Stored (possibly encoded) length.
    pub length: u64,
    /// Length once decoded.
    pub size: u64,
    /// MIME type of the encoding; `application/octet-stream` means stored as-is.
    pub encoding: String,
}

#[derive(Debug)]
pub struct Archive {
    path: PathBuf,
    heap_start: u64,
    pub entries: Vec<Entry>,
}

impl Archive {
    pub fn open(path: &Path) -> Result<Self> {
        let mut file =
            File::open(path).with_context(|| format!("could not open {}", path.display()))?;
        let mut header = [0u8; 28];
        file.read_exact(&mut header)
            .with_context(|| format!("{} is too short to be a .xip file", path.display()))?;
        ensure!(
            &header[..4] == b"xar!",
            "{} is not a .xip (xar) archive",
            path.display()
        );
        let header_size = u64::from(u16::from_be_bytes([header[4], header[5]]));
        let toc_length = u64::from_be_bytes(header[8..16].try_into()?);

        file.seek(SeekFrom::Start(header_size))?;
        let mut toc = String::new();
        ZlibDecoder::new((&mut file).take(toc_length))
            .read_to_string(&mut toc)
            .context("could not decompress the .xip table of contents")?;
        Ok(Self {
            path: path.to_path_buf(),
            heap_start: header_size + toc_length,
            entries: parse_toc(&toc)?,
        })
    }

    pub fn find(&self, name: &str) -> Option<&Entry> {
        self.entries.iter().find(|e| e.name == name)
    }

    /// The entry's stored bytes, exactly as they are in the archive.
    pub fn open_stored(&self, entry: &Entry) -> Result<Take<BufReader<File>>> {
        let mut file = File::open(&self.path)?;
        file.seek(SeekFrom::Start(self.heap_start + entry.offset))?;
        Ok(BufReader::with_capacity(1 << 20, file).take(entry.length))
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Tag<'a> {
    Open { name: &'a str, attrs: &'a str },
    Empty { name: &'a str, attrs: &'a str },
    Close(&'a str),
    Text(&'a str),
}

/// Splits XML into tags and text. The table of contents is machine-written and simple
/// (no CDATA, no `>` inside attribute values), so this is all that's needed.
fn tags(xml: &str) -> Result<Vec<Tag<'_>>> {
    let mut out = Vec::new();
    let mut rest = xml;
    while !rest.is_empty() {
        let Some(after) = rest.strip_prefix('<') else {
            let end = rest.find('<').unwrap_or(rest.len());
            let text = &rest[..end];
            if !text.trim().is_empty() {
                out.push(Tag::Text(text));
            }
            rest = &rest[end..];
            continue;
        };
        let (terminator, skip) = if after.starts_with('?') {
            ("?>", true)
        } else if after.starts_with("!--") {
            ("-->", true)
        } else if after.starts_with('!') {
            (">", true)
        } else {
            (">", false)
        };
        let end = after
            .find(terminator)
            .context("the .xip table of contents is cut off")?;
        let tag = &after[..end];
        rest = &after[end + terminator.len()..];
        if skip {
            continue;
        }
        if let Some(name) = tag.strip_prefix('/') {
            out.push(Tag::Close(name.trim()));
            continue;
        }
        let (body, empty) = match tag.strip_suffix('/') {
            Some(body) => (body, true),
            None => (tag, false),
        };
        let body = body.trim();
        let (name, attrs) = body.split_once(char::is_whitespace).unwrap_or((body, ""));
        out.push(if empty {
            Tag::Empty { name, attrs }
        } else {
            Tag::Open { name, attrs }
        });
    }
    Ok(out)
}

#[derive(Default)]
struct PendingFile {
    name: Option<String>,
    offset: Option<u64>,
    length: Option<u64>,
    size: Option<u64>,
    encoding: Option<String>,
}

/// Collects every `<file>` that has `<data>`, with its full path.
fn parse_toc(xml: &str) -> Result<Vec<Entry>> {
    let mut entries = Vec::new();
    let mut elements: Vec<&str> = Vec::new();
    let mut files: Vec<PendingFile> = Vec::new();

    for tag in tags(xml)? {
        match tag {
            Tag::Open { name, attrs } => {
                if name == "file" {
                    files.push(PendingFile::default());
                }
                if name == "encoding" {
                    set_encoding(&elements, &mut files, attrs);
                }
                elements.push(name);
            }
            Tag::Empty { name, attrs } => {
                if name == "encoding" {
                    set_encoding(&elements, &mut files, attrs);
                }
            }
            Tag::Text(text) => {
                let (Some(&current), Some(file)) = (elements.last(), files.last_mut()) else {
                    continue;
                };
                let parent = elements.len().checked_sub(2).map(|i| elements[i]);
                match (parent, current) {
                    (Some("file"), "name") => file.name = Some(unescape(text.trim())),
                    (Some("data"), "offset") => file.offset = Some(number(text)?),
                    (Some("data"), "length") => file.length = Some(number(text)?),
                    (Some("data"), "size") => file.size = Some(number(text)?),
                    _ => {}
                }
            }
            Tag::Close(name) => {
                ensure!(
                    elements.pop() == Some(name),
                    "malformed .xip table of contents near </{name}>"
                );
                if name != "file" {
                    continue;
                }
                let file = files.pop().context("unbalanced <file> in .xip table of contents")?;
                if let (Some(offset), Some(length)) = (file.offset, file.length) {
                    let own = file.name.unwrap_or_default();
                    let mut path: Vec<&str> =
                        files.iter().filter_map(|f| f.name.as_deref()).collect();
                    path.push(&own);
                    entries.push(Entry {
                        name: path.join("/"),
                        offset,
                        length,
                        size: file.size.unwrap_or(length),
                        encoding: file
                            .encoding
                            .unwrap_or_else(|| "application/octet-stream".into()),
                    });
                }
            }
        }
    }
    Ok(entries)
}

/// `<encoding style="..."/>` counts only directly inside a file's `<data>`.
fn set_encoding(elements: &[&str], files: &mut [PendingFile], attrs: &str) {
    if elements.last() == Some(&"data")
        && let Some(file) = files.last_mut()
    {
        file.encoding = attr(attrs, "style");
    }
}

fn attr(attrs: &str, key: &str) -> Option<String> {
    for quote in ['"', '\''] {
        let pattern = format!("{key}={quote}");
        if let Some(start) = attrs.find(&pattern) {
            let value = &attrs[start + pattern.len()..];
            return value.find(quote).map(|end| unescape(&value[..end]));
        }
    }
    None
}

fn number(text: &str) -> Result<u64> {
    text.trim()
        .parse()
        .with_context(|| format!("bad number `{}` in .xip table of contents", text.trim()))
}

fn unescape(s: &str) -> String {
    s.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_nested_files_and_ignores_other_offsets() {
        let toc = r#"<?xml version="1.0" encoding="UTF-8"?>
<xar>
 <toc>
  <checksum style="sha1"><offset>0</offset><size>20</size></checksum>
  <signature style="RSA"><offset>20</offset><size>256</size></signature>
  <file id="1">
   <name>dir</name>
   <type>directory</type>
   <file id="2">
    <name>R&amp;D</name>
    <ea><name>com.apple.x</name><offset>9</offset><size>1</size></ea>
    <data>
     <length>10</length><offset>300</offset><size>40</size>
     <encoding style="application/x-gzip"/>
    </data>
   </file>
  </file>
  <file id="3">
   <name>Content</name>
   <data><offset>310</offset><length>5</length><size>5</size>
    <encoding style='application/octet-stream'></encoding></data>
  </file>
 </toc>
</xar>"#;
        let entries = parse_toc(toc).unwrap();
        assert_eq!(
            entries,
            vec![
                Entry {
                    name: "dir/R&D".into(),
                    offset: 300,
                    length: 10,
                    size: 40,
                    encoding: "application/x-gzip".into(),
                },
                Entry {
                    name: "Content".into(),
                    offset: 310,
                    length: 5,
                    size: 5,
                    encoding: "application/octet-stream".into(),
                },
            ]
        );
    }

    #[test]
    fn rejects_unbalanced_xml() {
        assert!(parse_toc("<xar><toc><file></toc></xar>").is_err());
    }
}

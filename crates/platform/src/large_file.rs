//! A file too large to be held, read in pieces: what a streaming check reads from (`xmlcraft_engine::stream_validation`). The
//! memory it takes does not grow with the file. Only a regular file is read, as much of it as it held when it was opened, and
//! whether it changed meanwhile can be asked at the end.

use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use xmlcraft_engine::FileStamp;
use xmlcraft_engine::stream_validation::TextPieces;
use xmlcraft_text::encoding::{PieceDecoder, SNIFFED};

use crate::files::stamp_of;

/// How many bytes are read at a time.
const CHUNK_BYTES: usize = 1 << 20;

/// The text of a file, a piece at a time, decoded as a file that is opened is.
pub struct FilePieces {
    path: PathBuf,
    file: File,
    /// What the file looked like when it was opened.
    before: FileStamp,
    decoder: PieceDecoder,
    chunk: Vec<u8>,
    /// Bytes of the file (as large as it was when opened) not yet read.
    left: u64,
    done: bool,
}

/// Read what there is into `into`, at most `left` bytes of the file.
fn read_some(file: &mut File, into: &mut [u8], left: u64) -> io::Result<usize> {
    let room = usize::try_from(left).unwrap_or(usize::MAX).min(into.len());
    let into = into.get_mut(..room).unwrap_or_default();
    loop {
        match file.read(into) {
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            read => return read,
        }
    }
}

fn not_regular() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, "not a regular file")
}

impl FilePieces {
    /// Open the file at `path`. (For ISO 8859 and US-ASCII the file is read through once first: the encoding it is read in
    /// depends on all its bytes.)
    pub fn open(path: &Path) -> io::Result<Self> {
        // Looking before opening keeps a pipe from blocking the open.
        if !fs::metadata(path)?.is_file() {
            return Err(not_regular());
        }
        let mut file = File::open(path)?;
        if !file.metadata()?.is_file() {
            return Err(not_regular());
        }
        let before = stamp_of(path)?;
        let mut chunk = vec![0; CHUNK_BYTES];
        let mut head = Vec::with_capacity(SNIFFED);
        (&mut file).take(SNIFFED as u64).read_to_end(&mut head)?;
        let mut decoder = PieceDecoder::new(&head);
        if decoder.needs_a_look() {
            file.seek(SeekFrom::Start(0))?;
            let mut left = before.len;
            while left > 0 {
                let read = read_some(&mut file, &mut chunk, left)?;
                if read == 0 {
                    break;
                }
                decoder.look(chunk.get(..read).unwrap_or_default());
                left = left.saturating_sub(read as u64);
            }
        }
        file.seek(SeekFrom::Start(0))?;
        Ok(Self { path: path.to_path_buf(), file, before, decoder, chunk, left: before.len, done: false })
    }

    /// The size of the file in bytes.
    pub fn len(&self) -> u64 {
        self.before.len
    }

    pub fn is_empty(&self) -> bool {
        self.before.len == 0
    }

    /// Some bytes could not be read in the encoding and were replaced by U+FFFD.
    pub fn lossy(&self) -> bool {
        self.decoder.lossy()
    }

    /// What the file looked like when it was opened.
    pub fn stamp(&self) -> FileStamp {
        self.before
    }

    /// Whether the file at the path is still the one that was opened, as far as its size, its times and its identity say.
    pub fn unchanged(&self) -> bool {
        stamp_of(&self.path).is_ok_and(|now| now == self.before)
    }
}

impl TextPieces for FilePieces {
    fn read_into(&mut self, into: &mut String) -> Result<bool, String> {
        if self.done {
            return Ok(false);
        }
        let had = into.len();
        // (A piece can give no character yet: half of one, or a byte-order mark.)
        while into.len() == had {
            let read = if self.left == 0 { 0 } else { read_some(&mut self.file, &mut self.chunk, self.left).map_err(|e| e.to_string())? };
            if read == 0 {
                if self.left > 0 {
                    return Err("the file became shorter while it was read".to_owned());
                }
                self.decoder.finish(into);
                self.done = true;
                break;
            }
            self.left = self.left.saturating_sub(read as u64);
            self.decoder.read(self.chunk.get(..read).unwrap_or_default(), into);
        }
        Ok(into.len() > had)
    }
}

#[cfg(test)]
mod tests {
    use xmlcraft_text::encoding::{Encoding, Unmappable, decode, encode, sniff};

    use super::*;

    fn all(pieces: &mut FilePieces) -> String {
        let mut text = String::new();
        let mut before = 0;
        while pieces.read_into(&mut text).unwrap() {
            assert!(text.len() > before, "a piece that says there is more brings some");
            before = text.len();
        }
        assert_eq!(text.len(), before, "the last call brings nothing");
        text
    }

    /// Larger than a chunk, so that characters are cut by the pieces.
    #[test]
    fn a_file_is_read_as_it_is_when_it_is_read_whole() {
        let dir = tempfile::tempdir().unwrap();
        let body = "<a>\u{e9}\u{65e5}\u{1F600}</a>\r\n".repeat(150_000);
        let utf16: Vec<u8> = [0xFF, 0xFE].into_iter().chain(body.encode_utf16().flat_map(u16::to_le_bytes)).collect();
        let latin1 = {
            let text = format!("<?xml version=\"1.0\" encoding=\"ISO-8859-1\"?>\n{}", "<a>caf\u{e9}</a>\n".repeat(150_000));
            encode(&text, Encoding::LATIN_1, false, Unmappable::Refuse).unwrap()
        };
        // Declared ISO-8859-1, with a byte far into the file that only windows-1252 has as a character.
        let windows = [latin1.clone(), vec![b'<', b'!', b'-', b'-', 0x80, b'-', b'-', b'>']].concat();
        let ascii_but_utf8 = [b"<?xml version=\"1.0\" encoding=\"US-ASCII\"?>\n".to_vec(), body.clone().into_bytes()].concat();
        let bad = [body.clone().into_bytes(), vec![0xC3]].concat();
        for (name, bytes) in
            [("u8", body.clone().into_bytes()), ("u16", utf16), ("latin1", latin1), ("windows", windows), ("ascii", ascii_but_utf8), ("bad", bad)]
        {
            let path = dir.path().join(name);
            fs::write(&path, &bytes).unwrap();
            let whole = decode(&bytes, &sniff(&bytes));
            let mut pieces = FilePieces::open(&path).unwrap();
            assert_eq!((pieces.len(), pieces.is_empty()), (bytes.len() as u64, false), "{name}");
            let text = all(&mut pieces);
            assert!(text == whole.text, "{name}: {} bytes of text, {} whole", text.len(), whole.text.len());
            assert_eq!(pieces.lossy(), name == "bad", "{name}");
            assert!(pieces.unchanged(), "{name}");
        }
    }

    #[test]
    fn a_file_that_changes_is_noticed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.xml");
        fs::write(&path, "<a/>").unwrap();
        let mut pieces = FilePieces::open(&path).unwrap();
        fs::write(&path, "<a/><!-- more -->").unwrap();
        assert!(!pieces.unchanged());
        // Only as much as it held is read, and a shorter one is an error, not a short document.
        assert_eq!(all(&mut pieces).len(), 4);
        let mut pieces = FilePieces::open(&path).unwrap();
        File::options().write(true).open(&path).unwrap().set_len(2).unwrap();
        let mut text = String::new();
        while pieces.read_into(&mut text).unwrap_or_default() {}
        assert!(pieces.read_into(&mut text).is_err() || !pieces.unchanged());
        assert!(FilePieces::open(dir.path()).is_err(), "a folder is not a file");
    }
}

//! Unpacks the app of macOS from its archive, which was checked against the signed list before.
//!
//! The release makes the archive with plain `ustar` entries: folders and files, nothing else. So
//! this reads only those, and never follows a name out of the folder.

use std::fs::{File, OpenOptions};
use std::io::{self, BufReader, Read, Write};
use std::path::{Component, Path, PathBuf};

use flate2::read::GzDecoder;

use crate::disk;

/// The only folder in the archive.
const TOP: &str = "LabTether Agent.app";
const BLOCK: usize = 512;
/// A Mac app with two agents, two helpers and two apps in it is far below this.
const MAX_BYTES: u64 = 1024 * 1024 * 1024;

struct Entry {
    /// Below the app's own folder. Empty for that folder itself.
    path: PathBuf,
    is_folder: bool,
    is_program: bool,
    size: u64,
}

/// Makes the folder `to` from the archive, and flushes all of it.
pub fn app(archive: &Path, to: &Path) -> io::Result<()> {
    disk::remove_all(to)?;
    disk::make_folder(to)?;
    let mut tar = GzDecoder::new(BufReader::new(File::open(archive)?));
    let mut folders = vec![to.to_owned()];
    let mut left = MAX_BYTES;
    let mut header = [0; BLOCK];
    loop {
        tar.read_exact(&mut header)?;
        if header.iter().all(|byte| *byte == 0) {
            break;
        }
        let entry = read_header(&header).ok_or_else(|| wrong("an entry that is not expected"))?;
        left = left
            .checked_sub(entry.size)
            .ok_or_else(|| wrong("too much in it"))?;
        let place = to.join(&entry.path);
        if !entry.is_folder {
            write_file(&mut tar, &place, &entry)?;
        } else if place != to {
            disk::make_folder(&place)?;
            folders.push(place);
        }
    }
    // The names of the files are on the disk with their folder.
    folders.iter().rev().try_for_each(|it| disk::flush(it))
}

fn write_file(tar: &mut impl Read, place: &Path, entry: &Entry) -> io::Result<()> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    let mut file = options.open(place)?;
    let written = io::copy(&mut tar.by_ref().take(entry.size), &mut file)?;
    if written != entry.size {
        return Err(wrong("half a file in it"));
    }
    file.flush()?;
    // Everybody at this Mac starts the app, whatever mask the agent's service has.
    disk::set_mode(&file, if entry.is_program { 0o755 } else { 0o644 })?;
    file.sync_all()?;
    let rest = entry.size.next_multiple_of(BLOCK as u64) - entry.size;
    io::copy(&mut tar.take(rest), &mut io::sink()).map(drop)
}

fn read_header(header: &[u8; BLOCK]) -> Option<Entry> {
    let text = |from: usize, len: usize| {
        let field = &header[from..from + len];
        let end = field.iter().position(|byte| *byte == 0).unwrap_or(len);
        std::str::from_utf8(&field[..end]).ok()
    };
    let number = |from, len| u64::from_str_radix(text(from, len)?.trim(), 8).ok();
    if text(257, 5)? != "ustar" {
        return None;
    }
    let is_folder = match header[156] {
        b'0' | 0 => false,
        b'5' => true,
        _ => return None,
    };
    let whole = Path::new(text(345, 155)?).join(text(0, 100)?);
    let path = whole.strip_prefix(TOP).ok()?;
    let is_plain = path
        .components()
        .all(|part| matches!(part, Component::Normal(_)));
    let is_named = is_folder || path.file_name().is_some();
    (is_plain && is_named).then_some(())?;
    Some(Entry {
        path: path.to_owned(),
        is_folder,
        is_program: number(100, 8)? & 0o100 != 0,
        size: if is_folder { 0 } else { number(124, 12)? },
    })
}

fn wrong(what: &str) -> io::Error {
    io::Error::other(format!("the archive of the app has {what}"))
}

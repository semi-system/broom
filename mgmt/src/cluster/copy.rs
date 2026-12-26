// cluster/copy.rs — a file of one server made equal to a file of another. The receiver says which blocks it has (their
// BLAKE3 sums), the sender answers with the ones that differ. A first copy, one that was cut off halfway, and the
// comparison of two files that were equal long ago are therefore the same thing: begin at the start, and only what is
// missing travels. Disks are mostly empty: what is a hole on both sides is skipped in one step, and zeros are never
// sent. No sockets here: files.rs asks.
use serde::{Deserialize, Serialize};
use std::fs::File;
use std::os::unix::fs::FileExt;
use std::path::Path;

pub const BLOCK: u64 = 64 << 10;
/// Blocks in one question: 8 MB.
pub const PIECE: u64 = 128;
/// The sum of a block of zeros, whatever its length.
pub const ZERO: &str = "";

/// What the receiver has from block `from` on.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Mine {
    pub from: u64,
    /// Of up to PIECE blocks. None: there is no data here before block `next`.
    pub sums: Vec<String>,
    #[serde(default)]
    pub next: u64,
}

/// The blocks that differ.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct Part {
    /// (number, sum). Those with another sum than ZERO follow in `bytes`, in this order.
    pub blocks: Vec<(u64, String)>,
    /// Where to go on.
    pub next: u64,
    /// Length of `bytes`, which travel behind the JSON.
    pub len: usize,
    #[serde(skip)]
    pub bytes: Vec<u8>,
}

fn sum(b: &[u8]) -> String {
    if b.iter().all(|x| *x == 0) {
        return ZERO.into();
    }
    blake3::hash(b).to_hex()[..32].to_string()
}

fn blocks(size: u64) -> u64 {
    size.div_ceil(BLOCK)
}

/// Length of block `n`: the last one may be short.
fn length(size: u64, n: u64) -> usize {
    (size - n * BLOCK).min(BLOCK) as usize
}

/// The first piece at or after block `from` with data in it, as its first block (`from` itself when it has some).
fn data_from(f: &File, size: u64, from: u64) -> u64 {
    use std::os::fd::AsRawFd;
    // SAFETY: lseek on an open file; no memory is touched.
    let at = unsafe { libc::lseek(f.as_raw_fd(), (from * BLOCK) as i64, libc::SEEK_DATA) };
    if at >= 0 {
        let b = at as u64 / BLOCK;
        return from + (b.saturating_sub(from)) / PIECE * PIECE;
    }
    match std::io::Error::last_os_error().raw_os_error() {
        Some(libc::ENXIO) => blocks(size), // no data any more
        _ => from,                         // this file system cannot tell
    }
}

/// The blocks of the piece at `from`.
fn read(f: &File, size: u64, from: u64) -> Result<Vec<u8>, String> {
    let end = ((from + PIECE) * BLOCK).min(size);
    let mut b = vec![0; (end - from * BLOCK) as usize];
    f.read_exact_at(&mut b, from * BLOCK)
        .map_err(|e| format!("read: {e}"))?;
    Ok(b)
}

pub fn mine(f: &File, size: u64, from: u64) -> Result<Mine, String> {
    let next = data_from(f, size, from);
    let sums = match next == from {
        true => read(f, size, from)?
            .chunks(BLOCK as usize)
            .map(sum)
            .collect(),
        false => Vec::new(),
    };
    Ok(Mine { from, sums, next })
}

/// The answer to `m`, from the sender's file.
pub fn part(f: &File, size: u64, m: &Mine) -> Result<Part, String> {
    let all = blocks(size);
    if m.from >= all || m.sums.len() as u64 > PIECE {
        return Err("no such place in the file".into());
    }
    let data = data_from(f, size, m.from);
    let end = (m.from + PIECE).min(all);
    let mut out = Part {
        next: end,
        ..Part::default()
    };
    if data > m.from {
        if m.sums.is_empty() {
            out.next = data.min(m.next).clamp(end, all);
        }
        let has = |(i, s): (u64, &String)| (s != ZERO).then(|| (m.from + i, ZERO.to_string()));
        out.blocks = (0..).zip(&m.sums).filter_map(has).collect();
        return Ok(out);
    }
    for (i, b) in read(f, size, m.from)?.chunks(BLOCK as usize).enumerate() {
        let s = sum(b);
        if m.sums.get(i).map_or(ZERO, |x| x) != s {
            if s != ZERO {
                out.bytes.extend_from_slice(b);
            }
            out.blocks.push((m.from + i as u64, s));
        }
    }
    out.len = out.bytes.len();
    Ok(out)
}

/// The sender's answer into the receiver's file. Every block is checked before the first is written. → bytes that came.
pub fn store(f: &File, size: u64, p: &Part) -> Result<u64, String> {
    let (mut todo, mut rest) = (Vec::new(), &p.bytes[..]);
    for (n, s) in &p.blocks {
        if *n >= blocks(size) {
            return Err("a block outside the file".into());
        }
        let len = length(size, *n);
        if s == ZERO {
            todo.push((*n, len, None));
            continue;
        }
        let (b, r) = rest.split_at_checked(len).ok_or("blocks are missing")?;
        if sum(b) != *s {
            return Err(format!("block {n} arrived damaged"));
        }
        todo.push((*n, len, Some(b)));
        rest = r;
    }
    if !rest.is_empty() {
        return Err("more came than was announced".into());
    }
    for (n, len, b) in todo {
        let at = n * BLOCK;
        let r = match b {
            Some(b) => f.write_all_at(b, at),
            None => crate::disk::punch_hole(f, at, len as u64)
                .or_else(|_| f.write_all_at(&vec![0; len], at)),
        };
        r.map_err(|e| format!("write: {e}"))?;
    }
    Ok(p.bytes.len() as u64)
}

/// Begin the copy `to` (new, `size` long) with what `from` has: an older version of the same file. Shares the blocks
/// where the file system can, else copies them.
pub fn seed(from: &Path, to: &Path, size: u64) -> Result<(), String> {
    use std::os::fd::AsRawFd;
    /// _IOW(0x94, 9, int)
    const FICLONE: libc::Ioctl = 0x4004_9409;
    let e = |e: std::io::Error| format!("{}: {e}", to.display());
    let a = File::open(from).map_err(|e| format!("{}: {e}", from.display()))?;
    let b = File::create(to).map_err(e)?;
    // SAFETY: both files are open; the argument is a file descriptor.
    if unsafe { libc::ioctl(b.as_raw_fd(), FICLONE, a.as_raw_fd()) } != 0 {
        crate::disk::copy_region(from, 0, None, to)?;
    }
    b.set_len(size).map_err(e)
}

#[cfg(test)]
#[path = "../../tests/unit/cluster/copy.rs"]
mod tests;

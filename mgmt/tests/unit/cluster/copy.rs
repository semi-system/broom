use super::*;
use std::path::PathBuf;

struct Dir(PathBuf);

impl Dir {
    fn new(name: &str) -> Dir {
        let d = std::env::temp_dir().join(format!("broom-copy-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        Dir(d)
    }
    fn file(&self, name: &str, size: u64, data: &[(u64, &[u8])]) -> File {
        let f = File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(true)
            .open(self.0.join(name))
            .unwrap();
        f.set_len(size).unwrap();
        for (at, d) in data {
            f.write_all_at(d, *at).unwrap();
        }
        f
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The whole copy of `from` into `to`: (questions, blocks sent, bytes sent).
fn run(from: &File, to: &File, size: u64) -> (usize, usize, usize) {
    let (mut at, mut n) = (0, (0, 0, 0));
    while at < size.div_ceil(BLOCK) {
        let m = mine(to, size, at).unwrap();
        let p = part(from, size, &m).unwrap();
        n = (n.0 + 1, n.1 + p.blocks.len(), n.2 + p.bytes.len());
        store(to, size, &p).unwrap();
        assert!(p.next > at, "no end");
        at = p.next;
    }
    n
}

fn all(f: &File) -> Vec<u8> {
    let mut v = vec![0; f.metadata().unwrap().len() as usize];
    f.read_exact_at(&mut v, 0).unwrap();
    v
}

fn noise(n: usize, seed: u8) -> Vec<u8> {
    let mut v = vec![0; n];
    blake3::Hasher::new()
        .update(&[seed])
        .finalize_xof()
        .fill(&mut v);
    v
}

fn holes(f: &File) -> u64 {
    use std::os::unix::fs::MetadataExt;
    f.sync_all().unwrap();
    f.metadata().unwrap().blocks() * 512
}

const B: usize = BLOCK as usize;

#[test]
fn a_new_copy_is_equal_and_a_second_pass_sends_nothing() {
    let d = Dir::new("new");
    // Data at both ends of a piece, in its middle, and an end that is no whole block.
    let size = (3 * PIECE + 5) * BLOCK + 777;
    let (x, y) = (noise(3 * B, 1), noise(777, 2));
    let last = (PIECE - 1) * BLOCK;
    let a = d.file(
        "a",
        size,
        &[
            (0, &x),
            (last, &x),
            (2 * PIECE * BLOCK + 5, &x),
            (size - 777, &y),
        ],
    );
    let b = d.file("b", size, &[]);
    let (_, _, bytes) = run(&a, &b, size);
    assert!(all(&a) == all(&b));
    assert!(bytes < 16 * B, "only data is sent: {bytes}");
    assert!(holes(&b) <= holes(&a) + 4 * BLOCK, "holes stay holes");
    let (_, blocks, bytes) = run(&a, &b, size);
    assert_eq!((blocks, bytes), (0, 0));
}

#[test]
fn only_what_differs_is_sent() {
    let d = Dir::new("diff");
    let size = 2 * PIECE * BLOCK;
    let x = noise(size as usize, 3);
    let (a, b) = (d.file("a", size, &[(0, &x)]), d.file("b", size, &[(0, &x)]));
    a.write_all_at(b"changed", 9 * BLOCK + 4).unwrap();
    let (_, blocks, bytes) = run(&a, &b, size);
    assert_eq!((blocks, bytes), (1, B));
    assert!(all(&a) == all(&b));
}

/// The copy has data where the source has none: a block of zeros, a whole piece, the end of the file.
#[test]
fn what_is_empty_there_becomes_empty_here() {
    let d = Dir::new("zero");
    let size = 3 * PIECE * BLOCK + 99;
    let x = noise(size as usize, 4);
    let a = d.file("a", size, &[(0, &x[..5 * B])]);
    a.write_all_at(&vec![0; B], 2 * BLOCK).unwrap();
    let b = d.file("b", size, &[(0, &x)]);
    let (_, _, bytes) = run(&a, &b, size);
    assert_eq!(bytes, 0, "zeros are not sent");
    assert!(all(&a) == all(&b));
    assert!(holes(&b) <= 6 * BLOCK, "{}", holes(&b));
}

#[test]
fn an_empty_disk_takes_one_question() {
    let d = Dir::new("big");
    let size = 1 << 40;
    let (a, b) = (d.file("a", size, &[]), d.file("b", size, &[]));
    assert_eq!(run(&a, &b, size), (1, 0, 0));
    let one = noise(B, 5);
    a.write_all_at(&one, size / 2).unwrap();
    let (n, blocks, _) = run(&a, &b, size);
    assert!(n <= 4 && blocks == 1, "{n} {blocks}");
    let mut got = vec![0; B];
    b.read_exact_at(&mut got, size / 2).unwrap();
    assert!(got == one);
}

#[test]
fn damaged_or_senseless_blocks_change_nothing() {
    let d = Dir::new("bad");
    let size = 4 * BLOCK;
    let x = noise(size as usize, 6);
    let (a, b) = (d.file("a", size, &[(0, &x)]), d.file("b", size, &[]));
    let good = part(&a, size, &mine(&b, size, 0).unwrap()).unwrap();
    assert_eq!(good.blocks.len(), 4);
    let mut flipped = good.clone();
    flipped.bytes[3 * B + 1] ^= 1;
    let mut short = good.clone();
    short.bytes.truncate(3 * B);
    let mut beyond = good.clone();
    beyond.blocks[3].0 = 4;
    let mut long = good.clone();
    long.bytes.push(0);
    for p in [flipped, short, beyond, long] {
        assert!(store(&b, size, &p).is_err());
        assert!(all(&b).iter().all(|x| *x == 0), "nothing was written");
    }
    assert_eq!(store(&b, size, &good).unwrap(), size);
    assert!(all(&a) == all(&b));
}

/// A question about a place outside the file, or with more sums than a piece has.
#[test]
fn senseless_questions_are_refused() {
    let d = Dir::new("ask");
    let a = d.file("a", BLOCK, &[(0, b"x")]);
    let ask = |from, sums: usize| Mine {
        from,
        sums: vec![ZERO.into(); sums],
        next: 0,
    };
    assert!(part(&a, BLOCK, &ask(1, 0)).is_err());
    assert!(part(&a, BLOCK, &ask(u64::MAX, 1)).is_err());
    assert!(part(&a, BLOCK, &ask(0, PIECE as usize + 1)).is_err());
    assert_eq!(part(&a, BLOCK, &ask(0, 1)).unwrap().blocks.len(), 1);
}

#[test]
fn a_seed_saves_the_transfer() {
    let d = Dir::new("seed");
    let size = PIECE * BLOCK;
    let x = noise(size as usize, 7);
    let old = d.file("old", size, &[(0, &x)]);
    let a = d.file(
        "a",
        size + BLOCK,
        &[(0, &x), (BLOCK, b"new"), (size, b"grown")],
    );
    drop(old);
    seed(&d.0.join("old"), &d.0.join("copy"), size + BLOCK).unwrap();
    let b = File::options()
        .read(true)
        .write(true)
        .open(d.0.join("copy"))
        .unwrap();
    let (_, blocks, _) = run(&a, &b, size + BLOCK);
    assert_eq!(blocks, 2);
    assert!(all(&a) == all(&b));
}

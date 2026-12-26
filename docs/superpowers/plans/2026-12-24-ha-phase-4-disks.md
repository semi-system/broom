# HA phase 4: every server has the disks

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** goldens, games disks, hybrid images, ISO files and driver packages of the primary are copied to every secondary, which serves them under the same target names.

**Architecture:** the primary lists what it has; a secondary compares that with its own files and fetches what is missing over the TLS link, 8 MB at a time. One algorithm copies every file: the receiver sends the BLAKE3 sums of the blocks it has, the sender answers with the blocks that differ. That makes a first copy, a copy cut off halfway and a comparison after a long absence the same thing. Each server tells the primary what it holds; the primary keeps a layer until the others have it.

**Tech stack:** Rust, `cluster/link.rs` (TLS 1.3), blake3, the iSCSI daemon's layered disks (`iscsid/games.rs`).

**Spec:** [HA design](../specs/2026-12-24-ha-design.md), "Goldens, games disks and images".

## Global constraints
- A version is used only when it is complete and checked. Nothing incomplete is ever served, also after a crash.
- The same IQN on every server.
- A server away for more than 7 days no longer holds layers back.
- Copying over the LAN is limited; over a direct cable it is not.
- Maintenance only on the primary.
- A single server behaves exactly as before.
- Files a server had before it joined are never deleted or overwritten: they are set aside.

## Review focus
- Power cut at any step of installing a copy: the disk is the old one or the new one, never a mix.
- A golden deleted and made again under the same name: nobody keeps blocks of the old one, nor a base layer built on it.
- The primary merges while a copy runs.
- No room on the secondary: said on the page, tried again, and the rest is copied all the same.
- A primary with an address change, a disk that grew, a name that is only a link to another volume.

## Decisions
- **A version has an identity**, not only a number: `ids.json` next to `golden.img` gives each version a random id, made by the primary when it first lists it. Two servers that both saved "version 8" are found out by it. No change to what Save or a merge writes.
- **An image's identity** is a hash of its publish generation, its sha256 and the size and time of each file. File times are copied, so both servers compute the same one.
- `cluster/copies.json` on each server lists what came from the cluster or is known to be in it. Only that may be replaced or deleted.
- The iSCSI daemon opens a new `layer-<n>` it finds when it is given its settings again: no new daemon command.
- A secondary keeps the versions the primary keeps.

---

### Task 1: copying a file by its blocks
**Files:** create `mgmt/src/cluster/copy.rs`, `mgmt/tests/unit/cluster/copy.rs`.

**Produces:** `Mine { from, sums, next }`, `Part { blocks, next, len, bytes }`, `mine(&File, size, from) -> Mine`, `part(&File, size, &Mine) -> Part`, `store(&File, size, &Part) -> Result<u64, String>` (bytes written; a wrong sum is an error and writes nothing), `seed(from, to)`.

- [ ] Tests: a new file equal to the source, holes stay holes; a second pass sends nothing; one changed block sends one block; data where the source has a hole becomes a hole; an odd length; a damaged block is refused; a 1 TB empty file takes one question.
- [ ] Implement, run `unit copy`, commit.

### Task 2: which versions a disk has, and what is missing
**Files:** create `mgmt/src/cluster/disk.rs`, `mgmt/tests/unit/cluster/disk.rs`.

**Produces:** `Disk { size, base, ids }`, `read(dir, file) -> Option<Disk>`, `need(local, remote) -> Need { Nothing, Layers(from..=to), Back(to), Whole { same } }`, `keep(...)`, `put_layer`, `put_whole` (two steps, `finish(dir)` completes one that was cut off), `back`, `set_aside(path)`.

- [ ] Tests: each row of `need`; `put_whole` stopped after every single step and completed by `finish`; ids of old versions kept after a merge; `keep` with a server that has nothing, one that is away for 8 days, one that is up to date, and pins; `set_aside` of a folder that is a link.
- [ ] Implement, run, commit.

### Task 3: the daemon opens a layer that was copied
**Files:** `mgmt/src/iscsid/games.rs`, its unit test.
- [ ] Test: a complete `layer-1` appears, `set` again → version 1 is served, a session on version 0 stays on it; a `layer-3` without a `layer-2` is not opened.
- [ ] Implement in `Registry::set_one`, run, commit.

### Task 4: lists, requests and the copying itself
**Files:** create `mgmt/src/cluster/files.rs`; modify `cluster.rs`, `link.rs`, `diskless.rs`, `games.rs`, `publish.rs`, `goldenram.rs`, `winstage/mod.rs`, `drivers.rs`.

**Produces:** `Ask::Things { have }`, `Ask::Part { .. }`, `Answer::Things { list, have }`, `Answer::Part`; `files::have(server) `, `files::keep_from(kind, name, pins, retain)`, `files::away(kind, name)`.
- [ ] Integration test `disks_reach_the_other_server`: a golden with data, a games disk, a Linux image, an ISO and a driver made on the first server are read from the second by iSCSI/HTTP under the same names; a saved version follows; the first server does not merge it away before; one deleted there goes here.
- [ ] Integration test `a_copy_cut_off_goes_on`: the second server is killed during a copy; nothing incomplete is served; it completes after the start.
- [ ] Integration test `what_a_server_had_before_is_kept`.
- [ ] Implement, run, commit.

### Task 5: the page
**Files:** `static/page-servers.html`, `64-servers.js`, `static/i18n/*.json`.
- [ ] "Disks on each server": one row per item, "on 1 of 2 servers (copying, 64 %)", the reason when a server cannot.
- [ ] Web UI tests, commit.

### Task 6: whole suite, review, one fix pass, push, PR and issue

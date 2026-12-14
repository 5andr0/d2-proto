use super::{CHECKPOINT, CHUNK, CONTROL, Control, decode_control, invalid, io, wire};
use crate::layout::d2r_stash_chunk::{D2rStashChunk as Chunk, Header};
use crate::open_game::D2R_UPLOAD_LIMIT;
use d2_save::save_header::{MAGIC, checksum};
use d2_save::stash::{SECTION_COUNT, Stash, sections};

/// A full replacement, never a partial file. Realm clients receive an empty
/// character field and must keep both images off local persistent storage.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snapshot {
    pub generation: u64,
    pub final_save: bool,
    pub character: Vec<u8>,
    pub stash: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Update {
    Snapshot(Snapshot),
    Result { nonce: u32, generation: u64, accepted: bool },
    /// A complete replacement mask for this player. Zero clears all three effects.
    Rewards { owner_id: u32, enabled: u8 },
}

fn check_character(bytes: &[u8]) -> io::Result<()> {
    if bytes.len() < 0xf9 || bytes.len() >= D2R_UPLOAD_LIMIT as usize || bytes[..4] != MAGIC
        || bytes[4..8] != 105u32.to_le_bytes() || bytes[0xf8] != 3
        || bytes[8..12] != (bytes.len() as u32).to_le_bytes()
        || bytes[12..16] != checksum(bytes).to_le_bytes()
    {
        return Err(invalid("invalid native paired character header, length or checksum"));
    }
    Ok(())
}

fn file_frames(character: &[u8], stash: &[u8]) -> io::Result<Vec<Vec<u8>>> {
    if !character.is_empty() {
        check_character(character)?;
    }
    let parts = sections(stash)?;
    let mut frames = Vec::new();
    for file in std::iter::once(character).chain(parts) {
        for (i, data) in file.chunks(255).enumerate() {
            frames.push(Chunk {
                header: Header { length: data.len() as u8, new_file: (i == 0).into() },
                data: data.to_vec(), trailing: Vec::new(),
            }.encode());
        }
    }
    frames.push(Chunk::default().encode());
    Ok(frames)
}

/// A new connection always starts at zero. An absent local stash is represented
/// on the wire by a complete initialized file, never by a missing section.
pub fn upload_frames(character: &[u8], stash: &[u8], generation: u64) -> io::Result<Vec<Vec<u8>>> {
    if character.is_empty() || generation != 0 {
        return Err(invalid("expected an initial paired upload"));
    }
    if stash.is_empty() {
        file_frames(character, &Stash::empty_bytes())
    } else {
        file_frames(character, stash)
    }
}

impl Snapshot {
    fn crc(&self) -> u32 {
        let mut h = crc32fast::Hasher::new();
        h.update(&self.generation.to_le_bytes());
        h.update(&[u8::from(self.final_save)]);
        h.update(&self.character);
        h.update(&self.stash);
        h.finalize()
    }

    /// The complete native stream, then its distinct server confirmation.
    pub fn frames(&self) -> io::Result<Vec<Vec<u8>>> {
        if self.generation == 0 {
            return Err(invalid("missing checkpoint generation"));
        }
        let mut frames = file_frames(&self.character, &self.stash)?;
        frames.push(Control {
            header: wire::Header { kind: CHECKPOINT, generation: self.generation },
            checkpoint: Some(wire::Checkpoint { final_save: self.final_save.into(), crc32: self.crc() }),
            ..Default::default()
        }.encode());
        Ok(frames)
    }
}

/// One bounded, ordered native transfer. A short packet never ends a file
/// by itself. A full-size last packet is also a valid file boundary.
#[derive(Default)]
struct Stream {
    character: Vec<u8>,
    stash: Vec<u8>,
    lengths: [usize; SECTION_COUNT],
    files: usize,
    continued: bool,
    ended: bool,
}

impl Stream {
    fn push(&mut self, frame: &[u8], realm: bool) -> io::Result<bool> {
        if self.ended || frame.len() > 258 {
            return Err(invalid("unexpected save chunk"));
        }
        let packet = Chunk::decode(frame).map_err(invalid)?;
        if !packet.trailing.is_empty() {
            return Err(invalid("excess data in save chunk"));
        }
        let start = packet.header.new_file == 1;
        let char_files = usize::from(!realm);
        if packet.data.is_empty() {
            if start || self.files != char_files + SECTION_COUNT {
                return Err(invalid("premature or invalid save terminator"));
            }
            if !realm {
                check_character(&self.character)?;
            }
            let slices = sections(&self.stash)?;
            if self.lengths != slices.map(<[u8]>::len) {
                return Err(invalid("stash boundaries disagree with file lengths"));
            }
            self.ended = true;
            return Ok(true);
        }
        if start {
            if self.files >= char_files + SECTION_COUNT {
                return Err(invalid("too many save files"));
            }
            self.files += 1;
        } else if !self.continued {
            return Err(invalid("unexpected file continuation"));
        }
        self.continued = packet.data.len() == 255;
        if self.files == char_files {
            if self.character.len() + packet.data.len() >= D2R_UPLOAD_LIMIT as usize {
                return Err(invalid("oversized character upload"));
            }
            self.character.extend(packet.data);
        } else {
            let length = &mut self.lengths[self.files - char_files - 1];
            *length += packet.data.len();
            if *length > u16::MAX as usize {
                return Err(invalid("oversized stash section"));
            }
            self.stash.extend(packet.data);
        }
        Ok(false)
    }

    fn finish(self, generation: u64, final_save: bool) -> Snapshot {
        Snapshot { generation, final_save, character: self.character, stash: self.stash }
    }
}

/// Server-side, one per admitted TCP/IP connection. Never construct on realm.
#[derive(Default)]
pub struct Upload {
    stream: Stream,
    closed: bool,
}

impl Upload {
    pub fn push(&mut self, frame: &[u8]) -> io::Result<Option<Snapshot>> {
        if self.closed {
            return Err(invalid("paired upload already closed"));
        }
        self.closed = true;
        if self.stream.push(frame, false)? {
            return Ok(Some(std::mem::take(&mut self.stream).finish(0, false)));
        }
        self.closed = false;
        Ok(None)
    }
}

/// One inbox per connection. A framing error poisons the inbox and an orderly
/// final save seals it. Missing final confirmation cannot publish a partial pair.
pub struct Inbox {
    realm: bool,
    generation: u64,
    last_nonce: u32,
    stream: Stream,
    closed: bool,
    awaiting_snapshot: bool,
}

impl Inbox {
    pub fn new(generation: u64) -> Self {
        Self {
            realm: false, generation, stream: Stream::default(), last_nonce: 0,
            closed: false, awaiting_snapshot: false,
        }
    }

    pub fn realm() -> Self {
        Self { realm: true, ..Self::new(0) }
    }

    pub fn push(&mut self, frame: &[u8]) -> io::Result<Option<Update>> {
        if self.closed {
            return Err(invalid("closed stash inbox"));
        }
        let result = self.receive(frame);
        if result.is_err() {
            self.closed = true;
            self.stream = Stream::default();
        }
        result
    }

    fn receive(&mut self, frame: &[u8]) -> io::Result<Option<Update>> {
        match frame.first().copied() {
            Some(CHUNK) => {
                self.stream.push(frame, self.realm)?;
                return Ok(None);
            }
            Some(CONTROL) => (),
            _ => return Err(invalid("expected stash traffic")),
        }
        let msg = decode_control(frame)?;
        let generation = msg.header.generation;
        if let Some(rewards) = msg.rewards {
            if self.stream.files != 0 || self.awaiting_snapshot || generation != self.generation {
                return Err(invalid("out-of-order Chronicle appearance"));
            }
            return Ok(Some(Update::Rewards { owner_id: rewards.owner_id, enabled: rewards.enabled }));
        }
        if let Some(result) = msg.result {
            if self.stream.files != 0 || self.awaiting_snapshot || generation != self.generation
                || result.nonce <= self.last_nonce {
                return Err(invalid("out-of-order stash result"));
            }
            self.last_nonce = result.nonce;
            let accepted = result.accepted != 0;
            self.awaiting_snapshot = accepted;
            return Ok(Some(Update::Result { nonce: result.nonce, generation, accepted }));
        }
        let checkpoint = msg.checkpoint.ok_or_else(|| invalid("expected checkpoint"))?;
        if !self.stream.ended || Some(generation) != self.generation.checked_add(1) {
            return Err(invalid("incomplete or stale checkpoint"));
        }
        let snapshot = std::mem::take(&mut self.stream).finish(generation, checkpoint.final_save != 0);
        if snapshot.crc() != checkpoint.crc32 {
            return Err(invalid("checkpoint integrity failure"));
        }
        self.generation = generation;
        self.awaiting_snapshot = false;
        self.closed = snapshot.final_save;
        Ok(Some(Update::Snapshot(snapshot)))
    }
}

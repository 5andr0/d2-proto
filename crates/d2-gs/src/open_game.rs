//! The open (TCP/IP) game session: the constants of its join request and the character save transfer.
//!
//! In an open game the client keeps its character: it uploads the save in C2S 0x6C parts right after its
//! join request (0x68), and the server returns the save it wrote in S2C 0xB3 parts when the player leaves (and
//! when a quest ends the game). `spec/d2gs/tcpip_session.md` describes the whole session.
//!
//! - Upload: [`upload_parts`] splits a save as the client does; [`UploadAssembler`] joins the parts as the
//!   server does.
//! - Return: [`return_parts`] splits a save as the server does; [`ReturnAssembler`] joins the parts as the
//!   client does.
//!
//! The parts are the generated catalogue messages (`c2s::SaveUpload`, `s2c::SavePart`); encode and decode
//! them through `ClientMessage` / `ServerMessage`.
//!
//! Only after both peers agree to D2R saves, use [`upload_parts_d2r`], [`UploadAssembler::new_d2r`] and
//! [`ReturnAssembler::new_d2r`]. The messages and [`return_parts`] are the same in both modes.

use crate::d2gs_messages::{c2s, s2c};

/// TCP port of the game server.
pub const GAME_PORT: u16 = 4000;
/// The game id an open-game client joins: it always asks for the first game of the server.
pub const OPEN_GAME_ID: u16 = 1;
/// The client version in a join request (0x68 `version`); the open-game join refuses any other.
pub const CLIENT_VERSION: u32 = 0x0E;
/// 0x68 `product_constant` of an expansion client. The server does not check it.
pub const PRODUCT_EXPANSION: u32 = 0xED5F_CC50;
/// 0x68 `product_constant` of a classic client. The server does not check it.
pub const PRODUCT_CLASSIC: u32 = 0x2185_EDD6;
/// 0x68 `join_constant`, the same for every client.
pub const JOIN_CONSTANT: u32 = 0x91A5_19B6;
/// Players in one game.
pub const MAX_PLAYERS: usize = 8;
/// The server's first message on every game connection, sent raw (no length prefix, not compressed): 0xAF with
/// mode 1, which turns compression on for every later server message.
pub const GREETING: [u8; 2] = [0xAF, 0x01];
/// The greeting of a connection whose server messages stay raw (mode 0).
pub const GREETING_RAW: [u8; 2] = [0xAF, 0x00];

/// Data bytes in one save part, both directions.
pub const PART_MAX: usize = 0xFF;
/// Classic upload sizes must be below this limit.
pub const UPLOAD_LIMIT: u32 = 0x2000;
/// Negotiated D2R saves in either direction must be nonempty and below this limit.
pub const D2R_UPLOAD_LIMIT: u32 = 1_048_576;

/// A save transfer the protocol cannot carry or a part sequence that does not join.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SaveTransferError {
    /// A total at or above the selected transfer limit.
    TooLarge { size: u32 },
    /// A part that does not fit the transfer. D2R also rejects an empty save, an unexpected part
    /// length or a part outside a valid sequence here.
    Overflow { received: usize, part: usize, size: u32 },
    /// A part whose total differs from the first part's.
    SizeChanged { first: u32, part: u32 },
    /// A part with more than [`PART_MAX`] data bytes.
    PartTooLong { part: usize },
}

impl std::fmt::Display for SaveTransferError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match *self {
            Self::TooLarge { size } if size >= D2R_UPLOAD_LIMIT => write!(
                f, "save of {size} bytes, classic uploads stay below {UPLOAD_LIMIT}, D2R saves below {D2R_UPLOAD_LIMIT}"
            ),
            Self::TooLarge { size } => write!(f, "save of {size} bytes, uploads stay below {UPLOAD_LIMIT}"),
            Self::Overflow { received: 0, part: 0, size: 0 } => write!(f, "empty D2R save"),
            Self::Overflow { received, part, size } => {
                write!(f, "save part of {part} bytes after {received} of {size} bytes")
            }
            Self::SizeChanged { first, part } => write!(f, "save part for {part} bytes after a first part for {first}"),
            Self::PartTooLong { part } => write!(f, "save part of {part} bytes, at most {PART_MAX}"),
        }
    }
}

impl std::error::Error for SaveTransferError {}

/// The 0x6C parts of a save upload, in order: 255-byte parts, then one last part with the rest, which is empty
/// when the size is a multiple of 255. Every part carries the whole size. A save of [`UPLOAD_LIMIT`] bytes or
/// more is refused: the server does not accept it.
pub fn upload_parts(save: &[u8]) -> Result<Vec<c2s::SaveUpload>, SaveTransferError> {
    let size = u32::try_from(save.len()).unwrap_or(u32::MAX);
    if size >= UPLOAD_LIMIT {
        return Err(SaveTransferError::TooLarge { size });
    }
    Ok(split_upload(save, size))
}

/// Split a negotiated D2R upload into the same 0x6C parts as [`upload_parts`].
pub fn upload_parts_d2r(save: &[u8]) -> Result<Vec<c2s::SaveUpload>, SaveTransferError> {
    let size = u32::try_from(save.len()).unwrap_or(u32::MAX);
    check_d2r_size(size)?;
    Ok(split_upload(save, size))
}

fn check_d2r_size(size: u32) -> Result<(), SaveTransferError> {
    match size {
        0 => Err(SaveTransferError::Overflow { received: 0, part: 0, size }),
        D2R_UPLOAD_LIMIT.. => Err(SaveTransferError::TooLarge { size }),
        _ => Ok(()),
    }
}

fn split_upload(save: &[u8], size: u32) -> Vec<c2s::SaveUpload> {
    let (full, rest) = save.as_chunks::<PART_MAX>();
    let part = |data: &[u8]| c2s::SaveUpload { save_size: size, data: data.to_vec(), pad_trailer: 0 };
    full.iter().map(|data| part(data)).chain([part(rest)]).collect()
}

/// The 0xB3 parts of a returned save, in order: at most 255 bytes each, the first with `first_part` 1. An empty
/// save has no parts.
pub fn return_parts(save: &[u8]) -> Vec<s2c::SavePart> {
    let size = u32::try_from(save.len()).unwrap_or(u32::MAX);
    save.chunks(PART_MAX)
        .enumerate()
        .map(|(index, data)| s2c::SavePart { first_part: u8::from(index == 0), save_size: size, data: data.to_vec() })
        .collect()
}

/// The server side of an upload: joins the 0x6C parts of one client.
///
/// The first part fixes the size. Classic uploads must stay below [`UPLOAD_LIMIT`] and may finish
/// with empty parts after all bytes have arrived. See [`Self::new_d2r`] for negotiated transfers.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UploadAssembler {
    size: Option<u32>,
    data: Vec<u8>,
    d2r: bool,
    complete: bool,
}

impl UploadAssembler {
    pub fn new() -> Self {
        Self::default()
    }

    /// Accept a negotiated D2R upload. Full parts must be followed by exactly one short final part,
    /// empty for multiples of [`PART_MAX`]. Rejected parts leave the upload ready for a corrected part.
    pub fn new_d2r() -> Self {
        Self { d2r: true, ..Self::default() }
    }

    /// Add a part; `true` when the save is complete.
    pub fn push(&mut self, part: &c2s::SaveUpload) -> Result<bool, SaveTransferError> {
        if part.data.len() > PART_MAX {
            return Err(SaveTransferError::PartTooLong { part: part.data.len() });
        }
        let size = match self.size {
            Some(first) if first != part.save_size => {
                return Err(SaveTransferError::SizeChanged { first, part: part.save_size })
            }
            Some(first) => first,
            None if self.d2r => {
                check_d2r_size(part.save_size)?;
                part.save_size
            }
            None if part.save_size >= UPLOAD_LIMIT => return Err(SaveTransferError::TooLarge { size: part.save_size }),
            None => part.save_size,
        };
        let received = self.data.len();
        let remaining = size as usize - received;
        if part.data.len() > remaining || (self.d2r && (self.complete || part.data.len() != remaining.min(PART_MAX))) {
            return Err(SaveTransferError::Overflow { received, part: part.data.len(), size });
        }
        self.size = Some(size);
        self.data.extend_from_slice(&part.data);
        self.complete = self.data.len() == size as usize && (!self.d2r || part.data.len() < PART_MAX);
        Ok(self.is_complete())
    }

    /// The upload size, once a part arrived.
    pub fn size(&self) -> Option<u32> {
        self.size
    }

    /// The bytes received so far.
    pub fn received(&self) -> &[u8] {
        &self.data
    }

    pub fn is_complete(&self) -> bool {
        self.complete
    }

    /// The whole save, once complete.
    pub fn save(&self) -> Option<&[u8]> {
        self.is_complete().then_some(self.data.as_slice())
    }
}

/// The client side of a returned save: joins 0xB3 parts.
///
/// A part with `first_part` set restarts the transfer. Classic returns use each part's own size and
/// may start without the flag. See [`Self::new_d2r`] for negotiated transfers.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ReturnAssembler {
    data: Vec<u8>,
    started: bool,
    // Classic has no fixed total. A negotiated return reserves zero for the idle state.
    d2r_size: Option<u32>,
}

impl ReturnAssembler {
    pub fn new() -> Self {
        Self::default()
    }

    /// Accept negotiated D2R returns. A valid first part (flag 1) starts or replaces a transfer.
    /// Continuations (flag 0) must name that same size. Every part must make progress.
    pub fn new_d2r() -> Self {
        Self { d2r_size: Some(0), ..Self::default() }
    }

    /// Add a part; the whole save when this part completes it.
    pub fn push(&mut self, part: &s2c::SavePart) -> Result<Option<Vec<u8>>, SaveTransferError> {
        if part.data.len() > PART_MAX {
            return Err(SaveTransferError::PartTooLong { part: part.data.len() });
        }
        let restart = part.first_part != 0;
        let received = if restart { 0 } else { self.data.len() };
        let size = part.save_size;
        let invalid = SaveTransferError::Overflow { received, part: part.data.len(), size };
        if let Some(first) = self.d2r_size {
            check_d2r_size(size)?;
            if part.data.is_empty() || part.first_part > 1 || (!restart && !self.started) {
                return Err(invalid);
            }
            if !restart && size != first {
                return Err(SaveTransferError::SizeChanged { first, part: size });
            }
        }
        if received + part.data.len() > size as usize {
            // Only classic discards a pending return on a malformed replacement.
            if restart && self.d2r_size.is_none() {
                self.data.clear();
            }
            return Err(invalid);
        }
        if restart {
            self.data.clear();
        }
        self.data.extend_from_slice(&part.data);
        self.started = self.data.len() != size as usize;
        if let Some(first) = &mut self.d2r_size {
            *first = if self.started { size } else { 0 };
        }
        if !self.started {
            return Ok(Some(std::mem::take(&mut self.data)));
        }
        Ok(None)
    }

    /// Whether an unfinished transfer is open.
    pub fn in_progress(&self) -> bool {
        self.started
    }
}

/// The 0x68 join request of an open-game client: game id [`OPEN_GAME_ID`], [`CLIENT_VERSION`], the product
/// constant of the client's edition and [`JOIN_CONSTANT`]. `token` is the client's configured game hash (0
/// unless set); the open-game join does not check it. `name` is the character name, at most 15 bytes.
pub fn join_request(token: u32, class_id: u8, expansion: bool, locale: u8, name: &[u8]) -> c2s::JoinGame {
    c2s::JoinGame {
        token,
        game_id: OPEN_GAME_ID,
        class_id,
        version: CLIENT_VERSION,
        product_constant: if expansion { PRODUCT_EXPANSION } else { PRODUCT_CLASSIC },
        join_constant: JOIN_CONSTANT,
        locale,
        client_name: name.to_vec(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn save(len: usize) -> Vec<u8> {
        (0..len).map(|i| (i * 7 + 3) as u8).collect()
    }

    #[test]
    fn upload_parts_follow_the_client() {
        for len in [0, 1, 254, 255, 256, 510, 1000, 0x1FFF] {
            let bytes = save(len);
            let parts = upload_parts(&bytes).unwrap();
            assert_eq!(parts.len(), len / PART_MAX + 1, "len {len}");
            assert!(parts[..parts.len() - 1].iter().all(|p| p.data.len() == PART_MAX));
            assert_eq!(parts.last().unwrap().data.len(), len % PART_MAX);
            assert!(parts.iter().all(|p| p.save_size == len as u32 && p.pad_trailer == 0));
            let mut server = UploadAssembler::new();
            let done: Vec<bool> = parts.iter().map(|p| server.push(p).unwrap()).collect();
            assert!(done.last().copied().unwrap());
            if len % PART_MAX == 0 && len > 0 {
                // The empty last part arrives after the save is already complete.
                assert!(done[done.len() - 2]);
            }
            assert_eq!(server.save(), Some(bytes.as_slice()));
        }
        assert_eq!(upload_parts(&save(0x2000)), Err(SaveTransferError::TooLarge { size: 0x2000 }));
    }

    #[test]
    fn upload_assembler_refusals() {
        let part = |size: u32, len: usize| c2s::SaveUpload { save_size: size, data: vec![0; len], pad_trailer: 0 };
        let mut server = UploadAssembler::new();
        assert_eq!(server.push(&part(0x2000, 1)), Err(SaveTransferError::TooLarge { size: 0x2000 }));
        assert_eq!(server.size(), None);
        assert_eq!(server.push(&part(300, 255)), Ok(false));
        assert_eq!(server.push(&part(301, 45)), Err(SaveTransferError::SizeChanged { first: 300, part: 301 }));
        assert_eq!(server.push(&part(300, 46)), Err(SaveTransferError::Overflow { received: 255, part: 46, size: 300 }));
        assert_eq!(server.push(&part(300, 45)), Ok(true));
        assert_eq!(server.push(&part(300, 0)), Ok(true));
        assert_eq!(server.push(&part(300, 1)), Err(SaveTransferError::Overflow { received: 300, part: 1, size: 300 }));
        assert_eq!(server.push(&part(300, 256)), Err(SaveTransferError::PartTooLong { part: 256 }));
    }

    #[test]
    fn return_parts_follow_the_server() {
        assert!(return_parts(&[]).is_empty());
        for len in [1, 255, 256, 510, 4000] {
            let bytes = save(len);
            let parts = return_parts(&bytes);
            assert_eq!(parts.len(), len.div_ceil(PART_MAX));
            assert_eq!(parts[0].first_part, 1);
            assert!(parts[1..].iter().all(|p| p.first_part == 0));
            let mut client = ReturnAssembler::new();
            let mut joined = None;
            for (index, part) in parts.iter().enumerate() {
                let out = client.push(part).unwrap();
                assert_eq!(out.is_some(), index == parts.len() - 1);
                joined = joined.or(out);
            }
            assert_eq!(joined.as_deref(), Some(bytes.as_slice()));
            assert!(!client.in_progress());
        }
    }

    #[test]
    fn a_first_part_restarts_the_return() {
        let first = return_parts(&save(600));
        let second = return_parts(&save(300));
        let mut client = ReturnAssembler::new();
        assert_eq!(client.push(&first[0]).unwrap(), None);
        assert!(client.in_progress());
        assert_eq!(client.push(&second[0]).unwrap(), None);
        assert_eq!(client.push(&second[1]).unwrap().as_deref(), Some(save(300).as_slice()));
        let past = s2c::SavePart { first_part: 1, save_size: 10, data: vec![0; 11] };
        assert_eq!(client.push(&past), Err(SaveTransferError::Overflow { received: 0, part: 11, size: 10 }));
    }

    #[test]
    #[cfg(all(feature = "client", feature = "server"))]
    fn d2r_round_trip_uses_the_open_game_messages() {
        use crate::d2gs_messages::{ClientMessage, ServerMessage};

        assert_eq!(D2R_UPLOAD_LIMIT, 1_048_576);
        for len in [1, 254, 255, 256, 510, 8191, 8192, 65_536, 1_048_575] {
            let bytes = save(len);
            let parts = upload_parts_d2r(&bytes).unwrap();
            assert_eq!(parts.len(), len / PART_MAX + 1);
            if len < UPLOAD_LIMIT as usize {
                assert_eq!(parts, upload_parts(&bytes).unwrap());
            }
            let mut server = UploadAssembler::new_d2r();
            for (index, part) in parts.into_iter().enumerate() {
                let last = index == len / PART_MAX;
                assert_eq!(part.data.len(), if last { len % PART_MAX } else { PART_MAX });
                assert_eq!((part.save_size, part.pad_trailer), (len as u32, 0));
                let frame = ClientMessage::SaveUpload(part).encode();
                let ClientMessage::SaveUpload(part) = ClientMessage::decode(&frame).unwrap() else { panic!("0x6C") };
                assert_eq!(server.push(&part), Ok(last));
                assert_eq!(server.save().is_some(), last);
            }
            assert_eq!(server.save(), Some(bytes.as_slice()));

            let mut client = ReturnAssembler::new_d2r();
            let parts = return_parts(server.save().unwrap());
            assert_eq!(parts.len(), len.div_ceil(PART_MAX));
            for (index, part) in parts.into_iter().enumerate() {
                let frame = ServerMessage::SavePart(part).encode();
                let ServerMessage::SavePart(part) = ServerMessage::decode(&frame).unwrap() else { panic!("0xB3") };
                let joined = client.push(&part).unwrap();
                let last = index + 1 == len.div_ceil(PART_MAX);
                assert_eq!(joined.as_deref(), last.then_some(bytes.as_slice()));
                assert_eq!(client.in_progress(), !last);
            }
        }
    }

    #[test]
    fn d2r_limits_are_exclusive_and_opt_in() {
        assert!(upload_parts_d2r(&[]).is_err());
        assert_eq!(upload_parts_d2r(&save(1_048_576)), Err(SaveTransferError::TooLarge { size: 1_048_576 }));
        let mut upload = UploadAssembler::new_d2r();
        let mut returned = ReturnAssembler::new_d2r();
        for size in [0, 1_048_576, 1_048_577, u32::MAX] {
            let data = if size == 0 { vec![] } else { save(PART_MAX) };
            assert!(upload.push(&c2s::SaveUpload { save_size: size, data: data.clone(), pad_trailer: 0 }).is_err());
            assert!(returned.push(&s2c::SavePart { first_part: 1, save_size: size, data }).is_err());
            assert_eq!(upload, UploadAssembler::new_d2r());
            assert_eq!(returned, ReturnAssembler::new_d2r());
        }

        let mut classic = UploadAssembler::default();
        let large = upload_parts_d2r(&save(8192)).unwrap();
        assert_eq!(classic.push(&large[0]), Err(SaveTransferError::TooLarge { size: 8192 }));
        assert_eq!(classic.push(&upload_parts(&[]).unwrap()[0]), Ok(true));
        let mut classic = ReturnAssembler::default();
        assert_eq!(classic.push(&s2c::SavePart { first_part: 0, save_size: u32::MAX, data: vec![1] }), Ok(None));
        assert_eq!(classic.push(&s2c::SavePart { first_part: 0, save_size: 2, data: vec![2] }), Ok(Some(vec![1, 2])));
    }

    #[test]
    fn d2r_upload_refuses_bad_parts_without_losing_progress() {
        let part = |save_size, len| c2s::SaveUpload { save_size, data: save(len), pad_trailer: 7 };
        let mut upload = UploadAssembler::new_d2r();
        for len in [0, 1, 254, 256] {
            assert!(upload.push(&part(300, len)).is_err());
            assert_eq!(upload.size(), None);
        }
        assert_eq!(upload.push(&part(300, 255)), Ok(false));
        let before = upload.clone();
        for bad in [part(301, 46), part(300, 0), part(300, 44), part(300, 46)] {
            assert!(upload.push(&bad).is_err());
            assert_eq!(upload, before);
        }
        assert_eq!(upload.push(&part(300, 45)), Ok(true));
        assert!(upload.push(&part(300, 0)).is_err());
        assert!(upload.push(&part(300, 1)).is_err());
        assert_eq!(upload.save().unwrap().len(), 300);

        let mut exact = UploadAssembler::new_d2r();
        assert_eq!(exact.push(&part(255, 255)), Ok(false));
        assert_eq!(exact.save(), None);
        assert!(exact.push(&part(255, 1)).is_err());
        assert!(exact.push(&part(256, 0)).is_err());
        assert_eq!(exact.push(&part(255, 0)), Ok(true));
        assert!(exact.push(&part(255, 0)).is_err());
        assert_eq!(exact.save().unwrap(), save(255).as_slice());
    }

    #[test]
    fn d2r_return_retries_restarts_and_resets() {
        let part = |first_part, save_size, data| s2c::SavePart { first_part, save_size, data };
        let mut client = ReturnAssembler::new_d2r();
        assert!(client.push(&part(0, 1, vec![1])).is_err());
        assert_eq!(client.push(&part(1, 3, vec![1])), Ok(None));
        let before = client.clone();
        for bad in [
            part(0, 2, vec![2]), part(0, 4, vec![2]), part(0, 3, vec![]), part(0, 3, vec![2, 3, 4]),
            part(2, 3, vec![2]), part(1, 1, vec![1, 2]), part(1, 3, vec![]), part(1, 256, save(256)),
            part(1, D2R_UPLOAD_LIMIT, vec![2]),
        ] {
            assert!(client.push(&bad).is_err());
            assert_eq!(client, before);
        }
        assert_eq!(client.push(&part(0, 3, vec![2, 3])), Ok(Some(vec![1, 2, 3])));
        assert_eq!(client, ReturnAssembler::new_d2r());
        assert!(client.push(&part(0, 3, vec![1, 2, 3])).is_err());
        assert_eq!(client.push(&part(1, 3, vec![1])), Ok(None));
        assert_eq!(client.push(&part(1, 2, vec![4])), Ok(None));
        assert_eq!(client.push(&part(0, 2, vec![5])), Ok(Some(vec![4, 5])));
        assert_eq!(client.push(&part(1, 1, vec![6])), Ok(Some(vec![6])));
    }

    #[test]
    fn join_request_constants() {
        let request = join_request(0, 3, true, 0, b"Joiner");
        assert_eq!((request.game_id, request.version), (1, 0x0E));
        assert_eq!((request.product_constant, request.join_constant), (0xED5F_CC50, 0x91A5_19B6));
        assert_eq!(join_request(0, 3, false, 0, b"Joiner").product_constant, 0x2185_EDD6);
    }
}

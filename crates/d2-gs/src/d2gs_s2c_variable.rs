//! Variable-length 1.14d clientbound frames for the opaque fallback.
//!
//! The client bounds queued messages at 0x204 bytes.
//! Typed readers and compression negotiation dispatch separately.

const MAX_MESSAGE: usize = 0x204;
const CHAT_HEADER: usize = 10;
const WARDEN_HEADER: usize = 3;
const WARDEN_MAX_DATA: usize = 0x1fd;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum VariableFrame {
    Unsupported,
    Incomplete,
    Complete(usize),
    InvalidLength,
}

/// Size the frame at the front of an uncompressed clientbound buffer.
/// A complete result includes the opcode and excludes any coalesced successor.
pub(super) fn frame_len(data: &[u8]) -> VariableFrame {
    let Some(&opcode) = data.first() else {
        return VariableFrame::Incomplete;
    };
    let (minimum, length) = match opcode {
        // Unsigned 16-bit total; the client waits for 13 bytes.
        0x16 => (13, read_u16(data, 1)),
        // Two adjacent NUL-terminated byte strings.
        0x26 => return chat_len(data),
        // Unsigned 16-bit total starting at byte two.
        0xa6 => (4, read_u16(data, 2)),
        // Unsigned Warden payload count. Keep out-of-domain
        // counts invalid so they cannot expose an unverified next header.
        0xae => match read_u16(data, 1) {
            Some(count) if count > WARDEN_MAX_DATA => return VariableFrame::InvalidLength,
            count => (WARDEN_HEADER, count.map(|count| WARDEN_HEADER + count)),
        },
        // Unsigned byte plus seven; the client waits for eight.
        0xb3 => (8, data.get(1).map(|&count| usize::from(count) + 7)),
        _ => return VariableFrame::Unsupported,
    };
    if data.len() < minimum {
        return VariableFrame::Incomplete;
    }
    match length {
        Some(length) if (minimum..=MAX_MESSAGE).contains(&length) => {
            if data.len() >= length {
                VariableFrame::Complete(length)
            } else {
                VariableFrame::Incomplete
            }
        }
        _ => VariableFrame::InvalidLength,
    }
}

fn read_u16(data: &[u8], offset: usize) -> Option<usize> {
    let bytes = data.get(offset..offset + 2)?;
    Some(usize::from(u16::from_le_bytes([bytes[0], bytes[1]])))
}

fn chat_len(data: &[u8]) -> VariableFrame {
    let end = data.len().min(MAX_MESSAGE);
    let Some(body) = data.get(CHAT_HEADER..end) else {
        return VariableFrame::Incomplete;
    };
    let mut terminators = body.iter().enumerate().filter(|&(_, &byte)| byte == 0);
    match terminators.nth(1) {
        Some((index, _)) => VariableFrame::Complete(CHAT_HEADER + index + 1),
        None if end == MAX_MESSAGE => VariableFrame::InvalidLength,
        None => VariableFrame::Incomplete,
    }
}

#[cfg(all(test, feature = "client", feature = "server"))]
mod tests {
    use super::*;

    fn declared(opcode: u8, size: usize, offset: usize) -> Vec<u8> {
        let mut bytes = vec![0x4b; size];
        bytes[0] = opcode;
        bytes[offset..offset + 2].copy_from_slice(&(size as u16).to_le_bytes());
        bytes
    }

    fn batch(count: u8) -> Vec<u8> {
        // S2C 0x16 uses a four-byte header and nine-byte updates.
        let mut bytes = declared(0x16, 4 + 9 * (usize::from(count) + 1), 1);
        bytes[3] = count;
        bytes
    }

    fn chat(name: &[u8], message: &[u8]) -> Vec<u8> {
        let mut frame = vec![0; CHAT_HEADER];
        frame[0] = 0x26;
        frame.extend_from_slice(name);
        frame.push(0);
        frame.extend_from_slice(message);
        frame.push(0);
        frame
    }

    fn warden(count: usize) -> Vec<u8> {
        let mut frame = vec![0x5c; WARDEN_HEADER + count];
        frame[0] = 0xae;
        frame[1..3].copy_from_slice(&(count as u16).to_le_bytes());
        frame
    }

    fn save(count: u8) -> Vec<u8> {
        let mut frame = vec![0x71; usize::from(count) + 7];
        frame[0] = 0xb3;
        frame[1] = count;
        frame
    }

    #[test]
    fn variable114d_valid_frames_have_exact_prefix_and_tail() {
        let samples = [
            batch(1),
            batch(28),
            declared(0xa6, 4, 2),
            declared(0xa6, 260, 2),
            declared(0xa6, MAX_MESSAGE, 2),
            chat(b"", b""),
            chat(b"NPC", b"abc\x80\xff"),
            chat(&[b'N'; 15], &[b'M'; 255]),
            warden(0),
            warden(260),
            warden(0x1fd),
            save(1),
            save(0x80),
            save(0xff),
        ];
        let follow = [0x47, 1, 0, 0x12, 0x34, 0x56, 0x78, 0, 0, 0, 0, 0x04];
        for mut sample in samples {
            let length = sample.len();
            for split in 0..length {
                assert_eq!(frame_len(&sample[..split]), VariableFrame::Incomplete,
                    "opcode={:02x} split={split}", sample[0]);
            }
            assert_eq!(frame_len(&sample), VariableFrame::Complete(length));
            sample.extend_from_slice(&follow);
            assert_eq!(frame_len(&sample), VariableFrame::Complete(length));
            assert_eq!(&sample[length..], &follow);
        }
    }

    #[test]
    fn variable114d_rejects_lengths_outside_native_domain() {
        let mut batch = declared(0x16, 13, 1);
        let mut payload = declared(0xa6, 4, 2);
        let mut save = save(1);
        save[1] = 0;
        for invalid in [0u16, 12, 517, 0x8000] {
            batch[1..3].copy_from_slice(&invalid.to_le_bytes());
            assert_eq!(frame_len(&batch[..12]), VariableFrame::Incomplete);
            assert_eq!(frame_len(&batch), VariableFrame::InvalidLength);
        }
        for invalid in [0u16, 3, 517, 0x8000] {
            payload[2..4].copy_from_slice(&invalid.to_le_bytes());
            assert_eq!(frame_len(&payload[..3]), VariableFrame::Incomplete);
            assert_eq!(frame_len(&payload), VariableFrame::InvalidLength);
        }
        assert_eq!(frame_len(&save[..7]), VariableFrame::Incomplete);
        assert_eq!(frame_len(&save), VariableFrame::InvalidLength);
        assert_eq!(frame_len(&[0xae, 0xfe]), VariableFrame::Incomplete);
        assert_eq!(frame_len(&[0xae, 0xfe, 0x01]), VariableFrame::InvalidLength);
    }

    #[test]
    fn variable114d_chat_stops_at_second_terminator_within_the_receive_limit() {
        let mut limit = vec![b'X'; MAX_MESSAGE];
        limit[0] = 0x26;
        limit[CHAT_HEADER] = 0;
        assert_eq!(frame_len(&limit[..MAX_MESSAGE - 1]), VariableFrame::Incomplete);
        assert_eq!(frame_len(&limit), VariableFrame::InvalidLength);
        limit.extend_from_slice(&[0, 0x04]);
        assert_eq!(frame_len(&limit), VariableFrame::InvalidLength);
        limit[MAX_MESSAGE - 1] = 0;
        assert_eq!(frame_len(&limit), VariableFrame::Complete(MAX_MESSAGE));
    }

    #[test]
    fn variable114d_leaves_existing_readers_and_unsupported_opcodes_untouched() {
        for op in 0..=u8::MAX {
            let expected = if matches!(op, 0x16 | 0x26 | 0xa6 | 0xae | 0xb3) {
                VariableFrame::Incomplete
            } else {
                VariableFrame::Unsupported
            };
            assert_eq!(frame_len(&[op]), expected, "opcode={op:02x}");
        }
    }
}

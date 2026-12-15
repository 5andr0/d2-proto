use super::*;
use crate::d2r::{Profile, ALL_CAPABILITIES, STASH_CAPABILITIES};
use d2_items::layout::d2r_item as item;
use d2_save::{layout::d2r_item_lists::Record, save_header, stash::Stash};
use d2_tables::{BaseColumns, SaveTables, StatColumns};

struct Tables;
impl SaveTables for Tables {
    fn base(&self, code: [u8; 4]) -> Option<BaseColumns> {
        (code == *b"r01 ").then(|| BaseColumns { advanced_stash_stackable: true, ..Default::default() })
    }
    fn stat(&self, _: u16) -> Option<StatColumns> { None }
}

fn character(n: usize) -> Vec<u8> {
    let mut save = vec![0x43; n];
    save[..4].copy_from_slice(&save_header::MAGIC);
    save[4..8].copy_from_slice(&105u32.to_le_bytes());
    save[8..12].copy_from_slice(&(n as u32).to_le_bytes());
    save[0xf8] = 3;
    let check = save_header::checksum(&save);
    save[12..16].copy_from_slice(&check.to_le_bytes());
    save
}

fn pair(generation: u64) -> Snapshot {
    Snapshot { generation, final_save: false, character: character(1114), stash: Stash::empty_bytes() }
}

#[test]
fn shared_profile_requires_an_exact_34_selection() {
    assert_eq!(ALL_CAPABILITIES, 0x39f);
    assert_eq!(STASH_CAPABILITIES, 0x3df);
    for build in [93847, 95032] {
        for mask in [0x40, 0x43, 0x3f, 0x5f, 0xde, 0xdf, 0x1df, 0x3de, 0x3df, 0x3ff] {
            let p = Profile::new(build, mask);
            assert_eq!(p.validate().is_ok(), build == 95032 && mask == 0x3df);
            assert_eq!(p.shared_stash(), p.validate().is_ok());
        }
    }
}

#[test]
fn file_chunks_use_exact_newfile_and_end_markers_including_multiples() {
    for n in [255, 256, 509, 510, 511, 1114, 16383] {
        let save = character(n);
        let frames = upload_frames(&save, &[], 0).unwrap();
        let k = n.div_ceil(255);
        assert_eq!(frames.len(), k + 7 + 1);
        for (i, data) in save.chunks(255).enumerate() {
            assert_eq!(&frames[i][..3], &[0xe5, data.len() as u8, u8::from(i == 0)]);
            assert_eq!(&frames[i][3..], data);
        }
        for f in &frames[k..k + 6] {
            assert_eq!(&f[..3], &[0xe5, 68, 1]);
            assert_eq!(&f[67..], b"JM\0\0");
        }
        assert_eq!(&frames[k + 6][..3], &[0xe5, 148, 1]);
        assert_eq!(frames.last().unwrap(), &[0xe5, 0, 0]);
        let mut upload = Upload::default();
        for f in &frames[..frames.len() - 1] {
            assert_eq!(upload.push(f).unwrap(), None);
            for end in 0..f.len() {
                assert_eq!(frame_len(&f[..end]).unwrap(), None);
            }
            assert_eq!(frame_len(&[f.as_slice(), &[0x69]].concat()).unwrap(), Some(f.len()));
        }
        let loaded = upload.push(frames.last().unwrap()).unwrap().unwrap();
        assert_eq!(loaded.generation, 0);
        assert_eq!(loaded.character, save);
        assert_eq!(loaded.stash, Stash::empty_bytes());
        assert!(upload.push(&frames[0]).is_err());
    }
}

#[test]
fn corrupt_or_partial_upload_cannot_restart_or_complete() {
    let mut s = pair(1);
    let ok = upload_frames(&s.character, &s.stash, 0).unwrap();
    assert!(upload_frames(&s.character, &s.stash, 1).is_err());
    s.character[27] ^= 1;
    assert!(upload_frames(&s.character, &s.stash, 0).is_err());
    for i in 0..10 {
        let mut f = ok.clone();
        let last = f.len() - 1;
        match i {
            0 => f[0][2] = 0,
            1 => f[1][2] = 2,
            2 => f[last][2] = 1,
            3 => f[0][3 + 12] ^= 1,
            4 => f[5][3 + 16] -= 1,
            5 => f[6][2] = 0,
            6 => { f.remove(6); }
            7 => f.insert(last, f[6].clone()),
            8 => f[7].push(0),
            _ => f[1][2] = 1,
        }
        let mut u = Upload::default();
        let mut rejected = false;
        for data in f {
            match u.push(&data) {
                Ok(None) => (),
                Ok(Some(_)) => panic!("accepted malformed upload {i}"),
                Err(_) => { rejected = true; break; }
            }
        }
        assert!(rejected && u.push(&ok[0]).is_err(), "{i}");
    }
}

#[test]
fn checkpoint_is_ordered_fenced_and_sealed_on_final() {
    for realm in [false, true] {
        let mut inbox = if realm { Inbox::realm() } else { Inbox::new(0) };
        for generation in 1..=3 {
            let mut s = pair(generation);
            if realm { s.character.clear(); }
            s.final_save = generation == 3;
            let mut frames = s.frames().unwrap();
            let receipt = frames.pop().unwrap();
            assert_eq!(receipt[0], CONTROL);
            for frame in &frames {
                assert_eq!(inbox.push(frame).unwrap(), None);
            }
            assert_eq!(inbox.push(&receipt).unwrap(), Some(Update::Snapshot(s)));
            if generation < 3 {
                let r = Request { generation, nonce: generation as u32, action: Action::DepositAll };
                let result = r.result(generation, true).unwrap();
                assert_eq!(inbox.push(&result).unwrap(), Some(Update::Result {
                    generation, nonce: generation as u32, accepted: true,
                }));
            } else {
                assert!(inbox.push(&frames[0]).is_err());
            }
        }
    }
}

#[test]
fn no_cross_mode_partial_replay_or_corrupt_checkpoint() {
    let s = pair(1);
    for i in 0..7 {
        let mut inbox = match i { 0 => Inbox::realm(), 1 => Inbox::new(1), _ => Inbox::new(0) };
        let mut f = s.frames().unwrap();
        let last = f.len() - 1;
        match i {
            2 => f[last][10] ^= 1,
            3 => { f.remove(last - 1); }
            4 => f[5][3 + 21] ^= 1,
            5 => f.insert(1, Request { nonce: 1, generation: 1, action: Action::DepositAll }.result(1, false).unwrap()),
            6 => { f.drain(..5); }
            _ => (),
        }
        let mut failed = false;
        for frame in &f {
            match inbox.push(frame) {
                Ok(None) => (),
                Err(_) => { failed = true; break; }
                Ok(update) => panic!("case {i} published {update:?}"),
            }
        }
        assert!(failed && inbox.push(&f[0]).is_err());
    }
}

#[test]
fn requests_are_canonical_and_have_stable_material_keys() {
    let pack = Slot { tab: Tab::Backpack, x: 9, y: 3 };
    let material = Slot::material(0x235);
    assert_eq!((material.x, material.y), (0x35, 2));
    assert_eq!(material.material_class(), Some(0x235));
    let req = |action| Request { action, nonce: 1, generation: 42 };
    for action in [
        Action::Move { from: material, to: pack, count: 4 },
        Action::Deposit { from: pack }, Action::DepositAll,
        Action::Sort { tab: Tab::Shared(4) },
        Action::Gold { tab: Tab::Personal, amount: -1337 },
    ] {
        let r = req(action);
        let f = r.encode().unwrap();
        assert_eq!(frame_len(&f).unwrap(), Some(f.len()));
        assert_eq!(Request::decode(&f).unwrap(), r);
        assert!(Request::decode(&f[..f.len() - 1]).is_err());
    }
    let mut noncanonical = req(Action::DepositAll).encode().unwrap();
    *noncanonical.last_mut().unwrap() = 1;
    assert!(Request::decode(&noncanonical).is_err());
    for action in [
        Action::Move { from: pack, to: material, count: 3 },
        Action::Gold { tab: Tab::Personal, amount: i32::MIN },
        Action::Deposit { from: Slot { y: 4, ..pack } },
        Action::Sort { tab: Tab::Shared(5) },
    ] { assert!(req(action).encode().is_err()); }
}

#[test]
fn stash_preserves_chronicle_padding_gold_and_stack_counts() {
    let mut bytes = Stash::empty_bytes();
    assert_eq!(bytes.len(), 556);
    bytes[23] = 0xa5;
    bytes[44] = 0x97;
    bytes[68 + 27] = 1;
    bytes[555] = 0xb7;
    let mut stash = Stash::parse_native(&bytes, &Tables).unwrap();
    assert!(stash.pages[1].withdraw_only());
    assert_eq!(stash.encode_native(&Tables).unwrap(), bytes);
    let chronicle = stash.chronicle().to_vec();
    stash.pages[4].gold = 2_500_000;
    let mut r = Record::default();
    r.item.flags = 0x200010;
    r.item.stored = Some(item::StoredPos { body_loc: 0, page: 5, x: 2, y: 3 });
    r.item.compact = Some(item::CompactBody {
        coded: Some(item::CompactCoded { code: u32::from_le_bytes(*b"r01 "), ..Default::default() }),
        ..Default::default()
    });
    for count in [None, Some(0), Some(1), Some(99), Some(255)] {
        d2_save::stash::set_stack_count(&mut r.item, count).unwrap();
        stash.pages[0].items.push(r.clone());
        let ordinary = stash.encode_native(&Tables).unwrap();
        let parsed = Stash::parse_native(&ordinary, &Tables).unwrap();
        assert_eq!(parsed, stash);
        assert_eq!(d2_save::stash::stack_count(&parsed.pages[0].items[0].item).unwrap(), count);
        assert_eq!(parsed.pages[0].projection().unwrap()[0].count, u32::from(count.unwrap_or(1).max(1)));
        stash.pages[0].items.clear();
    }
    d2_save::stash::set_stack_count(&mut r.item, Some(99)).unwrap();
    stash.materials.items.push(r);
    let updated = stash.encode_native(&Tables).unwrap();
    let decoded = Stash::parse_native(&updated, &Tables).unwrap();
    assert_eq!(decoded.pages[4].gold, 2_500_000);
    assert_eq!(decoded.chronicle(), chronicle);
    assert_eq!(decoded.materials.projection().unwrap()[0], d2_save::stash::Entry { code: *b"r01 ", x: 2, y: 3, count: 99 });
    for i in 0..bytes.len() { assert!(Stash::parse_native(&bytes[..i], &Tables).is_err()); }
    stash.pages[4].gold += 1;
    assert!(stash.encode_native(&Tables).is_err());
    bytes[408 + 64 + 6] = 1;
    assert!(Stash::parse_native(&bytes, &Tables).is_err());
}

#[test]
fn chronicle_requests_and_peer_appearance_are_strict_and_outside_checkpoints() {
    for state in 218..=220 {
        for enabled in [false, true] {
            let req = Request { generation: 1, nonce: 8, action: Action::Reward { state, enabled } };
            let mut frame = req.encode().unwrap();
            assert_eq!(frame_len(&frame).unwrap(), Some(29));
            assert_eq!(Request::decode(&frame).unwrap(), req);
            assert_eq!(frame[14], 6);
            assert_eq!(&frame[15..21], &[0; 6]);
            frame[15] = 1;
            assert!(Request::decode(&frame).is_err());
            frame[15] = 0;
            frame[25] = 2;
            assert!(Request::decode(&frame).is_err());
        }
    }
    let invalid = Request { generation: 1, nonce: 4, action: Action::Reward { state: 217, enabled: true } };
    assert!(invalid.encode().is_err());
    let mut inbox = Inbox::new(1);
    let status = rewards_frame(1, 479, PORTAL | BACKLIGHT).unwrap();
    assert_eq!(frame_len(&status).unwrap(), Some(15));
    assert_eq!(inbox.push(&status).unwrap(), Some(Update::Rewards { owner_id: 479, enabled: 6 }));
    assert_eq!(inbox.push(&rewards_frame(1, 479, 0).unwrap()).unwrap(), Some(Update::Rewards { owner_id: 479, enabled: 0 }));
    assert!(rewards_frame(0, 479, PORTAL).is_err());
    assert!(rewards_frame(1, 479, 8).is_err());
    assert!(Inbox::new(2).push(&status).is_err());
    let mut malformed = status.clone();
    malformed[14] = 8;
    assert!(Inbox::new(1).push(&malformed).is_err());
    let req = Request { generation: 1, nonce: 1, action: Action::Reward { state: 220, enabled: true } };
    inbox.push(&req.result(1, true).unwrap()).unwrap();
    assert!(inbox.push(&status).is_err());
    let mut upload = Inbox::new(1);
    upload.push(&pair(2).frames().unwrap()[0]).unwrap();
    assert!(upload.push(&status).is_err());
}

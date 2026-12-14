//! The item code prefix codes (`Reader::item_code_huffman`, `Writer::item_code_huffman`).

use d2_bits::{ErrorKind, ITEM_CODE_HUFFMAN, ITEM_CODE_HUFFMAN_MAX_LEN, Reader, Writer};

fn code(s: &[u8; 4]) -> u64 {
    u64::from(u32::from_le_bytes(*s))
}

#[test]
fn the_table_is_a_prefix_code() {
    let chars: Vec<u8> = ITEM_CODE_HUFFMAN.iter().map(|&(c, _, _)| c).collect();
    let mut want: Vec<u8> = b" 0123456789abcdefghijklmnopqrstuvwxyz".to_vec();
    let mut got = chars.clone();
    want.sort_unstable();
    got.sort_unstable();
    assert_eq!(got, want, "one code for the space, each digit and each lower-case letter");
    let mut kraft = 0.0f64;
    for (i, &(a, bits_a, len_a)) in ITEM_CODE_HUFFMAN.iter().enumerate() {
        assert!((1..=ITEM_CODE_HUFFMAN_MAX_LEN).contains(&len_a), "{}", a as char);
        assert_eq!(u32::from(bits_a) >> len_a, 0, "{} has bits above its length", a as char);
        kraft += 0.5f64.powi(i32::from(len_a));
        for &(b, bits_b, len_b) in &ITEM_CODE_HUFFMAN[i + 1..] {
            let n = len_a.min(len_b);
            assert_ne!(bits_a >> (len_a - n), bits_b >> (len_b - n), "{} and {} share a prefix", a as char, b as char);
        }
    }
    // One 9-bit leaf is unused (000101111, next to "j"), so not every bit string decodes.
    assert!((kraft - (1.0 - 0.5f64.powi(9))).abs() < 1e-12, "Kraft sum {kraft}");
}

#[test]
fn every_character_round_trips_in_every_position() {
    for &(c, _, _) in &ITEM_CODE_HUFFMAN {
        for pos in 0..4 {
            let mut s = *b"r01 ";
            s[pos] = c;
            let mut w = Writer::default();
            w.bits(5, 3);
            w.item_code_huffman(code(&s), "code").unwrap();
            w.bits(1, 1);
            let bytes = w.finish();
            let mut r = Reader::new(&bytes);
            assert_eq!(r.bits(3).unwrap(), 5);
            assert_eq!(r.item_code_huffman("code").unwrap(), code(&s), "{:?}", s);
            assert_eq!(r.bits(1).unwrap(), 1);
        }
    }
}

#[test]
fn codes_go_out_first_bit_first() {
    // ' ' is the two-bit code 10: the 1 is the first bit of the stream (the low bit of the first byte).
    let mut w = Writer::default();
    w.item_code_huffman(code(b"    "), "code").unwrap();
    assert_eq!(w.finish(), [0b0101_0101]);
    // "7" is 01111, "s" 0010, "b" 0101, " " 10.
    let mut w = Writer::default();
    w.item_code_huffman(code(b"7sb "), "code").unwrap();
    let bytes = w.finish();
    let mut r = Reader::new(&bytes);
    let mut stream = String::new();
    for _ in 0..15 {
        stream.push(if r.bits(1).unwrap() == 1 { '1' } else { '0' });
    }
    assert_eq!(stream, "011110010010110");
}

#[test]
fn bad_codes_are_errors() {
    let mut w = Writer::default();
    let e = w.item_code_huffman(code(b"AB  "), "code").unwrap_err();
    assert_eq!(e.kind, ErrorKind::Invalid);
    let e = Writer::default().item_code_huffman(1 << 32, "code").unwrap_err();
    assert_eq!(e.kind, ErrorKind::Invalid);
    // The unused leaf: no character.
    let mut w = Writer::default();
    for b in "000101111".bytes() {
        w.bits(u64::from(b - b'0'), 1);
    }
    let bytes = w.finish();
    assert_eq!(Reader::new(&bytes).item_code_huffman("code").unwrap_err().kind, ErrorKind::Invalid);
    let e = Reader::new(&[]).item_code_huffman("code").unwrap_err();
    assert_eq!(e.kind, ErrorKind::Eof);
    let all_ones = [0xFFu8; 4];
    // 1111111 is "o"; four of them read.
    assert_eq!(Reader::new(&all_ones).item_code_huffman("code").unwrap(), code(b"oooo"));
}

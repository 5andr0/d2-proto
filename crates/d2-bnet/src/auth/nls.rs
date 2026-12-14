//! The NLS (SRP) logon: SID_AUTH_ACCOUNTCREATE 0x52, SID_AUTH_ACCOUNTLOGON 0x53 and
//! SID_AUTH_ACCOUNTLOGONPROOF 0x54, for logon type 2 (SID_AUTH_INFO).
//!
//! All numbers are little-endian, 32 bytes. N and g are fixed; the account name and the
//! password are upper-cased first.
//! - `x = SHA1(salt, SHA1(NAME ":" PASSWORD))`; verifier `v = g^x mod N`;
//! - client key `A = g^a mod N` for a random private `a`;
//! - `u` = the first four bytes of `SHA1(B)`, read big-endian;
//! - `S = (N + B - v)^(a + u*x) mod N`; `K` interleaves `SHA1` of the even and odd bytes of S;
//! - client proof `M1 = SHA1(I, SHA1(NAME), salt, A, B, K)` with `I = SHA1(g) ^ SHA1(N)`;
//! - server proof `M2 = SHA1(A, M1, K)`.
//!
//! Sources:
//! - BNETDocs document 24 "NLS/SRP Protocol" (public protocol documentation): N, g = 47, the
//!   formulas for x, v, A, B, u, both S, K, M1 and M2, the byte orders of x and u, upper case;
//! - BNETDocs SID_AUTH_ACCOUNTCREATE, SID_AUTH_ACCOUNTLOGON and SID_AUTH_ACCOUNTLOGONPROOF
//!   (C>S and S>C) and S>C SID_AUTH_INFO (public protocol documentation): field sizes, the
//!   logon types and the 128-byte Warcraft III server signature;
//! - RFC 2945 and Wu, "The SRP Authentication and Key Exchange System" (SRP-6; public
//!   specifications): the general protocol and the host's check that `A mod N` is not zero;
//! - bncs.py `bncs/hashing/sigverify.py` (open-source client library, MIT, commit e5de8dd):
//!   the signature modulus and exponent, little-endian, and its decoding, `sig^e mod n`.
//!
//! Facts the documentation leaves open, settled by the test vectors (black-box outputs of
//! BNCSUtil built from source): g is hashed as one byte for I; every 32-byte value (s, A, B,
//! S) is hashed as its little-endian wire bytes; S is split into even and odd bytes in that
//! byte order. Test vectors: `tests/bnet_auth.rs` and the unit tests below.

use super::bignum::Big;
use crate::hash::sha1;

/// The modulus N of NLS version 2, big-endian hex (BNETDocs document 24).
pub const N_HEX: &str = "F8FF1A8B619918032186B68CA092B5557E976C78C73212D91216F6658523C787";
/// The generator g (BNETDocs document 24: 47).
pub const G: u32 = 0x2F;
/// `I = SHA1(g) ^ SHA1(N)`, g as one byte and N as its 32 little-endian bytes; the M1 prefix.
pub const I: [u8; 20] = [
    0x6C, 0x0E, 0x97, 0xED, 0x0A, 0xF9, 0x6B, 0xAB, 0xB1, 0x58, 0x89, 0xEB, 0x8B, 0xBA, 0x25, 0xA4, 0xF0, 0x8C, 0x01, 0xF8,
];
/// The modulus of the Warcraft III server signature, little-endian (bncs.py `DEFAULT_MOD`).
pub const SIGNATURE_N: [u8; 128] = [
    0xD5, 0xA3, 0xD6, 0xAB, 0x0F, 0x0D, 0xC5, 0x0F, 0xC3, 0xFA, 0x6E, 0x78, 0x9D, 0x0B, 0xE3, 0x32,
    0xB0, 0xFA, 0x20, 0xE8, 0x42, 0x19, 0xB4, 0xA1, 0x3A, 0x3B, 0xCD, 0x0E, 0x8F, 0xB5, 0x56, 0xB5,
    0xDC, 0xE5, 0xC1, 0xFC, 0x2D, 0xBA, 0x56, 0x35, 0x29, 0x0F, 0x48, 0x0B, 0x15, 0x5A, 0x39, 0xFC,
    0x88, 0x07, 0x43, 0x9E, 0xCB, 0xF3, 0xB8, 0x73, 0xC9, 0xE1, 0x77, 0xD5, 0xA1, 0x06, 0xA6, 0x20,
    0xD0, 0x82, 0xC5, 0x2D, 0x4D, 0xD3, 0x25, 0xF4, 0xFD, 0x26, 0xFC, 0xE4, 0xC2, 0x00, 0xDD, 0x98,
    0x2A, 0xF4, 0x3D, 0x5E, 0x08, 0x8A, 0xD3, 0x20, 0x41, 0x84, 0x32, 0x69, 0x8E, 0x8A, 0x34, 0x76,
    0xEA, 0x16, 0x8E, 0x66, 0x40, 0xD9, 0x32, 0xB0, 0x2D, 0xF5, 0xBD, 0xE7, 0x57, 0x51, 0x78, 0x96,
    0xC2, 0xED, 0x40, 0x41, 0xCC, 0x54, 0x9D, 0xFD, 0xB6, 0x8D, 0xC2, 0xBA, 0x7F, 0x69, 0x8D, 0xCF,
];
/// The public exponent of the server signature (bncs.py `DEFAULT_KEY`, `01 00 01 00`).
const SIGNATURE_E: u32 = 0x1_0001;

fn modulus() -> Big {
    Big::from_hex(N_HEX)
}

fn generator() -> Big {
    Big::from_u32(G)
}

/// A number below N as its 32 little-endian wire bytes.
fn wire(v: &Big) -> [u8; 32] {
    let mut out = [0u8; 32];
    out.copy_from_slice(&v.to_le(32));
    out
}

/// SHA-1 over the concatenation of `parts`.
fn hash(parts: &[&[u8]]) -> [u8; 20] {
    sha1(&parts.concat())
}

/// The upper-case bytes of a name or password (ASCII letters only; other bytes as they are).
fn upper(text: &str) -> Vec<u8> {
    text.bytes().map(|b| b.to_ascii_uppercase()).collect()
}

/// The scrambler u: the first four bytes of `SHA1(B)`, big-endian.
fn scrambler(server_key: &[u8; 32]) -> Big {
    let h = sha1(server_key);
    Big::from_u32(u32::from_be_bytes([h[0], h[1], h[2], h[3]]))
}

/// M1 and M2 for the session values; both sides use it.
fn proofs_for(name: &[u8], salt: &[u8; 32], client_key: &[u8; 32], server_key: &[u8; 32], secret: &[u8; 32]) -> ([u8; 20], [u8; 20]) {
    let k = Nls::session_key(secret);
    let m1 = hash(&[&I, &sha1(name), salt, client_key, server_key, &k]);
    let m2 = hash(&[client_key, &m1, &k]);
    (m1, m2)
}

/// One NLS logon attempt.
#[derive(Clone)]
pub struct Nls {
    /// Upper-case account name and password.
    name: Vec<u8>,
    password: Vec<u8>,
    /// The private value a, below N.
    a: Big,
    client_key: [u8; 32],
}

impl std::fmt::Debug for Nls {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Nls").field("name", &String::from_utf8_lossy(&self.name)).finish_non_exhaustive()
    }
}

/// The values SID_AUTH_ACCOUNTCREATE carries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Verifier {
    pub salt: [u8; 32],
    pub verifier: [u8; 32],
}

impl Nls {
    /// `private` is the client's secret `a` (32 random bytes, little-endian); it is reduced
    /// mod N (BNETDocs: a lies in 0..=N).
    pub fn new(name: &str, password: &str, private: [u8; 32]) -> Self {
        let n = modulus();
        let a = Big::from_le(&private).rem(&n);
        let client_key = wire(&generator().modpow(&a, &n));
        Self { name: upper(name), password: upper(password), a, client_key }
    }

    /// x = SHA1(salt, SHA1(NAME ":" PASSWORD)) as a little-endian number.
    fn x(&self, salt: &[u8; 32]) -> Big {
        let inner = hash(&[&self.name, b":", &self.password]);
        Big::from_le(&hash(&[salt, &inner]))
    }

    /// v = g^x mod N.
    fn v(&self, salt: &[u8; 32]) -> Big {
        generator().modpow(&self.x(salt), &modulus())
    }

    /// The verifier for `salt` (SID_AUTH_ACCOUNTCREATE).
    pub fn verifier(&self, salt: [u8; 32]) -> Verifier {
        Verifier { salt, verifier: wire(&self.v(&salt)) }
    }

    /// The client key A (SID_AUTH_ACCOUNTLOGON).
    pub fn client_key(&self) -> [u8; 32] {
        self.client_key
    }

    /// The shared secret S for the server's salt and key B.
    pub fn secret(&self, salt: &[u8; 32], server_key: &[u8; 32]) -> [u8; 32] {
        let n = modulus();
        let x = self.x(salt);
        let v = generator().modpow(&x, &n);
        // (N + B - v) mod N; v < N, so the difference is never negative.
        let base = n.add(&Big::from_le(server_key)).sub(&v).rem(&n);
        let exponent = self.a.add(&scrambler(server_key).mul(&x));
        wire(&base.modpow(&exponent, &n))
    }

    /// K: SHA-1 of the even and of the odd bytes of S, interleaved.
    pub fn session_key(secret: &[u8; 32]) -> [u8; 40] {
        let even: Vec<u8> = secret.iter().step_by(2).copied().collect();
        let odd: Vec<u8> = secret.iter().skip(1).step_by(2).copied().collect();
        let (even, odd) = (sha1(&even), sha1(&odd));
        let mut k = [0u8; 40];
        for i in 0..20 {
            k[2 * i] = even[i];
            k[2 * i + 1] = odd[i];
        }
        k
    }

    /// The client proof M1 and the server proof M2 the client expects.
    pub fn proofs(&self, salt: &[u8; 32], server_key: &[u8; 32]) -> ([u8; 20], [u8; 20]) {
        let secret = self.secret(salt, server_key);
        proofs_for(&self.name, salt, &self.client_key, server_key, &secret)
    }
}

/// The server half: `B = (v + g^b) mod N`, `S = (A * v^u)^b mod N`, and the proofs it
/// expects and sends. For loopback realms and tests. BNETDocs writes `B = v + (g^b mod N)`;
/// the sum is reduced mod N here so that B fits its 32-byte field (the client's
/// `(N + B - v) mod N` is the same either way).
#[derive(Clone)]
pub struct NlsServer {
    name: Vec<u8>,
    salt: [u8; 32],
    v: Big,
    /// The private value b, below N.
    b: Big,
    server_key: [u8; 32],
}

impl std::fmt::Debug for NlsServer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NlsServer").field("name", &String::from_utf8_lossy(&self.name)).finish_non_exhaustive()
    }
}

impl NlsServer {
    /// `private` is the server's secret `b` (32 random bytes, little-endian); it is reduced
    /// mod N.
    pub fn new(name: &str, account: &Verifier, private: [u8; 32]) -> Self {
        let n = modulus();
        let v = Big::from_le(&account.verifier);
        let b = Big::from_le(&private).rem(&n);
        let server_key = wire(&v.add(&generator().modpow(&b, &n)).rem(&n));
        Self { name: upper(name), salt: account.salt, v, b, server_key }
    }

    /// The server key B (SID_AUTH_ACCOUNTLOGON reply).
    pub fn server_key(&self) -> [u8; 32] {
        self.server_key
    }

    /// For the client key A: the client proof M1 the server expects and its own proof M2.
    ///
    /// A client key with `A mod N == 0` would make S zero whatever the password (the SRP host
    /// check of RFC 2945 / SRP-6). For such a key the expected M1 is built from the server's
    /// private value instead of S, so no client proof matches it.
    pub fn proofs(&self, client_key: &[u8; 32]) -> ([u8; 20], [u8; 20]) {
        let n = modulus();
        let a = Big::from_le(client_key).rem(&n);
        if a == Big::default() {
            let unforgeable = hash(&[b"NLS client key A = 0 mod N", &self.b.to_le(32), client_key]);
            return (unforgeable, unforgeable);
        }
        let u = scrambler(&self.server_key);
        let base = a.mul(&self.v.modpow(&u, &n)).rem(&n);
        let secret = wire(&base.modpow(&self.b, &n));
        proofs_for(&self.name, &self.salt, client_key, &self.server_key, &secret)
    }
}

/// `sig^e mod n` of a 128-byte signature, as 128 little-endian bytes.
fn decode_signature(signature: &[u8], n: &Big) -> Vec<u8> {
    Big::from_le(signature).modpow(&Big::from_u32(SIGNATURE_E), n).to_le(128)
}

fn signature_matches(address: [u8; 4], signature: &[u8], n: &Big) -> bool {
    if signature.len() != 128 {
        return false;
    }
    let decoded = decode_signature(signature, n);
    decoded[..4] == address && decoded[4..32].iter().all(|&b| b == 0xBB)
}

/// Checks the Warcraft III server signature of SID_AUTH_INFO against the server's IPv4
/// address (in network order as four bytes): `sig^0x10001 mod n` must be the address
/// followed by 28 bytes 0xBB.
///
/// BNETDocs only says the field is an RSA signature that Warcraft III verifies. The modulus,
/// the exponent and the little-endian decoding are bncs.py's (`sigverify.py`), which compares
/// the address only; the 28 bytes 0xBB are this function's existing contract (no public
/// document states them, and no genuine signature is in the tests).
pub fn check_signature(address: [u8; 4], signature: &[u8]) -> bool {
    signature_matches(address, signature, &Big::from_le(&SIGNATURE_N))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn i_is_sha1_g_xor_sha1_n() {
        let g = sha1(&[G as u8]);
        let n = sha1(&wire(&modulus()));
        let i: Vec<u8> = g.iter().zip(n).map(|(a, b)| a ^ b).collect();
        assert_eq!(i, I);
        // N as BNETDocs gives it in C: little-endian bytes starting 0x87, 0xC7.
        assert_eq!(&wire(&modulus())[..2], &[0x87, 0xC7]);
    }

    #[test]
    fn client_and_server_agree() {
        let client = Nls::new("Somebody", "Pass:Word", [0x11; 32]);
        let account = client.verifier([0x22; 32]);
        let server = NlsServer::new("SOMEBODY", &account, [0x33; 32]);
        let a = client.client_key();
        let (m1, m2) = client.proofs(&account.salt, &server.server_key());
        assert_eq!(server.proofs(&a), (m1, m2));
        // A wrong password gives another M1, and the server's M2 does not match the client's.
        let wrong = Nls::new("Somebody", "Pass:Word2", [0x11; 32]);
        let (w1, w2) = wrong.proofs(&account.salt, &server.server_key());
        assert_ne!(w1, m1);
        assert_ne!(w2, m2);
    }

    #[test]
    fn private_values_are_reduced_mod_n() {
        // a = N + 5 and a = 5 give the same client.
        let n = modulus();
        let big = n.add(&Big::from_u32(5)).to_le(32);
        let mut five = [0u8; 32];
        five[0] = 5;
        let big: [u8; 32] = big.try_into().unwrap();
        assert_eq!(Nls::new("a", "b", big).client_key(), Nls::new("a", "b", five).client_key());
        let account = Nls::new("a", "b", five).verifier([1; 32]);
        assert_eq!(NlsServer::new("a", &account, big).server_key(), NlsServer::new("a", &account, five).server_key());
    }

    #[test]
    fn client_key_zero_mod_n_is_refused() {
        let client = Nls::new("victim", "secret", [0x44; 32]);
        let account = client.verifier([0x55; 32]);
        let server = NlsServer::new("victim", &account, [0x66; 32]);
        // An attacker sending A = 0 or A = N knows S = 0 and can compute M1 for it.
        for a in [Big::default(), modulus()] {
            let a = wire(&a);
            let forged = proofs_for(b"VICTIM", &account.salt, &a, &server.server_key(), &[0; 32]);
            assert_ne!(server.proofs(&a).0, forged.0);
        }
    }

    /// RSA with the toy prime modulus 2^521 - 1 (e = 0x10001, d computed offline): the
    /// signature of 192.168.10.243.
    const TOY_SIGNATURE: [u8; 128] = [
        0x4c, 0x47, 0xfc, 0x02, 0xea, 0x80, 0xcc, 0x29, 0xfc, 0x28, 0x0d, 0x9e, 0xdc, 0x7e, 0xa3, 0x1b,
        0x75, 0xa9, 0x27, 0xa8, 0xca, 0xeb, 0x62, 0x49, 0x6d, 0x91, 0xe9, 0x9d, 0xa4, 0xa6, 0x08, 0x47,
        0x86, 0xba, 0xd0, 0x3f, 0x18, 0x57, 0x5b, 0xf3, 0xf8, 0x3f, 0x99, 0xb6, 0x7d, 0xc2, 0xfe, 0xa2,
        0xfe, 0xcf, 0x40, 0x9f, 0xe4, 0x8c, 0x08, 0xc7, 0xf2, 0xd2, 0xeb, 0xc3, 0xbc, 0x80, 0x2b, 0x04,
        0x3b, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    ];

    #[test]
    fn signature_check_with_a_toy_key() {
        let mut p = vec![0xFFu8; 65];
        p.push(0x01);
        let toy = Big::from_le(&p);
        let address = [192, 168, 10, 243];
        assert!(signature_matches(address, &TOY_SIGNATURE, &toy));
        assert!(!signature_matches([192, 168, 10, 244], &TOY_SIGNATURE, &toy));
        let mut bad = TOY_SIGNATURE;
        bad[0] ^= 1;
        assert!(!signature_matches(address, &bad, &toy));
        assert!(!signature_matches(address, &TOY_SIGNATURE[..127], &toy));
        // The real key does not accept the toy signature.
        assert!(!check_signature(address, &TOY_SIGNATURE));
    }

    /// (signature, `sig^0x10001 mod n` as 128 little-endian bytes) from bncs.py `decode_signature` (black box).
    const DECODED: &[([u8; 128], [u8; 128])] = &[
        ([
            0x4f, 0x23, 0x67, 0x0b, 0xc9, 0x5d, 0x45, 0xeb, 0x2c, 0x33, 0x2f, 0x1a, 0xec, 0x99, 0xd1, 0x7a,
            0xeb, 0xb6, 0xdd, 0x68, 0x4f, 0x23, 0x67, 0x0b, 0xc9, 0x5d, 0x45, 0xeb, 0x2c, 0x33, 0x2f, 0x1a,
            0xec, 0x99, 0xd1, 0x7a, 0xeb, 0xb6, 0xdd, 0x68, 0x4f, 0x23, 0x67, 0x0b, 0xc9, 0x5d, 0x45, 0xeb,
            0x2c, 0x33, 0x2f, 0x1a, 0xec, 0x99, 0xd1, 0x7a, 0xeb, 0xb6, 0xdd, 0x68, 0x4f, 0x23, 0x67, 0x0b,
            0xc9, 0x5d, 0x45, 0xeb, 0x2c, 0x33, 0x2f, 0x1a, 0xec, 0x99, 0xd1, 0x7a, 0xeb, 0xb6, 0xdd, 0x68,
            0x4f, 0x23, 0x67, 0x0b, 0xc9, 0x5d, 0x45, 0xeb, 0x2c, 0x33, 0x2f, 0x1a, 0xec, 0x99, 0xd1, 0x7a,
            0xeb, 0xb6, 0xdd, 0x68, 0x4f, 0x23, 0x67, 0x0b, 0xc9, 0x5d, 0x45, 0xeb, 0x2c, 0x33, 0x2f, 0x1a,
            0xec, 0x99, 0xd1, 0x7a, 0xeb, 0xb6, 0xdd, 0x68, 0x4f, 0x23, 0x67, 0x0b, 0xc9, 0x5d, 0x45, 0xeb,
        ], [
            0x86, 0x98, 0xcd, 0xb3, 0xa5, 0xb2, 0x97, 0xda, 0x48, 0x58, 0x76, 0xa3, 0x66, 0x8e, 0xa5, 0x90,
            0x05, 0x0e, 0xab, 0x68, 0x79, 0x8b, 0x0d, 0x5b, 0xa9, 0xe8, 0x83, 0xc2, 0x83, 0xd8, 0x98, 0xd8,
            0xc5, 0x64, 0x90, 0x2d, 0x3e, 0xf9, 0x9d, 0xb7, 0xdb, 0xdd, 0x17, 0xe5, 0xce, 0xe6, 0x11, 0xcc,
            0xd3, 0xb3, 0xf3, 0x9c, 0x4e, 0xfe, 0xb7, 0x5a, 0x05, 0x2e, 0xdf, 0xf6, 0xf3, 0x92, 0xb8, 0x1f,
            0x64, 0xd8, 0x5d, 0x2b, 0x58, 0xba, 0xa9, 0xc4, 0x14, 0x82, 0xdf, 0x40, 0xea, 0xca, 0x03, 0x21,
            0x57, 0x45, 0xd0, 0xa5, 0x14, 0x3e, 0x72, 0xa2, 0x42, 0x54, 0xc7, 0x9d, 0x3f, 0x74, 0xf5, 0x85,
            0xc3, 0x5b, 0x95, 0xe7, 0xdb, 0x83, 0x27, 0xd5, 0x64, 0xf8, 0x65, 0x8a, 0x70, 0xb5, 0x74, 0x19,
            0x3c, 0x13, 0x8a, 0xcc, 0x53, 0x21, 0x07, 0x8e, 0xfa, 0x78, 0x52, 0xa8, 0x03, 0xf7, 0xd4, 0xa9,
        ]),
        ([
            0x9f, 0xc1, 0xbb, 0xe3, 0xbe, 0xde, 0x36, 0x03, 0x78, 0x0a, 0xa5, 0x3d, 0xa9, 0xe4, 0x1f, 0x3d,
            0x7b, 0x5b, 0xf7, 0x92, 0x9f, 0xc1, 0xbb, 0xe3, 0xbe, 0xde, 0x36, 0x03, 0x78, 0x0a, 0xa5, 0x3d,
            0xa9, 0xe4, 0x1f, 0x3d, 0x7b, 0x5b, 0xf7, 0x92, 0x9f, 0xc1, 0xbb, 0xe3, 0xbe, 0xde, 0x36, 0x03,
            0x78, 0x0a, 0xa5, 0x3d, 0xa9, 0xe4, 0x1f, 0x3d, 0x7b, 0x5b, 0xf7, 0x92, 0x9f, 0xc1, 0xbb, 0xe3,
            0xbe, 0xde, 0x36, 0x03, 0x78, 0x0a, 0xa5, 0x3d, 0xa9, 0xe4, 0x1f, 0x3d, 0x7b, 0x5b, 0xf7, 0x92,
            0x9f, 0xc1, 0xbb, 0xe3, 0xbe, 0xde, 0x36, 0x03, 0x78, 0x0a, 0xa5, 0x3d, 0xa9, 0xe4, 0x1f, 0x3d,
            0x7b, 0x5b, 0xf7, 0x92, 0x9f, 0xc1, 0xbb, 0xe3, 0xbe, 0xde, 0x36, 0x03, 0x78, 0x0a, 0xa5, 0x3d,
            0xa9, 0xe4, 0x1f, 0x3d, 0x7b, 0x5b, 0xf7, 0x92, 0x9f, 0xc1, 0xbb, 0xe3, 0xbe, 0xde, 0x36, 0x03,
        ], [
            0x80, 0xe9, 0xdc, 0x03, 0x90, 0xf6, 0xe4, 0x46, 0x49, 0x06, 0xbf, 0x22, 0xf6, 0x60, 0x65, 0x0b,
            0xef, 0x6e, 0x18, 0x2a, 0x42, 0x59, 0x28, 0x66, 0xb7, 0x7a, 0x34, 0x3c, 0xd2, 0xe6, 0x92, 0x59,
            0x7e, 0xa3, 0x02, 0xec, 0xdb, 0x9f, 0x22, 0x3c, 0x76, 0x7b, 0xe0, 0xfb, 0xd2, 0xc3, 0x1a, 0x38,
            0x2f, 0xe9, 0xdc, 0xc0, 0xf6, 0x8d, 0x08, 0xa7, 0xb8, 0x22, 0x1e, 0x08, 0xb5, 0xc4, 0x26, 0x08,
            0x13, 0x98, 0x32, 0xa2, 0x33, 0xf2, 0xac, 0xa1, 0xf9, 0x75, 0x52, 0x3f, 0x97, 0x1f, 0x20, 0x80,
            0x49, 0x8b, 0xd8, 0xaa, 0x6f, 0x3a, 0xee, 0x5b, 0xaf, 0xe3, 0x77, 0xed, 0xbb, 0xb5, 0x5b, 0x54,
            0xd1, 0x64, 0x49, 0xd7, 0x30, 0xc8, 0xd0, 0x19, 0xdc, 0x00, 0xea, 0x6e, 0x7e, 0xd3, 0x50, 0xcc,
            0x51, 0xea, 0x06, 0x1d, 0xb7, 0x63, 0xa0, 0x2e, 0xb5, 0x37, 0x7e, 0x25, 0xb1, 0x1a, 0x04, 0x02,
        ]),
    ];

    #[test]
    fn signature_decoding_matches_bncs_py() {
        let n = Big::from_le(&SIGNATURE_N);
        for (signature, decoded) in DECODED {
            assert_eq!(decode_signature(signature, &n), decoded.to_vec());
            assert!(!check_signature([192, 168, 10, 243], signature));
        }
    }
}

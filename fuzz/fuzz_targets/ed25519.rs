//! Fuzzes the raw Ed25519 primitives exported by `frostwire_dht::ed25519`
//! (`create_keypair`, `sign`, `verify`, `add_scalar_public`,
//! `add_scalar_secret`, `key_exchange`), porting libtorrent's
//! `fuzzers/src/ed25519.cpp` (commits `5c54936b5` and `93946d603`).
//!
//! Invariants:
//! - No panics on arbitrary attacker-controlled public keys, signatures,
//!   scalars, or messages.
//! - A signature produced by `sign(msg, &pk, &sk)` for a freshly derived
//!   keypair always verifies under `verify(&sig, msg, &pk)`.
//! - Shifting both `pk` and `sk` by the same scalar yields a valid keypair
//!   whose signatures verify.
//! - `key_exchange(&pk_a, &sk_b) == key_exchange(&pk_b, &sk_a)`.
#![no_main]

use frostwire_dht::ed25519::{
    add_scalar_public, add_scalar_secret, create_keypair, key_exchange, sign, verify,
};
use frostwire_dht::types::{PublicKey, Signature};
use libfuzzer_sys::fuzz_target;

const KEY_LEN: usize = 32;
const SIG_LEN: usize = 64;
const HEADER_LEN: usize = 1 + KEY_LEN + KEY_LEN + SIG_LEN + KEY_LEN;

fuzz_target!(|data: &[u8]| {
    if data.len() < HEADER_LEN {
        return;
    }
    let mode = data[0] % 8;
    let seed: [u8; KEY_LEN] = data[1..1 + KEY_LEN].try_into().unwrap();
    let pk_fuzz = PublicKey(data[1 + KEY_LEN..1 + 2 * KEY_LEN].try_into().unwrap());
    let sig_fuzz = Signature(
        data[1 + 2 * KEY_LEN..1 + 2 * KEY_LEN + SIG_LEN]
            .try_into()
            .unwrap(),
    );
    let scalar: [u8; KEY_LEN] = data[1 + 2 * KEY_LEN + SIG_LEN..HEADER_LEN]
        .try_into()
        .unwrap();
    let message = &data[HEADER_LEN..];

    let (pk, sk) = create_keypair(&seed);

    match mode {
        0 => {
            let sig = sign(message, &pk, &sk);
            assert!(verify(&sig, message, &pk));
        }
        1 => {
            let _ = verify(&sig_fuzz, message, &pk);
        }
        2 => {
            let _ = verify(&sig_fuzz, message, &pk_fuzz);
        }
        3 => {
            let _ = add_scalar_public(&pk, &scalar);
            let _ = add_scalar_public(&pk_fuzz, &scalar);
        }
        4 => {
            let _ = add_scalar_secret(&sk, &scalar);
        }
        5 => {
            let _ = key_exchange(&pk_fuzz, &sk);
        }
        6 => {
            // Sign with a foreign/fuzzed public key (must never panic).
            let sig = sign(message, &pk_fuzz, &sk);
            let _ = verify(&sig, message, &pk_fuzz);
        }
        _ => {
            let sig = sign(message, &pk, &sk);
            assert!(verify(&sig, message, &pk));
            let (pk_b, sk_b) = create_keypair(&scalar);
            assert_eq!(key_exchange(&pk, &sk_b), key_exchange(&pk_b, &sk));
            if let Some(pk_s) = add_scalar_public(&pk, &scalar) {
                let sk_s = add_scalar_secret(&sk, &scalar);
                let sig_s = sign(message, &pk_s, &sk_s);
                assert!(verify(&sig_s, message, &pk_s));
                let _ = key_exchange(&pk_s, &sk_s);
            }
        }
    }
});

//! Scalar kernels of the DHT's checks on untrusted input, each with a
//! machine-checked proof.
//!
//! Every function here takes and returns plain integers, booleans or a
//! fieldless enum, uses no references, slices, structs or calls, and the file
//! depends on nothing (not even on the rest of this crate). That keeps it
//! inside the subset of Rust that [Anneal](https://github.com/google/anneal)
//! verifies: `verify/` compiles this file on its own as a crate, captures its
//! MIR and checks the Lean proofs in `verify/Proof.lean` against the
//! specifications in `verify/Spec.lean`. The rest of the crate calls these
//! functions, so the proven code is the code that runs. See
//! `docs/verification.md` for what is proven, how to run it and its limits.
//!
//! The proofs are about the release build (`-Coverflow-checks=no`, where
//! arithmetic wraps). Each specification pins the exact mathematical result,
//! so no arithmetic in these bodies wraps on any input, and therefore none
//! panics in a debug build either.

/// `true` when the IPv4 address `ip` (as a big-endian `u32`, the value of
/// `u32::from(Ipv4Addr)`) is loopback (`127.0.0.0/8`), private
/// (`10.0.0.0/8`, `172.16.0.0/12`, `192.168.0.0/16`), link-local
/// (`169.254.0.0/16`) or CGNAT (`100.64.0.0/10`): addresses a remote node
/// could not have derived a BEP 42 ID from (libtorrent `aux::is_local`).
#[must_use]
pub fn is_local_v4(ip: u32) -> bool {
    let a = ip >> 24;
    let b = (ip >> 16) & 0xff;
    a == 10
        || (a == 172 && (b & 0xf0) == 16)
        || (a == 192 && b == 168)
        || (a == 169 && b == 254)
        || (a == 100 && (b & 0xc0) == 64)
        || a == 127
}

/// `true` when the first 16-bit segment `seg0` of an IPv6 address puts it in
/// a local range (libtorrent `aux::is_local`, all but the loopback `::1`
/// test): link-local `fe80::/10`, site-local `fec0::/10`, link-local and
/// site-local multicast (`ff02` and `ff05` with any flags nibble) and unique
/// local `fc00::/7`.
#[must_use]
pub fn is_local_v6_prefix(seg0: u16) -> bool {
    (seg0 & 0xffc0) == 0xfe80
        || (seg0 & 0xffc0) == 0xfec0
        || (seg0 & 0xff0f) == 0xff02
        || (seg0 & 0xff0f) == 0xff05
        || (seg0 & 0xfe00) == 0xfc00
}

/// The bucket exponent of an XOR distance whose 160-bit value has `clz`
/// leading zero bits: `159 - clz`, clamped at `0` (libtorrent
/// `distance_exp`). Always in `0..=159`.
#[must_use]
pub fn distance_exp_from_clz(clz: u32) -> i32 {
    if clz >= 159 {
        0
    } else {
        159 - clz as i32
    }
}

/// The routing-table bucket for a node at distance exponent `exp` from us:
/// `159 - exp` (a negative `exp` counts as `0`), capped at the last of the
/// `num_buckets` buckets (libtorrent `find_bucket`). Always a valid index
/// when the table has a bucket; `0` when it has none.
#[must_use]
pub fn bucket_index(exp: i32, num_buckets: usize) -> usize {
    let wanted: usize = if exp <= 0 {
        159
    } else if exp >= 159 {
        0
    } else {
        (159 - exp) as usize
    };
    if num_buckets == 0 {
        0
    } else if wanted < num_buckets {
        wanted
    } else {
        num_buckets - 1
    }
}

/// How many live nodes `bucket` may hold (libtorrent `bucket_limit`):
/// `bucket_size`, times 16, 8, 4 and 2 for the first four buckets when the
/// extended routing table is on. Saturates at `usize::MAX` instead of
/// overflowing.
#[must_use]
pub fn bucket_limit(bucket_size: usize, bucket: usize, extended: bool) -> usize {
    if !extended || bucket >= 4 {
        return bucket_size;
    }
    // libtorrent `size_exceptions`
    let factor: usize = if bucket == 0 {
        16
    } else if bucket == 1 {
        8
    } else if bucket == 2 {
        4
    } else {
        2
    };
    if bucket_size > usize::MAX / factor {
        usize::MAX
    } else {
        bucket_size * factor
    }
}

/// `len >= limit`, where `len` is a table size and `limit` an `i32` setting
/// that may be zero or negative (a cap of zero or less stores nothing).
#[must_use]
pub fn at_capacity(len: usize, limit: i32) -> bool {
    if len > i64::MAX as usize {
        true
    } else {
        len as i64 >= limit as i64
    }
}

/// A `usize` count as an `i32` counter, saturating at `i32::MAX`.
#[must_use]
pub fn saturating_count(n: usize) -> i32 {
    if n > i32::MAX as usize {
        i32::MAX
    } else {
        n as i32
    }
}

/// The packet count that trips a DoS ban: `rate_limit * 10`, saturating at
/// the `i32` bounds (libtorrent's `int` product overflows for huge limits).
#[must_use]
pub fn ban_threshold(rate_limit: i32) -> i32 {
    if rate_limit > i32::MAX / 10 {
        i32::MAX
    } else if rate_limit < i32::MIN / 10 {
        i32::MIN
    } else {
        rate_limit * 10
    }
}

/// One step of decimal parsing of a bencoded integer: `val * 10 + digit`,
/// or `-1` when that would exceed `i64::MAX` or when the inputs are not a
/// running value (`val >= 0`) and a decimal digit (`0..=9`).
#[must_use]
// `RangeInclusive::contains` is a library call, outside the verified subset.
#[allow(clippy::manual_range_contains)]
pub fn decimal_push(val: i64, digit: i64) -> i64 {
    if val < 0 || digit < 0 || digit > 9 || val > i64::MAX / 10 {
        return -1;
    }
    let shifted = val * 10;
    if shifted > i64::MAX - digit {
        -1
    } else {
        shifted + digit
    }
}

/// [`mutable_put_verdict`]: store the item (it replaces the stored one only
/// when newer).
pub const PUT_STORE: u8 = 0;
/// [`mutable_put_verdict`]: the `cas` field does not match the stored
/// sequence number (BEP 44 error 301).
pub const PUT_CAS_MISMATCH: u8 = 1;
/// [`mutable_put_verdict`]: the sequence number is lower than the stored one
/// (BEP 44 error 302).
pub const PUT_SEQUENCE_TOO_LOW: u8 = 2;

/// The BEP 44 checks of a mutable `put` once its signature verified:
/// with an item already `stored` at sequence `stored_seq`, a `cas` (when
/// `has_cas`) must equal `stored_seq`, and `seq` must not be lower than it.
/// Returns [`PUT_STORE`], [`PUT_CAS_MISMATCH`] or [`PUT_SEQUENCE_TOO_LOW`]
/// (a code rather than an enum: building an enum value is outside the
/// verified scalar subset).
#[must_use]
pub fn mutable_put_verdict(stored: bool, stored_seq: i64, has_cas: bool, cas: i64, seq: i64) -> u8 {
    if !stored {
        PUT_STORE
    } else if has_cas && cas != stored_seq {
        PUT_CAS_MISMATCH
    } else if stored_seq > seq {
        PUT_SEQUENCE_TOO_LOW
    } else {
        PUT_STORE
    }
}

/// Whether a BEP 44 `get` reply carries the stored value: when forced, or
/// when the requester asked with a non-negative `requested_seq` older than
/// the stored `stored_seq` (it already has anything not older).
#[must_use]
pub fn get_sends_value(force_fill: bool, requested_seq: i64, stored_seq: i64) -> bool {
    force_fill || (requested_seq >= 0 && requested_seq < stored_seq)
}

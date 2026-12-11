module
prelude
public import Trusted.MirSemantics

/-!
# What `src/kernels.rs` is proven to do

Each property below talks about the MIR that rustc produced for one function
of `src/kernels.rs` (release build, so integer arithmetic wraps). Function
indices follow the order of the functions in that file.

Arguments are arbitrary well-formed values of the Rust parameter types: every
`u32`, every `i64`, every `usize`, every `bool`. A property says that the
function returns (no panic, no undefined behaviour, no endless loop) and what
value it returns, as a mathematical integer or a truth value. Because the
statements are over unbounded integers, they also rule out silent wrap-around:
whenever the specification says `x * 10 + d`, the machine result is that
number, not that number modulo 2^64.

`is_local_v4` and `is_local_v6_prefix` (indices 0 and 1) are covered only by
the safety part of the claim (every function terminates without undefined
behaviour or panic for every input); see `docs/verification.md`.
-/

@[expose] public section

namespace Spec

open Trusted.MirAst Trusted.MirSemantics

/-- Function `i` of `p`, called with `args`, returns a value satisfying
`post`. -/
def Returns (p : Program) (i : Nat) (args : List Val) (post : Val → Prop) : Prop :=
  ∃ v : Val, Behavior (entryProgForBody p i) { args := args } (.returned ⟨v, ⟨[]⟩⟩) ∧ post v

/-- `v` is an integer of width `w` and signedness `s` whose value is `x`. -/
def IsInt (w : IntWidth) (s : Bool) (x : Int) (v : Val) : Prop :=
  ∃ b, v = .scalar ⟨w, s, b⟩ ∧ decodeScalar ⟨w, s, b⟩ = x

/-- `v` is a `bool` that is `true` exactly when `P` holds. -/
def IsBool (P : Prop) (v : Val) : Prop :=
  ∃ b, v = .bool b ∧ (b = true ↔ P)

/-- `b` is a well-formed bit pattern for an integer of width `w`. -/
def Canon (w : IntWidth) (b : BitVec 128) : Prop := truncateBits w b = b

/-- Value of an `i32`, `u32`, `i64` or `usize` argument with bits `b`. -/
noncomputable def I32 (b : BitVec 128) : Int := decodeScalar ⟨.i32, true, b⟩
noncomputable def U32 (b : BitVec 128) : Int := decodeScalar ⟨.i32, false, b⟩
noncomputable def I64 (b : BitVec 128) : Int := decodeScalar ⟨.i64, true, b⟩
noncomputable def Usize (b : BitVec 128) : Int := decodeScalar ⟨.isize, false, b⟩

def usizeMax : Int := 18446744073709551615
def i32Max : Int := 2147483647
def i32Min : Int := -2147483648
def i64Max : Int := 9223372036854775807

/-- `distance_exp_from_clz(clz)`: `159 - clz`, and `0` once `clz ≥ 159`. -/
def distanceExpFromClz (p : Program) : Prop :=
  ∀ c, Canon .i32 c →
    Returns p 2 [.scalar ⟨.i32, false, c⟩]
      (IsInt .i32 true (if 159 ≤ U32 c then 0 else 159 - U32 c))

/-- The bucket `bucket_index(exp, n)` picks: `159 - exp` clamped to
`[0, 159]`, then clamped to the last bucket. -/
def bucketIndexModel (exp n : Int) : Int :=
  if n = 0 then 0
  else if exp ≤ 0 then (if 159 < n then 159 else n - 1)
  else if 159 ≤ exp then 0
  else if 159 - exp < n then 159 - exp else n - 1

/-- `bucket_index(exp, n)` returns `bucketIndexModel exp n`. -/
def bucketIndex (p : Program) : Prop :=
  ∀ e n, Canon .i32 e → Canon .isize n →
    Returns p 3 [.scalar ⟨.i32, true, e⟩, .scalar ⟨.isize, false, n⟩]
      (IsInt .isize false (bucketIndexModel (I32 e) (Usize n)))

/-- `bucket_index` never indexes past the routing table: for a non-empty
table of `n` buckets the result is below `n`. -/
def bucketIndexInBounds (p : Program) : Prop :=
  ∀ e n, Canon .i32 e → Canon .isize n → 0 < Usize n →
    Returns p 3 [.scalar ⟨.i32, true, e⟩, .scalar ⟨.isize, false, n⟩]
      (fun v => ∃ b, v = .scalar ⟨.isize, false, b⟩ ∧ Usize b < Usize n)

/-- `bucket_limit(size, bucket, extended)`: the plain size, or for the first
four buckets of an extended table the size times 16, 8, 4 or 2, saturating
at `usize::MAX` instead of wrapping. -/
def bucketLimit (p : Program) : Prop :=
  ∀ s k (x : Bool), Canon .isize s → Canon .isize k →
    Returns p 4 [.scalar ⟨.isize, false, s⟩, .scalar ⟨.isize, false, k⟩, .bool x]
      (IsInt .isize false
        (if x = false ∨ 4 ≤ Usize k then Usize s
         else if Usize s * (if Usize k = 0 then 16 else if Usize k = 1 then 8
                            else if Usize k = 2 then 4 else 2) ≤ usizeMax
           then Usize s * (if Usize k = 0 then 16 else if Usize k = 1 then 8
                           else if Usize k = 2 then 4 else 2)
           else usizeMax))

/-- `at_capacity(len, limit)` is `len ≥ limit`, compared as integers (a
negative limit means always at capacity, a huge `len` never wraps). -/
def atCapacity (p : Program) : Prop :=
  ∀ l m, Canon .isize l → Canon .i32 m →
    Returns p 5 [.scalar ⟨.isize, false, l⟩, .scalar ⟨.i32, true, m⟩]
      (IsBool (I32 m ≤ Usize l))

/-- `saturating_count(n)` is `n`, capped at `i32::MAX`. -/
def saturatingCount (p : Program) : Prop :=
  ∀ n, Canon .isize n →
    Returns p 6 [.scalar ⟨.isize, false, n⟩]
      (IsInt .i32 true (if Usize n ≤ i32Max then Usize n else i32Max))

/-- `ban_threshold(rate)` is `10 * rate`, clamped to the `i32` range. -/
def banThreshold (p : Program) : Prop :=
  ∀ r, Canon .i32 r →
    Returns p 7 [.scalar ⟨.i32, true, r⟩]
      (IsInt .i32 true
        (if i32Max < I32 r * 10 then i32Max
         else if I32 r * 10 < i32Min then i32Min else I32 r * 10))

/-- `decimal_push(val, digit)` appends one decimal digit: `val * 10 + digit`
when `val ≥ 0`, `digit` is `0..=9` and the result fits in an `i64`;
otherwise `-1`. -/
def decimalPush (p : Program) : Prop :=
  ∀ a d, Canon .i64 a → Canon .i64 d →
    Returns p 8 [.scalar ⟨.i64, true, a⟩, .scalar ⟨.i64, true, d⟩]
      (IsInt .i64 true
        (if 0 ≤ I64 a ∧ 0 ≤ I64 d ∧ I64 d ≤ 9 ∧ I64 a * 10 + I64 d ≤ i64Max
         then I64 a * 10 + I64 d else -1))

/-- BEP 44 put rules: store (code 0) when nothing is stored; refuse with
code 1 when a CAS value is given and differs from the stored sequence number;
refuse with code 2 when the new sequence number is lower than the stored one;
otherwise store. -/
def mutablePutVerdict (p : Program) : Prop :=
  ∀ (stored : Bool) ss (hasCas : Bool) cas seq,
    Canon .i64 ss → Canon .i64 cas → Canon .i64 seq →
    Returns p 9 [.bool stored, .scalar ⟨.i64, true, ss⟩, .bool hasCas,
        .scalar ⟨.i64, true, cas⟩, .scalar ⟨.i64, true, seq⟩]
      (IsInt .i8 false
        (if stored = false then 0
         else if hasCas = true ∧ I64 cas ≠ I64 ss then 1
         else if I64 seq < I64 ss then 2 else 0))

/-- BEP 44 get: send the value when forced, or when the requester's sequence
number is non-negative and older than ours. -/
def getSendsValue (p : Program) : Prop :=
  ∀ (force : Bool) r s, Canon .i64 r → Canon .i64 s →
    Returns p 10 [.bool force, .scalar ⟨.i64, true, r⟩, .scalar ⟨.i64, true, s⟩]
      (IsBool (force = true ∨ (0 ≤ I64 r ∧ I64 r < I64 s)))

def specs : Specs where
  safety := fun _ _ => True
  property := fun p =>
    distanceExpFromClz p ∧ bucketIndex p ∧ bucketIndexInBounds p ∧ bucketLimit p ∧
    atCapacity p ∧ saturatingCount p ∧ banThreshold p ∧ decimalPush p ∧
    mutablePutVerdict p ∧ getSendsValue p

end Spec

end

I32 = ('.i32', 'true'); U32 = ('.i32', 'false'); I64 = ('.i64', 'true'); USZ = ('.isize', 'false')
BODIES = {
  0: dict(tys='[.int .i32 false]'),
  1: dict(tys='[.int .i16 false]'),
  2: dict(tys='[.int .i32 false]', spec='distanceExpFromClz', args=[('c', U32)]),
  3: dict(tys='[.int .i32 true, .int .isize false]', spec='bucketIndex', args=[('e', I32), ('n', USZ)]),
  4: dict(tys='[.int .isize false, .int .isize false, .bool]', spec='bucketLimit',
          args=[('s', USZ), ('k', USZ), ('x', 'bool')]),
  5: dict(tys='[.int .isize false, .int .i32 true]', spec='atCapacity', args=[('l', USZ), ('m', I32)]),
  6: dict(tys='[.int .isize false]', spec='saturatingCount', args=[('n', USZ)]),
  7: dict(tys='[.int .i32 true]', spec='banThreshold', args=[('r', I32)]),
  8: dict(tys='[.int .i64 true, .int .i64 true]', spec='decimalPush', args=[('a', I64), ('d', I64)]),
  9: dict(tys='[.bool, .int .i64 true, .bool, .int .i64 true, .int .i64 true]', spec='mutablePutVerdict',
          args=[('stored', 'bool'), ('ss', I64), ('hasCas', 'bool'), ('cas', I64), ('seq', I64)]),
  10: dict(tys='[.bool, .int .i64 true, .int .i64 true]', spec='getSendsValue',
           args=[('force', 'bool'), ('r', I64), ('s', I64)]),
}
TAIL = '''theorem bucketIndexInBounds_proof : Spec.bucketIndexInBounds Captured.program := by
  intro e n he hn hpos
  refine returns_mono (bucketIndex_proof e n he hn) ?_
  intro v ⟨b, hv, hd⟩
  refine ⟨b, hv, ?_⟩
  have hb : Spec.Usize b = Spec.bucketIndexModel (Spec.I32 e) (Spec.Usize n) := hd
  rw [hb]
  unfold Spec.bucketIndexModel
  repeat' split
  all_goals omega

public theorem verify : Expected.claim := by
  refine ⟨rfl, rfl, rfl, rfl, rfl, rfl, ?_, ?_⟩
  · have hAll : BodiesVerified Captured.program Spec.specs 0 Captured.program.bodies :=
      ⟨body0_verified, body1_verified, body2_verified, body3_verified, body4_verified,
        body5_verified, body6_verified, body7_verified, body8_verified, body9_verified,
        body10_verified, True.intro⟩
    intro defId body found
    have hSub := bodiesVerified_getElem hAll defId body found
    rw [Nat.zero_add] at hSub
    exact hSub
  · exact ⟨distanceExpFromClz_proof, bucketIndex_proof, bucketIndexInBounds_proof,
      bucketLimit_proof, atCapacity_proof, saturatingCount_proof, banThreshold_proof,
      decimalPush_proof, mutablePutVerdict_proof, getSendsValue_proof⟩
'''
UNFOLD = 'Spec.I32, Spec.I64, Spec.usizeMax, Spec.i32Max, Spec.i32Min, Spec.i64Max, Spec.bucketIndexModel'

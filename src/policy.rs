leanfran::lean! {
    pub mod model;
    r#"
    inductive Location where
      | stdin
      | file (path : String)
      | literal (text : String)
      deriving DecidableEq, Repr

    structure ByteRange where
      startPos : Nat
      endPos : Nat
      deriving DecidableEq, Repr

    inductive WorkerKind where
      | auto
      | worker
      | workerNoCoi
      | main
      deriving DecidableEq, Repr

    structure RuntimePlan where
      effectiveMode : WorkerKind
      includeCoi : Bool
      cpus : Nat
      deriving DecidableEq, Repr

    def usageExitCode : Nat := 252
    def domainExitCode : Nat := 254
    def fatalExitCode : Nat := 255

    def failureExitCode (usage unexpected : Bool) : Nat :=
      if usage then usageExitCode
      else if unexpected then fatalExitCode
      else domainExitCode

    def locate (value : String) : Location :=
      if value = "file:///dev/stdin" then .stdin
      else if value.startsWith "file://" then .file (value.drop 7).toString
      else .literal value

    def resolveRange (hasStart : Bool) (startVal : Nat) (hasEnd : Bool) (endVal : Nat) (total : Nat) :
        Option ByteRange :=
      if total == 0 then none
      else if !hasStart && hasEnd then
        if endVal == 0 then none
        else some ⟨total - endVal, total - 1⟩
      else if hasStart && !hasEnd then
        if startVal ≥ total then none
        else some ⟨startVal, total - 1⟩
      else if hasStart && hasEnd then
        if startVal ≥ total || endVal < startVal then none
        else some ⟨startVal, min endVal (total - 1)⟩
      else none

    def ext4SizeKib (dataBytes entries : Nat) : Nat :=
      let raw := max 2097152 (dataBytes + dataBytes / 5 + 1048576 + entries * 4096)
      ((raw + 65535) / 65536) * 64

    def resolveWorker (mode : WorkerKind) (noCoi : Bool) (cpus : Nat) : RuntimePlan :=
      let wantsCoi := mode == .auto || mode == .worker
      let includeCoi := !noCoi && wantsCoi
      let effectiveMode := if noCoi && wantsCoi then .workerNoCoi else mode
      let effectiveCpus := max 1 (min 16 cpus)
      ⟨effectiveMode, includeCoi, effectiveCpus⟩

    def coiConflicts (mode : WorkerKind) (coi : Bool) : Bool :=
      coi && (mode == .workerNoCoi || mode == .main)

    def isHiddenSegment (segment : String) : Bool :=
      segment.startsWith "." && segment != "." && segment != ".."

    def isAarch64Elf (b0 b1 b2 b3 cls endian machine : Nat) : Bool :=
      b0 == 127 && b1 == 69 && b2 == 76 && b3 == 70 && cls == 2 && endian == 1 && machine == 183

    theorem failureExitCode_usage (unexpected : Bool) :
        failureExitCode true unexpected = 252 := rfl

    theorem failureExitCode_unexpected : failureExitCode false true = 255 := rfl

    theorem failureExitCode_domain : failureExitCode false false = 254 := rfl

    theorem locate_stdin : locate "file:///dev/stdin" = .stdin := by decide

    theorem locate_stdin_iff (value : String) :
        locate value = .stdin ↔ value = "file:///dev/stdin" := by
      unfold locate
      split
      · rename_i h; simp [h]
      · rename_i h
        split <;> simp [h]

    theorem locate_file_iff (value path : String) :
        locate value = .file path ↔
          value ≠ "file:///dev/stdin" ∧ value.startsWith "file://" = true ∧ (value.drop 7).toString = path := by
      unfold locate
      split
      · rename_i h; simp [h]
      · rename_i h1
        split
        · rename_i h2; simp [h1, h2]
        · rename_i h2; simp [h1, h2]

    theorem locate_literal_iff (value text : String) :
        locate value = .literal text ↔
          value ≠ "file:///dev/stdin" ∧ value.startsWith "file://" = false ∧ value = text := by
      unfold locate
      split
      · rename_i h; simp [h]
      · rename_i h1
        split
        · rename_i h2; simp [h1, h2]
        · rename_i h2; simp [h1, h2]

    theorem resolveRange_bounds (hasStart : Bool) (startVal : Nat) (hasEnd : Bool) (endVal total : Nat)
        (r : ByteRange) (h : resolveRange hasStart startVal hasEnd endVal total = some r) :
        r.startPos ≤ r.endPos ∧ r.endPos < total := by
      unfold resolveRange at h
      by_cases ht : total = 0
      · simp [ht] at h
      · cases hasStart <;> cases hasEnd <;> simp [ht] at h
        · rcases h with ⟨_, rfl⟩; dsimp; omega
        · rcases h with ⟨_, rfl⟩; dsimp; omega
        · rcases h with ⟨_, rfl⟩; dsimp; omega

    theorem resolveRange_zero (hasStart : Bool) (startVal : Nat) (hasEnd : Bool) (endVal : Nat) :
        resolveRange hasStart startVal hasEnd endVal 0 = none := by
      simp [resolveRange]

    theorem resolveRange_suffix (endVal total : Nat) (ht : 0 < total) :
        resolveRange false 0 true endVal total =
          if endVal = 0 then none else some ⟨total - endVal, total - 1⟩ := by
      unfold resolveRange
      have ht0 : (total == 0) = false := by
        cases total with
        | zero => omega
        | succ _ => rfl
      simp [ht0]

    theorem resolveRange_open (startVal total : Nat) (ht : 0 < total) :
        resolveRange true startVal false 0 total =
          if startVal ≥ total then none else some ⟨startVal, total - 1⟩ := by
      unfold resolveRange
      have ht0 : (total == 0) = false := by
        cases total with
        | zero => omega
        | succ _ => rfl
      simp [ht0]

    theorem resolveRange_bounded (startVal endVal total : Nat) (ht : 0 < total) :
        resolveRange true startVal true endVal total =
          if startVal ≥ total ∨ endVal < startVal then none else some ⟨startVal, min endVal (total - 1)⟩ := by
      unfold resolveRange
      have ht0 : (total == 0) = false := by
        cases total with
        | zero => omega
        | succ _ => rfl
      simp [ht0]

    theorem resolveRange_none_when_empty_flags (startVal endVal total : Nat) :
        resolveRange false startVal false endVal total = none := by
      unfold resolveRange
      split <;> simp

    theorem ext4SizeKib_min (dataBytes entries : Nat) :
        2048 ≤ ext4SizeKib dataBytes entries := by
      dsimp only [ext4SizeKib]
      omega

    theorem ext4SizeKib_aligned (dataBytes entries : Nat) :
        ext4SizeKib dataBytes entries % 64 = 0 := by
      dsimp only [ext4SizeKib]
      omega

    theorem ext4SizeKib_covers (dataBytes entries : Nat) :
        dataBytes + dataBytes / 5 + 1048576 + entries * 4096 ≤ ext4SizeKib dataBytes entries * 1024 := by
      dsimp only [ext4SizeKib]
      omega

    theorem ext4SizeKib_minimal (dataBytes entries : Nat) :
        ext4SizeKib dataBytes entries * 1024 <
          max 2097152 (dataBytes + dataBytes / 5 + 1048576 + entries * 4096) + 65536 := by
      dsimp only [ext4SizeKib]
      omega

    theorem resolveWorker_coi_iff (mode : WorkerKind) (noCoi : Bool) (cpus : Nat) :
        (resolveWorker mode noCoi cpus).includeCoi = true ↔
          noCoi = false ∧ (mode = .auto ∨ mode = .worker) := by
      cases mode <;> cases noCoi <;> simp [resolveWorker]

    theorem resolveWorker_mode_auto_nocoi (cpus : Nat) :
        (resolveWorker .auto true cpus).effectiveMode = .workerNoCoi := rfl

    theorem resolveWorker_mode_worker_nocoi (cpus : Nat) :
        (resolveWorker .worker true cpus).effectiveMode = .workerNoCoi := rfl

    theorem resolveWorker_mode_preserved (mode : WorkerKind) (noCoi : Bool) (cpus : Nat) :
        (noCoi = false ∨ mode = .workerNoCoi ∨ mode = .main) →
          (resolveWorker mode noCoi cpus).effectiveMode = mode := by
      cases mode <;> cases noCoi <;> simp [resolveWorker]

    theorem resolveWorker_cpus_bounds (mode : WorkerKind) (noCoi : Bool) (cpus : Nat) :
        1 ≤ (resolveWorker mode noCoi cpus).cpus ∧ (resolveWorker mode noCoi cpus).cpus ≤ 16 := by
      dsimp only [resolveWorker]
      omega

    theorem resolveWorker_cpus_exact (mode : WorkerKind) (noCoi : Bool) (cpus : Nat)
        (h : 1 ≤ cpus ∧ cpus ≤ 16) :
        (resolveWorker mode noCoi cpus).cpus = cpus := by
      dsimp only [resolveWorker]
      omega

    theorem coiConflicts_iff (mode : WorkerKind) (coi : Bool) :
        coiConflicts mode coi = true ↔ coi = true ∧ (mode = .workerNoCoi ∨ mode = .main) := by
      cases mode <;> cases coi <;> decide

    theorem coiConflicts_false_enables_coi (mode : WorkerKind) (cpus : Nat)
        (h : coiConflicts mode true = false) :
        (resolveWorker mode false cpus).includeCoi = true := by
      cases mode <;> simp_all [coiConflicts, resolveWorker]

    theorem isHiddenSegment_iff (segment : String) :
        isHiddenSegment segment = true ↔
          segment.startsWith "." = true ∧ segment ≠ "." ∧ segment ≠ ".." := by
      simp [isHiddenSegment, and_assoc]

    theorem isAarch64Elf_iff (b0 b1 b2 b3 cls endian machine : Nat) :
        isAarch64Elf b0 b1 b2 b3 cls endian machine = true ↔
          b0 = 127 ∧ b1 = 69 ∧ b2 = 76 ∧ b3 = 70 ∧ cls = 2 ∧ endian = 1 ∧ machine = 183 := by
      simp [isAarch64Elf, and_assoc]
    "#
}

use leanfran::Nat;

pub fn nat_from_u64(v: u64) -> Nat {
    Nat::from(v)
}

pub fn nat_to_u64(v: &Nat) -> u64 {
    v.to_string().parse().expect("Nat fits in u64")
}

pub fn resolve_byte_range(
    has_start: bool,
    start_val: u64,
    has_end: bool,
    end_val: u64,
    total: u64,
) -> Option<(u64, u64)> {
    model::resolve_range(
        has_start,
        nat_from_u64(start_val),
        has_end,
        nat_from_u64(end_val),
        nat_from_u64(total),
    )
    .map(|r| (nat_to_u64(&r.start_pos), nat_to_u64(&r.end_pos)))
}

pub fn compute_ext4_size_kib(data_bytes: u64, entries: u64) -> u64 {
    let kib = model::ext4_size_kib(nat_from_u64(data_bytes), nat_from_u64(entries));
    nat_to_u64(&kib)
}

pub fn check_aarch64_elf_header(hdr: &[u8; 64]) -> bool {
    let machine = u16::from_le_bytes([hdr[18], hdr[19]]) as u64;
    model::is_aarch64_elf(
        nat_from_u64(hdr[0] as u64),
        nat_from_u64(hdr[1] as u64),
        nat_from_u64(hdr[2] as u64),
        nat_from_u64(hdr[3] as u64),
        nat_from_u64(hdr[4] as u64),
        nat_from_u64(hdr[5] as u64),
        nat_from_u64(machine),
    )
}

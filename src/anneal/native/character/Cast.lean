abbrev Source := BitVec 8
def byte (x : Source) : Val := .scalar ⟨.i8, false, BitVec.ofNat 128 x.toNat⟩
abbrev argument := byte
def output (x : Source) : Val := .char (Char.ofNat x.toNat)

-- The actual returned Unicode scalar must denote the input natural.
def post (x : Source) (out : TerminalOut) : Prop :=
  ∃ c : Char, out = .returned ⟨.char c, ({ args := [argument x] } : Query).callerMem⟩ ∧ c.toNat = x.toNat

-- Explicit v1 model of unsigned division with the MIR zero-divisor assertion.
module
prelude
public import Trusted.MirAst

@[expose] public section
namespace Captured
open Trusted.MirAst

def two : Operand := .constant ⟨.int .i8 false, .scalar (BitVec.ofNat 128 2)⟩
def body_0 : Body := {
  identity := "rust-path-v1::a::b::code"
  locals := [.int .i8 false, .int .i8 false, .int .i8 false, .bool]
  argumentCount := 1
  isExternal := false
  isUnsafe := false
  abi := .rust
  basicBlocks := [{
    statements := [
      .storageLive 2,
      .assign ⟨2, []⟩ (.use (.copy ⟨1, []⟩)),
      .assign ⟨3, []⟩ (.binaryOp .eq two (.constant ⟨.int .i8 false, .scalar (BitVec.ofNat 128 0)⟩))]
    terminator := .assert (.move ⟨3, []⟩) false .divByZero 1 .continue_
    cleanup := false
  }, {
    statements := [
      .assign ⟨0, []⟩ (.binaryOp .div (.move ⟨2, []⟩) two),
      .storageDead 2]
    terminator := .return_
    cleanup := false
  }]
}

def program : Program := {
  bodies := [body_0]
  scope := .unit
  mirProfileVersion := 1
  entryDefId := 0
  pointerWidthBits := 64
  overflowChecks := false
  panicStrategy := .unwind
  hasLocalPanicHandler := false
}
end Captured
end

module
prelude
public import Trusted.MirAst

@[expose] public section
namespace Captured
open Trusted.MirAst

def body_0 : Body := {
  identity := "rust-path-v1::pass"
  locals := [.bool, .bool, .bool]
  argumentCount := 1
  isExternal := false
  isUnsafe := false
  abi := .rust
  basicBlocks := [{
    statements := [.storageLive 2, .assign ⟨2, []⟩ (.use (.copy ⟨1, []⟩))]
    terminator := .call 1 [.constant ⟨.bool, .scalar (BitVec.ofNat 128 1)⟩, .move ⟨2, []⟩] ⟨0, []⟩ (some 1) .continue_
    cleanup := false
  }, {
    statements := [.storageDead 2]
    terminator := .return_
    cleanup := false
  }]
}

def body_1 : Body := {
  identity := "rust-path-v1::choose"
  locals := [.bool, .bool, .bool]
  argumentCount := 2
  isExternal := false
  isUnsafe := false
  abi := .rust
  basicBlocks := [{
    statements := [.assign ⟨0, []⟩ (.use (.copy ⟨2, []⟩))]
    terminator := .return_
    cleanup := false
  }]
}

def program : Program := {
  bodies := [body_0, body_1]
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

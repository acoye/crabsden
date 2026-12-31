-- Hand-built v1 model for a relay that calls a byte identity twice.
module
prelude
public import Trusted.MirAst

@[expose] public section
namespace Captured
open Trusted.MirAst

def body_0 : Body := {
  identity := "rust-path-v1::a::b::code"
  locals := [.int .i8 false]
  argumentCount := 0
  isExternal := false
  isUnsafe := false
  abi := .rust
  basicBlocks := [{
    statements := []
    terminator := .call 1 [.constant ⟨.int .i8 false, .scalar (BitVec.ofNat 128 27)⟩] ⟨0, []⟩ (some 1) .continue_
    cleanup := false
  }, {
    statements := []
    terminator := .return_
    cleanup := false
  }]
}

def body_1 : Body := {
  identity := "rust-path-v1::a::b::relay"
  locals := [.int .i8 false, .int .i8 false, .int .i8 false, .int .i8 false, .int .i8 false]
  argumentCount := 1
  isExternal := false
  isUnsafe := false
  abi := .rust
  basicBlocks := [{
    statements := [.storageLive 2, .storageLive 3, .assign ⟨3, []⟩ (.use (.copy ⟨1, []⟩))]
    terminator := .call 2 [.move ⟨3, []⟩] ⟨2, []⟩ (some 1) .continue_
    cleanup := false
  }, {
    statements := [.storageDead 3, .storageLive 4, .assign ⟨4, []⟩ (.use (.copy ⟨2, []⟩))]
    terminator := .call 2 [.move ⟨4, []⟩] ⟨0, []⟩ (some 2) .continue_
    cleanup := false
  }, {
    statements := [.storageDead 4, .storageDead 2]
    terminator := .return_
    cleanup := false
  }]
}

def body_2 : Body := {
  identity := "rust-path-v1::a::b::carry"
  locals := [.int .i8 false, .int .i8 false]
  argumentCount := 1
  isExternal := false
  isUnsafe := false
  abi := .rust
  basicBlocks := [{
    statements := [.assign ⟨0, []⟩ (.use (.copy ⟨1, []⟩))]
    terminator := .return_
    cleanup := false
  }]
}

def program : Program := {
  bodies := [body_0, body_1, body_2]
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

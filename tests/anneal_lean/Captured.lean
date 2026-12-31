module
prelude
public import Trusted.MirAst

@[expose] public section
namespace Captured
open Trusted.MirAst

def body_0 : Body := {
  identity := "rust-path-v1::a::b::code"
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

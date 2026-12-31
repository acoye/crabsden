abbrev Source := Char
def argument (x : Source) : Val := .char x
def output (_ : Source) : Val := .bool true

def post (x : Source) (out : TerminalOut) : Prop :=
  out = .returned ⟨.bool true, ({ args := [argument x] } : Query).callerMem⟩

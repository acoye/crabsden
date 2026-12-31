# Migration design and validation plan

A successful migration should answer three separate questions. What executable
code moved? What assumptions or evidence changed? Which compiler actually
accepted the result?

## Stages

1. Parse Rust items and bodies with syn. Select local declarations directly
   or [resolve paths through a crate's module graph](modules.md). Record the
   files that contributed to the selection. Whole-file mode handles a
   standalone file. [Whole-target mode](targets.md) retains the declared tree
   and delegates cross-file type and method resolution to stable rustc.
   Report unsupported syntax with available source positions.
2. Emit a Rattle library or program package. Distinguish dialect compatibility, safety,
   totality and functional correctness. A stronger request must fail if it
   cannot be expressed or checked. Never fall back to unproved build flags.
3. When a selected unit has an Anneal bundle, inspect its request and Lean
   contracts as data. Normalize the two return predicates into a shared typed
   relation. Render AnTT and track the source obligations that need separate
   checks. Preserve authored sources only on explicit request.
4. For the reverse direction, recognize Rattle grammar extensions in context.
   Keep the executable Rust projection, record each proof erasure and reject
   unrepresentable forms. Compile with stable rustc and generate a standalone
   Cargo package with only explicit local dependencies. Proof erasure does not enforce a precondition
   at runtime. The [inverse contract parser](anneal.md) reconstructs the
   relation from supported AnTT and checks the new Lean syntax against it.
   When original evidence is available, also generate a Lean proof candidate
   comparing the full specification records. Report the two proof systems
   and compilation checks separately.
5. Keep discovery read-only and publishing explicit. Write only to fresh
   output directories. Work on one source unit at a time and report unsupported
   cases across source trees. Never run Cargo build scripts during discovery.
6. Make the CLI usable from repeatable migration and proof-review skills.
   The same tool and error model must work without an agent.

## Evidence required

- Check source spans, comments, literals, type and name handling, malformed
  syntax, unsupported constructs, preconditions, stale proof inputs and
  output collisions.
- Compile generated Rust with the standard compiler. Compare return values
  on finite domains and boundary inputs. Verify generated packages with the
  actual Rattle toolchain, including a deliberate wrong-result mutation.
- Use external checkouts for integration. Publish synthetic fixtures and
  aggregate results only. Review every commit for release suitability.
- Record toolchain assumptions, scope and limitations explicitly. Preserve
  uncertainty when only one direction or one input subset is supported.

# Security policy

Crabsden is experimental. This policy covers the latest release.

## Reporting a vulnerability

Please report privately, not in a public issue. On the public repository, use
**Report a vulnerability** under the **Security** tab. Include the command, a
minimal input and what happened. Use an original example. Do not attach
proprietary source, credentials or private compiler logs.

## What counts

- Input that makes Crabsden run code, follow a path outside the selected tree,
  or write outside the chosen output directory.
- A report claiming a stronger result than the evidence supports, such as
  `selected_unit_verified` for a proof that was not checked, or `rust_compiled`
  for a package that did not compile.
- A translation that silently changes behavior, or erases a contract or proof
  without listing it.
- A crash or runaway resource use from a small input.

Rejecting valid code is an ordinary bug and can be reported in public.

## Trust boundaries

Conversion with a build runs your installed Rust compiler. `verify`,
`--verify-anneal`, `recheck-lean` and `replay-lean` run tools that you supply.
Crabsden trusts the paths you give it and runs these tools without a sandbox
or a built-in time or output limit. Use a disposable environment with resource
limits for untrusted projects.

Use a stable input snapshot and a private output directory. Other processes
with write access can change paths after Crabsden has validated them.

For local Lean rechecks and replay, use trusted proof sources, tools, and
archives. Record the expected receipt pin independently before replay. See
[the Anneal guide](docs/anneal.md#replay-a-pinned-proof-export) for the trust
assumptions.

# Type, memory and dispatch adaptations

Read the entries that match a key, clause or profile in your report.

For `dyn-box-storage` and `dyn_box_adaptations`, compare the provider's ownership, conversion, borrowing and release with the projected Box. Test a borrowed receiver and exactly one drop. Review the extra constructor and automatic traits. An `unused-pointer-slot` must stay unconstructed. Check the original Sync requirement and each self-indexed associated type on concrete and generic users.

For `tracked-byte-owner` check explicit box sizes, drop order, source callbacks and worker cleanup. Runtime allocations stay outside the observation. For `HostCallback` require a real caller-supplied `CrabsdenHost` implementation, including its associated type if present. No foreign ABI is supplied.

For `thread-byte-pool` verify both pinned allocator digests and each original import and allocation site. Check that callers only observe the byte value, including after thread exit. Review slab lifetime, memory limits, destructor reentrancy and host allocation failure. No global allocator proof carries over.

Check `dyn_trait_adaptations` for changes to public bounds, dispatch and cleanup. For a boxed lending trait, check its associated type at every borrow lifetime. Review the original preconditions at each `memory_edits` range and test invalid indices and overlapping mutable loans. For logged files test short transfers, offsets and I/O errors. Explicit close must consume the owner once and report the OS error. Check `termination_adaptations` for abort behavior and `maybe_nan_adaptations` for bit observations and type identity across libraries. Review the original universe constraints for all erased proof levels, including direct dependency imports.

Review `display_adaptations` using both a normal writer and a failing writer. Check `named-writer` is an isolated private witness with no observable uses.

For `thread_local_edits` compare the original byte ranges, `thread_local_origins`, declared system dependencies and pinned workspace hashes. A plain zero-initialized local needs no registry. For staged keys in a dependency graph, check every linked worker uses the same generated `crabsden_tls` library. Review `thread_joins` for unwrapped workers, early scoped joins, detached results and cleanup during shutdown. Exercise at least two registration orders and reentrant initialization. For `box_adaptations` ensure the allocation is consumed exactly once.

Check `owns-impl` against its original ownership and level declarations. For `owned-allocation` and `linear-empty-vector` verify explicit consumption, empty-state aborts and destructor counts. For `buffer-storage` test capacity boundaries, element cloning and destruction order. Inspect address changes and leaks on panic. For `inert-byte-span` recheck obligations at each call, even when the Rust body is empty.

For `allocator-slot`, check the layout and owner across each resize, refusal, move, release and arena reset. Review peak memory, stack usage and destructor order.

For `checked-auto-trait` and `invariant-send-brand` check transfer, sharing and variance on the new fields. Review the single-writer argument for `shared-byte-storage`. For `block-storage` check the provider, size and release path for each request. When private trees or boxes use fallible vectors, exercise both success and refusal. Verify the input values are returned on failure.

For `named-marker`, `named-scalar` and `named-key`, check both default and explicit dispatch. Test comparator side effects, nested policies, single evaluation through forwarders and field projections. For `pin-borrow` and `future-finish`, check that repeated polling preserves the frame address, cancellation runs cleanup exactly once, and the destination accepts the drop-glue assertion. Exercise keyed state under mutation and notifications sent both before and during a wait. Review the original proof of key preservation and liveness.

Review `slot_adaptations` for moves, storage layout, allocation, fullness and intentional non-destruction. For `sync_adaptations`, check poison recovery, release order, reader limits and locking invariants. Test session operations in `stdio_adaptations` with raw bytes, EOF and short writes. Keep runtime checks separate from the original lock-order and I/O log claims.

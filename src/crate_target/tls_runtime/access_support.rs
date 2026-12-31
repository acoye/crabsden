// The standard allocator depends on an external allocator state type.
// It occupies the first linked tier, above all ordinary local declarations.
#[doc(hidden)]
#[allow(non_snake_case)]
pub mod Global {
    pub const __RR_STAGE: u64 = (1_u64 << 32) + 1;
}

pub const fn after(dependencies: &[u64]) -> u64 {
    let mut highest = 0;
    let mut i = 0;
    while i < dependencies.len() {
        if dependencies[i] > highest {
            highest = dependencies[i];
        }
        i += 1;
    }
    highest.saturating_add(1)
}

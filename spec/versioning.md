# VCUE Versioning Rules

Version: 0.0.1

One `major.minor.patch` scheme applies to `vcue`, every component crate under `components/`, and every specification document.

1. Every new component starts at `0.0.1`.
2. Automated work only increments `patch` (`0..99`). After `99`, the next step rolls to `minor + 1`, `patch = 0`.
3. `minor` and `major` steps require explicit owner approval.
4. `cargo xtask check` enforces manifest versions, dependency layers, and 100% Rust repository hygiene.

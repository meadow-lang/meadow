//! The fingerprint of the sources that decide the ABI between the code
//! `meadow-llvm` emits and this runtime, as `MEADOW_SILO_FINGERPRINT`: that
//! crate's, this one's, and `meadow-rt`'s, where the primitives' codes the
//! emitted calls name are numbered. The library exports a symbol named after
//! it, and the emitted module refers to that symbol, so a program links only
//! with a runtime built from the sources its compiler was.
//!
//! `compiler/meadow-llvm/build.rs` hashes the same trees with the same
//! function, `glade/fingerprint.rs`.

use std::path::Path;

include!("../glade/fingerprint.rs");

fn main() {
    let here = Path::new(env!("CARGO_MANIFEST_DIR"));
    let roots = [
        here.join("../compiler/meadow-llvm/src"),
        here.join("src"),
        here.join("../compiler/meadow-rt/src"),
    ];
    println!(
        "cargo:rustc-env=MEADOW_SILO_FINGERPRINT={}",
        fingerprint(&roots)
    );
}

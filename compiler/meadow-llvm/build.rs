//! The fingerprint of the sources that decide the ABI between the code this
//! crate emits and the runtime it links against, as `MEADOW_SILO_FINGERPRINT`:
//! this crate's, the runtime's, and `meadow-rt`'s, where the primitives' codes
//! the emitted calls name are numbered. The runtime exports a symbol named
//! after it (`silo/build.rs` hashes the same trees with the same function,
//! `glade/fingerprint.rs`), and the emitted module refers to that symbol, so a
//! program links only with a runtime built from the same sources.

use std::path::Path;

include!("../../glade/fingerprint.rs");

fn main() {
    let here = Path::new(env!("CARGO_MANIFEST_DIR"));
    let roots = [
        here.join("src"),
        here.join("../../silo/src"),
        here.join("../meadow-rt/src"),
    ];
    println!(
        "cargo:rustc-env=MEADOW_SILO_FINGERPRINT={}",
        fingerprint(&roots)
    );
}

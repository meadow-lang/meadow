//! `Std.Random`'s `Entropy` where no handler takes it: bytes from the
//! operating system's cryptographically secure random number generator.
//!
//! `getrandom(2)` on Linux and Android (`/dev/urandom` on a kernel too old to
//! have it, once `/dev/random` has been seeded), `getentropy` on macOS,
//! `CCRandomGenerateBytes` on iOS, and on Windows `BCryptGenRandom` with the
//! system's preferred generator, falling back to `RtlGenRandom` if that
//! fails: the `getrandom` crate's choice on each, which is the source `ring`
//! already draws on for TLS. Nothing here is seeded, cached or
//! derived, so nothing a program does -- `Std.Random.withSeed` included --
//! can make two answers repeat.
//!
//! Every runtime calls [`bytes`], so each refuses the same counts with the
//! same words. A refusal stops the program rather than handing back fewer
//! bytes, or none: a program that asked for a secret must never go on with a
//! guessable one.

/// The most bytes one call gives: a mebibyte. A key, a nonce or a token is
/// tens of bytes; a count past this is a mistake, and refusing it is better
/// than an allocation that aborts the process. Silo and the CEK machine hold
/// a byte array a word to a byte, so a gibibyte would be several times that
/// before this message could be written.
pub const MOST: i64 = 1 << 20;

// Glade's array header holds a length in 32 bits.
const _: () = assert!(MOST as u64 <= u32::MAX as u64);

/// `n` bytes from the operating system's secure generator, or why not: `n`
/// is negative or past [`MOST`], or the system could not answer.
pub fn bytes(n: i64) -> Result<Vec<u8>, String> {
    if n < 0 {
        return Err(format!(
            "Random.secureBytes: a count of bytes cannot be negative, and {n} is"
        ));
    }
    if n > MOST {
        return Err(format!(
            "Random.secureBytes: {n} bytes is more than one call gives ({MOST})"
        ));
    }
    let mut out = vec![0u8; n as usize];
    getrandom::getrandom(&mut out).map_err(|e| {
        format!("Random.secureBytes: the operating system's random source failed: {e}")
    })?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_gives_as_many_bytes_as_asked() {
        assert_eq!(bytes(0).unwrap().len(), 0);
        assert_eq!(bytes(16).unwrap().len(), 16);
        assert_eq!(bytes(MOST).unwrap().len(), MOST as usize);
    }

    #[test]
    fn two_answers_differ() {
        // 32 bytes agreeing by chance is a 2^-256 event.
        assert_ne!(bytes(32).unwrap(), bytes(32).unwrap());
    }

    #[test]
    fn a_negative_or_huge_count_is_refused() {
        assert!(bytes(-1).unwrap_err().contains("negative"));
        assert!(bytes(i64::MIN).is_err());
        assert!(bytes(MOST + 1).is_err());
    }
}

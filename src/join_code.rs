//! The code a computer shows while it waits for the studio to let it in.
//!
//! Every name in a registration request is the asker's own word, so the studio's owner tells this
//! computer from any other by a code: the program shows it here, and the studio's Machines page
//! shows the same one beside the request.  Both ends read it from the request's id, so nothing
//! extra goes over the wire (`docs/architecture/flows.md`, Registration).

use sha2::{Digest, Sha256};

/// Consonants only, so a code never spells a word.
const ALPHABET: &[u8; 20] = b"BCDFGHJKLMNPQRSTVWXZ";

/// The code of a registration request, as `XXXX-XXXX`: each of the first eight bytes of its id's
/// SHA-256 picks a letter.  The studio's `UserCode.of` follows the same rule.
pub fn join_code(request_id: &str) -> String {
    let digest = Sha256::digest(request_id.as_bytes());
    let letters: String = digest
        .iter()
        .take(8)
        .map(|byte| char::from(ALPHABET[usize::from(*byte) % ALPHABET.len()]))
        .collect();
    format!("{}-{}", &letters[..4], &letters[4..])
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The example in the studio's spec (`worker-pool.md`, Which computer asks), tested there too.
    #[test]
    fn it_is_the_code_the_studio_reads_from_the_same_request() {
        assert_eq!(
            join_code("rr-00000000-0000-4000-8000-000000000001"),
            "STXS-XWJG"
        );
    }

    #[test]
    fn two_requests_have_two_codes() {
        assert_ne!(join_code("rr-1"), join_code("rr-2"));
    }
}

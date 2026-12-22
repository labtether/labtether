//! The answer to the password question of VNC: DES, with the password as the key.

use des::Des;
use des::cipher::{Array, BlockCipherEncrypt, KeyInit};

pub(crate) const CHALLENGE_BYTES: usize = 16;

/// VNC uses only the first eight characters, and every byte of the key back to front.
pub(crate) fn answer(password: &str, challenge: &[u8]) -> Vec<u8> {
    let mut key = [0_u8; 8];
    for (slot, letter) in key.iter_mut().zip(password.chars()) {
        *slot = u8::try_from(u32::from(letter))
            .unwrap_or(b'?')
            .reverse_bits();
    }
    let cipher = Des::new(&Array::from(key));
    key.fill(0);
    let mut answer = challenge.to_vec();
    for block in answer.as_chunks_mut::<8>().0 {
        let mut bytes = Array::from(*block);
        cipher.encrypt_block(&mut bytes);
        *block = bytes.into();
    }
    answer
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Risk: the right password is refused because the key bits are in the wrong order.
    /// The pair was made with `openssl enc -des-ecb` and the reversed key of "secret12".
    #[test]
    fn the_answer_matches_another_des() {
        let challenge: Vec<u8> = (0..16).collect();
        let expected = "adcd997f8e16fee575e973f93c2b62b4";
        let made: String = answer("secret12", &challenge)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        assert_eq!(made, expected);
        assert_eq!(
            answer("secret12 and more", &challenge),
            answer("secret12", &challenge)
        );
    }
}

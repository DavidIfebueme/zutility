use sha2::{Digest, Sha256};

pub fn sha256_fingerprint(value: &str) -> String {
    hex::encode(Sha256::digest(value.trim().as_bytes()))
}

pub fn mask_reference(reference: &str) -> String {
    let trimmed = reference.trim();
    let characters: Vec<char> = trimmed.chars().collect();
    let count = characters.len();

    if count == 0 {
        return String::new();
    }
    if count <= 5 {
        return format!("{}{}", characters[0], "*".repeat(count - 1));
    }

    let head: String = characters[..3].iter().collect();
    let tail: String = characters[count - 2..].iter().collect();
    format!("{head}{}{tail}", "*".repeat(count - 5))
}

pub fn scrub_identifier(text: &str) -> String {
    let mut scrubbed = String::with_capacity(text.len());
    let mut token = String::new();

    for character in text.chars() {
        if character.is_ascii_alphanumeric() || matches!(character, '-' | '_') {
            token.push(character);
            continue;
        }
        scrubbed.push_str(&scrub_token(&token));
        token.clear();
        scrubbed.push(character);
    }
    scrubbed.push_str(&scrub_token(&token));
    scrubbed
}

fn scrub_token(token: &str) -> String {
    let digits = token.chars().filter(char::is_ascii_digit).count();
    let long_digits = token.len() >= 6 && digits == token.len();
    let mixed_secret = token.len() >= 8 && digits > 0;
    if long_digits || mixed_secret {
        String::from("[redacted]")
    } else {
        token.to_owned()
    }
}

pub fn mask_name(name: &str) -> String {
    let trimmed = name.trim();

    if trimmed.is_empty() {
        return String::new();
    }

    trimmed
        .split_whitespace()
        .map(mask_word)
        .collect::<Vec<_>>()
        .join(" ")
}

fn mask_word(word: &str) -> String {
    let mut characters = word.chars();
    let Some(first) = characters.next() else {
        return String::new();
    };

    let count = word.chars().count();

    if count <= 2 {
        return format!("{first}*");
    }

    let last = word.chars().last().unwrap_or(first);
    let hidden = "*".repeat(count - 2);

    format!("{first}{hidden}{last}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn masks_each_word_keeping_the_edges() {
        assert_eq!(mask_name("Ada Lovelace"), "A*a L******e");
    }

    #[test]
    fn masks_short_words_with_one_letter_and_a_star() {
        assert_eq!(mask_name("Al"), "A*");
        assert_eq!(mask_name("Li"), "L*");
    }

    #[test]
    fn leaves_empty_input_empty() {
        assert_eq!(mask_name("   "), "");
    }

    #[test]
    fn collapses_extra_spacing() {
        assert_eq!(mask_name("  Ada   Lovelace  "), "A*a L******e");
    }

    #[test]
    fn masks_a_reference_keeping_the_edges() {
        assert_eq!(mask_reference("08012345678"), "080******78");
        assert_eq!(mask_reference("12345"), "1****");
    }

    #[test]
    fn scrubs_identifier_shapes_out_of_messages() {
        assert_eq!(
            scrub_identifier("meter 08012345678 failed"),
            "meter [redacted] failed"
        );
        assert_eq!(scrub_identifier("ref ABC123456789"), "ref [redacted]");
        assert_eq!(scrub_identifier("provider timeout"), "provider timeout");
    }
}

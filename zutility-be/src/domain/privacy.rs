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
}

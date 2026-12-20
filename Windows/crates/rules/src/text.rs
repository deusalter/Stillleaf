//! String helpers standing in for Foundation's: folding, `localizedStandardCompare` and
//! `CharacterSet.alphanumerics`.

use std::cmp::Ordering;

use unicode_normalization::char::is_combining_mark;
use unicode_normalization::UnicodeNormalization;

/// `folding(options: [.caseInsensitive, .diacriticInsensitive, .widthInsensitive], locale: nil)`:
/// lowercased, combining marks removed after canonical decomposition, and the halfwidth/fullwidth
/// forms block mapped to its ordinary characters.
pub fn fold(text: &str) -> String {
    let lowered = text.to_lowercase();
    let widened: String = lowered
        .chars()
        .flat_map(|c| {
            let width_form = ('\u{FF00}'..='\u{FFEF}').contains(&c) || c == '\u{3000}';
            let mut buffer = String::new();
            if width_form {
                buffer.extend(std::iter::once(c).nfkc());
            } else {
                buffer.push(c);
            }
            buffer.chars().collect::<Vec<_>>()
        })
        .collect();
    widened
        .nfd()
        .filter(|c| !is_combining_mark(*c))
        .flat_map(char::to_lowercase)
        .collect()
}

/// `CharacterSet.alphanumerics` (letters, marks and numbers).
pub fn is_alphanumeric(c: char) -> bool {
    c.is_alphanumeric() || is_combining_mark(c)
}

/// An approximation of `localizedStandardCompare` (Finder order): runs of digits compare by
/// value, letters ignore case, and accents only break ties. Foundation uses the user's locale
/// through ICU collation; this is locale-independent.
pub fn localized_standard_compare(lhs: &str, rhs: &str) -> Ordering {
    let primary = natural_compare(&fold(lhs), &fold(rhs));
    if primary != Ordering::Equal {
        return primary;
    }
    natural_compare(&lhs.to_lowercase(), &rhs.to_lowercase())
}

fn natural_compare(lhs: &str, rhs: &str) -> Ordering {
    let (mut a, mut b) = (lhs.chars().peekable(), rhs.chars().peekable());
    loop {
        match (a.peek().copied(), b.peek().copied()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(x), Some(y)) if x.is_ascii_digit() && y.is_ascii_digit() => {
                let left = take_digits(&mut a);
                let right = take_digits(&mut b);
                let (lt, rt) = (left.trim_start_matches('0'), right.trim_start_matches('0'));
                let order = lt.len().cmp(&rt.len()).then_with(|| lt.cmp(rt));
                if order != Ordering::Equal {
                    return order;
                }
            }
            (Some(x), Some(y)) => {
                if x != y {
                    return x.cmp(&y);
                }
                a.next();
                b.next();
            }
        }
    }
}

fn take_digits(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) -> String {
    let mut digits = String::new();
    while let Some(c) = chars.peek().copied().filter(char::is_ascii_digit) {
        digits.push(c);
        chars.next();
    }
    digits
}

/// `Array.orderedByKey(_:descending:)`: a stable sort by key, equal keys in original order.
pub fn ordered_by_key<T: Clone, K: PartialOrd>(
    items: &[T],
    key: impl Fn(&T) -> K,
    descending: bool,
) -> Vec<T> {
    let mut order: Vec<(K, usize)> = items.iter().enumerate().map(|(i, e)| (key(e), i)).collect();
    order.sort_by(|lhs, rhs| {
        let by_key = lhs.0.partial_cmp(&rhs.0).unwrap_or(Ordering::Equal);
        let by_key = if descending { by_key.reverse() } else { by_key };
        by_key.then(lhs.1.cmp(&rhs.1))
    });
    order.into_iter().map(|(_, i)| items[i].clone()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folding_removes_case_accents_and_width() {
        assert_eq!(fold("Anna Karénina"), "anna karenina");
        assert_eq!(fold("ＡＢＣ１"), "abc1");
    }

    #[test]
    fn natural_order_compares_numbers_by_value() {
        assert_eq!(
            localized_standard_compare("Book 2", "Book 10"),
            Ordering::Less
        );
        assert_eq!(
            localized_standard_compare("apple", "Banana"),
            Ordering::Less
        );
        assert_eq!(localized_standard_compare("éa", "eb"), Ordering::Less);
    }

    #[test]
    fn ordered_by_key_is_stable_in_both_directions() {
        let items = [(1, 'a'), (0, 'b'), (1, 'c')];
        let up: Vec<char> = ordered_by_key(&items, |i| i.0, false)
            .iter()
            .map(|i| i.1)
            .collect();
        let down: Vec<char> = ordered_by_key(&items, |i| i.0, true)
            .iter()
            .map(|i| i.1)
            .collect();
        assert_eq!(up, ['b', 'a', 'c']);
        assert_eq!(down, ['a', 'c', 'b']);
    }
}

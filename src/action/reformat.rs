//! Tells a field that formatted the text it was given (a card number in
//! groups of four, an upper-case postcode) from one that changed it.

use std::net::Ipv4Addr;

/// Fewer digits than this are left alone: "12" and "1/2" are not the same.
const MIN_DIGITS: usize = 4;

/// Digits it takes before a separator the caller wrote may be dropped or
/// replaced. A full date, phone or card number still reads the same; "1-2",
/// "10-20" and "1/12/2025" do not.
const MIN_DIGITS_TO_DROP: usize = 8;

/// Whether `shown` is `requested` as a page formats it. Three things count:
/// another letter case; other separators between the digits of a number, date,
/// phone or card; and spaces put into a code such as a postcode or an IBAN.
/// Every letter, digit, sign and decimal point must be there, in order.
pub(super) fn reformatted(requested: &str, shown: &str) -> bool {
    requested.to_lowercase() == shown.to_lowercase()
        || same_digits(requested, shown)
        || spaced_code(requested, shown)
}

/// A code of letters and digits, written without a space, that the page split
/// up. A word without digits, or a space the caller wrote, is text.
fn spaced_code(requested: &str, shown: &str) -> bool {
    let digits = requested.chars().filter(char::is_ascii_digit).count();
    let compact: String = shown.split_whitespace().collect();
    requested.len() > MIN_DIGITS
        && digits >= 2
        && requested.chars().all(|c| c.is_ascii_alphanumeric())
        && compact.eq_ignore_ascii_case(requested)
}

fn same_digits(requested: &str, shown: &str) -> bool {
    let is_address = |text: &str| text.trim().parse::<Ipv4Addr>().is_ok();
    if is_address(requested) || is_address(shown) {
        return false;
    }
    let (Some(requested), Some(shown)) = (Digits::read(requested), Digits::read(shown)) else {
        return false;
    };
    let count = requested.kept.chars().filter(char::is_ascii_digit).count();
    if requested.kept != shown.kept || count < MIN_DIGITS {
        return false;
    }
    if requested.gaps.iter().all(|gap| shown.gaps.contains(gap)) {
        return true;
    }
    let splits = |at: usize| shown.gaps.iter().any(|gap| gap.at == at);
    count >= MIN_DIGITS_TO_DROP
        && requested.is_whole()
        && !(requested.grouped || shown.grouped)
        && (shown.gaps.is_empty() || requested.gaps.iter().all(|gap| splits(gap.at)))
}

/// Separators between two digits.
#[derive(PartialEq)]
struct Gap {
    /// Characters of [`Digits::kept`] before it.
    at: usize,
    /// The separators, without spaces.
    marks: String,
}

/// A value of digits, taken apart into what carries its meaning and what only
/// separates.
struct Digits {
    /// Digits, signs and the decimal point.
    kept: String,
    gaps: Vec<Gap>,
    /// Commas split the number into groups of three; they leave no gap.
    grouped: bool,
}

impl Digits {
    /// `None` for a value that holds anything but digits, signs and separators.
    fn read(text: &str) -> Option<Self> {
        let text = text.trim();
        let number = |c: char| c.is_ascii_digit() || matches!(c, '.' | ',');
        let mark = |c: char| c.is_whitespace() || matches!(c, '+' | '-' | '(' | ')' | '/');
        if !text.chars().all(|c| number(c) || mark(c)) {
            return None;
        }
        let mut read = Self {
            kept: String::new(),
            gaps: Vec::new(),
            grouped: false,
        };
        // Separators since the last digit. They separate only if another
        // digit follows, so "1500-" and "(1500)" keep their sign.
        let mut pending: Option<String> = None;
        let mut rest = text;
        while let Some(next) = rest.chars().next() {
            let end = rest.find(|c| !number(c)).unwrap_or(rest.len());
            let (run, after) = rest.split_at(end);
            if !run.is_empty() {
                read.close(pending.take());
                read.number(run);
                rest = after;
                continue;
            }
            let mut chars = rest.chars();
            chars.next();
            rest = chars.as_str();
            let started = read.kept.contains(|c: char| c.is_ascii_digit());
            let number_follows = rest.starts_with(number);
            let after_space = pending.as_ref().is_some_and(String::is_empty);
            if next == '+' || (next == '-' && (!started || (after_space && number_follows))) {
                read.close(pending.take());
                read.kept.push(next);
            } else if started {
                let marks = pending.get_or_insert_default();
                if !next.is_whitespace() {
                    marks.push(next);
                }
            } else if !next.is_whitespace() && next != '(' {
                read.kept.push(next);
            }
        }
        read.kept.extend(pending);
        Some(read)
    }

    fn close(&mut self, pending: Option<String>) {
        if let Some(marks) = pending {
            let at = self.kept.len();
            self.gaps.push(Gap { at, marks });
        }
    }

    /// Reads a run of digits, points and commas. One point is a decimal
    /// point; several are separators ("25.12.2025"). Commas separate only
    /// groups of three ("1,500", not "1,5" or "0,500").
    fn number(&mut self, run: &str) {
        let (whole, fraction) = run.split_once('.').unwrap_or((run, ""));
        let mut groups = whole.split(',');
        let first = groups.next().unwrap_or_default();
        let commas_group = matches!(first.len(), 1..=3)
            && !first.starts_with('0')
            && groups.all(|group| group.len() == 3)
            && !fraction.contains([',', '.']);
        let points_split = fraction.contains('.')
            && run
                .split('.')
                .all(|part| !part.is_empty() && !part.contains(','));
        for c in run.chars() {
            match c {
                ',' if commas_group => self.grouped = true,
                '.' if points_split => self.close(Some(c.into())),
                _ => self.kept.push(c),
            }
        }
    }

    /// No decimal point or sign other than a leading "+".
    fn is_whole(&self) -> bool {
        let number = self.kept.strip_prefix('+').unwrap_or(&self.kept);
        number.chars().all(|c| c.is_ascii_digit())
    }
}

#[cfg(test)]
mod tests {
    use super::reformatted;

    #[test]
    fn a_formatted_value_is_the_same_value() {
        for (requested, shown) in [
            ("4242424242424242", "4242 4242 4242 4242"),
            ("4242 4242 4242 4242", "4242424242424242"),
            ("4242-4242-4242-4242", "4242 4242 4242 4242"),
            ("5551234567", "(555) 123-4567"),
            ("555-123-4567", "(555) 123-4567"),
            ("(555) 123-4567", "5551234567"),
            ("555.123.4567", "555-123-4567"),
            ("+15551234567", "+1 (555) 123-4567"),
            ("+1 555 123 4567", "+15551234567"),
            ("12252025", "12/25/2025"),
            ("12-25-2025", "12/25/2025"),
            ("25.12.2025", "25/12/2025"),
            ("2025-12-25", "20251225"),
            ("1225", "12/25"),
            ("12/25", "12 / 25"),
            ("01 / 30", "01/30"),
            ("123456789", "123-45-6789"),
            ("12345678909", "123.456.789-09"),
            ("1500", "1,500"),
            ("1,500", "1500"),
            ("1500.50", "1,500.50"),
            ("-1500", "-1,500"),
            ("1234567", "1,234,567"),
            ("1234567", "1.234.567"),
            ("1,234,567", "1 234 567"),
            ("1500", "1\u{202f}500"),
            ("ab-12 c", "AB-12 C"),
            ("Jane Doe", "JANE DOE"),
            ("USER@Example.com", "user@example.com"),
            ("\u{e9}cole", "\u{c9}COLE"),
            ("sw1a1aa", "SW1A 1AA"),
            ("DE89370400440532013000", "DE89 3704 0044 0532 0130 00"),
        ] {
            assert!(reformatted(requested, shown), "{requested:?} {shown:?}");
        }
    }

    #[test]
    fn a_changed_value_is_not() {
        for (requested, shown) in [
            // Decimal points and commas.
            ("1.5", "15"),
            ("15", "1.5"),
            ("1500.50", "150050"),
            ("150050", "1,500.50"),
            ("12345678.90", "1234567890"),
            ("1500", "1.500"),
            ("1.500", "1500"),
            ("1,500", "1.500"),
            ("1,5", "15"),
            ("0,500", "0500"),
            ("12,34", "1234"),
            ("1500", "15,00"),
            ("1500", "1500.00"),
            // Cut, added, missing or reordered digits.
            ("4242424242424242", "4242 4242 4242"),
            ("4242424242424242", ""),
            ("5551234567", "+1 555 123 4567"),
            ("5551234567", "(555) 123-456_"),
            ("12/25/2025", "25/12/2025"),
            ("1/2/2025", "01/02/2025"),
            ("0012", "12"),
            // Signs.
            ("-1500", "1500"),
            ("-1500", "1,500"),
            ("1500", "-1500"),
            ("-12345678", "12345678"),
            ("1500", "(1500)"),
            ("(1500)", "1500"),
            ("1500", "1500-"),
            ("1500", "15 -00"),
            ("+15551234567", "1 555 123 4567"),
            // Separators that mean something.
            ("1-2", "12"),
            ("12", "1-2"),
            ("1/2", "1-2"),
            ("10-20", "1020"),
            ("10-20", "10/20"),
            ("10 20", "1020"),
            ("1/12/2025", "11/2/2025"),
            ("1/12/2025", "1122025"),
            ("11-12-2025", "1-112-2025"),
            ("1,500-2,500", "15002500"),
            ("1000 2000", "10,002,000"),
            ("40.7128 -74.0060", "40.7128 74.0060"),
            ("40.7128 74.0060", "407128740060"),
            ("192.168.100.200", "192168100200"),
            ("19216811", "192.168.1.1"),
            ("1.2.3", "123"),
            ("12:30", "1230"),
            // Text.
            ("a b", "ab"),
            ("ab", "a b"),
            ("well-known", "wellknown"),
            ("Flat 12 B", "Flat 12B"),
            ("12345678 Main St", "12345678MainSt"),
            ("Smith (12)", "Smith 12"),
            ("hello", "help"),
            ("hello ", "hello"),
            ("caf\u{e9}", "cafe"),
            ("$1500", "1500"),
            ("x", ""),
        ] {
            assert!(!reformatted(requested, shown), "{requested:?} {shown:?}");
        }
    }
}

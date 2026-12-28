//! Tells a field that formatted the text it was given (a card number in
//! groups of four, an upper-case postcode) from one that changed it.

use std::net::Ipv4Addr;

/// Fewer digits than this are left alone: "12" and "1/2" are not the same.
const MIN_DIGITS: usize = 4;

/// Digits it takes before a separator the caller wrote may be dropped or
/// replaced. A full date, phone or card number still reads the same; "1-2",
/// "10-20" and "1/12/2025" do not.
const MIN_DIGITS_TO_DROP: usize = 8;

/// Digits of the shortest phone number that a country code may be put before.
const MIN_PHONE_DIGITS: usize = 7;

/// Whether `shown` is `requested` as a page formats it. These count: another
/// letter case, also where capitals are spelled otherwise ("ß" and "SS"); other separators between the digits of a number, date, phone or
/// card; spaces put into a code such as a postcode or an IBAN; a currency or
/// percent sign put next to an amount; and, in a `telephone` field, a country
/// code put before the number. Every letter, digit, sign and decimal point must
/// be there, in order.
pub(super) fn reformatted(requested: &str, shown: &str, telephone: bool) -> bool {
    requested.to_lowercase() == shown.to_lowercase()
        || requested.to_uppercase() == shown
        || same_digits(requested, shown)
        || spaced_code(requested, shown)
        || same_amount(requested, shown)
        || (telephone && with_country_code(requested, shown))
}

/// Whether a field that shows `shown` counts as empty: it is the field's own
/// placeholder, or a template with blanks (`(___) ___-____`) or a lone sign
/// (`$`) that the page leaves there.
pub(super) fn emptied(shown: &str, placeholder: Option<&str>) -> bool {
    let shown = shown.trim();
    let blanks =
        shown.contains('_') && !shown.starts_with('-') && !shown.contains(char::is_alphanumeric);
    let mut chars = shown.chars();
    let sign = chars.next().is_some_and(is_amount_sign) && chars.next().is_none();
    !shown.is_empty() && (blanks || sign || placeholder.map(str::trim) == Some(shown))
}

/// `%` and the currency signs of whole units (no cents).
fn is_amount_sign(c: char) -> bool {
    matches!(c, '%' | '$' | '\u{a3}'..='\u{a5}' | '\u{e3f}' | '\u{20a0}'..='\u{20cf}')
}

/// An amount that the page shows with a sign, as `$2,500.50` for `2500.5`. A
/// sign the caller wrote must be the one shown.
fn same_amount(requested: &str, shown: &str) -> bool {
    let (requested, wanted_sign) = without_sign(requested);
    let (shown, sign) = without_sign(shown);
    if sign.is_none() || (wanted_sign.is_some() && wanted_sign != sign) {
        return false;
    }
    let numeric = |c: char| c.is_ascii_digit() || matches!(c, '.' | ',' | '-');
    let is_number =
        requested.contains(|c: char| c.is_ascii_digit()) && requested.chars().all(numeric);
    (is_number && requested == shown)
        || amount(&requested).is_some_and(|wanted| amount(&shown) == Some(wanted))
}

/// `text` without a sign before or after its number, and the sign. A minus
/// before either stays in front.
fn without_sign(text: &str) -> (String, Option<char>) {
    let text = text.trim();
    let (minus, rest) = match text.strip_prefix('-') {
        Some(rest) => ("-", rest.trim_start()),
        None => ("", text),
    };
    let first = rest.chars().next().filter(|c| is_amount_sign(*c));
    let last = rest.chars().next_back().filter(|c| is_amount_sign(*c));
    let number = match (first, last) {
        (Some(sign), _) => rest.strip_prefix(sign),
        (None, Some(sign)) => rest.strip_suffix(sign),
        (None, None) => None,
    };
    let number = number.unwrap_or(rest).trim();
    (format!("{minus}{number}"), first.or(last))
}

/// The sign, whole digits and decimals of an amount. Commas or spaces may only
/// split groups of three, and `.00` is no decimals: a point before two digits
/// is a decimal point in every notation.
fn amount(text: &str) -> Option<(bool, String, String)> {
    let digits = |text: &str| !text.is_empty() && text.chars().all(|c| c.is_ascii_digit());
    let (negative, text) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text),
    };
    let (whole, decimals) = match text.split_once('.') {
        Some((whole, decimals)) if digits(decimals) => (whole, decimals),
        Some(_) => return None,
        None => (text, ""),
    };
    let decimals = if decimals.len() == 2 {
        decimals.trim_end_matches('0')
    } else {
        decimals
    };
    let mark = whole.chars().find(|c| *c == ',' || c.is_whitespace());
    let groups: Vec<&str> = match mark {
        Some(mark) => whole.split(mark).collect(),
        None => vec![whole],
    };
    let grouped = groups.split_first().is_some_and(|(first, rest)| {
        rest.is_empty()
            || (first.len() <= 3 && !first.starts_with('0') && rest.iter().all(|g| g.len() == 3))
    });
    (grouped && groups.iter().all(|group| digits(group)))
        .then(|| (negative, groups.concat(), decimals.to_owned()))
}

/// A phone number that the page put a country code before. A number that
/// already starts with that code would hold it twice.
fn with_country_code(requested: &str, shown: &str) -> bool {
    let national = |c: char| c.is_ascii_digit() || c.is_whitespace() || "().-".contains(c);
    let digits = |text: &str| -> String { text.chars().filter(char::is_ascii_digit).collect() };
    let requested = requested.trim();
    let Some(shown) = shown.trim().strip_prefix('+') else {
        return false;
    };
    let (number, all) = (digits(requested), digits(shown));
    number.len() >= MIN_PHONE_DIGITS
        && !requested.starts_with('-')
        && requested.chars().all(national)
        && shown.chars().all(national)
        && all.strip_suffix(number.as_str()).is_some_and(|code| {
            matches!(code.len(), 1..=3) && !code.starts_with('0') && !number.starts_with(code)
        })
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
    use super::{emptied, reformatted};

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
            ("Stra\u{df}e", "STRASSE"),
            ("sw1a1aa", "SW1A 1AA"),
            ("DE89370400440532013000", "DE89 3704 0044 0532 0130 00"),
        ] {
            assert!(
                reformatted(requested, shown, false),
                "{requested:?} {shown:?}"
            );
        }
    }

    #[test]
    fn a_changed_value_is_not() {
        for (requested, shown) in [
            // Another spelling.
            ("Stra\u{df}e", "Strasse"),
            ("Strasse", "Stra\u{df}e"),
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
            assert!(
                !reformatted(requested, shown, false),
                "{requested:?} {shown:?}"
            );
        }
    }

    #[test]
    fn a_sign_put_next_to_an_amount_is_formatting() {
        for (requested, shown) in [
            ("5", "$5"),
            ("1500", "$1500"),
            ("1500", "$1,500"),
            ("2500", "$ 2,500"),
            ("1234567.89", "$1,234,567.89"),
            ("2500.5", "$2,500.50"),
            ("1500", "$1,500.00"),
            ("$1500", "$1,500"),
            ("1500", "1 500 \u{20ac}"),
            ("1500", "1\u{202f}500\u{a0}\u{20ac}"),
            ("1,5", "1,5 \u{20ac}"),
            ("-1500", "-$1,500"),
            ("-1500", "$-1,500"),
            ("45", "45 %"),
            ("0.5", "0.5%"),
        ] {
            assert!(
                reformatted(requested, shown, false),
                "{requested:?} {shown:?}"
            );
        }
        for (requested, shown) in [
            // Another amount.
            ("1500", "$150"),
            ("1500", "$15.00"),
            ("1500", "$1.500"),
            ("1500", "$15,00"),
            ("1500", "$15 00"),
            ("1500", "$15-00"),
            ("1.5", "\u{20ac}1.500"),
            ("1.5", "$15"),
            ("1.55", "$1.5"),
            ("0.5", "50%"),
            ("50", "0.5%"),
            ("50", "50\u{a2}"),
            ("0500", "$500"),
            ("0,500", "$500"),
            // A sign lost, added or moved.
            ("-1500", "$1,500"),
            ("-1500", "($1,500)"),
            ("1500", "-$1,500"),
            ("1500", "$-1,500"),
            ("1500", "($1,500)"),
            ("1500", "$1500-"),
            ("1500", "1500-$"),
            ("1500-", "$1500"),
            ("--5", "$-5"),
            // Another currency, or no amount.
            ("$1500", "\u{20ac}1,500"),
            ("$1500", "1500"),
            ("15%", "$15"),
            ("15%", "15"),
            ("5", "$5%"),
            ("abc", "$abc"),
            ("1500", "USD 1,500"),
        ] {
            assert!(
                !reformatted(requested, shown, false),
                "{requested:?} {shown:?}"
            );
        }
    }

    #[test]
    fn a_country_code_is_formatting_in_a_telephone_field_only() {
        for (requested, shown) in [
            ("5551234567", "+1 555 123 4567"),
            ("(555) 123-4567", "+1 (555) 123-4567"),
            ("5551234567", "+15551234567"),
            ("5551234", "+354 555 1234"),
            ("612345678", "+31 6 12345678"),
        ] {
            assert!(
                reformatted(requested, shown, true),
                "{requested:?} {shown:?}"
            );
            assert!(
                !reformatted(requested, shown, false),
                "{requested:?} {shown:?}"
            );
        }
        for (requested, shown) in [
            ("5551234567", "1 555 123 4567"),
            ("5551234567", "+1 555 123 456"),
            ("5551234567", "+1 555 123 456_"),
            ("5551234567", "+1 555 123 45678"),
            ("5551234567", "+1234 555 123 4567"),
            ("5551234567", "+0 555 123 4567"),
            ("555123", "+1 555123"),
            // The code twice.
            ("15551234567", "+1 1555 123 4567"),
            ("+15551234567", "+1 1555 123 4567"),
            ("+15551234567", "1 555 123 4567"),
            ("-5551234567", "+1 555 123 4567"),
            ("5551234567", "+1 555 123 4567 x2"),
        ] {
            assert!(
                !reformatted(requested, shown, true),
                "{requested:?} {shown:?}"
            );
        }
    }

    #[test]
    fn an_empty_template_is_empty() {
        for (shown, placeholder) in [
            ("(___) ___-____", ""),
            ("__/__/____", "date"),
            ("$ ", ""),
            ("%", ""),
            ("MM/DD/YYYY", "MM/DD/YYYY"),
        ] {
            assert!(emptied(shown, Some(placeholder)), "{shown:?}");
        }
        for shown in [
            "(7__) ___-____",
            "+1 (___) ___-____",
            "0",
            "$0",
            "-",
            "-$",
            "-__",
            "MM/DD/YYYY",
            "!",
            " ",
        ] {
            assert!(!emptied(shown, Some("")), "{shown:?}");
        }
    }
}

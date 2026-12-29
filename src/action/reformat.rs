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
/// letter case, also where capitals are spelled otherwise ("ß" and "SS") or are
/// Turkish; full-width letters and the digits of another script; other
/// separators between the digits of a number, date, phone or card; spaces put
/// into a code such as a postcode or an IBAN; a currency or percent sign put
/// next to an amount; an amount in another country's notation; and, in a
/// `telephone` field, a country code put before the number. Every letter, digit,
/// sign and decimal point must be there, in order.
pub(super) fn reformatted(requested: &str, shown: &str, telephone: bool) -> bool {
    let (requested, shown) = (&folded(requested), &folded(shown));
    requested.to_lowercase() == shown.to_lowercase()
        || requested.to_uppercase() == *shown
        || turkish_capitals(requested, shown)
        || same_digits(requested, shown)
        || spaced_code(requested, shown)
        || same_amount(requested, shown)
        || same_local_amount(requested, shown)
        || (telephone && with_country_code(requested, shown))
}

/// `text` with full-width characters and the digits of other scripts as ASCII,
/// and without the invisible marks that order right-to-left text.
fn folded(text: &str) -> String {
    /// The zeros of the Arabic, Persian and Devanagari digits.
    const ZEROS: [u32; 3] = [0x660, 0x6f0, 0x966];
    /// From a full-width character to its ASCII one.
    const WIDTH: u32 = 0xfee0;
    let fold = |c: char| match c {
        '\u{61c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' => {
            None
        }
        '\u{3000}' => Some(' '),
        '\u{ff01}'..='\u{ff5e}' => char::from_u32(u32::from(c) - WIDTH),
        _ => {
            let digit = ZEROS
                .iter()
                .find_map(|zero| u32::from(c).checked_sub(*zero).filter(|digit| *digit < 10));
            digit.map_or(Some(c), |digit| char::from_digit(digit, 10))
        }
    };
    text.chars().filter_map(fold).collect()
}

/// Turkish capitals: "i" with its dot, "ı" without. They would change an address
/// or a name to sign in with, so not in one with "@".
fn turkish_capitals(requested: &str, shown: &str) -> bool {
    let dotted = requested.replace('i', "\u{130}").replace('\u{131}', "I");
    !requested.contains('@') && dotted.to_uppercase() == shown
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
    let (requested, wanted_sign) = without_currency(requested);
    let (shown, sign) = without_currency(shown);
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

/// An amount in another notation: `1234,56` as `1.234,56 €` or `1 234,56`.
///
/// Both must be amounts that every country reads the same way
/// ([`LocalAmount::read`]) and have the same sign, whole digits and decimals.
/// Zeros at the end of the decimals may come or go where a currency or percent
/// sign, groups or a decimal comma show that it is an amount: "1.5" and "1.50"
/// may be versions. Groups that the caller wrote stay, unless there are decimals
/// too: "1.200.300" may be no number, and "10 200,5" two.
fn same_local_amount(requested: &str, shown: &str) -> bool {
    let is_address = |text: &str| text.trim().parse::<Ipv4Addr>().is_ok();
    if is_address(requested) || is_address(shown) {
        return false;
    }
    let (requested, wanted_currency) = without_currency(requested);
    let (shown, currency) = without_currency(shown);
    if wanted_currency.is_some() && wanted_currency != currency {
        return false;
    }
    let (Some(wanted), Some(amount)) = (LocalAmount::read(&requested), LocalAmount::read(&shown))
    else {
        return false;
    };
    let ungrouped = amount.group.is_none()
        && wanted
            .group
            .is_some_and(|mark| wanted.point.is_none() || mark.is_whitespace());
    let clearly = currency.is_some()
        || amount.group.is_some()
        || [wanted.point, amount.point].contains(&Some(','));
    let digits = |decimals: &str| decimals.trim_end_matches('0').to_owned();
    !ungrouped
        && wanted.negative == amount.negative
        && wanted.whole == amount.whole
        && (wanted.decimals == amount.decimals
            || (clearly && digits(&wanted.decimals) == digits(&amount.decimals)))
}

/// Currencies that are written in letters, as pages show them.
const LETTER_CURRENCIES: [&str; 8] = [
    "R$", "CHF", "kr.", "kr", "z\u{142}", "K\u{10d}", "Ft", "lei",
];

/// As [`without_sign`], but also for [`LETTER_CURRENCIES`] and a minus sign that
/// is no hyphen.
fn without_currency(text: &str) -> (String, Option<String>) {
    let text = text.trim().replace('\u{2212}', "-");
    let (minus, rest) = match text.strip_prefix('-') {
        Some(rest) => ("-", rest.trim_start()),
        None => ("", text.as_str()),
    };
    for currency in LETTER_CURRENCIES {
        let number = rest
            .strip_prefix(currency)
            .or_else(|| rest.strip_suffix(currency));
        if let Some(number) = number {
            return (
                format!("{minus}{}", number.trim()),
                Some(currency.trim_end_matches('.').into()),
            );
        }
    }
    let (number, sign) = without_sign(&text);
    (number, sign.map(String::from))
}

/// An amount as every country reads it.
struct LocalAmount {
    negative: bool,
    whole: String,
    decimals: String,
    /// The mark before the decimals.
    point: Option<char>,
    /// The mark between groups of three digits.
    group: Option<char>,
}

impl LocalAmount {
    /// `None` for what is no amount, and for one that countries read differently.
    ///
    /// - A space or apostrophe only groups.
    /// - One point or comma alone starts decimals if one or two digits follow
    ///   (`1,5`), or three where no group can end before it (`1234,567`,
    ///   `0,125`). `1.500` and `1,234` are 1500 or 1.5 and are refused.
    /// - Of several marks, a last one unlike the others starts the decimals
    ///   (`1.234,56`); the others, all alike, group.
    /// - Groups have three digits, the first one to three and no zero in front.
    fn read(text: &str) -> Option<Self> {
        let (negative, text) = match text.strip_prefix('-') {
            Some(rest) => (true, rest),
            None => (false, text),
        };
        let is_mark = |c: char| matches!(c, '.' | ',' | '\'' | '\u{2019}') || c.is_whitespace();
        let mut marks: Vec<char> = text.chars().filter(|c| is_mark(*c)).collect();
        let mut parts: Vec<&str> = text.split(is_mark).collect();
        if parts
            .iter()
            .any(|part| part.is_empty() || !part.chars().all(|c| c.is_ascii_digit()))
        {
            return None;
        }
        let first = *parts.first()?;
        let decimal = match marks.as_slice() {
            [only @ ('.' | ',')] => match parts.last()?.len() {
                1 | 2 => Some(*only),
                3 if first.len() > 3 || first.starts_with('0') => Some(*only),
                _ => return None,
            },
            [groups @ .., last @ ('.' | ',')] if !groups.contains(last) => Some(*last),
            _ => None,
        };
        let decimals = if decimal.is_some() {
            marks.pop();
            parts.pop()?
        } else {
            ""
        };
        let group = marks.first().copied();
        let grouped = matches!(first.len(), 1..=3)
            && !first.starts_with('0')
            && marks.iter().all(|mark| Some(*mark) == group)
            && parts.iter().skip(1).all(|part| part.len() == 3);
        (group.is_none() || grouped).then(|| Self {
            negative,
            whole: parts.concat(),
            decimals: decimals.to_owned(),
            point: decimal,
            group,
        })
    }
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
    use super::{emptied, reformatted, LocalAmount};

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

    #[test]
    fn an_amount_in_another_notation_is_the_same_amount() {
        for (requested, shown) in [
            // German, French, Swiss, Swedish, Danish, Polish, Brazilian.
            ("1234,56", "1.234,56"),
            ("1.234,56", "1234,56"),
            ("1234567,8", "1.234.567,8"),
            ("1234,56", "1.234,56 \u{20ac}"),
            ("1234,56", "\u{20ac} 1.234,56"),
            ("1234,56", "1 234,56 \u{20ac}"),
            ("1234,56", "1\u{202f}234,56\u{a0}\u{20ac}"),
            ("1234.56", "1\u{2019}234.56"),
            ("1234.56", "CHF 1'234.56"),
            ("1500", "1\u{2019}500"),
            ("1234,56", "1 234,56 kr"),
            ("1234,56", "1.234,56 kr."),
            ("1234,56", "kr. 1.234,56"),
            ("1500", "1 500 kr"),
            ("1.500", "1.500 kr"),
            ("1234,56", "1 234,56 z\u{142}"),
            ("1234,56", "1 234,56 K\u{10d}"),
            ("1234,56", "R$ 1.234,56"),
            ("R$ 1234,56", "R$ 1.234,56"),
            ("1234,56", "\u{20ba}1.234,56"),
            ("1234,56", "1 234,56 \u{20bd}"),
            // From one country's to another's.
            ("1234,56", "1234.56"),
            ("1,234.56", "1.234,56"),
            ("1.234,56", "1,234.56"),
            ("1,5", "1.5"),
            ("0,5", "0.5"),
            ("0,5", "0,50 \u{20ac}"),
            ("0,125", "0.125"),
            ("1234,567", "1.234,567"),
            // Zeros at the end.
            ("0,5", "0,50"),
            ("0,50", "0,5"),
            ("1500", "1.500,00"),
            ("1500", "1.500,00 \u{20ac}"),
            ("1500", "1500,00"),
            ("1500", "1,500.00"),
            ("1500,5", "1.500,50 \u{20ac}"),
            ("1500,5", "1.500,50"),
            ("0", "0,00"),
            // Without decimals, where a second point leaves one reading.
            ("1500000", "1.500.000 \u{20ac}"),
            ("1.500.000", "1,500,000"),
            // Signs.
            ("-1234,56", "-1.234,56"),
            ("-1234,56", "\u{2212}1 234,56 kr"),
            ("-1234,56", "-1.234,56 \u{20ac}"),
            ("-1234,56", "\u{20ac} -1.234,56"),
            ("12,5", "12,5 %"),
            ("12,5", "12,50 %"),
            ("12,5%", "12,50\u{a0}%"),
        ] {
            assert!(
                reformatted(requested, shown, false),
                "{requested:?} {shown:?}"
            );
        }
    }

    #[test]
    fn an_amount_that_reads_two_ways_or_differs_is_not() {
        for (requested, shown) in [
            // 1500 in one country, 1.5 in another.
            ("1500", "1.500"),
            ("1500", "1.500 \u{20ac}"),
            ("1500", "R$ 1.500"),
            ("1500", "1.500 kr."),
            ("1.5", "1.500 kr"),
            ("1.500", "1500"),
            ("1.500", "1500,00"),
            ("1.500", "1.500,00"),
            ("1.500", "1,5"),
            ("1,5", "1.500"),
            ("1,5", "1,500"),
            ("1,500", "1.500"),
            ("1,500", "1,5"),
            ("1,500", "1500,00"),
            ("1,234", "1.234"),
            ("1.234", "1234,00"),
            ("1,234", "1,234.00"),
            ("1234,56", "123.456"),
            ("123456", "123.456"),
            ("12,345", "12.345"),
            // Read by a page of another country.
            ("1234,56", "123456"),
            ("1234,56", "123,456"),
            ("1234,56", "123,456.00"),
            ("1234,56", "$123,456.00"),
            ("1234.56", "123.456"),
            ("1234.56", "123.456,00"),
            ("1234.56", "123.456,00 \u{20ac}"),
            ("1234,5", "12,345"),
            ("12345,67", "1,234,567"),
            ("1234567.8", "12.345.678"),
            ("1,5", "15"),
            ("1,5", "15,00"),
            ("0,5", "5"),
            ("0,5", "0,05"),
            ("0,5", "05"),
            ("0,5", ",5"),
            ("0,125", "125"),
            ("0,125", "12,5 %"),
            ("12,5 %", "0,125"),
            ("50", "0,5 %"),
            // Digits that a field shifts, cuts, rounds or adds.
            ("1500", "15,00"),
            ("1500", "15,00 \u{20ac}"),
            ("1500", "150.000,00"),
            ("1234,56", "12.345,6"),
            ("1234,56", "1.234,5"),
            ("1234,56", "1.234,57"),
            ("1234,56", "1.234"),
            ("1234,56", "1.234,560,00"),
            ("1234,567", "1.234,56"),
            ("1234,06", "1.234,6"),
            ("0012,5", "12,5"),
            // No groups of three.
            ("1234,56", "1,234,56"),
            ("1234,56", "12.34,56"),
            ("1234,56", "1.2.3.4,56"),
            ("123456,7", "1.234.56,7"),
            ("1234567,5", "1.234 567,5"),
            ("0123,5", "0.123,5"),
            // Half typed.
            ("1234", "1.234,"),
            ("1234,", "1234"),
            ("1234,56", "1.234,56,"),
            ("1234,5", "1.234,5_"),
            ("1234", "1.234,-"),
            ("1234", "1.234,\u{2013} \u{20ac}"),
            // Signs.
            ("-1234,56", "1.234,56"),
            ("1234,56", "-1.234,56"),
            ("1234,56", "\u{2212}1.234,56"),
            ("-1234,56", "(1.234,56)"),
            ("-1234,56", "1.234,56-"),
            ("-1234,56", "--1.234,56"),
            ("-0,5", "0,5"),
            // Another currency or unit, or one lost.
            ("1234,56 \u{20ac}", "$1.234,56"),
            ("1234,56 \u{20ac}", "1.234,56"),
            ("1234,56 \u{20ac}", "1.234,56 kr"),
            ("R$ 1234,56", "$ 1.234,56"),
            ("1234,56 kr", "1.234,56 \u{20ac}"),
            ("12,5 %", "12,50 \u{20ac}"),
            ("1234,56", "1.234,56 USD"),
            ("1234,56", "1.234,56 km"),
            ("1234,56", "\u{20ac} 1.234,56 kr"),
            // No amount, or two.
            ("1.200.300", "1200300"),
            ("10 200,5", "10200,5"),
            ("1.5", "1.50"),
            ("1.10", "1.1"),
            ("10.0.0.1", "10,0,0,1"),
            ("100.200.100.200", "100 200 100 200"),
            ("1,5;2,5", "1.5;2.5"),
            ("14.30", "14:30"),
        ] {
            assert!(
                !reformatted(requested, shown, false),
                "{requested:?} {shown:?}"
            );
        }
    }

    #[test]
    fn the_same_characters_in_another_form_are_the_same_value() {
        for (requested, shown) in [
            ("\u{ff11}\u{ff12}\u{ff13}\u{ff14}", "1234"),
            ("1234", "\u{ff11}\u{ff12}\u{ff13}\u{ff14}"),
            ("\u{ff21}\u{ff22}\u{3000}\u{ff11}", "AB 1"),
            (
                "\u{5c71}\u{7530}\u{3000}\u{592a}\u{90ce}",
                "\u{5c71}\u{7530} \u{592a}\u{90ce}",
            ),
            ("\u{660}\u{665}\u{660}\u{661}\u{662}\u{663}", "050123"),
            ("\u{6f1}\u{6f5}", "15"),
            ("\u{967}\u{96b}", "15"),
            ("\u{ff11}\u{ff15}\u{ff10}\u{ff10}", "1,500"),
            (
                "\u{200f}\u{5e9}\u{5dc}\u{5d5}\u{5dd}",
                "\u{5e9}\u{5dc}\u{5d5}\u{5dd}",
            ),
            (
                "istanbul \u{131}\u{15f}\u{131}k",
                "\u{130}STANBUL I\u{15e}IK",
            ),
        ] {
            assert!(
                reformatted(requested, shown, false),
                "{requested:?} {shown:?}"
            );
        }
        for (requested, shown) in [
            ("\u{ff11}\u{ff12}", "123"),
            ("\u{ff11}\u{ff15}\u{ff10}\u{ff10}", "1.500"),
            ("\u{ff11}\u{ff0c}\u{ff15}", "15"),
            ("\u{661}\u{662}", "21"),
            // The Arabic decimal and thousands marks look alike to a page.
            ("\u{661}\u{66b}\u{665}", "15"),
            ("\u{661}\u{66c}\u{665}\u{660}\u{660}", "1.500"),
            // Other letters, or an address that no longer works.
            ("istanbul", "\u{130}stanbul"),
            ("ISTANBUL", "\u{130}STANBUL"),
            ("info@firma", "\u{130}NFO@F\u{130}RMA"),
            ("\u{131}\u{15f}\u{131}k", "\u{130}\u{15e}\u{130}K"),
        ] {
            assert!(
                !reformatted(requested, shown, false),
                "{requested:?} {shown:?}"
            );
        }
    }

    /// `text` in a country that writes `group` between thousands and `point`
    /// before decimals: whole digits and decimals.
    fn read_in(text: &str, group: char, point: char) -> Option<(String, String)> {
        let number = |text: &str| !text.is_empty() && text.chars().all(|c| c.is_ascii_digit());
        let (whole, decimals) = match text.split_once(point) {
            Some((whole, decimals)) if number(decimals) => (whole, decimals),
            Some(_) => return None,
            None => (text, ""),
        };
        let groups: Vec<&str> = whole.split(group).collect();
        let thousands = groups[0].len() <= 3
            && !groups[0].starts_with('0')
            && groups[1..].iter().all(|group| group.len() == 3);
        (groups.iter().all(|group| number(group)) && (groups.len() == 1 || thousands))
            .then(|| (groups.concat(), decimals.to_owned()))
    }

    // Every string of up to six of these pieces, against every notation.
    #[test]
    fn an_amount_is_read_only_if_every_notation_that_can_agrees() {
        let pieces = ["0", "1", "11", "111", "1111", ".", ",", " ", "'"];
        let mut texts = vec![String::new()];
        let (mut read, mut refused) = (0, 0);
        for _ in 0..6 {
            let longer = |text: &String| pieces.map(|piece| format!("{text}{piece}"));
            texts = texts.iter().flat_map(longer).collect();
            // The same text in other pieces.
            texts.sort();
            texts.dedup();
            for text in &texts {
                let mut readings = Vec::new();
                for (group, point) in [
                    ('.', ','),
                    (',', '.'),
                    (' ', ','),
                    (' ', '.'),
                    ('\'', '.'),
                    ('\'', ','),
                ] {
                    readings.extend(read_in(text, group, point));
                }
                readings.dedup();
                if let Some(amount) = LocalAmount::read(text) {
                    let amount = (amount.whole, amount.decimals);
                    assert!(
                        readings.iter().all(|reading| *reading == amount),
                        "{text:?}"
                    );
                    assert!(!readings.is_empty(), "{text:?}");
                    read += 1;
                } else if !readings.is_empty() {
                    refused += 1;
                }
            }
        }
        assert!(read > 1000 && refused > 100, "{read} {refused}");
    }
}

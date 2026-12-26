//! Decimal literals for both source languages. Each binary32 rounding
//! boundary is an integer multiple of 2^-150. In decimal it therefore ends
//! by the 150th fractional digit. Keeping 153 places plus one sticky bit
//! suffices even for a token that nearly fills the entire source budget.

/// Nine decimal digits fit in a word and leave room to double in u32.
const BASE: u32 = 1_000_000_000;
/// Index of the units word. Five integer words hold all 39-digit candidates.
const UNITS: usize = 4;
/// Fixed point, big-endian. The remaining seventeen words hold the fraction.
type Digits = [u32; UNITS + 1 + 17];

/// Remove an optional leading sign. An empty suffix still needs a digit check.
fn sign(bytes: &[u8]) -> (bool, &[u8]) {
    match bytes {
        [b'-', rest @ ..] => (true, rest),
        [b'+', rest @ ..] => (false, rest),
        _ => (false, bytes),
    }
}

/// Match the Rust parser's exponent saturation for very long compensating
/// mantissas. All trailing characters must still be decimal digits.
fn exponent(bytes: &[u8]) -> Option<i64> {
    let (negative, digits) = sign(bytes);
    if digits.is_empty() {
        return None;
    }
    let mut n = 0;
    for &d in digits {
        if !d.is_ascii_digit() {
            return None;
        }
        if n < 65536 {
            n = n * 10 + i64::from(d - b'0');
        }
    }
    Some(if negative { -n } else { n })
}

/// Parse one bounded shader token. Preserve signed zero and overflow to
/// infinity so the checker can diagnose nonfinite values separately.
pub(super) fn decimal(value: &str) -> Option<f32> {
    let (negative, bytes) = sign(value.as_bytes());
    let mut point = None;
    let mut digits = 0i64;
    let mut power = 0;
    let mut mantissa = bytes;
    for (i, &c) in bytes.iter().enumerate() {
        match c {
            b'0'..=b'9' => digits += 1,
            b'.' if point.is_none() => point = Some(digits),
            b'e' | b'E' => {
                mantissa = &bytes[..i];
                power = exponent(&bytes[i + 1..])?;
                break;
            }
            _ => return None,
        }
    }
    if digits == 0 {
        return None;
    }
    let sign_bit = u32::from(negative) << 31;
    let mut words = Digits::default();
    let mut sticky = false;
    // Count decimal places from the left edge of the fixed-point window.
    let mut place = 45 - point.unwrap_or(digits) - power;
    for &c in mantissa {
        if c == b'.' {
            continue;
        }
        let digit = u32::from(c - b'0');
        if digit != 0 {
            if place < 6 {
                return Some(f32::from_bits(sign_bit | f32::INFINITY.to_bits()));
            }
            if place >= (words.len() * 9) as i64 {
                sticky = true;
            } else {
                words[place as usize / 9] += digit * 10u32.pow(8 - place as u32 % 9);
            }
        }
        place += 1;
    }
    Some(f32::from_bits(sign_bit | rounded(words, sticky)))
}

/// Scale the integer part into [2^23, 2^24), or stop at the smallest
/// subnormal unit. No original midpoint lies inside a discarded interval.
/// Divisions discard only low decimal digits and preserve a nonzero tail.
fn rounded(mut words: Digits, mut sticky: bool) -> u32 {
    let mut shift = 0i32;
    while words[..UNITS].iter().any(|&w| w != 0) || words[UNITS] >= 1 << 24 {
        let mut carry = 0;
        for w in &mut words {
            let n = *w + carry * BASE;
            *w = n / 2;
            carry = n % 2;
        }
        sticky |= carry != 0;
        shift += 1;
    }
    while words[UNITS] < 1 << 23 && shift > -149 {
        // The top word plus its fractional carry stays below 2^24.
        let bits = (words[UNITS].leading_zeros() - 8).min((149 + shift) as u32);
        let mut carry = 0;
        for w in words[UNITS..].iter_mut().rev() {
            let n = (u64::from(*w) << bits) + carry;
            *w = (n % u64::from(BASE)) as u32;
            carry = n / u64::from(BASE);
        }
        shift -= bits as i32;
    }
    let significand = words[UNITS];
    let half = words[UNITS + 1];
    let tail = sticky || words[UNITS + 2..].iter().any(|&w| w != 0);
    let round_up = half > BASE / 2 || (half == BASE / 2 && (tail || significand & 1 != 0));
    // The implicit leading bit supplies one exponent unit for normals.
    // Carry out of the significand naturally advances to the next binade.
    let bits = (((149 + shift) as u32) << 23) + significand + u32::from(round_up);
    bits.min(f32::INFINITY.to_bits())
}

/// Preserve Rust's accepted decimal syntax and bit-exact rounding, including
/// signed zero, halfway cases, long mantissas and extreme exponents.
#[test]
fn compact_decimal_matches_source_literal_contract() {
    fn check(s: &str) {
        let expected = s.parse::<f32>().ok().map(f32::to_bits);
        let actual = decimal(s).map(f32::to_bits);
        assert_eq!(actual, expected, "token prefix {:?}", s.get(..80).unwrap_or(s));
    }
    fn forms(s: &mut String, remaining: usize) {
        if s.contains(['.', 'E', 'e']) {
            check(s);
        }
        if remaining == 0 {
            return;
        }
        for c in ['+', '-', '.', '0', '1', '9', 'e', 'E', '_', 'x'] {
            s.push(c);
            forms(s, remaining - 1);
            s.pop();
        }
    }
    forms(&mut String::new(), 5);
    for token in [
        "-0.0",
        "+.12e-5",
        "1.000000059604644775390625",
        "1.000000059604644775390626",
        "1.000000178813934326171875",
        "1.1754943508222875e-38",
        "3.40282356779733661637539395458142568448e38",
        "7.00649232162408535461864791644958065640130970938257885878534141944895541342930300743319094181060791015625e-46",
        "1.0e-999999999999999999",
        "-1.e999999999999999999",
        "1.0f",
        "1.0é",
    ] {
        check(token);
    }
    for n in [100, 65535, 65536, 655_350, 655_360, 999_980] {
        check(&format!("1.000000059604644775390625{}1", "0".repeat(n)));
        check(&format!("0.{}1e{n}", "0".repeat(n)));
        check(&format!("1{}e-{n}", "0".repeat(n)));
        check(&format!("1{}E-000{n}x", "0".repeat(n)));
    }
    // Every exponent, both signs, and several mantissas per binade.
    for e in 0..255 {
        for m in [0, 1, 2, 0x212345, 0x400000, 0x7ffffe, 0x7fffff] {
            for sign in [0, 1u32 << 31] {
                let value = f32::from_bits(sign | (e << 23) | m);
                check(&format!("{value:e}"));
                check(&format!("{value:.20}"));
            }
        }
    }
}

/// A binary64 value represents every midpoint between adjacent binary32
/// values exactly. Check ties and both sides, including a tail far beyond
/// the stored digits and overflow from the final finite significand.
#[test]
fn decimal_rounds_both_sides_of_each_exponent_boundary() {
    for exponent in 0..255 {
        for fraction in [0, 1, 0x345679, 0x7ffffe, 0x7fffff] {
            let lo = (exponent << 23) | fraction;
            let hi = lo + 1;
            let next = if hi == f32::INFINITY.to_bits() {
                2f64.powi(128)
            } else {
                f64::from(f32::from_bits(hi))
            };
            let midpoint = (f64::from(f32::from_bits(lo)) + next) * 0.5;
            let exact = format!("{midpoint:.150}");
            let above = format!("{exact}0000001");
            // Subtract one unit in the last decimal place, borrowing across
            // the decimal separator where necessary.
            let mut below = exact.clone().into_bytes();
            for d in below.iter_mut().rev() {
                match *d {
                    b'.' => continue,
                    b'0' => *d = b'9',
                    _ => {
                        *d -= 1;
                        break;
                    }
                }
            }
            let below = String::from_utf8(below).unwrap();
            for (input, expected) in [(below, lo), (exact, lo + (lo & 1)), (above, hi)] {
                assert_eq!(decimal(&input).map(f32::to_bits), Some(expected), "{input}");
                assert_eq!(decimal(&format!("-{input}")).map(f32::to_bits), Some(expected | 1 << 31));
            }
        }
    }
}

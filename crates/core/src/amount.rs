//! Fee amounts as people type them: TARI with up to six decimals.

use tari_template_lib_types::Amount;

pub const MICRO_PER_TARI: u128 = 1_000_000;

/// Parses `10`, `0.5` or `2.125` TARI into microtari.
pub fn parse_tari(s: &str) -> Result<Amount, String> {
    let s = s.trim();
    let (whole, frac) = match s.split_once('.') {
        Some((whole, frac)) => {
            if frac.is_empty() {
                return Err(format!("`{s}` is not an amount of TARI with at most six decimals"));
            }
            (whole, frac)
        },
        None => (s, ""),
    };
    if whole.is_empty() && frac.is_empty() {
        return Err("enter an amount".to_string());
    }
    if frac.len() > 6 || !whole.chars().chain(frac.chars()).all(|c| c.is_ascii_digit()) {
        return Err(format!("`{s}` is not an amount of TARI with at most six decimals"));
    }
    let whole: u128 = if whole.is_empty() {
        0
    } else {
        whole.parse().map_err(|_| format!("`{s}` is too large"))?
    };
    let frac: u128 = format!("{frac:0<6}").parse().expect("six ASCII digits");
    let micro = whole
        .checked_mul(MICRO_PER_TARI)
        .and_then(|w| w.checked_add(frac))
        .and_then(|m| u64::try_from(m).ok())
        .ok_or_else(|| format!("`{s}` is too large"))?;
    if micro == 0 {
        return Err("fee amount must be greater than zero".to_string());
    }
    Ok(Amount::from_u64(micro))
}

/// Renders microtari as TARI, trimming trailing zeros: `10_500_000` → `10.5`.
pub fn format_tari(amount: Amount) -> String {
    let micro = amount.to_u128();
    let whole = micro / MICRO_PER_TARI;
    let frac = micro % MICRO_PER_TARI;
    if frac == 0 {
        return whole.to_string();
    }
    format!("{whole}.{}", format!("{frac:06}").trim_end_matches('0'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_whole_and_fractional_tari() {
        assert_eq!(parse_tari("10").unwrap(), Amount::new(10_000_000));
        assert_eq!(parse_tari("0.5").unwrap(), Amount::new(500_000));
        assert_eq!(parse_tari(".000001").unwrap(), Amount::new(1));
        assert_eq!(parse_tari("18446744073709.551615").unwrap(), Amount::from_u64(u64::MAX));
        assert!(parse_tari("0").is_err());
        assert!(parse_tari("0.000000").is_err());
        assert!(parse_tari("10.").is_err());
        assert!(parse_tari("18446744073709.551616").is_err());
        assert!(parse_tari("1.0000001").is_err());
        assert!(parse_tari("-1").is_err());
        assert!(parse_tari("").is_err());
    }

    #[test]
    fn formats_microtari_as_tari() {
        assert_eq!(format_tari(Amount::new(10_000_000)), "10");
        assert_eq!(format_tari(Amount::new(10_500_000)), "10.5");
        assert_eq!(format_tari(Amount::new(1)), "0.000001");
    }
}

//! Headless and SDK CLI entry points.

#![forbid(unsafe_code)]

pub mod acp;
pub mod dump;
pub mod headless_app;
pub mod help;
pub mod launcher;
pub mod permission;
pub mod plugin;
pub mod sdk_app;
pub mod sidecar;
pub mod spill;
pub mod tui;
pub mod web;
pub mod wiring;

/// Whether a token is a negative number commander accepts as an argument.
///
/// Commander treats `-1`, `-0.5`, and `-1e-3` as operands instead of unknown
/// options when no digit is registered as a short flag, which no `dsh` command
/// does.
#[must_use]
pub fn is_negative_number(argument: &str) -> bool {
    let Some(rest) = argument.strip_prefix('-') else {
        return false;
    };
    let (mantissa, exponent) = match rest.find(['e', 'E']) {
        Some(index) => (&rest[..index], Some(&rest[index + 1..])),
        None => (rest, None),
    };
    let digits = |value: &str| !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit());
    let valid_mantissa = match mantissa.split_once('.') {
        Some((integer, fraction)) => (integer.is_empty() || digits(integer)) && digits(fraction),
        None => digits(mantissa),
    };
    if !valid_mantissa {
        return false;
    }
    match exponent {
        Some(exponent) => {
            let exponent = exponent
                .strip_prefix('+')
                .or_else(|| exponent.strip_prefix('-'))
                .unwrap_or(exponent);
            digits(exponent)
        }
        None => true,
    }
}

#[cfg(test)]
mod tests {
    use super::is_negative_number;

    #[test]
    fn negative_numbers_are_arguments_not_options() {
        for value in ["-1", "-42", "-0.5", "-.5", "-1e3", "-1E-3", "-1.5e+2"] {
            assert!(is_negative_number(value), "{value}");
        }
        for value in ["-", "--1", "-1.", "-.1.2", "-e3", "-1e", "-abc", "1", "1e3"] {
            assert!(!is_negative_number(value), "{value}");
        }
    }
}

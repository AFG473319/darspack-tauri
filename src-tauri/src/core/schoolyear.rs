//! Jalali school-year helpers (سال تحصیلی).
//!
//! Port of `core/schoolyear.py`: the Iranian school year starts on
//! 1 Mehr (مهر, Jalali month 7) and is named after the two calendar
//! years it spans, e.g. «1405-1406» (stored with Latin digits).
//!
//! Leap years use the arithmetic 33-year cycle (residues below), which
//! is exact for the current era — anchors 1399 and 1403 leap, 1404 and
//! 1405 not, are pinned by tests.

pub const MONTH_MEHR: u32 = 7;

/// The school-year label («1405-1406») a Jalali date belongs to.
pub fn school_year_label(jalali_year: i32, jalali_month: u32) -> String {
    if jalali_month >= MONTH_MEHR {
        format!("{}-{}", jalali_year, jalali_year + 1)
    } else {
        format!("{}-{}", jalali_year - 1, jalali_year)
    }
}

/// Leap years in the 33-year arithmetic cycle (residue of year mod 33).
const LEAP_RESIDUES: [i32; 8] = [1, 5, 9, 13, 17, 22, 26, 30];

pub fn is_leap_jalali(year: i32) -> bool {
    let r = ((year % 33) + 33) % 33;
    LEAP_RESIDUES.contains(&r)
}

/// Length of a Jalali month: 31 for months 1–6, 30 for 7–11,
/// Esfand (12) is 30 in leap years, 29 otherwise.
pub fn month_length(jalali_year: i32, jalali_month: u32) -> u32 {
    match jalali_month {
        1..=6 => 31,
        7..=11 => 30,
        12 => {
            if is_leap_jalali(jalali_year) {
                30
            } else {
                29
            }
        }
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mehr_boundary() {
        // 1 Mehr starts the new school year.
        assert_eq!(school_year_label(1405, 7), "1405-1406");
        assert_eq!(school_year_label(1405, 12), "1405-1406");
        // Before Mehr belongs to the previous school year.
        assert_eq!(school_year_label(1405, 6), "1404-1405");
        assert_eq!(school_year_label(1405, 1), "1404-1405");
    }

    #[test]
    fn leap_anchors() {
        assert!(is_leap_jalali(1399));
        assert!(is_leap_jalali(1403));
        assert!(!is_leap_jalali(1404));
        assert!(!is_leap_jalali(1405));
    }

    #[test]
    fn month_lengths() {
        assert_eq!(month_length(1405, 1), 31);
        assert_eq!(month_length(1405, 6), 31);
        assert_eq!(month_length(1405, 7), 30);
        assert_eq!(month_length(1405, 11), 30);
        assert_eq!(month_length(1403, 12), 30); // leap Esfand
        assert_eq!(month_length(1404, 12), 29);
    }
}

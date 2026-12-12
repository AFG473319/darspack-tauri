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

/// Jalali-from-Gregorian conversion (arithmetic Persian calendar,
/// the breaks-table algorithm shared with Python's `jdatetime`).
/// Used to stamp the current school year at import time, exactly like
/// the Python app does.
const JALALI_BREAKS: [i64; 26] = [
    -61, 9, 38, 199, 422, 1550, 1766, 2020, 2037, 2070, 2105, 2246, 2353, 2404, 2431, 2480,
    2489, 2525, 2548, 2565, 2578, 2586, 2593, 2615, 2635, 2684,
];

fn jdiv(a: i64, b: i64) -> i64 {
    a / b
}

fn jmod(a: i64, b: i64) -> i64 {
    a % b
}

struct JalCal {
    leap: i64,
    gy: i64,
    march: i64,
}

fn jal_cal(jy: i64) -> JalCal {
    let bl = JALALI_BREAKS.len() as i64;
    let gy = jy + 621;
    let mut leap_j: i64 = -14;
    let mut jp = JALALI_BREAKS[0];
    let mut jump: i64 = 0;
    for i in 1..bl {
        let jn = JALALI_BREAKS[i as usize];
        jump = jn - jp;
        if jy < jn {
            break;
        }
        leap_j += jdiv(jump, 33) * 8 + jdiv(jmod(jump, 33), 4);
        jp = jn;
    }
    let mut n = jy - jp;
    leap_j += jdiv(n, 33) * 8 + jdiv(jmod(n, 33) + 3, 4);
    if jmod(jump, 33) == 4 && jump - n == 29 {
        leap_j += 1;
    }
    let leap_g = jdiv(gy, 4) - jdiv((jdiv(gy, 100) + 1) * 3, 4) - 150;
    let march = 20 + leap_j - leap_g;
    if jump - n < 6 {
        n = n - jump + jdiv(jump + 4, 33) * 33;
    }
    let mut leap = jmod(jmod(n + 1, 33) - 1, 4);
    if leap == -1 {
        leap = 4;
    }
    JalCal { leap, gy, march }
}

fn gregorian_day_number(gy: i64, gm: i64, gd: i64) -> i64 {
    let d = jdiv((gy + jdiv(gm - 8, 6) + 100100) * 1461, 4)
        + jdiv(153 * jmod(gm + 9, 12) + 2, 5)
        + gd
        - 34840408;
    d - jdiv(jdiv(gy + 100100 + jdiv(gm - 8, 6), 100) * 3, 4) + 752
}

/// (jalali_year, jalali_month, jalali_day) for a Gregorian date.
pub fn jalali_from_gregorian(gy: i32, gm: u32, gd: u32) -> (i32, u32, u32) {
    let jdn = gregorian_day_number(gy as i64, gm as i64, gd as i64);
    let mut jy = gy as i64 - 621;
    let r = jal_cal(jy);
    let jdn1f = gregorian_day_number(r.gy, 3, r.march);
    let mut jd = jdn - jdn1f;
    let (jm, jdd): (i64, i64);
    if jd >= 0 {
        if jd <= 185 {
            jm = 1 + jdiv(jd, 31);
            jdd = jmod(jd, 31) + 1;
            return (jy as i32, jm as u32, jdd as u32);
        }
        jd -= 186;
    } else {
        jy -= 1;
        jd += 179;
        if r.leap == 1 {
            jd += 1;
        }
    }
    jm = 7 + jdiv(jd, 30);
    jdd = jmod(jd, 30) + 1;
    (jy as i32, jm as u32, jdd as u32)
}

/// Today's school-year label («1405-1406») in the local timezone.
pub fn current_school_year() -> String {
    use chrono::Datelike;
    let today = chrono::Local::now().date_naive();
    let (jy, jm, _) = jalali_from_gregorian(today.year(), today.month(), today.day());
    school_year_label(jy, jm)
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

    #[test]
    fn gregorian_to_jalali_anchors() {
        // Nowruz anchors (known conversions).
        assert_eq!(jalali_from_gregorian(2024, 3, 20), (1403, 1, 1));
        assert_eq!(jalali_from_gregorian(2025, 3, 21), (1404, 1, 1));
        assert_eq!(jalali_from_gregorian(2026, 3, 21), (1405, 1, 1));
        assert_eq!(jalali_from_gregorian(2023, 3, 21), (1402, 1, 1));
        // Leap Esfand ends: 1403 leap (30), 1399 leap (30).
        assert_eq!(jalali_from_gregorian(2025, 3, 20), (1403, 12, 30));
        assert_eq!(jalali_from_gregorian(2021, 3, 20), (1399, 12, 30));
        // Mid-year: 23 Mehr 1405.
        assert_eq!(jalali_from_gregorian(2026, 10, 15), (1405, 7, 23));
        // School-year labels from converted dates.
        let (y, m, _) = jalali_from_gregorian(2026, 10, 15);
        assert_eq!(school_year_label(y, m), "1405-1406");
        let (y, m, _) = jalali_from_gregorian(2026, 6, 15);
        assert_eq!(school_year_label(y, m), "1404-1405");
    }
}

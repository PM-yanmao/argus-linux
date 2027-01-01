//! Linux zram mm_stat byte counters, including validation of optional fields.
pub(super) fn zram_totals(input: &str) -> Option<(u64, u64, u64)> {
    let line = input.strip_suffix('\n').unwrap_or(input);
    let line = line.strip_suffix('\r').unwrap_or(line);
    if line
        .bytes()
        .any(|b| !matches!(b, b'0'..=b'9' | b' ' | b'\t'))
    {
        return None;
    }
    let mut fields = line.split_ascii_whitespace().map(|v| v.parse::<u64>().ok());
    let values = (fields.next()??, fields.next()??, fields.next()??);
    fields.all(|v| v.is_some()).then_some(values)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn valid_mm_stat_inputs() {
        assert_eq!(
            zram_totals("  16777216  4194304  4456448  0  4456448  12  0  3  0\n"),
            Some((16_777_216, 4_194_304, 4_456_448))
        );
        assert_eq!(
            zram_totals("4096\t2048\t4096\r\n"),
            Some((4096, 2048, 4096))
        );
        assert_eq!(zram_totals("0 0 0"), Some((0, 0, 0)));

        let max_line = format!("{} {} {}", u64::MAX, u64::MAX, u64::MAX);
        assert_eq!(zram_totals(&max_line), Some((u64::MAX, u64::MAX, u64::MAX)));
    }

    #[test]
    fn truncated_and_multiline_inputs() {
        assert_eq!(zram_totals(""), None);
        assert_eq!(zram_totals("   \t \n"), None);
        assert_eq!(zram_totals("4096"), None);
        assert_eq!(zram_totals("4096 2048"), None);
        assert_eq!(zram_totals("4096 2048 4096\n4096 2048 4096\n"), None);
        assert_eq!(zram_totals("4096 2048 4096\n\n"), None);
    }

    #[test]
    fn corrupted_field_inputs() {
        assert_eq!(zram_totals("4096 abc 4096"), None);
        assert_eq!(zram_totals("+4096 2048 4096"), None);
        assert_eq!(zram_totals("-4096 2048 4096"), None);
        assert_eq!(zram_totals("4096 2048 4096 bad_tail"), None);
        assert_eq!(zram_totals("18446744073709551616 0 0"), None);
        assert_eq!(zram_totals("4096 2048 4096 18446744073709551616"), None);
        assert_eq!(zram_totals("4096 2048\0 4096"), None);
        assert_eq!(zram_totals("4096\u{00A0}2048 4096"), None);
    }
}

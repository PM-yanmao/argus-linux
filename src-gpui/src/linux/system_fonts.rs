//! Enumerate fontconfig faces once, including localized names and coverage.
use argus_view_logic::fonts::Family;

static LIST: std::sync::LazyLock<Option<String>> = std::sync::LazyLock::new(|| {
    let out = std::process::Command::new("fc-list")
        .args(["-f", "%{family}\t%{familylang}\t%{spacing}\t%{charset}\n"])
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
});

fn covers(charset: &str, sample: &str) -> bool {
    sample.chars().all(|c| {
        charset.split_ascii_whitespace().any(|range| {
            let (first, last) = range.split_once('-').unwrap_or((range, range));
            let parse = |s| u32::from_str_radix(s, 16).ok();
            matches!((parse(first),parse(last)),(Some(a),Some(b)) if (a..=b).contains(&(c as u32)))
        })
    })
}

pub(crate) fn installed_families(language: &str, sample: &str) -> Vec<Family> {
    let mut families = std::collections::BTreeMap::new();
    let lang = language.split('-').next().unwrap_or(language);
    for line in LIST.as_deref().unwrap_or_default().lines() {
        let mut fields = line.split('\t');
        let Some(names) = fields.next().filter(|s| !s.is_empty()) else {
            continue;
        };
        let langs = fields.next().unwrap_or_default();
        let localized = |l: &str| {
            names
                .split(',')
                .zip(langs.split(','))
                .find(|(_, tag)| tag.eq_ignore_ascii_case(l))
                .map(|(s, _)| s)
        };
        let name = localized("en").unwrap_or_else(|| names.split(',').next().unwrap());
        let shown = localized(language)
            .or_else(|| localized(lang))
            .unwrap_or(name);
        let mono = matches!(fields.next(), Some("90" | "100" | "110"));
        let charset = fields.next().unwrap_or_default();
        let family = families.entry(name).or_insert_with(|| Family {
            name: name.into(),
            shown: shown.into(),
            monospaced: false,
            covers: false,
        });
        family.monospaced |= mono;
        if !family.covers {
            family.covers = covers(charset, sample);
        }
    }
    families.into_values().collect()
}

pub(crate) fn shown_family(name: &str, language: &str) -> Option<String> {
    installed_families(language, "")
        .into_iter()
        .find(|f| f.name.eq_ignore_ascii_case(name))
        .map(|f| f.shown)
}

pub(crate) fn family_usable(name: &str) -> Option<bool> {
    Some(LIST.as_ref()?.lines().any(|line| {
        line.split('\t')
            .next()
            .unwrap_or_default()
            .split(',')
            .any(|n| n.eq_ignore_ascii_case(name))
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn font_ranges() {
        assert!(covers("20-7e 4e00", "A一"));
        assert!(!covers("20-7e 4e00", "二"));
    }
}

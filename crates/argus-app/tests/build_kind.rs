use argus_app::config::{BuildKind, build_kind};

#[test]
fn build_kind_classifies_linux_release_and_prerelease_versions() {
    for version in ["0.10.1", "0.10.1-linux.6", "0.10.1-linux.12"] {
        assert_eq!(build_kind(version, false), BuildKind::Stable, "{version}");
        assert_eq!(
            build_kind(version, true),
            BuildKind::Development,
            "{version}"
        );
    }

    for version in [
        "0.10.1+672.g1234567",
        "0.10.1-beta.2",
        "0.10.1-rc.1+673.g7654321",
        "0.10.1-linux.6+42.g1234567",
        "0.10.1-beta.1-linux.1",
        "0.10.1-linux.",
        "0.10.1-linux.rc1",
        "-linux.1",
    ] {
        assert_eq!(build_kind(version, false), BuildKind::Test, "{version}");
        assert_eq!(
            build_kind(version, true),
            BuildKind::Development,
            "{version}"
        );
    }
}

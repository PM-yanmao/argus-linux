//! Linux packaging helper mode.

pub fn run_mode() -> Option<i32> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("--argus-build-info") if args.len() == 1 => {
            println!(
                "{}",
                serde_json::json!({
                    "version": env!("CARGO_PKG_VERSION"),
                    "build": env!("ARGUS_VERSION"),
                    "buildKind": argus_app::config::build_kind(
                        env!("ARGUS_VERSION"),
                        cfg!(debug_assertions),
                    ),
                    "fileVersion": format!(
                        "{}.{}",
                        env!("CARGO_PKG_VERSION").split(['-', '+']).next().unwrap(),
                        env!("ARGUS_BUILD_NUMBER")
                    ),
                })
            );
            Some(0)
        }
        Some("--argus-build-info") => Some(87),
        _ => None,
    }
}

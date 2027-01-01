use std::{fs, path::PathBuf};
pub(super) struct Plasma;
impl super::PanelBackend for Plasma {
    fn install(&self) -> std::io::Result<()> {
        let home = std::env::var_os("XDG_DATA_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))
            .ok_or(std::io::ErrorKind::NotFound)?;
        let dir = home.join("plasma/plasmoids/dev.argus.monitor");
        let meta = include_str!("metadata.json");
        let code = include_str!("main.qml");
        let file = "contents/ui/main.qml";
        if !home.is_absolute() {
            return Err(std::io::ErrorKind::InvalidInput.into());
        }

        for (path, data) in [(dir.join(file), code), (dir.join("metadata.json"), meta)] {
            if fs::read_to_string(&path).ok().as_deref() == Some(data) {
                continue;
            }
            fs::create_dir_all(path.parent().unwrap())?;
            let tmp = path.with_extension(format!("new-{}", std::process::id()));
            use std::io::Write;
            fs::File::create_new(&tmp)?.write_all(data.as_bytes())?;
            fs::rename(tmp, path)?;
        }
        Ok(())
    }

    // Only the placement flags vary. Never interpolate labels or process data.
    async fn place(
        &self,
        conn: &zbus::Connection,
        panel: bool,
        desktop: bool,
    ) -> zbus::Result<(bool, bool)> {
        let proxy = zbus::Proxy::new(
            conn,
            "org.kde.plasmashell",
            "/PlasmaShell",
            "org.kde.PlasmaShell",
        )
        .await?;
        let js = include_str!("place.js")
            .replace("PANEL_ENABLED", &panel.to_string())
            .replace("DESKTOP_ENABLED", &desktop.to_string());
        let result: String = proxy.call("evaluateScript", &(js,)).await?;
        Ok((result.contains("panel-ok"), result.contains("desktop-ok")))
    }
}

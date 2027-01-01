function argusPlace(container, enabled, tag) {
    if (!container) return;
    const id = "dev.argus.monitor";
    const widgets = container.widgets().filter(w => w.type === id);
    if (enabled) {
        const item = widgets.length ? widgets[0] : container.addWidget(id);
        if (!widgets.length && item) item.writeConfig("ArgusManaged", "yes");
        if (item && item.type === id) print(tag + "-ok");
    } else {
        widgets.forEach(w => { if (w.readConfig("ArgusManaged", "") === "yes") w.remove(); });
    }
}
const candidates = panels();
argusPlace(candidates.find(p => p.screen === 0) || candidates[0], PANEL_ENABLED, "panel");

const screens = desktops();
argusPlace(screens.find(d => d.screen === 0) || screens[0], DESKTOP_ENABLED, "desktop");

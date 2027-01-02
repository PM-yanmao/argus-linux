const Desklet = imports.ui.desklet;
const St = imports.gi.St;
const Gio = imports.gi.Gio;
const Clutter = imports.gi.Clutter;

const SERVICE = 'dev.argus.Monitor';
const OBJECT_PATH = '/Monitor';
const IFACE_XML = `<node><interface name="dev.argus.Monitor">
    <property name="Payload" type="s" access="read"/>
</interface></node>`;
const MonitorProxy = Gio.DBusProxy.makeProxyWrapper(IFACE_XML);

class ArgusDesktopDesklet extends Desklet.Desklet {
    constructor(metadata, desklet_id) {
        super(metadata, desklet_id);
        this.setHeader('Argus');
        this._token = 0;
        this._proxy = null;
        this._propChangedId = 0;

        this._box = new St.BoxLayout({
            vertical: true,
            reactive: false,
        });
        this._box.hide();
        this.setContent(this._box);

        this._watchId = Gio.bus_watch_name(
            Gio.BusType.SESSION,
            SERVICE,
            Gio.BusNameWatcherFlags.NONE,
            () => this._connect(),
            () => this._disconnect(),
        );
    }

    _connect() {
        this._disconnect();
        const token = ++this._token;
        new MonitorProxy(Gio.DBus.session, SERVICE, OBJECT_PATH, (proxy, error) => {
            if (error || token !== this._token) return;
            this._proxy = proxy;
            this._propChangedId = proxy.connect('g-properties-changed', () => this._update());
            this._update();
        });
    }

    _disconnect() {
        this._token += 1;
        if (this._proxy && this._propChangedId) {
            this._proxy.disconnect(this._propChangedId);
        }
        this._propChangedId = 0;
        this._proxy = null;
        if (this._box) this._box.hide();
    }

    _update() {
        if (!this._proxy) return;
        let data;
        try {
            data = JSON.parse(this._proxy.Payload || '{}');
        } catch (e) {
            return;
        }
        const config = data && data.desktop ? data.desktop : null;
        const items = config && Array.isArray(config.items) ? config.items : [];
        if (!items.length) {
            this._box.hide();
            return;
        }

        const zoom = Math.max(0.5, (config.zoom ?? 100) / 100);
        const corner = Math.max(0, config.corner ?? 8);
        const bgAlpha = Math.max(0, Math.min(1, (config.background ?? 90) / 100));
        const dark = config.dark !== false;
        const bgRgb = dark ? '24, 28, 36' : '244, 246, 250';
        const valueInk = dark ? '#f3f6fa' : '#181c24';
        const fontRule =
            typeof config.font === 'string' && config.font.trim()
                ? `font-family: "${config.font.trim().replace(/"/g, '')}";`
                : '';

        this._box.set_style(
            `padding: ${Math.round(10 * zoom)}px ${Math.round(12 * zoom)}px; ` +
                `spacing: ${Math.round(5 * zoom)}px; ` +
                `border-radius: ${corner}px; ` +
                `background-color: rgba(${bgRgb}, ${bgAlpha}); ` +
                `min-width: ${Math.round(220 * zoom)}px;`,
        );
        this._box.opacity = Math.round(255 * Math.max(0, Math.min(1, (config.opacity ?? 100) / 100)));

        if (this._box.get_n_children() !== items.length) {
            this._box.destroy_all_children();
            for (let i = 0; i < items.length; i++) {
                const row = new St.BoxLayout({ style: `spacing: ${Math.round(18 * zoom)}px;` });
                row.add_child(new St.Label({ x_expand: true, y_align: Clutter.ActorAlign.CENTER }));
                row.add_child(new St.Label({ y_align: Clutter.ActorAlign.CENTER }));
                this._box.add_child(row);
            }
        }

        for (let i = 0; i < items.length; i++) {
            const item = items[i];
            const row = this._box.get_child_at_index(i);
            const [nameLabel, valueLabel] = row.get_children();
            const labelColor = item.color || valueInk;
            const valueColor = item.valueColor || valueInk;
            nameLabel.text = item.name || '';
            nameLabel.set_style(
                `color: ${labelColor}; font-size: ${Math.round(12 * zoom)}px; ${fontRule}`,
            );
            valueLabel.text = item.value || '';
            valueLabel.set_style(
                `color: ${valueColor}; font-weight: bold; font-size: ${Math.round(13 * zoom)}px; ${fontRule}`,
            );
        }
        this._box.show();
    }

    on_desklet_removed() {
        if (this._watchId) {
            Gio.bus_unwatch_name(this._watchId);
            this._watchId = 0;
        }
        this._disconnect();
    }
}

function main(metadata, desklet_id) {
    return new ArgusDesktopDesklet(metadata, desklet_id);
}

import Gio from 'gi://Gio';
import St from 'gi://St';
import Clutter from 'gi://Clutter';
import {Extension} from 'resource:///org/gnome/shell/extensions/extension.js';
import * as Main from 'resource:///org/gnome/shell/ui/main.js';
import * as PanelMenu from 'resource:///org/gnome/shell/ui/panelMenu.js';

const service = 'dev.argus.Monitor';
const xml = `<node><interface name="dev.argus.Monitor">
    <property name="Payload" type="s" access="read"/>
    <method name="ShellReady"><arg type="b" direction="in"/><arg type="b" direction="in"/></method>
</interface></node>`;
const Monitor = Gio.DBusProxy.makeProxyWrapper(xml);

export default class ArgusMonitor extends Extension {
    enable() {
        this._button = new PanelMenu.Button(0, 'Argus', true);
        this._label = new St.Label({y_align: Clutter.ActorAlign.CENTER});
        this._button.add_child(this._label);
        Main.panel.addToStatusArea(this.uuid, this._button, 0, 'right');
        this._button.hide();
        this._desktop = new St.BoxLayout({...('orientation' in St.BoxLayout.prototype ? {orientation: Clutter.Orientation.VERTICAL} : {vertical:true}), reactive:false});
        this._desktop.hide();
        const background = Main.layoutManager._backgroundGroup;
        if (background)
            background.add_child(this._desktop);
        this._layout = Main.layoutManager.connect('monitors-changed', () => this._update());
        this._watch = Gio.bus_watch_name(Gio.BusType.SESSION, service, Gio.BusNameWatcherFlags.NONE,
            () => this._connect(), () => this._disconnect());
    }
    _connect() {
        this._disconnect();
        const token = this._token = {};
        new Monitor(Gio.DBus.session, service, '/Monitor', (proxy, error) => {
            if (error || token !== this._token) return;
            this._proxy = proxy;
            this._changed = proxy.connect('g-properties-changed', () => this._update());
            proxy.ShellReadyRemote(!!this._desktop.get_parent(), true);
            this._update();
        });
    }
    _disconnect() {
        this._token = null;
        if (this._proxy) this._proxy.disconnect(this._changed);
        this._proxy = null;
        this._button.hide();
        this._desktop.hide();
    }
    _update() {
        if (!this._proxy) return;
        let data;
        try { data = JSON.parse(this._proxy.Payload || '{}'); } catch { return; }
        const panel = data.panel?.items ?? [];
        this._label.text = panel.map(v => v.name + ' ' + v.value).join('   ');
        this._button.visible = panel.length > 0;
        const config = data.desktop;
        const items = config?.items ?? [];
        this._desktop.visible = items.length > 0;
        if (!items.length || !this._desktop.get_parent()) return;
        const monitor = Main.layoutManager.primaryMonitor;
        if (!monitor) return;
        const zoom = config.zoom / 100;
        this._desktop.style = `padding: 10px; spacing: 5px; border-radius: ${config.corner}px; background-color: rgba(24,28,36,${config.background/100});`;
        this._desktop.opacity = Math.round(255 * config.opacity / 100);
        if (items.length !== this._desktop.get_n_children()) {
            this._desktop.destroy_all_children();
            for (const item of items) {
                const row = new St.BoxLayout({style:'spacing: 18px;'});
                row.add_child(new St.Label({x_expand:true}));
                row.add_child(new St.Label());
                this._desktop.add_child(row);
            }
        }
        items.forEach((item,i) => {
            const [name,value] = this._desktop.get_child_at_index(i).get_children();
            name.text = item.name;
            name.style = `color: ${item.color}; font-size: ${Math.round(13*zoom)}px;`;
            value.text = item.value;
            value.style = `color: white; font-weight: bold; font-size: ${Math.round(14*zoom)}px;`;
        });
        this._desktop.set_width(-1);
        const width = Math.min(monitor.width, Math.max(254*zoom, this._desktop.get_preferred_width(-1)[1]));
        this._desktop.set_width(Math.round(width));
        this._desktop.set_position(Math.round(monitor.x+monitor.width-width-18), monitor.y+Main.panel.height+18);
        this._desktop.get_parent().set_child_above_sibling(this._desktop, null);
    }
    disable() {
        this._proxy?.ShellReadyRemote(false, false);
        Gio.bus_unwatch_name(this._watch);
        Main.layoutManager.disconnect(this._layout);
        this._disconnect();
        this._button.destroy();
        this._desktop.destroy();
        this._button = this._label = this._desktop = null;
    }
}

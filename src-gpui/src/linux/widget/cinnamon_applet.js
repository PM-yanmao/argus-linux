const Applet = imports.ui.applet;
const St = imports.gi.St;
const Gio = imports.gi.Gio;
const Clutter = imports.gi.Clutter;
const Pango = imports.gi.Pango;
const PangoCairo = imports.gi.PangoCairo;
const Cairo = imports.cairo;

const SERVICE = 'dev.argus.Monitor';
const OBJECT_PATH = '/Monitor';
const IFACE_XML = `<node><interface name="dev.argus.Monitor">
    <property name="Payload" type="s" access="read"/>
    <method name="PanelSize">
        <arg type="b" direction="in"/>
        <arg type="i" direction="in"/>
    </method>
</interface></node>`;
const MonitorProxy = Gio.DBusProxy.makeProxyWrapper(IFACE_XML);

function parseHex(hex) {
    if (typeof hex !== 'string') return null;
    const m = /^#([0-9a-fA-F]{6})$/.exec(hex.trim());
    if (!m) return null;
    const v = parseInt(m[1], 16);
    return [((v >> 16) & 0xff) / 255, ((v >> 8) & 0xff) / 255, (v & 0xff) / 255];
}

function roundedRect(cr, x, y, w, h, radius) {
    const r = Math.max(0, Math.min(radius, w / 2, h / 2));
    if (r <= 0.01) {
        cr.rectangle(x, y, w, h);
        return;
    }
    const right = x + w;
    const bottom = y + h;
    cr.newSubPath();
    cr.arc(right - r, y + r, r, -Math.PI / 2, 0);
    cr.arc(right - r, bottom - r, r, 0, Math.PI / 2);
    cr.arc(x + r, bottom - r, r, Math.PI / 2, Math.PI);
    cr.arc(x + r, y + r, r, Math.PI, Math.PI * 1.5);
    cr.closePath();
}

class ArgusMonitorApplet extends Applet.Applet {
    constructor(metadata, orientation, panelHeight, instance_id) {
        super(orientation, panelHeight, instance_id);
        this.setAllowedLayout(Applet.AllowedLayout.BOTH);

        this._orientation = orientation;
        this._vertical = orientation === St.Side.LEFT || orientation === St.Side.RIGHT;
        this._initialHeight = panelHeight || 40;
        this._info = null;
        this._scene = null;
        this._lastSize = null;
        this._reportedSize = null;
        this._token = 0;
        this._proxy = null;
        this._propChangedId = 0;

        this.actor.set_style('padding: 0; spacing: 0;');
        this.set_applet_tooltip('Argus');

        this._area = new St.DrawingArea({
            reactive: false,
            x_align: Clutter.ActorAlign.CENTER,
            y_align: Clutter.ActorAlign.CENTER,
        });
        this._repaintId = this._area.connect('repaint', area => this._repaint(area));
        this.actor.add_child(this._area);
        this.actor.hide();

        this._themeContext = St.ThemeContext.get_for_stage(global.stage);
        this._themeChangedId = this._themeContext.connect('changed', () => {
            this._area.queue_repaint();
        });
        this._scaleChangedId = this._themeContext.connect('notify::scale-factor', () => {
            this._reportSize(true);
            this._syncGeometry();
            this._area.queue_repaint();
        });

        this._watchId = Gio.bus_watch_name(
            Gio.BusType.SESSION,
            SERVICE,
            Gio.BusNameWatcherFlags.NONE,
            () => this._connect(),
            () => this._disconnect(),
        );
    }

    _rawThickness() {
        const fromPanel = this.panel && this.panel.heightForZones;
        if (fromPanel && fromPanel > 0) return fromPanel;
        const fromApplet = this._panelHeight;
        if (fromApplet && fromApplet > 0) return fromApplet;
        if (this._initialHeight && this._initialHeight > 0) return this._initialHeight;
        return 40 * (global.ui_scale || 1);
    }

    _logicalThickness() {
        const scale = global.ui_scale || 1;
        const min = this._vertical ? 32 : 16;
        return Math.min(128, Math.max(min, Math.round(this._rawThickness() / scale)));
    }

    _reportSize(force) {
        if (!this._proxy) return;
        const thickness = this._logicalThickness();
        const key = `${this._vertical}:${thickness}`;
        if (!force && this._reportedSize === key) return;
        this._reportedSize = key;
        this._proxy.PanelSizeRemote(this._vertical, thickness, () => {});
    }

    _connect() {
        this._disconnect();
        const token = ++this._token;
        new MonitorProxy(Gio.DBus.session, SERVICE, OBJECT_PATH, (proxy, error) => {
            if (error || token !== this._token) return;
            this._proxy = proxy;
            this._propChangedId = proxy.connect('g-properties-changed', () => this._update());
            this._reportSize(true);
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
        this._info = null;
        this._scene = null;
        this._reportedSize = null;
        if (this.actor) this.actor.hide();
    }

    _update() {
        if (!this._proxy) return;
        let data;
        try {
            data = JSON.parse(this._proxy.Payload || '{}');
        } catch (e) {
            return;
        }
        const panel = data && data.panel ? data.panel : null;
        if (!panel || !panel.scene || !Array.isArray(panel.items) || panel.items.length === 0) {
            this._info = null;
            this._scene = null;
            this.actor.hide();
            return;
        }
        this._info = panel;
        this._scene = panel.scene;

        const expected = this._logicalThickness();
        const actual = this._vertical ? this._scene.width : this._scene.height;
        if (Boolean(this._scene.vertical) !== this._vertical || actual !== expected) {
            this._reportSize(true);
        }

        this._syncGeometry();
        this.actor.show();
        this._area.queue_repaint();
    }

    _syncGeometry() {
        if (!this._scene || this._scene.width <= 0 || this._scene.height <= 0) return;
        const scale = global.ui_scale || 1;
        const raw = this._rawThickness();
        const drawScale = this._vertical
            ? Math.min(scale, raw / Math.max(1, this._scene.width))
            : Math.min(scale, raw / Math.max(1, this._scene.height));
        const w = Math.max(1, Math.ceil(this._scene.width * drawScale));
        const h = Math.max(1, Math.ceil(this._scene.height * drawScale));
        const key = `${w}x${h}`;
        if (this._lastSize !== key) {
            this._lastSize = key;
            this._area.set_size(w, h);
        }
    }

    _repaint(area) {
        const cr = area.get_context();
        try {
            const scene = this._scene;
            const info = this._info;
            if (!scene || !info || scene.width <= 0 || scene.height <= 0) return;

            const [surfW, surfH] = area.get_surface_size();
            if (surfW <= 0 || surfH <= 0) return;

            const themeNode = this.actor.get_theme_node();
            const fgColor = themeNode ? themeNode.get_foreground_color() : null;
            const fg = fgColor
                ? [fgColor.red / 255, fgColor.green / 255, fgColor.blue / 255]
                : [1, 1, 1];
            const panelIsLight = 0.299 * fg[0] + 0.587 * fg[1] + 0.114 * fg[2] < 0.5;
            const themeFont = themeNode ? themeNode.get_font() : null;
            const defaultFontFamily = (themeFont && themeFont.get_family()) || 'sans-serif';

            const resolveColor = hex => {
                const rgb = parseHex(hex);
                if (!rgb) return fg;
                if (!panelIsLight) return rgb;
                const lum = 0.299 * rgb[0] + 0.587 * rgb[1] + 0.114 * rgb[2];
                if (lum > 0.52) {
                    const factor = 1 / 1.55;
                    return [rgb[0] * factor, rgb[1] * factor, rgb[2] * factor];
                }
                return rgb;
            };

            const drawScale = Math.min(
                surfW / Math.max(1, scene.width),
                surfH / Math.max(1, scene.height),
            );
            const ox = (surfW - scene.width * drawScale) / 2;
            const oy = (surfH - scene.height * drawScale) / 2;

            cr.save();
            cr.setOperator(Cairo.Operator.CLEAR);
            cr.paint();
            cr.setOperator(Cairo.Operator.OVER);
            cr.translate(ox, oy);
            cr.scale(drawScale, drawScale);

            const opacity = Math.max(0, Math.min(1, (info.opacity ?? 100) / 100));
            const useGroup = opacity < 0.999;
            if (useGroup) cr.pushGroup();

            for (const box of scene.boxes || []) {
                const [bounds, hex, alpha, radius] = box;
                const [l, t, r, b] = bounds;
                const w = r - l;
                const h = b - t;
                if (w <= 0 || h <= 0 || alpha <= 0) continue;
                const [cr_, cg_, cb_] = resolveColor(hex);
                cr.setSourceRGBA(cr_, cg_, cb_, alpha);
                roundedRect(cr, l, t, w, h, radius || 0);
                cr.fill();
            }

            for (const curve of scene.curves || []) {
                const [rect, hex, points] = curve;
                const [l, t, r, b] = rect;
                if (r <= l || b <= t || !Array.isArray(points) || points.length < 2) continue;
                const [cr_, cg_, cb_] = resolveColor(hex);
                cr.newPath();
                for (let i = 0; i < points.length; i++) {
                    const x = l + ((r - l) * i) / (points.length - 1);
                    const y = b - (b - t) * (points[i] || 0);
                    if (i === 0) cr.moveTo(x, y);
                    else cr.lineTo(x, y);
                }
                cr.setSourceRGBA(cr_, cg_, cb_, 1);
                cr.setLineWidth(1.2);
                cr.strokePreserve();
                cr.lineTo(r, b);
                cr.lineTo(l, b);
                cr.closePath();
                cr.setSourceRGBA(cr_, cg_, cb_, 0.23);
                cr.fill();
            }

            const runs = scene.runs || [];
            if (runs.length > 0) {
                const layout = PangoCairo.create_layout(cr);
                const desc = new Pango.FontDescription();
                const family =
                    typeof info.font === 'string' && info.font.trim()
                        ? info.font.trim()
                        : defaultFontFamily;
                desc.set_family(family);
                const baseWeight = info.fontWeight || 0;

                for (const run of runs) {
                    const [x, baseline, size, isValue, hex, alpha, text] = run;
                    if (!text || alpha <= 0) continue;
                    const weight =
                        baseWeight > 0
                            ? Math.max(100, Math.min(1000, baseWeight))
                            : isValue
                              ? Pango.Weight.BOLD
                              : Pango.Weight.NORMAL;
                    desc.set_weight(weight);
                    desc.set_absolute_size(Math.max(1, size) * Pango.SCALE);
                    layout.set_font_description(desc);
                    layout.set_text(String(text), -1);
                    const baselineOffset = layout.get_baseline() / Pango.SCALE;
                    const [cr_, cg_, cb_] = resolveColor(hex);
                    cr.setSourceRGBA(cr_, cg_, cb_, alpha);
                    cr.moveTo(x, baseline - baselineOffset);
                    PangoCairo.show_layout(cr, layout);
                }
            }

            if (useGroup) {
                cr.popGroupToSource();
                cr.paintWithAlpha(opacity);
            }
            cr.restore();
        } finally {
            cr.$dispose();
        }
    }

    on_applet_added_to_panel() {
        this._reportSize(true);
        this._syncGeometry();
    }

    on_panel_height_changed() {
        this._reportSize(false);
        this._syncGeometry();
        this._area.queue_repaint();
    }

    on_orientation_changed(newOrientation) {
        this._orientation = newOrientation;
        this._vertical = newOrientation === St.Side.LEFT || newOrientation === St.Side.RIGHT;
        this._reportSize(true);
        this._syncGeometry();
        this._area.queue_repaint();
    }

    on_applet_removed_from_panel() {
        if (this._watchId) {
            Gio.bus_unwatch_name(this._watchId);
            this._watchId = 0;
        }
        if (this._themeContext) {
            if (this._themeChangedId) this._themeContext.disconnect(this._themeChangedId);
            if (this._scaleChangedId) this._themeContext.disconnect(this._scaleChangedId);
            this._themeChangedId = 0;
            this._scaleChangedId = 0;
        }
        if (this._area && this._repaintId) {
            this._area.disconnect(this._repaintId);
            this._repaintId = 0;
        }
        this._disconnect();
    }
}

function main(metadata, orientation, panelHeight, instance_id) {
    return new ArgusMonitorApplet(metadata, orientation, panelHeight, instance_id);
}

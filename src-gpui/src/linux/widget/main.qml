import QtQuick
import QtQuick.Layouts
import org.kde.plasma.plasmoid
import org.kde.plasma.core as PlasmaCore
import org.kde.kirigami as Kirigami
import org.kde.plasma.workspace.dbus as DBus

PlasmoidItem {
    id: root
    readonly property bool panel: Plasmoid.formFactor === PlasmaCore.Types.Horizontal || Plasmoid.formFactor === PlasmaCore.Types.Vertical
    readonly property bool vertical: Plasmoid.formFactor === PlasmaCore.Types.Vertical
    DBus.Properties {
        id: source
        busType: DBus.BusType.Session
        service: "dev.argus.Monitor"
        path: "/Monitor"
        iface: "dev.argus.Monitor"
    }
    readonly property var info: {
        const payload = source.properties.Payload
        if (!payload) return {}
        try {
            const all = JSON.parse(payload)
            return (panel ? all.panel : all.desktop) || {}
        } catch (e) {return {}}
    }
    readonly property var scene: panel && info.scene?.vertical === vertical ? info.scene : null
    readonly property int thickness: Math.min(128, Math.max(vertical ? 32 : 16, Math.round(vertical ? width : height)))
    // A resize changes only the cross axis. The length follows the host layout.
    function reportSize() {
        if (!panel || !info.scene || (vertical ? width : height) < 1) return
        if (scene && (vertical ? scene.width : scene.height) === thickness) return
        DBus.SessionBus.asyncCall({
            service: "dev.argus.Monitor", path: "/Monitor", iface: "dev.argus.Monitor",
            member: "PanelSize", arguments: [new DBus.bool(vertical), new DBus.int32(thickness)]
        }, () => {}, e => console.warn("Argus panel size", String(e)))
    }
    onThicknessChanged: Qt.callLater(reportSize)
    onSceneChanged: Qt.callLater(reportSize)
    onInfoChanged: if (panel && !scene) Qt.callLater(reportSize)
    readonly property int columnHeight: scene?.height ?? (lines * 36)
    readonly property var readings: info.items || []
    readonly property real zoom: (info.zoom || 100) / 100
    readonly property real sizeFactor: info.size === "Small" ? 0.85 : (info.size === "Large" ? 1.12 : 1.0)
    readonly property bool compact: !!info.compact
    readonly property bool loose: !!info.loose
    readonly property string barStyle: info.style || "Labels"
    readonly property string barGraph: info.graph || ((barStyle === "Curves" || barStyle === "Graphs") ? "Curve" : "None")
    readonly property string barPlate: info.plate || (barStyle === "Curves" ? "Card" : (barStyle === "Capsules" ? "Capsule" : "None"))
    readonly property string barAlign: info.align || "Auto"
    readonly property string barSeparator: info.separator || "None"
    readonly property bool panelIsLight: {
        const bg = Kirigami.Theme.backgroundColor
        return (0.299 * bg.r + 0.587 * bg.g + 0.114 * bg.b) > 0.5
    }
    function adaptColor(c) {
        if (!panel || !panelIsLight) return c
        const col = Qt.color(c)
        const lum = 0.299 * col.r + 0.587 * col.g + 0.114 * col.b
        return lum > 0.52 ? Qt.darker(col, 1.55) : col
    }
    readonly property int baseWeight: {
        const w = info.fontWeight || 0
        if (w <= 0) return Font.DemiBold
        if (w <= 150) return Font.Thin
        if (w <= 250) return Font.ExtraLight
        if (w <= 350) return Font.Light
        if (w <= 450) return Font.Normal
        if (w <= 550) return Font.Medium
        if (w <= 650) return Font.DemiBold
        if (w <= 750) return Font.Bold
        if (w <= 850) return Font.ExtraBold
        return Font.Black
    }
    readonly property int padX: compact ? 4 : (loose ? 11 : 7)
    readonly property int itemGap: {
        const base = compact ? 4 : (loose ? 13 : 8)
        if (barSeparator === "Line") return base + 7
        if (barSeparator === "Dot") return base + 9
        return base
    }
    readonly property int cellHeight: Math.round(38 * zoom)
    readonly property int lines: panel && !vertical ? Math.max(1, Math.min(readings.length || 1, info.rows || 1)) : Math.max(1, readings.length)
    readonly property int columns: panel && !vertical ? Math.max(1, Math.ceil(readings.length / lines)) : 1
    readonly property int naturalHeight: lines * cellHeight + 12
    readonly property int naturalWidth: Math.round(268 * zoom)
    readonly property int labelPx: Math.max(9, Math.round(11 * sizeFactor))
    readonly property int valuePx: Math.max(10, Math.round((barStyle === "Figures" ? 15 : 12) * sizeFactor))
    Plasmoid.constraintHints: panel ? PlasmaCore.Applet.CanFillArea : PlasmaCore.Applet.NoHint
    Plasmoid.backgroundHints: PlasmaCore.Types.NoBackground
    Plasmoid.status: readings.length ? PlasmaCore.Types.ActiveStatus : PlasmaCore.Types.HiddenStatus
    preferredRepresentation: fullRepresentation
    // Plasma asks for the panel size before the Grid has received its first layout.
    FontMetrics {
        id: labelMetrics
        font.family: root.info.font || Kirigami.Theme.defaultFont.family
        font.pixelSize: root.labelPx
    }
    FontMetrics {
        id: valueMetrics
        font.family: labelMetrics.font.family
        font.pixelSize: root.valuePx
        font.weight: root.baseWeight
    }
    FontMetrics {
        id: rateMetrics
        font.family: labelMetrics.font.family
        font.pixelSize: root.labelPx
        font.weight: root.baseWeight
    }
    readonly property int plateInset: barPlate === "Capsule" && lines === 1 ? 3 : (barPlate === "Card" ? 2 : 0)
    readonly property int rateLine: Math.ceil(Math.max(labelMetrics.height, rateMetrics.height))
    readonly property int rateGraph: barGraph === "Curve" ? 5 : (barGraph === "Bar" ? 3 : 0)
    readonly property bool stackRates: panel && !vertical && lines === 1
        && Math.floor(height) - 2 * plateInset >= 2 * rateLine + rateGraph + 2
    readonly property var columnWidths: {
        const widths = Array(columns).fill(compact ? 42 : (loose ? 64 : 52))
        const pairGap = compact ? 4 : (loose ? 10 : 6)
        for (let i = 0; i < readings.length; ++i) {
            const item = readings[i]
            const col = (panel && !vertical) ? Math.floor(i / lines) : 0
            if (item.pair?.length === 2 && stackRates) {
                const marks = Math.max(...item.pair.map(p => labelMetrics.advanceWidth(p.mark || "")))
                const values = Math.max(...item.pair.map(p => rateMetrics.advanceWidth(p.text || "")))
                const w = Math.ceil(marks) + Math.ceil(values) + padX * 2 + pairGap
                widths[col] = Math.max(widths[col], w)
                continue
            }
            const hasName = !!item.name
            const dotExtra = (barPlate === "Capsule" && !vertical && hasName) ? 11 : 0
            const w = !hasName
                ? valueMetrics.advanceWidth(item.value) + padX * 2
                : (panel && barStyle === "Figures" && !vertical)
                    ? Math.max(labelMetrics.advanceWidth(item.name), valueMetrics.advanceWidth(item.value)) + padX * 2 + dotExtra
                    : labelMetrics.advanceWidth(item.name) + valueMetrics.advanceWidth(item.value) + padX * 2 + pairGap + dotExtra
            widths[col] = Math.max(widths[col], Math.ceil(w))
        }
        return widths
    }
    readonly property int panelWidth: scene ? Math.max(1, scene.width) : readings.length ? columnWidths.reduce((a, b) => a + b, 0) + Math.max(0, columns - 1) * itemGap + 2 : 1
    // A newly inserted panel item can miss the first layout pass while the
    // D-Bus payload is loading. Flush pending layout work after bindings settle.
    function settlePanel() {
        if (!panel || !parent) return
        const layout = parent.parent
        if (layout?.ensurePolished) layout.ensurePolished()
        if (root.Window.window?.requestUpdate) root.Window.window.requestUpdate()
    }
    onPanelWidthChanged: Qt.callLater(settlePanel)
    onLinesChanged: Qt.callLater(settlePanel)
    onParentChanged: Qt.callLater(settlePanel)
    Component.onCompleted: Qt.callLater(settlePanel)
    implicitWidth: panel ? (vertical ? 36 : panelWidth) : naturalWidth
    implicitHeight: panel ? (vertical ? columnHeight : 32) : naturalHeight
    Layout.minimumWidth: panel ? (vertical ? 1 : panelWidth) : naturalWidth
    Layout.minimumHeight: panel && !vertical ? 1 : implicitHeight
    Layout.preferredWidth: panel && vertical ? -1 : Layout.minimumWidth
    Layout.preferredHeight: implicitHeight
    Layout.maximumHeight: panel ? Infinity : naturalHeight
    Layout.maximumWidth: panel && vertical ? Infinity : Layout.minimumWidth

    fullRepresentation: Item {
        id: view
        readonly property int requiredWidth: root.panelWidth
        Layout.minimumWidth: root.panel ? (root.vertical ? 1 : requiredWidth) : root.naturalWidth
        Layout.preferredWidth: Layout.minimumWidth
        Layout.maximumWidth: root.panel && root.vertical ? Infinity : Layout.minimumWidth
        Layout.minimumHeight: root.panel ? (root.vertical ? root.columnHeight : 1) : root.naturalHeight
        Layout.preferredHeight: Layout.minimumHeight
        Layout.maximumHeight: root.panel && !root.vertical ? Infinity : Layout.minimumHeight
        implicitWidth: Layout.minimumWidth
        implicitHeight: Layout.minimumHeight
        opacity: (root.info.opacity ?? 100) / 100
        visible: root.readings.length > 0
        Rectangle {
            anchors.fill: parent
            visible: !root.panel
            radius: root.info.corner ?? 12
            color: Kirigami.Theme.backgroundColor
            opacity: (root.info.background ?? 90) / 100
        }
        Item {
            id: shared
            visible: !!root.scene
            anchors.centerIn: parent
            width: root.scene?.width ?? 0
            height: root.scene?.height ?? 0
            scale: root.vertical ? Math.min(1, view.width / Math.max(1,width)) : 1
            function ink(rgb) {
                return rgb ? root.adaptColor(rgb) : Kirigami.Theme.textColor
            }
            Repeater {
                model: root.scene?.boxes.length ?? 0
                delegate: Rectangle {
                    required property int index
                    readonly property var box: root.scene?.boxes[index] ?? [[0,0,0,0],null,0,0]
                    x: box[0][0]
                    y: box[0][1]
                    width: Math.max(0, box[0][2] - x)
                    height: Math.max(0, box[0][3] - y)
                    color: shared.ink(box[1])
                    opacity: box[2]
                    radius: Math.min(width / 2, height / 2, box[3])
                }
            }
            Canvas {
                anchors.fill: parent
                property var curves: root.scene?.curves ?? []
                onCurvesChanged: requestPaint()
                onWidthChanged: requestPaint()
                onHeightChanged: requestPaint()
                onPaint: {
                    const ctx = getContext("2d")
                    ctx.clearRect(0, 0, width, height)
                    for (const line of curves) {
                        const [rect, rgb, points] = line
                        const [l, t, r, b] = rect
                        if (r <= l || b <= t || points.length < 2) continue
                        const color = shared.ink(rgb)
                        ctx.beginPath()
                        for (let i = 0; i < points.length; i++) {
                            const x = l + (r-l) * i / (points.length-1)
                            const y = b - (b-t) * (points[i] ?? 0)
                            if (i === 0) ctx.moveTo(x,y)
                            else ctx.lineTo(x,y)
                        }
                        ctx.strokeStyle = color
                        ctx.lineWidth = 1.2
                        ctx.stroke()
                        ctx.lineTo(r,b)
                        ctx.lineTo(l,b)
                        ctx.closePath()
                        ctx.fillStyle = Qt.alpha(color,0.23)
                        ctx.fill()
                    }
                }
            }
            Repeater {
                model: root.scene?.runs.length ?? 0
                delegate: Text {
                    required property int index
                    readonly property var run: root.scene?.runs[index] ?? [0,0,1,false,null,0,""]
                    x: run[0]
                    y: run[1] - baselineOffset
                    font.family: root.info.font || Kirigami.Theme.defaultFont.family
                    font.pixelSize: Math.max(1, run[2])
                    font.weight: root.info.fontWeight || (run[3] ? Font.Bold : Font.Normal)
                    color: shared.ink(run[4])
                    opacity: run[5]
                    textFormat: Text.PlainText
                    text: run[6]
                }
            }
        }
        // Desktop and older hosts use the item payload.
        Item {
            id: grid
            visible: !root.scene
            anchors.centerIn: parent
            readonly property int rowHeight: !root.panel ? root.cellHeight
                : root.vertical ? 36 : Math.max(15, Math.floor(view.height / root.lines))
            width: !root.panel ? root.naturalWidth - 12 : root.vertical ? view.width : Math.max(0, root.panelWidth - 2)
            height: root.lines * rowHeight
            Repeater {
                model: root.scene ? 0 : root.readings.length
                delegate: Item {
                    id: cell
                    required property int index
                    readonly property var modelData: root.readings[index] ?? ({name: "", value: ""})
                    readonly property int column: (root.panel && !root.vertical) ? Math.floor(index / root.lines) : 0
                    readonly property int row: (root.panel && !root.vertical) ? (index % root.lines) : index
                    readonly property bool figuresMode: root.panel && root.barStyle === "Figures" && !root.vertical && !modelData.pair
                    readonly property bool pairMode: root.stackRates && (modelData.pair?.length ?? 0) === 2
                    readonly property color accent: root.adaptColor(modelData.color || Kirigami.Theme.highlightColor)
                    readonly property color labelInk: modelData.labelColor ? root.adaptColor(modelData.labelColor) : Kirigami.Theme.textColor
                    readonly property color valueInk: modelData.valueColor ? root.adaptColor(modelData.valueColor) : Kirigami.Theme.textColor
                    readonly property int cellX: root.columnWidths.slice(0, column).reduce((a, b) => a + b + root.itemGap, 0)
                    x: cellX
                    y: row * grid.rowHeight
                    height: grid.rowHeight
                    width: root.panel ? (root.vertical ? view.width : root.columnWidths[column] ?? 56) : root.naturalWidth - 12

                    // Column separator (Line or Dot)
                    Rectangle {
                        visible: root.panel && !root.vertical && cell.column > 0 && root.barSeparator === "Line"
                        x: -Math.round(root.itemGap / 2)
                        anchors.verticalCenter: parent.verticalCenter
                        width: 1
                        height: Math.max(10, Math.round(parent.height * 0.52))
                        color: Qt.alpha(Kirigami.Theme.textColor, 0.22)
                    }
                    Rectangle {
                        visible: root.panel && !root.vertical && cell.column > 0 && root.barSeparator === "Dot"
                        x: -Math.round(root.itemGap / 2) - 1
                        anchors.verticalCenter: parent.verticalCenter
                        width: 3
                        height: 3
                        radius: 1.5
                        color: Qt.alpha(Kirigami.Theme.textColor, 0.32)
                    }

                    Rectangle {
                        id: plateBg
                        anchors.fill: parent
                        anchors.topMargin: root.panel && !root.vertical ? root.plateInset : 0
                        anchors.bottomMargin: anchors.topMargin
                        radius: root.barPlate === "Capsule" ? height / 2 : 6
                        color: root.barPlate === "None" ? "transparent"
                            : root.barPlate === "Capsule" ? Qt.rgba(cell.accent.r, cell.accent.g, cell.accent.b, root.panelIsLight ? 0.14 : 0.16)
                            : Qt.rgba(cell.accent.r, cell.accent.g, cell.accent.b, root.panelIsLight ? 0.10 : 0.08)
                        border.width: root.barPlate === "Card" || root.barPlate === "Capsule" ? 1 : 0
                        border.color: root.barPlate === "Capsule"
                            ? Qt.rgba(cell.accent.r, cell.accent.g, cell.accent.b, root.panelIsLight ? 0.36 : 0.30)
                            : Qt.rgba(cell.accent.r, cell.accent.g, cell.accent.b, root.panelIsLight ? 0.30 : 0.24)
                        clip: true

                        Canvas {
                            id: spark
                            anchors.fill: parent
                            visible: root.barGraph === "Curve" && (cell.modelData.history?.length ?? 0) >= 2
                            property var points: cell.modelData.history || []
                            property color strokeColor: cell.accent
                            onPointsChanged: requestPaint()
                            onStrokeColorChanged: requestPaint()
                            onWidthChanged: requestPaint()
                            onHeightChanged: requestPaint()
                            onPaint: {
                                const ctx = getContext("2d")
                                ctx.clearRect(0, 0, width, height)
                                const pts = points
                                if (!pts || pts.length < 2 || width <= 2 || height <= 2) return
                                const step = width / (pts.length - 1)
                                const padTop = cell.pairMode ? height - root.rateGraph : (root.barPlate === "Card" && root.lines === 1)
                                    ? Math.round(height * 0.50)
                                    : 2
                                const usableH = Math.max(1, height - padTop - 1)
                                ctx.beginPath()
                                ctx.moveTo(0, height)
                                for (let i = 0; i < pts.length; ++i) {
                                    const v = Math.max(0, Math.min(1, pts[i] || 0))
                                    ctx.lineTo(i * step, padTop + usableH * (1 - v))
                                }
                                ctx.lineTo(width, height)
                                ctx.closePath()
                                ctx.fillStyle = Qt.rgba(strokeColor.r, strokeColor.g, strokeColor.b, root.panelIsLight ? 0.26 : 0.24)
                                ctx.fill()

                                ctx.beginPath()
                                for (let i = 0; i < pts.length; ++i) {
                                    const v = Math.max(0, Math.min(1, pts[i] || 0))
                                    const px = i * step
                                    const py = padTop + usableH * (1 - v)
                                    if (i === 0) ctx.moveTo(px, py)
                                    else ctx.lineTo(px, py)
                                }
                                ctx.strokeStyle = Qt.rgba(strokeColor.r, strokeColor.g, strokeColor.b, root.panelIsLight ? 0.92 : 0.85)
                                ctx.lineWidth = 1.35
                                ctx.stroke()
                            }
                        }

                        Rectangle {
                            anchors.left: parent.left
                            anchors.bottom: parent.bottom
                            visible: root.barGraph === "Bar"
                            height: 2
                            radius: 1
                            color: cell.accent
                            width: parent.width * Math.max(0, Math.min(1, cell.modelData.fraction || 0))
                        }

                        Rectangle {
                            id: capsuleDot
                            visible: root.panel && root.barPlate === "Capsule" && !root.vertical && !!cell.modelData.name
                            anchors.left: parent.left
                            anchors.leftMargin: root.padX
                            anchors.verticalCenter: parent.verticalCenter
                            width: 5
                            height: 5
                            radius: 2.5
                            color: cell.accent
                        }

                        // Standard horizontal or vertical row
                        Item {
                            anchors.fill: parent
                            visible: !cell.figuresMode && !cell.pairMode
                            Text {
                                id: name
                                visible: !!cell.modelData.name
                                anchors.left: parent.left
                                anchors.leftMargin: root.vertical ? 0 : (capsuleDot.visible ? root.padX + 10 : root.padX)
                                anchors.verticalCenter: parent.verticalCenter
                                anchors.verticalCenterOffset: root.vertical ? -8 : (root.barGraph === "Curve" && root.barPlate === "Card" ? -Math.max(3, Math.round(plateBg.height * 0.18)) : 0)
                                width: root.vertical ? parent.width : Math.max(0, parent.width - value.implicitWidth - (capsuleDot.visible ? root.padX * 2 + 14 : root.padX * 2 + 4))
                                text: cell.modelData.name
                                textFormat: Text.PlainText
                                elide: Text.ElideRight
                                horizontalAlignment: root.vertical ? Text.AlignHCenter : (root.barAlign === "Center" ? Text.AlignHCenter : (root.barAlign === "Right" ? Text.AlignRight : Text.AlignLeft))
                                font.family: root.info.font || Kirigami.Theme.defaultFont.family
                                font.pixelSize: root.panel ? root.labelPx : Math.round(12 * root.zoom)
                                color: cell.labelInk
                            }
                            Text {
                                id: value
                                anchors.right: parent.right
                                anchors.rightMargin: root.vertical ? 0 : root.padX
                                anchors.left: !cell.modelData.name && !root.vertical ? parent.left : undefined
                                anchors.leftMargin: !cell.modelData.name && !root.vertical ? root.padX : 0
                                anchors.verticalCenter: parent.verticalCenter
                                anchors.verticalCenterOffset: root.vertical ? 8 : (root.barGraph === "Curve" && root.barPlate === "Card" ? -Math.max(3, Math.round(plateBg.height * 0.18)) : 0)
                                width: root.vertical ? parent.width : undefined
                                horizontalAlignment: root.vertical || !cell.modelData.name ? Text.AlignHCenter : Text.AlignRight
                                text: cell.modelData.value
                                textFormat: Text.PlainText
                                font.family: name.font.family
                                font.pixelSize: root.panel ? root.valuePx : Math.round(14 * root.zoom)
                                font.weight: root.baseWeight
                                color: cell.valueInk
                            }
                        }

                        // Figures stacked style (small label over large value)
                        Column {
                            visible: cell.figuresMode && !cell.pairMode
                            anchors.centerIn: parent
                            width: parent.width - root.padX * 2
                            spacing: -1
                            Text {
                                width: parent.width
                                horizontalAlignment: root.barAlign === "Left" ? Text.AlignLeft : (root.barAlign === "Right" ? Text.AlignRight : Text.AlignHCenter)
                                text: cell.modelData.name
                                textFormat: Text.PlainText
                                elide: Text.ElideRight
                                lineHeight: 0.92
                                font.family: root.info.font || Kirigami.Theme.defaultFont.family
                                font.pixelSize: Math.max(8, Math.min(root.labelPx - 2, Math.floor(plateBg.height * 0.34)))
                                color: cell.labelInk
                            }
                            Text {
                                width: parent.width
                                horizontalAlignment: root.barAlign === "Left" ? Text.AlignLeft : (root.barAlign === "Right" ? Text.AlignRight : Text.AlignHCenter)
                                text: cell.modelData.value
                                textFormat: Text.PlainText
                                lineHeight: 0.92
                                font.family: root.info.font || Kirigami.Theme.defaultFont.family
                                font.pixelSize: Math.max(10, Math.min(root.valuePx, Math.floor(plateBg.height * 0.54)))
                                font.weight: root.baseWeight
                                color: cell.valueInk
                            }
                        }

                        // Stacked dual-rate pair (Curves / Figures mode: ↓ over ↑, 读 over 写)
                        Column {
                            visible: cell.pairMode
                            anchors.verticalCenter: parent.verticalCenter
                            anchors.verticalCenterOffset: -root.rateGraph / 2
                            anchors.left: parent.left
                            anchors.right: parent.right
                            anchors.leftMargin: root.padX
                            anchors.rightMargin: root.padX
                            spacing: 0
                            Repeater {
                                model: cell.modelData.pair || []
                                delegate: Item {
                                    required property var modelData
                                    width: parent.width
                                    height: root.rateLine
                                    Text {
                                        anchors.left: parent.left
                                        anchors.verticalCenter: parent.verticalCenter
                                        text: modelData.mark || ""
                                        textFormat: Text.PlainText
                                        font.family: root.info.font || Kirigami.Theme.defaultFont.family
                                        font.pixelSize: root.labelPx
                                        color: cell.labelInk
                                    }
                                    Text {
                                        anchors.right: parent.right
                                        anchors.verticalCenter: parent.verticalCenter
                                        text: modelData.text || ""
                                        textFormat: Text.PlainText
                                        font.family: root.info.font || Kirigami.Theme.defaultFont.family
                                        font.pixelSize: root.labelPx
                                        font.weight: root.baseWeight
                                        color: cell.valueInk
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

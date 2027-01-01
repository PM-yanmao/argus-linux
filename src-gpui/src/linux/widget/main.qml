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
    readonly property var readings: info.items || []
    readonly property real zoom: (info.zoom || 100) / 100
    readonly property int cellHeight: Math.round(38 * zoom)
    readonly property int columns: panel && !vertical ? Math.max(1, Math.ceil(readings.length / (info.rows || 1))) : 1
    readonly property int lines: Math.max(1,Math.ceil(readings.length/columns))
    readonly property int naturalHeight: lines * cellHeight + 12
    readonly property int naturalWidth: Math.round(268 * zoom)
    Plasmoid.backgroundHints: PlasmaCore.Types.NoBackground
    Plasmoid.status: readings.length ? PlasmaCore.Types.ActiveStatus : PlasmaCore.Types.HiddenStatus
    preferredRepresentation: fullRepresentation
    // Plasma asks for the panel size before the Grid has received its first layout.
    FontMetrics {
        id: labelMetrics
        font.family: root.info.font || Kirigami.Theme.defaultFont.family
        font.pixelSize: 11
    }
    FontMetrics {
        id: valueMetrics
        font.family: labelMetrics.font.family
        font.pixelSize: root.info.style === "Figures" ? 15 : 12
        font.weight: Font.DemiBold
    }
    readonly property var columnWidths: {
        const widths = Array(columns).fill(56)
        for (let i = 0; i < readings.length; ++i) {
            const item = readings[i]
            const width = labelMetrics.advanceWidth(item.name) + valueMetrics.advanceWidth(item.value) + 20
            widths[i % columns] = Math.max(widths[i % columns], Math.ceil(width))
        }
        return widths
    }
    readonly property int panelWidth: readings.length ? columnWidths.reduce((a,b) => a+b+7, 1) : 1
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
    implicitHeight: panel ? (vertical ? lines * 36 : 32) : naturalHeight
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
        Layout.minimumHeight: root.panel ? (root.vertical ? root.lines * 36 : 1) : root.naturalHeight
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
            id: grid
            anchors.centerIn: parent
            readonly property int rowHeight: !root.panel ? root.cellHeight
                : root.vertical ? 36 : Math.max(15, Math.floor(view.height / root.lines))
            width: !root.panel ? root.naturalWidth - 12 : root.vertical ? view.width : Math.max(0, root.panelWidth - 8)
            height: root.lines * rowHeight
            Repeater {
                model: root.readings.length
                delegate: Rectangle {
                    required property int index
                    readonly property var modelData: root.readings[index] ?? ({name: "", value: ""})
                    readonly property int column: index % root.columns
                    x: root.columnWidths.slice(0, column).reduce((a,b) => a+b+7, 0)
                    y: Math.floor(index / root.columns) * grid.rowHeight
                    readonly property color accent: modelData.color || Kirigami.Theme.highlightColor
                    height: grid.rowHeight
                    width: root.panel ? (root.vertical ? view.width : root.columnWidths[column] ?? 56) : root.naturalWidth-12
                    radius: root.info.style === "Capsules" ? height/2 : 6
                    color: root.panel && root.info.style === "Labels" ? "transparent" : Qt.alpha(Kirigami.Theme.textColor,0.055)
                    clip: true
                    Rectangle {
                        anchors.left: parent.left
                        anchors.bottom: parent.bottom
                        height: 2
                        radius: 1
                        color: parent.accent
                        width: parent.width * Math.max(0,Math.min(1,modelData.fraction || 0))
                    }
                    Text {
                        id: name
                        anchors.left: parent.left
                        anchors.leftMargin: root.vertical ? 0 : 7
                        anchors.verticalCenter: parent.verticalCenter
                        anchors.verticalCenterOffset: root.vertical ? -8 : 0
                        width: root.vertical ? parent.width : parent.width - value.implicitWidth - 18
                        text: modelData.name
                        textFormat: Text.PlainText
                        elide: Text.ElideRight
                        font.family: root.info.font || Kirigami.Theme.defaultFont.family
                        font.pixelSize: root.panel ? 11 : Math.round(12*root.zoom)
                        color: parent.accent
                    }
                    Text {
                        id: value
                        anchors.right: parent.right
                        anchors.rightMargin: root.vertical ? 0 : 7
                        anchors.verticalCenter: parent.verticalCenter
                        anchors.verticalCenterOffset: root.vertical ? 8 : 0
                        text: modelData.value
                        textFormat: Text.PlainText
                        font.family: name.font.family
                        font.pixelSize: root.panel ? (root.info.style === "Figures" ? 15 : 12) : Math.round(14*root.zoom)
                        font.weight: Font.DemiBold
                        color: Kirigami.Theme.textColor
                    }
                }
            }
        }
    }
}

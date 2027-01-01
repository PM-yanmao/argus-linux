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
    readonly property int panelWidth: fullRepresentationItem?.requiredWidth ?? Math.max(1, columns * 84)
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
        readonly property int requiredWidth: root.readings.length ? grid.implicitWidth + 8 : 1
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
        Grid {
            id: grid
            anchors.centerIn: parent
            columns: root.columns
            columnSpacing: root.panel ? 7 : 0
            Repeater {
                model: root.readings
                delegate: Rectangle {
                    required property var modelData
                    required property int index
                    readonly property color accent: modelData.color || Kirigami.Theme.highlightColor
                    height: root.panel ? (root.vertical ? 36 : Math.max(15,Math.floor((view.height-2)/root.lines))) : root.cellHeight
                    width: root.panel ? (root.vertical ? view.width : Math.max(56,name.implicitWidth + value.implicitWidth + 20)) : root.naturalWidth-12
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

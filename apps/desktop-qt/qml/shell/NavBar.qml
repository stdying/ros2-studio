pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Controls
import QtQuick.Layouts

// The navigation area (spec §13.2): one entry per area of the shell.
Pane {
    id: root

    // Index into `entries`.
    property int currentIndex: 0
    readonly property var entries: [
        { key: "connections", title: qsTr("Connections"), glyph: "⇄" },
        { key: "graph", title: qsTr("Graph"), glyph: "◎" },
        { key: "workspace", title: qsTr("Workspace"), glyph: "▦" },
        { key: "monitor", title: qsTr("Monitor"), glyph: "♥" },
        { key: "recording", title: qsTr("Recording"), glyph: "●" },
        { key: "plugins", title: qsTr("Plugins"), glyph: "✚" },
        { key: "settings", title: qsTr("Settings"), glyph: "⚙" }
    ]
    readonly property string currentKey: entries[currentIndex].key

    padding: 4
    implicitWidth: 84

    background: Rectangle {
        color: palette.alternateBase
    }

    ColumnLayout {
        anchors.fill: parent
        spacing: 2

        Repeater {
            model: root.entries
            delegate: ToolButton {
                required property var modelData
                required property int index
                Layout.fillWidth: true
                implicitHeight: 56
                checkable: true
                checked: root.currentIndex === index
                display: AbstractButton.TextUnderIcon
                text: modelData.glyph + "\n" + modelData.title
                font.pixelSize: 11
                onClicked: root.currentIndex = index
                ToolTip.visible: hovered
                ToolTip.text: modelData.title
                ToolTip.delay: 600
            }
        }

        Item {
            Layout.fillHeight: true
        }
    }
}

pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Controls
import QtQuick.Layouts
import Ros2Studio

// Graph Panel (spec §11.3, §10.1): Node ↔ Topic / Service / Action relations as a tree list.
// Binds only its adapter object `panel` (GraphPanelModel). Activating a topic row emits
// `topicActivated`, which the window wires to the Topic Panel.
Pane {
    id: root

    required property var panel

    signal topicActivated(string sourceId, string topic)

    readonly property var views: ["nodes", "topics", "services", "actions"]

    padding: 4

    ColumnLayout {
        anchors.fill: parent
        spacing: 4

        TabBar {
            id: tabs
            Layout.fillWidth: true
            TabButton {
                text: qsTr("Nodes")
            }
            TabButton {
                text: qsTr("Topics")
            }
            TabButton {
                text: qsTr("Services")
            }
            TabButton {
                text: qsTr("Actions")
            }
            onCurrentIndexChanged: {
                tree.currentRow = -1
                root.panel.setView(root.views[currentIndex])
            }
        }

        RowLayout {
            Layout.fillWidth: true
            TextField {
                id: filter
                Layout.fillWidth: true
                placeholderText: qsTr("Filter by name")
                onTextChanged: pause.restart()
                Timer {
                    id: pause
                    interval: 120
                    onTriggered: root.panel.setFilter(filter.text)
                }
            }
            Button {
                text: qsTr("Expand all")
                flat: true
                onClicked: root.panel.expandAll()
            }
            Button {
                text: qsTr("Collapse all")
                flat: true
                onClicked: root.panel.collapseAll()
            }
        }

        Tree {
            id: tree
            Layout.fillWidth: true
            Layout.fillHeight: true
            model: root.panel
            dimRole: "connected"
            columns: [
                { role: "label", title: qsTr("Name"), width: 260 },
                { role: "detail", title: qsTr("Details"), width: 240 },
                { role: "robot", title: qsTr("Robot"), width: 90 }
            ]
            onToggled: row => root.panel.toggle(row)
            onActivated: row => {
                const d = tree.rowData(row)
                if (d !== null && d.kind === "topic")
                    root.topicActivated(d.sourceId, d.label)
            }
        }

        Label {
            visible: tree.count === 0
            text: qsTr("Nothing to show: connect to an Agent, or change the filter.")
            opacity: 0.6
        }
    }
}

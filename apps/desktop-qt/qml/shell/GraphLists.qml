pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Controls
import QtQuick.Layouts
import Ros2Studio

// The Node and Topic lists of every connection (spec §13.2, §10.1): filter, sort; rows
// of a disconnected connection stay, faded. `nodes` / `topics` are the list models.
Pane {
    id: root

    required property var nodes
    required property var topics

    // A topic row was activated (double click).
    signal topicActivated(string sourceId, string topic)

    padding: 4

    ColumnLayout {
        anchors.fill: parent
        spacing: 4

        TabBar {
            id: tabs
            Layout.fillWidth: true
            TabButton {
                text: qsTr("Nodes (%1)").arg(root.nodes.count)
            }
            TabButton {
                text: qsTr("Topics (%1)").arg(root.topics.count)
            }
        }

        TextField {
            id: filter
            Layout.fillWidth: true
            placeholderText: tabs.currentIndex === 0 ? qsTr("Filter nodes") : qsTr("Filter topics or types")
            // Typing pauses before the lists recompute.
            onTextChanged: pause.restart()
            Timer {
                id: pause
                interval: 120
                onTriggered: {
                    root.nodes.setFilter(filter.text)
                    root.topics.setFilter(filter.text)
                }
            }
        }

        StackLayout {
            Layout.fillWidth: true
            Layout.fillHeight: true
            currentIndex: tabs.currentIndex

            DataTable {
                model: root.nodes
                dimRole: "connected"
                sortColumn: root.nodes.sortColumn === "" ? "name" : root.nodes.sortColumn
                sortDescending: root.nodes.sortDescending
                columns: [
                    { role: "name", title: qsTr("Node"), width: 190, sortable: true },
                    { role: "robot", title: qsTr("Robot"), width: 80, sortable: true },
                    { role: "publishes", title: qsTr("Pub"), width: 40 },
                    { role: "subscribes", title: qsTr("Sub"), width: 40 },
                    { role: "instances", title: qsTr("×"), width: 30, sortable: false }
                ]
                onSortRequested: (column, descending) => root.nodes.setSort(column, descending)
            }

            DataTable {
                id: topicTable
                model: root.topics
                dimRole: "connected"
                sortColumn: root.topics.sortColumn === "" ? "name" : root.topics.sortColumn
                sortDescending: root.topics.sortDescending
                columns: [
                    { role: "name", title: qsTr("Topic"), width: 140, sortable: true },
                    { role: "typeName", title: qsTr("Type"), width: 150, sortable: true },
                    { role: "publishers", title: qsTr("Pub"), width: 40, sortable: true },
                    { role: "subscribers", title: qsTr("Sub"), width: 40, sortable: true },
                    { role: "robot", title: qsTr("Robot"), width: 70, sortable: true }
                ]
                onSortRequested: (column, descending) => root.topics.setSort(column, descending)
                onActivated: row => {
                    const d = topicTable.rowData(row)
                    if (d !== null)
                        root.topicActivated(d.sourceId, d.name)
                }
            }
        }
    }
}

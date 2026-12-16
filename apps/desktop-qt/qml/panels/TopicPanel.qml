pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Controls
import QtQuick.Layouts
import Ros2Studio

// Topic Panel (Raw Messages, spec §11.3): the messages of one topic as they arrive, and
// the value tree of the selected one (the newest while none is selected). Binds only its
// adapter objects: `panel` (TopicPanelModel), `tree` (ValueTreeModel) and, for choosing the
// topic, `topics` (a TopicListModel).
Pane {
    id: root

    required property var panel
    required property var tree
    required property var topics

    // The value tree shows the highlighted row. ListView also moves the highlight on its own
    // (rows removed at the head, a reset, the keyboard); called later, outside the model's
    // own change.
    function selectCurrent() {
        root.panel.select(rows.currentRow)
    }

    // Shows `topic` of `sourceId` (also from other views, e.g. the Graph).
    function show(sourceId, topic) {
        rows.currentRow = -1
        if (root.panel.bind(sourceId, topic))
            selector.topic = topic
    }

    readonly property string status: {
        if (root.panel.sourceId === "")
            return ""
        if (!root.panel.open)
            return "error"
        if (root.panel.streamError !== "")
            return root.panel.retrying ? "warning" : "error"
        return root.panel.online ? "live" : "disconnected"
    }

    padding: 4

    ColumnLayout {
        anchors.fill: parent
        spacing: 4

        RowLayout {
            Layout.fillWidth: true

            TopicSelector {
                id: selector
                Layout.fillWidth: true
                model: root.topics
                placeholderText: qsTr("Choose a topic…")
                onFilterEdited: text => root.topics.setFilter(text)
                onTopicSelected: (sourceId, topic) => root.show(sourceId, topic)
            }
            Button {
                text: root.panel.paused ? qsTr("Resume") : qsTr("Pause")
                enabled: root.panel.sourceId !== ""
                onClicked: root.panel.paused ? root.panel.resume() : root.panel.pause()
            }
            Button {
                text: qsTr("Clear")
                enabled: root.panel.sourceId !== ""
                onClicked: {
                    rows.currentRow = -1
                    root.panel.clear()
                }
            }
        }

        RowLayout {
            Layout.fillWidth: true
            spacing: 12

            StatusBadge {
                status: root.status
                text: root.panel.sourceId === "" ? qsTr("No topic") : root.panel.sourceId
                detail: root.panel.streamError !== "" ? root.panel.streamError
                                                      : !root.panel.open && root.panel.sourceId !== "" ? qsTr("The connection was removed.")
                                                      : ""
            }
            Label {
                text: root.panel.typeName
                opacity: 0.7
                elide: Text.ElideRight
                Layout.fillWidth: true
            }
            Label {
                text: qsTr("%1 Hz").arg(root.panel.rateHz.toFixed(1))
            }
            Label {
                text: qsTr("%1 received").arg(root.panel.received)
            }
            Label {
                text: qsTr("dropped: Agent %1 · Studio %2").arg(root.panel.agentDropped).arg(root.panel.studioDropped)
                color: root.panel.agentDropped + root.panel.studioDropped > 0 ? "#d99a1e" : palette.windowText
            }
        }

        Label {
            visible: root.panel.errorString !== ""
            text: root.panel.errorString
            color: "#d0453a"
            Layout.fillWidth: true
            wrapMode: Text.Wrap
        }

        SplitView {
            Layout.fillWidth: true
            Layout.fillHeight: true
            orientation: Qt.Vertical

            DataTable {
                id: rows
                SplitView.fillHeight: true
                SplitView.minimumHeight: 80
                model: root.panel
                // While a row is selected the rows stay where the user left them.
                followTail: currentRow < 0
                columns: [
                    { role: "number", title: qsTr("#"), width: 60 },
                    { role: "timeMs", title: qsTr("Time"), width: 100,
                      format: v => Qt.formatTime(new Date(v), "hh:mm:ss.zzz") },
                    { role: "summary", title: qsTr("Message"), width: 300 }
                ]
                onCurrentRowChanged: Qt.callLater(root.selectCurrent)
            }

            ColumnLayout {
                SplitView.preferredHeight: 240
                SplitView.minimumHeight: 80
                spacing: 2

                RowLayout {
                    Layout.fillWidth: true
                    Label {
                        text: rows.currentRow < 0 ? qsTr("Newest message") : qsTr("Selected message")
                        font.bold: true
                        Layout.fillWidth: true
                    }
                    Button {
                        text: qsTr("Follow newest")
                        flat: true
                        visible: rows.currentRow >= 0
                        onClicked: rows.currentRow = -1
                    }
                    Button {
                        text: qsTr("Expand all")
                        flat: true
                        onClicked: root.tree.expandAll()
                    }
                    Button {
                        text: qsTr("Collapse all")
                        flat: true
                        onClicked: root.tree.collapseAll()
                    }
                }

                Tree {
                    Layout.fillWidth: true
                    Layout.fillHeight: true
                    model: root.tree
                    columns: [
                        { role: "name", title: qsTr("Field"), width: 200 },
                        { role: "value", title: qsTr("Value"), width: 220 },
                        { role: "typeName", title: qsTr("Type"), width: 160 }
                    ]
                    onToggled: row => root.tree.toggle(row)
                }
            }
        }
    }
}

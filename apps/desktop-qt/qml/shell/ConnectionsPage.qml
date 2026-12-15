pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Controls
import QtQuick.Layouts
import Ros2Studio

// Connections and data sources (spec §13.2): every Agent connection with its state, and
// what can be done with it. `controller` is the ConnectionController (rows and calls).
Pane {
    id: root

    required property var controller

    signal addRequested()

    padding: 6

    ColumnLayout {
        anchors.fill: parent
        spacing: 6

        RowLayout {
            Layout.fillWidth: true
            Label {
                text: qsTr("Connections")
                font.bold: true
                Layout.fillWidth: true
            }
            Button {
                text: qsTr("Add…")
                onClicked: root.addRequested()
            }
        }

        Label {
            visible: root.controller.count === 0
            text: qsTr("No connection. Add an Agent or a fake Agent script.")
            wrapMode: Text.WordWrap
            Layout.fillWidth: true
            opacity: 0.7
        }

        ListView {
            id: list
            Layout.fillWidth: true
            Layout.fillHeight: true
            clip: true
            spacing: 4
            model: root.controller

            delegate: Frame {
                id: card
                // The connection's row (ConnectionController roles).
                required property var model
                width: list.width
                padding: 6

                ColumnLayout {
                    anchors.fill: parent
                    spacing: 2

                    RowLayout {
                        Layout.fillWidth: true
                        StatusBadge {
                            status: card.model.state
                            text: card.model.robotId !== "" ? card.model.robotId : card.model.sourceId
                            detail: card.model.error
                        }
                        Item {
                            Layout.fillWidth: true
                        }
                        Label {
                            text: card.model.state
                            opacity: 0.7
                        }
                    }
                    Label {
                        text: card.model.address
                        elide: Text.ElideMiddle
                        Layout.fillWidth: true
                        opacity: 0.7
                        font.pixelSize: 11
                    }
                    Label {
                        // A robot ID means a session was open: its data stays.
                        readonly property string kept: card.model.robotId !== "" ? qsTr("Disconnected: showing the last data. ") : ""
                        visible: !card.model.connected && card.model.state !== "connecting"
                        text: card.model.state === "reconnecting"
                              ? kept + qsTr("Attempt %1 after %2 s.").arg(card.model.attempts + 1).arg(card.model.retryIn.toFixed(0))
                              : kept + (card.model.needsUser ? qsTr("Not retried: check the Agent and use Reconnect.") : "")
                        wrapMode: Text.WordWrap
                        Layout.fillWidth: true
                        font.pixelSize: 11
                    }
                    Label {
                        visible: card.model.error !== ""
                        text: card.model.error
                        color: "#d0453a"
                        wrapMode: Text.WordWrap
                        Layout.fillWidth: true
                        font.pixelSize: 11
                    }
                    RowLayout {
                        Layout.alignment: Qt.AlignRight
                        Button {
                            text: qsTr("Reconnect")
                            visible: !card.model.connected
                            flat: true
                            onClicked: root.controller.reconnect(card.model.sourceId)
                        }
                        Button {
                            text: qsTr("Disconnect")
                            visible: card.model.state !== "disconnected" && !card.model.needsUser
                            flat: true
                            onClicked: root.controller.disconnect(card.model.sourceId)
                        }
                        Button {
                            text: qsTr("Remove")
                            flat: true
                            onClicked: root.controller.remove(card.model.sourceId)
                        }
                    }
                }
            }
        }

        Label {
            visible: root.controller.errorString !== ""
            text: root.controller.errorString
            color: "#d0453a"
            wrapMode: Text.WordWrap
            Layout.fillWidth: true
        }
    }
}

pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Controls
import QtQuick.Layouts
import Ros2Studio

// The status bar (spec §13.2, §13.4): every connection's state, and what it means for the
// data shown. `controller` is the ConnectionController.
ToolBar {
    id: root

    required property var controller
    // The last state change, for a moment.
    property string notice: ""

    signal connectionClicked(string sourceId)

    function show(text) {
        root.notice = text
        noticeTimer.restart()
    }

    Timer {
        id: noticeTimer
        interval: 6000
        onTriggered: root.notice = ""
    }

    RowLayout {
        anchors.fill: parent
        anchors.leftMargin: 8
        anchors.rightMargin: 8
        spacing: 12

        Label {
            visible: root.controller.count === 0
            text: qsTr("Not connected")
            opacity: 0.7
        }

        Repeater {
            model: root.controller
            delegate: StatusBadge {
                id: badge
                // The connection's row (ConnectionController roles).
                required property var model
                status: model.state
                text: (model.robotId !== "" ? model.robotId : model.sourceId) + ": " + model.state
                detail: {
                    let lines = [model.sourceId]
                    if (!model.connected)
                        lines.push(qsTr("Disconnected: showing the last data; writing is disabled."))
                    if (model.state === "reconnecting" && model.retryIn >= 0)
                        lines.push(qsTr("Attempt %1 after %2 s.").arg(model.attempts + 1).arg(model.retryIn.toFixed(0)))
                    if (model.error !== "")
                        lines.push(model.error)
                    return lines.join("\n")
                }
                TapHandler {
                    onTapped: root.connectionClicked(badge.model.sourceId)
                }
            }
        }

        Item {
            Layout.fillWidth: true
        }

        Label {
            text: root.notice
            elide: Text.ElideLeft
            Layout.maximumWidth: 480
        }
    }
}

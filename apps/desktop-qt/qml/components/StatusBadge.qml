pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Controls

// A state as a colored dot and a label (Component, spec §11.1: own properties only).
// `status` picks the color: live / ok (green), syncing / connecting / busy (blue),
// reconnecting / warning (amber), incompatible / unauthorized / error (red), anything else
// (disconnected, unknown) grey.
Control {
    id: root

    property string status: ""
    property string text: status
    // Shown as a tooltip when not empty.
    property string detail: ""

    readonly property color color: {
        switch (root.status) {
        case "live":
        case "ok":
            return "#2e9d48"
        case "syncing":
        case "connecting":
        case "busy":
            return "#2f7fd8"
        case "reconnecting":
        case "warning":
            return "#d99a1e"
        case "incompatible":
        case "unauthorized":
        case "error":
            return "#d0453a"
        default:
            return "#8c8c8c"
        }
    }

    padding: 2
    hoverEnabled: true
    ToolTip.visible: hovered && detail !== ""
    ToolTip.text: detail
    ToolTip.delay: 400

    contentItem: Row {
        spacing: 6
        Rectangle {
            width: 9
            height: 9
            radius: 4.5
            color: root.color
            anchors.verticalCenter: parent.verticalCenter
        }
        Label {
            text: root.text
            anchors.verticalCenter: parent.verticalCenter
        }
    }
}

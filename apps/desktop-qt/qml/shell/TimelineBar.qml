pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Controls
import QtQuick.Layouts

// The bottom time line and Player controls (spec §13.2). A placeholder until the Timeline
// and the Player exist (P4-02): live data only, nothing to seek.
ToolBar {
    id: root

    RowLayout {
        anchors.fill: parent
        anchors.leftMargin: 6
        anchors.rightMargin: 6
        spacing: 6

        ToolButton {
            text: "▶"
            enabled: false
            ToolTip.visible: hovered
            ToolTip.text: qsTr("Playback comes with the Player")
        }
        Slider {
            Layout.fillWidth: true
            enabled: false
            value: 1
        }
        Label {
            text: qsTr("Live")
            opacity: 0.7
        }
    }
}

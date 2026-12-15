pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Controls
import QtQuick.Layouts

// The Dock skeleton (spec §13.2): tab groups side by side. Panels, dragging and the
// layout kept in the Workspace come with the Panel system (P5-01); for now every group
// shows a placeholder.
Item {
    id: root

    // Tab titles per group.
    property var groups: [[qsTr("Workspace")]]

    SplitView {
        anchors.fill: parent
        orientation: Qt.Horizontal

        Repeater {
            model: root.groups
            delegate: Pane {
                id: group
                required property var modelData
                SplitView.fillWidth: true
                SplitView.minimumWidth: 160
                padding: 0

                ColumnLayout {
                    anchors.fill: parent
                    spacing: 0

                    TabBar {
                        id: tabs
                        Layout.fillWidth: true
                        Repeater {
                            model: group.modelData
                            delegate: TabButton {
                                required property string modelData
                                text: modelData
                                width: implicitWidth
                            }
                        }
                    }

                    Rectangle {
                        Layout.fillWidth: true
                        Layout.fillHeight: true
                        color: palette.base
                        border.color: palette.mid

                        Label {
                            anchors.centerIn: parent
                            width: parent.width - 40
                            horizontalAlignment: Text.AlignHCenter
                            wrapMode: Text.WordWrap
                            opacity: 0.6
                            text: qsTr("Panels open here. Topic and Graph panels follow in the next steps.")
                        }
                    }
                }
            }
        }
    }
}

pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Controls
import QtQuick.Layouts

// The Panel area (spec §13.2). P3 uses a simple single-Panel layout: one tab per Panel, one
// Panel visible. Docking, dragging and the layout kept in the Workspace come with the Panel
// system (P5). The Panels are the children; `titles` names their tabs.
Pane {
    id: root

    property var titles: []
    // The visible Panel.
    property alias currentIndex: tabs.currentIndex
    default property alias panels: stack.data

    padding: 0

    ColumnLayout {
        anchors.fill: parent
        spacing: 0

        TabBar {
            id: tabs
            Layout.fillWidth: true
            Repeater {
                model: root.titles
                delegate: TabButton {
                    required property string modelData
                    text: modelData
                    width: implicitWidth
                }
            }
        }

        StackLayout {
            id: stack
            Layout.fillWidth: true
            Layout.fillHeight: true
            currentIndex: tabs.currentIndex
        }
    }
}
